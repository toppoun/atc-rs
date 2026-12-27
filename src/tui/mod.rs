pub mod app;
mod authentication_modal;
pub(crate) mod debug_exit;
#[cfg(any(target_os = "macos", windows))]
pub(crate) mod debug_hub;
#[cfg(not(any(target_os = "macos", windows)))]
#[path = "debug_hub/unavailable.rs"]
pub(crate) mod debug_hub;
mod debug_keys;
#[cfg(any(target_os = "macos", windows))]
mod debug_output;
mod debug_tabs;
mod debug_values;
pub(crate) mod debug_view;
pub(crate) mod debugged_source;
#[cfg(debug_assertions)]
pub(crate) mod demo;
mod detail;
pub(crate) mod detail_analysis;
mod detail_layout;
mod detail_scrollbar;
pub(crate) mod explorer;
pub(crate) mod folder_selection;
mod global_home;
mod home;
pub mod message;
mod mouse;
pub mod reporter;
pub(crate) mod run_results;
mod settings_screen;
mod submission;
mod template_modal;
mod termina_adapter;
mod terminal;
pub mod view;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

use crate::app_context::AppContext;
use crate::auth::SessionAuth;
use crate::config::Config;
use crate::editor::{self, EditorLaunchMode, ResolvedEditor};
use crate::error::AppError;
use crate::language::{Language, PythonRuntime};
use crate::model::Contest;
use crate::ui::{Event, Reporter};
use app::{SourceState, WatchApp};
use detail_layout::{DetailAnalysisCommand, DetailAnalysisResult};
pub(crate) use detail_layout::{
    DetailAnalysisCommand as SessionDetailAnalysisCommand,
    DetailAnalysisResult as SessionDetailAnalysisResult,
};
use detail_scrollbar::{DetailScrollbarHit, DetailScrollbarStableIdentity};
#[cfg(test)]
pub(crate) use global_home::prefixed_path_line_for_test as global_home_prefixed_path_line_for_test;
pub(crate) use global_home::{
    GlobalHomeExit, GlobalHomeState, GlobalHomeTerminal,
    run_with_terminal as run_global_home_with_terminal,
};
#[cfg(test)]
pub(crate) use home::run_with_terminal_and_paths as run_home_with_terminal_and_paths;
pub(crate) use home::{HomeExit, HomeTerminal, run_with_terminal as run_home_with_terminal};
use message::{Message, RunGeneration, RunRequest, RunWorkerCommand};
use mouse::{
    MouseMode, TerminalPixelMetrics, normalize_absolute_pixels, project_absolute_pixels_to_cells,
};
pub(crate) use submission::SubmissionHub;
use template_modal::{OpenTemplateModal, TemplateAction, TemplateModalTransition, TemplateRequest};
use terminal::{KeyCode, KeyEvent, KeyEventKind, PointerButton, PointerEvent, PointerKind};
pub(crate) use terminal::{TerminaSession, TerminalEvent};
#[cfg(test)]
pub(crate) use terminal::{test_key_enter, test_key_escape, test_key_press};

const MAX_MESSAGES_PER_TICK: usize = 256;
const MAX_CONTEST_PROGRESS_HISTORY: usize = 256;
const MAX_DETAIL_ANALYSIS_RESULTS_PER_TICK: usize = 64;
const MAX_TERMINAL_EVENTS_PER_TICK: usize = 256;
const DETAIL_SCROLL_LINES: usize = 3;
const TERMINAL_POLL_INTERVAL: Duration = Duration::from_millis(20);
const DETAIL_FOLD_ANIMATION_DURATION: Duration = Duration::from_millis(100);
const REFRESH_EDIT_NOTICE: &str = "Finish editing the User Input before refreshing.";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct FrontendPreferences {
    debug: bool,
    side_pane: app::SidePaneState,
    /// The tab that comes back with the sample that is debugged.
    detail_tab: app::DetailTab,
    /// Whether the variables are shown beside or instead of the details of that tab, and what the
    /// user chose to see of them.
    values: debug_values::ValuesPreferences,
    /// The key that is held down when a view takes the place of another one goes on in that.
    held_keys: debug_keys::HeldKeys,
}

impl FrontendPreferences {
    fn apply(&self, app: &mut WatchApp) {
        if self.debug != app.debug_enabled() {
            app.toggle_debug();
        }
        app.set_side_pane_state(self.side_pane);
        app.select_detail_tab(self.detail_tab);
        (app.debug_values_mut()).set_preferences(self.values.clone());
    }

    fn capture(&mut self, app: &WatchApp) {
        self.debug = app.debug_enabled();
        self.side_pane = app.side_pane_state();
        self.detail_tab = app.detail_tab();
        self.values = app.debug_values().preferences();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrontendAction {
    RunTests,
    Submit,
    OpenSource,
    OpenTemplate,
    ToggleDebug,
    ToggleSamples,
    ToggleSubmissions,
    StartStress,
    StopStress,
    InitializeStress,
    DebugSample,
    StopDebugging,
    RefreshContest,
    SwitchContest,
    ReturnToWorkspaceHome,
}

impl FrontendAction {
    const ALL: [Self; 15] = [
        Self::RunTests,
        Self::Submit,
        Self::OpenSource,
        Self::OpenTemplate,
        Self::ToggleDebug,
        Self::ToggleSamples,
        Self::ToggleSubmissions,
        Self::StartStress,
        Self::StopStress,
        Self::InitializeStress,
        // Behind the older ones, so that a short query still finds those first.
        Self::DebugSample,
        Self::StopDebugging,
        Self::RefreshContest,
        Self::SwitchContest,
        Self::ReturnToWorkspaceHome,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::RunTests => "Run Tests",
            Self::Submit => "Submit",
            Self::OpenSource => "Open Source",
            Self::OpenTemplate => "Open Template",
            Self::DebugSample => "Debug Sample",
            Self::StopDebugging => "Stop Debugging",
            Self::ToggleDebug => "Toggle Debug",
            Self::ToggleSamples => "Toggle Side Pane",
            Self::ToggleSubmissions => "Change Side Pane Mode",
            Self::StartStress => "Start Stress",
            Self::StopStress => "Stop Stress",
            Self::InitializeStress => "Initialize Stress",
            Self::RefreshContest => "Refresh Contest",
            Self::SwitchContest => "Switch Contest",
            Self::ReturnToWorkspaceHome => "Back to Workspace Home",
        }
    }

    pub(super) const fn shortcut(self) -> Option<&'static str> {
        match self {
            Self::RunTests => Some("r"),
            Self::Submit => Some("t"),
            Self::OpenSource => None,
            Self::OpenTemplate => None,
            Self::DebugSample => Some("D"),
            // Only on the sample that is debugged: `debug_keys`.
            Self::StopDebugging => Some("Esc"),
            Self::ToggleDebug => Some("d"),
            Self::ToggleSamples => Some("s"),
            Self::ToggleSubmissions => Some("v"),
            Self::StartStress => Some("S"),
            Self::StopStress => None,
            Self::InitializeStress => Some("i"),
            Self::RefreshContest => None,
            Self::SwitchContest => Some("c"),
            Self::ReturnToWorkspaceHome => None,
        }
    }

    fn availability(self, app: &WatchApp, workspace_available: bool) -> FrontendActionAvailability {
        match self {
            Self::RefreshContest if app.has_user_input_edits() => {
                FrontendActionAvailability::Unavailable(REFRESH_EDIT_NOTICE)
            }
            Self::OpenSource if app.current_problem().is_none() => {
                FrontendActionAvailability::Unavailable("no selected problem")
            }
            Self::Submit if app.current_problem().is_none() => {
                FrontendActionAvailability::Unavailable("no selected problem")
            }
            Self::RunTests | Self::StartStress
                if app
                    .current_problem()
                    .and_then(|problem| problem.source.as_ref())
                    .is_none() =>
            {
                FrontendActionAvailability::Unavailable("no source file")
            }
            Self::StartStress
                if app.current_problem().is_some_and(|problem| {
                    matches!(
                        &problem.stress_setup,
                        app::StressSetupState::Required { .. }
                    )
                }) =>
            {
                FrontendActionAvailability::Unavailable("stress helpers not initialized")
            }
            Self::InitializeStress
                if !app.current_problem().is_some_and(|problem| {
                    matches!(
                        &problem.stress_setup,
                        app::StressSetupState::Required { .. }
                    )
                }) =>
            {
                FrontendActionAvailability::Unavailable("stress initialization not required")
            }
            Self::DebugSample if let Some(reason) = debug_keys::refusal(app) => {
                FrontendActionAvailability::Unavailable(reason)
            }
            Self::StopDebugging if app.debug_view().target().is_none() => {
                FrontendActionAvailability::Unavailable("nothing is debugged")
            }
            Self::StopStress if app.active_stress_identity().is_none() => {
                FrontendActionAvailability::Unavailable("stress is not running")
            }
            Self::SwitchContest | Self::ReturnToWorkspaceHome if !workspace_available => {
                FrontendActionAvailability::Unavailable("not in a workspace")
            }
            Self::RunTests
            | Self::Submit
            | Self::OpenSource
            | Self::OpenTemplate
            | Self::DebugSample
            | Self::StopDebugging
            | Self::ToggleDebug
            | Self::ToggleSamples
            | Self::ToggleSubmissions
            | Self::StartStress
            | Self::StopStress
            | Self::InitializeStress
            | Self::RefreshContest
            | Self::SwitchContest
            | Self::ReturnToWorkspaceHome => FrontendActionAvailability::Available,
        }
    }

    fn from_shortcut(key: KeyEvent) -> Option<Self> {
        if key.kind != KeyEventKind::Press {
            return None;
        }

        match key.code {
            KeyCode::Char('r') => Some(Self::RunTests),
            KeyCode::Char('t')
                if !key.modifiers.control && !key.modifiers.alt && !key.modifiers.super_key =>
            {
                Some(Self::Submit)
            }
            KeyCode::Char('D')
                if !key.modifiers.control && !key.modifiers.alt && !key.modifiers.super_key =>
            {
                Some(Self::DebugSample)
            }
            KeyCode::Char('d') => Some(Self::ToggleDebug),
            KeyCode::Char('s') => Some(Self::ToggleSamples),
            KeyCode::Char('v') => Some(Self::ToggleSubmissions),
            KeyCode::Char('S') => Some(Self::StartStress),
            KeyCode::Char('i') => Some(Self::InitializeStress),
            KeyCode::Char('c')
                if !key.modifiers.control && !key.modifiers.alt && !key.modifiers.super_key =>
            {
                Some(Self::SwitchContest)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OpenSourceModal {
    problem: usize,
    pub(super) problem_index: String,
    source_root: PathBuf,
    selected_language: Language,
    pub(super) error: Option<String>,
}

impl OpenSourceModal {
    pub(super) fn selected_language(&self) -> Language {
        self.selected_language
    }

    pub(super) fn path_for(&self, language: Language) -> io::Result<PathBuf> {
        crate::workspace::source_file_path(&self.source_root, &self.problem_index, language)
    }

    pub(super) fn selected_path(&self) -> io::Result<PathBuf> {
        self.path_for(self.selected_language)
    }

    pub(super) fn current_language(&self, app: &WatchApp) -> Option<Language> {
        canonical_current_source_language(&self.source_root, app, self.problem)
    }
}

/// The language of the selected source when it is the primary source in `destination`.
/// Open Source, Open Template, and Submit still list primary sources only.
fn canonical_current_source_language(
    destination: &Path,
    app: &WatchApp,
    problem: usize,
) -> Option<Language> {
    app.problems()
        .get(problem)?
        .source
        .as_ref()
        .and_then(|source| primary_source_language(destination, source))
}

fn primary_source_language(destination: &Path, source: &SourceState) -> Option<Language> {
    (source.name().is_primary() && source.path() == destination.join(source.name().file_name()))
        .then(|| source.language())
}

/// The primary source of `problem` in `app`'s Contest, as a selectable source at `path`.
fn primary_source_state(
    app: &WatchApp,
    problem: usize,
    language: Language,
    path: PathBuf,
) -> io::Result<SourceState> {
    let index = &app
        .problems()
        .get(problem)
        .ok_or_else(|| io::Error::other("problem is not in this contest"))?
        .index;
    let labels = app.problems().iter().map(|problem| problem.index.as_str());
    crate::source_name::primary_source_name(labels, index, language)
        .and_then(|name| SourceState::new(path, name))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("not the {} source of problem {index}", language.extension()),
            )
        })
}

fn submission_view_state(app: &WatchApp, hub: &SubmissionHub) -> submission::SubmissionViewState {
    let problems = app
        .problems()
        .iter()
        .map(|problem| {
            hub.state(&submission::SubmissionKey::new(
                app.contest_id(),
                &problem.task_id,
            ))
        })
        .collect();
    let history = hub.history().to_vec();
    submission::SubmissionViewState { problems, history }
}

fn submission_animation_visible(
    shortcut_help_visible: bool,
    latest_state: Option<submission::SubmissionDisplayState>,
) -> bool {
    !shortcut_help_visible && latest_state.is_some_and(view::submission_animation_target)
}

fn submission_animation_redraw_needed(
    shortcut_help_visible: bool,
    latest_state: Option<submission::SubmissionDisplayState>,
    rendered_phase: Option<view::SubmissionAnimationPhase>,
    current_phase: view::SubmissionAnimationPhase,
) -> bool {
    submission_animation_visible(shortcut_help_visible, latest_state)
        && rendered_phase != Some(current_phase)
}

fn editor_modal_escape_closes(key: KeyEvent) -> bool {
    key.kind == KeyEventKind::Press && key.code == KeyCode::Escape
}

#[derive(Debug)]
struct OpenSourceController {
    destination: PathBuf,
    default_language: Language,
    modal: Option<OpenSourceModal>,
}

impl OpenSourceController {
    fn new(destination: &Path, default_language: Language) -> Self {
        Self {
            destination: destination.to_path_buf(),
            default_language,
            modal: None,
        }
    }

    fn modal(&self) -> Option<&OpenSourceModal> {
        self.modal.as_ref()
    }

    fn modal_active(&self) -> bool {
        self.modal.is_some()
    }

    fn selected_path(&self) -> io::Result<PathBuf> {
        let modal = self
            .modal
            .as_ref()
            .ok_or_else(|| io::Error::other("Open Source modal is not active"))?;
        modal.selected_path()
    }

    fn open(&mut self, app: &WatchApp) -> bool {
        let Some(problem) = app.current_problem() else {
            return false;
        };
        let Some(problem_number) = app.selected_problem() else {
            return false;
        };
        let problem_index = problem.index.clone();
        let current_language =
            canonical_current_source_language(&self.destination, app, problem_number);
        self.modal = Some(OpenSourceModal {
            problem: problem_number,
            problem_index,
            source_root: self.destination.clone(),
            selected_language: current_language.unwrap_or(self.default_language),
            error: None,
        });
        true
    }

    fn close(&mut self) {
        self.modal = None;
    }

    fn handle_key(
        &mut self,
        app: &mut WatchApp,
        key: KeyEvent,
        editor: &mut EditorInputContext<'_>,
        creator: &mut dyn SourceCreator,
    ) -> io::Result<bool> {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return Ok(false);
        }

        let changed = match key.code {
            KeyCode::Escape if editor_modal_escape_closes(key) => {
                self.close();
                true
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let modal = self.modal.as_mut().expect("active modal must exist");
                modal.selected_language = match modal.selected_language {
                    Language::Cpp => Language::Python,
                    Language::Python => Language::Cpp,
                };
                modal.error = None;
                true
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let modal = self.modal.as_mut().expect("active modal must exist");
                modal.selected_language = match modal.selected_language {
                    Language::Cpp => Language::Python,
                    Language::Python => Language::Cpp,
                };
                modal.error = None;
                true
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                return self.open_selected(app, false, editor, creator);
            }
            KeyCode::Char('i') if key.kind == KeyEventKind::Press => {
                return self.open_selected(app, true, editor, creator);
            }
            _ => false,
        };
        Ok(changed)
    }

    fn open_selected(
        &mut self,
        app: &mut WatchApp,
        create: bool,
        editor: &mut EditorInputContext<'_>,
        creator: &mut dyn SourceCreator,
    ) -> io::Result<bool> {
        let (problem, problem_index, language) = {
            let modal = self.modal.as_ref().expect("active modal must exist");
            (
                modal.problem,
                modal.problem_index.clone(),
                modal.selected_language,
            )
        };
        let target = match self.selected_path() {
            Ok(target) => target,
            Err(error) => {
                self.set_error(error.to_string());
                return Ok(true);
            }
        };
        let exists = target.is_file();
        if create == exists {
            return Ok(false);
        }

        let resolved = match editor.host.resolve() {
            Ok(editor) => editor,
            Err(error) => {
                self.set_error(error);
                return Ok(true);
            }
        };

        let target = if create {
            match creator.create(&self.destination, &problem_index, language) {
                Ok(path) => path,
                Err(error) => {
                    self.set_error(error);
                    return Ok(true);
                }
            }
        } else {
            target
        };

        let source = match primary_source_state(app, problem, language, target.clone()) {
            Ok(source) => source,
            Err(error) => {
                self.set_error(error.to_string());
                return Ok(true);
            }
        };
        let previous_problem = app.selected_problem();
        // Opening selects the source without running it and is not recorded as a save.
        app.source_opened(problem, source);
        sync_user_inputs_on_problem_entry(app, previous_problem, Some(&self.destination));
        let launch = editor.launch(&resolved, &target);
        match launch {
            Ok(()) => self.close(),
            Err(EditorLaunchError::Recoverable(error)) => self.set_error(error),
            Err(EditorLaunchError::TerminalRestore(error)) => {
                return Err(io::Error::other(error));
            }
        }
        Ok(true)
    }

    fn set_error(&mut self, error: String) {
        if let Some(modal) = self.modal.as_mut() {
            modal.error = Some(error);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SubmitSourceCandidate {
    pub(super) language: Language,
    pub(super) path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SubmitModal {
    key: submission::SubmissionKey,
    pub(super) problem_index: String,
    pub(super) problem_title: String,
    pub(super) candidates: Vec<SubmitSourceCandidate>,
    selected: usize,
    python_runtime: PythonRuntime,
    starting_generation: Option<u64>,
    pub(super) current_submission: Option<submission::SubmissionDisplayState>,
    pub(super) error: Option<String>,
}

impl SubmitModal {
    pub(super) fn selected_candidate(&self) -> Option<&SubmitSourceCandidate> {
        self.candidates.get(self.selected)
    }

    pub(super) fn policy_label(&self) -> Option<String> {
        self.selected_candidate()
            .map(|candidate| match candidate.language {
                Language::Cpp => "C++ / GCC (latest available)".to_string(),
                Language::Python => format!("Python / {}", self.python_runtime.display_name()),
            })
    }

    pub(super) fn is_starting(&self) -> bool {
        self.starting_generation.is_some()
    }
}

#[derive(Debug)]
struct SubmitController {
    destination: PathBuf,
    default_language: Language,
    python_runtime: PythonRuntime,
    auth: Arc<SessionAuth>,
    modal: Option<SubmitModal>,
}

impl SubmitController {
    fn new(
        destination: &Path,
        default_language: Language,
        python_runtime: PythonRuntime,
        auth: Arc<SessionAuth>,
    ) -> Self {
        Self {
            destination: destination.to_path_buf(),
            default_language,
            python_runtime,
            auth,
            modal: None,
        }
    }

    fn modal(&self) -> Option<&SubmitModal> {
        self.modal.as_ref()
    }

    fn modal_active(&self) -> bool {
        self.modal.is_some()
    }

    fn close(&mut self) {
        self.modal = None;
    }

    fn open(&mut self, app: &WatchApp, hub: &SubmissionHub) -> bool {
        let Some(problem_number) = app.selected_problem() else {
            return false;
        };
        let Some(problem) = app.problems().get(problem_number) else {
            return false;
        };
        let key = submission::SubmissionKey::new(app.contest_id(), &problem.task_id);
        let current = canonical_current_source_language(&self.destination, app, problem_number);
        let (candidates, inspection_error) =
            submit_source_candidates(&self.destination, &problem.index);
        let selected = initial_submit_candidate(&candidates, current, self.default_language);
        let error = hub
            .ensure_start_allowed(&key)
            .err()
            .map(str::to_owned)
            .or_else(|| {
                self.auth
                    .submission_unavailable_message()
                    .map(str::to_owned)
            })
            .or(inspection_error)
            .or_else(|| {
                candidates
                    .is_empty()
                    .then(|| "No submit-capable source file exists for this problem.".to_string())
            });
        self.modal = Some(SubmitModal {
            key: key.clone(),
            problem_index: problem.index.clone(),
            problem_title: problem.title.clone(),
            candidates,
            selected,
            python_runtime: self.python_runtime,
            starting_generation: None,
            current_submission: hub.state(&key),
            error,
        });
        true
    }

    fn handle_key(&mut self, key: KeyEvent, app: &WatchApp, hub: &mut SubmissionHub) -> bool {
        let auth = Arc::clone(&self.auth);
        self.handle_key_with_start(key, app, move |key, problem_index, problem_title, plan| {
            hub.start(&auth, key, problem_index, problem_title, plan)
        })
    }

    fn handle_key_with_start(
        &mut self,
        key: KeyEvent,
        app: &WatchApp,
        start: impl FnOnce(
            submission::SubmissionKey,
            String,
            String,
            crate::commands::submit::SubmitPlan,
        ) -> Result<u64, String>,
    ) -> bool {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return false;
        }
        if key.kind == KeyEventKind::Press && key.code == KeyCode::Escape {
            self.close();
            return true;
        }
        let modal = self.modal.as_mut().expect("active Submit modal must exist");
        match key.code {
            KeyCode::Up | KeyCode::Char('k') if !modal.is_starting() => {
                if modal.candidates.is_empty() {
                    return false;
                }
                modal.selected = if modal.selected == 0 {
                    modal.candidates.len() - 1
                } else {
                    modal.selected - 1
                };
                modal.error = None;
                true
            }
            KeyCode::Down | KeyCode::Char('j') if !modal.is_starting() => {
                if modal.candidates.is_empty() {
                    return false;
                }
                modal.selected = (modal.selected + 1) % modal.candidates.len();
                modal.error = None;
                true
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                Self::confirm_with(&self.destination, modal, app, start)
            }
            _ => false,
        }
    }

    fn confirm_with(
        destination: &Path,
        modal: &mut SubmitModal,
        app: &WatchApp,
        start: impl FnOnce(
            submission::SubmissionKey,
            String,
            String,
            crate::commands::submit::SubmitPlan,
        ) -> Result<u64, String>,
    ) -> bool {
        if modal.is_starting() {
            modal.error = Some("Submission is already being started for this problem.".to_string());
            return true;
        }
        let Some(candidate) = modal.selected_candidate().cloned() else {
            modal.error =
                Some("No submit-capable source file exists for this problem.".to_string());
            return true;
        };
        let Some(problem) = app.problems().iter().find(|problem| {
            problem.index == modal.problem_index && problem.task_id == modal.key.task_id
        }) else {
            modal.error = Some("Selected problem metadata is no longer available.".to_string());
            return true;
        };
        let plan = crate::commands::submit::SubmitPlan::for_selected_source_in_workspace(
            destination.to_path_buf(),
            modal.key.contest_id.clone(),
            problem.task_id.clone(),
            problem.index.clone(),
            candidate.path,
            candidate.language,
            modal.python_runtime,
        );
        if let Err(error) = plan.verify_metadata_identity() {
            modal.error = Some(error.to_string());
            return true;
        }
        match start(
            modal.key.clone(),
            problem.index.clone(),
            problem.title.clone(),
            plan,
        ) {
            Ok(generation) => {
                modal.starting_generation = Some(generation);
                modal.error = None;
            }
            Err(error) => modal.error = Some(error),
        }
        true
    }

    fn reconcile(&mut self, hub: &SubmissionHub) -> bool {
        let Some(modal) = self.modal.as_mut() else {
            return false;
        };
        modal.current_submission = hub.state(&modal.key);
        let Some(generation) = modal.starting_generation else {
            return false;
        };
        match hub.attempt_resolution(&modal.key, generation) {
            Some(submission::AttemptResolution::Pending) | None => false,
            Some(submission::AttemptResolution::Accepted) => {
                self.close();
                true
            }
            Some(submission::AttemptResolution::Failed(error)) => {
                modal.starting_generation = None;
                modal.error = Some(error);
                true
            }
            Some(submission::AttemptResolution::Unknown) => {
                modal.starting_generation = None;
                modal.error = Some(
                    "Submission outcome is unknown.\nCheck My Submissions before retrying."
                        .to_string(),
                );
                true
            }
        }
    }
}

fn submit_source_candidates(
    destination: &Path,
    problem_index: &str,
) -> (Vec<SubmitSourceCandidate>, Option<String>) {
    let mut candidates = Vec::new();
    let mut error = None;
    for language in Language::ALL {
        match crate::workspace::source_file_path(destination, problem_index, language) {
            Ok(path) if path.is_file() => candidates.push(SubmitSourceCandidate { language, path }),
            Ok(_) => {}
            Err(source) => {
                error.get_or_insert_with(|| source.to_string());
            }
        }
    }
    (candidates, error)
}

fn initial_submit_candidate(
    candidates: &[SubmitSourceCandidate],
    current: Option<Language>,
    default: Language,
) -> usize {
    current
        .and_then(|language| {
            candidates
                .iter()
                .position(|candidate| candidate.language == language)
        })
        .or_else(|| {
            candidates
                .iter()
                .position(|candidate| candidate.language == default)
        })
        .unwrap_or(0)
}

#[derive(Debug)]
enum EditorLaunchError {
    Recoverable(String),
    TerminalRestore(String),
}

trait EditorHost {
    fn resolve(&mut self) -> Result<ResolvedEditor, String>;
    fn launch_external(
        &mut self,
        editor: &ResolvedEditor,
        target: &Path,
    ) -> Result<(), EditorLaunchError>;
    fn launch_terminal(
        &mut self,
        editor: &ResolvedEditor,
        target: &Path,
    ) -> Result<(), EditorLaunchError>;
}

struct LiveEditorHost<'a> {
    terminal: &'a mut TerminaSession,
    config: &'a Config,
}

fn resolve_editor_from_config(config: &Config) -> Result<ResolvedEditor, String> {
    editor::resolve(config).map_err(|error| error.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HomeEditorResult {
    Launched,
    RecoverableError(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HomeEditorOutcome {
    pub(crate) result: HomeEditorResult,
    pub(crate) discard_input_batch: bool,
}

#[cfg(test)]
fn launch_home_editor_with_host(
    host: &mut dyn EditorHost,
    target: &Path,
) -> io::Result<HomeEditorOutcome> {
    let resolved = match host.resolve() {
        Ok(editor) => editor,
        Err(error) => {
            return Ok(HomeEditorOutcome {
                result: HomeEditorResult::RecoverableError(error),
                discard_input_batch: false,
            });
        }
    };
    launch_resolved_home_editor_with_host(host, &resolved, target)
}

fn launch_resolved_home_editor_with_host(
    host: &mut dyn EditorHost,
    resolved: &ResolvedEditor,
    target: &Path,
) -> io::Result<HomeEditorOutcome> {
    let mut editor = EditorInputContext {
        host,
        discard_input_batch: false,
    };
    let result = editor.launch(resolved, target);
    let discard_input_batch = editor.take_discard_input_batch();
    match result {
        Ok(()) => Ok(HomeEditorOutcome {
            result: HomeEditorResult::Launched,
            discard_input_batch,
        }),
        Err(EditorLaunchError::Recoverable(error)) => Ok(HomeEditorOutcome {
            result: HomeEditorResult::RecoverableError(error),
            discard_input_batch,
        }),
        Err(EditorLaunchError::TerminalRestore(error)) => Err(io::Error::other(error)),
    }
}

fn resolve_live_home_editor(
    terminal: &mut TerminaSession,
    config: &Config,
) -> Result<ResolvedEditor, String> {
    let mut host = LiveEditorHost { terminal, config };
    host.resolve()
}

fn launch_live_home_editor(
    terminal: &mut TerminaSession,
    config: &Config,
    resolved: &ResolvedEditor,
    target: &Path,
) -> io::Result<HomeEditorOutcome> {
    let mut host = LiveEditorHost { terminal, config };
    launch_resolved_home_editor_with_host(&mut host, resolved, target)
}

#[derive(Debug, Clone)]
pub(crate) struct HomeActionPaths {
    global_config: Result<PathBuf, String>,
    templates_dir: Result<PathBuf, String>,
    cookie_file: Result<PathBuf, String>,
    cookie_location: Result<crate::paths::CookieLocation, String>,
}

impl HomeActionPaths {
    fn current() -> Self {
        Self {
            global_config: crate::paths::config_file().map_err(|error| error.to_string()),
            templates_dir: crate::paths::source_templates_dir().map_err(|error| error.to_string()),
            cookie_file: crate::paths::cookie_file().map_err(|error| error.to_string()),
            cookie_location: crate::paths::cookie_location().map_err(|error| error.to_string()),
        }
    }

    pub(crate) fn global_config(&self) -> Result<&Path, &str> {
        self.global_config.as_deref().map_err(String::as_str)
    }

    pub(crate) fn templates_dir_result(&self) -> Result<PathBuf, String> {
        self.templates_dir.clone()
    }

    pub(crate) fn cookie(&self) -> Result<(&Path, &crate::paths::CookieLocation), String> {
        let file = self.cookie_file.as_deref().map_err(Clone::clone)?;
        let location = self.cookie_location.as_ref().map_err(Clone::clone)?;
        if file != location.file {
            return Err("authentication cookie path resolution was inconsistent".to_string());
        }
        Ok((file, location))
    }

    pub(crate) fn authentication_target(
        &self,
    ) -> Result<(PathBuf, crate::paths::CookieLocation), String> {
        self.cookie()
            .map(|(path, location)| (path.to_path_buf(), location.clone()))
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        global_config: PathBuf,
        cookie_location: crate::paths::CookieLocation,
    ) -> Self {
        Self {
            templates_dir: Ok(global_config
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .join("templates")),
            global_config: Ok(global_config),
            cookie_file: Ok(cookie_location.file.clone()),
            cookie_location: Ok(cookie_location),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test_with_templates(
        global_config: PathBuf,
        templates_dir: PathBuf,
        cookie_location: crate::paths::CookieLocation,
    ) -> Self {
        Self {
            global_config: Ok(global_config),
            templates_dir: Ok(templates_dir),
            cookie_file: Ok(cookie_location.file.clone()),
            cookie_location: Ok(cookie_location),
        }
    }
}

impl EditorHost for LiveEditorHost<'_> {
    fn resolve(&mut self) -> Result<ResolvedEditor, String> {
        resolve_editor_from_config(self.config)
    }

    fn launch_external(
        &mut self,
        editor: &ResolvedEditor,
        target: &Path,
    ) -> Result<(), EditorLaunchError> {
        editor::launch(editor, target)
            .map_err(|error| EditorLaunchError::Recoverable(error.to_string()))
    }

    fn launch_terminal(
        &mut self,
        editor: &ResolvedEditor,
        target: &Path,
    ) -> Result<(), EditorLaunchError> {
        self.terminal
            .suspend_and_run(|| editor::launch(editor, target))
            .map_err(|error| {
                let terminal_restore_failed = matches!(
                    error,
                    terminal::SuspendedRunError::SuspendAndResume { .. }
                        | terminal::SuspendedRunError::Resume(_)
                        | terminal::SuspendedRunError::OperationAndResume { .. }
                );
                let message = error.to_string();
                if terminal_restore_failed {
                    EditorLaunchError::TerminalRestore(message)
                } else {
                    EditorLaunchError::Recoverable(message)
                }
            })
    }
}

struct EditorInputContext<'a> {
    host: &'a mut dyn EditorHost,
    discard_input_batch: bool,
}

impl EditorInputContext<'_> {
    fn launch(&mut self, editor: &ResolvedEditor, target: &Path) -> Result<(), EditorLaunchError> {
        match editor.mode {
            EditorLaunchMode::External => self.host.launch_external(editor, target),
            EditorLaunchMode::Terminal => {
                // The terminal lifecycle replaces its parser and flushes platform input, but the
                // frontend may already have collected later events in this batch. Do not replay
                // those pre-editor keys or pointers after the blocking editor returns.
                self.discard_input_batch = true;
                self.host.launch_terminal(editor, target)
            }
        }
    }

    fn take_discard_input_batch(&mut self) -> bool {
        std::mem::take(&mut self.discard_input_batch)
    }
}

#[derive(Debug)]
struct EditorTargetController {
    current_destination: PathBuf,
    default_language: Language,
    templates_dir: Result<PathBuf, String>,
    modal: Option<OpenTemplateModal>,
}

impl EditorTargetController {
    fn new(
        current_destination: &Path,
        default_language: Language,
        templates_dir: Result<PathBuf, String>,
    ) -> Self {
        Self {
            current_destination: current_destination.to_path_buf(),
            default_language,
            templates_dir,
            modal: None,
        }
    }

    fn modal(&self) -> Option<&OpenTemplateModal> {
        self.modal.as_ref()
    }

    fn modal_active(&self) -> bool {
        self.modal.is_some()
    }

    fn close(&mut self) {
        self.modal = None;
    }

    fn open_template(&mut self, app: &WatchApp) -> bool {
        let current_language = app.current_problem().and_then(|problem| {
            primary_source_language(&self.current_destination, problem.source.as_ref()?)
        });
        self.modal = Some(OpenTemplateModal::new(
            self.templates_dir.clone(),
            current_language.unwrap_or(self.default_language),
            self.default_language,
        ));
        true
    }

    fn handle_key(
        &mut self,
        key: KeyEvent,
        editor: &mut EditorInputContext<'_>,
    ) -> io::Result<bool> {
        let Some(modal) = self.modal.as_mut() else {
            return Ok(false);
        };
        match modal.handle_key(key) {
            TemplateModalTransition::NotHandled => Ok(false),
            TemplateModalTransition::Handled => Ok(true),
            TemplateModalTransition::Close => {
                self.close();
                Ok(true)
            }
            TemplateModalTransition::Activate(request) => {
                self.open_template_request(request, editor)
            }
        }
    }

    fn open_template_request(
        &mut self,
        request: TemplateRequest,
        editor: &mut EditorInputContext<'_>,
    ) -> io::Result<bool> {
        let resolved = match editor.host.resolve() {
            Ok(editor) => editor,
            Err(error) => {
                self.set_error(error);
                return Ok(true);
            }
        };

        if request.action == TemplateAction::InitializeAndOpen {
            let Some(templates_dir) = request.path.parent() else {
                self.set_error(format!(
                    "source template has no parent directory: {}",
                    request.path.display()
                ));
                return Ok(true);
            };
            let mut reporter = EditorInitializationReporter;
            if let Err(error) = crate::commands::initialize_source_templates_at(
                templates_dir,
                std::slice::from_ref(&request.language),
                &mut reporter,
            ) {
                self.set_error(format!("failed to initialize source template: {error}"));
                return Ok(true);
            }
        }

        match editor.launch(&resolved, &request.path) {
            Ok(()) => self.close(),
            Err(EditorLaunchError::Recoverable(error)) => self.set_error(error),
            Err(EditorLaunchError::TerminalRestore(error)) => {
                return Err(io::Error::other(error));
            }
        }
        Ok(true)
    }

    fn set_error(&mut self, error: String) {
        if let Some(modal) = self.modal.as_mut() {
            modal.error = Some(error);
        }
    }
}

fn contest_editor_target_controller(
    current_destination: &Path,
    config: &Config,
    templates_dir: Result<PathBuf, String>,
) -> EditorTargetController {
    EditorTargetController::new(current_destination, config.defaults.language, templates_dir)
}

#[cfg(test)]
pub(crate) struct ContestTemplateActivationProbe {
    pub(crate) resolved_editor: ResolvedEditor,
    pub(crate) target: PathBuf,
    pub(crate) selected_language: Language,
    pub(crate) default_language: Language,
}

#[cfg(test)]
pub(crate) fn activate_contest_template_with_production_resolver_for_test(
    current_destination: &Path,
    contest: &Contest,
    config: &Config,
    templates_dir: &Path,
) -> io::Result<ContestTemplateActivationProbe> {
    struct ProductionResolvingRecordingHost<'a> {
        config: &'a Config,
        launched: Option<(ResolvedEditor, PathBuf)>,
    }

    impl EditorHost for ProductionResolvingRecordingHost<'_> {
        fn resolve(&mut self) -> Result<ResolvedEditor, String> {
            resolve_editor_from_config(self.config)
        }

        fn launch_external(
            &mut self,
            editor: &ResolvedEditor,
            target: &Path,
        ) -> Result<(), EditorLaunchError> {
            self.launched = Some((editor.clone(), target.to_path_buf()));
            Ok(())
        }

        fn launch_terminal(
            &mut self,
            editor: &ResolvedEditor,
            target: &Path,
        ) -> Result<(), EditorLaunchError> {
            self.launched = Some((editor.clone(), target.to_path_buf()));
            Ok(())
        }
    }

    let mut app = WatchApp::new(contest, vec![0; contest.problems.len()])?;
    let mut controller = contest_editor_target_controller(
        current_destination,
        config,
        Ok(templates_dir.to_path_buf()),
    );
    let (run_tx, _run_rx) = mpsc::channel();
    if !execute_frontend_action(
        &mut app,
        FrontendAction::OpenTemplate,
        TerminalInputContext::new(&run_tx, None, None),
        FrontendActionControllers {
            editor_targets: Some(&mut controller),
            ..FrontendActionControllers::default()
        },
    )? {
        return Err(io::Error::other(
            "Contest Open Template action was not handled",
        ));
    }
    let modal = controller
        .modal()
        .ok_or_else(|| io::Error::other("Contest Open Template modal did not open"))?;
    let selected_language = modal.selected_language();
    let default_language = modal.default_language();
    let mut host = ProductionResolvingRecordingHost {
        config,
        launched: None,
    };
    let mut editor = EditorInputContext {
        host: &mut host,
        discard_input_batch: false,
    };
    controller.handle_key(
        KeyEvent {
            code: KeyCode::Enter,
            kind: KeyEventKind::Press,
            modifiers: terminal::Modifiers::default(),
        },
        &mut editor,
    )?;
    let (resolved_editor, target) = host
        .launched
        .ok_or_else(|| io::Error::other("Contest Template editor was not launched"))?;
    Ok(ContestTemplateActivationProbe {
        resolved_editor,
        target,
        selected_language,
        default_language,
    })
}

struct EditorInitializationReporter;

impl Reporter for EditorInitializationReporter {
    fn report(&mut self, _event: Event<'_>) {}
}

trait SourceCreator {
    fn create(
        &mut self,
        destination: &Path,
        problem_index: &str,
        language: Language,
    ) -> Result<PathBuf, String>;
}

struct DefaultSourceCreator;

impl SourceCreator for DefaultSourceCreator {
    fn create(
        &mut self,
        destination: &Path,
        problem_index: &str,
        language: Language,
    ) -> Result<PathBuf, String> {
        let mut reporter = SourceCreationReporter;
        crate::commands::create_source(destination, problem_index, language, &mut reporter)
            .map_err(|error| error.to_string())
    }
}

struct SourceCreationReporter;

impl Reporter for SourceCreationReporter {
    fn report(&mut self, _event: Event<'_>) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrontendActionAvailability {
    Available,
    Unavailable(&'static str),
}

impl FrontendActionAvailability {
    fn is_available(self) -> bool {
        self == Self::Available
    }
}

fn command_matches(label: &str, query: &str) -> bool {
    let words = label
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>();

    query
        .split_whitespace()
        .map(str::to_lowercase)
        .all(|token| words.iter().any(|word| word.starts_with(&token)))
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct CommandPalette {
    open: bool,
    pub(super) query: String,
    selected: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandPaletteKeyResult {
    NotHandled,
    Handled(bool),
    ExecuteRequested(FrontendAction),
}

impl CommandPalette {
    fn is_active(&self) -> bool {
        self.open
    }

    fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
    }

    fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected = 0;
    }

    pub(super) fn filtered_actions(&self) -> Vec<FrontendAction> {
        FrontendAction::ALL
            .into_iter()
            .filter(|action| command_matches(action.label(), &self.query))
            .collect()
    }

    pub(super) fn selected_action(&self) -> Option<FrontendAction> {
        self.filtered_actions().get(self.selected).copied()
    }

    pub(super) fn is_selected(&self, index: usize) -> bool {
        self.selected == index
    }

    pub(super) fn selected_index(&self) -> usize {
        self.selected
    }

    fn reset_selection(&mut self) {
        self.selected = 0;
    }

    fn select_previous(&mut self) -> bool {
        let count = self.filtered_actions().len();
        if count <= 1 {
            self.selected = 0;
            return false;
        }
        self.selected = if self.selected == 0 {
            count - 1
        } else {
            self.selected.min(count - 1) - 1
        };
        true
    }

    fn select_next(&mut self) -> bool {
        let count = self.filtered_actions().len();
        if count <= 1 {
            self.selected = 0;
            return false;
        }
        self.selected = (self.selected + 1) % count;
        true
    }

    fn remove_last_grapheme(&mut self) -> bool {
        let Some((start, _)) = self.query.grapheme_indices(true).next_back() else {
            return false;
        };
        self.query.truncate(start);
        self.reset_selection();
        true
    }

    fn handle_key(&mut self, key: KeyEvent) -> CommandPaletteKeyResult {
        if !self.is_active() {
            return CommandPaletteKeyResult::NotHandled;
        }
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return CommandPaletteKeyResult::Handled(false);
        }

        match key.code {
            KeyCode::Escape if key.kind == KeyEventKind::Press => {
                self.close();
                CommandPaletteKeyResult::Handled(true)
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => self
                .selected_action()
                .map(CommandPaletteKeyResult::ExecuteRequested)
                .unwrap_or(CommandPaletteKeyResult::Handled(false)),
            KeyCode::Backspace => CommandPaletteKeyResult::Handled(self.remove_last_grapheme()),
            KeyCode::Up => CommandPaletteKeyResult::Handled(self.select_previous()),
            KeyCode::Down => CommandPaletteKeyResult::Handled(self.select_next()),
            KeyCode::Char(character)
                if !key.modifiers.control && !key.modifiers.alt && !key.modifiers.super_key =>
            {
                self.query.push(character);
                self.reset_selection();
                CommandPaletteKeyResult::Handled(true)
            }
            _ => CommandPaletteKeyResult::Handled(false),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SessionExit {
    Quit,
    SwitchContest,
    DisplaySavedContest,
    RefreshContest(RefreshResumeState),
    ReturnToWorkspaceHome,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct RefreshResumeState {
    problem_index: Option<String>,
    /// The file name of the selected source, kept only in memory for this session.
    source_file_name: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct RefreshFrontendState {
    resume: RefreshResumeState,
    error: Option<String>,
}

impl RefreshFrontendState {
    pub(crate) fn after_success(resume: RefreshResumeState) -> Self {
        Self {
            resume,
            error: None,
        }
    }

    pub(crate) fn after_apply_failure(resume: RefreshResumeState, error: String) -> Self {
        Self {
            resume,
            error: Some(error),
        }
    }

    #[cfg(test)]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

impl RefreshResumeState {
    fn capture(app: &WatchApp, destination: &Path) -> Self {
        let Some(problem) = app.current_problem() else {
            return Self::default();
        };
        let problem_index = problem.index.clone();
        let source_file_name = problem
            .source
            .as_ref()
            .filter(|source| source.path() == destination.join(source.name().file_name()))
            .map(|source| source.name().file_name().to_owned());
        Self {
            problem_index: Some(problem_index),
            source_file_name,
        }
    }

    fn apply(&self, app: &mut WatchApp, destination: &Path) {
        let Some(problem_index) = self.problem_index.as_deref() else {
            return;
        };
        let Some(problem) = app
            .problems()
            .iter()
            .position(|problem| problem.index == problem_index)
        else {
            return;
        };
        app.select_problem(problem);

        let Some(file_name) = self.source_file_name.as_deref() else {
            return;
        };
        // Restore the selection only while it is still a source of the same problem under
        // the refreshed labels and still a runnable file. Never fall back to another source.
        let labels = || app.problems().iter().map(|problem| problem.index.as_str());
        let Some(name) = crate::source_name::parse_source_name(labels(), OsStr::new(file_name))
            .filter(|name| name.index() == problem_index)
        else {
            return;
        };
        if !matches!(
            crate::workspace::check_source_file(destination, labels(), &name),
            Ok(crate::workspace::SourceFileCheck::Runnable)
        ) {
            return;
        }
        if let Some(source) = SourceState::new(destination.join(file_name), name) {
            app.source_opened(problem, source);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContestSwitchResolution {
    pub(crate) destination: Option<std::path::PathBuf>,
    pub(crate) error: Option<String>,
    target: Option<ContestSwitchTarget>,
}

impl ContestSwitchResolution {
    pub(crate) fn accepted(destination: std::path::PathBuf) -> Self {
        Self {
            destination: Some(destination),
            error: None,
            target: Some(ContestSwitchTarget::Existing),
        }
    }

    pub(crate) fn missing(destination: std::path::PathBuf) -> Self {
        Self {
            destination: Some(destination),
            error: None,
            target: Some(ContestSwitchTarget::Missing),
        }
    }

    pub(crate) fn repair_required(destination: std::path::PathBuf) -> Self {
        Self {
            destination: Some(destination),
            error: None,
            target: Some(ContestSwitchTarget::RepairRequired),
        }
    }

    pub(crate) fn rejected(destination: Option<std::path::PathBuf>, error: String) -> Self {
        Self {
            destination,
            error: Some(error),
            target: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContestSwitchTarget {
    Existing,
    Missing,
    RepairRequired,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum SwitchContestModalState {
    #[default]
    Input,
    Opening,
    Creating,
    Repairing,
    Failed,
}

impl SwitchContestModalState {
    fn is_running(self) -> bool {
        matches!(self, Self::Opening | Self::Creating | Self::Repairing)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContestSwitchMutation {
    Open,
    Create,
    Repair,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ContestOperationProgress {
    ContestFetching {
        contest_id: String,
    },
    ContestFetched {
        contest_id: String,
        problems: usize,
    },
    ProblemFetching {
        index: String,
        current: usize,
        total: usize,
    },
    ProblemFetched {
        index: String,
        samples: usize,
        external_zip: bool,
    },
    ProblemFetchFailed {
        index: String,
        error: String,
    },
    WorkspaceCreated {
        destination: PathBuf,
    },
    WorkspaceRefreshed {
        destination: PathBuf,
    },
    WorkspaceRepaired {
        destination: PathBuf,
    },
}

impl ContestOperationProgress {
    pub(super) fn display_line(&self) -> String {
        match self {
            Self::ContestFetching { .. } => "Fetching contest...".to_string(),
            Self::ContestFetched {
                contest_id,
                problems,
            } => format!("Found {problems} problems in {contest_id}"),
            Self::ProblemFetching {
                index,
                current,
                total,
            } => format!("[{current}/{total}] Fetching {index}..."),
            Self::ProblemFetched {
                index,
                samples,
                external_zip,
            } => format!(
                "Fetched {index} ({})",
                crate::ui::sample_fetch_summary(*samples, *external_zip)
            ),
            Self::ProblemFetchFailed { index, error } => {
                format!("Failed to fetch {index}: {error}")
            }
            Self::WorkspaceCreated { destination } => {
                format!("Created {}", destination.display())
            }
            Self::WorkspaceRefreshed { .. } => "Contest refreshed".to_string(),
            Self::WorkspaceRepaired { .. } => "Contest repaired".to_string(),
        }
    }
}

fn push_contest_progress(
    history: &mut Vec<ContestOperationProgress>,
    progress: ContestOperationProgress,
) {
    if history.len() == MAX_CONTEST_PROGRESS_HISTORY {
        history.remove(0);
    }
    history.push(progress);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContestSwitchRequest {
    pub(crate) mutation: ContestSwitchMutation,
    pub(crate) contest_id: String,
    pub(crate) destination: PathBuf,
}

pub(crate) type ContestSwitchTask = Arc<
    dyn Fn(ContestSwitchRequest, &mut dyn Reporter) -> Result<(), AppError> + Send + Sync + 'static,
>;

enum ContestOperationMessage {
    Progress(ContestOperationProgress),
    Finished(Result<(), String>),
}

struct ContestOperationReporter {
    tx: Sender<ContestOperationMessage>,
}

impl Reporter for ContestOperationReporter {
    fn report(&mut self, event: Event<'_>) {
        let progress = match event {
            Event::ContestFetching { contest_id } => ContestOperationProgress::ContestFetching {
                contest_id: contest_id.to_owned(),
            },
            Event::ContestFetched {
                contest_id,
                problems,
            } => ContestOperationProgress::ContestFetched {
                contest_id: contest_id.to_owned(),
                problems,
            },
            Event::ProblemFetching {
                index,
                current,
                total,
            } => ContestOperationProgress::ProblemFetching {
                index: index.to_owned(),
                current,
                total,
            },
            Event::ProblemFetched {
                index,
                samples,
                external_zip,
            } => ContestOperationProgress::ProblemFetched {
                index: index.to_owned(),
                samples,
                external_zip,
            },
            Event::ProblemFetchFailed { index, error } => {
                ContestOperationProgress::ProblemFetchFailed {
                    index: index.to_owned(),
                    error: error.to_owned(),
                }
            }
            Event::WorkspaceCreated { destination } => ContestOperationProgress::WorkspaceCreated {
                destination: destination.to_path_buf(),
            },
            Event::WorkspaceRefreshed { destination } => {
                ContestOperationProgress::WorkspaceRefreshed {
                    destination: destination.to_path_buf(),
                }
            }
            Event::WorkspaceRepaired { destination } => {
                ContestOperationProgress::WorkspaceRepaired {
                    destination: destination.to_path_buf(),
                }
            }
            _ => return,
        };

        let _ = self.tx.send(ContestOperationMessage::Progress(progress));
    }
}

struct ActiveContestOperation {
    rx: Receiver<ContestOperationMessage>,
    handle: JoinHandle<()>,
}

struct ContestOpenOperation {
    task: ContestSwitchTask,
    active: Option<ActiveContestOperation>,
}

impl ContestOpenOperation {
    fn new(task: ContestSwitchTask) -> Self {
        Self { task, active: None }
    }

    fn start(&mut self, request: ContestSwitchRequest) -> io::Result<()> {
        if self.active.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a contest switch operation is already running",
            ));
        }

        let (tx, rx) = mpsc::channel();
        let task = Arc::clone(&self.task);
        let thread_name = match request.mutation {
            ContestSwitchMutation::Open => "atc-tui-contest-open",
            ContestSwitchMutation::Create => "atc-tui-contest-create",
            ContestSwitchMutation::Repair => "atc-tui-contest-repair",
        };
        let handle = thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(move || {
                let mut reporter = ContestOperationReporter { tx: tx.clone() };
                let result = task(request, &mut reporter).map_err(|error| error.to_string());
                drop(reporter);
                let _ = tx.send(ContestOperationMessage::Finished(result));
            })?;

        self.active = Some(ActiveContestOperation { rx, handle });
        Ok(())
    }

    fn try_recv(&mut self) -> Option<ContestOperationMessage> {
        let result = self.active.as_ref()?.rx.try_recv();
        match result {
            Ok(ContestOperationMessage::Finished(result)) => {
                let join_result = self.join_active();
                Some(ContestOperationMessage::Finished(match join_result {
                    Ok(()) => result,
                    Err(error) => Err(error.to_string()),
                }))
            }
            Ok(message) => Some(message),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                let result = self.join_active().and_then(|()| {
                    Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "contest switch worker disconnected before reporting completion",
                    ))
                });
                Some(ContestOperationMessage::Finished(
                    result.map_err(|error| error.to_string()),
                ))
            }
        }
    }

    fn join_active(&mut self) -> io::Result<()> {
        let Some(active) = self.active.take() else {
            return Ok(());
        };
        active
            .handle
            .join()
            .map_err(|_| io::Error::other("contest switch worker panicked"))
    }
}

impl Drop for ContestOpenOperation {
    fn drop(&mut self) {
        let _ = self.join_active();
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct SwitchContestModal {
    pub(super) contest_id: String,
    pub(super) destination: Option<std::path::PathBuf>,
    pub(super) error: Option<String>,
    target: Option<ContestSwitchTarget>,
    pub(super) state: SwitchContestModalState,
    pub(super) progress: Vec<ContestOperationProgress>,
    pub(super) mutation: Option<ContestSwitchMutation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContestSwitchKeyResult {
    NotHandled,
    Handled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContestOpenKeyResult {
    NotHandled,
    Handled,
}

/// Contest-independent ID input, resolution, create/repair, progress, and failure flow.
/// Contest switching adds active-contest policy in the thin wrapper below; Workspace Home uses
/// this controller directly and therefore never needs a synthetic current contest.
struct ContestOpenController<'a> {
    modal: Option<SwitchContestModal>,
    resolve: &'a mut dyn FnMut(&str) -> ContestSwitchResolution,
    operation: ContestOpenOperation,
    open_requested: bool,
}

impl<'a> ContestOpenController<'a> {
    fn new(
        resolve: &'a mut dyn FnMut(&str) -> ContestSwitchResolution,
        task: ContestSwitchTask,
    ) -> Self {
        Self {
            modal: None,
            resolve,
            operation: ContestOpenOperation::new(task),
            open_requested: false,
        }
    }

    fn modal(&self) -> Option<&SwitchContestModal> {
        self.modal.as_ref()
    }

    fn modal_active(&self) -> bool {
        self.modal.is_some()
    }

    fn open(&mut self) -> bool {
        if self.modal_active() {
            return false;
        }
        self.modal = Some(SwitchContestModal::default());
        true
    }

    fn escape_dismisses_modal(&self) -> bool {
        self.modal
            .as_ref()
            .is_some_and(|modal| !modal.state.is_running())
    }

    fn refresh_resolution(
        &mut self,
        normalize: &mut dyn FnMut(ContestSwitchResolution) -> ContestSwitchResolution,
    ) {
        let Some(contest_id) = self.modal.as_ref().map(|modal| modal.contest_id.clone()) else {
            return;
        };
        let resolution = normalize((self.resolve)(&contest_id));
        let modal = self.modal.as_mut().expect("modal must still exist");
        modal.mutation = None;
        Self::apply_resolution(modal, resolution);
    }

    fn apply_resolution(modal: &mut SwitchContestModal, resolution: ContestSwitchResolution) {
        modal.destination = resolution.destination;
        modal.error = resolution.error;
        modal.target = resolution.target;
    }

    fn refresh_resolution_for_confirmation(
        &mut self,
        normalize: &mut dyn FnMut(ContestSwitchResolution) -> ContestSwitchResolution,
    ) -> bool {
        let Some(modal) = self.modal.as_ref() else {
            return false;
        };
        let contest_id = modal.contest_id.clone();
        let displayed_destination = modal.destination.clone();
        let displayed_error = modal.error.clone();
        let displayed_target = modal.target;
        let retrying = modal.state == SwitchContestModalState::Failed;

        let resolution = normalize((self.resolve)(&contest_id));
        let unchanged = displayed_destination == resolution.destination
            && displayed_target == resolution.target
            && (retrying || displayed_error == resolution.error);

        let modal = self.modal.as_mut().expect("modal must still exist");
        modal.state = SwitchContestModalState::Input;
        modal.progress.clear();
        modal.mutation = None;
        Self::apply_resolution(modal, resolution);
        unchanged
    }

    fn remove_last_grapheme(&mut self) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        if let Some((start, _)) = modal.contest_id.grapheme_indices(true).next_back() {
            modal.contest_id.truncate(start);
        }
    }

    fn resume_editing(&mut self) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        if modal.state == SwitchContestModalState::Failed {
            modal.state = SwitchContestModalState::Input;
            modal.error = None;
            modal.progress.clear();
            modal.mutation = None;
        }
    }

    fn handle_key(
        &mut self,
        key: KeyEvent,
        normalize: &mut dyn FnMut(ContestSwitchResolution) -> ContestSwitchResolution,
        is_current_destination: &mut dyn FnMut(&Path) -> bool,
    ) -> ContestOpenKeyResult {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return if self.modal_active() {
                ContestOpenKeyResult::Handled
            } else {
                ContestOpenKeyResult::NotHandled
            };
        }

        if !self.modal_active() {
            return ContestOpenKeyResult::NotHandled;
        }
        if self
            .modal
            .as_ref()
            .is_some_and(|modal| modal.state.is_running())
        {
            return ContestOpenKeyResult::Handled;
        }
        if self
            .modal
            .as_ref()
            .is_some_and(|modal| modal.state == SwitchContestModalState::Failed)
            && !matches!(
                key.code,
                KeyCode::Enter | KeyCode::Escape | KeyCode::Backspace | KeyCode::Char(_)
            )
        {
            return ContestOpenKeyResult::Handled;
        }

        match key.code {
            KeyCode::Escape if key.kind == KeyEventKind::Press => {
                self.modal = None;
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                if !self.refresh_resolution_for_confirmation(normalize) {
                    return ContestOpenKeyResult::Handled;
                }
                let accepted_destination = self.modal.as_ref().and_then(|modal| {
                    modal
                        .target
                        .filter(|_| modal.error.is_none())
                        .and(modal.destination.as_deref())
                });
                if accepted_destination.is_some_and(is_current_destination) {
                    self.modal = None;
                } else if accepted_destination.is_some() {
                    match self.modal.as_ref().and_then(|modal| modal.target) {
                        Some(ContestSwitchTarget::Existing) => {
                            let modal = self.modal.as_ref().expect("modal must exist");
                            let request = ContestSwitchRequest {
                                mutation: ContestSwitchMutation::Open,
                                contest_id: modal.contest_id.clone(),
                                destination: modal
                                    .destination
                                    .clone()
                                    .expect("existing target must have a destination"),
                            };
                            match self.operation.start(request) {
                                Ok(()) => {
                                    let modal = self.modal.as_mut().expect("modal must exist");
                                    modal.state = SwitchContestModalState::Opening;
                                    modal.error = None;
                                    modal.mutation = Some(ContestSwitchMutation::Open);
                                }
                                Err(error) => {
                                    let modal = self.modal.as_mut().expect("modal must exist");
                                    modal.state = SwitchContestModalState::Failed;
                                    modal.error = Some(error.to_string());
                                    modal.mutation = Some(ContestSwitchMutation::Open);
                                }
                            }
                        }
                        Some(ContestSwitchTarget::Missing) => {
                            let modal = self.modal.as_ref().expect("modal must exist");
                            let request = ContestSwitchRequest {
                                mutation: ContestSwitchMutation::Create,
                                contest_id: modal.contest_id.clone(),
                                destination: modal
                                    .destination
                                    .clone()
                                    .expect("missing target must have a destination"),
                            };
                            match self.operation.start(request) {
                                Ok(()) => {
                                    let modal = self.modal.as_mut().expect("modal must exist");
                                    modal.state = SwitchContestModalState::Creating;
                                    modal.error = None;
                                    modal.mutation = Some(ContestSwitchMutation::Create);
                                }
                                Err(error) => {
                                    let modal = self.modal.as_mut().expect("modal must exist");
                                    modal.state = SwitchContestModalState::Failed;
                                    modal.error = Some(error.to_string());
                                    modal.mutation = Some(ContestSwitchMutation::Create);
                                }
                            }
                        }
                        Some(ContestSwitchTarget::RepairRequired) => {
                            let modal = self.modal.as_ref().expect("modal must exist");
                            let request = ContestSwitchRequest {
                                mutation: ContestSwitchMutation::Repair,
                                contest_id: modal.contest_id.clone(),
                                destination: modal
                                    .destination
                                    .clone()
                                    .expect("repair target must have a destination"),
                            };
                            match self.operation.start(request) {
                                Ok(()) => {
                                    let modal = self.modal.as_mut().expect("modal must exist");
                                    modal.state = SwitchContestModalState::Repairing;
                                    modal.error = None;
                                    modal.mutation = Some(ContestSwitchMutation::Repair);
                                }
                                Err(error) => {
                                    let modal = self.modal.as_mut().expect("modal must exist");
                                    modal.state = SwitchContestModalState::Failed;
                                    modal.error = Some(error.to_string());
                                    modal.mutation = Some(ContestSwitchMutation::Repair);
                                }
                            }
                        }
                        None => {}
                    }
                }
            }
            KeyCode::Backspace => {
                self.resume_editing();
                self.remove_last_grapheme();
                self.refresh_resolution(normalize);
            }
            KeyCode::Char(character)
                if !key.modifiers.control && !key.modifiers.alt && !key.modifiers.super_key =>
            {
                self.resume_editing();
                if let Some(modal) = self.modal.as_mut() {
                    modal.contest_id.push(character);
                }
                self.refresh_resolution(normalize);
            }
            _ => {}
        }
        ContestOpenKeyResult::Handled
    }

    fn handle_operation_messages(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..MAX_MESSAGES_PER_TICK {
            match self.operation.try_recv() {
                Some(ContestOperationMessage::Progress(progress)) => {
                    if let Some(modal) = self.modal.as_mut()
                        && modal.state.is_running()
                    {
                        push_contest_progress(&mut modal.progress, progress);
                        changed = true;
                    }
                }
                Some(ContestOperationMessage::Finished(Ok(()))) => {
                    self.open_requested = true;
                    changed = true;
                    break;
                }
                Some(ContestOperationMessage::Finished(Err(error))) => {
                    self.fail_open(error);
                    changed = true;
                    break;
                }
                None => break,
            }
        }
        changed
    }

    fn fail_open(&mut self, error: String) {
        self.open_requested = false;
        if let Some(modal) = self.modal.as_mut() {
            modal.state = SwitchContestModalState::Failed;
            modal.error = Some(error);
        }
    }
}

struct ContestSwitchController<'a> {
    workspace_available: bool,
    current_destination: &'a Path,
    same_existing_destination: fn(&Path, &Path) -> io::Result<bool>,
    open_contest: ContestOpenController<'a>,
    switch_requested: bool,
}

impl<'a> std::ops::Deref for ContestSwitchController<'a> {
    type Target = ContestOpenController<'a>;

    fn deref(&self) -> &Self::Target {
        &self.open_contest
    }
}

impl std::ops::DerefMut for ContestSwitchController<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.open_contest
    }
}

impl<'a> ContestSwitchController<'a> {
    fn new(
        context: &AppContext,
        current_destination: &'a Path,
        resolve: &'a mut dyn FnMut(&str) -> ContestSwitchResolution,
        switch_task: ContestSwitchTask,
    ) -> Self {
        Self::new_with_identity_check(
            context,
            current_destination,
            resolve,
            switch_task,
            existing_destinations_have_same_identity,
        )
    }

    fn new_with_identity_check(
        context: &AppContext,
        current_destination: &'a Path,
        resolve: &'a mut dyn FnMut(&str) -> ContestSwitchResolution,
        switch_task: ContestSwitchTask,
        same_existing_destination: fn(&Path, &Path) -> io::Result<bool>,
    ) -> Self {
        Self {
            workspace_available: context.workspace_root().is_some(),
            current_destination,
            same_existing_destination,
            open_contest: ContestOpenController::new(resolve, switch_task),
            switch_requested: false,
        }
    }

    fn modal(&self) -> Option<&SwitchContestModal> {
        self.open_contest.modal()
    }

    fn modal_active(&self) -> bool {
        self.open_contest.modal_active()
    }

    fn open(&mut self) -> bool {
        if !self.workspace_available {
            return false;
        }
        self.open_contest.open()
    }

    fn escape_dismisses_modal(&self) -> bool {
        self.open_contest.escape_dismisses_modal()
    }

    fn normalize_resolution_for_switch(
        mut resolution: ContestSwitchResolution,
        current_destination: &Path,
        same_existing_destination: fn(&Path, &Path) -> io::Result<bool>,
    ) -> ContestSwitchResolution {
        if resolution.target == Some(ContestSwitchTarget::RepairRequired)
            && let Some(destination) = resolution.destination.as_deref()
        {
            match same_existing_destination(destination, current_destination) {
                Ok(true) => {
                    resolution.target = None;
                    resolution.error = Some(
                        "Cannot repair the active contest from Switch Contest yet.".to_string(),
                    );
                }
                Ok(false) => {}
                Err(error) => {
                    resolution.target = None;
                    resolution.error = Some(format!(
                        "Cannot determine whether the repair target is the active contest: {error}"
                    ));
                }
            }
        }
        resolution
    }

    #[cfg(test)]
    fn refresh_resolution(&mut self) {
        let current_destination = self.current_destination;
        let same_existing_destination = self.same_existing_destination;
        let mut normalize = |resolution| {
            Self::normalize_resolution_for_switch(
                resolution,
                current_destination,
                same_existing_destination,
            )
        };
        self.open_contest.refresh_resolution(&mut normalize);
    }

    fn handle_key(&mut self, key: KeyEvent) -> ContestSwitchKeyResult {
        if !self.modal_active() {
            return if FrontendAction::from_shortcut(key) == Some(FrontendAction::SwitchContest)
                && self.open()
            {
                ContestSwitchKeyResult::Handled
            } else {
                ContestSwitchKeyResult::NotHandled
            };
        }

        let current_destination = self.current_destination;
        let same_existing_destination = self.same_existing_destination;
        let mut normalize = |resolution| {
            Self::normalize_resolution_for_switch(
                resolution,
                current_destination,
                same_existing_destination,
            )
        };
        let mut is_current = |destination: &Path| destination == current_destination;
        match self
            .open_contest
            .handle_key(key, &mut normalize, &mut is_current)
        {
            ContestOpenKeyResult::NotHandled => ContestSwitchKeyResult::NotHandled,
            ContestOpenKeyResult::Handled => ContestSwitchKeyResult::Handled,
        }
    }

    fn handle_operation_messages(&mut self) -> bool {
        let changed = self.open_contest.handle_operation_messages();
        if self.open_contest.open_requested {
            self.switch_requested = true;
        }
        changed
    }
}

pub(crate) type RefreshContestTask =
    Arc<dyn Fn(&mut dyn Reporter) -> Result<(), AppError> + Send + Sync + 'static>;
pub(crate) type RefreshPreparedCheck =
    Arc<dyn Fn() -> Result<bool, String> + Send + Sync + 'static>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RefreshContestModalState {
    Running,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RefreshContestModal {
    pub(super) contest_id: String,
    pub(super) state: RefreshContestModalState,
    pub(super) progress: Vec<ContestOperationProgress>,
    pub(super) error: Option<String>,
}

struct RefreshContestOperation {
    task: RefreshContestTask,
    active: Option<ActiveContestOperation>,
}

impl RefreshContestOperation {
    fn new(task: RefreshContestTask) -> Self {
        Self { task, active: None }
    }

    fn start(&mut self) -> io::Result<()> {
        if self.active.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a contest refresh operation is already running",
            ));
        }

        let (tx, rx) = mpsc::channel();
        let task = Arc::clone(&self.task);
        let handle = thread::Builder::new()
            .name("atc-tui-contest-refresh".to_string())
            .spawn(move || {
                let mut reporter = ContestOperationReporter { tx: tx.clone() };
                let result = task(&mut reporter).map_err(|error| error.to_string());
                drop(reporter);
                let _ = tx.send(ContestOperationMessage::Finished(result));
            })?;

        self.active = Some(ActiveContestOperation { rx, handle });
        Ok(())
    }

    fn try_recv(&mut self) -> Option<ContestOperationMessage> {
        let result = self.active.as_ref()?.rx.try_recv();
        match result {
            Ok(ContestOperationMessage::Finished(result)) => {
                let join_result = self.join_active();
                Some(ContestOperationMessage::Finished(match join_result {
                    Ok(()) => result,
                    Err(error) => Err(error.to_string()),
                }))
            }
            Ok(message) => Some(message),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                let result = self.join_active().and_then(|()| {
                    Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "contest refresh worker disconnected before reporting completion",
                    ))
                });
                Some(ContestOperationMessage::Finished(
                    result.map_err(|error| error.to_string()),
                ))
            }
        }
    }

    fn join_active(&mut self) -> io::Result<()> {
        let Some(active) = self.active.take() else {
            return Ok(());
        };
        active
            .handle
            .join()
            .map_err(|_| io::Error::other("contest refresh worker panicked"))
    }
}

impl Drop for RefreshContestOperation {
    fn drop(&mut self) {
        let _ = self.join_active();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefreshContestKeyResult {
    NotHandled,
    Handled,
}

struct RefreshContestController {
    contest_id: String,
    modal: Option<RefreshContestModal>,
    operation: RefreshContestOperation,
    prepared_check: RefreshPreparedCheck,
    refresh_requested: bool,
}

impl RefreshContestController {
    fn new(
        contest_id: &str,
        task: RefreshContestTask,
        prepared_check: RefreshPreparedCheck,
        initial_error: Option<String>,
    ) -> Self {
        Self {
            contest_id: contest_id.to_owned(),
            modal: initial_error.map(|error| RefreshContestModal {
                contest_id: contest_id.to_owned(),
                state: RefreshContestModalState::Failed,
                progress: Vec::new(),
                error: Some(error),
            }),
            operation: RefreshContestOperation::new(task),
            prepared_check,
            refresh_requested: false,
        }
    }

    fn modal(&self) -> Option<&RefreshContestModal> {
        self.modal.as_ref()
    }

    fn modal_active(&self) -> bool {
        self.modal.is_some()
    }

    fn modal_is_running(&self) -> bool {
        self.modal
            .as_ref()
            .is_some_and(|modal| modal.state == RefreshContestModalState::Running)
    }

    fn open(&mut self, app: &WatchApp) -> bool {
        if self.modal_active() {
            return false;
        }
        self.start(app)
    }

    fn start(&mut self, app: &WatchApp) -> bool {
        self.refresh_requested = false;
        if app.has_user_input_edits() {
            self.fail(REFRESH_EDIT_NOTICE.to_string());
            return true;
        }
        self.modal = Some(RefreshContestModal {
            contest_id: self.contest_id.clone(),
            state: RefreshContestModalState::Running,
            progress: Vec::new(),
            error: None,
        });
        if let Err(error) = self.operation.start() {
            let modal = self.modal.as_mut().expect("refresh modal must exist");
            modal.state = RefreshContestModalState::Failed;
            modal.error = Some(error.to_string());
        }
        true
    }

    fn handle_key(&mut self, key: KeyEvent, app: &WatchApp) -> RefreshContestKeyResult {
        if !self.modal_active() {
            return RefreshContestKeyResult::NotHandled;
        }
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return RefreshContestKeyResult::Handled;
        }
        if self.modal_is_running() {
            return RefreshContestKeyResult::Handled;
        }

        match key.code {
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                self.start(app);
            }
            KeyCode::Escape if key.kind == KeyEventKind::Press => {
                self.modal = None;
            }
            _ => {}
        }
        RefreshContestKeyResult::Handled
    }

    fn fail(&mut self, error: String) {
        let modal = self.modal.get_or_insert_with(|| RefreshContestModal {
            contest_id: self.contest_id.clone(),
            state: RefreshContestModalState::Failed,
            progress: Vec::new(),
            error: None,
        });
        modal.state = RefreshContestModalState::Failed;
        modal.error = Some(error);
    }

    fn handle_operation_messages(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..MAX_MESSAGES_PER_TICK {
            match self.operation.try_recv() {
                Some(ContestOperationMessage::Progress(progress)) => {
                    if let Some(modal) = self.modal.as_mut()
                        && modal.state == RefreshContestModalState::Running
                    {
                        push_contest_progress(&mut modal.progress, progress);
                        changed = true;
                    }
                }
                Some(ContestOperationMessage::Finished(Ok(()))) => {
                    match (self.prepared_check)() {
                        Ok(true) => self.refresh_requested = true,
                        Ok(false) => self.fail(
                            "refresh preparation completed without retained prepared data"
                                .to_string(),
                        ),
                        Err(error) => self.fail(error),
                    }
                    changed = true;
                    break;
                }
                Some(ContestOperationMessage::Finished(Err(error))) => {
                    self.fail(error);
                    changed = true;
                    break;
                }
                None => break,
            }
        }
        changed
    }
}

fn existing_destinations_have_same_identity(left: &Path, right: &Path) -> io::Result<bool> {
    if left == right {
        return Ok(true);
    }

    let left = std::fs::canonicalize(left).map_err(|error| {
        let kind = error.kind();
        io::Error::new(
            kind,
            format!(
                "failed to resolve repair target {}: {error}",
                left.display()
            ),
        )
    })?;
    let right = std::fs::canonicalize(right).map_err(|error| {
        let kind = error.kind();
        io::Error::new(
            kind,
            format!(
                "failed to resolve active contest {}: {error}",
                right.display()
            ),
        )
    })?;
    Ok(left == right)
}

#[derive(Clone, Copy)]
pub(crate) struct StressSetupContext<'a> {
    destination: &'a Path,
    contest: &'a Contest,
}

impl<'a> StressSetupContext<'a> {
    pub(crate) fn new(destination: &'a Path, contest: &'a Contest) -> Self {
        Self {
            destination,
            contest,
        }
    }
}

pub(crate) struct SessionChannels<'a> {
    message_rx: &'a Receiver<Message>,
    run_tx: &'a Sender<RunWorkerCommand>,
    detail_analysis_tx: &'a Sender<DetailAnalysisCommand>,
    detail_analysis_rx: &'a Receiver<DetailAnalysisResult>,
}

impl<'a> SessionChannels<'a> {
    pub(crate) fn new(
        message_rx: &'a Receiver<Message>,
        run_tx: &'a Sender<RunWorkerCommand>,
        detail_analysis_tx: &'a Sender<DetailAnalysisCommand>,
        detail_analysis_rx: &'a Receiver<DetailAnalysisResult>,
    ) -> Self {
        Self {
            message_rx,
            run_tx,
            detail_analysis_tx,
            detail_analysis_rx,
        }
    }
}

pub(crate) struct SessionRuntime<'a> {
    current_destination: &'a Path,
    config: &'a Config,
    auth: Arc<SessionAuth>,
    stress_setup: StressSetupContext<'a>,
    sample_counts: Vec<usize>,
    stress_cases: Vec<Option<crate::model::Sample>>,
    stress_load_errors: Vec<Option<String>>,
    user_inputs: Vec<app::UserInputState>,
    execution: SessionExecution<'a>,
}

pub(crate) struct SessionExecution<'a> {
    channels: SessionChannels<'a>,
    submissions: &'a mut SubmissionHub,
    run_generation: RunGeneration,
    run_view: run_results::RunView,
}

impl<'a> SessionExecution<'a> {
    pub(crate) fn new(
        channels: SessionChannels<'a>,
        submissions: &'a mut SubmissionHub,
        run_generation: RunGeneration,
        run_view: run_results::RunView,
    ) -> Self {
        Self {
            channels,
            submissions,
            run_generation,
            run_view,
        }
    }
}

pub(crate) struct SessionFrontend<R> {
    refresh_state: Option<RefreshFrontendState>,
    resolve_contest_switch: R,
    contest_switch_task: ContestSwitchTask,
    refresh_task: RefreshContestTask,
    refresh_prepared_check: RefreshPreparedCheck,
    saved_view: Option<SavedViewFrontend>,
    debug: Option<Rc<RefCell<debug_hub::DebugHub>>>,
}

#[derive(Clone)]
pub(crate) struct SavedSource {
    pub(crate) target: message::RunTarget,
    pub(crate) path: std::path::PathBuf,
    pub(crate) name: crate::source_name::SourceName,
}

pub(crate) enum SavedViewEvent {
    Poll { blocked: bool },
    ManualCommit,
}

pub(crate) enum SavedViewUpdate {
    Status(Option<Arc<str>>),
    Select(SavedSource),
    Switch,
}

pub(crate) struct SavedViewFrontend {
    pub(crate) initial_source: Option<SavedSource>,
    pub(crate) update: Box<dyn FnMut(SavedViewEvent) -> SavedViewUpdate>,
}

impl SavedViewFrontend {
    pub(crate) fn initialize(&mut self, app: &mut WatchApp, destination: &Path) {
        app.saved_view_enabled = true;
        if let Some(source) = self.initial_source.take() {
            app.select_saved_source(source, destination);
            app.take_entered();
        }
    }
}

impl<R> SessionFrontend<R> {
    pub(crate) fn new(
        refresh_state: Option<RefreshFrontendState>,
        resolve_contest_switch: R,
        contest_switch_task: ContestSwitchTask,
        refresh_task: RefreshContestTask,
        refresh_prepared_check: RefreshPreparedCheck,
    ) -> Self {
        Self {
            refresh_state,
            resolve_contest_switch,
            contest_switch_task,
            refresh_task,
            refresh_prepared_check,
            saved_view: None,
            debug: None,
        }
    }

    pub(crate) fn with_saved_view(mut self, saved_view: Option<SavedViewFrontend>) -> Self {
        self.saved_view = saved_view;
        self
    }

    pub(crate) fn with_debug(mut self, debug: Rc<RefCell<debug_hub::DebugHub>>) -> Self {
        self.debug = Some(debug);
        self
    }

    #[cfg(test)]
    pub(crate) fn take_saved_view(&mut self) -> Option<SavedViewFrontend> {
        self.saved_view.take()
    }

    #[cfg(test)]
    pub(crate) fn take_debug(&mut self) -> Option<Rc<RefCell<debug_hub::DebugHub>>> {
        self.debug.take()
    }
}

impl<'a> SessionRuntime<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        current_destination: &'a Path,
        config: &'a Config,
        auth: Arc<SessionAuth>,
        contest: &'a Contest,
        sample_counts: Vec<usize>,
        stress_cases: Vec<Option<crate::model::Sample>>,
        stress_load_errors: Vec<Option<String>>,
        user_inputs: Vec<app::UserInputState>,
        execution: SessionExecution<'a>,
    ) -> Self {
        Self {
            current_destination,
            config,
            auth,
            stress_setup: StressSetupContext::new(current_destination, contest),
            sample_counts,
            stress_cases,
            stress_load_errors,
            user_inputs,
            execution,
        }
    }
}

#[derive(Clone, Copy)]
struct TerminalInputContext<'a> {
    run_tx: &'a Sender<RunWorkerCommand>,
    stress_setup: Option<StressSetupContext<'a>>,
    current_destination: Option<&'a Path>,
}

impl<'a> TerminalInputContext<'a> {
    fn new(
        run_tx: &'a Sender<RunWorkerCommand>,
        current_destination: Option<&'a Path>,
        stress_setup: Option<StressSetupContext<'a>>,
    ) -> Self {
        Self {
            run_tx,
            stress_setup,
            current_destination,
        }
    }
}

struct FrontendInputContext<'run, 'controller, 'resolver, 'palette, 'editor> {
    terminal: TerminalInputContext<'run>,
    contest_switch: Option<&'controller mut ContestSwitchController<'resolver>>,
    contest_refresh: Option<&'controller mut RefreshContestController>,
    return_home_requested: Option<&'controller mut bool>,
    command_palette: Option<&'palette mut CommandPalette>,
    open_source: Option<OpenSourceInputContext<'palette>>,
    submit: Option<SubmitInputContext<'palette>>,
    editor_targets: Option<&'palette mut EditorTargetController>,
    editor: Option<EditorInputContext<'editor>>,
    debug: Option<debug_keys::DebugInput<'controller>>,
}

struct OpenSourceInputContext<'a> {
    controller: &'a mut OpenSourceController,
    creator: &'a mut dyn SourceCreator,
}

struct SubmitInputContext<'a> {
    controller: &'a mut SubmitController,
    hub: &'a mut SubmissionHub,
}

struct StressInitializationReporter;

impl Reporter for StressInitializationReporter {
    fn report(&mut self, event: Event<'_>) {
        match event {
            Event::StressFileCreated { .. }
            | Event::StressFileExists { .. }
            | Event::StressFilesAlreadyInitialized { .. } => {}
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DetailScrollbarDrag {
    identity: DetailScrollbarStableIdentity,
    coordinate: DragCoordinate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragCoordinate {
    Cells {
        grab_offset: u16,
    },
    Pixels {
        grab_offset_px: u64,
        generation: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailFoldAnimationTarget {
    Expanded,
    Collapsed,
}

impl DetailFoldAnimationTarget {
    fn expanded_fraction(self) -> f64 {
        match self {
            Self::Expanded => 1.0,
            Self::Collapsed => 0.0,
        }
    }

    fn reversed(self) -> Self {
        match self {
            Self::Expanded => Self::Collapsed,
            Self::Collapsed => Self::Expanded,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct DetailFoldAnimation {
    kind: detail::DetailSectionKind,
    target: DetailFoldAnimationTarget,
    started_at: Instant,
    start_fraction: f64,
    detail_revision: u64,
}

impl DetailFoldAnimation {
    fn new(
        kind: detail::DetailSectionKind,
        target: DetailFoldAnimationTarget,
        started_at: Instant,
        start_fraction: f64,
        detail_revision: u64,
    ) -> Self {
        Self {
            kind,
            target,
            started_at,
            start_fraction,
            detail_revision,
        }
    }

    fn expanded_fraction(self, now: Instant) -> f64 {
        let progress = now.saturating_duration_since(self.started_at).as_secs_f64()
            / DETAIL_FOLD_ANIMATION_DURATION.as_secs_f64();
        let progress = progress.clamp(0.0, 1.0);
        self.start_fraction + (self.target.expanded_fraction() - self.start_fraction) * progress
    }

    fn is_finished(self, now: Instant) -> bool {
        now.saturating_duration_since(self.started_at) >= DETAIL_FOLD_ANIMATION_DURATION
    }
}

#[derive(Debug, Default)]
struct DetailScrollbarDragState {
    active: Option<DetailScrollbarDrag>,
    hover_position: Option<(u16, u16)>,
    fold_animation: Option<DetailFoldAnimation>,
}

impl DetailScrollbarDragState {
    fn cancel(&mut self) {
        self.active = None;
    }

    /// Whether the scrollbar is dragged, or a section folds or unfolds.
    fn is_moving(&self) -> bool {
        self.active.is_some() || self.fold_animation.is_some()
    }

    fn clear_hover(&mut self) {
        self.hover_position = None;
    }

    fn update_hover(
        &mut self,
        pointer: PointerEvent,
        render_info: &view::RenderInfo,
        mouse_mode: MouseMode,
        detail_revision: u64,
    ) -> bool {
        let Some(position) = project_pointer_to_cells(pointer, mouse_mode) else {
            return false;
        };
        let hover_target = |position: (u16, u16)| {
            let action = render_info
                .user_input_detail_action_at(detail_revision, position.0, position.1)
                .map(|target| target.action);
            let header = render_info
                .detail_section_header_at(detail_revision, position.0, position.1)
                .map(|header| header.kind);
            let tab = render_info
                .detail_tab_at(detail_revision, position.0, position.1)
                .map(|target| target.tab);
            let new_input = render_info
                .new_input_area
                .is_some_and(|area| contains(area, position.0, position.1));
            let delete = render_info.cases_row_targets.iter().find_map(|target| {
                if let view::CasesRowAction::DeleteUserInput(id) = target.action
                    && target.revision == detail_revision
                    && contains(target.area, position.0, position.1)
                {
                    Some(id)
                } else {
                    None
                }
            });
            (action, header, tab, new_input, delete)
        };
        let previous = self.hover_position.map(hover_target);
        let next = hover_target(position);
        self.hover_position = Some(position);
        previous != Some(next)
    }

    fn toggle_fold_animation(
        &mut self,
        app: &mut WatchApp,
        kind: detail::DetailSectionKind,
        now: Instant,
    ) {
        if let Some(animation) = self
            .fold_animation
            .filter(|animation| animation.kind == kind)
        {
            let start_fraction = animation.expanded_fraction(now);
            let target = animation.target.reversed();
            app.invalidate_detail_animation();
            self.fold_animation = Some(DetailFoldAnimation::new(
                kind,
                target,
                now,
                start_fraction,
                app.detail_revision(),
            ));
            return;
        }

        self.finish_fold_animation(app);
        let collapsed = app.detail_fold_state().is_collapsed(kind);
        let (start_fraction, target) = if collapsed {
            app.toggle_detail_section(kind);
            (0.0, DetailFoldAnimationTarget::Expanded)
        } else {
            app.invalidate_detail_animation();
            (1.0, DetailFoldAnimationTarget::Collapsed)
        };
        self.fold_animation = Some(DetailFoldAnimation::new(
            kind,
            target,
            now,
            start_fraction,
            app.detail_revision(),
        ));
    }

    fn fold_animation_frame(
        &self,
        app: &WatchApp,
        now: Instant,
    ) -> Option<detail::DetailFoldAnimationFrame> {
        self.fold_animation
            .filter(|animation| animation.detail_revision == app.detail_revision())
            .map(|animation| detail::DetailFoldAnimationFrame {
                kind: animation.kind,
                expanded_fraction: animation.expanded_fraction(now),
            })
    }

    fn advance_fold_animation(&mut self, app: &mut WatchApp, now: Instant) -> bool {
        let Some(animation) = self.fold_animation else {
            return false;
        };
        if animation.detail_revision != app.detail_revision() {
            self.fold_animation = None;
            return false;
        }
        if !animation.is_finished(now) {
            return true;
        }

        self.finish_fold_animation(app);
        true
    }

    fn finish_fold_animation(&mut self, app: &mut WatchApp) -> bool {
        let Some(animation) = self.fold_animation.take() else {
            return false;
        };
        let should_be_collapsed = animation.target == DetailFoldAnimationTarget::Collapsed;
        if app.detail_fold_state().is_collapsed(animation.kind) != should_be_collapsed {
            app.toggle_detail_section(animation.kind);
        }
        true
    }

    fn reconcile_render_info(&mut self, render_info: &view::RenderInfo) {
        if self.active.is_some_and(|drag| {
            render_info
                .detail_scrollbar
                .as_ref()
                .is_none_or(|scrollbar| scrollbar.identity != drag.identity)
        }) {
            self.cancel();
        }
    }
}

fn send_run_worker_command(
    run_tx: &Sender<RunWorkerCommand>,
    command: RunWorkerCommand,
) -> io::Result<()> {
    run_tx.send(command).map_err(|_| {
        io::Error::new(
            io::ErrorKind::BrokenPipe,
            "run worker request channel disconnected",
        )
    })
}

fn send_run_request(run_tx: &Sender<RunWorkerCommand>, request: RunRequest) -> io::Result<()> {
    send_run_worker_command(run_tx, RunWorkerCommand::Run(request))
}

fn queue_problem_run(
    app: &mut WatchApp,
    problem: usize,
    run_tx: &Sender<RunWorkerCommand>,
) -> io::Result<bool> {
    let Some(request) = app.queue_run(problem) else {
        return Ok(false);
    };

    send_run_request(run_tx, request)?;

    Ok(true)
}

fn queue_problem_stress(
    app: &mut WatchApp,
    problem: usize,
    run_tx: &Sender<RunWorkerCommand>,
    setup: StressSetupContext<'_>,
) -> io::Result<bool> {
    queue_problem_stress_with_seed(app, problem, run_tx, setup, crate::stress::automatic_seed)
}

fn queue_problem_stress_with_seed(
    app: &mut WatchApp,
    problem: usize,
    run_tx: &Sender<RunWorkerCommand>,
    setup: StressSetupContext<'_>,
    automatic_seed: impl FnOnce() -> io::Result<u64>,
) -> io::Result<bool> {
    let Some(canonical_problem) = setup.contest.problems.get(problem) else {
        return Ok(app.set_stress_setup_error(
            problem,
            "selected problem is missing from contest metadata".to_string(),
        ));
    };

    let status = match crate::commands::stress::inspect_stress_files_at(
        setup.destination,
        canonical_problem,
    ) {
        Ok(status) => status,
        Err(error) => return Ok(app.set_stress_setup_error(problem, error.to_string())),
    };

    if !status.is_ready() {
        return Ok(app.set_stress_setup_required(
            problem,
            status.generator_missing,
            status.brute_missing,
        ));
    }

    let setup_cleared = app.clear_stress_setup(problem);
    let base_seed = automatic_seed()?;
    let Some(request) = app.queue_stress(problem, base_seed) else {
        return Ok(setup_cleared);
    };

    send_run_request(run_tx, request)?;

    Ok(true)
}

fn initialize_problem_stress(
    app: &mut WatchApp,
    problem: usize,
    setup: StressSetupContext<'_>,
) -> bool {
    if !app.stress_setup_required(problem) {
        return false;
    }

    let Some(canonical_problem) = setup.contest.problems.get(problem) else {
        return app.set_stress_setup_error(
            problem,
            "selected problem is missing from contest metadata".to_string(),
        );
    };

    let mut reporter = StressInitializationReporter;
    match crate::commands::stress::initialize_stress_files_at(
        setup.destination,
        canonical_problem,
        &mut reporter,
    ) {
        Ok(()) => app.set_stress_setup_initialized(problem),
        Err(error) => app.set_stress_setup_error(problem, error.to_string()),
    }
}

#[cfg(test)]
fn handle_messages(
    app: &mut WatchApp,
    message_rx: &Receiver<Message>,
    run_tx: &Sender<RunWorkerCommand>,
) -> io::Result<bool> {
    handle_messages_with_destination(app, message_rx, run_tx, None)
}

#[cfg(test)]
fn handle_messages_with_destination(
    app: &mut WatchApp,
    message_rx: &Receiver<Message>,
    run_tx: &Sender<RunWorkerCommand>,
    current_destination: Option<&Path>,
) -> io::Result<bool> {
    handle_view_messages(app, message_rx, run_tx, current_destination, false)
}

fn handle_view_messages(
    app: &mut WatchApp,
    message_rx: &Receiver<Message>,
    run_tx: &Sender<RunWorkerCommand>,
    current_destination: Option<&Path>,
    command_palette_open: bool,
) -> io::Result<bool> {
    let mut changed = false;

    for _ in 0..MAX_MESSAGES_PER_TICK {
        match message_rx.try_recv() {
            Ok(Message::ExecutionChanged) => {
                // Stop Stress uses the result store even when the execution projection
                // has not visibly changed (for example, accepting a provisional queue entry).
                changed |= app.apply_execution_updates() || command_palette_open;
            }
            Ok(Message::RunRejected {
                target,
                run_id,
                error,
            }) => {
                changed |= app.run_rejected(&target, run_id, error);
            }
            Ok(Message::WorkspaceSource {
                target,
                revision,
                path,
                name,
            }) => {
                changed |= app.workspace_source(target, revision, path, name);
            }
            Ok(Message::WorkspaceSourceRemoved {
                target,
                revision,
                name,
            }) => {
                changed |= app.workspace_source_removed(target, revision, name);
            }
            Ok(Message::WorkspaceWatchWarning(warning)) => {
                changed |= app.workspace_watch_warning != warning;
                app.workspace_watch_warning = warning;
            }
            Ok(Message::WorkspaceWatchInvalidated) => {
                app.workspace_watch_invalidated();
                changed = true;
            }
            Ok(Message::RunCancelled { .. }) => {}
            Ok(Message::UserInputRunEvent {
                target,
                run_id,
                snapshot,
                event,
            }) => {
                if let Some(problem) = app.problem_for_run_target(&target) {
                    changed |= app.user_input_run_event(problem, run_id, &snapshot, event);
                }
            }
            Ok(Message::SourceChanged {
                problem,
                path,
                name,
            }) => {
                let previous_problem = app.selected_problem();
                if let Some(source) = SourceState::new(path, name)
                    && app.source_saved(problem, source)
                {
                    sync_user_inputs_on_problem_entry(app, previous_problem, current_destination);
                    changed = true;
                    queue_problem_run(app, problem, run_tx)?;
                }
            }

            Ok(Message::WatcherFailed(error)) => {
                return Err(error);
            }

            Ok(Message::SourceRemoved {
                problem,
                path,
                name,
            }) => {
                if let Some(removal) = app.source_removed(problem, &path, &name) {
                    changed |= removal.changed;
                    send_run_worker_command(
                        run_tx,
                        RunWorkerCommand::SourceRemoved {
                            target: removal.target,
                            source: name,
                            retired_before: removal.retired_before,
                        },
                    )?;
                }
            }

            Ok(Message::WorkerFailed(error)) => {
                return Err(error);
            }

            Err(TryRecvError::Empty) => {
                break;
            }

            Err(TryRecvError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "background message channel disconnected",
                ));
            }
            Ok(Message::RunStarted { run_id, target }) => {
                if let Some(problem) = app.problem_for_run_target(&target) {
                    changed |= app.run_started(problem, run_id);
                }
            }

            Ok(Message::RunRequeued { run_id, target }) => {
                if let Some(problem) = app.problem_for_run_target(&target) {
                    changed |= app.run_requeued(problem, run_id);
                }
            }

            Ok(Message::CompileDiagnostics {
                run_id,
                target,
                stderr,
            }) => {
                if let Some(problem) = app.problem_for_run_target(&target) {
                    changed |= app.compile_diagnostics(problem, run_id, stderr);
                }
            }

            Ok(Message::RunEvent {
                run_id,
                target,
                event,
            }) => {
                if let Some(problem) = app.problem_for_run_target(&target) {
                    changed |= app.run_event(problem, run_id, event);
                }
            }

            Ok(Message::StressEvent {
                run_id,
                target,
                event,
            }) => {
                if let Some(problem) = app.problem_for_run_target(&target) {
                    changed |= app.stress_event(problem, run_id, event);
                }
            }

            Ok(Message::RunCompleted { run_id, target }) => {
                if let Some(problem) = app.problem_for_run_target(&target) {
                    changed |= app.run_completed(problem, run_id);
                }
            }

            Ok(Message::RunFailed {
                run_id,
                target,
                error,
            }) => {
                if let Some(problem) = app.problem_for_run_target(&target) {
                    changed |= app.run_failed(problem, run_id, error);
                }
            }
        }
    }

    Ok(changed)
}

fn handle_detail_analysis_results(
    detail_layout: &mut detail_layout::DetailLayout,
    current_detail_revision: u64,
    result_rx: &Receiver<DetailAnalysisResult>,
) -> io::Result<bool> {
    let mut changed = false;

    for _ in 0..MAX_DETAIL_ANALYSIS_RESULTS_PER_TICK {
        match result_rx.try_recv() {
            Ok(result) => {
                let result_revision = match &result {
                    DetailAnalysisResult::StructureReady(result) => result.identity.revision,
                    DetailAnalysisResult::Count(result) => result.identity.revision,
                };
                if result_revision == current_detail_revision {
                    changed |= detail_layout.apply_analysis_result(result);
                }
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "detail analysis worker result channel disconnected",
                ));
            }
        }
    }

    Ok(changed)
}

fn apply_detail_scroll_reconciliation(
    app: &mut WatchApp,
    detail_layout: &mut detail_layout::DetailLayout,
) -> bool {
    detail_layout
        .take_scroll_reconciliation()
        .is_some_and(|absolute_row| app.reconcile_detail_scroll(absolute_row))
}

fn send_detail_analysis_command(
    command_tx: &Sender<DetailAnalysisCommand>,
    command: DetailAnalysisCommand,
) -> io::Result<()> {
    command_tx.send(command).map_err(|_| {
        io::Error::new(
            io::ErrorKind::BrokenPipe,
            "detail analysis worker request channel disconnected",
        )
    })
}

struct BackgroundControllers<'a, 'resolver> {
    contest_switch: &'a mut ContestSwitchController<'resolver>,
    contest_refresh: &'a mut RefreshContestController,
    submissions: &'a mut SubmissionHub,
    submit: &'a mut SubmitController,
}

fn handle_background_events(
    app: &mut WatchApp,
    terminal_events: &VecDeque<TerminalEvent>,
    destination: &Path,
    channels: SessionChannels<'_>,
    controllers: BackgroundControllers<'_, '_>,
    detail_layout: &mut detail_layout::DetailLayout,
    command_palette_open: bool,
) -> io::Result<bool> {
    // A delivered terminal batch owns its routing state until it is consumed. It can yield
    // for a redraw or an earlier input action, but background events cannot reinterpret its
    // remaining keys, paste, or pointer actions. Background work runs between bounded batches.
    if !terminal_events.is_empty() {
        return Ok(false);
    }
    let mut changed = handle_view_messages(
        app,
        channels.message_rx,
        channels.run_tx,
        Some(destination),
        command_palette_open,
    )?;
    changed |= controllers.submissions.handle_events();
    changed |= controllers.submit.reconcile(controllers.submissions);
    changed |= controllers.contest_switch.handle_operation_messages();
    if controllers.contest_switch.switch_requested {
        return Ok(changed);
    }
    changed |= controllers.contest_refresh.handle_operation_messages();
    if controllers.contest_refresh.refresh_requested {
        // Capture the latest source transition before the outer shutdown/apply lifecycle.
        changed |= handle_view_messages(
            app,
            channels.message_rx,
            channels.run_tx,
            Some(destination),
            command_palette_open,
        )?;
        return Ok(changed);
    }
    changed |= handle_detail_analysis_results(
        detail_layout,
        app.detail_revision(),
        channels.detail_analysis_rx,
    )?;
    changed |= apply_detail_scroll_reconciliation(app, detail_layout);
    Ok(changed)
}

pub(crate) fn poll_saved_view(
    view: &mut SavedViewFrontend,
    app: &mut WatchApp,
    destination: &Path,
    terminal_events: &VecDeque<TerminalEvent>,
    modal_or_drag_active: bool,
) -> (bool, bool) {
    // A partially handled input batch still belongs to the view that received it.
    if !terminal_events.is_empty() {
        return (false, false);
    }
    let blocked = modal_or_drag_active || app.has_user_input_edits();
    match (view.update)(SavedViewEvent::Poll { blocked }) {
        SavedViewUpdate::Status(status) => {
            let changed = app.saved_view_status != status;
            app.saved_view_status = status;
            (changed, false)
        }
        SavedViewUpdate::Select(source) => {
            let previous = app.selected_problem();
            let mut changed = app.saved_view_status.take().is_some();
            if app.select_saved_source(source, destination) {
                sync_user_inputs_on_problem_entry(app, previous, Some(destination));
                changed = true;
            }
            (changed, false)
        }
        SavedViewUpdate::Switch => (false, true),
    }
}

/// Lets what is debugged go on. While input that was read still waits, it does nothing: that input
/// can end a generation of runs, which comes before a start of the next target in it.
pub(crate) fn poll_debug(
    debug: &RefCell<debug_hub::DebugHub>,
    terminal_events: &VecDeque<TerminalEvent>,
) {
    if terminal_events.is_empty() {
        debug.borrow_mut().poll(Instant::now());
    }
}

pub(crate) fn run<R>(
    terminal: &mut TerminaSession,
    app_context: &AppContext,
    preferences: &mut FrontendPreferences,
    runtime: SessionRuntime<'_>,
    frontend: SessionFrontend<R>,
) -> io::Result<SessionExit>
where
    R: FnMut(&str) -> ContestSwitchResolution,
{
    let SessionFrontend {
        refresh_state: refresh_frontend_state,
        mut resolve_contest_switch,
        contest_switch_task,
        refresh_task,
        refresh_prepared_check,
        mut saved_view,
        debug,
    } = frontend;
    let SessionRuntime {
        current_destination,
        config,
        auth,
        stress_setup,
        sample_counts,
        stress_cases,
        stress_load_errors,
        user_inputs,
        execution:
            SessionExecution {
                channels:
                    SessionChannels {
                        message_rx,
                        run_tx,
                        detail_analysis_tx,
                        detail_analysis_rx,
                    },
                submissions,
                run_generation,
                run_view,
            },
    } = runtime;
    let mut app = WatchApp::new_with_run_generation(
        stress_setup.contest,
        run_generation,
        sample_counts,
        stress_cases,
        user_inputs,
    )?;
    for (problem, error) in stress_load_errors.into_iter().enumerate() {
        if let Some(error) = error {
            app.set_saved_stress_load_error(problem, error);
        }
    }
    app.attach_run_view(run_view)?;
    preferences.apply(&mut app);
    let term_program = std::env::var("TERM_PROGRAM").ok();
    (app.debug_values_mut())
        .set_underline_colors(mouse::shows_underline_colors(term_program.as_deref()));
    let initial_refresh_error = refresh_frontend_state
        .as_ref()
        .and_then(|state| state.error.clone());
    if let Some(state) = refresh_frontend_state.as_ref() {
        state.resume.apply(&mut app, current_destination);
    }
    if let Some(view) = &mut saved_view {
        view.initialize(&mut app, current_destination);
    }
    let mut contest_switch = ContestSwitchController::new(
        app_context,
        current_destination,
        &mut resolve_contest_switch,
        contest_switch_task,
    );
    let mut contest_refresh = RefreshContestController::new(
        app.contest_id(),
        refresh_task,
        refresh_prepared_check,
        initial_refresh_error,
    );
    let mut command_palette = CommandPalette::default();
    let mut return_home_requested = false;
    let mut open_source = OpenSourceController::new(current_destination, config.defaults.language);
    let mut submit = SubmitController::new(
        current_destination,
        config.defaults.language,
        config.submit.python_runtime,
        auth,
    );
    let mut editor_targets = contest_editor_target_controller(
        current_destination,
        config,
        crate::paths::source_templates_dir().map_err(|error| error.to_string()),
    );

    let mut dirty = true;
    let submission_animation_epoch = Instant::now();
    let mut rendered_submission_animation_phase = None;

    let mut render_info = view::RenderInfo::default();
    let mut detail_layout = detail_layout::DetailLayout::default();
    let mut detail_scrollbar_drag = DetailScrollbarDragState::default();
    let mut terminal_events = VecDeque::new();
    let mut display_saved_contest = false;

    while !app.should_quit() {
        if detail_scrollbar_drag.advance_fold_animation(&mut app, Instant::now()) {
            dirty = true;
        }

        if contains_global_quit_event(
            &terminal_events,
            &app,
            &contest_switch,
            contest_refresh.modal().map(|modal| modal.state),
            &command_palette,
            &open_source,
            editor_targets.modal_active() || submit.modal_active(),
        ) {
            app.quit();
            break;
        }

        if take_leading_resizes(&mut terminal_events) {
            detail_scrollbar_drag.cancel();
            detail_scrollbar_drag.clear_hover();
            discard_stale_pixel_events(&mut terminal_events);
            terminal.note_resize_dispatched();
            dirty = true;
        }

        if handle_background_events(
            &mut app,
            &terminal_events,
            current_destination,
            SessionChannels::new(message_rx, run_tx, detail_analysis_tx, detail_analysis_rx),
            BackgroundControllers {
                contest_switch: &mut contest_switch,
                contest_refresh: &mut contest_refresh,
                submissions,
                submit: &mut submit,
            },
            &mut detail_layout,
            command_palette.is_active(),
        )? {
            dirty = true;
        }
        if contest_switch.switch_requested || contest_refresh.refresh_requested {
            break;
        }

        // message batch処理中にqが到着していれば、重いwrap/再描画より優先する。
        if terminal_events.is_empty() {
            terminal_events = read_terminal_events(terminal, Duration::ZERO)?;
        }

        if contains_global_quit_event(
            &terminal_events,
            &app,
            &contest_switch,
            contest_refresh.modal().map(|modal| modal.state),
            &command_palette,
            &open_source,
            editor_targets.modal_active() || submit.modal_active(),
        ) {
            app.quit();
            break;
        }

        if take_leading_resizes(&mut terminal_events) {
            detail_scrollbar_drag.cancel();
            detail_scrollbar_drag.clear_hover();
            discard_stale_pixel_events(&mut terminal_events);
            terminal.note_resize_dispatched();
            dirty = true;
        }

        let has_window = has_window(
            &contest_switch,
            &contest_refresh,
            &submit,
            &open_source,
            &editor_targets,
            &command_palette,
        );
        if let Some(view) = &mut saved_view {
            let modal_active = has_window || detail_scrollbar_drag.active.is_some();
            let (changed, switching) = poll_saved_view(
                view,
                &mut app,
                current_destination,
                &terminal_events,
                modal_active,
            );
            dirty |= changed;
            if switching {
                display_saved_contest = true;
                break;
            }
        }

        let submission_animation_phase = view::SubmissionAnimationPhase::from_elapsed(
            Instant::now().saturating_duration_since(submission_animation_epoch),
        );
        let latest_submission_state = submissions.history().last().map(|entry| entry.state);
        if submission_animation_redraw_needed(
            app.shortcut_help_visible(),
            latest_submission_state,
            rendered_submission_animation_phase,
            submission_animation_phase,
        ) {
            dirty = true;
        }

        if let Some(debug) = &debug {
            dirty |= show_debugging(
                &mut app,
                &debug.borrow(),
                current_destination,
                &detail_scrollbar_drag,
                has_window,
                Instant::now(),
            );
        }

        if dirty {
            let mut redraws = false;
            let mut next_render_info = view::RenderInfo::default();
            let render_mouse_mode = terminal.mouse_mode();
            let fold_animation = detail_scrollbar_drag.fold_animation_frame(&app, Instant::now());
            let submission_view = submission_view_state(&app, submissions);

            terminal.draw(|frame| {
                next_render_info = view::render_frontend_with_pointer(
                    frame,
                    &app,
                    &mut detail_layout,
                    render_mouse_mode,
                    detail_scrollbar_drag.hover_position,
                    fold_animation,
                    contest_switch.workspace_available,
                    view::FrontendOverlays {
                        switch_modal: contest_switch.modal(),
                        refresh_modal: contest_refresh.modal(),
                        source_modal: open_source.modal(),
                        submit_modal: submit.modal(),
                        submission_view: Some(&submission_view),
                        editor_target_modal: editor_targets.modal(),
                        command_palette: command_palette.is_active().then_some(&command_palette),
                        submission_animation_phase,
                    },
                );
            })?;

            render_info = next_render_info;
            detail_scrollbar_drag.reconcile_render_info(&render_info);
            values_drawn(&mut app, &render_info);
            if let Some(debug) = &debug {
                // The first drawing and one of another size ask for what fits.
                redraws |= app.read_debug_values(&debug.borrow(), Instant::now());
            }

            apply_detail_scroll_reconciliation(&mut app, &mut detail_layout);
            let editor_scroll_changed = render_info
                .editor_scroll_reconciliation
                .is_some_and(|target| app.reconcile_detail_scroll(target));
            if editor_scroll_changed {
                detail_layout.forget_kept_top();
            }

            if let Some(max_detail_scroll) = render_info.max_detail_scroll {
                app.clamp_detail_scroll(max_detail_scroll);
            }

            if let Some(command) = detail_layout.take_analysis_command() {
                send_detail_analysis_command(detail_analysis_tx, command)?;
            }

            dirty = redraws;
            rendered_submission_animation_phase = submission_animation_visible(
                app.shortcut_help_visible(),
                submission_view.history.last().map(|entry| entry.state),
            )
            .then_some(submission_animation_phase);
            terminal.note_redraw_completed();
            let resize_pending = resize_event_count(&terminal_events) != 0;
            terminal.refresh_mouse_after_redraw(resize_pending)?;
            terminal.retry_high_res_after_redraw(resize_pending)?;
            if editor_scroll_changed {
                dirty = true;
                continue;
            }
            if terminal.mouse_mode() != render_mouse_mode {
                // Pixel metrics become authoritative only after the settled resize/redraw
                // boundary. Draw once more so the published thumb geometry uses that mode.
                dirty = true;
                continue;
            }
        }

        if terminal_events.is_empty() {
            terminal_events = read_terminal_events(terminal, TERMINAL_POLL_INTERVAL)?;
        }

        // qは同じbatch内のresize/mouseより先に扱い、再描画を挟まず終了する。
        if contains_global_quit_event(
            &terminal_events,
            &app,
            &contest_switch,
            contest_refresh.modal().map(|modal| modal.state),
            &command_palette,
            &open_source,
            editor_targets.modal_active() || submit.modal_active(),
        ) {
            app.quit();
            continue;
        }

        let resize_count_before = resize_event_count(&terminal_events);
        let mouse_mode = terminal.mouse_mode();
        let mut editor_host = LiveEditorHost { terminal, config };
        let mut creator = DefaultSourceCreator;
        if handle_terminal_events_with_mouse_mode(
            &mut app,
            &mut detail_layout,
            &mut detail_scrollbar_drag,
            &render_info,
            &mut terminal_events,
            mouse_mode,
            FrontendInputContext {
                terminal: TerminalInputContext::new(
                    run_tx,
                    Some(current_destination),
                    Some(stress_setup),
                ),
                contest_switch: Some(&mut contest_switch),
                contest_refresh: Some(&mut contest_refresh),
                return_home_requested: Some(&mut return_home_requested),
                command_palette: Some(&mut command_palette),
                open_source: Some(OpenSourceInputContext {
                    controller: &mut open_source,
                    creator: &mut creator,
                }),
                submit: Some(SubmitInputContext {
                    controller: &mut submit,
                    hub: submissions,
                }),
                editor_targets: Some(&mut editor_targets),
                editor: Some(EditorInputContext {
                    host: &mut editor_host,
                    discard_input_batch: false,
                }),
                debug: debug.as_ref().map(|hub| debug_keys::DebugInput {
                    hub,
                    keys: &mut preferences.held_keys,
                    contest: stress_setup.contest,
                    destination: current_destination,
                    runner: &config.runner,
                    now: Instant::now(),
                }),
            },
        )? {
            dirty = true;
        }
        if return_home_requested {
            break;
        }
        if contest_switch.switch_requested {
            break;
        }
        if contest_refresh.refresh_requested {
            break;
        }
        if resize_event_count(&terminal_events) < resize_count_before {
            discard_stale_pixel_events(&mut terminal_events);
            terminal.note_resize_dispatched();
        }
        if app.should_quit() {
            break;
        }
        // Last, after everything that leaves the contest was looked at.
        if let Some(debug) = &debug {
            poll_debug(debug, &terminal_events);
        }
    }

    preferences.capture(&app);
    if let Some(debug) = &debug {
        // Nobody sees them before the next view.
        debug.borrow().show_values(Default::default());
    }
    if return_home_requested {
        Ok(SessionExit::ReturnToWorkspaceHome)
    } else if contest_refresh.refresh_requested {
        Ok(SessionExit::RefreshContest(RefreshResumeState::capture(
            &app,
            current_destination,
        )))
    } else if contest_switch.switch_requested {
        if let Some(view) = &mut saved_view {
            (view.update)(SavedViewEvent::ManualCommit);
        }
        Ok(SessionExit::SwitchContest)
    } else if display_saved_contest {
        Ok(SessionExit::DisplaySavedContest)
    } else {
        Ok(SessionExit::Quit)
    }
}

fn read_terminal_events(
    terminal: &mut TerminaSession,
    wait: Duration,
) -> io::Result<VecDeque<TerminalEvent>> {
    let mut events = VecDeque::new();

    if !terminal.poll(wait)? {
        return Ok(events);
    }

    for index in 0..MAX_TERMINAL_EVENTS_PER_TICK {
        let terminal_event = terminal.read()?;
        let should_quit = is_quit_event(&terminal_event);
        events.push_back(terminal_event);

        if should_quit
            || index + 1 == MAX_TERMINAL_EVENTS_PER_TICK
            || !terminal.poll(Duration::ZERO)?
        {
            break;
        }
    }

    Ok(events)
}

fn resize_event_count(events: &VecDeque<TerminalEvent>) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, TerminalEvent::Resize(_)))
        .count()
}

fn discard_stale_pixel_events(events: &mut VecDeque<TerminalEvent>) {
    events.retain(|event| {
        !matches!(
            event,
            TerminalEvent::Pointer(PointerEvent {
                position: terminal::PointerPosition::AbsolutePixels { .. },
                ..
            })
        )
    });
}

#[cfg(test)]
fn read_terminal_events_with(
    wait: Duration,
    mut poll_event: impl FnMut(Duration) -> io::Result<bool>,
    mut read_event: impl FnMut() -> io::Result<TerminalEvent>,
) -> io::Result<VecDeque<TerminalEvent>> {
    let mut events = VecDeque::new();

    if !poll_event(wait)? {
        return Ok(events);
    }

    for index in 0..MAX_TERMINAL_EVENTS_PER_TICK {
        let terminal_event = read_event()?;
        let should_quit = is_quit_event(&terminal_event);
        events.push_back(terminal_event);

        if should_quit || index + 1 == MAX_TERMINAL_EVENTS_PER_TICK || !poll_event(Duration::ZERO)?
        {
            break;
        }
    }

    Ok(events)
}

#[cfg(test)]
fn contains_quit_event(events: &VecDeque<TerminalEvent>) -> bool {
    events.iter().any(is_quit_event)
}

struct GlobalQuitVirtualUiState {
    contest_modal_active: bool,
    refresh_modal_state: Option<RefreshContestModalState>,
    source_modal_active: bool,
    editor_target_modal_active: bool,
    return_home_requested: bool,
}

fn apply_frontend_action_to_global_quit_state(
    state: &mut GlobalQuitVirtualUiState,
    action: FrontendAction,
    app: &WatchApp,
    workspace_available: bool,
) -> bool {
    if !action.availability(app, workspace_available).is_available() {
        return false;
    }

    match action {
        FrontendAction::RefreshContest => {
            state.refresh_modal_state = Some(RefreshContestModalState::Running)
        }
        FrontendAction::SwitchContest => state.contest_modal_active = true,
        FrontendAction::ReturnToWorkspaceHome => state.return_home_requested = true,
        FrontendAction::OpenSource => {
            state.editor_target_modal_active = false;
            state.source_modal_active = true;
        }
        FrontendAction::Submit => {
            state.source_modal_active = false;
            state.editor_target_modal_active = true;
        }
        FrontendAction::OpenTemplate => {
            state.source_modal_active = false;
            state.editor_target_modal_active = true;
        }
        FrontendAction::RunTests
        | FrontendAction::DebugSample
        | FrontendAction::StopDebugging
        | FrontendAction::ToggleDebug
        | FrontendAction::ToggleSamples
        | FrontendAction::ToggleSubmissions
        | FrontendAction::StartStress
        | FrontendAction::StopStress
        | FrontendAction::InitializeStress => {}
    }

    true
}

fn contains_global_quit_event(
    events: &VecDeque<TerminalEvent>,
    app: &WatchApp,
    contest_switch: &ContestSwitchController<'_>,
    refresh_modal_state: Option<RefreshContestModalState>,
    command_palette: &CommandPalette,
    open_source: &OpenSourceController,
    editor_target_modal_active: bool,
) -> bool {
    let mut virtual_ui = GlobalQuitVirtualUiState {
        contest_modal_active: contest_switch.modal_active(),
        refresh_modal_state,
        source_modal_active: open_source.modal_active(),
        editor_target_modal_active,
        return_home_requested: false,
    };
    let mut command_palette = command_palette.clone();
    let mut user_input_editor_active = app.user_input_editor_active();
    let mut shortcut_help_visible = app.shortcut_help_visible();
    let mut pointer_seen = false;

    for event in events {
        if matches!(event, TerminalEvent::Pointer(_)) {
            pointer_seen = true;
            continue;
        }
        let TerminalEvent::Key(key) = event else {
            continue;
        };

        // Keep the read-only batch simulation in lockstep with ordered dispatch: help consumes
        // Escape and repeated `?`, while a different key is dispatched after dismissing help.
        match shortcut_help_transition(shortcut_help_visible, *key) {
            ShortcutHelpTransition::PassThrough => {}
            ShortcutHelpTransition::KeepAndConsume => continue,
            ShortcutHelpTransition::DismissAndConsume => {
                shortcut_help_visible = false;
                continue;
            }
            ShortcutHelpTransition::DismissAndPassThrough => {
                shortcut_help_visible = false;
            }
        }

        if let Some(state) = virtual_ui.refresh_modal_state {
            if state == RefreshContestModalState::Failed
                && key.kind == KeyEventKind::Press
                && key.code == KeyCode::Escape
            {
                virtual_ui.refresh_modal_state = None;
            } else if state == RefreshContestModalState::Failed
                && key.kind == KeyEventKind::Press
                && key.code == KeyCode::Enter
            {
                virtual_ui.refresh_modal_state = Some(RefreshContestModalState::Running);
            }
            continue;
        }

        if virtual_ui.contest_modal_active {
            if key.kind == KeyEventKind::Press
                && key.code == KeyCode::Escape
                && contest_switch.escape_dismisses_modal()
            {
                virtual_ui.contest_modal_active = false;
            }
            continue;
        }

        if virtual_ui.source_modal_active {
            if editor_modal_escape_closes(*key) {
                virtual_ui.source_modal_active = false;
            }
            continue;
        }

        if virtual_ui.editor_target_modal_active {
            if editor_modal_escape_closes(*key) {
                virtual_ui.editor_target_modal_active = false;
            }
            continue;
        }

        if command_palette.is_active() {
            if let CommandPaletteKeyResult::ExecuteRequested(action) =
                command_palette.handle_key(*key)
                && apply_frontend_action_to_global_quit_state(
                    &mut virtual_ui,
                    action,
                    app,
                    contest_switch.workspace_available,
                )
            {
                command_palette.close();
            }
            if virtual_ui.return_home_requested {
                return false;
            }
            continue;
        }

        if user_input_editor_active {
            if key.kind == KeyEventKind::Press && key.code == KeyCode::Escape {
                user_input_editor_active = false;
            } else if key.kind == KeyEventKind::Press
                && key.code == KeyCode::Char('s')
                && key.modifiers.control
                && !key.modifiers.alt
                && !key.modifiers.super_key
            {
                // Save can either finish the edit or retain it with an error. Defer a later q
                // to the ordered dispatcher, just as for a pointer action whose result depends
                // on the current rendered target.
                user_input_editor_active = false;
                pointer_seen = true;
            }
            continue;
        }

        if key.kind != KeyEventKind::Press {
            continue;
        }

        if is_shortcut_help_key(*key) {
            shortcut_help_visible = true;
            continue;
        }

        if is_command_palette_open_key(*key) {
            command_palette.open();
            continue;
        }

        if let Some(action) = FrontendAction::from_shortcut(*key) {
            apply_frontend_action_to_global_quit_state(
                &mut virtual_ui,
                action,
                app,
                contest_switch.workspace_available,
            );
            if virtual_ui.return_home_requested {
                return false;
            }
            continue;
        }

        if is_quit_event(event) {
            return !pointer_seen;
        }
    }

    false
}

fn is_command_palette_open_key(key: KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && key.code == KeyCode::Char(':')
        && !key.modifiers.control
        && !key.modifiers.alt
        && !key.modifiers.super_key
}

fn is_shortcut_help_key(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('?')
        && !key.modifiers.control
        && !key.modifiers.alt
        && !key.modifiers.super_key
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShortcutHelpTransition {
    PassThrough,
    KeepAndConsume,
    DismissAndConsume,
    DismissAndPassThrough,
}

fn shortcut_help_transition(visible: bool, key: KeyEvent) -> ShortcutHelpTransition {
    if !visible || !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
        return ShortcutHelpTransition::PassThrough;
    }
    if is_shortcut_help_key(key) {
        return ShortcutHelpTransition::KeepAndConsume;
    }
    if key.code == KeyCode::Escape {
        ShortcutHelpTransition::DismissAndConsume
    } else {
        ShortcutHelpTransition::DismissAndPassThrough
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShortcutHelpKeyResult {
    Continue,
    Dismissed,
    Consumed { changed: bool },
}

fn handle_shortcut_help_key(app: &mut WatchApp, key: KeyEvent) -> ShortcutHelpKeyResult {
    match shortcut_help_transition(app.shortcut_help_visible(), key) {
        ShortcutHelpTransition::PassThrough => ShortcutHelpKeyResult::Continue,
        ShortcutHelpTransition::KeepAndConsume => {
            ShortcutHelpKeyResult::Consumed { changed: false }
        }
        ShortcutHelpTransition::DismissAndConsume => {
            app.dismiss_shortcut_help();
            ShortcutHelpKeyResult::Consumed { changed: true }
        }
        ShortcutHelpTransition::DismissAndPassThrough => {
            app.dismiss_shortcut_help();
            ShortcutHelpKeyResult::Dismissed
        }
    }
}

fn is_quit_event(terminal_event: &TerminalEvent) -> bool {
    matches!(
        terminal_event,
        TerminalEvent::Key(KeyEvent {
            code: KeyCode::Char('q'),
            kind: KeyEventKind::Press,
            ..
        })
    )
}

fn take_leading_resizes(events: &mut VecDeque<TerminalEvent>) -> bool {
    let mut found = false;

    while matches!(events.front(), Some(TerminalEvent::Resize(_))) {
        events.pop_front();
        found = true;
    }

    found
}

#[cfg(test)]
fn handle_terminal_events(
    app: &mut WatchApp,
    detail_layout: &mut detail_layout::DetailLayout,
    detail_scrollbar_drag: &mut DetailScrollbarDragState,
    render_info: &view::RenderInfo,
    events: &mut VecDeque<TerminalEvent>,
    run_tx: &Sender<RunWorkerCommand>,
) -> io::Result<bool> {
    handle_terminal_events_with_mouse_mode(
        app,
        detail_layout,
        detail_scrollbar_drag,
        render_info,
        events,
        MouseMode::Cells,
        FrontendInputContext {
            terminal: TerminalInputContext::new(run_tx, None, None),
            contest_switch: None,
            contest_refresh: None,
            return_home_requested: None,
            command_palette: None,
            open_source: None,
            submit: None,
            editor_targets: None,
            editor: None,
            debug: None,
        },
    )
}

fn handle_terminal_events_with_mouse_mode(
    app: &mut WatchApp,
    detail_layout: &mut detail_layout::DetailLayout,
    detail_scrollbar_drag: &mut DetailScrollbarDragState,
    render_info: &view::RenderInfo,
    events: &mut VecDeque<TerminalEvent>,
    mouse_mode: MouseMode,
    mut input: FrontendInputContext<'_, '_, '_, '_, '_>,
) -> io::Result<bool> {
    let mut changed = false;
    let mut scrollbar_geometry_changed_by_drag = false;
    let values_changes = app.debug_values().changes();

    while let Some(terminal_event) = events.front() {
        // What a click or the wheel is for depends on what was drawn.
        if (scrollbar_geometry_changed_by_drag || app.debug_values().changes() != values_changes)
            && waits_for_drawing(app, terminal_event, mouse_mode, &input)
        {
            break;
        }

        let terminal_event = events
            .pop_front()
            .expect("front terminal event must still exist");
        if matches!(terminal_event, TerminalEvent::Resize(_)) {
            detail_scrollbar_drag.cancel();
            detail_scrollbar_drag.clear_hover();
            changed = true;

            // 連続resizeは1回の再描画へまとめる。後続mouseは新しいRectが
            // 描画されてから処理し、古いRenderInfoでhit testしない。
            while matches!(events.front(), Some(TerminalEvent::Resize(_))) {
                events.pop_front();
            }
            break;
        }

        let detail_revision_before = app.detail_revision();
        let delete_armed_before = app.user_input_delete_armed();
        let side_pane_before = app.side_pane_state();
        let detail_scroll_before = app.detail_scroll();
        let is_left_drag = matches!(
            terminal_event,
            TerminalEvent::Pointer(PointerEvent {
                kind: PointerKind::Drag(PointerButton::Left),
                ..
            })
        );
        changed |= handle_terminal_event_with_mouse_mode(
            app,
            detail_layout,
            detail_scrollbar_drag,
            terminal_event,
            render_info,
            mouse_mode,
            &mut input,
        )?;
        let delete_armed_changed = app.user_input_delete_armed() != delete_armed_before;
        changed |= delete_armed_changed;
        if input
            .editor
            .as_mut()
            .is_some_and(EditorInputContext::take_discard_input_batch)
        {
            events.clear();
        }
        if input
            .contest_switch
            .as_ref()
            .is_some_and(|contest_switch| contest_switch.switch_requested)
        {
            break;
        }
        if input
            .return_home_requested
            .as_ref()
            .is_some_and(|requested| **requested)
        {
            break;
        }
        if app.detail_revision() != detail_revision_before
            || app.side_pane_state() != side_pane_before
        {
            // The remaining queued pointer events must see geometry rendered
            // for the new document/mode/pane layout. Pure drag bursts do not
            // change either stable identity input and continue to batch.
            break;
        }
        if delete_armed_changed {
            // Show × / ×? before processing the next event, without making an
            // active fold animation or scrollbar drag stale. Cases geometry is unchanged.
            break;
        }
        if app.detail_scroll() != detail_scroll_before {
            if is_left_drag {
                // Absolute drag mapping depends only on stable track geometry
                // and remains valid throughout one delivered drag burst.
                scrollbar_geometry_changed_by_drag = true;
            } else {
                // A wheel/seek/cap action changes the rendered thumb. Leave
                // later pointer events queued until that geometry is redrawn.
                break;
            }
        }
    }

    Ok(changed)
}

/// Whether the drawing before this event decides what it is for. A wheel that goes on turning moves
/// what it moved before.
fn waits_for_drawing(
    app: &WatchApp,
    event: &TerminalEvent,
    mouse_mode: MouseMode,
    input: &FrontendInputContext<'_, '_, '_, '_, '_>,
) -> bool {
    let TerminalEvent::Pointer(pointer) = event else {
        return false;
    };
    match pointer.kind {
        PointerKind::Down(_) => true,
        PointerKind::ScrollUp
        | PointerKind::ScrollDown
        | PointerKind::ScrollLeft
        | PointerKind::ScrollRight => {
            let cell = project_pointer_to_cells(*pointer, mouse_mode);
            let goes_on = (input.debug.as_ref()).is_some_and(|it| {
                app.debug_values().goes_on_turning(
                    pointer.kind,
                    pointer.modifiers.alt,
                    cell,
                    it.now,
                )
            });
            !goes_on
        }
        PointerKind::Up(_) | PointerKind::Drag(_) | PointerKind::Move => false,
    }
}

fn handle_terminal_event_with_mouse_mode(
    app: &mut WatchApp,
    detail_layout: &mut detail_layout::DetailLayout,
    detail_scrollbar_drag: &mut DetailScrollbarDragState,
    terminal_event: TerminalEvent,
    render_info: &view::RenderInfo,
    mouse_mode: MouseMode,
    input: &mut FrontendInputContext<'_, '_, '_, '_, '_>,
) -> io::Result<bool> {
    let notice_cleared = note_debug_input(app, &terminal_event, input);
    let shortcut_help_changed = if let TerminalEvent::Key(key) = terminal_event {
        match handle_shortcut_help_key(app, key) {
            ShortcutHelpKeyResult::Continue => false,
            ShortcutHelpKeyResult::Dismissed => true,
            ShortcutHelpKeyResult::Consumed { changed } => return Ok(changed | notice_cleared),
        }
    } else {
        false
    };

    Ok(handle_terminal_event_after_shortcut_help(
        app,
        detail_layout,
        detail_scrollbar_drag,
        terminal_event,
        render_info,
        mouse_mode,
        input,
    )? | shortcut_help_changed
        | notice_cleared)
}

/// Lets the debugging see every input, whoever handles it. Returns whether that took away the
/// reason of a refusal, which a key that is held down does not.
fn note_debug_input(
    app: &mut WatchApp,
    event: &TerminalEvent,
    input: &mut FrontendInputContext<'_, '_, '_, '_, '_>,
) -> bool {
    let Some(debug) = &mut input.debug else {
        return false;
    };
    match event {
        TerminalEvent::Key(key)
            if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
        {
            !debug.keys.pressed(*key, debug.now) && app.debug_notice.take().is_some()
        }
        TerminalEvent::Pointer(pointer) if matches!(pointer.kind, PointerKind::Down(_)) => {
            debug.keys.clicked();
            false
        }
        _ => false,
    }
}

fn handle_terminal_event_after_shortcut_help(
    app: &mut WatchApp,
    detail_layout: &mut detail_layout::DetailLayout,
    detail_scrollbar_drag: &mut DetailScrollbarDragState,
    terminal_event: TerminalEvent,
    render_info: &view::RenderInfo,
    mouse_mode: MouseMode,
    input: &mut FrontendInputContext<'_, '_, '_, '_, '_>,
) -> io::Result<bool> {
    if let TerminalEvent::Key(key) = terminal_event
        && let Some(contest_refresh) = input.contest_refresh.as_deref_mut()
        && contest_refresh.modal_active()
    {
        match contest_refresh.handle_key(key, app) {
            RefreshContestKeyResult::NotHandled => {}
            RefreshContestKeyResult::Handled => return Ok(true),
        }
    }

    if let TerminalEvent::Key(key) = terminal_event
        && let Some(contest_switch) = input.contest_switch.as_deref_mut()
        && contest_switch.modal_active()
    {
        match contest_switch.handle_key(key) {
            ContestSwitchKeyResult::NotHandled => {}
            ContestSwitchKeyResult::Handled => {
                return Ok(true);
            }
        }
    }

    if let TerminalEvent::Key(key) = terminal_event
        && input
            .submit
            .as_ref()
            .is_some_and(|submit| submit.controller.modal_active())
    {
        let submit = input
            .submit
            .as_mut()
            .expect("active Submit controller must exist");
        return Ok(submit.controller.handle_key(key, app, submit.hub));
    }

    if let TerminalEvent::Key(key) = terminal_event
        && input
            .open_source
            .as_ref()
            .is_some_and(|source| source.controller.modal_active())
    {
        let source = input
            .open_source
            .as_mut()
            .expect("active Open Source controller must exist");
        let editor = input
            .editor
            .as_mut()
            .expect("active Open Source modal must have an editor host");
        return source
            .controller
            .handle_key(app, key, editor, source.creator);
    }

    if let TerminalEvent::Key(key) = terminal_event
        && input
            .editor_targets
            .as_ref()
            .is_some_and(|targets| targets.modal_active())
    {
        let targets = input
            .editor_targets
            .as_deref_mut()
            .expect("active editor target controller must exist");
        let editor = input
            .editor
            .as_mut()
            .expect("active editor target modal must have an editor host");
        return targets.handle_key(key, editor);
    }

    if let TerminalEvent::Key(key) = terminal_event
        && input
            .command_palette
            .as_ref()
            .is_some_and(|palette| palette.is_active())
    {
        let result = input
            .command_palette
            .as_deref_mut()
            .expect("active palette must exist")
            .handle_key(key);
        match result {
            CommandPaletteKeyResult::NotHandled => {}
            CommandPaletteKeyResult::Handled(changed) => return Ok(changed),
            CommandPaletteKeyResult::ExecuteRequested(action) => {
                let workspace_available = input
                    .contest_switch
                    .as_ref()
                    .is_some_and(|controller| controller.workspace_available);
                // Keys of the same batch can have changed it since the last drawing.
                if let Some(debug) = &input.debug {
                    let view = debug_view::DebugView::of(&debug.hub.borrow(), app.contest_id());
                    app.set_debug_view(view);
                }
                if !action.availability(app, workspace_available).is_available() {
                    return Ok(false);
                }

                input
                    .command_palette
                    .as_deref_mut()
                    .expect("active palette must exist")
                    .close();
                return execute_frontend_action(
                    app,
                    action,
                    input.terminal,
                    FrontendActionControllers {
                        contest_switch: input.contest_switch.as_deref_mut(),
                        contest_refresh: input.contest_refresh.as_deref_mut(),
                        return_home_requested: input.return_home_requested.as_deref_mut(),
                        open_source: input
                            .open_source
                            .as_mut()
                            .map(|source| &mut *source.controller),
                        submit: input.submit.as_mut(),
                        editor_targets: input.editor_targets.as_deref_mut(),
                        debug: input.debug.as_mut(),
                    },
                );
            }
        }
    }

    let frontend_interaction_active = input
        .contest_refresh
        .as_ref()
        .is_some_and(|contest_refresh| contest_refresh.modal_active())
        || input
            .contest_switch
            .as_ref()
            .is_some_and(|contest_switch| contest_switch.modal_active())
        || input
            .command_palette
            .as_ref()
            .is_some_and(|palette| palette.is_active())
        || input
            .open_source
            .as_ref()
            .is_some_and(|source| source.controller.modal_active())
        || input
            .submit
            .as_ref()
            .is_some_and(|submit| submit.controller.modal_active())
        || input
            .editor_targets
            .as_ref()
            .is_some_and(|targets| targets.modal_active());
    if frontend_interaction_active && matches!(terminal_event, TerminalEvent::Pointer(_)) {
        // The release of the button can be among what a dialog takes.
        app.debug_values_mut().release_mouse();
        return Ok(false);
    }

    match terminal_event {
        TerminalEvent::Key(key) => {
            let palette_was_active = input
                .command_palette
                .as_ref()
                .is_some_and(|palette| palette.is_active());
            let changed = handle_key_event_with_frontend_context(app, key, input)?;
            if !palette_was_active
                && input
                    .command_palette
                    .as_ref()
                    .is_some_and(|palette| palette.is_active())
            {
                detail_scrollbar_drag.cancel();
            }
            Ok(changed)
        }

        TerminalEvent::Paste(text) => {
            let disarmed = app.disarm_user_input_delete();
            Ok(app.edit_user_input_insert(&text) | disarmed)
        }

        TerminalEvent::Pointer(pointer) => {
            let now = (input.debug.as_ref()).map_or_else(Instant::now, |debug| debug.now);
            let cell = project_pointer_to_cells(pointer, mouse_mode);
            let divider = (app.debug_values_mut()).move_divider(pointer.kind, cell, now);
            if divider.is_taken {
                // Nothing else is under the pointer meanwhile, and nothing else is dragged.
                detail_scrollbar_drag.clear_hover();
                let is_press = matches!(pointer.kind, PointerKind::Down(_));
                if is_press {
                    detail_scrollbar_drag.cancel();
                }
                let disarmed = is_press && app.disarm_user_input_delete();
                return Ok(divider.redraws | disarmed);
            }
            if pointer.kind == PointerKind::Down(PointerButton::Left)
                && let Some((column, row)) = cell
                && let Some(target) = render_info.detail_tab_at(app.detail_revision(), column, row)
            {
                detail_scrollbar_drag.cancel();
                app.debug_values_mut().release_mouse();
                let disarmed = app.disarm_user_input_delete();
                let switched =
                    (input.debug.as_ref()).is_some_and(|debug| debug.tab_clicked(app, target.tab));
                return Ok(divider.redraws | disarmed | switched);
            }
            let place = place_of_pointer(pointer, mouse_mode);
            let is_alt = pointer.modifiers.alt;
            let values = (app.debug_values_mut()).pointer(pointer.kind, is_alt, place, now);
            if values.is_taken {
                detail_scrollbar_drag.clear_hover();
                let is_press = matches!(pointer.kind, PointerKind::Down(_));
                if is_press {
                    detail_scrollbar_drag.cancel();
                }
                let disarmed = is_press && app.disarm_user_input_delete();
                return Ok(divider.redraws | values.redraws | disarmed);
            }
            let hover_changed = divider.redraws
                | values.redraws
                | detail_scrollbar_drag.update_hover(
                    pointer,
                    render_info,
                    mouse_mode,
                    app.detail_revision(),
                );
            let changed = hover_changed
                | handle_pointer_event_with_mouse_mode(
                    app,
                    detail_layout,
                    detail_scrollbar_drag,
                    pointer,
                    render_info,
                    mouse_mode,
                    input.terminal.current_destination,
                );
            flush_user_input_run_requests(app, input.terminal.run_tx)?;
            Ok(changed)
        }

        TerminalEvent::Resize(_) => {
            detail_scrollbar_drag.cancel();
            detail_scrollbar_drag.clear_hover();
            Ok(true)
        }

        TerminalEvent::Ignored => Ok(false),
    }
}

#[cfg(test)]
fn handle_key_event(
    app: &mut WatchApp,
    key: KeyEvent,
    run_tx: &Sender<RunWorkerCommand>,
) -> io::Result<bool> {
    handle_key_event_with_stress_context(app, key, run_tx, None, None)
}

#[cfg(test)]
fn handle_key_event_with_stress_context(
    app: &mut WatchApp,
    key: KeyEvent,
    run_tx: &Sender<RunWorkerCommand>,
    current_destination: Option<&Path>,
    stress_setup: Option<StressSetupContext<'_>>,
) -> io::Result<bool> {
    handle_key_event_with_frontend_context(
        app,
        key,
        &mut FrontendInputContext {
            terminal: TerminalInputContext::new(run_tx, current_destination, stress_setup),
            contest_switch: None,
            contest_refresh: None,
            return_home_requested: None,
            command_palette: None,
            open_source: None,
            submit: None,
            editor_targets: None,
            editor: None,
            debug: None,
        },
    )
}

fn handle_key_event_with_frontend_context(
    app: &mut WatchApp,
    key: KeyEvent,
    input: &mut FrontendInputContext<'_, '_, '_, '_, '_>,
) -> io::Result<bool> {
    // Navigation transitions disarm only when selection/mode actually changes.
    // The same keys are editor operations while the selected input is being edited.
    let navigation = !app.user_input_editor_active()
        && matches!(
            key.code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Char('h' | 'j' | 'k' | 'l')
        );
    let disarmed = matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
        && !navigation
        && app.disarm_user_input_delete();
    Ok(handle_key_event_after_delete_disarm(app, key, input, disarmed)? | disarmed)
}

fn handle_key_event_after_delete_disarm(
    app: &mut WatchApp,
    key: KeyEvent,
    input: &mut FrontendInputContext<'_, '_, '_, '_, '_>,
    disarmed: bool,
) -> io::Result<bool> {
    if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
        return Ok(false);
    }

    if app.user_input_editor_active() {
        let changed = handle_user_input_editor_key(app, key, input.terminal.current_destination);
        flush_user_input_run_requests(app, input.terminal.run_tx)?;
        return Ok(changed);
    }

    if key.kind == KeyEventKind::Press && is_shortcut_help_key(key) {
        app.show_shortcut_help();
        return Ok(true);
    }

    if key.code == KeyCode::Char('q') && key.kind == KeyEventKind::Press {
        app.quit();
        return Ok(true);
    }

    if is_command_palette_open_key(key) {
        let Some(command_palette) = input.command_palette.as_deref_mut() else {
            return Ok(false);
        };
        command_palette.open();
        return Ok(true);
    }

    if let Some(changed) = (input.debug.as_mut()).and_then(|debug| debug.handle(app, key, disarmed))
    {
        return Ok(changed);
    }

    if let Some(action) = FrontendAction::from_shortcut(key) {
        return execute_frontend_action(
            app,
            action,
            input.terminal,
            FrontendActionControllers {
                contest_switch: input.contest_switch.as_deref_mut(),
                contest_refresh: input.contest_refresh.as_deref_mut(),
                return_home_requested: input.return_home_requested.as_deref_mut(),
                open_source: input
                    .open_source
                    .as_mut()
                    .map(|source| &mut *source.controller),
                submit: input.submit.as_mut(),
                editor_targets: input.editor_targets.as_deref_mut(),
                debug: None,
            },
        );
    }

    let previous_problem = app.selected_problem();
    let changed = match key.code {
        KeyCode::Char('h') | KeyCode::Left => app.previous_problem(),
        KeyCode::Char('l') | KeyCode::Right => app.next_problem(),
        KeyCode::Char('j') | KeyCode::Down => app.next_case(),
        KeyCode::Char('k') | KeyCode::Up => app.previous_case(),
        _ => false,
    };
    sync_user_inputs_on_problem_entry(app, previous_problem, input.terminal.current_destination);
    Ok(changed)
}

/// Whether a window is over the contest that takes the keys and the mouse.
fn has_window(
    contest_switch: &ContestSwitchController<'_>,
    contest_refresh: &RefreshContestController,
    submit: &SubmitController,
    open_source: &OpenSourceController,
    editor_targets: &EditorTargetController,
    command_palette: &CommandPalette,
) -> bool {
    contest_switch.modal_active()
        || contest_refresh.modal_active()
        || submit.modal_active()
        || open_source.modal_active()
        || editor_targets.modal_active()
        || command_palette.is_active()
}

/// What the screen shows of the debugging from now on. Right before each drawing, after everything
/// that changes the selection. Returns whether the screen changes.
fn show_debugging(
    app: &mut WatchApp,
    hub: &debug_hub::DebugHub,
    destination: &Path,
    moving: &DetailScrollbarDragState,
    has_window: bool,
    now: Instant,
) -> bool {
    let is_covered = has_window || app.shortcut_help_visible();
    app.debug_values_mut().set_covered(is_covered);
    let mut changed = app.take_entered() && debug_keys::select_target(hub, app, destination);
    changed |= app.set_debug_view(debug_view::DebugView::of(hub, app.contest_id()));
    // A section that folds and a scrollbar that is dragged are given up with every change of the
    // details.
    changed |= app.read_debug_output(hub, now, moving.is_moving());
    changed | app.read_debug_values(hub, now)
}

/// The variables learn from each drawing what of them is on the screen.
fn values_drawn(app: &mut WatchApp, render_info: &view::RenderInfo) {
    let width = render_info.detail_area.width;
    (app.debug_values_mut()).drawn(width, render_info.debug_values.clone());
}

fn sync_user_inputs_on_problem_entry(
    app: &mut WatchApp,
    previous_problem: Option<usize>,
    current_destination: Option<&Path>,
) {
    if app.selected_problem() != previous_problem
        && let Some(problem) = app.selected_problem()
    {
        sync_user_inputs_for_problem(app, current_destination, problem);
    }
}

// Returns success, not UI dirtiness. Failed loads leave the cache intact and
// must never authorize starting an edit from an unverified baseline.
fn sync_user_inputs_for_problem(
    app: &mut WatchApp,
    current_destination: Option<&Path>,
    problem: usize,
) -> bool {
    let Some(state) = app.problems().get(problem) else {
        return false;
    };
    if state
        .user_inputs
        .ready()
        .is_some_and(|ready| ready.edit().is_some())
    {
        return false;
    }
    let loaded = match current_destination {
        Some(destination) => load_reconciled_user_inputs(destination, &state.index)
            .map_err(|error| error.to_string()),
        None => Err("current contest destination is unavailable".to_string()),
    };
    let succeeded = loaded.is_ok();
    app.reconcile_user_input_sync(problem, loaded);
    succeeded
}

fn sync_selected_user_input_before_edit(
    app: &mut WatchApp,
    current_destination: Option<&Path>,
) -> bool {
    app.disarm_user_input_delete();
    let Some(problem) = app.selected_problem() else {
        return false;
    };
    let Some(app::UserInputSelection::Persisted(id)) = app.selected_user_input() else {
        return false;
    };
    if app.active_user_input_edit().is_some() {
        return false;
    }
    // The synchronous load leaves the pre-sync list/ordinals available to the
    // pure reconciliation. Keep the intended ID even if selection falls back.
    if sync_user_inputs_for_problem(app, current_destination, problem)
        && app.selected_user_input() == Some(app::UserInputSelection::Persisted(id))
    {
        app.begin_selected_user_input_edit().unwrap_or(false);
    }
    true
}

fn load_reconciled_user_inputs(
    destination: &Path,
    problem_index: &str,
) -> io::Result<Vec<app::PersistedUserInputState>> {
    crate::user_input::load_user_inputs(destination, problem_index).map(|inputs| {
        inputs
            .into_iter()
            .map(|input| app::PersistedUserInputState {
                id: input.id,
                content: input.content,
            })
            .collect()
    })
}

fn flush_user_input_run_requests(
    app: &mut WatchApp,
    run_tx: &Sender<RunWorkerCommand>,
) -> io::Result<()> {
    while let Some(request) = app.take_user_input_run_request() {
        send_run_request(run_tx, request)?;
    }
    Ok(())
}

fn run_selected_user_input(app: &mut WatchApp, destination: Option<&Path>) -> bool {
    app.disarm_user_input_delete();
    let Some(problem) = app.selected_problem() else {
        return false;
    };
    let Some(selection) = app.selected_user_input() else {
        return false;
    };
    if app.selected_user_input_edit().is_none() {
        let app::UserInputSelection::Persisted(id) = selection else {
            return false;
        };
        let loaded = destination
            .ok_or_else(|| "Workspace is unavailable.".to_string())
            .and_then(|destination| {
                load_reconciled_user_inputs(destination, &app.problems()[problem].index)
                    .map_err(|error| error.to_string())
            })
            .map(|inputs| inputs.into_iter().find(|input| input.id == id));
        // Reconciliation may select a fallback row. Never run that row on behalf of this click.
        if !app.refresh_user_input_run_target(problem, id, loaded)
            || app.selected_user_input() != Some(selection)
        {
            return true;
        }
    }
    app.enqueue_selected_user_input()
}

fn save_selected_user_input(app: &mut WatchApp, destination: &Path) -> bool {
    app.disarm_user_input_delete();
    let Some(snapshot) = app.user_input_save_snapshot() else {
        return false;
    };

    if let Some(id) = snapshot.installed_draft_id {
        return app
            .fail_user_input_save(
                &snapshot,
                format!(
                    "User Input {id} may already be installed; saving is blocked to prevent a duplicate"
                ),
                Some(id),
            )
            .unwrap_or(false);
    }

    match snapshot.target {
        app::UserInputEditTarget::Draft => {
            match crate::user_input::create_user_input_with_outcome(
                destination,
                &snapshot.problem_index,
                &snapshot.content,
            ) {
                Ok(id) => match app.complete_draft_user_input_save(&snapshot, id, None) {
                    Ok(changed) => changed,
                    Err(error) => app
                        .fail_user_input_save(
                            &snapshot,
                            format!("saved User Input {id}, but could not apply it: {error:?}"),
                            Some(id),
                        )
                        .unwrap_or(false),
                },
                Err(crate::user_input::UserInputCreateError::BeforeInstall(error)) => app
                    .fail_user_input_save(&snapshot, error.to_string(), None)
                    .unwrap_or(false),
                Err(crate::user_input::UserInputCreateError::AfterInstall { id, error }) => {
                    reconcile_draft_create_after_install(app, destination, &snapshot, id, error)
                }
            }
        }
        app::UserInputEditTarget::Persisted(id) => {
            let expected = snapshot
                .baseline
                .as_deref()
                .expect("a persisted save snapshot must have a baseline");
            match crate::user_input::save_user_input_if_unchanged(
                destination,
                &snapshot.problem_index,
                id,
                expected,
                &snapshot.content,
            ) {
                Ok(
                    crate::user_input::UserInputSaveOutcome::Saved
                    | crate::user_input::UserInputSaveOutcome::Unchanged,
                ) => app
                    .complete_persisted_user_input_save(&snapshot, None)
                    .unwrap_or(false),
                Ok(crate::user_input::UserInputSaveOutcome::Conflict) => {
                    reconcile_persisted_save_failure(
                        app,
                        destination,
                        &snapshot,
                        id,
                        PersistedSaveFailure::Conflict,
                    )
                }
                Ok(crate::user_input::UserInputSaveOutcome::Missing) => {
                    reconcile_persisted_save_failure(
                        app,
                        destination,
                        &snapshot,
                        id,
                        PersistedSaveFailure::Missing,
                    )
                }
                Err(error) => {
                    reconcile_persisted_save_error(app, destination, &snapshot, id, error)
                }
            }
        }
    }
}

fn reconcile_draft_create_after_install(
    app: &mut WatchApp,
    destination: &Path,
    snapshot: &app::UserInputSaveSnapshot,
    id: u64,
    create_error: io::Error,
) -> bool {
    match load_reconciled_user_inputs(destination, &snapshot.problem_index) {
        Ok(reloaded) => match reloaded.iter().find(|input| input.id == id) {
            Some(input) if input.content == snapshot.content => app
                .complete_draft_user_input_save(snapshot, id, Some(reloaded))
                .unwrap_or(false),
            Some(_) => app
                .reconcile_draft_user_input_install_conflict(
                    snapshot,
                    id,
                    reloaded,
                    format!(
                        "{create_error}; installed User Input {id} has different content and remains open for recovery"
                    ),
                )
                .unwrap_or(false),
            None => app
                .fail_user_input_save(
                    snapshot,
                    format!(
                        "{create_error}; reload did not find installed User Input {id}, so saving is blocked to prevent a duplicate"
                    ),
                    Some(id),
                )
                .unwrap_or(false),
        },
        Err(reload_error) => app
            .fail_user_input_save(
                snapshot,
                format!(
                    "{create_error}; could not reload installed User Input {id}: {reload_error}; saving is blocked to prevent a duplicate"
                ),
                Some(id),
            )
            .unwrap_or(false),
    }
}

fn reconcile_persisted_save_error(
    app: &mut WatchApp,
    destination: &Path,
    snapshot: &app::UserInputSaveSnapshot,
    id: u64,
    save_error: io::Error,
) -> bool {
    reconcile_persisted_save_failure(
        app,
        destination,
        snapshot,
        id,
        PersistedSaveFailure::Io(save_error),
    )
}

enum PersistedSaveFailure {
    Conflict,
    Missing,
    Io(io::Error),
}

fn reconcile_persisted_save_failure(
    app: &mut WatchApp,
    destination: &Path,
    snapshot: &app::UserInputSaveSnapshot,
    id: u64,
    failure: PersistedSaveFailure,
) -> bool {
    let may_have_saved = matches!(failure, PersistedSaveFailure::Io(_));
    let known_missing = matches!(failure, PersistedSaveFailure::Missing);
    let save_error = match failure {
        PersistedSaveFailure::Conflict => format!(
            "User Input {id} changed externally; save conflict (nothing written). Review the buffer before saving again"
        ),
        PersistedSaveFailure::Missing => format!("User Input {id} is missing (nothing written)"),
        PersistedSaveFailure::Io(error) => error.to_string(),
    };
    let recovery_message = format!(
        "{save_error}; User Input {id} was removed externally. Recovered as an unsaved Draft; save again to create a new User Input"
    );
    match load_reconciled_user_inputs(destination, &snapshot.problem_index) {
        Ok(reloaded)
            if may_have_saved
                && reloaded
                    .iter()
                    .any(|input| input.id == id && input.content == snapshot.content) =>
        {
            app.complete_persisted_user_input_save(snapshot, Some(reloaded))
                .unwrap_or(false)
        }
        Ok(reloaded) if reloaded.iter().any(|input| input.id == id) => app
            .reconcile_persisted_user_input_save_failure(
                snapshot,
                reloaded,
                format!("{save_error}; reloaded disk content as the edit baseline"),
            )
            .unwrap_or(false),
        Ok(reloaded) => app
            .reconcile_missing_persisted_user_input_save_failure(
                snapshot,
                reloaded,
                recovery_message,
            )
            .unwrap_or(false),
        Err(reload_error) if known_missing => {
            // The checked operation established absence, even if a subsequent full
            // reload fails (including a removed workspace). Drop only the known
            // missing ID, preserving other cached inputs and the complete editor.
            let Some(ready) = app
                .current_problem()
                .and_then(|problem| problem.user_inputs.ready())
            else {
                return false;
            };
            let retained = ready
                .persisted()
                .iter()
                .filter(|input| input.id != id)
                .cloned()
                .collect();
            app.reconcile_missing_persisted_user_input_save_failure(
                snapshot,
                retained,
                format!("{recovery_message}; could not reload other User Inputs: {reload_error}"),
            )
            .unwrap_or(false)
        }
        Err(reload_error) => app
            .fail_user_input_save(
                snapshot,
                format!("{save_error}; could not reload User Inputs: {reload_error}"),
                None,
            )
            .unwrap_or(false),
    }
}

fn handle_user_input_editor_key(
    app: &mut WatchApp,
    key: KeyEvent,
    current_destination: Option<&Path>,
) -> bool {
    if key.code == KeyCode::Escape {
        return app.cancel_user_input_edit();
    }
    if key.code == KeyCode::Char('s')
        && key.modifiers.control
        && !key.modifiers.alt
        && !key.modifiers.super_key
    {
        // A conflict requires another explicit Save; holding Ctrl+S must not
        // turn an auto-repeat into permission to overwrite the refreshed baseline.
        return key.kind == KeyEventKind::Press
            && current_destination
                .is_some_and(|destination| save_selected_user_input(app, destination));
    }
    if key.modifiers.control || key.modifiers.alt || key.modifiers.super_key {
        return false;
    }

    match key.code {
        KeyCode::Char(character) => {
            let mut encoded = [0; 4];
            app.edit_user_input_insert(character.encode_utf8(&mut encoded))
        }
        KeyCode::Enter => app.edit_user_input_insert("\n"),
        KeyCode::Tab => app.edit_user_input_insert("\t"),
        KeyCode::Backspace => app.edit_user_input_backspace(),
        KeyCode::Delete => app.edit_user_input_delete(),
        KeyCode::Left => app.edit_user_input_left(),
        KeyCode::Right => app.edit_user_input_right(),
        KeyCode::Up => app.edit_user_input_up(),
        KeyCode::Down => app.edit_user_input_down(),
        KeyCode::Home => app.edit_user_input_home(),
        KeyCode::End => app.edit_user_input_end(),
        KeyCode::Escape => unreachable!("Escape is handled before modifier filtering"),
    }
}

#[derive(Default)]
struct FrontendActionControllers<'controller, 'resolver, 'modal, 'submission, 'debug> {
    contest_switch: Option<&'controller mut ContestSwitchController<'resolver>>,
    contest_refresh: Option<&'controller mut RefreshContestController>,
    return_home_requested: Option<&'controller mut bool>,
    open_source: Option<&'modal mut OpenSourceController>,
    submit: Option<&'modal mut SubmitInputContext<'submission>>,
    editor_targets: Option<&'modal mut EditorTargetController>,
    debug: Option<&'modal mut debug_keys::DebugInput<'debug>>,
}

fn execute_frontend_action(
    app: &mut WatchApp,
    action: FrontendAction,
    input: TerminalInputContext<'_>,
    controllers: FrontendActionControllers<'_, '_, '_, '_, '_>,
) -> io::Result<bool> {
    let FrontendActionControllers {
        contest_switch,
        contest_refresh,
        return_home_requested,
        open_source,
        submit,
        editor_targets,
        debug,
    } = controllers;
    app.disarm_user_input_delete();
    match action {
        FrontendAction::RunTests => {
            let Some(problem) = app.selected_problem() else {
                return Ok(false);
            };
            queue_problem_run(app, problem, input.run_tx)
        }
        FrontendAction::OpenSource => {
            if let Some(submit) = submit {
                submit.controller.close();
            }
            if let Some(targets) = editor_targets {
                targets.close();
            }
            Ok(open_source.is_some_and(|controller| controller.open(app)))
        }
        FrontendAction::Submit => {
            if let Some(source) = open_source {
                source.close();
            }
            if let Some(targets) = editor_targets {
                targets.close();
            }
            Ok(submit.is_some_and(|submit| submit.controller.open(app, submit.hub)))
        }
        FrontendAction::OpenTemplate => {
            if let Some(source) = open_source {
                source.close();
            }
            if let Some(submit) = submit {
                submit.controller.close();
            }
            Ok(editor_targets.is_some_and(|controller| controller.open_template(app)))
        }
        FrontendAction::DebugSample => Ok(debug.is_some_and(|debug| {
            debug.start(app);
            true
        })),
        FrontendAction::StopDebugging => Ok(debug.is_some_and(|debug| {
            debug.stop();
            true
        })),
        FrontendAction::ToggleDebug => {
            app.toggle_debug();
            if app.current_source_language() == Some(crate::language::Language::Cpp)
                && let Some(problem) = app.selected_problem()
            {
                queue_problem_run(app, problem, input.run_tx)?;
            }
            Ok(true)
        }
        FrontendAction::ToggleSamples => {
            app.toggle_side_pane();
            Ok(true)
        }
        FrontendAction::ToggleSubmissions => {
            app.toggle_side_pane_mode();
            Ok(true)
        }
        FrontendAction::StartStress => {
            let Some(problem) = app.selected_problem() else {
                return Ok(false);
            };
            let Some(stress_setup) = input.stress_setup else {
                return Ok(false);
            };
            queue_problem_stress(app, problem, input.run_tx, stress_setup)
        }
        FrontendAction::StopStress => {
            let Some((problem, run_id)) = app.active_stress_identity() else {
                return Ok(false);
            };
            send_run_worker_command(
                input.run_tx,
                RunWorkerCommand::CancelStress {
                    target: app.run_target(problem),
                    run_id,
                },
            )?;
            Ok(app.stop_stress_sent(problem, run_id))
        }
        FrontendAction::InitializeStress => {
            let Some(problem) = app.selected_problem() else {
                return Ok(false);
            };
            let Some(stress_setup) = input.stress_setup else {
                return Ok(false);
            };
            Ok(initialize_problem_stress(app, problem, stress_setup))
        }
        FrontendAction::RefreshContest => {
            Ok(contest_refresh.is_some_and(|controller| controller.open(app)))
        }
        FrontendAction::SwitchContest => {
            Ok(contest_switch.is_some_and(|controller| controller.open()))
        }
        FrontendAction::ReturnToWorkspaceHome => {
            Ok(return_home_requested.is_some_and(|requested| {
                *requested = true;
                true
            }))
        }
    }
}

fn contains(area: ratatui::layout::Rect, column: u16, row: u16) -> bool {
    column >= area.x
        && column < area.x.saturating_add(area.width)
        && row >= area.y
        && row < area.y.saturating_add(area.height)
}

#[cfg(test)]
fn handle_pointer_event(
    app: &mut WatchApp,
    detail_layout: &mut detail_layout::DetailLayout,
    detail_scrollbar_drag: &mut DetailScrollbarDragState,
    pointer: PointerEvent,
    render_info: &view::RenderInfo,
) -> bool {
    handle_pointer_event_with_mouse_mode(
        app,
        detail_layout,
        detail_scrollbar_drag,
        pointer,
        render_info,
        MouseMode::Cells,
        None,
    )
}

fn projected_pixel_pointer(
    pointer: PointerEvent,
    mouse_mode: MouseMode,
) -> Option<(u32, u32, TerminalPixelMetrics, u64)> {
    let terminal::PointerPosition::AbsolutePixels { x, y } = pointer.position else {
        return None;
    };
    let MouseMode::Pixels {
        metrics,
        origin,
        generation,
    } = mouse_mode
    else {
        return None;
    };
    if pointer.pixel_generation != Some(generation) {
        return None;
    }
    let (x, y) = normalize_absolute_pixels(metrics, origin, x, y)?;
    Some((x, y, metrics, generation))
}

fn project_pointer_to_cells(pointer: PointerEvent, mouse_mode: MouseMode) -> Option<(u16, u16)> {
    match (pointer.position, mouse_mode) {
        (terminal::PointerPosition::Cells { column, row }, MouseMode::Cells) => Some((column, row)),
        (
            terminal::PointerPosition::AbsolutePixels { x, y },
            MouseMode::Pixels {
                metrics,
                origin,
                generation,
            },
        ) if pointer.pixel_generation == Some(generation) => {
            project_absolute_pixels_to_cells(metrics, origin, x, y)
        }
        _ => None,
    }
}

/// The same, as fine as the terminal tells it.
fn place_of_pointer(pointer: PointerEvent, mouse_mode: MouseMode) -> Option<mouse::PointerPlace> {
    match (pointer.position, mouse_mode) {
        (terminal::PointerPosition::Cells { column, row }, MouseMode::Cells) => {
            Some(mouse::PointerPlace::of_cell(column, row))
        }
        (
            terminal::PointerPosition::AbsolutePixels { x, y },
            MouseMode::Pixels {
                metrics,
                origin,
                generation,
            },
        ) if pointer.pixel_generation == Some(generation) => {
            mouse::PointerPlace::of_absolute_pixels(metrics, origin, x, y)
        }
        _ => None,
    }
}

fn handle_pointer_event_with_mouse_mode(
    app: &mut WatchApp,
    detail_layout: &mut detail_layout::DetailLayout,
    detail_scrollbar_drag: &mut DetailScrollbarDragState,
    pointer: PointerEvent,
    render_info: &view::RenderInfo,
    mouse_mode: MouseMode,
    current_destination: Option<&Path>,
) -> bool {
    let revision_before = app.detail_revision();
    if let Some((column, row)) = project_pointer_to_cells(pointer, mouse_mode)
        && pointer.kind == PointerKind::Down(PointerButton::Left)
        && let Some(target) = render_info.cases_row_target_at(app, column, row)
    {
        detail_scrollbar_drag.cancel();
        return match target.action {
            view::CasesRowAction::DeleteUserInput(id) => {
                click_user_input_delete(app, id, current_destination)
            }
            view::CasesRowAction::Select(selection) => app.select_case(selection),
        };
    }
    // Disarming is appearance-only. Capture its redraw signal before the action
    // (which may also disarm), and leave the current Detail interaction valid.
    let disarmed = matches!(pointer.kind, PointerKind::Down(_)) && app.disarm_user_input_delete();
    let changed = handle_pointer_event_after_delete_hit_test(
        app,
        detail_layout,
        detail_scrollbar_drag,
        pointer,
        render_info,
        mouse_mode,
        current_destination,
    );
    changed | disarmed | (app.detail_revision() != revision_before)
}

fn click_user_input_delete(app: &mut WatchApp, id: u64, destination: Option<&Path>) -> bool {
    if !app.can_delete_user_input(id) {
        return app.disarm_user_input_delete();
    }
    let state = app.current_problem().expect("checked delete target");
    if state.user_input_delete_armed != Some(id) {
        return app.arm_user_input_delete(id);
    }
    let problem_index = state.index.clone();
    app.disarm_user_input_delete();
    let result = destination
        .ok_or_else(|| io::Error::other("current contest destination is unavailable"))
        .and_then(|destination| {
            match crate::user_input::delete_user_input(destination, &problem_index, id) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    // NotFound can also originate from storage/metadata operations.
                    // Only a successful backend load proving this ID absent counts
                    // as success. Do not refresh other rows or an editor's baseline.
                    match crate::user_input::load_user_inputs(destination, &problem_index) {
                        Ok(inputs) if !inputs.iter().any(|input| input.id == id) => Ok(()),
                        Ok(_) => Err(error),
                        Err(reload_error) => Err(reload_error),
                    }
                }
                result => result,
            }
        });
    app.complete_user_input_delete(id, result.map_err(|error| error.to_string()));
    true
}

fn handle_pointer_event_after_delete_hit_test(
    app: &mut WatchApp,
    detail_layout: &mut detail_layout::DetailLayout,
    detail_scrollbar_drag: &mut DetailScrollbarDragState,
    pointer: PointerEvent,
    render_info: &view::RenderInfo,
    mouse_mode: MouseMode,
    current_destination: Option<&Path>,
) -> bool {
    if matches!(pointer.kind, PointerKind::Up(_)) {
        detail_scrollbar_drag.cancel();
        return false;
    }

    let Some((column, row)) = project_pointer_to_cells(pointer, mouse_mode) else {
        return false;
    };

    if matches!(pointer.kind, PointerKind::Down(_)) {
        // Every new press terminates a previous interaction before the new hit
        // target is interpreted.
        detail_scrollbar_drag.cancel();
    }

    if let PointerKind::Drag(PointerButton::Left) = pointer.kind {
        let Some(drag) = detail_scrollbar_drag.active else {
            return false;
        };
        let Some(scrollbar) = render_info.detail_scrollbar.as_ref() else {
            detail_scrollbar_drag.cancel();
            return false;
        };
        if scrollbar.identity != drag.identity
            || scrollbar.identity.layout.revision != app.detail_revision()
        {
            detail_scrollbar_drag.cancel();
            return false;
        }

        let target = match drag.coordinate {
            DragCoordinate::Cells { grab_offset }
                if matches!(pointer.position, terminal::PointerPosition::Cells { .. }) =>
            {
                scrollbar.geometry.scroll_for_drag(row, grab_offset)
            }
            DragCoordinate::Pixels {
                grab_offset_px,
                generation,
            } => {
                let Some((_, normalized_y, metrics, event_generation)) =
                    projected_pixel_pointer(pointer, mouse_mode)
                else {
                    return false;
                };
                if generation != event_generation {
                    return false;
                }
                scrollbar.geometry.scroll_for_pixel_drag(
                    normalized_y,
                    grab_offset_px,
                    metrics.cell_height_px,
                )
            }
            _ => return false,
        };
        return set_detail_scroll_from_user(
            app,
            detail_layout,
            target,
            Some(scrollbar.geometry.max_scroll),
        );
    }

    if let Some(new_input_area) = render_info.new_input_area
        && contains(new_input_area, column, row)
    {
        return match pointer.kind {
            PointerKind::Down(PointerButton::Left) => app.begin_new_user_input().unwrap_or(false),
            _ => false,
        };
    }

    if let Some(samples_body_area) = render_info.samples_body_area.or(render_info.samples_area)
        && contains(samples_body_area, column, row)
    {
        return match pointer.kind {
            PointerKind::ScrollUp => app.previous_case(),

            PointerKind::ScrollDown => app.next_case(),

            _ => false,
        };
    }

    if let PointerKind::Down(PointerButton::Left) = pointer.kind
        && let Some(target) =
            render_info.user_input_detail_action_at(app.detail_revision(), column, row)
    {
        return match target.action {
            view::UserInputDetailAction::Run => run_selected_user_input(app, current_destination),
            view::UserInputDetailAction::Edit => {
                sync_selected_user_input_before_edit(app, current_destination)
            }
            view::UserInputDetailAction::Save => current_destination
                .is_some_and(|destination| save_selected_user_input(app, destination)),
            view::UserInputDetailAction::Cancel => app.cancel_user_input_edit(),
        };
    }

    if let PointerKind::Down(PointerButton::Left) = pointer.kind
        && let Some(scrollbar) = render_info.detail_scrollbar.as_ref()
        && scrollbar.identity.layout.revision == app.detail_revision()
    {
        let projected_pixel = projected_pixel_pointer(pointer, mouse_mode);
        let hit = match projected_pixel {
            Some((_, normalized_y, metrics, generation)) => scrollbar.hit_test_pixels(
                column,
                row,
                normalized_y,
                metrics.cell_height_px,
                generation,
            ),
            None => scrollbar.geometry.hit_test(column, row),
        };
        if let Some(hit) = hit {
            return match hit {
                DetailScrollbarHit::Thumb { grab_offset } => {
                    let coordinate = match projected_pixel {
                        Some((_, normalized_y, metrics, generation)) => {
                            let Some(grab_offset_px) = scrollbar.pixel_grab_offset(
                                normalized_y,
                                metrics.cell_height_px,
                                generation,
                            ) else {
                                return false;
                            };
                            DragCoordinate::Pixels {
                                grab_offset_px,
                                generation,
                            }
                        }
                        None => DragCoordinate::Cells { grab_offset },
                    };
                    detail_scrollbar_drag.active = Some(DetailScrollbarDrag {
                        identity: scrollbar.identity,
                        coordinate,
                    });
                    false
                }
                DetailScrollbarHit::TopCap => set_detail_scroll_from_user(
                    app,
                    detail_layout,
                    0,
                    Some(scrollbar.geometry.max_scroll),
                ),
                DetailScrollbarHit::BottomCap => set_detail_scroll_from_user(
                    app,
                    detail_layout,
                    scrollbar.geometry.max_scroll,
                    Some(scrollbar.geometry.max_scroll),
                ),
                DetailScrollbarHit::Track => set_detail_scroll_from_user(
                    app,
                    detail_layout,
                    scrollbar.geometry.scroll_for_track_click(row),
                    Some(scrollbar.geometry.max_scroll),
                ),
            };
        }
    }

    if let PointerKind::Down(PointerButton::Left) = pointer.kind
        && let Some(header) =
            render_info.detail_section_header_at(app.detail_revision(), column, row)
    {
        detail_scrollbar_drag.toggle_fold_animation(app, header.kind, Instant::now());
        return true;
    }

    if contains(render_info.detail_area, column, row) {
        return match pointer.kind {
            PointerKind::ScrollUp => {
                let target = app.detail_scroll().saturating_sub(DETAIL_SCROLL_LINES);
                set_detail_scroll_from_user(
                    app,
                    detail_layout,
                    target,
                    render_info.max_detail_scroll,
                )
            }

            PointerKind::ScrollDown => {
                let target = app.detail_scroll().saturating_add(DETAIL_SCROLL_LINES);
                set_detail_scroll_from_user(
                    app,
                    detail_layout,
                    target,
                    render_info.max_detail_scroll,
                )
            }

            _ => false,
        };
    }

    false
}

fn set_detail_scroll_from_user(
    app: &mut WatchApp,
    detail_layout: &mut detail_layout::DetailLayout,
    target: usize,
    max_scroll: Option<usize>,
) -> bool {
    detail_layout.cancel_pending_scroll_reconciliation_for_user_input();
    app.set_detail_scroll_from_user(max_scroll.map_or(target, |max| target.min(max)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "macos", windows))]
    mod debugging;
    mod run_order;
    mod user_input_delete;
    mod user_input_lifecycle;
    mod user_input_runs;
    use crate::language::Language;
    use crate::model::{Contest, Problem};
    use crate::stress::CandidateFailureKind;
    use ratatui::{Terminal, backend::TestBackend};
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use terminal::{PointerButton as MouseButton, PointerKind as MouseEventKind};

    fn configured_auth() -> Arc<SessionAuth> {
        SessionAuth::configured_for_test("REVEL_SESSION=tui-test-credential")
    }

    fn app() -> WatchApp {
        app_with_problems(&[3])
    }

    fn select_on_unblocked_save(target: SavedSource) -> SavedViewFrontend {
        SavedViewFrontend {
            initial_source: None,
            update: Box::new(move |event| match event {
                SavedViewEvent::Poll { blocked: true } => {
                    SavedViewUpdate::Status(Some("hold".into()))
                }
                SavedViewEvent::Poll { blocked: false } => SavedViewUpdate::Select(target.clone()),
                SavedViewEvent::ManualCommit => panic!("test does not commit a manual switch"),
            }),
        }
    }

    #[test]
    fn saved_selection_waits_for_input_batch_and_preserves_an_unsaved_user_input() {
        let destination = Path::new("workspace/abc123");
        let mut app = app_with_problems(&[1, 1]);
        let mut view = select_on_unblocked_save(SavedSource {
            target: app.run_target(1),
            path: destination.join("B.py"),
            name: crate::source_name::SourceName::fixture(&["A", "B"], "B.py"),
        });
        assert!(app.begin_new_user_input().unwrap());
        assert!(app.edit_user_input_insert("pending draft"));
        let events = VecDeque::from([test_key_press('j')]);
        assert_eq!(
            poll_saved_view(&mut view, &mut app, destination, &events, false),
            (false, false)
        );
        assert!(
            app.saved_view_status.is_none(),
            "the delivered input batch owns routing"
        );

        let events = VecDeque::new();
        assert_eq!(
            poll_saved_view(&mut view, &mut app, destination, &events, false),
            (true, false)
        );
        assert_eq!(app.selected_problem(), Some(0));
        assert_eq!(
            app.selected_user_input_edit().unwrap().buffer(),
            "pending draft"
        );
        assert!(app.cancel_user_input_edit());
        assert_eq!(
            poll_saved_view(&mut view, &mut app, destination, &events, false),
            (true, false)
        );
        assert_eq!(app.selected_problem(), Some(1));
        assert_eq!(app.current_source_language(), Some(Language::Python));
        assert!(app.current_problem().unwrap().run.id.is_none());
    }

    #[test]
    fn saved_selection_of_the_shown_problem_keeps_the_selected_sample() {
        let destination = Path::new("workspace/abc123");
        let mut app = app_with_problems(&[3, 3]);
        let events = VecDeque::new();
        let save = |app: &mut WatchApp, problem: usize, source: &str| {
            let mut view = select_on_unblocked_save(SavedSource {
                target: app.run_target(problem),
                path: destination.join(source),
                name: crate::source_name::SourceName::fixture(&["A", "B"], source),
            });
            poll_saved_view(&mut view, app, destination, &events, false);
        };
        assert!(app.select_sample(2));
        // The same problem, first with a source it did not have, then with the same one.
        for source in ["A.cpp", "A.cpp", "A.py"] {
            save(&mut app, 0, source);
            assert_eq!(app.selected_problem(), Some(0));
            assert_eq!(app.selected_test_case(), Some(1), "{source}");
        }
        save(&mut app, 1, "B.cpp");
        assert_eq!(app.selected_problem(), Some(1));
        assert_eq!(app.selected_test_case(), Some(0));
    }

    #[test]
    fn saved_selection_waits_for_submit_without_changing_the_confirmed_source() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path();
        write_valid_submit_metadata(destination);
        fs::write(destination.join("A.cpp"), "exact confirmed source\n").unwrap();
        let mut app = app_with_problems(&[1, 1]);
        let mut view = select_on_unblocked_save(SavedSource {
            target: app.run_target(1),
            path: destination.join("B.py"),
            name: crate::source_name::SourceName::fixture(&["A", "B"], "B.py"),
        });
        let hub = SubmissionHub::new();
        let mut submit = SubmitController::new(
            destination,
            Language::Cpp,
            PythonRuntime::CPython,
            configured_auth(),
        );
        assert!(submit.open(&app, &hub));
        let events = VecDeque::new();
        poll_saved_view(
            &mut view,
            &mut app,
            destination,
            &events,
            submit.modal_active(),
        );
        assert_eq!(app.selected_problem(), Some(0));
        assert!(submit.handle_key_with_start(
            key(KeyCode::Enter, KeyEventKind::Press),
            &app,
            |key, problem, _, plan| {
                assert_eq!(key.contest_id, "abc123");
                assert_eq!(problem, "A");
                assert_eq!(
                    crate::commands::submit::prepare_submit(plan)
                        .unwrap()
                        .test_source_snapshot(),
                    "exact confirmed source\n"
                );
                Ok(1)
            }
        ));
        assert!(submit.modal().unwrap().is_starting());
        poll_saved_view(
            &mut view,
            &mut app,
            destination,
            &events,
            submit.modal_active(),
        );
        assert_eq!(app.selected_problem(), Some(0));
        submit.close();
        poll_saved_view(
            &mut view,
            &mut app,
            destination,
            &events,
            submit.modal_active(),
        );
        assert_eq!(app.selected_problem(), Some(1));
    }

    fn app_with_problems(sample_counts: &[usize]) -> WatchApp {
        WatchApp::new(
            &contest_with_problems(sample_counts),
            sample_counts.to_vec(),
        )
        .unwrap()
    }

    fn contest_with_problems(sample_counts: &[usize]) -> Contest {
        Contest {
            contest_id: "abc123".to_string(),
            problems: sample_counts
                .iter()
                .enumerate()
                .map(|(index, sample_count)| Problem {
                    index: char::from(b'A' + index as u8).to_string(),
                    title: format!("Problem {index}"),
                    task_id: format!("abc123_{index}"),
                    url: format!("https://example.invalid/{index}"),
                    sample_count: *sample_count,
                })
                .collect(),
        }
    }

    fn write_valid_submit_metadata(destination: &Path) {
        crate::workspace::save_metadata(
            destination,
            &Contest {
                contest_id: "abc123".to_string(),
                problems: vec![Problem {
                    index: "A".to_string(),
                    title: "Problem 0".to_string(),
                    task_id: "abc123_0".to_string(),
                    url: "https://atcoder.jp/contests/abc123/tasks/abc123_0".to_string(),
                    sample_count: 3,
                }],
            },
        )
        .unwrap();
    }

    fn handle_stress_setup_key(
        app: &mut WatchApp,
        code: KeyCode,
        destination: &Path,
        contest: &Contest,
        run_tx: &Sender<RunWorkerCommand>,
    ) -> io::Result<bool> {
        handle_key_event_with_stress_context(
            app,
            key(code, KeyEventKind::Press),
            run_tx,
            Some(destination),
            Some(StressSetupContext {
                destination,
                contest,
            }),
        )
    }

    fn foldable_app(actual: String) -> WatchApp {
        let mut app = app_with_problems(&[1]);
        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let request = app.queue_stress(0, 123).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.stress_event(
            0,
            request.run_id,
            message::StressEvent::Started {
                base_seed: 123,
                case_limit: None,
            },
        ));
        assert!(app.stress_event(
            0,
            request.run_id,
            message::StressEvent::Failed {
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

    fn rendered_fold_info(app: &WatchApp, width: u16, height: u16) -> view::RenderInfo {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = detail_layout::DetailLayout::default();
        let mut info = view::RenderInfo::default();
        terminal
            .draw(|frame| info = view::render(frame, app, &mut layout))
            .unwrap();
        info
    }

    fn rendered_app_text(app: &WatchApp, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = detail_layout::DetailLayout::default();
        terminal
            .draw(|frame| {
                view::render(frame, app, &mut layout);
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

    fn key(code: KeyCode, kind: KeyEventKind) -> KeyEvent {
        KeyEvent {
            code,
            kind,
            modifiers: terminal::Modifiers::default(),
        }
    }

    fn run_request(command: RunWorkerCommand) -> RunRequest {
        match command {
            RunWorkerCommand::Run(request) => request,
            RunWorkerCommand::CancelStress { target, run_id } => {
                panic!("expected run command, got stress cancellation {target:?}/{run_id}")
            }
            RunWorkerCommand::SourceRemoved { .. } => {
                panic!("expected run command, got User Input retirement")
            }
            RunWorkerCommand::WorkspaceSave { .. } => {
                panic!("expected a direct UI run command")
            }
        }
    }

    #[test]
    fn submission_animation_redraw_tracks_latest_unfinished_phase_and_help_visibility() {
        let unfinished = submission::SubmissionDisplayState {
            current: Some(submission::TuiSubmissionState::Status(
                crate::atcoder::submission_tracking::SubmissionStatus::JudgingProgress {
                    judged: 16,
                    total: 77,
                    provisional: None,
                },
            )),
            attempt: None,
        };
        let final_state = submission::SubmissionDisplayState {
            current: Some(submission::TuiSubmissionState::Status(
                crate::atcoder::submission_tracking::SubmissionStatus::Finished(
                    crate::atcoder::submission_tracking::SubmissionResult::new(
                        crate::atcoder::submission_tracking::Verdict::Accepted,
                    ),
                ),
            )),
            attempt: None,
        };
        let phase_zero = view::SubmissionAnimationPhase::from_elapsed(Duration::ZERO);
        let phase_one = view::SubmissionAnimationPhase::from_elapsed(Duration::from_millis(350));

        assert!(submission_animation_visible(false, Some(unfinished)));
        assert!(!submission_animation_redraw_needed(
            false,
            Some(unfinished),
            Some(phase_zero),
            phase_zero,
        ));
        assert!(submission_animation_redraw_needed(
            false,
            Some(unfinished),
            Some(phase_zero),
            phase_one,
        ));
        assert!(!submission_animation_redraw_needed(
            false,
            Some(final_state),
            Some(phase_zero),
            phase_one,
        ));
        assert!(!submission_animation_redraw_needed(
            true,
            Some(unfinished),
            Some(phase_zero),
            phase_one,
        ));
        assert!(!submission_animation_redraw_needed(
            false,
            None,
            Some(phase_zero),
            phase_one,
        ));

        let older_unfinished_latest_final = [unfinished, final_state];
        assert!(!submission_animation_visible(
            false,
            older_unfinished_latest_final.last().copied(),
        ));
        let older_final_latest_unfinished = [final_state, unfinished];
        assert!(submission_animation_visible(
            false,
            older_final_latest_unfinished.last().copied(),
        ));
    }

    fn received_run(receiver: &Receiver<RunWorkerCommand>) -> RunRequest {
        run_request(receiver.try_recv().unwrap())
    }

    fn received_runs(receiver: &Receiver<RunWorkerCommand>) -> Vec<RunRequest> {
        receiver.try_iter().map(run_request).collect()
    }

    fn resize(columns: u16, rows: u16) -> TerminalEvent {
        TerminalEvent::Resize(terminal::TerminalSize { columns, rows })
    }

    fn handle_key(app: &mut WatchApp, code: KeyCode, kind: KeyEventKind) -> bool {
        let (run_tx, _run_rx) = mpsc::channel();

        handle_key_event(app, key(code, kind), &run_tx).unwrap()
    }

    fn handle_terminal_events(
        app: &mut WatchApp,
        render_info: &view::RenderInfo,
        events: &mut VecDeque<TerminalEvent>,
        run_tx: &Sender<RunWorkerCommand>,
    ) -> io::Result<bool> {
        let mut detail_layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        super::handle_terminal_events(
            app,
            &mut detail_layout,
            &mut drag,
            render_info,
            events,
            run_tx,
        )
    }

    fn handle_frontend_terminal_events(
        app: &mut WatchApp,
        render_info: &view::RenderInfo,
        events: &mut VecDeque<TerminalEvent>,
        run_tx: &Sender<RunWorkerCommand>,
        stress_setup: Option<StressSetupContext<'_>>,
        contest_switch: Option<&mut ContestSwitchController<'_>>,
        command_palette: &mut CommandPalette,
    ) -> io::Result<bool> {
        let mut detail_layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        super::handle_terminal_events_with_mouse_mode(
            app,
            &mut detail_layout,
            &mut drag,
            render_info,
            events,
            MouseMode::Cells,
            FrontendInputContext {
                terminal: TerminalInputContext::new(run_tx, None, stress_setup),
                contest_switch,
                contest_refresh: None,
                return_home_requested: None,
                command_palette: Some(command_palette),
                open_source: None,
                submit: None,
                editor_targets: None,
                editor: None,
                debug: None,
            },
        )
    }

    #[test]
    fn shortcut_help_is_one_shot_without_consuming_the_next_action() {
        let (run_tx, _run_rx) = mpsc::channel();
        let info = view::RenderInfo::default();
        let mut app = app();

        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('?'),
            KeyEventKind::Press,
        ))]);
        assert!(handle_terminal_events(&mut app, &info, &mut events, &run_tx).unwrap());
        assert!(app.shortcut_help_visible());

        for kind in [
            KeyEventKind::Repeat,
            KeyEventKind::Press,
            KeyEventKind::Release,
        ] {
            let mut events = VecDeque::from([TerminalEvent::Key(key(KeyCode::Char('?'), kind))]);
            assert!(!handle_terminal_events(&mut app, &info, &mut events, &run_tx).unwrap());
            assert!(app.shortcut_help_visible());
        }

        let side_pane_before = app.side_pane_enabled();
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('s'),
            KeyEventKind::Press,
        ))]);
        assert!(handle_terminal_events(&mut app, &info, &mut events, &run_tx).unwrap());
        assert!(!app.shortcut_help_visible());
        assert_ne!(app.side_pane_enabled(), side_pane_before);

        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('?'),
            KeyEventKind::Press,
        ))]);
        handle_terminal_events(&mut app, &info, &mut events, &run_tx).unwrap();
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Escape,
            KeyEventKind::Press,
        ))]);
        assert!(handle_terminal_events(&mut app, &info, &mut events, &run_tx).unwrap());
        assert!(!app.shortcut_help_visible());
        assert!(!app.should_quit());

        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('?'),
            KeyEventKind::Press,
        ))]);
        handle_terminal_events(&mut app, &info, &mut events, &run_tx).unwrap();
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Escape,
            KeyEventKind::Repeat,
        ))]);
        assert!(handle_terminal_events(&mut app, &info, &mut events, &run_tx).unwrap());
        assert!(!app.shortcut_help_visible());
        assert!(!app.should_quit());
    }

    #[test]
    fn global_quit_pre_scan_obeys_shortcut_help_before_editor_semantics() {
        let mut editor_app = app();
        assert!(editor_app.begin_new_user_input().unwrap());
        editor_app.show_shortcut_help();
        let escape_then_q = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Escape, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);

        assert!(!contains_plain_global_quit_event(
            &escape_then_q,
            &editor_app
        ));
        let repeated_help_then_escape_q = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Char('?'), KeyEventKind::Repeat)),
            TerminalEvent::Key(key(KeyCode::Escape, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        assert!(!contains_plain_global_quit_event(
            &repeated_help_then_escape_q,
            &editor_app
        ));

        let mut root_app = app();
        root_app.show_shortcut_help();
        let q = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('q'),
            KeyEventKind::Press,
        ))]);
        assert!(contains_plain_global_quit_event(&q, &root_app));
    }

    #[test]
    fn global_quit_pre_scan_tracks_submit_shortcut_modal_transition() {
        let submit_then_q = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Char('t'), KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);

        assert!(!contains_plain_global_quit_event(&submit_then_q, &app()));

        let mut help_app = app();
        help_app.show_shortcut_help();
        assert!(!contains_plain_global_quit_event(&submit_then_q, &help_app));

        let unavailable_app = app_with_problems(&[]);
        assert!(contains_plain_global_quit_event(
            &submit_then_q,
            &unavailable_app
        ));
    }

    #[test]
    fn global_quit_pre_scan_uses_submit_transition_from_command_palette() {
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "submit".to_string();
        assert_eq!(palette.selected_action(), Some(FrontendAction::Submit));
        let submit_then_q = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);

        assert!(!contains_global_quit_event_with_palette(
            &submit_then_q,
            &app(),
            &palette,
        ));
    }

    #[test]
    fn return_home_stops_global_quit_pre_scan_before_later_q() {
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "home".to_string();
        assert_eq!(
            palette.selected_action(),
            Some(FrontendAction::ReturnToWorkspaceHome)
        );
        let return_then_q = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);

        assert!(!contains_global_quit_event_with_palette(
            &return_then_q,
            &app(),
            &palette,
        ));
    }

    #[test]
    fn return_home_stops_dispatch_before_later_q_in_the_same_batch() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let context = workspace_context(root.path());
        let mut resolve = |_: &str| ContestSwitchResolution::rejected(None, "invalid".into());
        let mut contest_switch = ContestSwitchController::new(
            &context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "back".to_string();
        let mut return_home_requested = false;
        let mut app = app();
        let (run_tx, _run_rx) = mpsc::channel();
        let mut events = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);

        assert!(
            super::handle_terminal_events_with_mouse_mode(
                &mut app,
                &mut detail_layout::DetailLayout::default(),
                &mut DetailScrollbarDragState::default(),
                &view::RenderInfo::default(),
                &mut events,
                MouseMode::Cells,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(&run_tx, None, None),
                    contest_switch: Some(&mut contest_switch),
                    contest_refresh: None,
                    return_home_requested: Some(&mut return_home_requested),
                    command_palette: Some(&mut palette),
                    open_source: None,
                    submit: None,
                    editor_targets: None,
                    editor: None,
                    debug: None,
                },
            )
            .unwrap()
        );
        assert!(return_home_requested);
        assert!(!app.should_quit());
        assert_eq!(
            events,
            [TerminalEvent::Key(key(
                KeyCode::Char('q'),
                KeyEventKind::Press
            ))]
        );
    }

    #[test]
    fn unavailable_return_home_and_palette_escape_do_not_request_navigation() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let standalone = AppContext::Standalone {
            launch_root: current.clone(),
        };
        let mut resolve = |_: &str| ContestSwitchResolution::rejected(None, "invalid".into());
        let mut contest_switch = ContestSwitchController::new(
            &standalone,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "home".to_string();
        let mut return_home_requested = false;
        let mut app = app();
        let (run_tx, _run_rx) = mpsc::channel();
        let mut enter =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);

        assert!(
            !super::handle_terminal_events_with_mouse_mode(
                &mut app,
                &mut detail_layout::DetailLayout::default(),
                &mut DetailScrollbarDragState::default(),
                &view::RenderInfo::default(),
                &mut enter,
                MouseMode::Cells,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(&run_tx, None, None),
                    contest_switch: Some(&mut contest_switch),
                    contest_refresh: None,
                    return_home_requested: Some(&mut return_home_requested),
                    command_palette: Some(&mut palette),
                    open_source: None,
                    submit: None,
                    editor_targets: None,
                    editor: None,
                    debug: None,
                },
            )
            .unwrap()
        );
        assert!(!return_home_requested);
        assert!(palette.is_active());

        assert_eq!(
            palette.handle_key(key(KeyCode::Escape, KeyEventKind::Press)),
            CommandPaletteKeyResult::Handled(true)
        );
        assert!(!return_home_requested);
        assert!(!palette.is_active());
    }

    #[test]
    fn shortcut_help_then_submit_opens_the_existing_submit_modal() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("A.cpp"), "cpp\n").unwrap();
        let (run_tx, _run_rx) = mpsc::channel();
        let mut app = app();
        let mut hub = SubmissionHub::new();
        let mut submit_controller = SubmitController::new(
            temp.path(),
            Language::Cpp,
            PythonRuntime::CPython,
            configured_auth(),
        );

        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('?'),
            KeyEventKind::Press,
        ))]);
        handle_terminal_events(&mut app, &view::RenderInfo::default(), &mut events, &run_tx)
            .unwrap();
        assert!(app.shortcut_help_visible());

        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('t'),
            KeyEventKind::Press,
        ))]);
        assert!(
            super::handle_terminal_events_with_mouse_mode(
                &mut app,
                &mut detail_layout::DetailLayout::default(),
                &mut DetailScrollbarDragState::default(),
                &view::RenderInfo::default(),
                &mut events,
                MouseMode::Cells,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(&run_tx, Some(temp.path()), None),
                    contest_switch: None,
                    contest_refresh: None,
                    return_home_requested: None,
                    command_palette: None,
                    open_source: None,
                    submit: Some(SubmitInputContext {
                        controller: &mut submit_controller,
                        hub: &mut hub,
                    }),
                    editor_targets: None,
                    editor: None,
                    debug: None,
                },
            )
            .unwrap()
        );
        assert!(!app.shortcut_help_visible());
        assert!(submit_controller.modal_active());
    }

    #[derive(Debug)]
    struct RecordingSourceEditor {
        mode: EditorLaunchMode,
        resolve_error: Option<String>,
        launch_error: Option<String>,
        terminal_restore_error: Option<String>,
        resolve_calls: usize,
        external_targets: Vec<PathBuf>,
        terminal_targets: Vec<PathBuf>,
    }

    impl RecordingSourceEditor {
        fn new(mode: EditorLaunchMode) -> Self {
            Self {
                mode,
                resolve_error: None,
                launch_error: None,
                terminal_restore_error: None,
                resolve_calls: 0,
                external_targets: Vec::new(),
                terminal_targets: Vec::new(),
            }
        }
    }

    impl EditorHost for RecordingSourceEditor {
        fn resolve(&mut self) -> Result<ResolvedEditor, String> {
            self.resolve_calls += 1;
            if let Some(error) = self.resolve_error.clone() {
                return Err(error);
            }
            Ok(ResolvedEditor {
                program: "test-editor".into(),
                args: Vec::new(),
                mode: self.mode,
                source: crate::editor::EditorSource::Config,
            })
        }

        fn launch_external(
            &mut self,
            _editor: &ResolvedEditor,
            target: &Path,
        ) -> Result<(), EditorLaunchError> {
            self.external_targets.push(target.to_path_buf());
            self.launch_error
                .clone()
                .map_or(Ok(()), |error| Err(EditorLaunchError::Recoverable(error)))
        }

        fn launch_terminal(
            &mut self,
            _editor: &ResolvedEditor,
            target: &Path,
        ) -> Result<(), EditorLaunchError> {
            self.terminal_targets.push(target.to_path_buf());
            if let Some(error) = self.terminal_restore_error.clone() {
                return Err(EditorLaunchError::TerminalRestore(error));
            }
            self.launch_error
                .clone()
                .map_or(Ok(()), |error| Err(EditorLaunchError::Recoverable(error)))
        }
    }

    #[test]
    fn home_editor_bridge_reuses_routing_recoverability_and_terminal_discard_contract() {
        let target = Path::new("settings.toml");
        let mut external = RecordingSourceEditor::new(EditorLaunchMode::External);
        assert_eq!(
            launch_home_editor_with_host(&mut external, target).unwrap(),
            HomeEditorOutcome {
                result: HomeEditorResult::Launched,
                discard_input_batch: false
            }
        );
        assert_eq!(external.external_targets, [target.to_path_buf()]);
        assert!(external.terminal_targets.is_empty());

        let mut terminal = RecordingSourceEditor::new(EditorLaunchMode::Terminal);
        assert_eq!(
            launch_home_editor_with_host(&mut terminal, target).unwrap(),
            HomeEditorOutcome {
                result: HomeEditorResult::Launched,
                discard_input_batch: true
            }
        );
        assert_eq!(terminal.terminal_targets, [target.to_path_buf()]);
        assert!(terminal.external_targets.is_empty());

        terminal.launch_error = Some("launch failed".to_string());
        assert_eq!(
            launch_home_editor_with_host(&mut terminal, target).unwrap(),
            HomeEditorOutcome {
                result: HomeEditorResult::RecoverableError("launch failed".to_string()),
                discard_input_batch: true,
            }
        );
        assert_eq!(terminal.terminal_targets.len(), 2);

        let mut external_failure = RecordingSourceEditor::new(EditorLaunchMode::External);
        external_failure.launch_error = Some("launch failed".to_string());
        assert_eq!(
            launch_home_editor_with_host(&mut external_failure, target).unwrap(),
            HomeEditorOutcome {
                result: HomeEditorResult::RecoverableError("launch failed".to_string()),
                discard_input_batch: false,
            }
        );

        terminal.launch_error = None;
        terminal.terminal_restore_error = Some("restore failed".to_string());
        assert_eq!(
            launch_home_editor_with_host(&mut terminal, target)
                .unwrap_err()
                .to_string(),
            "restore failed"
        );
    }

    #[derive(Debug)]
    struct RecordingSourceCreator {
        template: String,
        error: Option<String>,
        race_contents: Option<String>,
        calls: Vec<(PathBuf, String, Language)>,
    }

    impl RecordingSourceCreator {
        fn new(template: &str) -> Self {
            Self {
                template: template.to_string(),
                error: None,
                race_contents: None,
                calls: Vec::new(),
            }
        }
    }

    impl SourceCreator for RecordingSourceCreator {
        fn create(
            &mut self,
            destination: &Path,
            problem_index: &str,
            language: Language,
        ) -> Result<PathBuf, String> {
            self.calls.push((
                destination.to_path_buf(),
                problem_index.to_string(),
                language,
            ));
            if let Some(error) = self.error.clone() {
                return Err(error);
            }
            if let Some(contents) = self.race_contents.take() {
                let path = crate::workspace::source_file_path(destination, problem_index, language)
                    .map_err(|error| error.to_string())?;
                fs::write(path, contents).map_err(|error| error.to_string())?;
            }
            crate::workspace::create_source_file(
                destination,
                problem_index,
                language,
                &self.template,
            )
            .map_err(|error| error.to_string())
        }
    }

    struct LiveTemplateSourceCreator {
        templates_dir: PathBuf,
    }

    impl SourceCreator for LiveTemplateSourceCreator {
        fn create(
            &mut self,
            destination: &Path,
            problem_index: &str,
            language: Language,
        ) -> Result<PathBuf, String> {
            let mut reporter = crate::ui::NullReporter;
            crate::commands::create_source_from_templates(
                destination,
                problem_index,
                language,
                &self.templates_dir,
                &mut reporter,
            )
            .map_err(|error| error.to_string())
        }
    }

    fn handle_open_source_events(
        app: &mut WatchApp,
        render_info: &view::RenderInfo,
        events: &mut VecDeque<TerminalEvent>,
        controller: &mut OpenSourceController,
        editor: &mut dyn EditorHost,
        creator: &mut dyn SourceCreator,
        command_palette: Option<&mut CommandPalette>,
    ) -> io::Result<bool> {
        let (run_tx, _run_rx) = mpsc::channel();
        let mut detail_layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        super::handle_terminal_events_with_mouse_mode(
            app,
            &mut detail_layout,
            &mut drag,
            render_info,
            events,
            MouseMode::Cells,
            FrontendInputContext {
                terminal: TerminalInputContext::new(&run_tx, None, None),
                contest_switch: None,
                contest_refresh: None,
                return_home_requested: None,
                command_palette,
                open_source: Some(OpenSourceInputContext {
                    controller,
                    creator,
                }),
                submit: None,
                editor_targets: None,
                editor: Some(EditorInputContext {
                    host: editor,
                    discard_input_batch: false,
                }),
                debug: None,
            },
        )
    }

    fn editor_target_controller(
        current_destination: &Path,
        default_language: Language,
        templates_dir: &Path,
    ) -> EditorTargetController {
        EditorTargetController::new(
            current_destination,
            default_language,
            Ok(templates_dir.to_path_buf()),
        )
    }

    fn handle_editor_target_events(
        app: &mut WatchApp,
        render_info: &view::RenderInfo,
        events: &mut VecDeque<TerminalEvent>,
        controller: &mut EditorTargetController,
        editor: &mut dyn EditorHost,
        command_palette: Option<&mut CommandPalette>,
        contest_switch: Option<&mut ContestSwitchController<'_>>,
    ) -> io::Result<bool> {
        let (run_tx, _run_rx) = mpsc::channel();
        let mut detail_layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        super::handle_terminal_events_with_mouse_mode(
            app,
            &mut detail_layout,
            &mut drag,
            render_info,
            events,
            MouseMode::Cells,
            FrontendInputContext {
                terminal: TerminalInputContext::new(&run_tx, None, None),
                contest_switch,
                contest_refresh: None,
                return_home_requested: None,
                command_palette,
                open_source: None,
                submit: None,
                editor_targets: Some(controller),
                editor: Some(EditorInputContext {
                    host: editor,
                    discard_input_batch: false,
                }),
                debug: None,
            },
        )
    }

    fn workspace_context(root: &Path) -> AppContext {
        AppContext::Workspace {
            root: root.to_path_buf(),
        }
    }

    fn create_file_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        let result = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let result = std::os::windows::fs::symlink_file(target, link);

        match result {
            Ok(()) => true,
            #[cfg(windows)]
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    || error.raw_os_error() == Some(1314) =>
            {
                false
            }
            Err(error) => panic!("failed to create file symlink: {error}"),
        }
    }

    fn successful_create_task() -> ContestSwitchTask {
        Arc::new(|_, _| Ok(()))
    }

    fn failing_create_task() -> ContestSwitchTask {
        Arc::new(|_, _| Err(io::Error::other("contest fetch failed").into()))
    }

    fn wait_for_create_operation(controller: &mut ContestSwitchController<'_>) {
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while controller.operation.active.is_some() && std::time::Instant::now() < deadline {
            controller.handle_operation_messages();
            thread::yield_now();
        }
        controller.handle_operation_messages();
        assert!(
            controller.operation.active.is_none(),
            "contest creation operation did not finish"
        );
    }

    fn set_displayed_contest_id(controller: &mut ContestSwitchController<'_>, contest_id: &str) {
        controller.modal.as_mut().unwrap().contest_id = contest_id.to_string();
        controller.refresh_resolution();
    }

    fn palette_labels(query: &str) -> Vec<&'static str> {
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = query.to_string();
        palette
            .filtered_actions()
            .into_iter()
            .map(FrontendAction::label)
            .collect()
    }

    fn prepared_check(ready: Arc<std::sync::atomic::AtomicBool>) -> RefreshPreparedCheck {
        Arc::new(move || Ok(ready.load(std::sync::atomic::Ordering::Acquire)))
    }

    fn wait_for_refresh_operation(controller: &mut RefreshContestController) {
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while controller.operation.active.is_some() && std::time::Instant::now() < deadline {
            controller.handle_operation_messages();
            thread::yield_now();
        }
        controller.handle_operation_messages();
        assert!(
            controller.operation.active.is_none(),
            "contest refresh operation did not finish"
        );
    }

    fn handle_refresh_frontend_events(
        app: &mut WatchApp,
        events: &mut VecDeque<TerminalEvent>,
        refresh: &mut RefreshContestController,
        palette: Option<&mut CommandPalette>,
    ) -> io::Result<bool> {
        let (run_tx, _run_rx) = mpsc::channel();
        let mut detail_layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        super::handle_terminal_events_with_mouse_mode(
            app,
            &mut detail_layout,
            &mut drag,
            &view::RenderInfo::default(),
            events,
            MouseMode::Cells,
            FrontendInputContext {
                terminal: TerminalInputContext::new(&run_tx, None, None),
                contest_switch: None,
                contest_refresh: Some(refresh),
                return_home_requested: None,
                command_palette: palette,
                open_source: None,
                submit: None,
                editor_targets: None,
                editor: None,
                debug: None,
            },
        )
    }

    #[test]
    fn command_palette_opens_closes_and_reopens_without_persisting_query() {
        let mut app = app();
        let (run_tx, _run_rx) = mpsc::channel();
        let mut palette = CommandPalette::default();
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char(':'),
            KeyEventKind::Press,
        ))]);

        assert!(
            handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                None,
                &mut palette,
            )
            .unwrap()
        );
        assert!(palette.is_active());
        assert_eq!(palette.query, "");
        assert_eq!(palette.selected_action(), Some(FrontendAction::RunTests));

        assert_eq!(
            palette.handle_key(key(KeyCode::Char('q'), KeyEventKind::Press)),
            CommandPaletteKeyResult::Handled(true)
        );
        assert_eq!(palette.query, "q");
        assert_eq!(
            palette.handle_key(key(KeyCode::Escape, KeyEventKind::Press)),
            CommandPaletteKeyResult::Handled(true)
        );
        assert!(!palette.is_active());
        assert_eq!(palette.query, "");

        palette.open();
        assert!(palette.is_active());
        assert_eq!(palette.query, "");
        assert_eq!(palette.selected_action(), Some(FrontendAction::RunTests));

        palette.handle_key(key(KeyCode::Char('a'), KeyEventKind::Press));
        palette.handle_key(key(KeyCode::Char('\u{301}'), KeyEventKind::Press));
        assert_eq!(palette.query, "a\u{301}");
        assert_eq!(
            palette.handle_key(key(KeyCode::Backspace, KeyEventKind::Repeat)),
            CommandPaletteKeyResult::Handled(true)
        );
        assert_eq!(palette.query, "");
        assert_eq!(
            palette.handle_key(key(KeyCode::Char('x'), KeyEventKind::Release)),
            CommandPaletteKeyResult::Handled(false)
        );
        assert_eq!(palette.query, "");
    }

    #[test]
    fn command_palette_search_is_case_insensitive_word_prefix_matching() {
        for (query, expected) in [
            ("sw", vec!["Switch Contest"]),
            ("con", vec!["Refresh Contest", "Switch Contest"]),
            ("sta", vec!["Start Stress"]),
            (
                "str",
                vec!["Start Stress", "Stop Stress", "Initialize Stress"],
            ),
            ("stop", vec!["Stop Stress", "Stop Debugging"]),
            ("ini", vec!["Initialize Stress"]),
            (
                "deb",
                vec!["Toggle Debug", "Debug Sample", "Stop Debugging"],
            ),
            ("pan", vec!["Toggle Side Pane", "Change Side Pane Mode"]),
            ("tes", vec!["Run Tests"]),
            ("open", vec!["Open Source", "Open Template"]),
            ("sou", vec!["Open Source"]),
            ("workspace", vec!["Back to Workspace Home"]),
            ("template", vec!["Open Template"]),
            ("Sw", vec!["Switch Contest"]),
            ("sW cOn", vec!["Switch Contest"]),
            ("to side", vec!["Toggle Side Pane"]),
            ("does-not-match", vec![]),
        ] {
            assert_eq!(palette_labels(query), expected, "query {query:?}");
        }

        assert!(command_matches("Switch Contest", "  sw   con "));
        assert!(!command_matches("Switch Contest", "switching"));
        assert!(palette_labels("settings").is_empty());
        assert!(palette_labels("global config").is_empty());
        assert!(palette_labels("workspace config").is_empty());
    }

    #[test]
    fn command_palette_selection_wraps_resets_on_filter_and_never_auto_runs() {
        let mut palette = CommandPalette::default();
        palette.open();
        assert_eq!(palette.selected_action(), Some(FrontendAction::RunTests));

        assert_eq!(
            palette.handle_key(key(KeyCode::Down, KeyEventKind::Press)),
            CommandPaletteKeyResult::Handled(true)
        );
        assert_eq!(palette.selected_action(), Some(FrontendAction::Submit));
        palette.handle_key(key(KeyCode::Up, KeyEventKind::Press));
        assert_eq!(palette.selected_action(), Some(FrontendAction::RunTests));
        palette.handle_key(key(KeyCode::Up, KeyEventKind::Press));
        assert_eq!(
            palette.selected_action(),
            Some(FrontendAction::ReturnToWorkspaceHome)
        );

        palette.open();
        for character in "str".chars() {
            assert_eq!(
                palette.handle_key(key(KeyCode::Char(character), KeyEventKind::Press)),
                CommandPaletteKeyResult::Handled(true)
            );
        }
        assert_eq!(
            palette.filtered_actions(),
            [
                FrontendAction::StartStress,
                FrontendAction::StopStress,
                FrontendAction::InitializeStress
            ]
        );
        assert_eq!(palette.selected_action(), Some(FrontendAction::StartStress));
        palette.handle_key(key(KeyCode::Down, KeyEventKind::Press));
        assert_eq!(palette.selected_action(), Some(FrontendAction::StopStress));
        palette.handle_key(key(KeyCode::Down, KeyEventKind::Press));
        assert_eq!(
            palette.selected_action(),
            Some(FrontendAction::InitializeStress)
        );
        palette.handle_key(key(KeyCode::Char(' '), KeyEventKind::Press));
        palette.handle_key(key(KeyCode::Char('i'), KeyEventKind::Press));
        assert_eq!(
            palette.filtered_actions(),
            [FrontendAction::InitializeStress]
        );
        assert_eq!(
            palette.selected_action(),
            Some(FrontendAction::InitializeStress)
        );
        assert!(palette.is_active(), "one result must not auto-execute");
        assert_eq!(
            palette.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            CommandPaletteKeyResult::ExecuteRequested(FrontendAction::InitializeStress)
        );
        assert!(
            palette.is_active(),
            "the caller closes only after availability"
        );

        palette.query = "nope".to_string();
        palette.reset_selection();
        assert!(palette.filtered_actions().is_empty());
        assert_eq!(
            palette.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            CommandPaletteKeyResult::Handled(false)
        );
        assert!(palette.is_active());
    }

    #[test]
    fn initial_shortcuts_and_palette_selection_resolve_to_the_same_frontend_actions() {
        for (index, action) in FrontendAction::ALL.into_iter().enumerate() {
            if action == FrontendAction::StopDebugging {
                // Esc has other uses as well: only `debug_keys` knows when it is this one.
                assert_eq!(action.shortcut(), Some("Esc"));
                assert_eq!(
                    FrontendAction::from_shortcut(key(KeyCode::Escape, KeyEventKind::Press)),
                    None
                );
            } else if let Some(shortcut) = action.shortcut() {
                let shortcut = shortcut.chars().next().unwrap();
                assert_eq!(
                    FrontendAction::from_shortcut(key(
                        KeyCode::Char(shortcut),
                        KeyEventKind::Press,
                    )),
                    Some(action)
                );
            } else {
                assert!(matches!(
                    action,
                    FrontendAction::OpenSource
                        | FrontendAction::OpenTemplate
                        | FrontendAction::StopStress
                        | FrontendAction::RefreshContest
                        | FrontendAction::ReturnToWorkspaceHome
                ));
            }

            let mut palette = CommandPalette::default();
            palette.open();
            for _ in 0..index {
                palette.handle_key(key(KeyCode::Down, KeyEventKind::Press));
            }
            assert_eq!(
                palette.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
                CommandPaletteKeyResult::ExecuteRequested(action)
            );
        }

        assert_eq!(FrontendAction::StopStress.label(), "Stop Stress");
        assert_eq!(FrontendAction::StopStress.shortcut(), None);
        assert_eq!(FrontendAction::OpenSource.label(), "Open Source");
        assert_eq!(FrontendAction::OpenSource.shortcut(), None);
        assert_eq!(FrontendAction::OpenTemplate.shortcut(), None);
        assert_eq!(FrontendAction::RefreshContest.shortcut(), None);
        assert_eq!(FrontendAction::ReturnToWorkspaceHome.shortcut(), None);
    }

    #[test]
    fn side_pane_mode_toggle_is_press_only_and_preserves_visibility() {
        let mut app = app_with_problems(&[1, 1]);
        let (run_tx, _run_rx) = mpsc::channel();
        assert_eq!(app.problem_status_mode(), app::ProblemStatusMode::Samples);

        assert!(
            handle_key_event(
                &mut app,
                key(KeyCode::Char('v'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );
        assert_eq!(
            app.problem_status_mode(),
            app::ProblemStatusMode::Submissions
        );
        assert!(!app.side_pane_enabled());
        assert!(
            !handle_key_event(
                &mut app,
                key(KeyCode::Char('v'), KeyEventKind::Repeat),
                &run_tx,
            )
            .unwrap()
        );
        assert!(
            !handle_key_event(
                &mut app,
                key(KeyCode::Char('v'), KeyEventKind::Release),
                &run_tx,
            )
            .unwrap()
        );
        app.next_problem();
        assert_eq!(
            app.problem_status_mode(),
            app::ProblemStatusMode::Submissions
        );
        assert!(
            handle_key_event(
                &mut app,
                key(KeyCode::Char('s'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );
        assert!(app.side_pane_enabled());

        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "change side".to_string();
        assert_eq!(
            palette.filtered_actions(),
            [FrontendAction::ToggleSubmissions]
        );
        assert_eq!(
            palette.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            CommandPaletteKeyResult::ExecuteRequested(FrontendAction::ToggleSubmissions)
        );
        assert_eq!(
            FrontendAction::ToggleSubmissions.availability(&app, false),
            FrontendActionAvailability::Available
        );
        execute_frontend_action(
            &mut app,
            FrontendAction::ToggleSubmissions,
            TerminalInputContext::new(&run_tx, None, None),
            FrontendActionControllers::default(),
        )
        .unwrap();
        assert_eq!(app.problem_status_mode(), app::ProblemStatusMode::Samples);
        assert!(app.side_pane_enabled());
    }

    #[test]
    fn open_source_action_order_availability_and_palette_activation_are_deterministic() {
        assert_eq!(
            FrontendAction::ALL,
            [
                FrontendAction::RunTests,
                FrontendAction::Submit,
                FrontendAction::OpenSource,
                FrontendAction::OpenTemplate,
                FrontendAction::ToggleDebug,
                FrontendAction::ToggleSamples,
                FrontendAction::ToggleSubmissions,
                FrontendAction::StartStress,
                FrontendAction::StopStress,
                FrontendAction::InitializeStress,
                FrontendAction::DebugSample,
                FrontendAction::StopDebugging,
                FrontendAction::RefreshContest,
                FrontendAction::SwitchContest,
                FrontendAction::ReturnToWorkspaceHome,
            ]
        );
        assert_eq!(palette_labels("refresh"), ["Refresh Contest"]);
        assert_eq!(palette_labels("refresh contest"), ["Refresh Contest"]);
        assert_eq!(
            palette_labels("contest"),
            ["Refresh Contest", "Switch Contest"]
        );
        assert_eq!(palette_labels("home"), ["Back to Workspace Home"]);
        assert_eq!(palette_labels("back"), ["Back to Workspace Home"]);
        assert_eq!(palette_labels("workspace home"), ["Back to Workspace Home"]);

        let empty_contest = Contest {
            contest_id: "empty".to_string(),
            problems: Vec::new(),
        };
        let empty = WatchApp::new(&empty_contest, Vec::new()).unwrap();
        assert_eq!(
            FrontendAction::OpenSource.availability(&empty, false),
            FrontendActionAvailability::Unavailable("no selected problem")
        );

        let temp = tempfile::tempdir().unwrap();
        let mut app = app();
        assert_eq!(
            FrontendAction::OpenSource.availability(&app, false),
            FrontendActionAvailability::Available
        );
        for workspace_available in [false, true] {
            assert_eq!(
                FrontendAction::RefreshContest.availability(&app, workspace_available),
                FrontendActionAvailability::Available
            );
        }
        assert_eq!(
            FrontendAction::OpenTemplate.availability(&empty, false),
            FrontendActionAvailability::Available
        );
        assert_eq!(
            FrontendAction::OpenTemplate.availability(&app, true),
            FrontendActionAvailability::Available
        );
        assert_eq!(
            FrontendAction::ReturnToWorkspaceHome.availability(&app, false),
            FrontendActionAvailability::Unavailable("not in a workspace")
        );
        assert_eq!(
            FrontendAction::ReturnToWorkspaceHome.availability(&app, true),
            FrontendActionAvailability::Available
        );
        let mut controller = OpenSourceController::new(temp.path(), Language::Cpp);
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        let mut creator = RecordingSourceCreator::new("template");
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "open sou".to_string();
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);

        assert!(
            handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &mut controller,
                &mut editor,
                &mut creator,
                Some(&mut palette),
            )
            .unwrap()
        );
        assert!(!palette.is_active());
        assert!(controller.modal_active());
        assert_eq!(controller.modal().unwrap().problem_index, "A");
    }

    #[test]
    fn open_source_initial_selection_uses_canonical_current_then_default_without_reordering() {
        let temp = tempfile::tempdir().unwrap();
        for (current, default, expected) in [
            (Some(Language::Cpp), Language::Python, Language::Cpp),
            (Some(Language::Python), Language::Cpp, Language::Python),
            (None, Language::Cpp, Language::Cpp),
            (None, Language::Python, Language::Python),
        ] {
            let mut app = app();
            if let Some(language) = current {
                let path = crate::workspace::source_file_path(temp.path(), "A", language).unwrap();
                app.source_changed(0, path, language);
            }
            let mut controller = OpenSourceController::new(temp.path(), default);

            assert!(controller.open(&app));
            let modal = controller.modal().unwrap();
            assert_eq!(Language::ALL, [Language::Cpp, Language::Python]);
            assert_eq!(modal.selected_language(), expected);
            assert_eq!(modal.current_language(&app), current);
            assert_eq!(
                modal.path_for(Language::Cpp).unwrap(),
                temp.path().join("A.cpp")
            );
            assert_eq!(
                modal.path_for(Language::Python).unwrap(),
                temp.path().join("A.py")
            );
        }
    }

    #[test]
    fn submit_candidates_and_initial_selection_follow_current_then_default_then_first() {
        struct Case {
            cpp: bool,
            python: bool,
            current: Option<Language>,
            default: Language,
            expected: Option<Language>,
        }
        for case in [
            Case {
                cpp: true,
                python: false,
                current: None,
                default: Language::Python,
                expected: Some(Language::Cpp),
            },
            Case {
                cpp: false,
                python: true,
                current: None,
                default: Language::Cpp,
                expected: Some(Language::Python),
            },
            Case {
                cpp: true,
                python: true,
                current: Some(Language::Cpp),
                default: Language::Python,
                expected: Some(Language::Cpp),
            },
            Case {
                cpp: true,
                python: true,
                current: Some(Language::Python),
                default: Language::Cpp,
                expected: Some(Language::Python),
            },
            Case {
                cpp: true,
                python: true,
                current: None,
                default: Language::Python,
                expected: Some(Language::Python),
            },
            Case {
                cpp: false,
                python: true,
                current: Some(Language::Cpp),
                default: Language::Python,
                expected: Some(Language::Python),
            },
            Case {
                cpp: true,
                python: false,
                current: Some(Language::Python),
                default: Language::Python,
                expected: Some(Language::Cpp),
            },
            Case {
                cpp: false,
                python: false,
                current: None,
                default: Language::Cpp,
                expected: None,
            },
        ] {
            let temp = tempfile::tempdir().unwrap();
            if case.cpp {
                fs::write(temp.path().join("A.cpp"), "cpp\n").unwrap();
            }
            if case.python {
                fs::write(temp.path().join("A.py"), "python\n").unwrap();
            }
            let mut app = app();
            if let Some(current) = case.current {
                let path = crate::workspace::source_file_path(temp.path(), "A", current).unwrap();
                app.source_changed(0, path, current);
            }
            let hub = SubmissionHub::new();
            let mut controller = SubmitController::new(
                temp.path(),
                case.default,
                PythonRuntime::CPython,
                configured_auth(),
            );
            assert!(controller.open(&app, &hub));
            assert_eq!(
                controller
                    .modal()
                    .unwrap()
                    .selected_candidate()
                    .map(|candidate| candidate.language),
                case.expected
            );
            assert_eq!(
                controller.modal().unwrap().candidates.len(),
                usize::from(case.cpp) + usize::from(case.python)
            );
        }
    }

    #[test]
    fn submit_and_open_source_share_the_exact_canonical_current_path_rule() {
        let temp = tempfile::tempdir().unwrap();
        let cpp = temp.path().join("A.cpp");
        let python = temp.path().join("A.py");
        fs::write(&cpp, "cpp\n").unwrap();
        fs::write(&python, "python\n").unwrap();
        for (current_path, current_language, expected) in [
            (python.clone(), Language::Python, Some(Language::Python)),
            (temp.path().join("nested/A.py"), Language::Python, None),
        ] {
            let mut app = app();
            app.source_changed(0, current_path, current_language);
            let mut source = OpenSourceController::new(temp.path(), Language::Cpp);
            assert!(source.open(&app));
            let source_current = source.modal().unwrap().current_language(&app);

            let hub = SubmissionHub::new();
            let mut submit = SubmitController::new(
                temp.path(),
                Language::Cpp,
                PythonRuntime::CPython,
                configured_auth(),
            );
            assert!(submit.open(&app, &hub));
            let selected = submit
                .modal()
                .unwrap()
                .selected_candidate()
                .map(|candidate| candidate.language);

            assert_eq!(source_current, expected);
            assert_eq!(selected, expected.or(Some(Language::Cpp)));
        }
    }

    #[test]
    fn submit_modal_without_sources_never_calls_the_start_path() {
        let temp = tempfile::tempdir().unwrap();
        let app = app();
        let hub = SubmissionHub::new();
        let mut controller = SubmitController::new(
            temp.path(),
            Language::Cpp,
            PythonRuntime::CPython,
            configured_auth(),
        );
        assert!(controller.open(&app, &hub));
        assert!(controller.modal().unwrap().candidates.is_empty());

        assert!(controller.handle_key_with_start(
            key(KeyCode::Enter, KeyEventKind::Press),
            &app,
            |_, _, _, _| panic!("a source-less modal must not reach submission orchestration"),
        ));
        assert!(
            controller
                .modal()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("No submit-capable source")
        );
    }

    #[test]
    fn submit_modal_distinguishes_missing_and_invalid_contest_auth() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("A.cpp"), "int main() {}\n").unwrap();
        let app = app();
        let hub = SubmissionHub::new();
        let invalid = crate::auth::AuthSnapshot::Invalid(crate::auth::AuthLoadError::from_io(
            &io::Error::new(io::ErrorKind::InvalidData, "must remain redacted"),
        ));

        for (auth, expected) in [
            (
                SessionAuth::from_snapshot(&crate::auth::AuthSnapshot::Missing),
                "Authentication is not configured.",
            ),
            (
                SessionAuth::from_snapshot(&invalid),
                "Authentication configuration is invalid.",
            ),
        ] {
            let mut controller =
                SubmitController::new(temp.path(), Language::Cpp, PythonRuntime::CPython, auth);
            assert!(controller.open(&app, &hub));
            let error = controller.modal().unwrap().error.as_deref().unwrap();
            assert!(error.contains(expected));
            assert!(!error.contains("must remain redacted"));
        }
    }

    #[test]
    fn submit_shortcut_opens_modal_and_modal_keys_require_press_to_submit() {
        let temp = tempfile::tempdir().unwrap();
        write_valid_submit_metadata(temp.path());
        fs::write(temp.path().join("A.cpp"), "cpp\n").unwrap();
        fs::write(temp.path().join("A.py"), "python\n").unwrap();
        let mut app = app();
        let mut hub = SubmissionHub::new();
        let mut controller = SubmitController::new(
            temp.path(),
            Language::Cpp,
            PythonRuntime::PyPy,
            configured_auth(),
        );
        let (run_tx, _run_rx) = mpsc::channel();
        let mut submit = SubmitInputContext {
            controller: &mut controller,
            hub: &mut hub,
        };

        assert_eq!(
            FrontendAction::from_shortcut(key(KeyCode::Char('t'), KeyEventKind::Press)),
            Some(FrontendAction::Submit)
        );
        assert!(
            execute_frontend_action(
                &mut app,
                FrontendAction::Submit,
                TerminalInputContext::new(&run_tx, Some(temp.path()), None),
                FrontendActionControllers {
                    submit: Some(&mut submit),
                    ..FrontendActionControllers::default()
                },
            )
            .unwrap()
        );
        assert!(controller.modal_active());
        assert_eq!(
            controller.modal().unwrap().policy_label().as_deref(),
            Some("C++ / GCC (latest available)")
        );
        assert!(!controller.handle_key_with_start(
            key(KeyCode::Char('t'), KeyEventKind::Press),
            &app,
            |_, _, _, _| panic!("a second t must not confirm submission"),
        ));

        assert!(controller.handle_key_with_start(
            key(KeyCode::Down, KeyEventKind::Press),
            &app,
            |_, _, _, _| panic!("navigation must not submit"),
        ));
        assert_eq!(
            controller.modal().unwrap().policy_label().as_deref(),
            Some("Python / PyPy")
        );
        assert!(!controller.handle_key_with_start(
            key(KeyCode::Enter, KeyEventKind::Repeat),
            &app,
            |_, _, _, _| panic!("key repeat must not submit"),
        ));
        let calls = Cell::new(0);
        assert!(controller.handle_key_with_start(
            key(KeyCode::Enter, KeyEventKind::Press),
            &app,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Ok(7)
            },
        ));
        assert_eq!(calls.get(), 1);
        assert!(controller.modal().unwrap().is_starting());
        assert!(controller.handle_key_with_start(
            key(KeyCode::Enter, KeyEventKind::Press),
            &app,
            |_, _, _, _| panic!("a second Enter press must not start another worker"),
        ));
        assert_eq!(calls.get(), 1);
        assert!(controller.handle_key_with_start(
            key(KeyCode::Escape, KeyEventKind::Press),
            &app,
            |_, _, _, _| panic!("Escape must not submit"),
        ));
        assert!(!controller.modal_active());
    }

    #[test]
    fn source_deleted_between_modal_open_and_enter_never_starts_submission() {
        let temp = tempfile::tempdir().unwrap();
        write_valid_submit_metadata(temp.path());
        let source = temp.path().join("A.cpp");
        fs::write(&source, "exact\r\n").unwrap();
        let app = app();
        let mut hub = SubmissionHub::new();
        let mut controller = SubmitController::new(
            temp.path(),
            Language::Cpp,
            PythonRuntime::CPython,
            configured_auth(),
        );
        assert!(controller.open(&app, &hub));
        fs::remove_file(source).unwrap();

        assert!(controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press), &app, &mut hub,));
        assert_eq!(
            controller.modal().unwrap().error.as_deref(),
            Some("Source file no longer exists.")
        );
        let problem = app.current_problem().unwrap();
        assert!(
            hub.state(&submission::SubmissionKey::new(
                app.contest_id(),
                &problem.task_id,
            ))
            .is_none()
        );
    }

    #[test]
    fn changed_contest_metadata_after_modal_open_never_starts_submission() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("A.cpp"), "int main() {}\n").unwrap();
        let app = app();
        let mut metadata = Contest {
            contest_id: app.contest_id().to_string(),
            problems: vec![Problem {
                index: "A".to_string(),
                title: "Problem 0".to_string(),
                task_id: "abc123_0".to_string(),
                url: "https://atcoder.jp/contests/abc123/tasks/abc123_0".to_string(),
                sample_count: 3,
            }],
        };
        crate::workspace::save_metadata(temp.path(), &metadata).unwrap();
        let hub = SubmissionHub::new();
        let mut controller = SubmitController::new(
            temp.path(),
            Language::Cpp,
            PythonRuntime::CPython,
            configured_auth(),
        );
        assert!(controller.open(&app, &hub));
        metadata.problems[0].task_id = "abc123_changed".to_string();
        metadata.problems[0].url =
            "https://atcoder.jp/contests/abc123/tasks/abc123_changed".to_string();
        crate::workspace::save_metadata(temp.path(), &metadata).unwrap();

        let calls = Cell::new(0);
        assert!(controller.handle_key_with_start(
            key(KeyCode::Enter, KeyEventKind::Press),
            &app,
            |_, _, _, _| {
                calls.set(calls.get() + 1);
                Ok(1)
            },
        ));
        assert_eq!(
            calls.get(),
            0,
            "changed task ID must not reach the submit worker"
        );
        assert!(controller.modal().unwrap().error.is_some());
    }

    #[test]
    fn submit_confirmation_rechecks_all_metadata_states_without_changing_files() {
        for scenario in [
            "valid",
            "changed_task",
            "swapped_tasks",
            "duplicate_task",
            "invalid_toml",
            "missing_file",
            "changed_contest",
        ] {
            let temp = tempfile::tempdir().unwrap();
            fs::write(temp.path().join("A.cpp"), "int main() {}\n").unwrap();
            let app = app_with_problems(&[3, 0]);
            let mut metadata = Contest {
                contest_id: "abc123".to_string(),
                problems: vec![
                    Problem {
                        index: "A".to_string(),
                        title: "Problem 0".to_string(),
                        task_id: "abc123_0".to_string(),
                        url: "https://atcoder.jp/contests/abc123/tasks/abc123_0".to_string(),
                        sample_count: 3,
                    },
                    Problem {
                        index: "B".to_string(),
                        title: "Problem 1".to_string(),
                        task_id: "abc123_1".to_string(),
                        url: "https://atcoder.jp/contests/abc123/tasks/abc123_1".to_string(),
                        sample_count: 0,
                    },
                ],
            };
            crate::workspace::save_metadata(temp.path(), &metadata).unwrap();
            let hub = SubmissionHub::new();
            let mut controller = SubmitController::new(
                temp.path(),
                Language::Cpp,
                PythonRuntime::CPython,
                configured_auth(),
            );
            assert!(controller.open(&app, &hub), "{scenario}");
            let metadata_path = temp.path().join(".atc/contest.toml");
            match scenario {
                "valid" => {}
                "changed_task" => {
                    metadata.problems[0].task_id = "abc123_changed".to_string();
                    metadata.problems[0].url =
                        "https://atcoder.jp/contests/abc123/tasks/abc123_changed".to_string();
                    crate::workspace::save_metadata(temp.path(), &metadata).unwrap();
                }
                "swapped_tasks" => {
                    metadata.problems.swap(0, 1);
                    metadata.problems[0].index = "A".to_string();
                    metadata.problems[1].index = "B".to_string();
                    crate::workspace::save_metadata(temp.path(), &metadata).unwrap();
                }
                "duplicate_task" => {
                    let original = fs::read_to_string(&metadata_path).unwrap();
                    fs::write(&metadata_path, original.replace("abc123_1", "abc123_0")).unwrap();
                }
                "invalid_toml" => fs::write(&metadata_path, "version = ???").unwrap(),
                "missing_file" => fs::remove_file(&metadata_path).unwrap(),
                "changed_contest" => {
                    metadata.contest_id = "abc124".to_string();
                    for problem in &mut metadata.problems {
                        problem.url = problem.url.replace("/abc123/", "/abc124/");
                    }
                    crate::workspace::save_metadata(temp.path(), &metadata).unwrap();
                }
                _ => unreachable!(),
            }
            let before = fs::read(&metadata_path).ok();
            let calls = Cell::new(0);
            assert!(controller.handle_key_with_start(
                key(KeyCode::Enter, KeyEventKind::Press),
                &app,
                |_, _, _, _| {
                    calls.set(calls.get() + 1);
                    Ok(1)
                },
            ));
            assert_eq!(calls.get(), usize::from(scenario == "valid"), "{scenario}");
            assert_eq!(
                controller.modal().unwrap().error.is_some(),
                scenario != "valid",
                "{scenario}"
            );
            assert_eq!(fs::read(&metadata_path).ok(), before, "{scenario}");
        }
    }

    #[test]
    fn submit_confirmation_reads_the_exact_source_after_modal_open() {
        let temp = tempfile::tempdir().unwrap();
        write_valid_submit_metadata(temp.path());
        let source = temp.path().join("A.cpp");
        fs::write(&source, "before modal\n").unwrap();
        let app = app();
        let hub = SubmissionHub::new();
        let mut controller = SubmitController::new(
            temp.path(),
            Language::Cpp,
            PythonRuntime::CPython,
            configured_auth(),
        );
        assert!(controller.open(&app, &hub));

        let confirmed_snapshot = "after modal\r\nUnicode: 日本語\r\n";
        fs::write(&source, confirmed_snapshot).unwrap();
        assert!(controller.handle_key_with_start(
            key(KeyCode::Enter, KeyEventKind::Press),
            &app,
            |_, problem_index, problem_title, plan| {
                assert_eq!(problem_index, "A");
                assert_eq!(problem_title, "Problem 0");
                let prepared = crate::commands::submit::prepare_submit(plan).unwrap();
                assert_eq!(prepared.test_source_snapshot(), confirmed_snapshot);
                Ok(9)
            },
        ));
    }

    #[test]
    fn existing_source_open_switches_current_language_and_dispatches_exact_mode_and_path() {
        for (current, selected, mode) in [
            (Language::Cpp, Language::Python, EditorLaunchMode::External),
            (Language::Python, Language::Cpp, EditorLaunchMode::Terminal),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let cpp = temp.path().join("A.cpp");
            let python = temp.path().join("A.py");
            fs::write(&cpp, "cpp user source").unwrap();
            fs::write(&python, "python user source").unwrap();
            let current_path = match current {
                Language::Cpp => cpp.clone(),
                Language::Python => python.clone(),
            };
            let selected_path = match selected {
                Language::Cpp => cpp.clone(),
                Language::Python => python.clone(),
            };
            let mut app = app();
            app.source_changed(0, current_path, current);
            let mut controller = OpenSourceController::new(temp.path(), Language::Cpp);
            assert!(controller.open(&app));
            let mut editor = RecordingSourceEditor::new(mode);
            let mut creator = RecordingSourceCreator::new("unused");
            let mut events = VecDeque::from([
                TerminalEvent::Key(key(KeyCode::Down, KeyEventKind::Press)),
                TerminalEvent::Key(key(KeyCode::Char('i'), KeyEventKind::Press)),
                TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press)),
            ]);

            assert!(
                handle_open_source_events(
                    &mut app,
                    &view::RenderInfo::default(),
                    &mut events,
                    &mut controller,
                    &mut editor,
                    &mut creator,
                    None,
                )
                .unwrap()
            );
            assert!(!controller.modal_active());
            let source = app.current_problem().unwrap().source.as_ref().unwrap();
            assert_eq!(source.language(), selected);
            assert_eq!(source.path(), selected_path);
            match mode {
                EditorLaunchMode::External => {
                    assert_eq!(editor.external_targets, [selected_path]);
                    assert!(editor.terminal_targets.is_empty());
                }
                EditorLaunchMode::Terminal => {
                    assert_eq!(editor.terminal_targets, [selected_path]);
                    assert!(editor.external_targets.is_empty());
                }
            }
            assert_eq!(fs::read_to_string(cpp).unwrap(), "cpp user source");
            assert_eq!(fs::read_to_string(python).unwrap(), "python user source");
            assert!(creator.calls.is_empty());
        }
    }

    #[test]
    fn missing_source_enter_is_inert_and_create_open_resolves_before_safe_creation() {
        let temp = tempfile::tempdir().unwrap();
        let mut app = app();
        let mut controller = OpenSourceController::new(temp.path(), Language::Python);
        assert!(controller.open(&app));
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        let mut creator = RecordingSourceCreator::new("print('created')\n");
        let mut enter =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);

        assert!(
            !handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut enter,
                &mut controller,
                &mut editor,
                &mut creator,
                None,
            )
            .unwrap()
        );
        assert!(!temp.path().join("A.py").exists());
        assert_eq!(editor.resolve_calls, 0);
        assert!(creator.calls.is_empty());

        let mut create = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('i'),
            KeyEventKind::Press,
        ))]);
        assert!(
            handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut create,
                &mut controller,
                &mut editor,
                &mut creator,
                None,
            )
            .unwrap()
        );
        let target = temp.path().join("A.py");
        assert_eq!(fs::read_to_string(&target).unwrap(), "print('created')\n");
        assert_eq!(editor.resolve_calls, 1);
        assert_eq!(
            creator.calls,
            [(temp.path().to_path_buf(), "A".into(), Language::Python)]
        );
        assert_eq!(
            editor.external_targets.as_slice(),
            std::slice::from_ref(&target)
        );
        let source = app.current_problem().unwrap().source.as_ref().unwrap();
        assert_eq!(source.path(), target);
        assert_eq!(source.language(), Language::Python);
        assert!(!controller.modal_active());
    }

    #[test]
    fn create_open_failures_preserve_filesystem_and_current_source_at_each_boundary() {
        let temp = tempfile::tempdir().unwrap();
        let cpp = temp.path().join("A.cpp");
        fs::write(&cpp, "current cpp").unwrap();

        let mut app = app();
        app.source_changed(0, cpp.clone(), Language::Cpp);
        let mut controller = OpenSourceController::new(temp.path(), Language::Python);
        assert!(controller.open(&app));
        controller.modal.as_mut().unwrap().selected_language = Language::Python;
        let mut unresolved = RecordingSourceEditor::new(EditorLaunchMode::External);
        unresolved.resolve_error = Some("No editor configured.".to_string());
        let mut creator = RecordingSourceCreator::new("created");
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('i'),
            KeyEventKind::Press,
        ))]);
        assert!(
            handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &mut controller,
                &mut unresolved,
                &mut creator,
                None,
            )
            .unwrap()
        );
        assert!(!temp.path().join("A.py").exists());
        assert!(creator.calls.is_empty());
        assert_eq!(
            app.current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .path(),
            cpp
        );
        assert!(
            controller
                .modal()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("No editor")
        );

        controller.modal.as_mut().unwrap().error = None;
        let mut resolved = RecordingSourceEditor::new(EditorLaunchMode::External);
        creator.error = Some("template resolution failed".to_string());
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('i'),
            KeyEventKind::Press,
        ))]);
        assert!(
            handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &mut controller,
                &mut resolved,
                &mut creator,
                None,
            )
            .unwrap()
        );
        assert!(resolved.external_targets.is_empty());
        assert_eq!(
            app.current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .path(),
            cpp
        );

        creator.error = None;
        resolved.launch_error = Some("spawn failed".to_string());
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('i'),
            KeyEventKind::Press,
        ))]);
        assert!(
            handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &mut controller,
                &mut resolved,
                &mut creator,
                None,
            )
            .unwrap()
        );
        let python = temp.path().join("A.py");
        assert_eq!(fs::read_to_string(&python).unwrap(), "created");
        assert!(controller.modal_active());
        assert_eq!(
            controller.modal().unwrap().current_language(&app),
            Some(Language::Python)
        );
        assert_eq!(
            app.current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .path(),
            python
        );
        assert!(
            controller
                .modal()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("spawn failed")
        );
    }

    #[test]
    fn create_open_race_uses_no_clobber_core_and_never_launches_or_switches() {
        let temp = tempfile::tempdir().unwrap();
        let cpp = temp.path().join("A.cpp");
        fs::write(&cpp, "current cpp").unwrap();
        let mut app = app();
        app.source_changed(0, cpp.clone(), Language::Cpp);
        let mut controller = OpenSourceController::new(temp.path(), Language::Python);
        assert!(controller.open(&app));
        controller.modal.as_mut().unwrap().selected_language = Language::Python;
        assert!(!controller.selected_path().unwrap().exists());
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        let mut creator = RecordingSourceCreator::new("must not win");
        creator.race_contents = Some("race winner".to_string());
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('i'),
            KeyEventKind::Press,
        ))]);

        assert!(
            handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &mut controller,
                &mut editor,
                &mut creator,
                None,
            )
            .unwrap()
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("A.py")).unwrap(),
            "race winner"
        );
        assert!(editor.external_targets.is_empty());
        assert_eq!(
            app.current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .path(),
            cpp
        );
        assert!(controller.modal_active());
    }

    #[test]
    fn terminal_restore_failure_is_fatal_after_current_source_transition() {
        let temp = tempfile::tempdir().unwrap();
        let python = temp.path().join("A.py");
        fs::write(&python, "source").unwrap();
        let mut app = app();
        let mut controller = OpenSourceController::new(temp.path(), Language::Python);
        assert!(controller.open(&app));
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::Terminal);
        editor.terminal_restore_error = Some("failed to restore the TUI terminal".to_string());
        let mut creator = RecordingSourceCreator::new("unused");
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);

        let error = handle_open_source_events(
            &mut app,
            &view::RenderInfo::default(),
            &mut events,
            &mut controller,
            &mut editor,
            &mut creator,
            None,
        )
        .unwrap_err();

        assert!(error.to_string().contains("restore the TUI terminal"));
        assert_eq!(
            app.current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .path(),
            python
        );
        assert!(controller.modal_active());
    }

    #[test]
    fn terminal_editor_discards_the_remainder_of_the_collected_input_batch() {
        let temp = tempfile::tempdir().unwrap();
        let source_path = temp.path().join("A.cpp");
        fs::write(&source_path, "source").unwrap();
        let mut app = app();
        let mut controller = OpenSourceController::new(temp.path(), Language::Cpp);
        assert!(controller.open(&app));
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::Terminal);
        let mut creator = RecordingSourceCreator::new("unused");
        let mut events = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('d'), KeyEventKind::Press)),
            TerminalEvent::Pointer(pointer(PointerKind::ScrollDown, 5, 5)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);

        assert!(
            handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &mut controller,
                &mut editor,
                &mut creator,
                None,
            )
            .unwrap()
        );

        assert!(events.is_empty());
        assert!(!app.debug_enabled());
        assert_eq!(app.selected_case(), 0);
        assert!(!app.should_quit());
        assert_eq!(editor.terminal_targets, [source_path]);
        assert!(!controller.modal_active());
    }

    #[test]
    fn open_source_same_batch_quit_and_modal_input_follow_shared_precedence() {
        let temp = tempfile::tempdir().unwrap();
        let current = temp.path().join("abc123");
        let context = workspace_context(temp.path());
        let mut resolve = |_: &str| ContestSwitchResolution::rejected(None, "invalid".into());
        let contest_switch = ContestSwitchController::new(
            &context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        let mut app = app();
        let mut source = OpenSourceController::new(temp.path(), Language::Cpp);
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "open".to_string();
        let mut events = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        assert!(!contains_global_quit_event(
            &events,
            &app,
            &contest_switch,
            None,
            &palette,
            &source,
            false,
        ));
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        let mut creator = RecordingSourceCreator::new("unused");
        assert!(
            handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &mut source,
                &mut editor,
                &mut creator,
                Some(&mut palette),
            )
            .unwrap()
        );
        assert!(source.modal_active());
        assert!(!app.should_quit());

        let mut events = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Escape, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        assert!(contains_global_quit_event(
            &events,
            &app,
            &contest_switch,
            None,
            &palette,
            &source,
            false,
        ));
        assert!(
            handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &mut source,
                &mut editor,
                &mut creator,
                Some(&mut palette),
            )
            .unwrap()
        );
        assert!(app.should_quit());
    }

    #[test]
    fn open_source_modal_consumes_global_actions_and_suppresses_underlying_pointers() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("A.cpp"), "source").unwrap();
        let mut app = app();
        let mut source = OpenSourceController::new(temp.path(), Language::Cpp);
        assert!(source.open(&app));
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        let mut creator = RecordingSourceCreator::new("unused");
        let mut keys = VecDeque::from(['r', 'S', ':', 'q'].map(|character| {
            TerminalEvent::Key(key(KeyCode::Char(character), KeyEventKind::Press))
        }));
        assert!(
            !handle_open_source_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut keys,
                &mut source,
                &mut editor,
                &mut creator,
                None,
            )
            .unwrap()
        );
        assert!(!app.should_quit());
        assert_eq!(
            app.current_problem().unwrap().run.phase,
            app::RunPhase::Idle
        );
        assert!(source.modal_active());

        let samples_info = view::RenderInfo {
            max_detail_scroll: Some(20),
            samples_area: Some(ratatui::layout::Rect::new(0, 0, 20, 10)),
            detail_area: ratatui::layout::Rect::new(20, 0, 40, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };
        let mut pointers = VecDeque::from([
            TerminalEvent::Pointer(pointer(PointerKind::ScrollDown, 5, 5)),
            TerminalEvent::Pointer(pointer(PointerKind::Down(PointerButton::Left), 5, 5)),
            TerminalEvent::Pointer(pointer(PointerKind::Drag(PointerButton::Left), 5, 8)),
        ]);
        assert!(
            !handle_open_source_events(
                &mut app,
                &samples_info,
                &mut pointers,
                &mut source,
                &mut editor,
                &mut creator,
                None,
            )
            .unwrap()
        );
        assert_eq!(app.selected_case(), 0);
        assert_eq!(app.detail_scroll(), 0);
        assert!(source.modal_active());
    }

    #[test]
    fn open_template_initial_selection_and_per_language_initialization_are_exact() {
        let temp = tempfile::tempdir().unwrap();
        let current = temp.path().join("contest");
        fs::create_dir(&current).unwrap();
        let templates_dir = temp.path().join("templates");
        let mut watch_app = app();
        let python_source =
            crate::workspace::source_file_path(&current, "A", Language::Python).unwrap();
        assert!(watch_app.source_changed(0, python_source, Language::Python));
        assert!(watch_app.set_stress_setup_required(0, true, false));
        let mut controller = editor_target_controller(&current, Language::Cpp, &templates_dir);
        controller.open_template(&watch_app);
        let modal = controller.modal().unwrap();
        assert_eq!(Language::ALL, [Language::Cpp, Language::Python]);
        assert_eq!(modal.selected_language(), Language::Python);
        assert_eq!(modal.default_language(), Language::Cpp);

        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        editor.resolve_error = Some("editor unresolved".to_string());
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        assert!(
            handle_editor_target_events(
                &mut watch_app,
                &view::RenderInfo::default(),
                &mut events,
                &mut controller,
                &mut editor,
                None,
                None,
            )
            .unwrap()
        );
        assert!(!templates_dir.exists());

        editor.resolve_error = None;
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        handle_editor_target_events(
            &mut watch_app,
            &view::RenderInfo::default(),
            &mut events,
            &mut controller,
            &mut editor,
            None,
            None,
        )
        .unwrap();
        let python = crate::template::source_template_path(&templates_dir, Language::Python);
        let cpp = crate::template::source_template_path(&templates_dir, Language::Cpp);
        assert_eq!(
            fs::read(&python).unwrap(),
            crate::template::builtin_template(Language::Python).as_bytes()
        );
        assert!(!cpp.exists());
        assert_eq!(editor.external_targets, [python]);
        assert!(!controller.modal_active());
        assert!(matches!(
            watch_app.current_problem().unwrap().stress_setup,
            app::StressSetupState::Required { .. }
        ));

        let no_source = app();
        let mut default_python =
            editor_target_controller(&current, Language::Python, &templates_dir);
        default_python.open_template(&no_source);
        let modal = default_python.modal().unwrap();
        assert_eq!(modal.selected_language(), Language::Python);
        assert_eq!(modal.default_language(), Language::Python);
        assert!(!no_source.should_quit());
    }

    #[test]
    fn contest_template_controller_uses_the_entry_default_after_disk_config_changes() {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("config.toml");
        let templates_dir = temp.path().join("templates");
        let config_a =
            Config::parse("[defaults]\nlanguage = \"python\"\n[editor]\ncommand = \"editor-a\"\n")
                .unwrap();
        fs::write(
            &config_path,
            "[defaults]\nlanguage = \"cpp\"\n[editor]\ncommand = \"editor-b\"\n",
        )
        .unwrap();
        let mut controller =
            contest_editor_target_controller(temp.path(), &config_a, Ok(templates_dir));

        assert!(controller.open_template(&app()));
        let modal = controller.modal().unwrap();
        assert_eq!(modal.selected_language(), Language::Python);
        assert_eq!(modal.default_language(), Language::Python);
        let disk = Config::load_from(&config_path).unwrap();
        assert_eq!(disk.defaults.language, Language::Cpp);
        assert_eq!(
            disk.editor.as_ref().map(|editor| editor.command.as_str()),
            Some("editor-b")
        );
    }

    #[test]
    fn contest_source_creation_reloads_live_template_bytes_for_each_use() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("contest");
        let templates_dir = temp.path().join("templates");
        fs::create_dir(&destination).unwrap();
        fs::create_dir(&templates_dir).unwrap();
        let python_template =
            crate::template::source_template_path(&templates_dir, Language::Python);
        fs::write(&python_template, "# live template A\n").unwrap();
        let mut app = app_with_problems(&[0, 0]);
        let mut controller = OpenSourceController::new(&destination, Language::Python);
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        let mut creator = LiveTemplateSourceCreator {
            templates_dir: templates_dir.clone(),
        };

        assert!(controller.open(&app));
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('i'),
            KeyEventKind::Press,
        ))]);
        handle_open_source_events(
            &mut app,
            &view::RenderInfo::default(),
            &mut events,
            &mut controller,
            &mut editor,
            &mut creator,
            None,
        )
        .unwrap();
        let first =
            crate::workspace::source_file_path(&destination, "A", Language::Python).unwrap();
        assert_eq!(fs::read_to_string(first).unwrap(), "# live template A\n");

        fs::write(&python_template, "# live template B\n").unwrap();
        app.next_problem();
        assert!(controller.open(&app));
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('i'),
            KeyEventKind::Press,
        ))]);
        handle_open_source_events(
            &mut app,
            &view::RenderInfo::default(),
            &mut events,
            &mut controller,
            &mut editor,
            &mut creator,
            None,
        )
        .unwrap();
        let second =
            crate::workspace::source_file_path(&destination, "B", Language::Python).unwrap();
        assert_eq!(fs::read_to_string(second).unwrap(), "# live template B\n");
    }

    #[test]
    fn open_template_initial_language_covers_both_current_and_default_languages() {
        let temp = tempfile::tempdir().unwrap();
        let current = temp.path().join("contest");
        for (current_language, default_language, expected) in [
            (Some(Language::Cpp), Language::Python, Language::Cpp),
            (Some(Language::Python), Language::Cpp, Language::Python),
            (None, Language::Cpp, Language::Cpp),
            (None, Language::Python, Language::Python),
        ] {
            let mut app = app();
            if let Some(language) = current_language {
                let source = crate::workspace::source_file_path(&current, "A", language).unwrap();
                assert!(app.source_changed(0, source, language));
            }
            let mut controller = editor_target_controller(
                &current,
                default_language,
                &temp.path().join("templates"),
            );
            controller.open_template(&app);
            let modal = controller.modal().unwrap();
            assert_eq!(modal.selected_language(), expected);
            assert_eq!(modal.default_language(), default_language);
        }

        let mut mismatched = app();
        assert!(mismatched.source_changed(
            0,
            temp.path().join("unexpected-location").join("A.py"),
            Language::Python,
        ));
        let mut controller =
            editor_target_controller(&current, Language::Cpp, &temp.path().join("templates"));
        controller.open_template(&mismatched);
        let modal = controller.modal().unwrap();
        assert_eq!(modal.selected_language(), Language::Cpp);
    }

    #[test]
    fn template_launch_failure_preserves_initialized_selection_for_retry() {
        let temp = tempfile::tempdir().unwrap();
        let templates_dir = temp.path().join("templates");
        let mut controller =
            editor_target_controller(temp.path(), Language::Python, &templates_dir);
        let mut app = app();
        controller.open_template(&app);
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        editor.launch_error = Some("launch failed".to_string());
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('i'),
            KeyEventKind::Press,
        ))]);
        handle_editor_target_events(
            &mut app,
            &view::RenderInfo::default(),
            &mut events,
            &mut controller,
            &mut editor,
            None,
            None,
        )
        .unwrap();
        let python = crate::template::source_template_path(&templates_dir, Language::Python);
        assert!(python.is_file());
        assert!(controller.modal_active());

        editor.launch_error = None;
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        handle_editor_target_events(
            &mut app,
            &view::RenderInfo::default(),
            &mut events,
            &mut controller,
            &mut editor,
            None,
            None,
        )
        .unwrap();
        assert_eq!(editor.external_targets, [python.clone(), python]);
        assert!(!controller.modal_active());
    }

    #[test]
    fn existing_non_utf8_template_opens_without_content_resolution_or_changes() {
        let temp = tempfile::tempdir().unwrap();
        let templates_dir = temp.path().join("templates");
        fs::create_dir(&templates_dir).unwrap();
        let cpp = crate::template::source_template_path(&templates_dir, Language::Cpp);
        let bytes = [0xff, 0x00, 0xfe];
        fs::write(&cpp, bytes).unwrap();
        let mut controller = editor_target_controller(temp.path(), Language::Cpp, &templates_dir);
        let mut app = app();
        controller.open_template(&app);
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        handle_editor_target_events(
            &mut app,
            &view::RenderInfo::default(),
            &mut events,
            &mut controller,
            &mut editor,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            editor.external_targets.as_slice(),
            std::slice::from_ref(&cpp)
        );
        assert_eq!(fs::read(cpp).unwrap(), bytes);
    }

    #[test]
    fn invalid_unsafe_template_does_not_resolve_mutate_or_launch() {
        let temp = tempfile::tempdir().unwrap();
        let templates_dir = temp.path().join("templates");
        fs::create_dir(&templates_dir).unwrap();
        let cpp = crate::template::source_template_path(&templates_dir, Language::Cpp);
        fs::create_dir(&cpp).unwrap();
        let mut controller = editor_target_controller(temp.path(), Language::Cpp, &templates_dir);
        let mut app = app();
        controller.open_template(&app);
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        assert!(
            handle_editor_target_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &mut controller,
                &mut editor,
                None,
                None,
            )
            .unwrap()
        );
        assert_eq!(editor.resolve_calls, 0);
        assert!(editor.external_targets.is_empty());
        assert!(cpp.is_dir());
        assert!(controller.modal_active());
    }

    #[test]
    fn template_terminal_editor_preserves_discard_recoverability_and_fatal_restore_contract() {
        let temp = tempfile::tempdir().unwrap();
        let templates_dir = temp.path().join("templates");
        fs::create_dir(&templates_dir).unwrap();
        let cpp = crate::template::source_template_path(&templates_dir, Language::Cpp);
        fs::write(&cpp, "// ready\n").unwrap();
        let mut controller = editor_target_controller(temp.path(), Language::Cpp, &templates_dir);
        let mut app = app();
        controller.open_template(&app);
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::Terminal);
        editor.launch_error = Some("terminal editor failed".to_string());
        let mut events = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        handle_editor_target_events(
            &mut app,
            &view::RenderInfo::default(),
            &mut events,
            &mut controller,
            &mut editor,
            None,
            None,
        )
        .unwrap();
        assert!(events.is_empty());
        assert!(!app.should_quit());
        assert_eq!(
            editor.terminal_targets.as_slice(),
            std::slice::from_ref(&cpp)
        );
        let modal = controller.modal().unwrap();
        assert_eq!(modal.error.as_deref(), Some("terminal editor failed"));

        editor.launch_error = None;
        editor.terminal_restore_error = Some("failed to restore terminal".to_string());
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        let error = handle_editor_target_events(
            &mut app,
            &view::RenderInfo::default(),
            &mut events,
            &mut controller,
            &mut editor,
            None,
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("failed to restore terminal"));
        assert_eq!(editor.terminal_targets, [cpp.clone(), cpp]);
    }

    #[test]
    fn editor_target_modals_own_same_batch_keys_and_underlying_pointers() {
        #[allow(clippy::single_element_loop)]
        for (query, expected) in [("template", FrontendAction::OpenTemplate)] {
            let root = tempfile::tempdir().unwrap();
            fs::write(
                crate::workspace::workspace_config_path(root.path()),
                "version = 1\npaths = []\n",
            )
            .unwrap();
            let current = root.path().join("contest");
            let context = workspace_context(root.path());
            let mut resolve = |_: &str| ContestSwitchResolution::rejected(None, "invalid".into());
            let mut contest_switch = ContestSwitchController::new(
                &context,
                &current,
                &mut resolve,
                successful_create_task(),
            );
            let mut controller =
                editor_target_controller(&current, Language::Cpp, &root.path().join("templates"));
            let mut palette = CommandPalette::default();
            palette.open();
            palette.query = query.to_string();
            assert_eq!(palette.selected_action(), Some(expected));
            let source = OpenSourceController::new(&current, Language::Cpp);
            let mut app = app();
            let mut events = VecDeque::from([
                TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press)),
                TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
            ]);
            assert!(!contains_global_quit_event(
                &events,
                &app,
                &contest_switch,
                None,
                &palette,
                &source,
                false,
            ));
            let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
            handle_editor_target_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &mut controller,
                &mut editor,
                Some(&mut palette),
                Some(&mut contest_switch),
            )
            .unwrap();
            assert!(controller.modal_active());
            assert!(!palette.is_active());
            assert!(!app.should_quit());

            let samples_info = view::RenderInfo {
                max_detail_scroll: Some(20),
                samples_area: Some(ratatui::layout::Rect::new(0, 0, 20, 10)),
                detail_area: ratatui::layout::Rect::new(20, 0, 40, 10),
                detail_scrollbar: None,
                detail_section_headers: Vec::new(),
                ..view::RenderInfo::default()
            };
            let mut suppressed = VecDeque::from([
                TerminalEvent::Key(key(KeyCode::Char('r'), KeyEventKind::Press)),
                TerminalEvent::Key(key(KeyCode::Char('S'), KeyEventKind::Press)),
                TerminalEvent::Key(key(KeyCode::Char(':'), KeyEventKind::Press)),
                TerminalEvent::Key(key(KeyCode::Char('c'), KeyEventKind::Press)),
                TerminalEvent::Key(key(KeyCode::Char('d'), KeyEventKind::Press)),
                TerminalEvent::Key(key(KeyCode::Char('s'), KeyEventKind::Press)),
                TerminalEvent::Pointer(pointer(PointerKind::ScrollDown, 5, 5)),
                TerminalEvent::Pointer(pointer(PointerKind::Down(PointerButton::Left), 5, 5)),
                TerminalEvent::Pointer(pointer(PointerKind::Drag(PointerButton::Left), 5, 8)),
            ]);
            assert!(
                !handle_editor_target_events(
                    &mut app,
                    &samples_info,
                    &mut suppressed,
                    &mut controller,
                    &mut editor,
                    None,
                    Some(&mut contest_switch),
                )
                .unwrap()
            );
            assert!(!app.debug_enabled());
            assert!(!app.samples_pane_enabled());
            assert_eq!(app.selected_case(), 0);
            assert_eq!(app.detail_scroll(), 0);
            assert!(!contest_switch.modal_active());

            let mut close_then_quit = VecDeque::from([
                TerminalEvent::Key(key(KeyCode::Escape, KeyEventKind::Press)),
                TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
            ]);
            assert!(contains_global_quit_event(
                &close_then_quit,
                &app,
                &contest_switch,
                None,
                &palette,
                &source,
                true,
            ));
            handle_editor_target_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut close_then_quit,
                &mut controller,
                &mut editor,
                None,
                Some(&mut contest_switch),
            )
            .unwrap();
            assert!(app.should_quit());
        }
    }

    #[test]
    fn open_template_modal_suppresses_the_contest_submit_shortcut() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("contest");
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join("A.cpp"), "int main() {}\n").unwrap();
        let mut app = app();
        let mut editor_targets =
            editor_target_controller(&destination, Language::Cpp, &root.path().join("templates"));
        assert!(editor_targets.open_template(&app));
        assert!(editor_targets.modal_active());

        let mut submit_controller = SubmitController::new(
            &destination,
            Language::Cpp,
            PythonRuntime::CPython,
            configured_auth(),
        );
        let mut submissions = SubmissionHub::new();
        let mut editor = RecordingSourceEditor::new(EditorLaunchMode::External);
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('t'),
            KeyEventKind::Press,
        ))]);
        let (run_tx, _run_rx) = mpsc::channel();
        let mut detail_layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();

        assert!(
            !handle_terminal_events_with_mouse_mode(
                &mut app,
                &mut detail_layout,
                &mut drag,
                &view::RenderInfo::default(),
                &mut events,
                MouseMode::Cells,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(&run_tx, Some(&destination), None),
                    contest_switch: None,
                    contest_refresh: None,
                    return_home_requested: None,
                    command_palette: None,
                    open_source: None,
                    submit: Some(SubmitInputContext {
                        controller: &mut submit_controller,
                        hub: &mut submissions,
                    }),
                    editor_targets: Some(&mut editor_targets),
                    editor: Some(EditorInputContext {
                        host: &mut editor,
                        discard_input_batch: false,
                    }),
                    debug: None,
                },
            )
            .unwrap()
        );

        assert!(events.is_empty());
        assert!(editor_targets.modal_active());
        assert!(!submit_controller.modal_active());
        assert_eq!(
            FrontendAction::from_shortcut(key(KeyCode::Char('t'), KeyEventKind::Press)),
            Some(FrontendAction::Submit)
        );
    }

    #[test]
    fn command_availability_uses_only_current_frontend_state() {
        let mut app = app();
        assert_eq!(
            FrontendAction::RunTests.availability(&app, false),
            FrontendActionAvailability::Unavailable("no source file")
        );
        assert_eq!(
            FrontendAction::StartStress.availability(&app, false),
            FrontendActionAvailability::Unavailable("no source file")
        );
        assert_eq!(
            FrontendAction::InitializeStress.availability(&app, false),
            FrontendActionAvailability::Unavailable("stress initialization not required")
        );
        assert_eq!(
            FrontendAction::StopStress.availability(&app, false),
            FrontendActionAvailability::Unavailable("stress is not running")
        );
        assert_eq!(
            FrontendAction::SwitchContest.availability(&app, false),
            FrontendActionAvailability::Unavailable("not in a workspace")
        );
        assert_eq!(
            FrontendAction::ToggleDebug.availability(&app, false),
            FrontendActionAvailability::Available
        );

        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        assert_eq!(
            FrontendAction::RunTests.availability(&app, false),
            FrontendActionAvailability::Available
        );
        assert!(app.set_stress_setup_required(0, true, false));
        assert_eq!(
            FrontendAction::StartStress.availability(&app, false),
            FrontendActionAvailability::Unavailable("stress helpers not initialized")
        );
        assert_eq!(
            FrontendAction::InitializeStress.availability(&app, false),
            FrontendActionAvailability::Available
        );
        assert_eq!(
            FrontendAction::SwitchContest.availability(&app, true),
            FrontendActionAvailability::Available
        );

        let stress = app.queue_stress(0, 123).unwrap();
        assert_eq!(app.active_stress_identity(), Some((0, stress.run_id)));
        assert_eq!(
            FrontendAction::StopStress.availability(&app, false),
            FrontendActionAvailability::Available
        );
    }

    #[test]
    fn palette_enter_executes_available_action_and_keeps_unavailable_action_open() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let mut resolve = |_: &str| ContestSwitchResolution::rejected(None, "invalid".to_string());
        let standalone_context = AppContext::Standalone {
            launch_root: root.path().to_path_buf(),
        };
        let mut standalone = ContestSwitchController::new(
            &standalone_context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        let mut app = app();
        let (run_tx, _run_rx) = mpsc::channel();
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "deb".to_string();
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);

        assert!(
            handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                Some(&mut standalone),
                &mut palette,
            )
            .unwrap()
        );
        assert!(app.debug_enabled());
        assert!(!palette.is_active());

        palette.open();
        palette.query = "sw".to_string();
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        assert!(
            !handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                Some(&mut standalone),
                &mut palette,
            )
            .unwrap()
        );
        assert!(palette.is_active());
        assert!(!standalone.modal_active());

        palette.query = "stop".to_string();
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        assert!(
            !handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                Some(&mut standalone),
                &mut palette,
            )
            .unwrap()
        );
        assert!(palette.is_active());
    }

    #[test]
    fn palette_stop_stress_targets_active_generation_independent_of_selection() {
        let mut app = app_with_problems(&[1, 1]);
        assert!(app.source_changed(1, PathBuf::from("B.py"), Language::Python));
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let stress = app.queue_stress(0, 123).unwrap();
        assert!(app.run_started(0, stress.run_id));
        assert!(app.select_problem(1));
        let (run_tx, run_rx) = mpsc::channel();
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "stop".to_string();
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);

        assert!(
            handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                None,
                &mut palette,
            )
            .unwrap()
        );

        assert!(!palette.is_active());
        assert_eq!(app.selected_problem(), Some(1));
        assert_eq!(app.problems()[0].stress.phase, app::StressPhase::Cancelled);
        assert_eq!(app.problems()[1].stress.phase, app::StressPhase::Idle);
        assert_eq!(
            run_rx.try_recv().unwrap(),
            RunWorkerCommand::CancelStress {
                target: stress.target.clone(),
                run_id: stress.run_id,
            }
        );
    }

    #[test]
    fn open_palette_redraws_stop_stress_from_accepted_execution() {
        use super::run_results::{RunResultRetention, RunResultStore};

        #[derive(Debug)]
        enum End {
            Completed,
            Cancelled,
            Removed,
            Preempted,
        }

        for end in [End::Completed, End::Cancelled, End::Removed, End::Preempted] {
            let contest = contest_with_problems(&[1, 1]);
            let generation = message::RunGeneration::new(&contest.contest_id);
            let results =
                RunResultStore::default().register(generation.scope(), RunResultRetention::Contest);
            let mut app = WatchApp::new_with_run_generation(
                &contest,
                generation.clone(),
                vec![1, 1],
                vec![None, None],
                vec![app::UserInputState::default(); 2],
            )
            .unwrap();
            let (message_tx, message_rx) = mpsc::channel();
            app.attach_run_view(results.attach(message_tx).unwrap())
                .unwrap();
            assert!(app.source_changed(1, PathBuf::from("B.py"), Language::Python));
            assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
            let stress = app.queue_stress(0, 123).unwrap();
            let (run_tx, run_rx) = mpsc::channel();
            let mut palette = CommandPalette::default();
            palette.open();
            palette.query = "stop".to_string();
            let mut terminal = Terminal::new(TestBackend::new(100, 25)).unwrap();
            let draw =
                |terminal: &mut Terminal<TestBackend>, app: &WatchApp, palette: &CommandPalette| {
                    let mut layout = detail_layout::DetailLayout::default();
                    terminal
                        .draw(|frame| {
                            view::render_frontend_with_mouse_mode(
                                frame,
                                app,
                                &mut layout,
                                MouseMode::Cells,
                                false,
                                view::FrontendOverlays {
                                    command_palette: Some(palette),
                                    ..view::FrontendOverlays::default()
                                },
                            );
                        })
                        .unwrap();
                };
            let assert_displayed = |terminal: &Terminal<TestBackend>, available: bool| {
                let text: String = terminal
                    .backend()
                    .buffer()
                    .content()
                    .iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect();
                assert!(text.contains("Stop Stress"));
                assert_eq!(
                    text.contains("Unavailable: stress is not running"),
                    !available,
                    "{end:?}: expected Stop Stress availability {available}"
                );
            };
            let press_stop = |app: &mut WatchApp, palette: &mut CommandPalette, available| {
                let mut events =
                    VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
                assert_eq!(
                    handle_frontend_terminal_events(
                        app,
                        &view::RenderInfo::default(),
                        &mut events,
                        &run_tx,
                        None,
                        None,
                        palette,
                    )
                    .unwrap(),
                    available,
                );
                if available {
                    assert_eq!(
                        run_rx.try_recv().unwrap(),
                        RunWorkerCommand::CancelStress {
                            target: stress.target.clone(),
                            run_id: stress.run_id,
                        }
                    );
                    palette.open();
                    palette.query = "stop".to_string();
                } else {
                    assert!(run_rx.try_recv().is_err());
                }
                assert!(palette.is_active());
            };
            let update_display =
                |app: &mut WatchApp,
                 palette: &CommandPalette,
                 terminal: &mut Terminal<TestBackend>| {
                    if handle_view_messages(app, &message_rx, &run_tx, None, palette.is_active())
                        .unwrap()
                    {
                        draw(terminal, app, palette);
                    }
                };
            // Open and render before the store sees the request. Once admitted, the projection
            // still looks queued, but the open palette must redraw without another keypress.
            draw(&mut terminal, &app, &palette);
            assert_displayed(&terminal, false);
            press_stop(&mut app, &mut palette, false);
            results.admitted(&stress, 1);
            update_display(&mut app, &palette, &mut terminal);
            assert_displayed(&terminal, true);
            press_stop(&mut app, &mut palette, true);

            for message in [
                Message::RunStarted {
                    target: stress.target.clone(),
                    run_id: stress.run_id,
                },
                Message::StressEvent {
                    target: stress.target.clone(),
                    run_id: stress.run_id,
                    event: message::StressEvent::Started {
                        base_seed: 123,
                        case_limit: None,
                    },
                },
            ] {
                results.send(message).unwrap();
            }
            update_display(&mut app, &palette, &mut terminal);
            assert_eq!(app.problems()[0].stress.phase, app::StressPhase::Running);
            assert!(app.select_problem(1));
            assert!(app.begin_new_user_input().unwrap());
            assert!(app.enqueue_selected_user_input());
            assert!(app.take_user_input_run_request().is_some());
            let sample = app.queue_run(1).unwrap();
            // A provisional Sample on the Stress task can also cover its terminal projection.
            app.queue_run(0).unwrap();
            draw(&mut terminal, &app, &palette);
            assert_displayed(&terminal, true);
            press_stop(&mut app, &mut palette, true);

            match end {
                End::Completed => results
                    .send(Message::RunCompleted {
                        target: stress.target.clone(),
                        run_id: stress.run_id,
                    })
                    .unwrap(),
                End::Cancelled => results.cancelled(&stress),
                End::Removed => {
                    assert!(results.source_removed(&generation, &stress.target, &stress.source));
                }
                End::Preempted => assert!(results.admit(&sample, 1, [&stress], || true)),
            }
            update_display(&mut app, &palette, &mut terminal);
            assert_displayed(&terminal, false);
            press_stop(&mut app, &mut palette, false);
        }
    }

    #[test]
    fn failed_stop_submission_does_not_cancel_logical_stress() {
        let mut app = app_with_problems(&[1]);
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let stress = app.queue_stress(0, 123).unwrap();
        let (run_tx, run_rx) = mpsc::channel();
        drop(run_rx);

        let error = execute_frontend_action(
            &mut app,
            FrontendAction::StopStress,
            TerminalInputContext::new(&run_tx, None, None),
            FrontendActionControllers::default(),
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(app.active_stress_identity(), Some((0, stress.run_id)));
        assert_eq!(app.problems()[0].stress.phase, app::StressPhase::Queued);
    }

    #[test]
    fn palette_enter_rechecks_current_availability_before_execution() {
        let mut app = app_with_problems(&[1, 1]);
        assert!(app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp));
        let (run_tx, run_rx) = mpsc::channel();
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "tes".to_string();
        assert_eq!(
            FrontendAction::RunTests.availability(&app, false),
            FrontendActionAvailability::Available
        );

        assert!(app.select_problem(1));
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        assert!(
            !handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                None,
                &mut palette,
            )
            .unwrap()
        );
        assert!(palette.is_active());
        assert!(run_rx.try_recv().is_err());

        assert!(app.source_changed(1, PathBuf::from("B.py"), Language::Python));
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        assert!(
            handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                None,
                &mut palette,
            )
            .unwrap()
        );
        assert!(!palette.is_active());
        assert_eq!(received_run(&run_rx).target, app.run_target(1));
    }

    #[test]
    fn palette_and_contest_switch_enforce_modal_precedence_without_stacking() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let context = workspace_context(root.path());
        let mut resolve = |_: &str| ContestSwitchResolution::rejected(None, "invalid".to_string());
        let mut controller = ContestSwitchController::new(
            &context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        let mut app = app();
        let (run_tx, _run_rx) = mpsc::channel();
        let mut palette = CommandPalette::default();
        palette.open();
        let mut events =
            VecDeque::from(['q', 'c', ':', 'r', 'd', 's', 'S', 'i'].map(|character| {
                TerminalEvent::Key(key(KeyCode::Char(character), KeyEventKind::Press))
            }));

        assert!(
            handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                Some(&mut controller),
                &mut palette,
            )
            .unwrap()
        );
        assert_eq!(palette.query, "qc:rdsSi");
        assert!(!app.should_quit());
        assert!(!app.debug_enabled());
        assert!(!app.samples_pane_enabled());
        assert!(!controller.modal_active());

        palette.open();
        palette.query = "sw".to_string();
        let mut events =
            VecDeque::from([TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press))]);
        assert!(
            handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                Some(&mut controller),
                &mut palette,
            )
            .unwrap()
        );
        assert!(!palette.is_active());
        assert!(controller.modal_active());

        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char(':'),
            KeyEventKind::Press,
        ))]);
        assert!(
            handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                Some(&mut controller),
                &mut palette,
            )
            .unwrap()
        );
        assert_eq!(controller.modal().unwrap().contest_id, ":");
        assert!(!palette.is_active());
    }

    #[test]
    fn palette_state_simulation_keeps_same_batch_q_and_c_safe() {
        for character in ['q', 'c'] {
            let root = tempfile::tempdir().unwrap();
            let current = root.path().join("abc123");
            let context = workspace_context(root.path());
            let mut resolve =
                |_: &str| ContestSwitchResolution::rejected(None, "invalid".to_string());
            let mut controller = ContestSwitchController::new(
                &context,
                &current,
                &mut resolve,
                successful_create_task(),
            );
            let mut app = app();
            let (run_tx, _run_rx) = mpsc::channel();
            let mut palette = CommandPalette::default();
            let source = OpenSourceController::new(Path::new("."), Language::Cpp);
            let mut events = VecDeque::from([
                TerminalEvent::Key(key(KeyCode::Char(':'), KeyEventKind::Press)),
                TerminalEvent::Key(key(KeyCode::Char(character), KeyEventKind::Press)),
            ]);

            assert!(!contains_global_quit_event(
                &events,
                &app,
                &controller,
                None,
                &palette,
                &source,
                false,
            ));
            assert!(
                handle_frontend_terminal_events(
                    &mut app,
                    &view::RenderInfo::default(),
                    &mut events,
                    &run_tx,
                    None,
                    Some(&mut controller),
                    &mut palette,
                )
                .unwrap()
            );
            assert!(palette.is_active());
            assert_eq!(palette.query, character.to_string());
            assert!(!app.should_quit());
            assert!(!controller.modal_active());
        }
    }

    #[test]
    fn escape_then_q_in_one_batch_restores_global_quit_behavior() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let context = workspace_context(root.path());
        let mut resolve = |_: &str| ContestSwitchResolution::rejected(None, "invalid".to_string());
        let mut controller = ContestSwitchController::new(
            &context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        let mut app = app();
        let (run_tx, _run_rx) = mpsc::channel();
        let mut palette = CommandPalette::default();
        let source = OpenSourceController::new(Path::new("."), Language::Cpp);
        palette.open();
        palette.query = "deb".to_string();
        let mut events = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Escape, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);

        assert!(contains_global_quit_event(
            &events,
            &app,
            &controller,
            None,
            &palette,
            &source,
            false,
        ));
        assert!(
            handle_frontend_terminal_events(
                &mut app,
                &view::RenderInfo::default(),
                &mut events,
                &run_tx,
                None,
                Some(&mut controller),
                &mut palette,
            )
            .unwrap()
        );
        assert!(!palette.is_active());
        assert_eq!(palette.query, "");
        assert!(app.should_quit());
    }

    #[test]
    fn palette_suppresses_detail_scrollbar_and_samples_pointer_actions() {
        let mut app = foldable_app("actual body\n".repeat(1_000));
        let info = rendered_fold_info(&app, 100, 40);
        let header = *info
            .detail_section_headers
            .iter()
            .find(|target| target.kind == detail::DetailSectionKind::Actual)
            .unwrap();
        let scrollbar = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let mut events = VecDeque::from([
            TerminalEvent::Pointer(pointer(
                PointerKind::Down(PointerButton::Left),
                header.area.x.saturating_add(1),
                header.area.y,
            )),
            TerminalEvent::Pointer(pointer(
                PointerKind::Down(PointerButton::Left),
                scrollbar.gutter.x,
                scrollbar.track_end_row().saturating_sub(1),
            )),
        ]);
        let (run_tx, _run_rx) = mpsc::channel();
        let mut palette = CommandPalette::default();
        palette.open();

        assert!(
            !handle_frontend_terminal_events(
                &mut app,
                &info,
                &mut events,
                &run_tx,
                None,
                None,
                &mut palette,
            )
            .unwrap()
        );
        assert!(
            !app.detail_fold_state()
                .is_collapsed(detail::DetailSectionKind::Actual)
        );
        assert_eq!(app.detail_scroll(), 0);

        let samples_info = view::RenderInfo {
            max_detail_scroll: Some(20),
            samples_area: Some(ratatui::layout::Rect::new(0, 0, 20, 10)),
            detail_area: ratatui::layout::Rect::new(20, 0, 40, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };
        let mut events = VecDeque::from([TerminalEvent::Pointer(pointer(
            PointerKind::ScrollDown,
            5,
            5,
        ))]);
        assert!(
            !handle_frontend_terminal_events(
                &mut app,
                &samples_info,
                &mut events,
                &run_tx,
                None,
                None,
                &mut palette,
            )
            .unwrap()
        );
        assert_eq!(app.selected_case(), 0);
    }

    #[test]
    fn palette_open_cancels_pixel_drag_and_suppresses_later_pixel_events() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let generation = 17;
        let mode = pixel_mode(generation);
        let info = scrollbar_info_with_pixels(&app, 1_000, 0, 1, Some((20, generation)));
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let gutter_x = u32::from(geometry.gutter.x) * 10 + 5;
        let thumb_y = u32::from(geometry.thumb_start_row) * 20 + 10;

        assert!(!dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Down(PointerButton::Left),
            gutter_x,
            thumb_y,
            Some(generation),
        ));
        assert!(drag.active.is_some());

        let (run_tx, _run_rx) = mpsc::channel();
        let mut palette = CommandPalette::default();
        let mut events = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Char(':'), KeyEventKind::Press)),
            TerminalEvent::Pointer(pixel_pointer(
                PointerKind::Drag(PointerButton::Left),
                gutter_x,
                thumb_y + 200,
                Some(generation),
            )),
            TerminalEvent::Pointer(pixel_pointer(
                PointerKind::ScrollDown,
                gutter_x,
                thumb_y,
                Some(generation),
            )),
        ]);

        assert!(
            super::handle_terminal_events_with_mouse_mode(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                &mut events,
                mode,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(&run_tx, None, None),
                    contest_switch: None,
                    contest_refresh: None,
                    return_home_requested: None,
                    command_palette: Some(&mut palette),
                    open_source: None,
                    submit: None,
                    editor_targets: None,
                    editor: None,
                    debug: None,
                },
            )
            .unwrap()
        );
        assert!(events.is_empty());
        assert!(palette.is_active());
        assert!(drag.active.is_none());
        assert_eq!(app.detail_scroll(), 0);
    }

    #[test]
    fn contest_switch_modal_opens_and_cancels_only_in_workspace_context() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let mut resolve =
            |_: &str| ContestSwitchResolution::rejected(None, "incomplete".to_string());
        let mut controller = ContestSwitchController::new(
            &workspace_context(root.path()),
            &current,
            &mut resolve,
            successful_create_task(),
        );

        assert_eq!(
            controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        assert!(controller.modal_active());
        assert_eq!(
            controller.handle_key(key(KeyCode::Escape, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        assert!(!controller.modal_active());

        let standalone = AppContext::Standalone {
            launch_root: root.path().to_path_buf(),
        };
        let mut standalone = ContestSwitchController::new(
            &standalone,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        assert_eq!(
            standalone.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press)),
            ContestSwitchKeyResult::NotHandled
        );
        assert!(!standalone.modal_active());
    }

    #[test]
    fn modal_accepts_chars_q_backspace_and_unicode_grapheme_backspace() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let mut resolve =
            |_: &str| ContestSwitchResolution::rejected(None, "incomplete".to_string());
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(
            &context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));

        for character in ['a', 'b', 'c', 'q', '7', '0', 'e', '\u{301}'] {
            assert_eq!(
                controller.handle_key(key(KeyCode::Char(character), KeyEventKind::Press)),
                ContestSwitchKeyResult::Handled
            );
        }
        assert_eq!(controller.modal().unwrap().contest_id, "abcq70e\u{301}");
        assert_eq!(
            controller.handle_key(key(KeyCode::Backspace, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        assert_eq!(controller.modal().unwrap().contest_id, "abcq70");
        assert!(!controller.switch_requested);
    }

    #[test]
    fn modal_enter_switches_only_for_an_accepted_different_destination() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let next = root.path().join("abc467");
        let mut resolve = |contest_id: &str| {
            if contest_id == "abc467" {
                ContestSwitchResolution::accepted(next.clone())
            } else {
                ContestSwitchResolution::rejected(None, "invalid contest".to_string())
            }
        };
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(
            &context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        for character in "bad".chars() {
            controller.handle_key(key(KeyCode::Char(character), KeyEventKind::Press));
        }
        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        assert!(controller.modal_active());
        assert!(!controller.switch_requested);

        set_displayed_contest_id(&mut controller, "abc467");
        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        wait_for_create_operation(&mut controller);
        assert!(controller.switch_requested);
    }

    #[test]
    fn same_destination_is_a_noop_and_closes_the_modal() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let mut resolve = |_: &str| ContestSwitchResolution::accepted(current.clone());
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(
            &context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc123");

        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        assert!(!controller.modal_active());
        assert!(!controller.switch_requested);
    }

    #[test]
    fn repair_required_preview_is_non_mutating_and_confirmation_starts_one_repair() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("ABC/abc470");
        std::fs::create_dir(&current).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        let mut resolve = |_: &str| ContestSwitchResolution::repair_required(destination.clone());
        let (request_tx, request_rx) = mpsc::channel();
        let task: ContestSwitchTask = Arc::new(move |request, _| {
            request_tx.send(request).unwrap();
            Err(io::Error::other("injected repair failure").into())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);

        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");
        let modal = controller.modal().unwrap();
        assert_eq!(modal.destination, Some(destination.clone()));
        assert_eq!(modal.target, Some(ContestSwitchTarget::RepairRequired));
        assert!(controller.operation.active.is_none());
        assert!(matches!(
            request_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));

        controller.handle_key(key(KeyCode::Escape, KeyEventKind::Press));
        assert!(!controller.modal_active());
        assert!(matches!(
            request_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));

        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");
        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        let request = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(request.mutation, ContestSwitchMutation::Repair);
        assert_eq!(request.contest_id, "abc470");
        assert_eq!(request.destination, destination);
        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Repairing
        );
        assert!(matches!(
            request_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        wait_for_create_operation(&mut controller);
        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Failed
        );
        assert_eq!(
            controller.modal().unwrap().mutation,
            Some(ContestSwitchMutation::Repair)
        );
    }

    #[test]
    fn repair_confirmation_races_refresh_without_acting_until_reconfirmed() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let first = root.path().join("one/abc470");
        let second = root.path().join("two/abc470");
        std::fs::create_dir(&current).unwrap();
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let phase = Cell::new(0);
        let mut resolve = |_: &str| match phase.get() {
            0 => ContestSwitchResolution::repair_required(first.clone()),
            _ => ContestSwitchResolution::repair_required(second.clone()),
        };
        let (request_tx, request_rx) = mpsc::channel();
        let task: ContestSwitchTask = Arc::new(move |request, _| {
            request_tx.send(request).unwrap();
            Err(io::Error::other("stop after capture").into())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");

        phase.set(1);
        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        assert_eq!(
            controller.modal().unwrap().destination,
            Some(second.clone())
        );
        assert_eq!(
            controller.modal().unwrap().target,
            Some(ContestSwitchTarget::RepairRequired)
        );
        assert!(controller.operation.active.is_none());
        assert!(matches!(
            request_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));

        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        let request = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(request.mutation, ContestSwitchMutation::Repair);
        assert_eq!(request.destination, second);
        wait_for_create_operation(&mut controller);

        for changed_target in [ContestSwitchTarget::Existing, ContestSwitchTarget::Missing] {
            let destination = root.path().join(format!("changed-{changed_target:?}"));
            std::fs::create_dir(&destination).unwrap();
            let phase = Cell::new(false);
            let mut resolve = |_: &str| {
                if !phase.get() {
                    ContestSwitchResolution::repair_required(destination.clone())
                } else if changed_target == ContestSwitchTarget::Existing {
                    ContestSwitchResolution::accepted(destination.clone())
                } else {
                    ContestSwitchResolution::missing(destination.clone())
                }
            };
            let (request_tx, request_rx) = mpsc::channel();
            let task: ContestSwitchTask = Arc::new(move |request, _| {
                request_tx.send(request).unwrap();
                Err(io::Error::other("captured").into())
            });
            let mut controller =
                ContestSwitchController::new(&context, &current, &mut resolve, task);
            controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
            set_displayed_contest_id(&mut controller, "abc470");
            phase.set(true);

            assert_eq!(
                controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
                ContestSwitchKeyResult::Handled
            );
            assert_eq!(controller.modal().unwrap().target, Some(changed_target));
            assert!(!controller.switch_requested);
            assert!(controller.operation.active.is_none());
            assert!(matches!(
                request_rx.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));

            let result = controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
            if changed_target == ContestSwitchTarget::Existing {
                assert_eq!(result, ContestSwitchKeyResult::Handled);
                let request = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
                assert_eq!(request.mutation, ContestSwitchMutation::Open);
                wait_for_create_operation(&mut controller);
                assert!(!controller.switch_requested);
                assert_eq!(
                    controller.modal().unwrap().state,
                    SwitchContestModalState::Failed
                );
            } else {
                assert_eq!(result, ContestSwitchKeyResult::Handled);
                let request = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
                assert_eq!(request.mutation, ContestSwitchMutation::Create);
                wait_for_create_operation(&mut controller);
            }
        }
    }

    #[test]
    fn repair_target_becoming_an_error_starts_no_action() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        std::fs::create_dir(&current).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let phase = Cell::new(false);
        let mut resolve = |_: &str| {
            if phase.get() {
                ContestSwitchResolution::rejected(
                    Some(destination.clone()),
                    "workspace mapping is ambiguous".to_string(),
                )
            } else {
                ContestSwitchResolution::repair_required(destination.clone())
            }
        };
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task_starts = Arc::clone(&starts);
        let task: ContestSwitchTask = Arc::new(move |_, _| {
            task_starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");

        phase.set(true);
        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        assert_eq!(controller.modal().unwrap().target, None);
        assert_eq!(
            controller.modal().unwrap().error.as_deref(),
            Some("workspace mapping is ambiguous")
        );
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!controller.switch_requested);
    }

    #[test]
    fn active_destination_repair_is_deliberately_rejected() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let mut resolve = |_: &str| ContestSwitchResolution::repair_required(current.clone());
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task_starts = Arc::clone(&starts);
        let task: ContestSwitchTask = Arc::new(move |_, _| {
            task_starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc123");

        let modal = controller.modal().unwrap();
        assert_eq!(modal.destination, Some(current.clone()));
        assert_eq!(modal.target, None);
        assert_eq!(
            modal.error.as_deref(),
            Some("Cannot repair the active contest from Switch Contest yet.")
        );
        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        assert!(controller.modal_active());
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(controller.operation.active.is_none());
        assert!(!controller.switch_requested);
    }

    #[test]
    fn active_destination_identity_error_blocks_repair_and_surfaces_the_failure() {
        fn identity_error(_: &Path, _: &Path) -> io::Result<bool> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "identity unavailable",
            ))
        }

        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        std::fs::create_dir(&current).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let active_marker = current.join("active-session.txt");
        std::fs::write(&active_marker, "unchanged\n").unwrap();
        let mut resolve = |_: &str| ContestSwitchResolution::repair_required(destination.clone());
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task_starts = Arc::clone(&starts);
        let task: ContestSwitchTask = Arc::new(move |_, _| {
            task_starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new_with_identity_check(
            &context,
            &current,
            &mut resolve,
            task,
            identity_error,
        );
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");

        let modal = controller.modal().unwrap();
        assert_eq!(modal.destination, Some(destination.clone()));
        assert_eq!(modal.target, None);
        assert!(
            modal
                .error
                .as_deref()
                .unwrap()
                .contains("Cannot determine whether the repair target is the active contest")
        );
        assert!(
            modal
                .error
                .as_deref()
                .unwrap()
                .contains("identity unavailable")
        );

        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(controller.operation.active.is_none());
        assert!(!controller.switch_requested);
        assert_eq!(
            std::fs::read_to_string(active_marker).unwrap(),
            "unchanged\n"
        );
    }

    #[test]
    fn distinct_existing_destination_remains_repairable() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        std::fs::create_dir(&current).unwrap();
        std::fs::create_dir(&destination).unwrap();
        assert!(!existing_destinations_have_same_identity(&current, &destination).unwrap());

        let mut resolve = |_: &str| ContestSwitchResolution::repair_required(destination.clone());
        let task: ContestSwitchTask = Arc::new(|_, _| Ok(()));
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");

        let modal = controller.modal().unwrap();
        assert_eq!(modal.destination, Some(destination.clone()));
        assert_eq!(modal.target, Some(ContestSwitchTarget::RepairRequired));
        assert!(modal.error.is_none());
        assert!(controller.operation.active.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn differently_cased_active_destination_alias_is_rejected_for_repair() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("ABC").join("abc123");
        std::fs::create_dir_all(&current).unwrap();
        let alias = root.path().join("abc").join("abc123");
        assert_ne!(current, alias);
        assert_eq!(
            std::fs::canonicalize(&current).unwrap(),
            std::fs::canonicalize(&alias).unwrap()
        );

        let mut resolve = |_: &str| ContestSwitchResolution::repair_required(alias.clone());
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task_starts = Arc::clone(&starts);
        let task: ContestSwitchTask = Arc::new(move |_, _| {
            task_starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc123");

        let modal = controller.modal().unwrap();
        assert_eq!(modal.destination, Some(alias.clone()));
        assert_eq!(modal.target, None);
        assert_eq!(
            modal.error.as_deref(),
            Some("Cannot repair the active contest from Switch Contest yet.")
        );
        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(controller.operation.active.is_none());
        assert!(!controller.switch_requested);
    }

    #[test]
    fn standalone_context_cannot_enter_repair_and_switch() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        let mut resolve = |_: &str| ContestSwitchResolution::repair_required(destination.clone());
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task_starts = Arc::clone(&starts);
        let task: ContestSwitchTask = Arc::new(move |_, _| {
            task_starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        let context = AppContext::Standalone {
            launch_root: root.path().to_path_buf(),
        };
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);

        assert_eq!(
            controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press)),
            ContestSwitchKeyResult::NotHandled
        );
        assert!(!controller.modal_active());
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn missing_destination_requires_confirmation_and_escape_before_it_creates_nothing() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("ABC/abc470");
        let mut resolve = |_: &str| ContestSwitchResolution::missing(destination.clone());
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task_starts = Arc::clone(&starts);
        let task: ContestSwitchTask = Arc::new(move |_, _| {
            task_starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);

        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");

        assert_eq!(
            controller.modal().unwrap().destination,
            Some(destination.clone())
        );
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
        controller.handle_key(key(KeyCode::Escape, KeyEventKind::Press));
        assert!(!controller.modal_active());
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn changed_missing_destination_refreshes_without_starting_creation() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let first_destination = root.path().join("one/abc470");
        let second_destination = root.path().join("two/abc470");
        let workspace_config = root.path().join(".atc-workspace.toml");
        fs::write(
            &workspace_config,
            "version = 1\npaths = [{ pattern = \"^abc\", path = \"one\" }]\n",
        )
        .unwrap();
        let mut resolve = |contest_id: &str| {
            ContestSwitchResolution::missing(
                crate::workspace::resolve_contest_path(root.path(), contest_id).unwrap(),
            )
        };
        let (request_tx, request_rx) = mpsc::channel();
        let task: ContestSwitchTask = Arc::new(move |request, _| {
            request_tx.send(request).unwrap();
            Err(io::Error::other("injected create failure").into())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");
        assert_eq!(
            controller.modal().unwrap().destination,
            Some(first_destination.clone())
        );

        fs::write(
            &workspace_config,
            "version = 1\npaths = [{ pattern = \"^abc\", path = \"two\" }]\n",
        )
        .unwrap();
        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );

        let modal = controller.modal().unwrap();
        assert_eq!(modal.state, SwitchContestModalState::Input);
        assert_eq!(modal.target, Some(ContestSwitchTarget::Missing));
        assert_eq!(modal.destination, Some(second_destination.clone()));
        assert!(modal.error.is_none());
        assert!(controller.operation.active.is_none());
        assert!(matches!(
            request_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert!(!root.path().join("one").exists());
        assert!(!root.path().join("two").exists());

        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        let request = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(request.destination, second_destination);
        wait_for_create_operation(&mut controller);
    }

    #[test]
    fn existing_target_becoming_missing_requires_create_reconfirmation() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        let phase = Cell::new(0);
        let mut resolve = |_: &str| match phase.get() {
            0 => ContestSwitchResolution::accepted(destination.clone()),
            _ => ContestSwitchResolution::missing(destination.clone()),
        };
        let (request_tx, request_rx) = mpsc::channel();
        let task: ContestSwitchTask = Arc::new(move |request, _| {
            request_tx.send(request).unwrap();
            Err(io::Error::other("injected create failure").into())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");
        assert_eq!(
            controller.modal().unwrap().target,
            Some(ContestSwitchTarget::Existing)
        );

        phase.set(1);
        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        assert!(!controller.switch_requested);
        assert!(controller.operation.active.is_none());
        assert!(matches!(
            request_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert_eq!(
            controller.modal().unwrap().target,
            Some(ContestSwitchTarget::Missing)
        );

        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        let request = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(request.destination, destination);
        wait_for_create_operation(&mut controller);
    }

    #[test]
    fn missing_target_becoming_existing_requires_switch_reconfirmation() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        let phase = Cell::new(0);
        let mut resolve = |_: &str| match phase.get() {
            0 => ContestSwitchResolution::missing(destination.clone()),
            _ => ContestSwitchResolution::accepted(destination.clone()),
        };
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task_starts = Arc::clone(&starts);
        let task: ContestSwitchTask = Arc::new(move |_, _| {
            task_starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");

        phase.set(1);
        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        assert!(!controller.switch_requested);
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(
            controller.modal().unwrap().target,
            Some(ContestSwitchTarget::Existing)
        );

        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        wait_for_create_operation(&mut controller);
        assert!(controller.switch_requested);
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn error_introduced_before_enter_refreshes_without_starting_an_action() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        let phase = Cell::new(0);
        let mut resolve = |_: &str| match phase.get() {
            0 => ContestSwitchResolution::missing(destination.clone()),
            _ => ContestSwitchResolution::rejected(
                Some(destination.clone()),
                "contest metadata became invalid".to_string(),
            ),
        };
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task_starts = Arc::clone(&starts);
        let task: ContestSwitchTask = Arc::new(move |_, _| {
            task_starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");

        phase.set(1);
        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );

        let modal = controller.modal().unwrap();
        assert_eq!(modal.state, SwitchContestModalState::Input);
        assert_eq!(modal.target, None);
        assert_eq!(modal.destination, Some(destination.clone()));
        assert_eq!(
            modal.error.as_deref(),
            Some("contest metadata became invalid")
        );
        assert!(!controller.switch_requested);
        assert!(controller.operation.active.is_none());
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!destination.exists());
    }

    #[test]
    fn failed_creation_character_input_resumes_editing_and_refreshes_preview() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let mut resolve =
            |contest_id: &str| ContestSwitchResolution::missing(root.path().join(contest_id));
        let context = workspace_context(root.path());
        let mut controller =
            ContestSwitchController::new(&context, &current, &mut resolve, failing_create_task());
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "anc");
        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        wait_for_create_operation(&mut controller);

        assert!(
            controller
                .modal()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("contest fetch failed")
        );
        controller.handle_key(key(KeyCode::Char('x'), KeyEventKind::Press));

        let modal = controller.modal().unwrap();
        assert_eq!(modal.state, SwitchContestModalState::Input);
        assert_eq!(modal.contest_id, "ancx");
        assert_eq!(modal.destination, Some(root.path().join("ancx")));
        assert_eq!(modal.target, Some(ContestSwitchTarget::Missing));
        assert_eq!(modal.error, None);
        assert!(modal.progress.is_empty());
    }

    #[test]
    fn failed_creation_backspace_removes_last_grapheme_and_refreshes_preview() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let mut resolve =
            |contest_id: &str| ContestSwitchResolution::missing(root.path().join(contest_id));
        let context = workspace_context(root.path());
        let mut controller =
            ContestSwitchController::new(&context, &current, &mut resolve, failing_create_task());
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "anc\u{301}");
        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        wait_for_create_operation(&mut controller);

        assert!(
            controller
                .modal()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("contest fetch failed")
        );
        controller.handle_key(key(KeyCode::Backspace, KeyEventKind::Press));

        let modal = controller.modal().unwrap();
        assert_eq!(modal.state, SwitchContestModalState::Input);
        assert_eq!(modal.contest_id, "an");
        assert_eq!(modal.destination, Some(root.path().join("an")));
        assert_eq!(modal.target, Some(ContestSwitchTarget::Missing));
        assert_eq!(modal.error, None);
        assert!(modal.progress.is_empty());
    }

    #[test]
    fn failed_creation_enter_retries_the_same_resolved_target() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("anc");
        let mut resolve = |_: &str| ContestSwitchResolution::missing(destination.clone());
        let (request_tx, request_rx) = mpsc::channel();
        let task: ContestSwitchTask = Arc::new(move |request, _| {
            request_tx.send(request).unwrap();
            Err(io::Error::other("contest fetch failed").into())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "anc");

        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        let first_request = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        wait_for_create_operation(&mut controller);
        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Failed
        );

        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        let retry_request = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        assert_eq!(retry_request, first_request);
        assert_eq!(retry_request.contest_id, "anc");
        assert_eq!(retry_request.destination, destination);
        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Creating
        );
        wait_for_create_operation(&mut controller);
    }

    #[test]
    fn failed_creation_mapping_change_refreshes_without_retrying() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let first_destination = root.path().join("one/anc");
        let second_destination = root.path().join("two/anc");
        let phase = Cell::new(0);
        let mut resolve = |_: &str| match phase.get() {
            0 => ContestSwitchResolution::missing(first_destination.clone()),
            _ => ContestSwitchResolution::missing(second_destination.clone()),
        };
        let (request_tx, request_rx) = mpsc::channel();
        let task: ContestSwitchTask = Arc::new(move |request, _| {
            request_tx.send(request).unwrap();
            Err(io::Error::other("contest fetch failed").into())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "anc");

        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        let first_request = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(first_request.destination, first_destination);
        wait_for_create_operation(&mut controller);
        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Failed
        );

        phase.set(1);
        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );

        let modal = controller.modal().unwrap();
        assert_eq!(modal.state, SwitchContestModalState::Input);
        assert_eq!(modal.target, Some(ContestSwitchTarget::Missing));
        assert_eq!(modal.destination, Some(second_destination.clone()));
        assert!(modal.error.is_none());
        assert!(modal.progress.is_empty());
        assert!(controller.operation.active.is_none());
        assert!(matches!(
            request_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));

        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        let retry_request = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(retry_request.destination, second_destination);
        wait_for_create_operation(&mut controller);
    }

    #[test]
    fn failed_creation_escape_dismisses_the_modal() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("anc");
        let mut resolve = |_: &str| ContestSwitchResolution::missing(destination.clone());
        let context = workspace_context(root.path());
        let mut controller =
            ContestSwitchController::new(&context, &current, &mut resolve, failing_create_task());
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "anc");
        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        wait_for_create_operation(&mut controller);

        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Failed
        );
        controller.handle_key(key(KeyCode::Escape, KeyEventKind::Press));

        assert!(!controller.modal_active());
        assert!(!controller.switch_requested);
    }

    #[test]
    fn confirmed_creation_runs_off_thread_reports_progress_and_keeps_old_events_usable() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        let mut resolve = |_: &str| ContestSwitchResolution::missing(destination.clone());
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let task_release = Arc::clone(&release_rx);
        let task: ContestSwitchTask = Arc::new(move |request, reporter| {
            started_tx.send(thread::current().id()).unwrap();
            reporter.report(Event::ContestFetching {
                contest_id: &request.contest_id,
            });
            reporter.report(Event::ContestFetched {
                contest_id: &request.contest_id,
                problems: 1,
            });
            reporter.report(Event::ProblemFetching {
                index: "A",
                current: 1,
                total: 1,
            });
            reporter.report(Event::ProblemFetchFailed {
                index: "A",
                error: "sample endpoint unavailable",
            });
            task_release.lock().unwrap().recv().unwrap();
            Err(io::Error::other("contest fetch failed").into())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");

        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press)),
            ContestSwitchKeyResult::Handled
        );
        let worker_thread = started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_ne!(worker_thread, thread::current().id());
        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Creating
        );
        assert!(controller.operation.active.is_some());

        controller.handle_key(key(KeyCode::Char('x'), KeyEventKind::Press));
        assert_eq!(controller.modal().unwrap().contest_id, "abc470");
        controller.handle_key(key(KeyCode::Backspace, KeyEventKind::Press));
        assert_eq!(controller.modal().unwrap().contest_id, "abc470");
        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Creating
        );

        let duplicate = controller.operation.start(ContestSwitchRequest {
            mutation: ContestSwitchMutation::Create,
            contest_id: "abc471".to_string(),
            destination: root.path().join("abc471"),
        });
        assert_eq!(duplicate.unwrap_err().kind(), io::ErrorKind::AlreadyExists);

        controller.handle_key(key(KeyCode::Escape, KeyEventKind::Press));
        assert!(
            controller.modal_active(),
            "Escape must not cancel a running create"
        );

        let mut old_app = app();
        let (old_tx, old_rx) = mpsc::channel();
        let (run_tx, _run_rx) = mpsc::channel();
        old_tx
            .send(Message::SourceChanged {
                problem: 0,
                path: PathBuf::from("old-session").join("A.cpp"),
                name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
            })
            .unwrap();
        assert!(handle_messages(&mut old_app, &old_rx, &run_tx).unwrap());
        assert_eq!(
            old_app
                .current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .path(),
            PathBuf::from("old-session").join("A.cpp")
        );

        release_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while controller.operation.active.is_some() && std::time::Instant::now() < deadline {
            controller.handle_operation_messages();
            thread::yield_now();
        }
        controller.handle_operation_messages();

        let modal = controller.modal().unwrap();
        assert_eq!(modal.state, SwitchContestModalState::Failed);
        assert!(
            modal
                .error
                .as_deref()
                .unwrap()
                .contains("contest fetch failed")
        );
        assert!(modal.progress.iter().any(|progress| matches!(
            progress,
            ContestOperationProgress::ContestFetching { contest_id } if contest_id == "abc470"
        )));
        assert!(modal.progress.iter().any(|progress| matches!(
            progress,
            ContestOperationProgress::ProblemFetchFailed { index, error }
                if index == "A" && error == "sample endpoint unavailable"
        )));
        assert!(controller.operation.active.is_none());
        assert!(!controller.switch_requested);

        controller.handle_key(key(KeyCode::Escape, KeyEventKind::Press));
        assert!(!controller.modal_active());
    }

    #[test]
    fn confirmed_repair_runs_off_thread_reports_progress_and_keeps_old_events_usable() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        std::fs::create_dir(&current).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let mut resolve = |_: &str| ContestSwitchResolution::repair_required(destination.clone());
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let task_release = Arc::clone(&release_rx);
        let task: ContestSwitchTask = Arc::new(move |request, reporter| {
            started_tx.send(thread::current().id()).unwrap();
            reporter.report(Event::ContestFetching {
                contest_id: &request.contest_id,
            });
            reporter.report(Event::ProblemFetching {
                index: "A",
                current: 1,
                total: 1,
            });
            reporter.report(Event::WorkspaceRepaired {
                destination: &request.destination,
            });
            task_release.lock().unwrap().recv().unwrap();
            Err(io::Error::other("repair failed").into())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");
        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));

        let worker_thread = started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_ne!(worker_thread, thread::current().id());
        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Repairing
        );
        assert!(controller.operation.active.is_some());

        controller.handle_key(key(KeyCode::Char('x'), KeyEventKind::Press));
        controller.handle_key(key(KeyCode::Backspace, KeyEventKind::Press));
        controller.handle_key(key(KeyCode::Escape, KeyEventKind::Press));
        assert_eq!(controller.modal().unwrap().contest_id, "abc470");
        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Repairing
        );
        assert!(controller.modal_active());

        let duplicate = controller.operation.start(ContestSwitchRequest {
            mutation: ContestSwitchMutation::Create,
            contest_id: "abc471".to_string(),
            destination: root.path().join("abc471"),
        });
        assert_eq!(duplicate.unwrap_err().kind(), io::ErrorKind::AlreadyExists);

        let mut old_app = app();
        let (old_tx, old_rx) = mpsc::channel();
        let (run_tx, _run_rx) = mpsc::channel();
        old_tx
            .send(Message::SourceChanged {
                problem: 0,
                path: PathBuf::from("old-session-still-live").join("A.cpp"),
                name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
            })
            .unwrap();
        assert!(handle_messages(&mut old_app, &old_rx, &run_tx).unwrap());
        assert_eq!(
            old_app
                .current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .path(),
            PathBuf::from("old-session-still-live").join("A.cpp")
        );

        release_tx.send(()).unwrap();
        wait_for_create_operation(&mut controller);
        let modal = controller.modal().unwrap();
        assert_eq!(modal.state, SwitchContestModalState::Failed);
        assert_eq!(modal.mutation, Some(ContestSwitchMutation::Repair));
        assert!(modal.error.as_deref().unwrap().contains("repair failed"));
        assert!(modal.progress.iter().any(|progress| matches!(
            progress,
            ContestOperationProgress::ContestFetching { contest_id } if contest_id == "abc470"
        )));
        assert!(modal.progress.iter().any(|progress| matches!(
            progress,
            ContestOperationProgress::WorkspaceRepaired { destination }
                if destination == &root.path().join("abc470")
        )));
        assert!(controller.operation.active.is_none());
        assert!(!controller.switch_requested);

        old_tx
            .send(Message::SourceChanged {
                problem: 0,
                path: PathBuf::from("old-session-after-repair-failure").join("A.cpp"),
                name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
            })
            .unwrap();
        assert!(handle_messages(&mut old_app, &old_rx, &run_tx).unwrap());
        assert_eq!(
            old_app
                .current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .path(),
            PathBuf::from("old-session-after-repair-failure").join("A.cpp")
        );
    }

    #[test]
    fn failed_repair_retries_only_an_unchanged_repair_target() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        std::fs::create_dir(&current).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let mut resolve = |_: &str| ContestSwitchResolution::repair_required(destination.clone());
        let (request_tx, request_rx) = mpsc::channel();
        let task: ContestSwitchTask = Arc::new(move |request, _| {
            request_tx.send(request).unwrap();
            Err(io::Error::other("repair failed").into())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");
        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        let first = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        wait_for_create_operation(&mut controller);

        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        let retry = request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(retry, first);
        assert_eq!(retry.mutation, ContestSwitchMutation::Repair);
        assert_eq!(
            controller.modal().unwrap().state,
            SwitchContestModalState::Repairing
        );
        wait_for_create_operation(&mut controller);
    }

    #[test]
    fn failed_repair_refreshes_changed_health_or_destination_without_acting() {
        for change in ["mapping", "healthy", "missing"] {
            let root = tempfile::tempdir().unwrap();
            let current = root.path().join("abc123");
            let first = root.path().join("one/abc470");
            let second = root.path().join("two/abc470");
            std::fs::create_dir(&current).unwrap();
            std::fs::create_dir_all(&first).unwrap();
            std::fs::create_dir_all(&second).unwrap();
            let phase = Cell::new(false);
            let mut resolve = |_: &str| {
                if !phase.get() {
                    ContestSwitchResolution::repair_required(first.clone())
                } else {
                    match change {
                        "mapping" => ContestSwitchResolution::repair_required(second.clone()),
                        "healthy" => ContestSwitchResolution::accepted(first.clone()),
                        "missing" => ContestSwitchResolution::missing(first.clone()),
                        _ => unreachable!(),
                    }
                }
            };
            let (request_tx, request_rx) = mpsc::channel();
            let task: ContestSwitchTask = Arc::new(move |request, _| {
                request_tx.send(request).unwrap();
                Err(io::Error::other("repair failed").into())
            });
            let context = workspace_context(root.path());
            let mut controller =
                ContestSwitchController::new(&context, &current, &mut resolve, task);
            controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
            set_displayed_contest_id(&mut controller, "abc470");
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
            request_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            wait_for_create_operation(&mut controller);

            phase.set(true);
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
            let modal = controller.modal().unwrap();
            assert_eq!(modal.state, SwitchContestModalState::Input, "{change}");
            assert!(modal.error.is_none(), "{change}");
            assert!(modal.progress.is_empty(), "{change}");
            assert!(!controller.switch_requested, "{change}");
            assert!(controller.operation.active.is_none(), "{change}");
            assert!(matches!(
                request_rx.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));
            match change {
                "mapping" => {
                    assert_eq!(modal.destination, Some(second.clone()));
                    assert_eq!(modal.target, Some(ContestSwitchTarget::RepairRequired));
                }
                "healthy" => {
                    assert_eq!(modal.destination, Some(first.clone()));
                    assert_eq!(modal.target, Some(ContestSwitchTarget::Existing));
                }
                "missing" => {
                    assert_eq!(modal.destination, Some(first.clone()));
                    assert_eq!(modal.target, Some(ContestSwitchTarget::Missing));
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn editing_after_failed_repair_clears_stale_failure_and_re_resolves() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        std::fs::create_dir(&current).unwrap();
        std::fs::create_dir(root.path().join("anc")).unwrap();
        std::fs::create_dir(root.path().join("ancx")).unwrap();
        let mut resolve = |contest_id: &str| {
            ContestSwitchResolution::repair_required(root.path().join(contest_id))
        };
        let context = workspace_context(root.path());
        let mut controller =
            ContestSwitchController::new(&context, &current, &mut resolve, failing_create_task());
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "anc");
        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        wait_for_create_operation(&mut controller);

        controller.handle_key(key(KeyCode::Char('x'), KeyEventKind::Press));
        let modal = controller.modal().unwrap();
        assert_eq!(modal.state, SwitchContestModalState::Input);
        assert_eq!(modal.contest_id, "ancx");
        assert_eq!(modal.destination, Some(root.path().join("ancx")));
        assert_eq!(modal.target, Some(ContestSwitchTarget::RepairRequired));
        assert_eq!(modal.error, None);
        assert!(modal.progress.is_empty());
        assert_eq!(modal.mutation, None);

        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));
        wait_for_create_operation(&mut controller);
        controller.handle_key(key(KeyCode::Backspace, KeyEventKind::Press));
        let modal = controller.modal().unwrap();
        assert_eq!(modal.state, SwitchContestModalState::Input);
        assert_eq!(modal.contest_id, "anc");
        assert_eq!(modal.destination, Some(root.path().join("anc")));
        assert_eq!(modal.error, None);
        assert!(modal.progress.is_empty());
    }

    #[test]
    fn successful_creation_is_joined_before_requesting_the_switch() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        let mut resolve = |_: &str| ContestSwitchResolution::missing(destination.clone());
        let task: ContestSwitchTask = Arc::new(|request, reporter| {
            reporter.report(Event::ContestFetching {
                contest_id: &request.contest_id,
            });
            Ok(())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");
        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));

        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !controller.switch_requested && std::time::Instant::now() < deadline {
            controller.handle_operation_messages();
            thread::yield_now();
        }

        assert!(controller.switch_requested);
        assert!(controller.operation.active.is_none());
    }

    #[test]
    fn successful_repair_is_joined_before_requesting_the_switch() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let destination = root.path().join("abc470");
        std::fs::create_dir(&current).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let mut resolve = |_: &str| ContestSwitchResolution::repair_required(destination.clone());
        let task: ContestSwitchTask = Arc::new(|request, reporter| {
            assert_eq!(request.mutation, ContestSwitchMutation::Repair);
            reporter.report(Event::WorkspaceRepaired {
                destination: &request.destination,
            });
            Ok(())
        });
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(&context, &current, &mut resolve, task);
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));
        set_displayed_contest_id(&mut controller, "abc470");
        controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press));

        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !controller.switch_requested && std::time::Instant::now() < deadline {
            controller.handle_operation_messages();
            thread::yield_now();
        }

        assert!(controller.switch_requested);
        assert!(controller.operation.active.is_none());
    }

    #[test]
    fn contest_switch_reporter_copies_relevant_borrowed_events() {
        let (tx, rx) = mpsc::channel();
        let mut reporter = ContestOperationReporter { tx };
        let contest_id = String::from("abc470");
        let problem = String::from("A");
        let warning = String::from("samples unavailable");
        let destination = PathBuf::from("workspace/abc470");

        reporter.report(Event::ContestFetching {
            contest_id: &contest_id,
        });
        reporter.report(Event::ContestFetched {
            contest_id: &contest_id,
            problems: 1,
        });
        reporter.report(Event::ProblemFetching {
            index: &problem,
            current: 1,
            total: 1,
        });
        reporter.report(Event::ProblemFetched {
            index: &problem,
            samples: 3,
            external_zip: false,
        });
        reporter.report(Event::ProblemFetchFailed {
            index: &problem,
            error: &warning,
        });
        reporter.report(Event::WorkspaceCreated {
            destination: &destination,
        });
        reporter.report(Event::WorkspaceRefreshed {
            destination: &destination,
        });
        reporter.report(Event::WorkspaceRepaired {
            destination: &destination,
        });
        drop(contest_id);
        drop(problem);
        drop(warning);
        drop(destination);

        let progress = std::iter::from_fn(|| match rx.try_recv() {
            Ok(ContestOperationMessage::Progress(progress)) => Some(progress),
            Ok(ContestOperationMessage::Finished(_)) | Err(_) => None,
        })
        .collect::<Vec<_>>();

        assert_eq!(
            progress,
            [
                ContestOperationProgress::ContestFetching {
                    contest_id: "abc470".to_string(),
                },
                ContestOperationProgress::ContestFetched {
                    contest_id: "abc470".to_string(),
                    problems: 1,
                },
                ContestOperationProgress::ProblemFetching {
                    index: "A".to_string(),
                    current: 1,
                    total: 1,
                },
                ContestOperationProgress::ProblemFetched {
                    index: "A".to_string(),
                    samples: 3,
                    external_zip: false,
                },
                ContestOperationProgress::ProblemFetchFailed {
                    index: "A".to_string(),
                    error: "samples unavailable".to_string(),
                },
                ContestOperationProgress::WorkspaceCreated {
                    destination: PathBuf::from("workspace/abc470"),
                },
                ContestOperationProgress::WorkspaceRefreshed {
                    destination: PathBuf::from("workspace/abc470"),
                },
                ContestOperationProgress::WorkspaceRepaired {
                    destination: PathBuf::from("workspace/abc470"),
                },
            ]
        );
    }

    #[test]
    fn contest_progress_history_is_bounded_to_recent_events() {
        let mut progress = Vec::new();
        for current in 1..=MAX_CONTEST_PROGRESS_HISTORY + 20 {
            push_contest_progress(
                &mut progress,
                ContestOperationProgress::ProblemFetching {
                    index: "A".to_string(),
                    current,
                    total: MAX_CONTEST_PROGRESS_HISTORY + 20,
                },
            );
        }

        assert_eq!(progress.len(), MAX_CONTEST_PROGRESS_HISTORY);
        assert!(matches!(
            progress.first(),
            Some(ContestOperationProgress::ProblemFetching { current: 21, .. })
        ));
    }

    #[test]
    fn refresh_opens_running_immediately_reports_fetch_progress_and_requires_retained_data() {
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task_ready = Arc::clone(&ready);
        let (started_tx, started_rx) = mpsc::channel();
        let task: RefreshContestTask = Arc::new(move |reporter| {
            started_tx.send(thread::current().id()).unwrap();
            reporter.report(Event::ContestFetching {
                contest_id: "abc123",
            });
            reporter.report(Event::ContestFetched {
                contest_id: "abc123",
                problems: 2,
            });
            reporter.report(Event::ProblemFetching {
                index: "A",
                current: 1,
                total: 2,
            });
            reporter.report(Event::ProblemFetched {
                index: "A",
                samples: 3,
                external_zip: false,
            });
            task_ready.store(true, std::sync::atomic::Ordering::Release);
            Ok(())
        });
        let mut controller =
            RefreshContestController::new("abc123", task, prepared_check(Arc::clone(&ready)), None);

        assert!(controller.open(&app_with_problems(&[3])));
        assert_eq!(
            controller.modal().unwrap().state,
            RefreshContestModalState::Running
        );
        assert_ne!(
            started_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            thread::current().id()
        );
        wait_for_refresh_operation(&mut controller);

        assert!(controller.refresh_requested);
        assert_eq!(
            controller.modal().unwrap().progress,
            [
                ContestOperationProgress::ContestFetching {
                    contest_id: "abc123".to_string()
                },
                ContestOperationProgress::ContestFetched {
                    contest_id: "abc123".to_string(),
                    problems: 2
                },
                ContestOperationProgress::ProblemFetching {
                    index: "A".to_string(),
                    current: 1,
                    total: 2
                },
                ContestOperationProgress::ProblemFetched {
                    index: "A".to_string(),
                    samples: 3,
                    external_zip: false,
                },
            ]
        );

        let mut missing = RefreshContestController::new(
            "abc123",
            Arc::new(|_| Ok(())),
            Arc::new(|| Ok(false)),
            None,
        );
        missing.open(&app_with_problems(&[3]));
        wait_for_refresh_operation(&mut missing);
        assert!(!missing.refresh_requested);
        assert_eq!(
            missing.modal().unwrap().state,
            RefreshContestModalState::Failed
        );
        assert!(
            missing
                .modal()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("without retained prepared data")
        );
    }

    #[test]
    fn running_refresh_owns_all_keys_and_pointer_input() {
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task_ready = Arc::clone(&ready);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let task_release = Arc::clone(&release_rx);
        let task: RefreshContestTask = Arc::new(move |_| {
            started_tx.send(()).unwrap();
            task_release.lock().unwrap().recv().unwrap();
            task_ready.store(true, std::sync::atomic::Ordering::Release);
            Ok(())
        });
        let mut controller =
            RefreshContestController::new("abc123", task, prepared_check(ready), None);
        let mut app = app_with_problems(&[3, 3]);
        controller.open(&app);
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        app.select_problem(1);
        app.next_case();
        app.toggle_samples_pane();
        app.scroll_detail_down(5);
        let selected = app.selected_problem();
        let selected_case = app.selected_case();
        let detail_scroll = app.detail_scroll();
        let mut events = VecDeque::from(
            [
                KeyCode::Escape,
                KeyCode::Char('q'),
                KeyCode::Char('r'),
                KeyCode::Char('S'),
                KeyCode::Char('i'),
                KeyCode::Char('c'),
                KeyCode::Char('d'),
                KeyCode::Char('s'),
                KeyCode::Char(':'),
            ]
            .map(|code| TerminalEvent::Key(key(code, KeyEventKind::Press))),
        );
        events.push_back(TerminalEvent::Pointer(pointer(
            PointerKind::Down(PointerButton::Left),
            2,
            2,
        )));
        events.push_back(TerminalEvent::Pointer(pointer(
            PointerKind::Drag(PointerButton::Left),
            4,
            8,
        )));
        events.push_back(TerminalEvent::Pointer(pointer(
            PointerKind::ScrollDown,
            10,
            10,
        )));

        assert!(
            handle_refresh_frontend_events(&mut app, &mut events, &mut controller, None).unwrap()
        );
        assert!(controller.modal_is_running());
        assert!(!app.should_quit());
        assert!(!app.debug_enabled());
        assert!(app.samples_pane_enabled());
        assert_eq!(app.selected_problem(), selected);
        assert_eq!(app.selected_case(), selected_case);
        assert_eq!(app.detail_scroll(), detail_scroll);

        release_tx.send(()).unwrap();
        wait_for_refresh_operation(&mut controller);
        assert!(controller.refresh_requested);
    }

    #[test]
    fn refresh_resume_is_captured_after_prepare_not_when_the_action_starts() {
        let temp = tempfile::tempdir().unwrap();
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task_ready = Arc::clone(&ready);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let task_release = Arc::clone(&release_rx);
        let task: RefreshContestTask = Arc::new(move |_| {
            started_tx.send(()).unwrap();
            task_release.lock().unwrap().recv().unwrap();
            task_ready.store(true, std::sync::atomic::Ordering::Release);
            Ok(())
        });
        let mut controller =
            RefreshContestController::new("abc123", task, prepared_check(ready), None);
        let mut app = app();

        controller.open(&app);
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let python =
            crate::workspace::source_file_path(temp.path(), "A", Language::Python).unwrap();
        std::fs::write(&python, "print(1)\n").unwrap();
        app.source_changed(0, python, Language::Python);
        release_tx.send(()).unwrap();
        wait_for_refresh_operation(&mut controller);
        let resume = RefreshResumeState::capture(&app, temp.path());

        assert!(controller.refresh_requested);
        assert_eq!(resume.problem_index.as_deref(), Some("A"));
        assert_eq!(resume.source_file_name.as_deref(), Some("A.py"));
    }

    #[test]
    fn palette_refresh_suppresses_same_batch_quit_and_failed_refresh_retries_fresh() {
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task_attempts = Arc::clone(&attempts);
        let task: RefreshContestTask = Arc::new(move |reporter| {
            task_attempts.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            reporter.report(Event::ContestFetching {
                contest_id: "abc123",
            });
            Err(io::Error::other("network unavailable").into())
        });
        let mut controller =
            RefreshContestController::new("abc123", task, Arc::new(|| Ok(false)), None);
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "refresh".to_string();
        let mut app = app();
        let mut events = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Enter, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let context = workspace_context(root.path());
        let mut resolve = |_: &str| ContestSwitchResolution::rejected(None, "unused".to_string());
        let switch = ContestSwitchController::new(
            &context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        let source = OpenSourceController::new(&current, Language::Cpp);

        assert!(!contains_global_quit_event(
            &events, &app, &switch, None, &palette, &source, false,
        ));
        handle_refresh_frontend_events(&mut app, &mut events, &mut controller, Some(&mut palette))
            .unwrap();
        assert!(!app.should_quit());
        wait_for_refresh_operation(&mut controller);
        assert_eq!(attempts.load(std::sync::atomic::Ordering::Acquire), 1);
        assert_eq!(
            controller.modal().unwrap().state,
            RefreshContestModalState::Failed
        );
        assert_eq!(controller.modal().unwrap().progress.len(), 1);

        assert_eq!(
            controller.handle_key(key(KeyCode::Enter, KeyEventKind::Press), &app),
            RefreshContestKeyResult::Handled
        );
        assert!(controller.modal_is_running());
        assert!(controller.modal().unwrap().progress.is_empty());
        wait_for_refresh_operation(&mut controller);
        assert_eq!(attempts.load(std::sync::atomic::Ordering::Acquire), 2);

        let close_then_quit = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Escape, KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        assert!(contains_global_quit_event(
            &close_then_quit,
            &app,
            &switch,
            Some(RefreshContestModalState::Failed),
            &CommandPalette::default(),
            &source,
            false,
        ));
    }

    #[test]
    fn refresh_worker_panic_becomes_a_failed_modal() {
        let mut controller = RefreshContestController::new(
            "abc123",
            Arc::new(|_| panic!("injected refresh panic")),
            Arc::new(|| Ok(false)),
            None,
        );
        controller.open(&app_with_problems(&[3]));
        wait_for_refresh_operation(&mut controller);

        assert!(!controller.refresh_requested);
        assert_eq!(
            controller.modal().unwrap().state,
            RefreshContestModalState::Failed
        );
        assert!(
            controller
                .modal()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("panicked")
        );
    }

    #[test]
    fn dropping_frontend_operation_joins_its_worker() {
        let (worker_started_tx, worker_started_rx) = mpsc::channel();
        let (release_worker_tx, release_worker_rx) = mpsc::channel();
        let release_worker_rx = Arc::new(std::sync::Mutex::new(release_worker_rx));
        let task_release = Arc::clone(&release_worker_rx);
        let task: ContestSwitchTask = Arc::new(move |_, _| {
            worker_started_tx.send(()).unwrap();
            task_release.lock().unwrap().recv().unwrap();
            Ok(())
        });
        let mut operation = ContestOpenOperation::new(task);
        operation
            .start(ContestSwitchRequest {
                mutation: ContestSwitchMutation::Repair,
                contest_id: "abc470".to_string(),
                destination: PathBuf::from("abc470"),
            })
            .unwrap();
        worker_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();

        let (drop_started_tx, drop_started_rx) = mpsc::channel();
        let (drop_finished_tx, drop_finished_rx) = mpsc::channel();
        let drop_thread = thread::spawn(move || {
            drop_started_tx.send(()).unwrap();
            drop(operation);
            drop_finished_tx.send(()).unwrap();
        });
        drop_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();

        assert!(matches!(
            drop_finished_rx.recv_timeout(Duration::from_millis(50)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));

        release_worker_tx.send(()).unwrap();
        drop_finished_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        drop_thread.join().unwrap();
    }

    #[test]
    fn dropping_refresh_operation_joins_its_worker() {
        let (worker_started_tx, worker_started_rx) = mpsc::channel();
        let (release_worker_tx, release_worker_rx) = mpsc::channel();
        let release_worker_rx = Arc::new(std::sync::Mutex::new(release_worker_rx));
        let task_release = Arc::clone(&release_worker_rx);
        let task: RefreshContestTask = Arc::new(move |_| {
            worker_started_tx.send(()).unwrap();
            task_release.lock().unwrap().recv().unwrap();
            Ok(())
        });
        let mut operation = RefreshContestOperation::new(task);
        operation.start().unwrap();
        worker_started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();

        let (drop_finished_tx, drop_finished_rx) = mpsc::channel();
        let drop_thread = thread::spawn(move || {
            drop(operation);
            drop_finished_tx.send(()).unwrap();
        });
        assert!(matches!(
            drop_finished_rx.recv_timeout(Duration::from_millis(50)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));

        release_worker_tx.send(()).unwrap();
        drop_finished_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        drop_thread.join().unwrap();
    }

    #[test]
    fn modal_suppresses_global_shortcuts_and_queued_q_is_not_global_quit() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let mut resolve = |_: &str| ContestSwitchResolution::rejected(None, "invalid".to_string());
        let context = workspace_context(root.path());
        let mut controller = ContestSwitchController::new(
            &context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        let mut app = app();
        controller.handle_key(key(KeyCode::Char('c'), KeyEventKind::Press));

        for code in [KeyCode::Char('q'), KeyCode::Char('d'), KeyCode::Char('j')] {
            assert_ne!(
                controller.handle_key(key(code, KeyEventKind::Press)),
                ContestSwitchKeyResult::NotHandled
            );
        }
        assert!(!app.should_quit());
        assert!(!app.debug_enabled());
        assert_eq!(app.selected_case(), 0);
        assert_eq!(controller.modal().unwrap().contest_id, "qdj");

        let queued = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Char('c'), KeyEventKind::Press)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        let mut fresh_resolve =
            |_: &str| ContestSwitchResolution::rejected(None, "invalid".to_string());
        let fresh = ContestSwitchController::new(
            &context,
            &current,
            &mut fresh_resolve,
            successful_create_task(),
        );
        let source = OpenSourceController::new(Path::new("."), Language::Cpp);
        assert!(!contains_global_quit_event(
            &queued,
            &app,
            &fresh,
            None,
            &CommandPalette::default(),
            &source,
            false,
        ));

        // The modal consumes these keys before the existing application handler can mutate app.
        assert!(!handle_key(
            &mut app,
            KeyCode::Char('x'),
            KeyEventKind::Press
        ));
    }

    #[test]
    fn frontend_preferences_survive_fresh_contest_state() {
        let mut first = app_with_problems(&[3]);
        first.toggle_debug();
        first.toggle_samples_pane();
        first.toggle_problem_status_mode();
        first.next_case();
        let mut preferences = FrontendPreferences::default();
        preferences.capture(&first);

        let mut next = app_with_problems(&[1]);
        preferences.apply(&mut next);

        assert!(next.debug_enabled());
        assert!(next.samples_pane_enabled());
        assert_eq!(
            next.problem_status_mode(),
            app::ProblemStatusMode::Submissions
        );
        assert_eq!(next.selected_case(), 0);
        assert_eq!(next.contest_id(), "abc123");
    }

    #[test]
    fn refresh_resume_restores_problem_identity_and_canonical_existing_source_only() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "abc123".to_string(),
            problems: ["A", "D"]
                .into_iter()
                .map(|index| Problem {
                    index: index.to_string(),
                    title: format!("Problem {index}"),
                    task_id: format!("abc123_{}", index.to_ascii_lowercase()),
                    url: format!("https://example.invalid/{index}"),
                    sample_count: 1,
                })
                .collect(),
        };
        let python =
            crate::workspace::source_file_path(temp.path(), "D", Language::Python).unwrap();
        std::fs::write(&python, "print(1)\n").unwrap();
        let mut old = WatchApp::new(&contest, vec![1, 1]).unwrap();
        old.source_changed(1, python.clone(), Language::Python);
        let request = old.queue_run(1).unwrap();
        old.run_started(1, request.run_id);
        old.next_case();
        let resume = RefreshResumeState::capture(&old, temp.path());

        let mut fresh = WatchApp::new(&contest, vec![1, 1]).unwrap();
        resume.apply(&mut fresh, temp.path());

        assert_eq!(fresh.current_problem().unwrap().index, "D");
        let source = fresh.current_problem().unwrap().source.as_ref().unwrap();
        assert_eq!(source.path(), python);
        assert_eq!(source.language(), Language::Python);
        assert_eq!(fresh.selected_case(), 0);
        assert_eq!(
            fresh.current_problem().unwrap().run.phase,
            app::RunPhase::Idle
        );
        assert_eq!(
            fresh.current_problem().unwrap().stress.phase,
            app::StressPhase::Idle
        );
        assert_eq!(fresh.current_problem().unwrap().run.id, None);
    }

    #[test]
    fn refresh_resume_restores_a_valid_alternate_selection_and_never_falls_back() {
        let temp = tempfile::tempdir().unwrap();
        let contest = contest_with_problems(&[1, 1, 1, 1]);
        std::fs::write(temp.path().join("D.py"), "print(1)\n").unwrap();
        std::fs::write(temp.path().join("D.retry.py"), "print(2)\n").unwrap();
        let mut old = WatchApp::new(&contest, vec![1; 4]).unwrap();
        let name = crate::source_name::SourceName::fixture(&["A", "B", "C", "D"], "D.retry.py");
        let selected = SourceState::new(temp.path().join("D.retry.py"), name).unwrap();
        assert!(old.source_saved(3, selected.clone()));
        let resume = RefreshResumeState::capture(&old, temp.path());
        assert_eq!(resume.source_file_name.as_deref(), Some("D.retry.py"));

        // Still a source of the same problem under the refreshed labels: restored.
        let mut fresh = WatchApp::new(&contest, vec![1; 4]).unwrap();
        resume.apply(&mut fresh, temp.path());
        assert_eq!(
            fresh.current_problem().unwrap().source.as_ref(),
            Some(&selected)
        );
        assert_eq!(fresh.current_problem().unwrap().run.id, None);

        // The refreshed labels read the name differently: not restored, no fallback.
        let mut relabeled = contest_with_problems(&[1, 1, 1, 1]);
        relabeled.problems[2].index = "D.retry".into();
        let mut other_labels = WatchApp::new(&relabeled, vec![1; 4]).unwrap();
        resume.apply(&mut other_labels, temp.path());
        assert_eq!(other_labels.current_problem().unwrap().index, "D");
        assert!(other_labels.current_problem().unwrap().source.is_none());

        // Deleted since: not restored, and D.py is not selected instead.
        std::fs::remove_file(temp.path().join("D.retry.py")).unwrap();
        let mut deleted = WatchApp::new(&contest, vec![1; 4]).unwrap();
        resume.apply(&mut deleted, temp.path());
        assert_eq!(deleted.current_problem().unwrap().index, "D");
        assert!(deleted.current_problem().unwrap().source.is_none());

        // Replaced by a directory: not a runnable alternate, not restored.
        std::fs::create_dir(temp.path().join("D.retry.py")).unwrap();
        let mut directory = WatchApp::new(&contest, vec![1; 4]).unwrap();
        resume.apply(&mut directory, temp.path());
        assert!(directory.current_problem().unwrap().source.is_none());
    }

    /// A.py runs Stress (started from A.py) while A.cpp is opened afterwards.
    fn python_stress_with_cpp_selected() -> (WatchApp, RunRequest) {
        let mut app = app_with_problems(&[1]);
        assert!(app.select_source(0, PathBuf::from("A.py"), Language::Python));
        let stress = app.queue_stress(0, 1).unwrap();
        assert!(app.run_started(0, stress.run_id));
        assert!(app.stress_event(
            0,
            stress.run_id,
            message::StressEvent::Started {
                base_seed: 1,
                case_limit: None,
            }
        ));
        assert!(app.select_source(0, PathBuf::from("A.cpp"), Language::Cpp));
        (app, stress)
    }

    fn remove(app: &mut WatchApp, file: &str) -> Vec<RunWorkerCommand> {
        let (tx, rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();
        tx.send(Message::SourceRemoved {
            problem: 0,
            path: PathBuf::from(file),
            name: crate::source_name::SourceName::fixture(&["A"], file),
        })
        .unwrap();
        handle_messages(app, &rx, &run_tx).unwrap();
        run_rx.try_iter().collect()
    }

    #[test]
    fn removal_commands_follow_the_removed_source_not_the_problem() {
        // Selected A.cpp removed while A.py runs Stress: the selection retires, A.py runs on.
        let (mut app, stress) = python_stress_with_cpp_selected();
        let commands = remove(&mut app, "A.cpp");
        assert!(
            matches!(
                commands.as_slice(),
                [RunWorkerCommand::SourceRemoved { source, retired_before: Some(_), .. }]
                    if source.file_name() == "A.cpp"
            ),
            "{commands:?}"
        );
        assert!(app.current_problem().unwrap().source.is_none());
        assert_eq!(app.active_stress_identity(), Some((0, stress.run_id)));

        // Running A.py removed while A.cpp is selected: only that Stress is cancelled.
        let (mut app, stress) = python_stress_with_cpp_selected();
        let commands = remove(&mut app, "A.py");
        assert!(matches!(commands.as_slice(),
            [RunWorkerCommand::SourceRemoved { target, source, retired_before: None }]
                if target == &stress.target && source == &stress.source));
        assert!(stress.source_lifetime.is_retired());
        assert_eq!(
            app.current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .path(),
            Path::new("A.cpp")
        );
        assert_eq!(app.active_stress_identity(), None);

        // Selected and running both A.py: both stop.
        let mut app = app_with_problems(&[1]);
        assert!(app.select_source(0, PathBuf::from("A.py"), Language::Python));
        let stress = app.queue_stress(0, 1).unwrap();
        assert!(app.run_started(0, stress.run_id));
        let commands = remove(&mut app, "A.py");
        assert!(
            matches!(
                commands.as_slice(),
                [RunWorkerCommand::SourceRemoved { source, retired_before: Some(_), .. }]
                    if source == &stress.source
            ),
            "{commands:?}"
        );
        assert!(app.current_problem().unwrap().source.is_none());

        // An unrelated deletion still reaches the worker, without touching the running Stress.
        let (mut app, stress) = python_stress_with_cpp_selected();
        assert!(matches!(remove(&mut app, "A.retry.cpp").as_slice(),
            [RunWorkerCommand::SourceRemoved { source, retired_before: None, .. }]
                if source.file_name() == "A.retry.cpp"));
        assert!(!stress.source_lifetime.is_retired());
        assert_eq!(app.active_stress_identity(), Some((0, stress.run_id)));
        assert!(app.current_problem().unwrap().source.is_some());
    }

    #[test]
    fn saving_removing_and_resaving_alternate_sources_through_messages() {
        let mut app = app_with_problems(&[1, 1]);
        let labels = ["A", "B"];
        let name = |file| crate::source_name::SourceName::fixture(&labels, file);
        let (tx, rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();

        tx.send(Message::SourceChanged {
            problem: 1,
            path: PathBuf::from("B.cpp"),
            name: name("B.cpp"),
        })
        .unwrap();
        tx.send(Message::SourceChanged {
            problem: 1,
            path: PathBuf::from("B.2.cpp"),
            name: name("B.2.cpp"),
        })
        .unwrap();
        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());
        let requests = received_runs(&run_rx);
        assert_eq!(
            requests
                .iter()
                .map(|request| request.source.file_name())
                .collect::<Vec<_>>(),
            ["B.cpp", "B.2.cpp"]
        );
        assert!(requests[1].run_id > requests[0].run_id);
        let selected = app.current_problem().unwrap().source.clone().unwrap();
        assert_eq!(selected.name().file_name(), "B.2.cpp");

        // A message whose path and name disagree is not a source.
        tx.send(Message::SourceChanged {
            problem: 1,
            path: PathBuf::from("B.cpp"),
            name: name("B.retry.cpp"),
        })
        .unwrap();
        // Removing a non-selected source retires its request and keeps the selection.
        tx.send(Message::SourceRemoved {
            problem: 1,
            path: PathBuf::from("B.cpp"),
            name: name("B.cpp"),
        })
        .unwrap();
        handle_messages(&mut app, &rx, &run_tx).unwrap();
        assert!(matches!(run_rx.try_recv().unwrap(),
            RunWorkerCommand::SourceRemoved { source, retired_before: None, .. }
                if source.file_name() == "B.cpp"));
        assert!(requests[0].source_lifetime.is_retired());
        assert!(!requests[1].source_lifetime.is_retired());
        assert_eq!(
            app.current_problem().unwrap().source.as_ref(),
            Some(&selected)
        );

        // Removing the selected source retires its User Input runs and runs nothing else.
        tx.send(Message::SourceRemoved {
            problem: 1,
            path: PathBuf::from("B.2.cpp"),
            name: name("B.2.cpp"),
        })
        .unwrap();
        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());
        assert!(matches!(
            run_rx.try_iter().collect::<Vec<_>>().as_slice(),
            [RunWorkerCommand::SourceRemoved { .. }]
        ));
        assert!(app.current_problem().unwrap().source.is_none());

        // A save of another source selects and runs it.
        tx.send(Message::SourceChanged {
            problem: 1,
            path: PathBuf::from("B.retry.py"),
            name: name("B.retry.py"),
        })
        .unwrap();
        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());
        let request = received_run(&run_rx);
        assert_eq!(request.source.file_name(), "B.retry.py");
        assert_eq!(request.language(), Language::Python);
    }

    #[test]
    fn refresh_resume_keeps_selection_when_source_is_missing_and_falls_back_if_problem_is_removed()
    {
        let temp = tempfile::tempdir().unwrap();
        let old_contest = contest_with_problems(&[0, 0, 0, 0]);
        let python =
            crate::workspace::source_file_path(temp.path(), "D", Language::Python).unwrap();
        std::fs::write(&python, "print(1)\n").unwrap();
        let mut old = WatchApp::new(&old_contest, vec![0, 0, 0, 0]).unwrap();
        old.source_changed(3, python.clone(), Language::Python);
        let resume = RefreshResumeState::capture(&old, temp.path());
        std::fs::remove_file(&python).unwrap();

        let mut same_problems = WatchApp::new(&old_contest, vec![0, 0, 0, 0]).unwrap();
        resume.apply(&mut same_problems, temp.path());
        assert_eq!(same_problems.current_problem().unwrap().index, "D");
        assert!(same_problems.current_problem().unwrap().source.is_none());

        let new_contest = contest_with_problems(&[0, 0, 0]);
        let mut removed = WatchApp::new(&new_contest, vec![0, 0, 0]).unwrap();
        resume.apply(&mut removed, temp.path());
        assert_eq!(removed.current_problem().unwrap().index, "A");
        assert!(removed.current_problem().unwrap().source.is_none());
    }

    #[test]
    fn refresh_resume_is_one_shot_and_does_not_change_switch_preferences() {
        let temp = tempfile::tempdir().unwrap();
        let mut old = app_with_problems(&[0, 0]);
        old.select_problem(1);
        old.source_changed(1, PathBuf::from("noncanonical/B.py"), Language::Python);
        old.toggle_debug();
        old.toggle_samples_pane();
        let resume = RefreshResumeState::capture(&old, temp.path());
        assert_eq!(resume.problem_index.as_deref(), Some("B"));
        assert_eq!(resume.source_file_name, None);
        let mut preferences = FrontendPreferences::default();
        preferences.capture(&old);

        let mut switched = app_with_problems(&[0, 0]);
        preferences.apply(&mut switched);

        assert_eq!(switched.current_problem().unwrap().index, "A");
        assert!(switched.current_problem().unwrap().source.is_none());
        assert!(switched.debug_enabled());
        assert!(switched.samples_pane_enabled());
    }

    #[test]
    fn old_session_messages_cannot_modify_a_new_session_app() {
        let mut old_app = app_with_problems(&[1]);
        let mut new_app = app_with_problems(&[1]);
        let (old_tx, old_rx) = mpsc::channel();
        let (_new_tx, new_rx) = mpsc::channel();
        let (run_tx, _run_rx) = mpsc::channel();
        old_tx
            .send(Message::SourceChanged {
                problem: 0,
                path: PathBuf::from("old-session").join("A.py"),
                name: crate::source_name::SourceName::primary_fixture("A", Language::Python),
            })
            .unwrap();

        assert!(!handle_messages(&mut new_app, &new_rx, &run_tx).unwrap());
        assert!(new_app.current_problem().unwrap().source.is_none());
        assert!(handle_messages(&mut old_app, &old_rx, &run_tx).unwrap());
        assert_eq!(
            old_app
                .current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .path(),
            PathBuf::from("old-session").join("A.py")
        );
    }

    #[test]
    fn run_targets_distinguish_contests_with_the_same_problem_label_and_position() {
        let mut contest = Contest {
            contest_id: "abc123".into(),
            problems: vec![crate::model::Problem {
                index: "A".into(),
                title: "A".into(),
                task_id: "shared_task".into(),
                url: "https://atcoder.jp/contests/abc123/tasks/shared_task".into(),
                sample_count: 0,
            }],
        };
        let mut first_app = WatchApp::new(&contest, vec![0]).unwrap();
        contest.contest_id = "abc456".into();
        contest.problems[0].url = "https://atcoder.jp/contests/abc456/tasks/shared_task".into();
        let mut second_app = WatchApp::new(&contest, vec![0]).unwrap();
        for app in [&mut first_app, &mut second_app] {
            assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        }
        let first = first_app.queue_run(0).unwrap();
        let second = second_app.queue_run(0).unwrap();
        assert_eq!(first.run_id, second.run_id);
        assert_eq!(first.target.task_id, second.target.task_id);
        assert_ne!(first.target, second.target);
        assert_eq!(first_app.problem_for_run_target(&first.target), Some(0));
        assert_eq!(second_app.problem_for_run_target(&second.target), Some(0));
        assert_eq!(first_app.problem_for_run_target(&second.target), None);
        assert_eq!(second_app.problem_for_run_target(&first.target), None);
    }

    #[test]
    fn old_session_run_messages_with_the_current_run_id_are_ignored() {
        let mut old_app = app_with_problems(&[1]);
        let mut current_app = app_with_problems(&[1]);
        for app in [&mut old_app, &mut current_app] {
            assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        }
        let old = old_app.queue_run(0).unwrap();
        let current = current_app.queue_run(0).unwrap();
        assert_eq!(old.run_id, current.run_id);
        assert_eq!(
            old.target.scope.contest_id(),
            current.target.scope.contest_id()
        );
        assert_eq!(old.target.task_id, current.target.task_id);
        assert_ne!(old.target.scope, current.target.scope);
        let run_id = current.run_id;
        let (tx, rx) = mpsc::channel();
        let (run_tx, _run_rx) = mpsc::channel();

        tx.send(Message::RunStarted {
            run_id,
            target: current.target.clone(),
        })
        .unwrap();
        assert!(handle_messages(&mut current_app, &rx, &run_tx).unwrap());
        for message in [
            Message::RunRequeued {
                run_id,
                target: old.target.clone(),
            },
            Message::RunEvent {
                run_id,
                target: old.target.clone(),
                event: message::TestEvent::TestRunStarted { total_cases: 99 },
            },
            Message::RunFailed {
                run_id,
                target: old.target,
                error: "stale failure".into(),
            },
        ] {
            tx.send(message).unwrap();
        }
        assert!(!handle_messages(&mut current_app, &rx, &run_tx).unwrap());
        let run = &current_app.current_problem().unwrap().run;
        assert_eq!(run.id, Some(run_id));
        assert_eq!(run.phase, app::RunPhase::Running);
        assert_eq!(run.total_cases, 1);
        assert!(run.error.is_none());

        tx.send(Message::RunEvent {
            run_id,
            target: current.target,
            event: message::TestEvent::TestRunStarted { total_cases: 1 },
        })
        .unwrap();
        assert!(handle_messages(&mut current_app, &rx, &run_tx).unwrap());
    }

    #[test]
    fn press_and_repeat_are_handled_but_release_is_ignored() {
        let mut app = app();

        handle_key(&mut app, KeyCode::Char('j'), KeyEventKind::Press);
        assert_eq!(app.selected_case(), 1);

        handle_key(&mut app, KeyCode::Down, KeyEventKind::Repeat);
        assert_eq!(app.selected_case(), 2);

        handle_key(&mut app, KeyCode::Char('q'), KeyEventKind::Release);
        assert!(!app.should_quit());
        handle_key(&mut app, KeyCode::Char('q'), KeyEventKind::Press);
        assert!(app.should_quit());
    }

    #[test]
    fn queued_quit_is_processed_before_later_events_without_intermediate_draws() {
        let mut app = app();
        let events = RefCell::new(VecDeque::from([
            TerminalEvent::Ignored,
            resize(80, 24),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
            TerminalEvent::Pointer(pointer(PointerKind::ScrollDown, 5, 5)),
        ]));
        let poll_waits = RefCell::new(Vec::new());

        let queued = read_terminal_events_with(
            TERMINAL_POLL_INTERVAL,
            |wait| {
                poll_waits.borrow_mut().push(wait);
                Ok(!events.borrow().is_empty())
            },
            || {
                events
                    .borrow_mut()
                    .pop_front()
                    .ok_or_else(|| io::Error::other("test event queue is empty"))
            },
        )
        .unwrap();

        assert!(contains_quit_event(&queued));
        app.quit();
        assert!(app.should_quit());
        assert_eq!(app.selected_case(), 0);
        assert_eq!(events.borrow().len(), 1);
        assert_eq!(
            poll_waits.into_inner(),
            [TERMINAL_POLL_INTERVAL, Duration::ZERO, Duration::ZERO,]
        );
    }

    #[test]
    fn ignored_events_preserve_the_raw_event_batch_cap_before_quit() {
        let quit = TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press));
        let mut source = vec![TerminalEvent::Ignored; MAX_TERMINAL_EVENTS_PER_TICK];
        source.push(quit.clone());
        let events = RefCell::new(VecDeque::from(source));

        let queued = read_terminal_events_with(
            Duration::ZERO,
            |_| Ok(!events.borrow().is_empty()),
            || {
                events
                    .borrow_mut()
                    .pop_front()
                    .ok_or_else(|| io::Error::other("test event queue is empty"))
            },
        )
        .unwrap();

        assert_eq!(queued.len(), MAX_TERMINAL_EVENTS_PER_TICK);
        assert!(queued.iter().all(|event| *event == TerminalEvent::Ignored));
        assert!(!contains_quit_event(&queued));
        assert_eq!(events.borrow().len(), 1);
        assert_eq!(events.borrow().front(), Some(&quit));
    }

    #[test]
    fn leading_resizes_only_coalesce_across_contiguous_raw_events() {
        let mut events = VecDeque::from([
            resize(80, 24),
            resize(120, 40),
            TerminalEvent::Ignored,
            resize(160, 50),
            TerminalEvent::Key(key(KeyCode::Char('j'), KeyEventKind::Press)),
        ]);

        assert!(take_leading_resizes(&mut events));
        assert_eq!(
            events,
            VecDeque::from([
                TerminalEvent::Ignored,
                resize(160, 50),
                TerminalEvent::Key(key(KeyCode::Char('j'), KeyEventKind::Press)),
            ])
        );
    }

    #[test]
    fn quit_priority_requires_lowercase_press_but_ignores_modifiers() {
        let modified_q = TerminalEvent::Key(KeyEvent {
            code: KeyCode::Char('q'),
            kind: KeyEventKind::Press,
            modifiers: terminal::Modifiers {
                control: true,
                alt: true,
                ..terminal::Modifiers::default()
            },
        });

        assert!(is_quit_event(&modified_q));
        assert!(!is_quit_event(&TerminalEvent::Key(key(
            KeyCode::Char('Q'),
            KeyEventKind::Press,
        ))));
        assert!(!is_quit_event(&TerminalEvent::Key(key(
            KeyCode::Char('q'),
            KeyEventKind::Repeat,
        ))));
        assert!(!is_quit_event(&TerminalEvent::Key(key(
            KeyCode::Char('q'),
            KeyEventKind::Release,
        ))));
    }

    #[test]
    fn mouse_after_resize_waits_for_new_render_info() {
        let mut app = app();
        let (run_tx, _run_rx) = mpsc::channel();

        let old_info = view::RenderInfo {
            max_detail_scroll: Some(20),
            samples_area: Some(ratatui::layout::Rect::new(0, 0, 20, 10)),
            detail_area: ratatui::layout::Rect::new(20, 0, 40, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        let mut events = VecDeque::from([
            resize(100, 40),
            TerminalEvent::Pointer(pointer(PointerKind::ScrollDown, 5, 5)),
        ]);

        assert!(handle_terminal_events(&mut app, &old_info, &mut events, &run_tx,).unwrap());

        assert_eq!(app.selected_case(), 0);
        assert_eq!(events.len(), 1);

        let new_info = view::RenderInfo {
            max_detail_scroll: Some(20),
            samples_area: None,
            detail_area: ratatui::layout::Rect::new(0, 0, 100, 40),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        assert!(handle_terminal_events(&mut app, &new_info, &mut events, &run_tx,).unwrap());

        assert_eq!(app.selected_case(), 0);
        assert_eq!(app.detail_scroll(), 3);
    }

    #[test]
    fn repeat_does_not_toggle_debug_repeatedly() {
        let mut app = app();

        handle_key(&mut app, KeyCode::Char('d'), KeyEventKind::Press);
        assert!(app.debug_enabled());
        handle_key(&mut app, KeyCode::Char('d'), KeyEventKind::Repeat);
        assert!(app.debug_enabled());
    }

    #[test]
    fn up_and_k_move_to_the_previous_case() {
        let mut app = app();

        handle_key(&mut app, KeyCode::Up, KeyEventKind::Press);
        assert_eq!(app.selected_case(), 2);
        handle_key(&mut app, KeyCode::Char('k'), KeyEventKind::Press);
        assert_eq!(app.selected_case(), 1);
    }

    #[test]
    fn unknown_and_no_op_navigation_keys_are_not_dirty() {
        let mut app = app_with_problems(&[1]);

        assert!(!handle_key(
            &mut app,
            KeyCode::Char('x'),
            KeyEventKind::Press
        ));
        assert!(!handle_key(&mut app, KeyCode::Right, KeyEventKind::Press));
        assert!(!handle_key(&mut app, KeyCode::Down, KeyEventKind::Press));
    }

    #[test]
    fn source_messages_update_state_and_multiple_messages_use_the_latest_source() {
        let mut app = app_with_problems(&[3, 2]);
        app.previous_case();
        let (tx, rx) = mpsc::channel();
        tx.send(Message::SourceChanged {
            problem: 0,
            path: PathBuf::from("A.cpp"),
            name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
        })
        .unwrap();
        tx.send(Message::SourceChanged {
            problem: 1,
            path: PathBuf::from("B.cpp"),
            name: crate::source_name::SourceName::primary_fixture("B", Language::Cpp),
        })
        .unwrap();
        tx.send(Message::SourceChanged {
            problem: 1,
            path: PathBuf::from("B.py"),
            name: crate::source_name::SourceName::primary_fixture("B", Language::Python),
        })
        .unwrap();

        let (run_tx, _run_rx) = mpsc::channel();

        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());

        let problem = app.current_problem().unwrap();
        assert_eq!(problem.index, "B");
        assert_eq!(app.selected_case(), 0);
        let source = problem.source.as_ref().unwrap();
        assert_eq!(source.path(), Path::new("B.py"));
        assert_eq!(source.language(), Language::Python);
    }

    #[test]
    fn message_drain_is_bounded_to_keep_input_responsive() {
        let mut app = app();

        let (tx, rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();

        // 最初の1tickで処理できる上限いっぱいまでC++の変更を積む
        for _ in 0..MAX_MESSAGES_PER_TICK {
            tx.send(Message::SourceChanged {
                problem: 0,
                path: PathBuf::from("A.cpp"),
                name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
            })
            .unwrap();
        }

        // 257件目。これは最初のhandle_messagesでは処理されないはず
        tx.send(Message::SourceChanged {
            problem: 0,
            path: PathBuf::from("A.py"),
            name: crate::source_name::SourceName::primary_fixture("A", Language::Python),
        })
        .unwrap();

        // 1tick目
        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());

        assert_eq!(
            app.current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .language(),
            Language::Cpp
        );

        // 256件だけRunRequestが作られている
        let first_requests = received_runs(&run_rx);

        assert_eq!(first_requests.len(), MAX_MESSAGES_PER_TICK);
        assert_eq!(first_requests[0].run_id, 1);
        assert_eq!(
            first_requests.last().unwrap().run_id,
            MAX_MESSAGES_PER_TICK as u64
        );

        // 2tick目で残っていたA.pyを処理
        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());

        assert_eq!(
            app.current_problem()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .language(),
            Language::Python
        );

        let second_requests = received_runs(&run_rx);

        assert_eq!(second_requests.len(), 1);
        assert_eq!(second_requests[0].run_id, MAX_MESSAGES_PER_TICK as u64 + 1);
        assert_eq!(second_requests[0].target, app.run_target(0));
        assert_eq!(second_requests[0].language(), Language::Python);
    }

    #[test]
    fn watcher_failure_and_disconnected_channel_are_errors() {
        let mut app = app();

        let (tx, rx) = mpsc::channel();
        let (run_tx, _run_rx) = mpsc::channel();

        tx.send(Message::WatcherFailed(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "watch failed",
        )))
        .unwrap();

        let error = handle_messages(&mut app, &rx, &run_tx).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(error.to_string(), "watch failed");

        let (tx, rx) = mpsc::channel();
        tx.send(Message::WorkerFailed(io::Error::other("worker panicked")))
            .unwrap();
        let (run_tx, _run_rx) = mpsc::channel();

        let error = handle_messages(&mut app, &rx, &run_tx).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(error.to_string(), "worker panicked");

        // background側の全Senderが消えた場合
        let (tx, rx) = mpsc::channel::<Message>();
        drop(tx);

        let (run_tx, _run_rx) = mpsc::channel();

        let error = handle_messages(&mut app, &rx, &run_tx).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(error.to_string(), "background message channel disconnected");
    }

    #[test]
    fn detail_analysis_results_update_layout_and_disconnection_is_an_error() {
        let raw = "line\n".repeat(3_000);
        let segments = [raw.as_str()];
        let document = detail::DetailDocument::from_borrowed_segments(&segments);
        let mut layout = detail_layout::DetailLayout::default();
        let initial = layout.viewport(&document, 5, 80, 20, 0);
        assert_eq!(initial.max_scroll, None);
        layout.complete_structure_for_test(&document);
        layout.stage_analysis_command(&document);
        let Some(detail_layout::DetailAnalysisCommand::Count(request)) =
            layout.take_analysis_command()
        else {
            panic!("large detail must request background counting");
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
        let result = detail_layout::DetailAnalysisResult::Count(detail_layout::DetailCountResult {
            identity: request.identity,
            exact_layout_index: count.exact_layout_index,
            anchor: request.anchor,
            anchor_visual_row: count.anchor_visual_row,
            anchor_row_raw_start: count.anchor_row_raw_start,
        });
        let (tx, rx) = mpsc::channel();
        for _ in 0..=MAX_DETAIL_ANALYSIS_RESULTS_PER_TICK {
            tx.send(result.clone()).unwrap();
        }

        assert!(handle_detail_analysis_results(&mut layout, 5, &rx).unwrap());
        assert!(rx.try_recv().is_ok(), "result draining must stay bounded");
        assert_eq!(
            layout.viewport(&document, 5, 80, 20, 0).max_scroll,
            Some(2_981)
        );

        drop(tx);
        let error = handle_detail_analysis_results(&mut layout, 5, &rx).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(
            error.to_string(),
            "detail analysis worker result channel disconnected"
        );
    }

    #[test]
    fn detail_scroll_reconciliation_crosses_layout_app_boundary_once() {
        let raw = "a".repeat(100);
        let segments = [raw.as_str()];
        let document = detail::DetailDocument::from_borrowed_segments(&segments);
        let mut layout = detail_layout::DetailLayout::default();

        layout.viewport(&document, 1, 6, 2, 5);
        let anchored = layout.viewport(&document, 1, 11, 2, 5);
        let mut app = app_with_problems(&[1]);
        app.scroll_detail_down(5);

        assert!(apply_detail_scroll_reconciliation(&mut app, &mut layout));
        assert_eq!(app.detail_scroll(), anchored.effective_scroll);
        assert!(!apply_detail_scroll_reconciliation(&mut app, &mut layout));
    }

    #[test]
    fn mouse_scroll_cancels_pending_width_reconciliation_without_snap_back() {
        let raw = "long normal detail line\n".repeat(4_000);
        let segments = [raw.as_str()];
        let document = detail::DetailDocument::from_borrowed_segments(&segments);
        let mut layout = detail_layout::DetailLayout::default();

        layout.viewport(&document, 2, 100, 20, 0);
        layout.complete_structure_for_test(&document);
        layout.stage_analysis_command(&document);
        let Some(detail_layout::DetailAnalysisCommand::Count(initial_request)) =
            layout.take_analysis_command()
        else {
            panic!("completed lazy detail must stage its initial count");
        };
        let mut never_cancel = || false;
        let initial = initial_request
            .structure
            .count_chunks(
                &initial_request.snapshot,
                initial_request.identity.layout_width,
                initial_request.anchor,
                &mut never_cancel,
            )
            .unwrap();
        assert!(layout.apply_count_result(detail_layout::DetailCountResult {
            identity: initial_request.identity,
            exact_layout_index: initial.exact_layout_index,
            anchor: initial_request.anchor,
            anchor_visual_row: initial.anchor_visual_row,
            anchor_row_raw_start: initial.anchor_row_raw_start,
        }));

        let baseline_scroll = 500;
        layout.viewport(&document, 2, 100, 20, baseline_scroll);
        layout.viewport(&document, 2, 70, 20, baseline_scroll);
        layout.stage_analysis_command(&document);
        let Some(detail_layout::DetailAnalysisCommand::Count(anchored_request)) =
            layout.take_analysis_command()
        else {
            panic!("width transition must stage an anchored count");
        };
        assert!(anchored_request.anchor.is_some());
        let delayed = anchored_request
            .structure
            .count_chunks(
                &anchored_request.snapshot,
                anchored_request.identity.layout_width,
                anchored_request.anchor,
                &mut never_cancel,
            )
            .unwrap();

        let mut app = app_with_problems(&[1]);
        app.scroll_detail_down(baseline_scroll);
        let info = view::RenderInfo {
            max_detail_scroll: None,
            samples_area: None,
            detail_area: ratatui::layout::Rect::new(0, 0, 70, 20),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };
        assert!(super::handle_pointer_event(
            &mut app,
            &mut layout,
            &mut DetailScrollbarDragState::default(),
            pointer(PointerKind::ScrollDown, 30, 5),
            &info,
        ));
        let user_scroll = baseline_scroll + DETAIL_SCROLL_LINES;
        assert_eq!(app.detail_scroll(), user_scroll);

        layout.viewport(&document, 2, 70, 20, app.detail_scroll());
        assert!(layout.apply_count_result(detail_layout::DetailCountResult {
            identity: anchored_request.identity,
            exact_layout_index: delayed.exact_layout_index,
            anchor: anchored_request.anchor,
            anchor_visual_row: delayed.anchor_visual_row,
            anchor_row_raw_start: delayed.anchor_row_raw_start,
        }));
        assert!(!apply_detail_scroll_reconciliation(&mut app, &mut layout));
        assert_eq!(app.detail_scroll(), user_scroll);
    }

    #[test]
    fn stale_structure_result_is_rejected_before_layout_prepares_the_new_document() {
        let raw = "line\n".repeat(100_000);
        let segments = [raw.as_str()];
        let document = detail::DetailDocument::from_borrowed_segments(&segments);
        let mut layout = detail_layout::DetailLayout::default();
        layout.viewport(&document, 5, 80, 20, 0);
        layout.stage_analysis_command(&document);
        let Some(detail_layout::DetailAnalysisCommand::BuildStructure(request)) =
            layout.take_analysis_command()
        else {
            panic!("large detail must request background structure discovery");
        };
        let structure =
            detail_layout::build_document_structure_cancellable(&request.snapshot, || false)
                .unwrap();
        let result = detail_layout::DetailAnalysisResult::StructureReady(
            detail_layout::DetailStructureResult {
                identity: request.identity,
                structure,
            },
        );
        let (tx, rx) = mpsc::channel();
        tx.send(result).unwrap();

        assert!(!handle_detail_analysis_results(&mut layout, 6, &rx).unwrap());
        assert_eq!(layout.viewport(&document, 5, 80, 20, 0).max_scroll, None);
    }

    #[test]
    fn key_and_source_message_processing_coexist() {
        let mut app = app_with_problems(&[3, 2]);

        let (tx, rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();
        assert!(
            handle_key_event(&mut app, key(KeyCode::Down, KeyEventKind::Press), &run_tx,).unwrap()
        );
        assert_eq!(app.selected_case(), 1);

        tx.send(Message::SourceChanged {
            problem: 1,
            path: PathBuf::from("B.py"),
            name: crate::source_name::SourceName::primary_fixture("B", Language::Python),
        })
        .unwrap();

        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());

        assert_eq!(app.current_problem().unwrap().index, "B");
        assert_eq!(app.selected_case(), 0);

        // source変更からworkerへのRunRequestも作られている
        let request = received_run(&run_rx);

        assert_eq!(request.run_id, 1);
        assert_eq!(request.target, app.run_target(1));
        assert_eq!(request.language(), Language::Python);
        assert!(!request.debug);

        // Message処理後もkeyboard操作できる
        assert!(
            handle_key_event(&mut app, key(KeyCode::Down, KeyEventKind::Press), &run_tx,).unwrap()
        );
        assert_eq!(app.selected_case(), 1);
    }

    #[test]
    fn compiler_diagnostics_follow_tui_test_and_watch_attempts() {
        let mut app = app_with_problems(&[1]);
        let source = PathBuf::from("A.cpp");
        assert!(app.select_source(0, source.clone(), Language::Cpp));
        let (tx, rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();

        assert!(queue_problem_run(&mut app, 0, &run_tx).unwrap());
        let first = received_run(&run_rx);
        tx.send(Message::RunStarted {
            run_id: first.run_id,
            target: app.run_target(0),
        })
        .unwrap();
        let mut reporter =
            reporter::ChannelReporter::new(first.run_id, first.target.clone(), tx.clone());
        let diagnostics = "  A.cpp:2: warning: comparison [-Wsign-compare]\r\n  ^\r\n\r\n";
        reporter.report(Event::CompileDiagnostics {
            problem_index: "A",
            stderr: diagnostics,
        });
        reporter.report(Event::TestRunStarted {
            problem_index: "A",
            total_cases: 1,
        });
        reporter.report(Event::TestCaseAccepted {
            number: 1,
            elapsed: Duration::ZERO,
        });
        reporter.report(Event::TestCaseStderr {
            number: 1,
            stderr: "runtime stderr\n",
        });
        reporter.report(Event::TestRunFinished {
            problem_index: "A",
            accepted: 1,
            total_cases: 1,
        });
        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());

        let document = detail::DetailDocument::from_app(&app);
        let text: String = document.segments().map(|segment| segment.text()).collect();
        assert!(text.contains("sample 1 / 1   AC"), "{text}");
        assert!(
            text.ends_with(&format!("\n\nCompiler Diagnostics\n{diagnostics}")),
            "{text}"
        );
        assert_eq!(
            document.section_body(detail::DetailSectionKind::Stderr),
            Some("runtime stderr\n")
        );

        tx.send(Message::SourceChanged {
            problem: 0,
            path: source,
            name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
        })
        .unwrap();
        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());
        let second = received_run(&run_rx);
        assert!(
            app.current_problem()
                .unwrap()
                .run
                .compile_diagnostics
                .is_none()
        );

        tx.send(Message::RunStarted {
            run_id: second.run_id,
            target: app.run_target(0),
        })
        .unwrap();
        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());
        reporter.report(Event::CompileDiagnostics {
            problem_index: "A",
            stderr: "late warning",
        });
        assert!(!handle_messages(&mut app, &rx, &run_tx).unwrap());

        let mut reporter =
            reporter::ChannelReporter::new(second.run_id, second.target.clone(), tx.clone());
        reporter.report(Event::CompileDiagnostics {
            problem_index: "A",
            stderr: "new warning\n",
        });
        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());
        let text: String = detail::DetailDocument::from_app(&app)
            .segments()
            .map(|segment| segment.text())
            .collect();
        assert!(
            text.ends_with("\n\nCompiler Diagnostics\nnew warning\n"),
            "{text}"
        );

        tx.send(Message::RunRequeued {
            run_id: second.run_id,
            target: app.run_target(0),
        })
        .unwrap();
        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());
        let text: String = detail::DetailDocument::from_app(&app)
            .segments()
            .map(|segment| segment.text())
            .collect();
        assert!(!text.contains("Compiler Diagnostics"), "{text}");
    }

    #[test]
    fn stale_run_messages_in_the_same_drain_cannot_overwrite_a_newer_request() {
        let mut app = app();
        let (tx, rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();

        tx.send(Message::SourceChanged {
            problem: 0,
            path: PathBuf::from("A.cpp"),
            name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
        })
        .unwrap();
        tx.send(Message::RunStarted {
            run_id: 1,
            target: app.run_target(0),
        })
        .unwrap();
        tx.send(Message::SourceChanged {
            problem: 0,
            path: PathBuf::from("A.py"),
            name: crate::source_name::SourceName::primary_fixture("A", Language::Python),
        })
        .unwrap();
        tx.send(Message::RunEvent {
            run_id: 1,
            target: app.run_target(0),
            event: message::TestEvent::TestRunFinished {
                accepted: 3,
                total_cases: 3,
            },
        })
        .unwrap();
        tx.send(Message::RunCompleted {
            run_id: 1,
            target: app.run_target(0),
        })
        .unwrap();

        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());

        let requests = received_runs(&run_rx);
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].run_id, 1);
        assert_eq!(requests[1].run_id, 2);
        assert_eq!(requests[1].language(), Language::Python);

        let run = &app.current_problem().unwrap().run;
        assert_eq!(run.id, Some(2));
        assert_eq!(run.phase, app::RunPhase::Queued);
        assert_eq!(run.language(), Some(Language::Python));
        assert_eq!(run.accepted, 0);
    }

    #[test]
    fn run_requeued_message_updates_state_and_only_marks_real_changes_dirty() {
        let mut app = app();
        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));

        let (tx, rx) = mpsc::channel();
        let (run_tx, _run_rx) = mpsc::channel();
        tx.send(Message::RunRequeued {
            run_id: request.run_id,
            target: app.run_target(0),
        })
        .unwrap();

        assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());
        assert_eq!(
            app.current_problem().unwrap().run.phase,
            app::RunPhase::Queued
        );

        let current = app.queue_run(0).unwrap();
        tx.send(Message::RunRequeued {
            run_id: request.run_id,
            target: app.run_target(0),
        })
        .unwrap();

        assert!(!handle_messages(&mut app, &rx, &run_tx).unwrap());
        assert_eq!(app.current_problem().unwrap().run.id, Some(current.run_id));
        assert_eq!(
            app.current_problem().unwrap().run.phase,
            app::RunPhase::Queued
        );
    }
    #[test]
    fn samples_pane_toggles_only_on_key_press() {
        let mut app = app();

        assert!(!app.samples_pane_enabled());

        assert!(handle_key(
            &mut app,
            KeyCode::Char('s'),
            KeyEventKind::Press
        ),);
        assert!(app.samples_pane_enabled());

        assert!(!handle_key(
            &mut app,
            KeyCode::Char('s'),
            KeyEventKind::Repeat
        ),);
        assert!(app.samples_pane_enabled());

        assert!(handle_key(
            &mut app,
            KeyCode::Char('s'),
            KeyEventKind::Press
        ),);
        assert!(!app.samples_pane_enabled());
    }
    fn pointer(kind: PointerKind, column: u16, row: u16) -> PointerEvent {
        PointerEvent {
            kind,
            position: terminal::PointerPosition::Cells { column, row },
            modifiers: terminal::Modifiers::default(),
            pixel_generation: None,
        }
    }

    fn pixel_metrics() -> TerminalPixelMetrics {
        TerminalPixelMetrics::validated(100, 40, 1_000, 800, 10, 20).unwrap()
    }

    fn pixel_mode(generation: u64) -> MouseMode {
        MouseMode::Pixels {
            metrics: pixel_metrics(),
            origin: mouse::PixelCoordinateOrigin::ZeroBased,
            generation,
        }
    }

    fn pixel_pointer(kind: PointerKind, x: u32, y: u32, generation: Option<u64>) -> PointerEvent {
        PointerEvent {
            kind,
            position: terminal::PointerPosition::AbsolutePixels { x, y },
            modifiers: terminal::Modifiers::default(),
            pixel_generation: generation,
        }
    }
    fn handle_pointer_event(
        app: &mut WatchApp,
        pointer: PointerEvent,
        render_info: &view::RenderInfo,
    ) -> bool {
        let mut detail_layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        super::handle_pointer_event(app, &mut detail_layout, &mut drag, pointer, render_info)
    }

    fn scrollbar_info(
        app: &WatchApp,
        max_scroll: usize,
        scroll: usize,
        layout_generation: u64,
    ) -> view::RenderInfo {
        scrollbar_info_with_pixels(app, max_scroll, scroll, layout_generation, None)
    }

    fn scrollbar_info_with_pixels(
        app: &WatchApp,
        max_scroll: usize,
        scroll: usize,
        layout_generation: u64,
        pixels: Option<(u32, u64)>,
    ) -> view::RenderInfo {
        let detail_area = ratatui::layout::Rect::new(20, 5, 40, 20);
        let geometry = detail_scrollbar::DetailScrollbarGeometry::new(
            detail_area,
            max_scroll,
            scroll,
            usize::from(detail_area.height),
            &[],
        )
        .unwrap();
        let pixel_geometry = pixels.and_then(|(cell_height_px, generation)| {
            detail_scrollbar::DetailScrollbarPixelGeometry::new(
                &geometry,
                cell_height_px,
                generation,
            )
        });
        let interaction = detail_scrollbar::DetailScrollbarInteraction::new(
            detail_layout::DetailExactLayoutIdentity {
                document_generation: 1,
                layout_generation,
                revision: app.detail_revision(),
            },
            geometry,
            pixel_geometry,
        )
        .unwrap();
        view::RenderInfo {
            max_detail_scroll: Some(max_scroll),
            samples_area: None,
            detail_area,
            detail_scrollbar: Some(interaction),
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        }
    }

    fn dispatch_mouse(
        app: &mut WatchApp,
        layout: &mut detail_layout::DetailLayout,
        drag: &mut DetailScrollbarDragState,
        info: &view::RenderInfo,
        kind: PointerKind,
        column: u16,
        row: u16,
    ) -> bool {
        super::handle_pointer_event(app, layout, drag, pointer(kind, column, row), info)
    }

    fn complete_fold_animation(app: &mut WatchApp, state: &mut DetailScrollbarDragState) {
        let animation = state.fold_animation.expect("fold animation must be active");
        assert!(state.advance_fold_animation(
            app,
            animation.started_at + DETAIL_FOLD_ANIMATION_DURATION,
        ));
        assert!(state.fold_animation.is_none());
        assert!(!state.advance_fold_animation(
            app,
            animation.started_at + DETAIL_FOLD_ANIMATION_DURATION + Duration::from_millis(1),
        ));
    }

    #[test]
    fn fold_animation_uses_100ms_linear_progress_and_stops_redrawing_when_complete() {
        let mut app = foldable_app("actual body".to_string());
        let mut state = DetailScrollbarDragState::default();
        let kind = detail::DetailSectionKind::Actual;
        let collapse_started = Instant::now();

        state.toggle_fold_animation(&mut app, kind, collapse_started);
        assert!(!app.detail_fold_state().is_collapsed(kind));
        assert_eq!(
            state
                .fold_animation_frame(&app, collapse_started)
                .unwrap()
                .expanded_fraction,
            1.0
        );
        let collapse_midpoint = state
            .fold_animation_frame(&app, collapse_started + Duration::from_millis(50))
            .unwrap()
            .expanded_fraction;
        assert!((collapse_midpoint - 0.5).abs() < f64::EPSILON);
        assert!(
            state.advance_fold_animation(&mut app, collapse_started + Duration::from_millis(99))
        );
        assert!(!app.detail_fold_state().is_collapsed(kind));
        complete_fold_animation(&mut app, &mut state);
        assert!(app.detail_fold_state().is_collapsed(kind));

        let expand_started = collapse_started + Duration::from_secs(1);
        state.toggle_fold_animation(&mut app, kind, expand_started);
        assert!(!app.detail_fold_state().is_collapsed(kind));
        assert_eq!(
            state
                .fold_animation_frame(&app, expand_started)
                .unwrap()
                .expanded_fraction,
            0.0
        );
        let expand_midpoint = state
            .fold_animation_frame(&app, expand_started + Duration::from_millis(50))
            .unwrap()
            .expanded_fraction;
        assert!((expand_midpoint - 0.5).abs() < f64::EPSILON);
        complete_fold_animation(&mut app, &mut state);
        assert!(!app.detail_fold_state().is_collapsed(kind));
    }

    #[test]
    fn repeated_header_click_reverses_from_the_current_animation_height() {
        let mut app = foldable_app("actual body".to_string());
        let mut state = DetailScrollbarDragState::default();
        let kind = detail::DetailSectionKind::Actual;
        let started = Instant::now();

        state.toggle_fold_animation(&mut app, kind, started);
        state.toggle_fold_animation(&mut app, kind, started + Duration::from_millis(40));
        let reversed = state
            .fold_animation_frame(&app, started + Duration::from_millis(40))
            .unwrap();
        assert!((reversed.expanded_fraction - 0.6).abs() < f64::EPSILON);

        complete_fold_animation(&mut app, &mut state);
        assert!(!app.detail_fold_state().is_collapsed(kind));
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "test call sites name every raw pixel input needed by each scenario"
    )]
    fn dispatch_pixel(
        app: &mut WatchApp,
        layout: &mut detail_layout::DetailLayout,
        drag: &mut DetailScrollbarDragState,
        info: &view::RenderInfo,
        mode: MouseMode,
        kind: PointerKind,
        x: u32,
        y: u32,
        generation: Option<u64>,
    ) -> bool {
        super::handle_pointer_event_with_mouse_mode(
            app,
            layout,
            drag,
            pixel_pointer(kind, x, y, generation),
            info,
            mode,
            None,
        )
    }

    #[test]
    fn left_down_toggles_each_visible_semantic_header_and_drag_does_not_repeat() {
        for kind in [
            detail::DetailSectionKind::Input,
            detail::DetailSectionKind::Expected,
            detail::DetailSectionKind::Actual,
            detail::DetailSectionKind::Stderr,
        ] {
            let mut app = foldable_app("actual body".to_string());
            let info = rendered_fold_info(&app, 100, 40);
            let target = *info
                .detail_section_headers
                .iter()
                .find(|target| target.kind == kind)
                .unwrap();
            let mut layout = detail_layout::DetailLayout::default();
            let mut drag = DetailScrollbarDragState::default();

            assert!(dispatch_mouse(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                PointerKind::Down(PointerButton::Left),
                target.area.x.saturating_add(1),
                target.area.y,
            ));
            assert!(!app.detail_fold_state().is_collapsed(kind));
            assert_eq!(drag.fold_animation.unwrap().kind, kind);

            assert!(!dispatch_mouse(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                PointerKind::Drag(PointerButton::Left),
                target.area.x.saturating_add(1),
                target.area.y,
            ));
            complete_fold_animation(&mut app, &mut drag);
            assert!(app.detail_fold_state().is_collapsed(kind));
        }
    }

    #[test]
    fn pointer_move_enters_and_leaves_semantic_header_hover() {
        let mut app = foldable_app("actual body".to_string());
        let info = rendered_fold_info(&app, 100, 40);
        let target = *info
            .detail_section_headers
            .iter()
            .find(|target| target.kind == detail::DetailSectionKind::Expected)
            .unwrap();
        let mut layout = detail_layout::DetailLayout::default();
        let mut pointer_state = DetailScrollbarDragState::default();
        let (run_tx, _run_rx) = mpsc::channel();

        let mut enter = VecDeque::from([TerminalEvent::Pointer(pointer(
            PointerKind::Move,
            target.area.x,
            target.area.y,
        ))]);
        assert!(
            super::handle_terminal_events(
                &mut app,
                &mut layout,
                &mut pointer_state,
                &info,
                &mut enter,
                &run_tx,
            )
            .unwrap()
        );
        assert_eq!(
            pointer_state.hover_position,
            Some((target.area.x, target.area.y))
        );

        let mut within = VecDeque::from([TerminalEvent::Pointer(pointer(
            PointerKind::Move,
            target.area.right().saturating_sub(1),
            target.area.y,
        ))]);
        assert!(
            !super::handle_terminal_events(
                &mut app,
                &mut layout,
                &mut pointer_state,
                &info,
                &mut within,
                &run_tx,
            )
            .unwrap()
        );

        let mut leave = VecDeque::from([TerminalEvent::Pointer(pointer(
            PointerKind::Move,
            target.area.x,
            target.area.y.saturating_add(1),
        ))]);
        assert!(
            super::handle_terminal_events(
                &mut app,
                &mut layout,
                &mut pointer_state,
                &info,
                &mut leave,
                &run_tx,
            )
            .unwrap()
        );
        assert_eq!(
            info.detail_section_header_at(
                app.detail_revision(),
                target.area.x,
                target.area.y.saturating_add(1),
            ),
            None
        );
    }

    #[test]
    fn semantic_header_hitbox_boundaries_are_shared_by_hover_and_click() {
        for edge in [0, 1] {
            let mut app = foldable_app("actual body".to_string());
            let info = rendered_fold_info(&app, 100, 40);
            let target = *info
                .detail_section_headers
                .iter()
                .find(|target| target.kind == detail::DetailSectionKind::Actual)
                .unwrap();
            let column = if edge == 0 {
                target.area.x
            } else {
                target.area.right().saturating_sub(1)
            };
            assert_eq!(
                info.detail_section_header_at(app.detail_revision(), column, target.area.y),
                Some(target)
            );
            let mut drag = DetailScrollbarDragState::default();
            assert!(dispatch_mouse(
                &mut app,
                &mut detail_layout::DetailLayout::default(),
                &mut drag,
                &info,
                PointerKind::Down(PointerButton::Left),
                column,
                target.area.y,
            ));
            assert!(
                !app.detail_fold_state()
                    .is_collapsed(detail::DetailSectionKind::Actual)
            );
            complete_fold_animation(&mut app, &mut drag);
            assert!(
                app.detail_fold_state()
                    .is_collapsed(detail::DetailSectionKind::Actual)
            );
        }

        let mut app = foldable_app("actual body".to_string());
        let info = rendered_fold_info(&app, 100, 40);
        let target = *info
            .detail_section_headers
            .iter()
            .find(|target| target.kind == detail::DetailSectionKind::Actual)
            .unwrap();
        assert!(
            info.detail_section_header_at(
                app.detail_revision(),
                target.area.right(),
                target.area.y,
            )
            .is_none()
        );
        assert!(!dispatch_mouse(
            &mut app,
            &mut detail_layout::DetailLayout::default(),
            &mut DetailScrollbarDragState::default(),
            &info,
            PointerKind::Down(PointerButton::Left),
            target.area.right(),
            target.area.y,
        ));
        assert!(
            !app.detail_fold_state()
                .is_collapsed(detail::DetailSectionKind::Actual)
        );
    }

    #[test]
    fn body_non_left_and_wheel_events_do_not_toggle_fold_headers() {
        let mut app = foldable_app("actual body".to_string());
        let info = rendered_fold_info(&app, 100, 40);
        let target = *info
            .detail_section_headers
            .iter()
            .find(|target| target.kind == detail::DetailSectionKind::Input)
            .unwrap();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let column = target.area.x.saturating_add(1);

        assert!(!dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            PointerKind::Down(PointerButton::Left),
            column,
            target.area.y.saturating_add(1),
        ));
        for kind in [
            PointerKind::Down(PointerButton::Right),
            PointerKind::Down(PointerButton::Middle),
            PointerKind::ScrollUp,
            PointerKind::ScrollDown,
        ] {
            dispatch_mouse(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                kind,
                column,
                target.area.y,
            );
        }
        assert!(
            !app.detail_fold_state()
                .is_collapsed(detail::DetailSectionKind::Input)
        );
    }

    #[test]
    fn stale_fold_header_targets_cannot_toggle_after_a_detail_revision_change() {
        let mut app = foldable_app("actual body".to_string());
        let info = rendered_fold_info(&app, 100, 40);
        let actual = *info
            .detail_section_headers
            .iter()
            .find(|target| target.kind == detail::DetailSectionKind::Actual)
            .unwrap();
        let expected = *info
            .detail_section_headers
            .iter()
            .find(|target| target.kind == detail::DetailSectionKind::Expected)
            .unwrap();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();

        assert!(dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            PointerKind::Down(PointerButton::Left),
            actual.area.x.saturating_add(1),
            actual.area.y,
        ));
        assert!(!dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            PointerKind::Down(PointerButton::Left),
            expected.area.x.saturating_add(1),
            expected.area.y,
        ));
        assert!(drag.fold_animation.is_some());
        complete_fold_animation(&mut app, &mut drag);
        assert!(
            app.detail_fold_state()
                .is_collapsed(detail::DetailSectionKind::Actual)
        );
        assert!(
            !app.detail_fold_state()
                .is_collapsed(detail::DetailSectionKind::Expected)
        );
    }

    #[test]
    fn scrollbar_gutter_has_priority_over_fold_headers_in_cells_and_pixels() {
        for pixels in [false, true] {
            let mut app = foldable_app("actual body\n".repeat(1_000));
            let info = rendered_fold_info(&app, 100, 40);
            let target = *info
                .detail_section_headers
                .iter()
                .find(|target| target.kind == detail::DetailSectionKind::Actual)
                .unwrap();
            let scrollbar = info.detail_scrollbar.as_ref().unwrap();
            let gutter = scrollbar.geometry.gutter.x;
            assert_eq!(target.area.right(), gutter);
            assert!(
                info.detail_section_header_at(app.detail_revision(), gutter, target.area.y)
                    .is_none()
            );
            assert!(scrollbar.geometry.hit_test(gutter, target.area.y).is_some());
            let mut layout = detail_layout::DetailLayout::default();
            let mut drag = DetailScrollbarDragState::default();

            if pixels {
                dispatch_pixel(
                    &mut app,
                    &mut layout,
                    &mut drag,
                    &info,
                    pixel_mode(7),
                    PointerKind::Down(PointerButton::Left),
                    u32::from(gutter) * 10 + 5,
                    u32::from(target.area.y) * 20 + 10,
                    Some(7),
                );
            } else {
                dispatch_mouse(
                    &mut app,
                    &mut layout,
                    &mut drag,
                    &info,
                    PointerKind::Down(PointerButton::Left),
                    gutter,
                    target.area.y,
                );
            }
            assert!(
                !app.detail_fold_state()
                    .is_collapsed(detail::DetailSectionKind::Actual)
            );

            let mut app = foldable_app("actual body\n".repeat(1_000));
            let info = rendered_fold_info(&app, 100, 40);
            let target = *info
                .detail_section_headers
                .iter()
                .find(|target| target.kind == detail::DetailSectionKind::Actual)
                .unwrap();
            let mut layout = detail_layout::DetailLayout::default();
            let mut drag = DetailScrollbarDragState::default();
            if pixels {
                assert!(dispatch_pixel(
                    &mut app,
                    &mut layout,
                    &mut drag,
                    &info,
                    pixel_mode(7),
                    PointerKind::Down(PointerButton::Left),
                    u32::from(target.area.x.saturating_add(1)) * 10 + 5,
                    u32::from(target.area.y) * 20 + 10,
                    Some(7),
                ));
            } else {
                assert!(dispatch_mouse(
                    &mut app,
                    &mut layout,
                    &mut drag,
                    &info,
                    PointerKind::Down(PointerButton::Left),
                    target.area.x.saturating_add(1),
                    target.area.y,
                ));
            }
            assert!(
                !app.detail_fold_state()
                    .is_collapsed(detail::DetailSectionKind::Actual)
            );
            complete_fold_animation(&mut app, &mut drag);
            assert!(
                app.detail_fold_state()
                    .is_collapsed(detail::DetailSectionKind::Actual)
            );
        }
    }

    fn pending_width_layout(
        document: &detail::DetailDocument<'_>,
    ) -> (
        detail_layout::DetailLayout,
        detail_layout::DetailCountResult,
    ) {
        let mut layout = detail_layout::DetailLayout::default();
        layout.viewport(document, 2, 100, 20, 0);
        layout.complete_structure_for_test(document);
        let initial = count_request_from_layout(&mut layout, document);
        assert!(layout.apply_count_result(real_count_result(initial)));
        layout.viewport(document, 2, 100, 20, 500);
        layout.viewport(document, 2, 70, 20, 500);
        let delayed = real_count_result(count_request_from_layout(&mut layout, document));
        assert!(layout.has_pending_width_anchor_for_test());
        (layout, delayed)
    }

    fn count_request_from_layout(
        layout: &mut detail_layout::DetailLayout,
        document: &detail::DetailDocument<'_>,
    ) -> detail_layout::DetailCountRequest {
        layout.stage_analysis_command(document);
        let Some(detail_layout::DetailAnalysisCommand::Count(request)) =
            layout.take_analysis_command()
        else {
            panic!("expected exact Detail count request");
        };
        request
    }

    fn real_count_result(
        request: detail_layout::DetailCountRequest,
    ) -> detail_layout::DetailCountResult {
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
        detail_layout::DetailCountResult {
            identity: request.identity,
            exact_layout_index: count.exact_layout_index,
            anchor,
            anchor_visual_row: count.anchor_visual_row,
            anchor_row_raw_start: count.anchor_row_raw_start,
        }
    }

    fn user_input_app(content: &str) -> WatchApp {
        WatchApp::new_with_session_data(
            &contest_with_problems(&[0]),
            vec![0],
            vec![None],
            vec![app::UserInputState::loaded(vec![
                app::PersistedUserInputState {
                    id: 3,
                    content: content.to_string(),
                },
            ])],
        )
        .unwrap()
    }

    fn user_input_workspace() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("contest");
        fs::create_dir(&destination).unwrap();
        fs::create_dir(destination.join(".atc")).unwrap();
        (temp, destination)
    }

    fn loaded_user_input_app(destination: &Path) -> WatchApp {
        WatchApp::new_with_session_data(
            &contest_with_problems(&[0]),
            vec![0],
            vec![None],
            vec![app::UserInputState::loaded(
                load_reconciled_user_inputs(destination, "A").unwrap(),
            )],
        )
        .unwrap()
    }

    fn user_input_ctrl_s() -> KeyEvent {
        KeyEvent {
            code: KeyCode::Char('s'),
            kind: KeyEventKind::Press,
            modifiers: terminal::Modifiers {
                control: true,
                ..terminal::Modifiers::default()
            },
        }
    }

    fn sync_test_app(destination: &Path, samples: &[usize]) -> WatchApp {
        let contest = contest_with_problems(samples);
        WatchApp::new_with_session_data(
            &contest,
            samples.to_vec(),
            vec![None; samples.len()],
            contest
                .problems
                .iter()
                .map(|problem| {
                    app::UserInputState::loaded(
                        load_reconciled_user_inputs(destination, &problem.index).unwrap(),
                    )
                })
                .collect(),
        )
        .unwrap()
    }

    fn write_sync_inputs(destination: &Path, problem: &str, inputs: &[(u64, &str)]) {
        let directory = destination.join(".atc/user-inputs").join(problem);
        fs::create_dir_all(&directory).unwrap();
        for (id, content) in inputs {
            fs::write(directory.join(format!("{id}.in")), content).unwrap();
        }
    }

    fn select_sync_input(app: &mut WatchApp, id: u64) {
        for _ in 0..20 {
            if app.selected_user_input() == Some(app::UserInputSelection::Persisted(id)) {
                return;
            }
            app.next_case();
        }
        panic!("input {id} was not selectable");
    }

    fn sync_notice(app: &WatchApp) -> Option<&str> {
        app.current_problem()
            .unwrap()
            .user_input_sync_notice
            .as_deref()
            .map(String::as_str)
    }

    fn click_sync_edit(app: &mut WatchApp, destination: &Path) {
        let info = rendered_fold_info(app, 120, 35);
        let edit = info
            .user_input_detail_actions
            .iter()
            .find(|target| target.action == view::UserInputDetailAction::Edit)
            .unwrap();
        assert!(super::handle_pointer_event_with_mouse_mode(
            app,
            &mut detail_layout::DetailLayout::default(),
            &mut DetailScrollbarDragState::default(),
            pointer(
                PointerKind::Down(PointerButton::Left),
                edit.area.x,
                edit.area.y
            ),
            &info,
            MouseMode::Cells,
            Some(destination),
        ));
    }

    fn dispatch_sync_events(
        app: &mut WatchApp,
        info: &view::RenderInfo,
        events: &mut VecDeque<TerminalEvent>,
        destination: &Path,
    ) {
        let (run_tx, run_rx) = mpsc::channel();
        assert!(
            super::handle_terminal_events_with_mouse_mode(
                app,
                &mut detail_layout::DetailLayout::default(),
                &mut DetailScrollbarDragState::default(),
                info,
                events,
                MouseMode::Cells,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(&run_tx, Some(destination), None),
                    contest_switch: None,
                    contest_refresh: None,
                    return_home_requested: None,
                    command_palette: None,
                    open_source: None,
                    submit: None,
                    editor_targets: None,
                    editor: None,
                    debug: None,
                },
            )
            .unwrap()
        );
        assert!(run_rx.try_recv().is_err());
    }

    fn switch_sync_problem(app: &mut WatchApp, destination: &Path, code: KeyCode) {
        let (run_tx, run_rx) = mpsc::channel();
        assert!(
            handle_key_event_with_stress_context(
                app,
                key(code, KeyEventKind::Press),
                &run_tx,
                Some(destination),
                None,
            )
            .unwrap()
        );
        assert!(run_rx.try_recv().is_err());
    }

    #[test]
    fn edit_sync_uses_latest_disk_content_as_clean_buffer_and_baseline() {
        for latest in ["A\r\n", "B\n\t界\n"] {
            let (_temp, destination) = user_input_workspace();
            write_sync_inputs(&destination, "A", &[(7, "A\r\n")]);
            let mut app = loaded_user_input_app(&destination);
            write_sync_inputs(&destination, "A", &[(7, latest)]);
            click_sync_edit(&mut app, &destination);
            let snapshot = app.user_input_save_snapshot().unwrap();
            assert_eq!(snapshot.target, app::UserInputEditTarget::Persisted(7));
            assert_eq!(snapshot.content, latest);
            assert_eq!(snapshot.baseline.as_deref(), Some(latest));
            assert!(!snapshot.dirty);
            assert_eq!(app.selected_user_input_edit().unwrap().save_error(), None);
            assert_eq!(sync_notice(&app), None);
        }
    }

    #[test]
    fn edit_sync_missing_target_falls_back_to_next_previous_sample_or_none() {
        for (ids, selected, samples, expected) in [
            (
                vec![1, 3, 7],
                3,
                1,
                Some(app::CaseSelection::UserInput(
                    app::UserInputSelection::Persisted(7),
                )),
            ),
            (
                vec![1, 3],
                3,
                1,
                Some(app::CaseSelection::UserInput(
                    app::UserInputSelection::Persisted(1),
                )),
            ),
            (vec![3], 3, 1, Some(app::CaseSelection::Test(0))),
            (vec![3], 3, 0, None),
        ] {
            let (_temp, destination) = user_input_workspace();
            write_sync_inputs(
                &destination,
                "A",
                &ids.iter().map(|id| (*id, "content")).collect::<Vec<_>>(),
            );
            let mut app = sync_test_app(&destination, &[samples]);
            select_sync_input(&mut app, selected);
            let ordinal = ids.iter().position(|id| *id == selected).unwrap() + 1;
            fs::remove_file(destination.join(format!(".atc/user-inputs/A/{selected}.in"))).unwrap();
            click_sync_edit(&mut app, &destination);
            assert_eq!(app.case_selection(), expected);
            let ready = app.current_problem().unwrap().user_inputs.ready().unwrap();
            assert!(ready.edit().is_none());
            assert!(!ready.persisted().iter().any(|input| input.id == selected));
            let notice = format!("User Input {ordinal} was removed externally.");
            assert_eq!(sync_notice(&app), Some(notice.as_str()));
            assert!(
                rendered_app_text(&app, 120, 35).contains(&format!("! Input {ordinal} removed"))
            );
        }
    }

    #[test]
    fn edit_sync_unrelated_deletion_keeps_stable_id_and_packs_display_ordinal() {
        let (_temp, destination) = user_input_workspace();
        write_sync_inputs(&destination, "A", &[(1, "one"), (3, "three"), (7, "seven")]);
        let mut app = loaded_user_input_app(&destination);
        app.toggle_samples_pane();
        select_sync_input(&mut app, 7);
        fs::remove_file(destination.join(".atc/user-inputs/A/3.in")).unwrap();
        click_sync_edit(&mut app, &destination);
        assert_eq!(
            app.selected_user_input(),
            Some(app::UserInputSelection::Persisted(7))
        );
        assert_eq!(
            app.user_input_save_snapshot().unwrap().baseline.as_deref(),
            Some("seven")
        );
        assert_eq!(
            sync_notice(&app),
            Some("User Input 2 was removed externally.")
        );
        let rendered = rendered_app_text(&app, 120, 35);
        assert!(rendered.contains("> Input 2"));
        assert!(rendered.contains("! Input 2 removed"));
        assert!(!rendered.contains("User Input 3 was removed"));
        assert!(!rendered.contains("Input 7"));
        assert_eq!(app.selected_user_input_edit().unwrap().save_error(), None);
    }

    #[test]
    fn edit_sync_multiple_deletions_sort_and_reconcile_without_dangling_selection() {
        let (_temp, destination) = user_input_workspace();
        write_sync_inputs(
            &destination,
            "A",
            &[(9, "nine"), (7, "seven"), (3, "three"), (1, "one")],
        );
        let mut app = loaded_user_input_app(&destination);
        select_sync_input(&mut app, 7);
        fs::remove_file(destination.join(".atc/user-inputs/A/3.in")).unwrap();
        fs::remove_file(destination.join(".atc/user-inputs/A/7.in")).unwrap();
        click_sync_edit(&mut app, &destination);
        assert_eq!(
            app.selected_user_input(),
            Some(app::UserInputSelection::Persisted(9))
        );
        let ready = app.current_problem().unwrap().user_inputs.ready().unwrap();
        assert_eq!(
            ready
                .persisted()
                .iter()
                .map(|input| input.id)
                .collect::<Vec<_>>(),
            [1, 9]
        );
        assert!(ready.edit().is_none());
        assert_eq!(
            sync_notice(&app),
            Some("2 User Inputs were removed externally.")
        );
    }

    #[test]
    fn edit_sync_removed_problem_directory_drops_all_rows_without_a_draft() {
        let (_temp, destination) = user_input_workspace();
        write_sync_inputs(&destination, "A", &[(1, "one"), (7, "seven")]);
        let mut app = loaded_user_input_app(&destination);
        fs::remove_dir_all(destination.join(".atc/user-inputs/A")).unwrap();
        click_sync_edit(&mut app, &destination);
        assert_eq!(app.case_selection(), None);
        assert!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()
                .is_empty()
        );
        assert!(app.active_user_input_edit().is_none());
        assert_eq!(
            sync_notice(&app),
            Some("2 User Inputs were removed externally.")
        );
    }

    #[test]
    fn edit_sync_load_errors_keep_cache_selection_and_do_not_start_editor() {
        for failure in ["utf8", "metadata", "workspace", "io"] {
            let (_temp, destination) = user_input_workspace();
            write_sync_inputs(&destination, "A", &[(3, "cached"), (7, "other")]);
            let mut app = loaded_user_input_app(&destination);
            let cached = app.current_problem().unwrap().user_inputs.clone();
            let selection = app.case_selection();
            match failure {
                "utf8" => fs::write(destination.join(".atc/user-inputs/A/7.in"), [0xff]).unwrap(),
                "metadata" => {
                    fs::write(destination.join(".atc/user-inputs/A/meta.toml"), "invalid").unwrap()
                }
                "workspace" => fs::remove_dir_all(destination.join(".atc")).unwrap(),
                "io" => {
                    fs::remove_dir_all(destination.join(".atc/user-inputs/A")).unwrap();
                    fs::write(destination.join(".atc/user-inputs/A"), "not a directory").unwrap();
                }
                _ => unreachable!(),
            }
            let error = load_reconciled_user_inputs(&destination, "A")
                .unwrap_err()
                .to_string();
            click_sync_edit(&mut app, &destination);
            assert_eq!(app.current_problem().unwrap().user_inputs, cached);
            assert_eq!(app.case_selection(), selection);
            assert!(app.active_user_input_edit().is_none());
            assert_eq!(
                sync_notice(&app),
                Some(format!("Could not refresh User Inputs: {error}").as_str())
            );
            assert!(rendered_app_text(&app, 160, 40).contains("! Input sync failed"));
        }
    }

    #[test]
    fn edit_sync_without_current_destination_never_uses_cached_baseline() {
        let mut app = user_input_app("cached");
        let cached = app.current_problem().unwrap().user_inputs.clone();
        assert!(sync_selected_user_input_before_edit(&mut app, None));
        assert_eq!(app.current_problem().unwrap().user_inputs, cached);
        assert!(app.active_user_input_edit().is_none());
        assert!(
            sync_notice(&app)
                .unwrap()
                .contains("destination is unavailable")
        );
    }

    #[test]
    fn edit_sync_rejected_symlink_keeps_cache_and_external_content_untouched() {
        let (temp, destination) = user_input_workspace();
        write_sync_inputs(&destination, "A", &[(7, "cached")]);
        let mut app = loaded_user_input_app(&destination);
        let cached = app.current_problem().unwrap().user_inputs.clone();
        let external = temp.path().join("external.in");
        fs::write(&external, "external").unwrap();
        let target = destination.join(".atc/user-inputs/A/7.in");
        fs::remove_file(&target).unwrap();
        if !create_file_symlink(&external, &target) {
            return;
        }
        assert!(load_reconciled_user_inputs(&destination, "A").is_err());
        click_sync_edit(&mut app, &destination);
        assert_eq!(app.current_problem().unwrap().user_inputs, cached);
        assert!(app.active_user_input_edit().is_none());
        assert!(
            sync_notice(&app)
                .unwrap()
                .starts_with("Could not refresh User Inputs:")
        );
        assert_eq!(fs::read_to_string(&external).unwrap(), "external");
    }

    #[test]
    fn same_problem_navigation_does_not_sync_or_clear_a_notice() {
        let (_temp, destination) = user_input_workspace();
        write_sync_inputs(&destination, "A", &[(7, "cached")]);
        let mut app = sync_test_app(&destination, &[1]);
        app.reconcile_user_input_sync(0, Err("previous sync failed".to_string()));
        write_sync_inputs(&destination, "A", &[(7, "latest")]);
        let (run_tx, _run_rx) = mpsc::channel();
        for code in [KeyCode::Right, KeyCode::Down, KeyCode::Up] {
            handle_key_event_with_stress_context(
                &mut app,
                key(code, KeyEventKind::Press),
                &run_tx,
                Some(&destination),
                None,
            )
            .unwrap();
        }
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()[0]
                .content,
            "cached"
        );
        assert_eq!(
            sync_notice(&app),
            Some("Could not refresh User Inputs: previous sync failed")
        );
    }

    #[test]
    fn problem_entry_sync_loads_additions_deletions_and_content_changes() {
        for code in [
            KeyCode::Char('l'),
            KeyCode::Right,
            KeyCode::Char('h'),
            KeyCode::Left,
        ] {
            let (_temp, destination) = user_input_workspace();
            write_sync_inputs(&destination, "B", &[(1, "one"), (3, "three"), (7, "old")]);
            let mut app = sync_test_app(&destination, &[1, 1]);
            fs::remove_file(destination.join(".atc/user-inputs/B/3.in")).unwrap();
            write_sync_inputs(&destination, "B", &[(7, "latest"), (9, "added")]);
            switch_sync_problem(&mut app, &destination, code);
            assert_eq!(app.selected_problem(), Some(1));
            assert_eq!(
                app.current_problem()
                    .unwrap()
                    .user_inputs
                    .ready()
                    .unwrap()
                    .persisted(),
                load_reconciled_user_inputs(&destination, "B").unwrap()
            );
            assert_eq!(
                sync_notice(&app),
                Some("User Input 2 was removed externally.")
            );
            assert_eq!(app.case_selection(), Some(app::CaseSelection::Test(0)));
            assert_eq!(app.current_problem().unwrap().total_cases, 1);
            assert!(app.current_problem().unwrap().run.cases.is_empty());
        }
    }

    #[test]
    fn problem_entry_sync_addition_and_modification_do_not_notify() {
        let (_temp, destination) = user_input_workspace();
        write_sync_inputs(&destination, "B", &[(7, "old")]);
        let mut app = sync_test_app(&destination, &[0, 0]);
        write_sync_inputs(&destination, "B", &[(3, "new"), (7, "latest")]);
        switch_sync_problem(&mut app, &destination, KeyCode::Right);
        assert_eq!(
            app.selected_user_input(),
            Some(app::UserInputSelection::Persisted(7))
        );
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted(),
            load_reconciled_user_inputs(&destination, "B").unwrap()
        );
        assert_eq!(sync_notice(&app), None);
    }

    #[test]
    fn problem_entry_sync_skips_active_persisted_edit_and_preserves_checked_save() {
        for mutation in ["modified", "deleted", "error"] {
            let (_temp, destination) = user_input_workspace();
            write_sync_inputs(&destination, "B", &[(7, "baseline A")]);
            let mut app = sync_test_app(&destination, &[1, 1]);
            switch_sync_problem(&mut app, &destination, KeyCode::Right);
            select_sync_input(&mut app, 7);
            click_sync_edit(&mut app, &destination);
            app.edit_user_input_insert(" buffer C");
            app.edit_user_input_left();
            let snapshot = app.user_input_save_snapshot().unwrap();
            let cached = app.current_problem().unwrap().user_inputs.clone();
            app.next_case(); // Leave the editor selected state, but retain the problem-local edit.
            switch_sync_problem(&mut app, &destination, KeyCode::Left);
            match mutation {
                "modified" => write_sync_inputs(&destination, "B", &[(7, "disk B")]),
                "deleted" => fs::remove_file(destination.join(".atc/user-inputs/B/7.in")).unwrap(),
                "error" => fs::write(destination.join(".atc/user-inputs/B/7.in"), [0xff]).unwrap(),
                _ => unreachable!(),
            }
            switch_sync_problem(&mut app, &destination, KeyCode::Right);
            assert_eq!(app.current_problem().unwrap().user_inputs, cached);
            assert_eq!(sync_notice(&app), None); // Even invalid disk content must not be read.
            select_sync_input(&mut app, 7);
            assert_eq!(app.user_input_save_snapshot().unwrap(), snapshot);
            save_user_input_by_key(&mut app, &destination);
            let edit = app.selected_user_input_edit().unwrap();
            assert_eq!(edit.buffer(), snapshot.content);
            if mutation == "deleted" {
                assert_eq!(edit.target(), app::UserInputEditTarget::Draft);
                assert!(
                    edit.save_error()
                        .unwrap()
                        .contains("Recovered as an unsaved Draft")
                );
                assert_eq!(app.user_input_save_snapshot().unwrap().baseline, None);
            } else if mutation == "modified" {
                assert_eq!(edit.target(), app::UserInputEditTarget::Persisted(7));
                assert!(edit.save_error().unwrap().contains("conflict"));
                assert_eq!(
                    app.user_input_save_snapshot().unwrap().baseline.as_deref(),
                    Some("disk B")
                );
                assert_eq!(
                    fs::read_to_string(destination.join(".atc/user-inputs/B/7.in")).unwrap(),
                    "disk B"
                );
            } else {
                assert!(edit.save_error().is_some());
            }
        }
    }

    #[test]
    fn problem_entry_sync_skips_active_draft_and_keeps_exact_editor_state() {
        let (_temp, destination) = user_input_workspace();
        let mut app = sync_test_app(&destination, &[1, 1]);
        switch_sync_problem(&mut app, &destination, KeyCode::Right);
        app.begin_new_user_input().unwrap();
        app.edit_user_input_insert("draft\r\n\t界");
        app.edit_user_input_left();
        let cached = app.current_problem().unwrap().user_inputs.clone();
        app.next_case();
        switch_sync_problem(&mut app, &destination, KeyCode::Left);
        write_sync_inputs(&destination, "B", &[(7, "external addition")]);
        switch_sync_problem(&mut app, &destination, KeyCode::Right);
        assert_eq!(app.current_problem().unwrap().user_inputs, cached);
        assert_eq!(sync_notice(&app), None);
    }

    #[test]
    fn problem_entry_sync_failure_retains_cache_and_notice_clears_on_successful_return() {
        let (_temp, destination) = user_input_workspace();
        write_sync_inputs(&destination, "B", &[(7, "cached")]);
        let mut app = sync_test_app(&destination, &[0, 0]);
        let cached = app.problems()[1].user_inputs.clone();
        fs::write(destination.join(".atc/user-inputs/B/7.in"), [0xff]).unwrap();
        switch_sync_problem(&mut app, &destination, KeyCode::Right);
        assert_eq!(app.current_problem().unwrap().user_inputs, cached);
        assert!(
            sync_notice(&app)
                .unwrap()
                .starts_with("Could not refresh User Inputs:")
        );
        switch_sync_problem(&mut app, &destination, KeyCode::Left);
        assert!(!rendered_app_text(&app, 120, 35).contains("! Input sync failed"));
        write_sync_inputs(&destination, "B", &[(7, "fixed")]);
        switch_sync_problem(&mut app, &destination, KeyCode::Right);
        assert_eq!(sync_notice(&app), None);
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()[0]
                .content,
            "fixed"
        );
    }

    #[test]
    fn sync_deletion_notice_survives_selection_changes_then_clears_on_successful_return() {
        let (_temp, destination) = user_input_workspace();
        write_sync_inputs(&destination, "B", &[(1, "one"), (7, "seven")]);
        let mut app = sync_test_app(&destination, &[1, 1]);
        fs::remove_file(destination.join(".atc/user-inputs/B/7.in")).unwrap();
        switch_sync_problem(&mut app, &destination, KeyCode::Right);
        let notice = "User Input 2 was removed externally.";
        let compact = "! Input 2 removed";
        assert_eq!(sync_notice(&app), Some(notice));
        assert!(rendered_app_text(&app, 120, 35).contains(compact));
        select_sync_input(&mut app, 1);
        assert_eq!(sync_notice(&app), Some(notice));
        assert!(rendered_app_text(&app, 120, 35).contains(compact));
        switch_sync_problem(&mut app, &destination, KeyCode::Left);
        assert!(!rendered_app_text(&app, 120, 35).contains(compact));
        switch_sync_problem(&mut app, &destination, KeyCode::Right);
        assert_eq!(sync_notice(&app), None);
        assert!(!rendered_app_text(&app, 120, 35).contains(compact));
    }

    #[test]
    fn sync_notice_is_separate_from_editor_save_error_and_clears_before_next_edit() {
        let (_temp, destination) = user_input_workspace();
        write_sync_inputs(&destination, "A", &[(3, "cached")]);
        let mut app = loaded_user_input_app(&destination);
        app.reconcile_user_input_sync(0, Err("sync error".to_string()));
        app.begin_new_user_input().unwrap();
        let snapshot = app.user_input_save_snapshot().unwrap();
        app.fail_user_input_save(&snapshot, "save error".to_string(), None)
            .unwrap();
        let text = rendered_app_text(&app, 120, 35);
        assert!(text.contains("! Input sync failed"));
        assert_eq!(
            sync_notice(&app),
            Some("Could not refresh User Inputs: sync error")
        );
        assert!(text.contains("Save failed: save error"));
        assert_eq!(
            app.selected_user_input_edit().unwrap().save_error(),
            Some("save error")
        );
        app.cancel_user_input_edit();
        click_sync_edit(&mut app, &destination);
        assert_eq!(sync_notice(&app), None);
        assert_eq!(app.selected_user_input_edit().unwrap().save_error(), None);
    }

    #[test]
    fn sync_pure_transition_rejects_snapshots_for_any_problem_with_active_edit() {
        for draft in [false, true] {
            let (_temp, destination) = user_input_workspace();
            write_sync_inputs(&destination, "B", &[(7, "baseline")]);
            let mut app = sync_test_app(&destination, &[0, 0]);
            app.select_problem(1);
            if draft {
                app.begin_new_user_input().unwrap();
            } else {
                app.begin_selected_user_input_edit().unwrap();
            }
            app.edit_user_input_insert("buffer");
            let cached = app.current_problem().unwrap().user_inputs.clone();
            app.select_problem(0);
            assert!(!app.reconcile_user_input_sync(1, Ok(Vec::new())));
            assert!(!app.reconcile_user_input_sync(1, Err("error".to_string())));
            assert_eq!(app.problems()[1].user_inputs, cached);
            assert!(app.problems()[1].user_input_sync_notice.is_none());
        }
    }

    #[test]
    fn problem_entry_sync_can_recover_an_initial_storage_error() {
        let (_temp, destination) = user_input_workspace();
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[0, 0]),
            vec![0, 0],
            vec![None, None],
            vec![
                app::UserInputState::default(),
                app::UserInputState::load_error("initial failure".to_string()),
            ],
        )
        .unwrap();
        write_sync_inputs(&destination, "B", &[(7, "recovered")]);
        switch_sync_problem(&mut app, &destination, KeyCode::Right);
        assert_eq!(
            app.selected_user_input(),
            Some(app::UserInputSelection::Persisted(7))
        );
        assert_eq!(sync_notice(&app), None);
    }

    #[test]
    fn source_changed_problem_entry_sync_does_not_expand_runner_scope() {
        let (_temp, destination) = user_input_workspace();
        let mut app = sync_test_app(&destination, &[1, 1]);
        write_sync_inputs(&destination, "B", &[(7, "added")]);
        let (message_tx, message_rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();
        message_tx
            .send(Message::SourceChanged {
                problem: 1,
                path: destination.join("B.py"),
                name: crate::source_name::SourceName::primary_fixture("B", Language::Python),
            })
            .unwrap();
        assert!(
            handle_messages_with_destination(&mut app, &message_rx, &run_tx, Some(&destination))
                .unwrap()
        );
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()[0]
                .id,
            7
        );
        assert_eq!(app.current_problem().unwrap().total_cases, 1);
        assert_eq!(app.current_problem().unwrap().run.cases.len(), 1);
        assert!(matches!(
            run_rx.try_recv().unwrap(),
            RunWorkerCommand::Run(_)
        ));
        assert!(run_rx.try_recv().is_err());
    }

    #[test]
    fn edit_sync_missing_or_load_error_then_q_uses_ordered_global_quit() {
        for missing in [false, true] {
            let (_temp, destination) = user_input_workspace();
            write_sync_inputs(&destination, "A", &[(7, "cached")]);
            let mut app = loaded_user_input_app(&destination);
            let info = rendered_fold_info(&app, 120, 35);
            let edit = info
                .user_input_detail_actions
                .iter()
                .find(|target| target.action == view::UserInputDetailAction::Edit)
                .unwrap();
            if missing {
                fs::remove_file(destination.join(".atc/user-inputs/A/7.in")).unwrap();
            } else {
                fs::write(destination.join(".atc/user-inputs/A/7.in"), [0xff]).unwrap();
            }
            let mut events = VecDeque::from([
                TerminalEvent::Pointer(pointer(
                    PointerKind::Down(PointerButton::Left),
                    edit.area.x,
                    edit.area.y,
                )),
                TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
            ]);
            assert!(!contains_plain_global_quit_event(&events, &app));
            dispatch_sync_events(&mut app, &info, &mut events, &destination);
            assert_eq!(events.len(), 1);
            assert!(!app.user_input_editor_active());
            assert!(!app.should_quit());
            assert!(contains_plain_global_quit_event(&events, &app));
            let updated = rendered_fold_info(&app, 120, 35);
            dispatch_sync_events(&mut app, &updated, &mut events, &destination);
            assert!(app.should_quit());
        }
    }

    fn save_user_input_by_key(app: &mut WatchApp, destination: &Path) {
        let (run_tx, _run_rx) = mpsc::channel();
        assert!(
            handle_key_event_with_stress_context(
                app,
                user_input_ctrl_s(),
                &run_tx,
                Some(destination),
                None,
            )
            .unwrap()
        );
    }

    fn contains_plain_global_quit_event(events: &VecDeque<TerminalEvent>, app: &WatchApp) -> bool {
        contains_global_quit_event_with_palette(events, app, &CommandPalette::default())
    }

    fn contains_global_quit_event_with_palette(
        events: &VecDeque<TerminalEvent>,
        app: &WatchApp,
        command_palette: &CommandPalette,
    ) -> bool {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("abc123");
        let context = workspace_context(root.path());
        let mut resolve = |_: &str| ContestSwitchResolution::rejected(None, "invalid".into());
        let contest_switch = ContestSwitchController::new(
            &context,
            &current,
            &mut resolve,
            successful_create_task(),
        );
        let open_source = OpenSourceController::new(root.path(), Language::Cpp);

        contains_global_quit_event(
            events,
            app,
            &contest_switch,
            None,
            command_palette,
            &open_source,
            false,
        )
    }

    #[test]
    fn new_input_pointer_then_q_same_batch_defers_quit_and_inserts_q() {
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[0]),
            vec![0],
            vec![None],
            vec![app::UserInputState::default()],
        )
        .unwrap();
        app.toggle_samples_pane();
        let info = rendered_fold_info(&app, 80, 16);
        let new_input = info.new_input_area.unwrap();
        let mut events = VecDeque::from([
            TerminalEvent::Pointer(pointer(
                PointerKind::Down(PointerButton::Left),
                new_input.x,
                new_input.y,
            )),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);

        assert!(!contains_plain_global_quit_event(&events, &app));
        let (run_tx, _run_rx) = mpsc::channel();
        assert!(handle_terminal_events(&mut app, &info, &mut events, &run_tx).unwrap());
        assert_eq!(events.len(), 1);
        assert!(app.user_input_editor_active());

        let updated = rendered_fold_info(&app, 80, 16);
        assert!(!contains_plain_global_quit_event(&events, &app));
        assert!(handle_terminal_events(&mut app, &updated, &mut events, &run_tx).unwrap());

        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Draft
            ))
        );
        assert!(app.user_input_editor_active());
        assert_eq!(app.selected_user_input_edit().unwrap().buffer(), "q");
        assert!(!app.should_quit());
    }

    #[test]
    fn edit_pointer_then_q_same_batch_defers_quit_and_preserves_original() {
        let original = "original\r\n";
        let (_temp, destination) = user_input_workspace();
        write_sync_inputs(&destination, "A", &[(3, original)]);
        let mut app = loaded_user_input_app(&destination);
        let info = rendered_fold_info(&app, 100, 30);
        let edit = info
            .user_input_detail_actions
            .iter()
            .copied()
            .find(|target| target.action == view::UserInputDetailAction::Edit)
            .unwrap();
        let mut events = VecDeque::from([
            TerminalEvent::Pointer(pointer(
                PointerKind::Down(PointerButton::Left),
                edit.area.x,
                edit.area.y,
            )),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);

        assert!(!contains_plain_global_quit_event(&events, &app));
        dispatch_sync_events(&mut app, &info, &mut events, &destination);
        assert_eq!(events.len(), 1);
        assert!(app.user_input_editor_active());

        let updated = rendered_fold_info(&app, 100, 30);
        assert!(!contains_plain_global_quit_event(&events, &app));
        dispatch_sync_events(&mut app, &updated, &mut events, &destination);

        assert!(app.user_input_editor_active());
        assert_eq!(
            app.selected_user_input_edit().unwrap().buffer(),
            "original\r\nq"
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
        assert!(!app.should_quit());
    }

    #[test]
    fn focus_away_pointer_then_q_same_batch_uses_ordered_global_quit() {
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[1]),
            vec![1],
            vec![None],
            vec![app::UserInputState::default()],
        )
        .unwrap();
        app.begin_new_user_input().unwrap();
        assert!(app.edit_user_input_insert("kept"));
        app.toggle_samples_pane();
        let info = rendered_fold_info(&app, 80, 16);
        let body = info.samples_body_area.unwrap();
        let mut events = VecDeque::from([
            TerminalEvent::Pointer(pointer(PointerKind::ScrollDown, body.x, body.y)),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);

        assert!(!contains_plain_global_quit_event(&events, &app));
        let (run_tx, _run_rx) = mpsc::channel();
        assert!(handle_terminal_events(&mut app, &info, &mut events, &run_tx).unwrap());
        assert_eq!(events.len(), 1);
        assert!(!app.user_input_editor_active());
        assert!(contains_plain_global_quit_event(&events, &app));
        app.quit();

        assert_eq!(app.case_selection(), Some(app::CaseSelection::Test(0)));
        assert!(!app.user_input_editor_active());
        assert_eq!(app.active_user_input_edit().unwrap().buffer(), "kept");
        assert!(app.should_quit());
    }

    #[test]
    fn q_only_batch_keeps_the_global_quit_preflight() {
        let app = app();
        let events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('q'),
            KeyEventKind::Press,
        ))]);

        assert!(contains_plain_global_quit_event(&events, &app));
        let resize_then_q = VecDeque::from([
            resize(100, 30),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        assert!(contains_plain_global_quit_event(&resize_then_q, &app));
        let paste_then_q = VecDeque::from([
            TerminalEvent::Paste("literal paste".to_string()),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        assert!(contains_plain_global_quit_event(&paste_then_q, &app));
    }

    #[test]
    fn active_user_input_editor_captures_chars_tabs_and_escape_before_global_keys() {
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[1]),
            vec![1],
            vec![None],
            vec![app::UserInputState::default()],
        )
        .unwrap();
        app.begin_new_user_input().unwrap();

        assert!(handle_key(
            &mut app,
            KeyCode::Char('q'),
            KeyEventKind::Press
        ));
        assert!(handle_key(&mut app, KeyCode::Tab, KeyEventKind::Press));
        assert!(!app.should_quit());
        assert_eq!(app.selected_user_input_edit().unwrap().buffer(), "q\t");

        let (run_tx, _run_rx) = mpsc::channel();
        let modified = KeyEvent {
            code: KeyCode::Char('x'),
            kind: KeyEventKind::Press,
            modifiers: terminal::Modifiers {
                control: true,
                ..terminal::Modifiers::default()
            },
        };
        assert!(!handle_key_event(&mut app, modified, &run_tx).unwrap());
        assert_eq!(app.selected_user_input_edit().unwrap().buffer(), "q\t");

        assert!(handle_key(&mut app, KeyCode::Escape, KeyEventKind::Press));
        assert!(!app.user_input_editor_active());
        assert_eq!(app.case_selection(), Some(app::CaseSelection::Test(0)));
        assert!(handle_key(
            &mut app,
            KeyCode::Char('q'),
            KeyEventKind::Press
        ));
        assert!(app.should_quit());
    }

    #[test]
    fn save_controller_creates_empty_and_exact_drafts_and_updates_persisted_inputs() {
        for content in ["", "alpha\r\n\r\nomega\n"] {
            let (_temp, destination) = user_input_workspace();
            let mut draft = WatchApp::new(&contest_with_problems(&[0]), vec![0]).unwrap();
            draft.begin_new_user_input().unwrap();
            assert_eq!(draft.edit_user_input_insert(content), !content.is_empty());
            assert!(save_selected_user_input(&mut draft, &destination));
            assert!(!draft.user_input_editor_active());
            let selected_id = match draft.case_selection() {
                Some(app::CaseSelection::UserInput(app::UserInputSelection::Persisted(id))) => id,
                selection => panic!("unexpected selection after Draft Save: {selection:?}"),
            };
            let loaded = crate::user_input::load_user_inputs(&destination, "A").unwrap();
            assert_eq!(loaded.len(), 1);
            assert_eq!(loaded[0].id, selected_id);
            assert_eq!(loaded[0].content, content);
        }

        let (_temp, destination) = user_input_workspace();
        let id = crate::user_input::create_user_input(&destination, "A", "original\r\n").unwrap();
        let mut persisted = WatchApp::new_with_session_data(
            &contest_with_problems(&[0]),
            vec![0],
            vec![None],
            vec![app::UserInputState::loaded(vec![
                app::PersistedUserInputState {
                    id,
                    content: "original\r\n".to_string(),
                },
            ])],
        )
        .unwrap();
        persisted.begin_selected_user_input_edit().unwrap();
        assert!(persisted.edit_user_input_insert("changed\r\n\r\n"));
        assert!(save_selected_user_input(&mut persisted, &destination));
        assert!(
            !persisted.user_input_editor_active(),
            "save error: {:?}",
            persisted
                .selected_user_input_edit()
                .and_then(app::UserInputEditState::save_error)
        );
        assert_eq!(
            persisted.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Persisted(id)
            ))
        );
        let loaded = crate::user_input::load_user_inputs(&destination, "A").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, id);
        assert_eq!(loaded[0].content, "original\r\nchanged\r\n\r\n");
    }

    #[test]
    fn unchanged_persisted_save_with_missing_destination_recovers_draft() {
        let mut app = user_input_app("unchanged\r\n");
        app.begin_selected_user_input_edit().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let missing_destination = temp.path().join("missing");

        assert!(save_selected_user_input(&mut app, &missing_destination));
        assert!(app.user_input_editor_active());
        let ready = app.current_problem().unwrap().user_inputs.ready().unwrap();
        assert!(ready.persisted().is_empty());
        assert_eq!(ready.edit().unwrap().buffer(), "unchanged\r\n");
        assert_eq!(
            ready.edit().unwrap().target(),
            app::UserInputEditTarget::Draft
        );
        assert!(
            ready
                .edit()
                .unwrap()
                .save_error()
                .unwrap()
                .contains("could not reload")
        );
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Draft
            ))
        );
        // Retrying before the workspace is restored must retain the recovery buffer.
        save_user_input_by_key(&mut app, &missing_destination);
        assert_eq!(
            app.selected_user_input_edit().unwrap().buffer(),
            "unchanged\r\n"
        );
    }

    #[test]
    fn unchanged_persisted_save_finishes_only_after_checked_disk_match() {
        let (_temp, destination) = user_input_workspace();
        let id = crate::user_input::create_user_input(&destination, "A", "A\r\n").unwrap();
        let mut app = loaded_user_input_app(&destination);
        app.begin_selected_user_input_edit().unwrap();
        assert!(!app.user_input_save_snapshot().unwrap().dirty);
        save_user_input_by_key(&mut app, &destination);
        assert!(!app.user_input_editor_active());
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Persisted(id)
            ))
        );
        assert_eq!(
            crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
            "A\r\n"
        );
    }

    #[test]
    fn dirty_checked_conflict_requires_explicit_retry_against_reloaded_baseline() {
        for changes_again in [false, true] {
            let (_temp, destination) = user_input_workspace();
            let id = crate::user_input::create_user_input(&destination, "A", "A\r\n").unwrap();
            let retained =
                crate::user_input::create_user_input(&destination, "A", "retained").unwrap();
            let mut app = loaded_user_input_app(&destination);
            app.begin_selected_user_input_edit().unwrap();
            app.edit_user_input_insert("C\r\n\t ");
            app.edit_user_input_left();
            let buffer = app.selected_user_input_edit().unwrap().buffer().to_string();
            let cursor = app.selected_user_input_edit().unwrap().cursor();
            crate::user_input::save_user_input(&destination, "A", id, "B\n").unwrap();
            let added =
                crate::user_input::create_user_input(&destination, "A", "new disk input").unwrap();

            save_user_input_by_key(&mut app, &destination);
            let ready = app.current_problem().unwrap().user_inputs.ready().unwrap();
            assert_eq!(
                ready
                    .persisted()
                    .iter()
                    .map(|input| input.id)
                    .collect::<Vec<_>>(),
                [id, retained, added]
            );
            assert_eq!(ready.persisted()[0].content, "B\n");
            assert_eq!(ready.edit().unwrap().buffer(), buffer);
            assert_eq!(ready.edit().unwrap().cursor(), cursor);
            assert!(
                ready
                    .edit()
                    .unwrap()
                    .save_error()
                    .unwrap()
                    .contains("conflict")
            );
            assert_eq!(ready.edit_is_dirty(), Some(true));
            assert_eq!(
                app.user_input_save_snapshot().unwrap().baseline.as_deref(),
                Some("B\n")
            );
            assert_eq!(
                app.case_selection(),
                Some(app::CaseSelection::UserInput(
                    app::UserInputSelection::Persisted(id)
                ))
            );
            assert_eq!(
                crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
                "B\n"
            );

            if changes_again {
                crate::user_input::save_user_input(&destination, "A", id, "D\r\n").unwrap();
                save_user_input_by_key(&mut app, &destination);
                assert!(app.user_input_editor_active());
                assert_eq!(app.selected_user_input_edit().unwrap().buffer(), buffer);
                assert_eq!(
                    app.user_input_save_snapshot().unwrap().baseline.as_deref(),
                    Some("D\r\n")
                );
                assert_eq!(
                    crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
                    "D\r\n"
                );
            }
            save_user_input_by_key(&mut app, &destination);
            assert!(!app.user_input_editor_active());
            let loaded = crate::user_input::load_user_inputs(&destination, "A").unwrap();
            assert_eq!(loaded.len(), 3);
            assert_eq!(loaded[0].id, id);
            assert_eq!(loaded[0].content, buffer);
            assert_eq!(app.current_problem().unwrap().total_cases, 0);
            assert!(app.current_problem().unwrap().run.cases.is_empty());
        }
    }

    #[test]
    fn clean_external_change_becomes_dirty_conflict_and_preserves_error_lifecycle() {
        let (_temp, destination) = user_input_workspace();
        let id = crate::user_input::create_user_input(&destination, "A", "A\r\n").unwrap();
        let mut app = loaded_user_input_app(&destination);
        app.begin_selected_user_input_edit().unwrap();
        let cursor = app.selected_user_input_edit().unwrap().cursor();
        assert!(!app.user_input_save_snapshot().unwrap().dirty);
        crate::user_input::save_user_input(&destination, "A", id, "B\n").unwrap();
        save_user_input_by_key(&mut app, &destination);
        let ready = app.current_problem().unwrap().user_inputs.ready().unwrap();
        assert_eq!(ready.persisted()[0].content, "B\n");
        assert_eq!(ready.edit().unwrap().buffer(), "A\r\n");
        assert_eq!(ready.edit().unwrap().cursor(), cursor);
        assert_eq!(ready.edit_is_dirty(), Some(true));
        let error = ready.edit().unwrap().save_error().unwrap().to_string();
        assert!(error.contains("conflict"));
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Persisted(id)
            ))
        );
        assert_eq!(
            crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
            "B\n"
        );
        assert!(app.edit_user_input_left());
        assert_eq!(
            app.selected_user_input_edit().unwrap().save_error(),
            Some(error.as_str())
        );
        assert!(app.edit_user_input_insert("x"));
        assert!(
            app.selected_user_input_edit()
                .unwrap()
                .save_error()
                .is_none()
        );
        assert!(app.cancel_user_input_edit());
        assert!(app.active_user_input_edit().is_none());
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()[0]
                .content,
            "B\n"
        );
    }

    #[test]
    fn conflict_with_disk_already_equal_to_buffer_still_requires_explicit_retry() {
        let (_temp, destination) = user_input_workspace();
        let id = crate::user_input::create_user_input(&destination, "A", "A").unwrap();
        let mut app = loaded_user_input_app(&destination);
        app.begin_selected_user_input_edit().unwrap();
        app.edit_user_input_insert("C");
        crate::user_input::save_user_input(&destination, "A", id, "AC").unwrap();
        save_user_input_by_key(&mut app, &destination);
        assert!(app.user_input_editor_active());
        assert!(
            app.selected_user_input_edit()
                .unwrap()
                .save_error()
                .unwrap()
                .contains("conflict")
        );
        assert!(!app.user_input_save_snapshot().unwrap().dirty);
        save_user_input_by_key(&mut app, &destination);
        assert!(!app.user_input_editor_active());
    }

    #[test]
    fn clean_external_deletion_recovers_exact_draft_and_saves_a_fresh_id() {
        let (_temp, destination) = user_input_workspace();
        let id = crate::user_input::create_user_input(&destination, "A", "A\r\n\n\t ").unwrap();
        let mut app = loaded_user_input_app(&destination);
        app.begin_selected_user_input_edit().unwrap();
        app.edit_user_input_left();
        let cursor = app.selected_user_input_edit().unwrap().cursor();
        fs::remove_file(destination.join(format!(".atc/user-inputs/A/{id}.in"))).unwrap();
        save_user_input_by_key(&mut app, &destination);
        let ready = app.current_problem().unwrap().user_inputs.ready().unwrap();
        assert!(ready.persisted().is_empty());
        assert_eq!(ready.edit().unwrap().buffer(), "A\r\n\n\t ");
        assert_eq!(ready.edit().unwrap().cursor(), cursor);
        assert!(ready.edit().unwrap().save_error().is_some());
        assert_eq!(app.user_input_save_snapshot().unwrap().baseline, None);
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Draft
            ))
        );
        save_user_input_by_key(&mut app, &destination);
        let loaded = crate::user_input::load_user_inputs(&destination, "A").unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].id > id);
        assert_eq!(loaded[0].content, "A\r\n\n\t ");
        assert!(!app.user_input_editor_active());
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Persisted(loaded[0].id)
            ))
        );
    }

    #[test]
    fn missing_target_with_reload_error_preserves_unrelated_cached_inputs() {
        let (_temp, destination) = user_input_workspace();
        let id = crate::user_input::create_user_input(&destination, "A", "A").unwrap();
        let other = crate::user_input::create_user_input(&destination, "A", "other").unwrap();
        let mut app = loaded_user_input_app(&destination);
        app.begin_selected_user_input_edit().unwrap();
        fs::remove_file(destination.join(format!(".atc/user-inputs/A/{id}.in"))).unwrap();
        fs::write(
            destination.join(format!(".atc/user-inputs/A/{other}.in")),
            [0xff],
        )
        .unwrap();
        save_user_input_by_key(&mut app, &destination);
        let ready = app.current_problem().unwrap().user_inputs.ready().unwrap();
        assert_eq!(ready.persisted().len(), 1);
        assert_eq!(ready.persisted()[0].id, other);
        assert_eq!(ready.persisted()[0].content, "other");
        assert_eq!(
            ready.edit().unwrap().target(),
            app::UserInputEditTarget::Draft
        );
        assert_eq!(ready.edit().unwrap().buffer(), "A");
        assert!(
            ready
                .edit()
                .unwrap()
                .save_error()
                .unwrap()
                .contains("could not reload other")
        );
    }

    #[test]
    fn after_install_reconcile_then_external_delete_and_draft_save_never_reuses_id() {
        let (_temp, destination) = user_input_workspace();
        let retained = crate::user_input::create_user_input(&destination, "A", "retained").unwrap();
        let mut app = loaded_user_input_app(&destination);
        app.begin_new_user_input().unwrap();
        app.edit_user_input_insert("exact\r\n\n\t ");
        let snapshot = app.user_input_save_snapshot().unwrap();
        let failure = crate::user_input::create_user_input_with_after_install_hook(
            &destination,
            "A",
            &snapshot.content,
            || Err(io::Error::other("injected post-install sync failure")),
        )
        .unwrap_err();
        let crate::user_input::UserInputCreateError::AfterInstall { id, error } = failure else {
            panic!("expected real installed input with finalization failure");
        };
        let directory = destination.join(".atc/user-inputs/A");
        let metadata: toml::Value =
            toml::from_str(&fs::read_to_string(directory.join("meta.toml")).unwrap()).unwrap();
        assert!(metadata["next_id"].as_integer().unwrap() as u64 > id);
        assert_eq!(
            fs::read(directory.join(format!("{id}.in"))).unwrap(),
            snapshot.content.as_bytes()
        );
        assert!(reconcile_draft_create_after_install(
            &mut app,
            &destination,
            &snapshot,
            id,
            error
        ));
        assert!(!app.user_input_editor_active());

        app.begin_selected_user_input_edit().unwrap();
        fs::remove_file(directory.join(format!("{id}.in"))).unwrap();
        save_user_input_by_key(&mut app, &destination);
        assert_eq!(
            app.selected_user_input_edit().unwrap().target(),
            app::UserInputEditTarget::Draft
        );
        assert_eq!(
            app.selected_user_input_edit().unwrap().buffer(),
            snapshot.content
        );
        save_user_input_by_key(&mut app, &destination);
        let loaded = crate::user_input::load_user_inputs(&destination, "A").unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].id, retained);
        assert!(loaded[1].id > id);
        assert_eq!(loaded[1].content, snapshot.content);
        assert!(!directory.join(format!("{id}.in")).exists());
        assert!(
            !app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()
                .iter()
                .any(|input| input.id == id)
        );
    }

    #[test]
    fn unavailable_user_input_state_never_reaches_the_save_backend() {
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[0]),
            vec![0],
            vec![None],
            vec![app::UserInputState::load_error(
                "broken storage".to_string(),
            )],
        )
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        assert!(!save_selected_user_input(&mut app, temp.path()));
        assert_eq!(
            app.current_problem().unwrap().user_inputs.error_message(),
            Some("broken storage")
        );
    }

    #[test]
    fn draft_before_install_failure_preserves_editor_and_retry_succeeds() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("contest");
        fs::create_dir(&destination).unwrap();
        let mut app = WatchApp::new(&contest_with_problems(&[0]), vec![0]).unwrap();
        app.begin_new_user_input().unwrap();
        app.edit_user_input_insert("keep\r\nthis\n");
        app.edit_user_input_left();
        let cursor = app.selected_user_input_edit().unwrap().cursor();

        assert!(save_selected_user_input(&mut app, &destination));
        let edit = app.selected_user_input_edit().unwrap();
        assert_eq!(edit.target(), app::UserInputEditTarget::Draft);
        assert_eq!(edit.buffer(), "keep\r\nthis\n");
        assert_eq!(edit.cursor(), cursor);
        assert!(edit.save_error().is_some());
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Draft
            ))
        );

        fs::create_dir(destination.join(".atc")).unwrap();
        assert!(save_selected_user_input(&mut app, &destination));
        assert!(!app.user_input_editor_active());
        assert_eq!(
            crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
            "keep\r\nthis\n"
        );
    }

    #[test]
    fn draft_after_install_reconcile_converges_or_blocks_without_duplicate_create() {
        let (_temp, destination) = user_input_workspace();
        let mut app = WatchApp::new(&contest_with_problems(&[0]), vec![0]).unwrap();
        app.begin_new_user_input().unwrap();
        app.edit_user_input_insert("installed\r\n");
        let snapshot = app.user_input_save_snapshot().unwrap();
        let id = crate::user_input::create_user_input(
            &destination,
            &snapshot.problem_index,
            &snapshot.content,
        )
        .unwrap();

        assert!(reconcile_draft_create_after_install(
            &mut app,
            &destination,
            &snapshot,
            id,
            io::Error::other("post-install sync failed"),
        ));
        assert!(!app.user_input_editor_active());
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Persisted(id)
            ))
        );
        assert!(!save_selected_user_input(&mut app, &destination));
        assert_eq!(
            crate::user_input::load_user_inputs(&destination, "A")
                .unwrap()
                .len(),
            1
        );

        let (_temp, ambiguous_destination) = user_input_workspace();
        let mut ambiguous = WatchApp::new(&contest_with_problems(&[0]), vec![0]).unwrap();
        ambiguous.begin_new_user_input().unwrap();
        ambiguous.edit_user_input_insert("ambiguous");
        let snapshot = ambiguous.user_input_save_snapshot().unwrap();
        assert!(reconcile_draft_create_after_install(
            &mut ambiguous,
            &ambiguous_destination,
            &snapshot,
            77,
            io::Error::other("post-install failure"),
        ));
        assert_eq!(
            ambiguous.selected_user_input_edit().unwrap().target(),
            app::UserInputEditTarget::Draft
        );
        assert!(
            ambiguous
                .selected_user_input_edit()
                .unwrap()
                .save_error()
                .unwrap()
                .contains("blocked")
        );
        assert!(ambiguous.edit_user_input_insert(" changed"));
        assert_eq!(
            ambiguous.selected_user_input_edit().unwrap().save_error(),
            None
        );
        assert!(save_selected_user_input(
            &mut ambiguous,
            &ambiguous_destination
        ));
        assert!(
            ambiguous
                .selected_user_input_edit()
                .unwrap()
                .save_error()
                .unwrap()
                .contains("blocked")
        );
        assert!(
            crate::user_input::load_user_inputs(&ambiguous_destination, "A")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn after_install_reload_failure_blocks_recreate_even_after_edit_and_storage_repair() {
        let (_temp, destination) = user_input_workspace();
        let mut app = WatchApp::new(&contest_with_problems(&[0]), vec![0]).unwrap();
        app.begin_new_user_input().unwrap();
        app.edit_user_input_insert("installed\r\n");
        let snapshot = app.user_input_save_snapshot().unwrap();
        let outcome = crate::user_input::create_user_input_with_after_install_hook(
            &destination,
            "A",
            &snapshot.content,
            || Err(io::Error::other("post-install sync failed")),
        );
        let Err(crate::user_input::UserInputCreateError::AfterInstall { id, error }) = outcome
        else {
            panic!("expected an installed input with a post-install error");
        };
        let metadata = destination.join(".atc/user-inputs/A/meta.toml");
        let valid_metadata = fs::read(&metadata).unwrap();
        fs::write(&metadata, "invalid metadata").unwrap();
        assert!(reconcile_draft_create_after_install(
            &mut app,
            &destination,
            &snapshot,
            id,
            error
        ));
        assert_eq!(
            app.user_input_save_snapshot().unwrap().installed_draft_id,
            Some(id)
        );
        assert!(
            app.selected_user_input_edit()
                .unwrap()
                .save_error()
                .unwrap()
                .contains("blocked")
        );

        // Repairing storage and editing must not silently clear the install ambiguity.
        fs::write(&metadata, valid_metadata).unwrap();
        app.edit_user_input_insert(" changed");
        assert_eq!(app.selected_user_input_edit().unwrap().save_error(), None);
        save_user_input_by_key(&mut app, &destination);
        assert_eq!(
            app.user_input_save_snapshot().unwrap().installed_draft_id,
            Some(id)
        );
        assert_eq!(
            app.selected_user_input_edit().unwrap().target(),
            app::UserInputEditTarget::Draft
        );
        assert_eq!(
            app.selected_user_input_edit().unwrap().buffer(),
            "installed\r\n changed"
        );
        assert!(
            app.selected_user_input_edit()
                .unwrap()
                .save_error()
                .unwrap()
                .contains("blocked")
        );
        let loaded = crate::user_input::load_user_inputs(&destination, "A").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, id);
        assert_eq!(loaded[0].content, snapshot.content);
    }

    #[test]
    fn draft_after_install_content_conflict_retargets_same_id_for_safe_retry() {
        let (_temp, destination) = user_input_workspace();
        let id = crate::user_input::create_user_input(&destination, "A", "disk content").unwrap();
        let mut app = WatchApp::new(&contest_with_problems(&[0]), vec![0]).unwrap();
        app.begin_new_user_input().unwrap();
        app.edit_user_input_insert("save snapshot\r\n");
        app.edit_user_input_left();
        let cursor = app.selected_user_input_edit().unwrap().cursor();
        let snapshot = app.user_input_save_snapshot().unwrap();

        assert!(reconcile_draft_create_after_install(
            &mut app,
            &destination,
            &snapshot,
            id,
            io::Error::other("post-install sync failed"),
        ));
        let edit = app.selected_user_input_edit().unwrap();
        assert_eq!(edit.target(), app::UserInputEditTarget::Persisted(id));
        assert_eq!(edit.buffer(), "save snapshot\r\n");
        assert_eq!(edit.cursor(), cursor);
        assert!(edit.save_error().is_some());

        assert!(save_selected_user_input(&mut app, &destination));
        let loaded = crate::user_input::load_user_inputs(&destination, "A").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, id);
        assert_eq!(loaded[0].content, "save snapshot\r\n");
    }

    #[test]
    fn persisted_error_reconcile_uses_disk_truth_without_losing_the_edit_buffer() {
        let (_temp, destination) = user_input_workspace();
        let id = crate::user_input::create_user_input(&destination, "A", "disk old").unwrap();
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[0]),
            vec![0],
            vec![None],
            vec![app::UserInputState::loaded(vec![
                app::PersistedUserInputState {
                    id,
                    content: "runtime old".to_string(),
                },
            ])],
        )
        .unwrap();
        app.begin_selected_user_input_edit().unwrap();
        app.edit_user_input_insert(" snapshot\r\n");
        app.edit_user_input_left();
        let snapshot = app.user_input_save_snapshot().unwrap();
        let cursor = app.selected_user_input_edit().unwrap().cursor();

        assert!(reconcile_persisted_save_error(
            &mut app,
            &destination,
            &snapshot,
            id,
            io::Error::other("replacement failed"),
        ));
        let ready = app.current_problem().unwrap().user_inputs.ready().unwrap();
        assert_eq!(ready.persisted()[0].content, "disk old");
        assert_eq!(ready.edit().unwrap().buffer(), "runtime old snapshot\r\n");
        assert_eq!(ready.edit().unwrap().cursor(), cursor);
        assert!(ready.edit().unwrap().save_error().is_some());

        let snapshot = app.user_input_save_snapshot().unwrap();
        crate::user_input::save_user_input(&destination, "A", id, &snapshot.content).unwrap();
        assert!(reconcile_persisted_save_error(
            &mut app,
            &destination,
            &snapshot,
            id,
            io::Error::other("directory sync failed"),
        ));
        assert!(!app.user_input_editor_active());
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()[0]
                .content,
            "runtime old snapshot\r\n"
        );
    }

    #[test]
    fn missing_persisted_target_recovers_as_draft_and_next_explicit_save_creates_new_id() {
        let (_temp, destination) = user_input_workspace();
        let retained_id =
            crate::user_input::create_user_input(&destination, "A", "runtime A").unwrap();
        let missing_id =
            crate::user_input::create_user_input(&destination, "A", "target old").unwrap();
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[0]),
            vec![0],
            vec![None],
            vec![app::UserInputState::loaded(
                load_reconciled_user_inputs(&destination, "A").unwrap(),
            )],
        )
        .unwrap();
        assert!(app.next_case());
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Persisted(missing_id)
            ))
        );
        app.begin_selected_user_input_edit().unwrap();
        assert!(app.edit_user_input_insert("\r\nrecovery buffer\t "));
        assert!(app.edit_user_input_left());
        assert!(app.edit_user_input_left());
        let buffer = app.selected_user_input_edit().unwrap().buffer().to_string();
        let cursor = app.selected_user_input_edit().unwrap().cursor();
        let total_cases = app.current_problem().unwrap().total_cases;
        let run_cases = app.current_problem().unwrap().run.cases.len();

        crate::user_input::save_user_input(&destination, "A", retained_id, "disk B").unwrap();
        fs::remove_file(
            destination
                .join(".atc")
                .join("user-inputs")
                .join("A")
                .join(format!("{missing_id}.in")),
        )
        .unwrap();
        let new_disk_id =
            crate::user_input::create_user_input(&destination, "A", "new disk input").unwrap();

        assert!(save_selected_user_input(&mut app, &destination));
        let problem = app.current_problem().unwrap();
        let ready = problem.user_inputs.ready().unwrap();
        assert_eq!(
            ready
                .persisted()
                .iter()
                .map(|input| (input.id, input.content.as_str()))
                .collect::<Vec<_>>(),
            vec![(retained_id, "disk B"), (new_disk_id, "new disk input")]
        );
        assert!(!ready.persisted().iter().any(|input| input.id == missing_id));
        let edit = ready.edit().unwrap();
        assert_eq!(edit.target(), app::UserInputEditTarget::Draft);
        assert_eq!(edit.buffer(), buffer);
        assert_eq!(edit.cursor(), cursor);
        let recovery_message = edit.save_error().unwrap();
        assert!(recovery_message.contains("removed externally"));
        assert!(recovery_message.contains("save again to create a new User Input"));
        assert_eq!(problem.total_cases, total_cases);
        assert_eq!(problem.run.cases.len(), run_cases);
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Draft
            ))
        );

        app.toggle_samples_pane();
        let recovered_view = rendered_app_text(&app, 80, 18);
        assert!(recovered_view.contains("Input 1"));
        assert!(recovered_view.contains("Input 2"));
        assert!(!recovered_view.contains("Input 3"));
        assert!(recovered_view.contains("Draft *"));

        assert!(save_selected_user_input(&mut app, &destination));
        let created_id = match app.case_selection() {
            Some(app::CaseSelection::UserInput(app::UserInputSelection::Persisted(id))) => id,
            selection => panic!("unexpected selection after recovery Draft Save: {selection:?}"),
        };
        assert_ne!(created_id, missing_id);
        assert!(created_id > new_disk_id);
        assert!(!app.user_input_editor_active());
        let loaded = crate::user_input::load_user_inputs(&destination, "A").unwrap();
        assert_eq!(
            loaded.iter().map(|input| input.id).collect::<Vec<_>>(),
            vec![retained_id, new_disk_id, created_id]
        );
        assert!(!loaded.iter().any(|input| input.id == missing_id));
        assert_eq!(
            loaded
                .iter()
                .find(|input| input.id == created_id)
                .unwrap()
                .content,
            buffer
        );
        assert!(
            destination
                .join(".atc")
                .join("user-inputs")
                .join("A")
                .join(format!("{created_id}.in"))
                .is_file()
        );
        let saved_view = rendered_app_text(&app, 80, 18);
        assert!(saved_view.contains("Input 1"));
        assert!(saved_view.contains("Input 2"));
        assert!(saved_view.contains("Input 3"));
        assert!(!saved_view.contains("Draft *"));
        assert_eq!(app.current_problem().unwrap().total_cases, total_cases);
        assert_eq!(app.current_problem().unwrap().run.cases.len(), run_cases);
    }

    #[test]
    fn cancelling_missing_target_recovery_draft_keeps_only_reloaded_disk_truth() {
        let (_temp, destination) = user_input_workspace();
        let retained_id =
            crate::user_input::create_user_input(&destination, "A", "retained").unwrap();
        let missing_id = crate::user_input::create_user_input(&destination, "A", "target").unwrap();
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[0]),
            vec![0],
            vec![None],
            vec![app::UserInputState::loaded(
                load_reconciled_user_inputs(&destination, "A").unwrap(),
            )],
        )
        .unwrap();
        assert!(app.next_case());
        app.begin_selected_user_input_edit().unwrap();
        app.edit_user_input_insert(" unsaved recovery");
        fs::remove_file(
            destination
                .join(".atc")
                .join("user-inputs")
                .join("A")
                .join(format!("{missing_id}.in")),
        )
        .unwrap();
        crate::user_input::save_user_input(&destination, "A", retained_id, "disk truth").unwrap();

        assert!(save_selected_user_input(&mut app, &destination));
        assert_eq!(
            app.selected_user_input_edit().unwrap().target(),
            app::UserInputEditTarget::Draft
        );
        assert!(
            app.selected_user_input_edit()
                .unwrap()
                .save_error()
                .is_some()
        );
        assert!(app.cancel_user_input_edit());

        let ready = app.current_problem().unwrap().user_inputs.ready().unwrap();
        assert!(ready.edit().is_none());
        assert_eq!(
            ready
                .persisted()
                .iter()
                .map(|input| (input.id, input.content.as_str()))
                .collect::<Vec<_>>(),
            vec![(retained_id, "disk truth")]
        );
        assert!(!ready.persisted().iter().any(|input| input.id == missing_id));
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Persisted(retained_id)
            ))
        );
    }

    #[test]
    fn ctrl_s_failure_then_q_same_batch_keeps_q_in_the_recovery_editor() {
        let (_temp, destination) = user_input_workspace();
        let missing_id = crate::user_input::create_user_input(&destination, "A", "target").unwrap();
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[0]),
            vec![0],
            vec![None],
            vec![app::UserInputState::loaded(
                load_reconciled_user_inputs(&destination, "A").unwrap(),
            )],
        )
        .unwrap();
        app.begin_selected_user_input_edit().unwrap();
        app.edit_user_input_insert(" unsaved");
        let before_q = app.selected_user_input_edit().unwrap().buffer().to_string();
        fs::remove_file(
            destination
                .join(".atc")
                .join("user-inputs")
                .join("A")
                .join(format!("{missing_id}.in")),
        )
        .unwrap();

        let ctrl_s = KeyEvent {
            code: KeyCode::Char('s'),
            kind: KeyEventKind::Press,
            modifiers: terminal::Modifiers {
                control: true,
                ..terminal::Modifiers::default()
            },
        };
        let mut events = VecDeque::from([
            TerminalEvent::Key(ctrl_s),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        assert!(!contains_plain_global_quit_event(&events, &app));
        let (run_tx, _run_rx) = mpsc::channel();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let mut dispatch = |app: &mut WatchApp, events: &mut VecDeque<TerminalEvent>| {
            handle_terminal_events_with_mouse_mode(
                app,
                &mut layout,
                &mut drag,
                &view::RenderInfo::default(),
                events,
                MouseMode::Cells,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(&run_tx, Some(&destination), None),
                    contest_switch: None,
                    contest_refresh: None,
                    return_home_requested: None,
                    command_palette: None,
                    open_source: None,
                    submit: None,
                    editor_targets: None,
                    editor: None,
                    debug: None,
                },
            )
        };

        assert!(dispatch(&mut app, &mut events).unwrap());
        assert_eq!(events.len(), 1);
        assert_eq!(
            app.selected_user_input_edit().unwrap().target(),
            app::UserInputEditTarget::Draft
        );
        assert!(!contains_plain_global_quit_event(&events, &app));
        assert!(dispatch(&mut app, &mut events).unwrap());
        assert!(events.is_empty());
        assert!(!app.should_quit());
        assert_eq!(
            app.selected_user_input_edit().unwrap().buffer(),
            format!("{before_q}q")
        );
    }

    #[test]
    fn ctrl_s_conflict_then_q_same_batch_keeps_q_in_the_persisted_editor() {
        let (_temp, destination) = user_input_workspace();
        let id = crate::user_input::create_user_input(&destination, "A", "A").unwrap();
        let mut app = loaded_user_input_app(&destination);
        app.begin_selected_user_input_edit().unwrap();
        app.edit_user_input_insert("C");
        crate::user_input::save_user_input(&destination, "A", id, "B").unwrap();
        let mut events = VecDeque::from([
            TerminalEvent::Key(user_input_ctrl_s()),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        assert!(!contains_plain_global_quit_event(&events, &app));
        let (run_tx, _run_rx) = mpsc::channel();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let mut dispatch = |app: &mut WatchApp, events: &mut VecDeque<TerminalEvent>| {
            handle_terminal_events_with_mouse_mode(
                app,
                &mut layout,
                &mut drag,
                &view::RenderInfo::default(),
                events,
                MouseMode::Cells,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(&run_tx, Some(&destination), None),
                    contest_switch: None,
                    contest_refresh: None,
                    return_home_requested: None,
                    command_palette: None,
                    open_source: None,
                    submit: None,
                    editor_targets: None,
                    editor: None,
                    debug: None,
                },
            )
        };
        assert!(dispatch(&mut app, &mut events).unwrap());
        assert_eq!(events.len(), 1);
        assert_eq!(
            app.selected_user_input_edit().unwrap().target(),
            app::UserInputEditTarget::Persisted(id)
        );
        assert_eq!(app.selected_user_input_edit().unwrap().buffer(), "AC");
        assert!(
            app.selected_user_input_edit()
                .unwrap()
                .save_error()
                .unwrap()
                .contains("conflict")
        );
        assert!(!contains_plain_global_quit_event(&events, &app));
        assert!(dispatch(&mut app, &mut events).unwrap());
        assert!(events.is_empty());
        assert!(!app.should_quit());
        assert_eq!(app.selected_user_input_edit().unwrap().buffer(), "ACq");
        assert_eq!(app.selected_user_input_edit().unwrap().save_error(), None);
        assert_eq!(
            crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
            "B"
        );
    }

    #[test]
    fn ctrl_s_repeat_cannot_accept_a_conflict_but_a_new_press_can() {
        let (_temp, destination) = user_input_workspace();
        let id = crate::user_input::create_user_input(&destination, "A", "A").unwrap();
        let mut app = loaded_user_input_app(&destination);
        app.begin_selected_user_input_edit().unwrap();
        app.edit_user_input_insert("C");
        crate::user_input::save_user_input(&destination, "A", id, "B").unwrap();
        save_user_input_by_key(&mut app, &destination);
        let error = app
            .selected_user_input_edit()
            .unwrap()
            .save_error()
            .unwrap()
            .to_string();
        let mut repeated = user_input_ctrl_s();
        repeated.kind = KeyEventKind::Repeat;
        let (run_tx, _run_rx) = mpsc::channel();
        for _ in 0..3 {
            assert!(
                !handle_key_event_with_stress_context(
                    &mut app,
                    repeated,
                    &run_tx,
                    Some(&destination),
                    None,
                )
                .unwrap()
            );
            assert_eq!(app.selected_user_input_edit().unwrap().buffer(), "AC");
            assert_eq!(
                app.selected_user_input_edit().unwrap().save_error(),
                Some(error.as_str())
            );
            assert_eq!(
                crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
                "B"
            );
        }
        save_user_input_by_key(&mut app, &destination);
        assert!(!app.user_input_editor_active());
        assert_eq!(
            crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
            "AC"
        );
    }

    #[test]
    fn user_input_save_uses_current_destination_without_stress_setup() {
        let (_temp, destination) = user_input_workspace();
        let mut app = WatchApp::new(&contest_with_problems(&[0]), vec![0]).unwrap();
        app.begin_new_user_input().unwrap();
        app.edit_user_input_insert("independent destination");
        let (run_tx, _run_rx) = mpsc::channel();
        let ctrl_s = KeyEvent {
            code: KeyCode::Char('s'),
            kind: KeyEventKind::Press,
            modifiers: terminal::Modifiers {
                control: true,
                ..terminal::Modifiers::default()
            },
        };

        assert!(
            handle_key_event_with_stress_context(
                &mut app,
                ctrl_s,
                &run_tx,
                Some(&destination),
                None,
            )
            .unwrap()
        );
        assert!(!app.user_input_editor_active());
        assert_eq!(
            crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
            "independent destination"
        );
    }

    #[test]
    fn ctrl_s_and_save_click_share_the_controller_without_inserting_s() {
        let (_temp, destination) = user_input_workspace();
        let contest = contest_with_problems(&[0]);
        let mut keyboard = WatchApp::new(&contest, vec![0]).unwrap();
        keyboard.begin_new_user_input().unwrap();
        keyboard.edit_user_input_insert("keyboard");
        let (run_tx, _run_rx) = mpsc::channel();
        let ctrl_s = KeyEvent {
            code: KeyCode::Char('s'),
            kind: KeyEventKind::Press,
            modifiers: terminal::Modifiers {
                control: true,
                ..terminal::Modifiers::default()
            },
        };
        assert!(
            handle_key_event_with_stress_context(
                &mut keyboard,
                ctrl_s,
                &run_tx,
                Some(&destination),
                None,
            )
            .unwrap()
        );
        assert!(!keyboard.user_input_editor_active());
        assert_eq!(
            crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
            "keyboard"
        );
        assert!(
            handle_key_event_with_stress_context(
                &mut keyboard,
                ctrl_s,
                &run_tx,
                Some(&destination),
                None,
            )
            .unwrap()
        );
        assert!(keyboard.samples_pane_enabled());

        let (_temp, click_destination) = user_input_workspace();
        let mut click = WatchApp::new(&contest, vec![0]).unwrap();
        click.begin_new_user_input().unwrap();
        click.edit_user_input_insert("click");
        let info = rendered_fold_info(&click, 100, 30);
        let save = info
            .user_input_detail_actions
            .iter()
            .copied()
            .find(|target| target.action == view::UserInputDetailAction::Save)
            .unwrap();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        assert!(handle_pointer_event_with_mouse_mode(
            &mut click,
            &mut layout,
            &mut drag,
            pointer(
                PointerKind::Down(PointerButton::Left),
                save.area.x,
                save.area.y,
            ),
            &info,
            MouseMode::Cells,
            Some(&click_destination),
        ));
        assert!(!click.user_input_editor_active());
        assert_eq!(
            crate::user_input::load_user_inputs(&click_destination, "A").unwrap()[0].content,
            "click"
        );
    }

    #[test]
    fn ctrl_s_then_q_same_batch_defers_to_ordered_post_save_quit_semantics() {
        let (_temp, destination) = user_input_workspace();
        let contest = contest_with_problems(&[0]);
        let mut app = WatchApp::new(&contest, vec![0]).unwrap();
        app.begin_new_user_input().unwrap();
        app.edit_user_input_insert("saved before quit");
        let ctrl_s = KeyEvent {
            code: KeyCode::Char('s'),
            kind: KeyEventKind::Press,
            modifiers: terminal::Modifiers {
                control: true,
                ..terminal::Modifiers::default()
            },
        };
        let mut events = VecDeque::from([
            TerminalEvent::Key(ctrl_s),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        assert!(!contains_plain_global_quit_event(&events, &app));

        let (run_tx, _run_rx) = mpsc::channel();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        assert!(
            handle_terminal_events_with_mouse_mode(
                &mut app,
                &mut layout,
                &mut drag,
                &view::RenderInfo::default(),
                &mut events,
                MouseMode::Cells,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(
                        &run_tx,
                        Some(&destination),
                        Some(StressSetupContext::new(&destination, &contest)),
                    ),
                    contest_switch: None,
                    contest_refresh: None,
                    return_home_requested: None,
                    command_palette: None,
                    open_source: None,
                    submit: None,
                    editor_targets: None,
                    editor: None,
                    debug: None,
                },
            )
            .unwrap()
        );
        assert!(!app.user_input_editor_active());
        assert_eq!(events.len(), 1);
        assert!(contains_plain_global_quit_event(&events, &app));
        assert_eq!(
            crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
            "saved before quit"
        );
    }

    #[test]
    fn save_pointer_then_q_same_batch_uses_the_same_ordered_quit_semantics() {
        let (_temp, destination) = user_input_workspace();
        let contest = contest_with_problems(&[0]);
        let mut app = WatchApp::new(&contest, vec![0]).unwrap();
        app.begin_new_user_input().unwrap();
        app.edit_user_input_insert("pointer save");
        let info = rendered_fold_info(&app, 100, 30);
        let save = info
            .user_input_detail_actions
            .iter()
            .copied()
            .find(|target| target.action == view::UserInputDetailAction::Save)
            .unwrap();
        let mut events = VecDeque::from([
            TerminalEvent::Pointer(pointer(
                PointerKind::Down(PointerButton::Left),
                save.area.x,
                save.area.y,
            )),
            TerminalEvent::Key(key(KeyCode::Char('q'), KeyEventKind::Press)),
        ]);
        assert!(!contains_plain_global_quit_event(&events, &app));

        let (run_tx, _run_rx) = mpsc::channel();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        assert!(
            handle_terminal_events_with_mouse_mode(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                &mut events,
                MouseMode::Cells,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(
                        &run_tx,
                        Some(&destination),
                        Some(StressSetupContext::new(&destination, &contest)),
                    ),
                    contest_switch: None,
                    contest_refresh: None,
                    return_home_requested: None,
                    command_palette: None,
                    open_source: None,
                    submit: None,
                    editor_targets: None,
                    editor: None,
                    debug: None,
                },
            )
            .unwrap()
        );
        assert!(!app.user_input_editor_active());
        assert_eq!(events.len(), 1);
        assert!(contains_plain_global_quit_event(&events, &app));
        assert_eq!(
            crate::user_input::load_user_inputs(&destination, "A").unwrap()[0].content,
            "pointer save"
        );
    }

    #[test]
    fn multiline_paste_is_inserted_exactly_only_into_the_active_editor() {
        let mut app = user_input_app("original\r\n");
        app.begin_selected_user_input_edit().unwrap();
        assert!(app.edit_user_input_up());
        let pasted = "  first\r\n\nsecond  \n";
        let mut events = VecDeque::from([TerminalEvent::Paste(pasted.to_string())]);
        let (run_tx, _run_rx) = mpsc::channel();
        assert!(
            handle_terminal_events(&mut app, &view::RenderInfo::default(), &mut events, &run_tx,)
                .unwrap()
        );
        assert_eq!(
            app.selected_user_input_edit().unwrap().buffer(),
            "  first\r\n\nsecond  \noriginal\r\n"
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
    fn new_input_footer_click_is_not_a_case_or_wheel_target() {
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[2]),
            vec![2],
            vec![None],
            vec![app::UserInputState::default()],
        )
        .unwrap();
        app.toggle_samples_pane();
        let info = rendered_fold_info(&app, 80, 16);
        let action = info.new_input_area.unwrap();
        let selection_before = app.case_selection();
        assert!(!handle_pointer_event(
            &mut app,
            pointer(PointerKind::ScrollDown, action.x, action.y),
            &info,
        ));
        assert_eq!(app.case_selection(), selection_before);

        assert!(handle_pointer_event(
            &mut app,
            pointer(PointerKind::Down(PointerButton::Left), action.x, action.y,),
            &info,
        ));
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Draft
            ))
        );
        assert_eq!(app.current_problem().unwrap().total_cases, 2);
        assert!(app.current_problem().unwrap().run.cases.is_empty());
        assert!(app.edit_user_input_insert("kept buffer"));
        let edited_buffer = app.selected_user_input_edit().unwrap().buffer().to_string();
        let updated = rendered_fold_info(&app, 80, 16);
        let body = updated.samples_body_area.unwrap();
        assert!(handle_pointer_event(
            &mut app,
            pointer(PointerKind::ScrollDown, body.x, body.y),
            &updated,
        ));
        assert_eq!(app.case_selection(), Some(app::CaseSelection::Test(0)));
        assert_eq!(
            app.active_user_input_edit().unwrap().buffer(),
            edited_buffer
        );
    }

    #[test]
    fn edit_and_cancel_pointer_actions_do_not_also_toggle_input_fold() {
        let (_temp, destination) = user_input_workspace();
        write_sync_inputs(&destination, "A", &[(3, "exact\r\ncontent\r\n")]);
        let mut app = loaded_user_input_app(&destination);
        app.toggle_detail_section(detail::DetailSectionKind::Input);
        assert!(
            app.detail_fold_state()
                .is_collapsed(detail::DetailSectionKind::Input)
        );
        click_sync_edit(&mut app, &destination);
        assert!(app.user_input_editor_active());
        assert!(
            !app.detail_fold_state()
                .is_collapsed(detail::DetailSectionKind::Input)
        );
        assert!(app.edit_user_input_insert("changed"));

        let editing = rendered_fold_info(&app, 100, 30);
        let cancel = editing
            .user_input_detail_actions
            .iter()
            .copied()
            .find(|target| target.action == view::UserInputDetailAction::Cancel)
            .unwrap();
        assert!(handle_pointer_event(
            &mut app,
            pointer(
                PointerKind::Down(PointerButton::Left),
                cancel.area.x,
                cancel.area.y,
            ),
            &editing,
        ));
        assert!(!app.user_input_editor_active());
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()[0]
                .content,
            "exact\r\ncontent\r\n"
        );
        assert!(
            !app.detail_fold_state()
                .is_collapsed(detail::DetailSectionKind::Input)
        );
    }

    #[test]
    fn mouse_wheel_over_samples_changes_sample() {
        let mut app = app();

        app.scroll_detail_down(10);

        let info = view::RenderInfo {
            max_detail_scroll: Some(20),
            samples_area: Some(ratatui::layout::Rect::new(0, 0, 20, 10)),
            detail_area: ratatui::layout::Rect::new(20, 0, 40, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        assert!(handle_pointer_event(
            &mut app,
            pointer(PointerKind::ScrollDown, 5, 5),
            &info,
        ));

        assert_eq!(app.selected_case(), 1);
        assert_eq!(app.detail_scroll(), 0);
    }

    #[test]
    fn mouse_wheel_over_cases_navigates_into_user_inputs_and_wraps() {
        let mut app = WatchApp::new_with_session_data(
            &contest_with_problems(&[1]),
            vec![1],
            vec![None],
            vec![app::UserInputState::loaded(vec![
                app::PersistedUserInputState {
                    id: 1,
                    content: "one".to_string(),
                },
                app::PersistedUserInputState {
                    id: 3,
                    content: "three".to_string(),
                },
            ])],
        )
        .unwrap();
        let info = view::RenderInfo {
            max_detail_scroll: Some(20),
            samples_area: Some(ratatui::layout::Rect::new(0, 0, 20, 10)),
            detail_area: ratatui::layout::Rect::new(20, 0, 40, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        for expected in [
            app::CaseSelection::UserInput(app::UserInputSelection::Persisted(1)),
            app::CaseSelection::UserInput(app::UserInputSelection::Persisted(3)),
            app::CaseSelection::Test(0),
        ] {
            assert!(handle_pointer_event(
                &mut app,
                pointer(PointerKind::ScrollDown, 5, 5),
                &info,
            ));
            assert_eq!(app.case_selection(), Some(expected));
        }

        assert!(handle_pointer_event(
            &mut app,
            pointer(PointerKind::ScrollUp, 5, 5),
            &info,
        ));
        assert_eq!(
            app.case_selection(),
            Some(app::CaseSelection::UserInput(
                app::UserInputSelection::Persisted(3)
            ))
        );
    }
    #[test]
    fn mouse_wheel_over_detail_scrolls_detail() {
        let mut app = app();

        let info = view::RenderInfo {
            max_detail_scroll: Some(20),
            samples_area: Some(ratatui::layout::Rect::new(0, 0, 20, 10)),
            detail_area: ratatui::layout::Rect::new(20, 0, 40, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        assert!(handle_pointer_event(
            &mut app,
            pointer(PointerKind::ScrollDown, 30, 5),
            &info,
        ));

        assert_eq!(app.selected_case(), 0);
        assert_eq!(app.detail_scroll(), 3);
    }

    #[test]
    fn mouse_wheel_does_not_clamp_while_lazy_max_is_unknown() {
        let mut app = app();
        let info = view::RenderInfo {
            max_detail_scroll: None,
            samples_area: None,
            detail_area: ratatui::layout::Rect::new(0, 0, 60, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        assert!(handle_pointer_event(
            &mut app,
            pointer(PointerKind::ScrollDown, 30, 5),
            &info,
        ));
        assert_eq!(app.detail_scroll(), DETAIL_SCROLL_LINES);
    }
    #[test]
    fn mouse_wheel_at_detail_bottom_is_not_dirty() {
        let mut app = app();

        app.scroll_detail_down(10);

        let info = view::RenderInfo {
            max_detail_scroll: Some(10),
            samples_area: None,
            detail_area: ratatui::layout::Rect::new(0, 0, 60, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        assert!(!handle_pointer_event(
            &mut app,
            pointer(PointerKind::ScrollDown, 30, 5),
            &info,
        ));

        assert_eq!(app.detail_scroll(), 10);
    }

    #[test]
    fn mouse_wheel_at_detail_top_is_not_dirty() {
        let mut app = app();

        let info = view::RenderInfo {
            max_detail_scroll: Some(10),
            samples_area: None,
            detail_area: ratatui::layout::Rect::new(0, 0, 60, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        assert!(!handle_pointer_event(
            &mut app,
            pointer(PointerKind::ScrollUp, 30, 5),
            &info,
        ));

        assert_eq!(app.detail_scroll(), 0);
    }

    #[test]
    fn samples_and_detail_rect_boundary_is_half_open() {
        let info = view::RenderInfo {
            max_detail_scroll: Some(20),
            samples_area: Some(ratatui::layout::Rect::new(0, 0, 20, 10)),
            detail_area: ratatui::layout::Rect::new(20, 0, 40, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        let mut samples_app = app();
        assert!(handle_pointer_event(
            &mut samples_app,
            pointer(PointerKind::ScrollDown, 19, 5),
            &info,
        ));
        assert_eq!(samples_app.selected_case(), 1);
        assert_eq!(samples_app.detail_scroll(), 0);

        let mut detail_app = app();
        assert!(handle_pointer_event(
            &mut detail_app,
            pointer(PointerKind::ScrollDown, 20, 5),
            &info,
        ));
        assert_eq!(detail_app.selected_case(), 0);
        assert_eq!(detail_app.detail_scroll(), 3);
    }

    #[test]
    fn samples_wheel_with_one_case_does_not_mark_ui_dirty() {
        let mut app = app_with_problems(&[1]);
        let info = view::RenderInfo {
            max_detail_scroll: Some(0),
            samples_area: Some(ratatui::layout::Rect::new(0, 0, 20, 10)),
            detail_area: ratatui::layout::Rect::new(20, 0, 40, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        assert!(!handle_pointer_event(
            &mut app,
            pointer(PointerKind::ScrollDown, 5, 5),
            &info,
        ));
        assert_eq!(app.selected_case(), 0);
    }
    #[test]
    fn mouse_wheel_outside_content_is_ignored() {
        let mut app = app();

        let info = view::RenderInfo {
            max_detail_scroll: Some(20),
            samples_area: Some(ratatui::layout::Rect::new(0, 5, 20, 10)),
            detail_area: ratatui::layout::Rect::new(20, 5, 40, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };

        assert!(!handle_pointer_event(
            &mut app,
            pointer(PointerKind::ScrollDown, 5, 1),
            &info,
        ));

        assert_eq!(app.selected_case(), 0);
        assert_eq!(app.detail_scroll(), 0);
    }

    #[test]
    fn absolute_pixel_pointer_positions_are_not_projected_as_cells() {
        let mut app = app();
        let info = view::RenderInfo {
            max_detail_scroll: Some(20),
            samples_area: Some(ratatui::layout::Rect::new(0, 0, 20, 10)),
            detail_area: ratatui::layout::Rect::new(20, 0, 40, 10),
            detail_scrollbar: None,
            detail_section_headers: Vec::new(),
            ..view::RenderInfo::default()
        };
        let pointer = PointerEvent {
            kind: PointerKind::ScrollDown,
            position: terminal::PointerPosition::AbsolutePixels { x: 30, y: 5 },
            modifiers: terminal::Modifiers::default(),
            pixel_generation: None,
        };

        assert!(!handle_pointer_event(&mut app, pointer, &info));
        assert_eq!(app.selected_case(), 0);
        assert_eq!(app.detail_scroll(), 0);
    }

    #[test]
    fn thumb_down_starts_drag_and_track_down_seeks_without_dragging() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;

        assert!(!dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            geometry.thumb_start_row,
        ));
        assert!(drag.active.is_some());

        let track_row = geometry.track_end_row().saturating_sub(1);
        assert!(dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            track_row,
        ));
        assert!(app.detail_scroll() > 0);
        assert!(drag.active.is_none());
    }

    #[test]
    fn cap_clicks_seek_exact_endpoints() {
        let mut app = app();
        app.set_detail_scroll_from_user(50);
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 100, 50, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;

        assert!(dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            geometry.top_cap_row.unwrap(),
        ));
        assert_eq!(app.detail_scroll(), 0);
        assert!(dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            geometry.bottom_cap_row.unwrap(),
        ));
        assert_eq!(app.detail_scroll(), 100);
    }

    #[test]
    fn drag_preserves_grab_offset_and_continues_outside_the_gutter_and_pane() {
        let mut app = app();
        app.set_detail_scroll_from_user(5);
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 10, 5, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        assert!(geometry.thumb_len > 1);
        let grab_offset = geometry.thumb_len - 1;
        let pointer_row = geometry.thumb_start_row + grab_offset;

        assert!(!dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            pointer_row,
        ));
        assert!(!dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Drag(MouseButton::Left),
            0,
            pointer_row,
        ));
        assert_eq!(app.detail_scroll(), 5);

        assert!(dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Drag(MouseButton::Left),
            0,
            u16::MAX,
        ));
        assert_eq!(app.detail_scroll(), 10);
        assert!(dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Drag(MouseButton::Left),
            u16::MAX,
            0,
        ));
        assert_eq!(app.detail_scroll(), 0);
    }

    #[test]
    fn pixel_thumb_drag_preserves_sub_cell_grab_offset_and_adjacent_pixels() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 1_000_000, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let mode = pixel_mode(7);
        let x = u32::from(geometry.gutter.x) * 10 + 5;
        let thumb_top = u32::from(geometry.thumb_start_row) * 20;
        let grab_offset_px = 13;

        assert!(!dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Down(PointerButton::Left),
            x,
            thumb_top + grab_offset_px,
            Some(7),
        ));
        assert!(matches!(
            drag.active,
            Some(DetailScrollbarDrag {
                coordinate: DragCoordinate::Pixels {
                    grab_offset_px: 13,
                    generation: 7,
                },
                ..
            })
        ));

        assert!(!dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Drag(PointerButton::Left),
            0,
            thumb_top + grab_offset_px,
            Some(7),
        ));
        assert_eq!(app.detail_scroll(), 0);

        assert!(dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Drag(PointerButton::Left),
            0,
            thumb_top + grab_offset_px + 1,
            Some(7),
        ));
        let first = app.detail_scroll();
        assert!(first > 0);
        assert!(dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Drag(PointerButton::Left),
            0,
            thumb_top + grab_offset_px + 2,
            Some(7),
        ));
        assert!(app.detail_scroll() > first);

        assert!(!dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Up(PointerButton::Left),
            u32::MAX,
            u32::MAX,
            None,
        ));
        assert!(drag.active.is_none());
    }

    #[test]
    fn fractional_pixel_down_hit_and_grab_use_the_published_exact_interval() {
        let maximum = 1_000;
        let generation = 31;
        let representable_scroll = (1..maximum)
            .find(|scroll| {
                let info =
                    scrollbar_info_with_pixels(&app(), maximum, *scroll, 1, Some((20, generation)));
                let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
                let projection = geometry.pixel_projection(20).unwrap();
                !projection.thumb_top_px().is_multiple_of(20)
                    && geometry.scroll_for_pixel_drag(
                        u32::try_from(projection.thumb_top_px()).unwrap(),
                        0,
                        20,
                    ) == *scroll
            })
            .unwrap();

        let mut app = app();
        app.set_detail_scroll_from_user(representable_scroll);
        let info = scrollbar_info_with_pixels(
            &app,
            maximum,
            representable_scroll,
            1,
            Some((20, generation)),
        );
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let projection = geometry.pixel_projection(20).unwrap();
        let gutter_x = u32::from(geometry.gutter.x) * 10 + 5;
        let top = u32::try_from(projection.thumb_top_px()).unwrap();
        let bottom = u32::try_from(projection.thumb_bottom_px()).unwrap();
        let top_row = u16::try_from(top / 20).unwrap();
        assert_eq!(top_row, u16::try_from((top - 1) / 20).unwrap());

        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        assert!(!dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            pixel_mode(generation),
            PointerKind::Down(PointerButton::Left),
            gutter_x,
            top + 3,
            Some(generation),
        ));
        assert!(matches!(
            drag.active,
            Some(DetailScrollbarDrag {
                coordinate: DragCoordinate::Pixels {
                    grab_offset_px: 3,
                    generation: 31,
                },
                ..
            })
        ));

        assert!(!dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            pixel_mode(generation),
            PointerKind::Drag(PointerButton::Left),
            0,
            top + 3,
            Some(generation),
        ));
        assert_eq!(app.detail_scroll(), representable_scroll);

        dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            pixel_mode(generation),
            PointerKind::Up(PointerButton::Left),
            gutter_x,
            top,
            Some(generation),
        );
        assert!(!dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            pixel_mode(generation),
            PointerKind::Down(PointerButton::Left),
            gutter_x,
            bottom - 1,
            Some(generation),
        ));
        assert!(matches!(
            drag.active,
            Some(DetailScrollbarDrag {
                coordinate: DragCoordinate::Pixels { grab_offset_px, .. },
                ..
            }) if grab_offset_px == u64::from(bottom - top - 1)
        ));

        dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            pixel_mode(generation),
            PointerKind::Up(PointerButton::Left),
            gutter_x,
            top,
            Some(generation),
        );
        dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            pixel_mode(generation),
            PointerKind::Down(PointerButton::Left),
            gutter_x,
            top - 1,
            Some(generation),
        );
        assert!(drag.active.is_none());

        dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            pixel_mode(generation + 1),
            PointerKind::Down(PointerButton::Left),
            gutter_x,
            top,
            Some(generation + 1),
        );
        assert!(drag.active.is_none());
    }

    #[test]
    fn cells_thumb_hit_remains_whole_cell_based_even_when_pixel_geometry_exists() {
        let mut app = app();
        app.set_detail_scroll_from_user(150);
        let info = scrollbar_info_with_pixels(&app, 10_000, 150, 1, Some((20, 5)));
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();

        assert!(!dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            PointerKind::Down(PointerButton::Left),
            geometry.gutter.x,
            geometry.thumb_start_row,
        ));
        assert!(matches!(
            drag.active,
            Some(DetailScrollbarDrag {
                coordinate: DragCoordinate::Cells { grab_offset: 0 },
                ..
            })
        ));
    }

    #[test]
    fn pixel_drag_clamps_large_ranges_and_rejects_invalid_or_stale_mapping() {
        let mut app = app();
        app.set_detail_scroll_from_user(usize::MAX / 2);
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, usize::MAX, usize::MAX / 2, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let mode = pixel_mode(11);
        let x = u32::from(geometry.gutter.x) * 10 + 5;
        let thumb_y = u32::from(geometry.thumb_start_row) * 20 + 7;

        dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Down(PointerButton::Left),
            x,
            thumb_y,
            Some(11),
        );
        assert!(drag.active.is_some());

        assert!(dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Drag(PointerButton::Left),
            x,
            0,
            Some(11),
        ));
        assert_eq!(app.detail_scroll(), 0);
        assert!(dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Drag(PointerButton::Left),
            x,
            799,
            Some(11),
        ));
        assert_eq!(app.detail_scroll(), usize::MAX);

        let unchanged = app.detail_scroll();
        assert!(!dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseMode::Disabled,
            PointerKind::Drag(PointerButton::Left),
            x,
            200,
            None,
        ));
        assert!(!dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            pixel_mode(12),
            PointerKind::Drag(PointerButton::Left),
            x,
            200,
            Some(11),
        ));
        assert_eq!(app.detail_scroll(), unchanged);
    }

    #[test]
    fn resize_cancels_pixel_drag_and_a_stale_report_cannot_restart_it() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 10_000, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let x = u32::from(geometry.gutter.x) * 10 + 5;
        let y = u32::from(geometry.thumb_start_row) * 20 + 5;

        dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            pixel_mode(21),
            PointerKind::Down(PointerButton::Left),
            x,
            y,
            Some(21),
        );
        assert!(drag.active.is_some());

        let (run_tx, _run_rx) = mpsc::channel();
        let mut events = VecDeque::from([resize(100, 40)]);
        assert!(
            super::handle_terminal_events_with_mouse_mode(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                &mut events,
                MouseMode::Disabled,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(&run_tx, None, None),
                    contest_switch: None,
                    contest_refresh: None,
                    return_home_requested: None,
                    command_palette: None,
                    open_source: None,
                    submit: None,
                    editor_targets: None,
                    editor: None,
                    debug: None,
                },
            )
            .unwrap()
        );
        assert!(drag.active.is_none());

        assert!(!dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            pixel_mode(22),
            PointerKind::Drag(PointerButton::Left),
            x,
            y + 100,
            Some(21),
        ));
        assert_eq!(app.detail_scroll(), 0);
        assert!(drag.active.is_none());
    }

    #[test]
    fn pixel_wheel_caps_and_track_click_match_cell_semantics() {
        let mode = pixel_mode(3);
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 1_000, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let gutter_x = u32::from(geometry.gutter.x) * 10 + 5;

        assert!(dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::ScrollDown,
            u32::from(info.detail_area.x) * 10 + 5,
            u32::from(info.detail_area.y) * 20 + 5,
            Some(3),
        ));
        assert_eq!(app.detail_scroll(), DETAIL_SCROLL_LINES);

        assert!(dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Down(PointerButton::Left),
            gutter_x,
            u32::from(geometry.bottom_cap_row.unwrap()) * 20 + 10,
            Some(3),
        ));
        assert_eq!(app.detail_scroll(), 1_000);

        app.set_detail_scroll_from_user(0);
        let track_row = geometry.track_start_row + geometry.track_len / 2;
        let expected = geometry.scroll_for_track_click(track_row);
        assert!(dispatch_pixel(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            mode,
            PointerKind::Down(PointerButton::Left),
            gutter_x,
            u32::from(track_row) * 20 + 19,
            Some(3),
        ));
        assert_eq!(app.detail_scroll(), expected);
    }

    #[test]
    fn drag_without_start_and_pixel_down_are_ignored_but_up_terminates() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;

        assert!(!dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Drag(MouseButton::Left),
            geometry.gutter.x,
            geometry.track_end_row(),
        ));
        dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            geometry.thumb_start_row,
        );
        assert!(drag.active.is_some());
        assert!(!super::handle_pointer_event(
            &mut app,
            &mut layout,
            &mut drag,
            PointerEvent {
                kind: PointerKind::Down(PointerButton::Right),
                position: terminal::PointerPosition::AbsolutePixels { x: 0, y: 0 },
                modifiers: terminal::Modifiers::default(),
                pixel_generation: None,
            },
            &info,
        ));
        assert!(drag.active.is_some());
        assert!(!super::handle_pointer_event(
            &mut app,
            &mut layout,
            &mut drag,
            PointerEvent {
                kind: PointerKind::Up(PointerButton::Right),
                position: terminal::PointerPosition::AbsolutePixels { x: 0, y: 0 },
                modifiers: terminal::Modifiers::default(),
                pixel_generation: None,
            },
            &info,
        ));
        assert!(drag.active.is_none());
    }

    #[test]
    fn scroll_only_redraw_preserves_drag_but_stable_identity_changes_invalidate_it() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            geometry.thumb_start_row,
        );

        let moved = scrollbar_info(&app, 100, 70, 1);
        drag.reconcile_render_info(&moved);
        assert!(drag.active.is_some(), "thumb start is not stable identity");

        let resized = scrollbar_info(&app, 100, 70, 2);
        drag.reconcile_render_info(&resized);
        assert!(drag.active.is_none());
    }

    #[test]
    fn resize_disappearance_and_another_down_cancel_drag() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let start = |app: &mut WatchApp,
                     layout: &mut detail_layout::DetailLayout,
                     drag: &mut DetailScrollbarDragState| {
            dispatch_mouse(
                app,
                layout,
                drag,
                &info,
                MouseEventKind::Down(MouseButton::Left),
                geometry.gutter.x,
                geometry.thumb_start_row,
            );
        };

        start(&mut app, &mut layout, &mut drag);
        drag.reconcile_render_info(&view::RenderInfo::default());
        assert!(drag.active.is_none());

        start(&mut app, &mut layout, &mut drag);
        dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Right),
            0,
            0,
        );
        assert!(drag.active.is_none());

        start(&mut app, &mut layout, &mut drag);
        let (run_tx, _run_rx) = mpsc::channel();
        let mut events = VecDeque::from([resize(100, 40)]);
        assert!(
            super::handle_terminal_events(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                &mut events,
                &run_tx,
            )
            .unwrap()
        );
        assert!(drag.active.is_none());
    }

    #[test]
    fn stale_drag_geometry_cannot_mutate_a_new_detail_revision() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let old_info = scrollbar_info(&app, 100, 0, 1);
        let geometry = &old_info.detail_scrollbar.as_ref().unwrap().geometry;
        dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &old_info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            geometry.thumb_start_row,
        );
        assert!(app.next_case());
        assert_eq!(app.detail_scroll(), 0);

        assert!(!dispatch_mouse(
            &mut app,
            &mut layout,
            &mut drag,
            &old_info,
            MouseEventKind::Drag(MouseButton::Left),
            0,
            u16::MAX,
        ));
        assert_eq!(app.detail_scroll(), 0);
        assert!(drag.active.is_none());
    }

    #[test]
    fn one_event_batch_can_start_and_advance_a_valid_drag() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let (run_tx, _run_rx) = mpsc::channel();
        let mut events = VecDeque::from([
            TerminalEvent::Pointer(pointer(
                MouseEventKind::Down(MouseButton::Left),
                geometry.gutter.x,
                geometry.thumb_start_row,
            )),
            TerminalEvent::Pointer(pointer(MouseEventKind::Drag(MouseButton::Left), 0, 15)),
            TerminalEvent::Pointer(pointer(MouseEventKind::Drag(MouseButton::Left), 0, 20)),
        ]);

        assert!(
            super::handle_terminal_events(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                &mut events,
                &run_tx,
            )
            .unwrap()
        );
        assert!(app.detail_scroll() > 0);
        assert!(drag.active.is_some());
    }

    #[test]
    fn non_drag_scroll_queues_later_pointer_geometry_until_redraw() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let (run_tx, _run_rx) = mpsc::channel();
        let mut events = VecDeque::from([
            TerminalEvent::Pointer(pointer(
                MouseEventKind::ScrollDown,
                geometry.gutter.x.saturating_sub(1),
                geometry.thumb_start_row,
            )),
            TerminalEvent::Pointer(pointer(
                MouseEventKind::Down(MouseButton::Left),
                geometry.gutter.x,
                geometry.thumb_start_row,
            )),
        ]);

        assert!(
            super::handle_terminal_events(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                &mut events,
                &run_tx,
            )
            .unwrap()
        );
        assert_eq!(app.detail_scroll(), DETAIL_SCROLL_LINES);
        assert_eq!(events.len(), 1);
        assert!(drag.active.is_none());
    }

    #[test]
    fn track_seek_queues_a_later_drag_until_redraw() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let (run_tx, _run_rx) = mpsc::channel();
        let mut events = VecDeque::from([
            TerminalEvent::Pointer(pointer(
                PointerKind::Down(PointerButton::Left),
                geometry.gutter.x,
                geometry.track_end_row().saturating_sub(1),
            )),
            TerminalEvent::Pointer(pointer(
                PointerKind::Drag(PointerButton::Left),
                geometry.gutter.x,
                geometry.thumb_start_row,
            )),
        ]);

        assert!(
            super::handle_terminal_events(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                &mut events,
                &run_tx,
            )
            .unwrap()
        );
        assert!(app.detail_scroll() > 0);
        assert_eq!(events.len(), 1);
        assert!(drag.active.is_none());
    }

    #[test]
    fn a_new_pointer_interaction_after_drag_waits_for_redrawn_thumb_geometry() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let (run_tx, _run_rx) = mpsc::channel();
        let mut events = VecDeque::from([
            TerminalEvent::Pointer(pointer(
                MouseEventKind::Down(MouseButton::Left),
                geometry.gutter.x,
                geometry.thumb_start_row,
            )),
            TerminalEvent::Pointer(pointer(MouseEventKind::Drag(MouseButton::Left), 0, 18)),
            TerminalEvent::Pointer(pointer(
                MouseEventKind::Down(MouseButton::Left),
                geometry.gutter.x,
                geometry.thumb_start_row,
            )),
        ]);

        assert!(
            super::handle_terminal_events(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                &mut events,
                &run_tx,
            )
            .unwrap()
        );
        assert!(app.detail_scroll() > 0);
        assert_eq!(events.len(), 1);
        assert!(drag.active.is_some());
    }

    #[test]
    fn layout_changing_key_stops_later_mouse_events_until_redraw() {
        let mut app = app();
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        let (run_tx, _run_rx) = mpsc::channel();
        let mut events = VecDeque::from([
            TerminalEvent::Key(key(KeyCode::Char('s'), KeyEventKind::Press)),
            TerminalEvent::Pointer(pointer(
                MouseEventKind::Down(MouseButton::Left),
                geometry.gutter.x,
                geometry.track_end_row().saturating_sub(1),
            )),
        ]);

        assert!(
            super::handle_terminal_events(
                &mut app,
                &mut layout,
                &mut drag,
                &info,
                &mut events,
                &run_tx,
            )
            .unwrap()
        );
        assert_eq!(events.len(), 1);
        assert_eq!(app.detail_scroll(), 0);
    }

    #[test]
    fn problem_case_and_detail_mode_revisions_invalidate_drag_identity() {
        let mut problem_app = app_with_problems(&[3, 3]);
        let mut layout = detail_layout::DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let info = scrollbar_info(&problem_app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        dispatch_mouse(
            &mut problem_app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            geometry.thumb_start_row,
        );
        assert!(problem_app.next_problem());
        drag.reconcile_render_info(&scrollbar_info(&problem_app, 100, 0, 1));
        assert!(drag.active.is_none());

        let mut case_app = app();
        let info = scrollbar_info(&case_app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        dispatch_mouse(
            &mut case_app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            geometry.thumb_start_row,
        );
        assert!(case_app.next_case());
        drag.reconcile_render_info(&scrollbar_info(&case_app, 100, 0, 1));
        assert!(drag.active.is_none());

        let mut mode_app = app();
        mode_app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let info = scrollbar_info(&mode_app, 100, 0, 1);
        let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
        dispatch_mouse(
            &mut mode_app,
            &mut layout,
            &mut drag,
            &info,
            MouseEventKind::Down(MouseButton::Left),
            geometry.gutter.x,
            geometry.thumb_start_row,
        );
        assert!(mode_app.queue_stress(0, 1).is_some());
        drag.reconcile_render_info(&scrollbar_info(&mode_app, 100, 0, 1));
        assert!(drag.active.is_none());
    }

    #[test]
    fn track_seek_and_drag_cancel_width_reconciliation_but_keep_exact_result_useful() {
        let raw = "long normal detail line\n".repeat(4_000);
        let segments = [raw.as_str()];
        let document = detail::DetailDocument::from_borrowed_segments(&segments);

        for use_drag in [false, true] {
            let (mut layout, delayed) = pending_width_layout(&document);
            let mut app = app();
            app.set_detail_scroll_from_user(500);
            let info = scrollbar_info(&app, 10_000, 500, 1);
            let geometry = &info.detail_scrollbar.as_ref().unwrap().geometry;
            let mut drag = DetailScrollbarDragState::default();

            if use_drag {
                dispatch_mouse(
                    &mut app,
                    &mut layout,
                    &mut drag,
                    &info,
                    MouseEventKind::Down(MouseButton::Left),
                    geometry.gutter.x,
                    geometry.thumb_start_row,
                );
                dispatch_mouse(
                    &mut app,
                    &mut layout,
                    &mut drag,
                    &info,
                    MouseEventKind::Drag(MouseButton::Left),
                    0,
                    geometry.track_end_row(),
                );
            } else {
                dispatch_mouse(
                    &mut app,
                    &mut layout,
                    &mut drag,
                    &info,
                    MouseEventKind::Down(MouseButton::Left),
                    geometry.gutter.x,
                    geometry.track_end_row().saturating_sub(1),
                );
            }

            assert!(!layout.has_pending_width_anchor_for_test());
            assert!(layout.apply_count_result(delayed));
            assert!(layout.take_scroll_reconciliation().is_none());
            let viewport = layout.viewport(&document, 2, 70, 20, app.detail_scroll());
            assert!(viewport.exact_layout_identity.is_some());
        }
    }
    #[test]
    fn rerun_key_queues_current_source() {
        let mut app = app();

        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);

        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            handle_key_event(
                &mut app,
                key(KeyCode::Char('r'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );

        let request = received_run(&run_rx);

        assert_eq!(request.target, app.run_target(0));
        assert_eq!(request.language(), Language::Cpp);
        assert!(!request.debug);
    }

    #[test]
    fn stress_inspection_precedes_seed_generation_and_ready_request_is_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let contest = contest_with_problems(&[1]);
        let mut app = WatchApp::new(&contest, vec![1]).unwrap();
        let candidate = temp.path().join("A.cpp");
        fs::write(&candidate, b"candidate").unwrap();
        assert!(app.source_changed(0, candidate, Language::Cpp));
        app.toggle_debug();
        let (run_tx, run_rx) = mpsc::channel();
        let setup = StressSetupContext::new(temp.path(), &contest);
        let seed_calls = Cell::new(0);

        assert!(
            queue_problem_stress_with_seed(&mut app, 0, &run_tx, setup, || {
                seed_calls.set(seed_calls.get() + 1);
                Ok(987)
            })
            .unwrap()
        );
        assert_eq!(seed_calls.get(), 0);
        assert!(run_rx.try_recv().is_err());
        assert_eq!(
            app.current_problem().unwrap().stress_setup,
            app::StressSetupState::Required {
                generator_missing: true,
                brute_missing: true,
            }
        );

        fs::write(temp.path().join("A_gen.py"), b"generator").unwrap();
        fs::write(temp.path().join("A_brute.py"), b"brute").unwrap();
        assert!(
            queue_problem_stress_with_seed(&mut app, 0, &run_tx, setup, || {
                seed_calls.set(seed_calls.get() + 1);
                Ok(987)
            })
            .unwrap()
        );

        assert_eq!(seed_calls.get(), 1);
        let request = received_run(&run_rx);
        assert_eq!(request.run_id, 1);
        assert_eq!(request.target, app.run_target(0));
        assert_eq!(request.language(), Language::Cpp);
        assert!(request.debug);
        assert!(matches!(
            request.kind,
            message::RunKind::Stress {
                base_seed: 987,
                count: None,
            }
        ));
        assert!(run_rx.try_recv().is_err());
    }

    #[test]
    fn stress_key_queues_unbounded_stress_for_current_source() {
        let temp = tempfile::tempdir().unwrap();
        let contest = contest_with_problems(&[3]);
        let mut app = WatchApp::new(&contest, vec![3]).unwrap();
        let candidate = temp.path().join("A.cpp");
        fs::write(&candidate, b"candidate").unwrap();
        fs::write(temp.path().join("A_gen.py"), b"generator").unwrap();
        fs::write(temp.path().join("A_brute.py"), b"brute").unwrap();
        app.source_changed(0, candidate, Language::Cpp);
        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );

        let request = received_run(&run_rx);
        assert_eq!(request.target, app.run_target(0));
        assert_eq!(request.language(), Language::Cpp);
        assert!(matches!(
            request.kind,
            message::RunKind::Stress { count: None, .. }
        ));
        assert_eq!(
            app.current_problem().unwrap().detail_mode,
            app::DetailMode::Stress
        );
        assert_eq!(
            app.current_problem().unwrap().stress_setup,
            app::StressSetupState::None
        );
    }

    #[test]
    fn stress_key_reports_missing_helpers_before_candidate_requirements() {
        for (generator_exists, brute_exists, generator_missing, brute_missing) in [
            (false, false, true, true),
            (true, false, false, true),
            (false, true, true, false),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let contest = contest_with_problems(&[1]);
            let mut app = WatchApp::new(&contest, vec![1]).unwrap();
            if generator_exists {
                fs::write(temp.path().join("A_gen.py"), b"generator").unwrap();
            }
            if brute_exists {
                fs::write(temp.path().join("A_brute.py"), b"brute").unwrap();
            }
            let (run_tx, run_rx) = mpsc::channel();

            assert!(
                handle_stress_setup_key(
                    &mut app,
                    KeyCode::Char('S'),
                    temp.path(),
                    &contest,
                    &run_tx,
                )
                .unwrap()
            );

            assert!(run_rx.try_recv().is_err());
            let problem = app.current_problem().unwrap();
            assert_eq!(problem.detail_mode, app::DetailMode::Stress);
            assert_eq!(problem.stress.phase, app::StressPhase::Idle);
            assert_eq!(
                problem.stress_setup,
                app::StressSetupState::Required {
                    generator_missing,
                    brute_missing,
                }
            );
        }
    }

    #[test]
    fn stress_key_keeps_invalid_targets_local_to_the_tui() {
        let temp = tempfile::tempdir().unwrap();
        let contest = contest_with_problems(&[1]);
        let mut app = WatchApp::new(&contest, vec![1]).unwrap();
        fs::create_dir(temp.path().join("A_gen.py")).unwrap();
        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );

        assert!(run_rx.try_recv().is_err());
        let problem = app.current_problem().unwrap();
        assert_eq!(problem.detail_mode, app::DetailMode::Stress);
        assert!(matches!(
            &problem.stress_setup,
            app::StressSetupState::Error { message }
                if message.contains("stress generator target is not a regular file")
        ));
        assert_eq!(problem.stress.phase, app::StressPhase::Idle);
    }

    #[test]
    fn ready_helpers_without_a_candidate_preserve_the_existing_no_request_behavior() {
        let temp = tempfile::tempdir().unwrap();
        let contest = contest_with_problems(&[1]);
        let mut app = WatchApp::new(&contest, vec![1]).unwrap();
        fs::write(temp.path().join("A_gen.py"), b"generator").unwrap();
        fs::write(temp.path().join("A_brute.py"), b"brute").unwrap();
        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            !handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );

        assert!(run_rx.try_recv().is_err());
        assert_eq!(
            app.current_problem().unwrap().stress.phase,
            app::StressPhase::Idle
        );
        assert_eq!(
            app.current_problem().unwrap().stress_setup,
            app::StressSetupState::None
        );
    }

    #[test]
    fn initialize_key_uses_production_initialization_without_candidate_or_run_request() {
        for existing_generator in [None, Some(&b"user generator\0\xff"[..])] {
            let temp = tempfile::tempdir().unwrap();
            let contest = contest_with_problems(&[1]);
            let mut app = WatchApp::new(&contest, vec![1]).unwrap();
            let generator = temp.path().join("A_gen.py");
            let brute = temp.path().join("A_brute.py");
            if let Some(contents) = existing_generator {
                fs::write(&generator, contents).unwrap();
            }
            let (run_tx, run_rx) = mpsc::channel();

            assert!(
                handle_stress_setup_key(
                    &mut app,
                    KeyCode::Char('S'),
                    temp.path(),
                    &contest,
                    &run_tx,
                )
                .unwrap()
            );
            assert!(
                handle_stress_setup_key(
                    &mut app,
                    KeyCode::Char('i'),
                    temp.path(),
                    &contest,
                    &run_tx,
                )
                .unwrap()
            );

            assert_eq!(
                fs::read(&generator).unwrap(),
                existing_generator
                    .unwrap_or_else(|| { crate::template::stress_generator_template().as_bytes() })
            );
            assert_eq!(
                fs::read(&brute).unwrap(),
                crate::template::stress_brute_template().as_bytes()
            );
            assert!(run_rx.try_recv().is_err());
            let problem = app.current_problem().unwrap();
            assert!(problem.source.is_none());
            assert_eq!(problem.stress.phase, app::StressPhase::Idle);
            assert_eq!(problem.detail_mode, app::DetailMode::Stress);
            assert_eq!(problem.stress_setup, app::StressSetupState::Initialized);
        }
    }

    #[test]
    fn setup_actions_do_not_hide_or_replace_an_already_queued_stress() {
        let temp = tempfile::tempdir().unwrap();
        let contest = contest_with_problems(&[1]);
        let mut app = WatchApp::new(&contest, vec![1]).unwrap();
        let candidate = temp.path().join("A.py");
        let generator = temp.path().join("A_gen.py");
        let brute = temp.path().join("A_brute.py");
        fs::write(&candidate, b"candidate").unwrap();
        fs::write(&generator, b"generator").unwrap();
        fs::write(&brute, b"brute").unwrap();
        assert!(app.source_changed(0, candidate, Language::Python));
        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        let queued = received_run(&run_rx);
        assert_eq!(
            app.current_problem().unwrap().stress.phase,
            app::StressPhase::Queued
        );

        fs::remove_file(&generator).unwrap();
        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        assert!(run_rx.try_recv().is_err());
        assert_eq!(
            app.current_problem().unwrap().stress.id,
            Some(queued.run_id)
        );
        assert!(matches!(
            app.current_problem().unwrap().stress_setup,
            app::StressSetupState::Required { .. }
        ));
        let required_detail: String = detail::DetailDocument::from_app(&app)
            .segments()
            .map(|segment| segment.text())
            .collect();
        assert!(required_detail.contains("STRESS QUEUED"));
        let queued_heading = required_detail.find("STRESS QUEUED").unwrap();
        let setup_heading = required_detail.find("STRESS SETUP REQUIRED").unwrap();
        assert!(queued_heading < setup_heading);

        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('i'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        assert!(run_rx.try_recv().is_err());
        assert_eq!(
            app.current_problem().unwrap().stress.id,
            Some(queued.run_id)
        );
        assert_eq!(
            app.current_problem().unwrap().stress_setup,
            app::StressSetupState::Initialized
        );
        let initialized_detail: String = detail::DetailDocument::from_app(&app)
            .segments()
            .map(|segment| segment.text())
            .collect();
        assert!(initialized_detail.contains("STRESS QUEUED"));
        assert!(!initialized_detail.contains("STRESS FILES INITIALIZED"));
    }

    #[test]
    fn initialize_key_is_a_no_op_outside_required_state_and_keeps_errors_local() {
        let temp = tempfile::tempdir().unwrap();
        let contest = contest_with_problems(&[1]);
        let mut app = WatchApp::new(&contest, vec![1]).unwrap();
        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            !handle_stress_setup_key(&mut app, KeyCode::Char('i'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        assert!(!temp.path().join("A_gen.py").exists());
        assert!(!temp.path().join("A_brute.py").exists());

        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        fs::create_dir(temp.path().join("A_gen.py")).unwrap();
        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('i'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );

        assert!(run_rx.try_recv().is_err());
        assert!(matches!(
            &app.current_problem().unwrap().stress_setup,
            app::StressSetupState::Error { message }
                if message.contains("stress generator target is not a regular file")
        ));
        assert!(!temp.path().join("A_brute.py").exists());
        assert!(
            !handle_stress_setup_key(&mut app, KeyCode::Char('i'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
    }

    #[test]
    fn every_stress_key_press_rechecks_the_filesystem() {
        let temp = tempfile::tempdir().unwrap();
        let contest = contest_with_problems(&[1]);
        let mut app = WatchApp::new(&contest, vec![1]).unwrap();
        let candidate = temp.path().join("A.py");
        fs::write(&candidate, b"candidate").unwrap();
        app.source_changed(0, candidate, Language::Python);
        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        fs::write(temp.path().join("A_gen.py"), b"generator").unwrap();
        fs::write(temp.path().join("A_brute.py"), b"brute").unwrap();
        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        assert!(matches!(
            received_run(&run_rx).kind,
            message::RunKind::Stress { count: None, .. }
        ));

        let mut app = WatchApp::new(&contest, vec![1]).unwrap();
        app.source_changed(0, temp.path().join("A.py"), Language::Python);
        fs::remove_file(temp.path().join("A_gen.py")).unwrap();
        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('i'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        assert_eq!(
            app.current_problem().unwrap().stress_setup,
            app::StressSetupState::Initialized
        );

        fs::remove_file(temp.path().join("A_gen.py")).unwrap();
        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        assert_eq!(
            app.current_problem().unwrap().stress_setup,
            app::StressSetupState::Required {
                generator_missing: true,
                brute_missing: false,
            }
        );

        fs::create_dir(temp.path().join("A_gen.py")).unwrap();
        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        assert!(matches!(
            app.current_problem().unwrap().stress_setup,
            app::StressSetupState::Error { .. }
        ));

        fs::remove_dir(temp.path().join("A_gen.py")).unwrap();
        fs::write(temp.path().join("A_gen.py"), b"repaired generator").unwrap();
        assert!(
            handle_stress_setup_key(&mut app, KeyCode::Char('S'), temp.path(), &contest, &run_tx,)
                .unwrap()
        );
        assert!(matches!(
            received_run(&run_rx).kind,
            message::RunKind::Stress { count: None, .. }
        ));
        assert_eq!(
            app.current_problem().unwrap().stress_setup,
            app::StressSetupState::None
        );
    }

    #[test]
    fn rerun_uses_only_the_selected_problems_confirmed_source() {
        let mut app = app_with_problems(&[1, 1]);
        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        app.source_changed(1, PathBuf::from("B.py"), Language::Python);
        assert!(app.select_problem(0));

        let (run_tx, run_rx) = mpsc::channel();
        assert!(
            handle_key_event(
                &mut app,
                key(KeyCode::Char('r'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );

        let request = received_run(&run_rx);
        assert_eq!(request.target, app.run_target(0));
        assert_eq!(request.language(), Language::Cpp);
    }

    #[test]
    fn rerun_key_without_source_is_no_op() {
        let mut app = app();
        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            !handle_key_event(
                &mut app,
                key(KeyCode::Char('r'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );

        assert!(run_rx.try_recv().is_err());
    }

    #[test]
    fn debug_and_rerun_repeat_do_not_change_state_or_queue_requests() {
        let mut app = app();
        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            handle_key_event(
                &mut app,
                key(KeyCode::Char('d'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );
        let first = received_run(&run_rx);
        assert!(first.debug);

        assert!(
            !handle_key_event(
                &mut app,
                key(KeyCode::Char('d'), KeyEventKind::Repeat),
                &run_tx,
            )
            .unwrap()
        );
        assert!(
            !handle_key_event(
                &mut app,
                key(KeyCode::Char('r'), KeyEventKind::Repeat),
                &run_tx,
            )
            .unwrap()
        );

        assert!(app.debug_enabled());
        assert_eq!(app.current_problem().unwrap().run.id, Some(first.run_id));
        assert!(run_rx.try_recv().is_err());
    }

    #[test]
    fn rerun_request_channel_disconnect_is_a_fatal_error() {
        let mut app = app();
        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        let (run_tx, run_rx) = mpsc::channel();
        drop(run_rx);
        let mut events = VecDeque::from([TerminalEvent::Key(key(
            KeyCode::Char('r'),
            KeyEventKind::Press,
        ))]);

        let error =
            handle_terminal_events(&mut app, &view::RenderInfo::default(), &mut events, &run_tx)
                .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(error.to_string(), "run worker request channel disconnected");
    }

    #[test]
    fn debug_toggle_reruns_cpp_with_new_debug_state_and_resets_all_folds() {
        let mut app = app();

        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        let initial = app.queue_run(0).unwrap();
        assert!(app.run_started(0, initial.run_id));
        assert!(app.run_event(
            0,
            initial.run_id,
            message::TestEvent::TestRunStarted { total_cases: 3 },
        ));
        assert!(app.run_event(
            0,
            initial.run_id,
            message::TestEvent::TestCaseComparison {
                number: 1,
                input: "input".to_string(),
                expected: "expected".to_string(),
                actual: "actual".to_string(),
            },
        ));
        for kind in [
            detail::DetailSectionKind::Input,
            detail::DetailSectionKind::Expected,
            detail::DetailSectionKind::Actual,
            detail::DetailSectionKind::Stderr,
        ] {
            app.toggle_detail_section(kind);
        }

        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            handle_key_event(
                &mut app,
                key(KeyCode::Char('d'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );

        assert!(app.debug_enabled());

        let request = received_run(&run_rx);

        assert_eq!(request.target, app.run_target(0));
        assert_eq!(request.language(), Language::Cpp);
        assert!(request.debug);
        for kind in [
            detail::DetailSectionKind::Input,
            detail::DetailSectionKind::Expected,
            detail::DetailSectionKind::Actual,
            detail::DetailSectionKind::Stderr,
        ] {
            assert!(!app.detail_fold_state().is_collapsed(kind), "{kind:?}");
        }

        assert!(
            handle_key_event(
                &mut app,
                key(KeyCode::Char('d'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );

        assert!(!app.debug_enabled());

        let request = received_run(&run_rx);
        assert!(!request.debug);
    }
    #[test]
    fn debug_toggle_does_not_rerun_python() {
        let mut app = app();

        app.source_changed(0, PathBuf::from("A.py"), Language::Python);

        let (run_tx, run_rx) = mpsc::channel();

        assert!(
            handle_key_event(
                &mut app,
                key(KeyCode::Char('d'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );

        assert!(app.debug_enabled());
        assert!(run_rx.try_recv().is_err());
    }

    #[test]
    fn save_debug_rerun_and_save_keep_monotonic_run_ids_and_latest_state() {
        let mut app = app();
        let (message_tx, message_rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();

        message_tx
            .send(Message::SourceChanged {
                problem: 0,
                path: PathBuf::from("A.cpp"),
                name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
            })
            .unwrap();
        assert!(handle_messages(&mut app, &message_rx, &run_tx).unwrap());

        assert!(
            handle_key_event(
                &mut app,
                key(KeyCode::Char('d'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );
        assert!(
            handle_key_event(
                &mut app,
                key(KeyCode::Char('r'), KeyEventKind::Press),
                &run_tx,
            )
            .unwrap()
        );

        message_tx
            .send(Message::SourceChanged {
                problem: 0,
                path: PathBuf::from("A.py"),
                name: crate::source_name::SourceName::primary_fixture("A", Language::Python),
            })
            .unwrap();
        assert!(handle_messages(&mut app, &message_rx, &run_tx).unwrap());

        let requests = received_runs(&run_rx);
        assert_eq!(requests.len(), 4);
        assert_eq!(
            requests
                .iter()
                .map(|request| request.run_id)
                .collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        assert_eq!(
            requests
                .iter()
                .map(|request| (request.language(), request.debug))
                .collect::<Vec<_>>(),
            [
                (Language::Cpp, false),
                (Language::Cpp, true),
                (Language::Cpp, true),
                (Language::Python, false),
            ]
        );

        let run = &app.current_problem().unwrap().run;
        assert_eq!(run.id, Some(4));
        assert_eq!(run.phase, app::RunPhase::Queued);
        assert_eq!(run.language(), Some(Language::Python));
        assert!(app.debug_enabled());

        assert!(!app.run_failed(0, 3, "stale failure".to_string()));
        assert_eq!(app.current_problem().unwrap().run.id, Some(4));
        assert_eq!(
            app.current_problem().unwrap().run.phase,
            app::RunPhase::Queued
        );
    }

    #[test]
    fn rapid_save_debug_and_rerun_requests_keep_monotonic_latest_state() {
        let mut app = app();
        let (message_tx, message_rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();

        for operation in 0..300 {
            match operation % 3 {
                0 => {
                    message_tx
                        .send(Message::SourceChanged {
                            problem: 0,
                            path: PathBuf::from("A.cpp"),
                            name: crate::source_name::SourceName::primary_fixture(
                                "A",
                                Language::Cpp,
                            ),
                        })
                        .unwrap();
                    assert!(handle_messages(&mut app, &message_rx, &run_tx).unwrap());
                }
                1 => assert!(
                    handle_key_event(
                        &mut app,
                        key(KeyCode::Char('d'), KeyEventKind::Press),
                        &run_tx,
                    )
                    .unwrap()
                ),
                _ => assert!(
                    handle_key_event(
                        &mut app,
                        key(KeyCode::Char('r'), KeyEventKind::Press),
                        &run_tx,
                    )
                    .unwrap()
                ),
            }
        }

        let requests = received_runs(&run_rx);
        assert_eq!(requests.len(), 300);
        assert_eq!(
            requests
                .iter()
                .map(|request| request.run_id)
                .collect::<Vec<_>>(),
            (1..=300).collect::<Vec<_>>()
        );
        assert!(requests.iter().all(|request| {
            request.target == app.run_target(0) && request.language() == Language::Cpp
        }));

        let latest = requests.last().unwrap();
        let run = &app.current_problem().unwrap().run;
        assert_eq!(run.id, Some(latest.run_id));
        assert_eq!(run.phase, app::RunPhase::Queued);
        assert_eq!(run.language(), Some(latest.language()));
        assert_eq!(latest.debug, app.debug_enabled());
    }
}
