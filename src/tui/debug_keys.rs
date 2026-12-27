//! What the keys of the Watch do to the debugging: `D`, and Esc and Tab on the sample that is
//! debugged. A click on a tab is like Tab.
//!
//! They get here only after everything else that takes keys. What they do depends on
//! [`DebugHub::target`] at that moment, not on what was drawn last, and not on the tab.
//!
//! The keys of the variables are the only ones that depend on both: `V` works where the variables
//! are or could be, and `[`, `]`, `H`, `J`, `K`, and `L` while they are visible.

use std::cell::RefCell;
use std::path::Path;
use std::time::{Duration, Instant};

use super::app::{CaseSelection, DetailMode, DetailTab, WatchApp};
use super::debug_hub::{DebugHub, Target};
use super::debug_values::Direction;
use super::debug_view::SampleId;
use super::terminal::{KeyCode, KeyEvent, KeyEventKind};
use super::{FrontendAction, SavedSource};
use crate::config::RunnerConfig;
use crate::language::Language;
use crate::model::Contest;
use crate::workspace::{SourceFileCheck, check_source_file};

/// The same key after less than this counts as held down. Both systems report a held key as one
/// that is pressed again and again, and nothing but the time tells the two apart.
///
/// `D` has more time than the others, because each one starts the debugging anew. Still both are
/// shorter than the longest delays before a key repeats that can be set (known limits in section 5
/// of INVARIANTS.md).
fn held_key_gap(code: KeyCode) -> Duration {
    Duration::from_millis(match code {
        KeyCode::Char('D') => 1200,
        _ => 700,
    })
}

/// Tells a key that is held down from one that is pressed again. It has to see every key, also those
/// that go to a dialog, and the time is that of handling them.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct HeldKeys {
    last: Option<(KeyCode, Instant)>,
    held: bool,
}

impl HeldKeys {
    /// Returns whether `key` is held down.
    pub(super) fn pressed(&mut self, key: KeyEvent, now: Instant) -> bool {
        let again = self.last.is_some_and(|(code, last)| {
            code == key.code && now.saturating_duration_since(last) < held_key_gap(code)
        });
        self.last = Some((key.code, now));
        self.held = again || key.kind == KeyEventKind::Repeat;
        self.held
    }

    /// Between two presses of a key there was a click.
    pub(super) fn clicked(&mut self) {
        *self = Self::default();
    }
}

/// After a problem or a source was selected: selects the sample that is debugged, if it is one of
/// that problem and that source. A problem without a selected source gets that of the target, unless
/// another one was used there last. Nothing is run. Returns whether the selection changed.
///
/// The Stress view stays, as it does when a file is opened.
pub(super) fn select_target(hub: &DebugHub, app: &mut WatchApp, destination: &Path) -> bool {
    let (Some(target), Some(index)) = (hub.target(), app.selected_problem()) else {
        return false;
    };
    let Some(problem) = app.current_problem() else {
        return false;
    };
    if target.contest_id() != app.contest_id()
        || target.task_id() != problem.task_id
        || problem.detail_mode != DetailMode::Samples
    {
        return false;
    }
    let name = target.source();
    let mut changed = false;
    match &problem.source {
        Some(source) if source.name() == name => {}
        Some(_) => return false,
        None => {
            // As after a save: opening a source would retire the User Input runs that wait for it.
            let labels = app.problems().iter().map(|problem| problem.index.as_str());
            if app.last_source(index).is_some_and(|last| last != *name)
                || !matches!(
                    check_source_file(destination, labels, name),
                    Ok(SourceFileCheck::Runnable)
                )
            {
                return false;
            }
            let source = SavedSource {
                target: app.run_target(index),
                path: destination.join(name.file_name()),
                name: name.clone(),
            };
            changed = app.select_saved_source(source, destination);
            if !changed {
                return false;
            }
        }
    }
    app.select_sample(target.sample().get()) || changed
}

/// What a key asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Request {
    Start,
    Stop,
    SwitchTab,
    ToggleVariables,
    /// The next array, or the one before.
    SelectArray {
        is_forward: bool,
    },
    MoveArray(Direction),
}

impl Request {
    /// Whether it does something each time that its key is pressed, however soon after the last time.
    /// To switch the tabs or the variables too often loses nothing.
    fn repeats(self) -> bool {
        match self {
            Self::SwitchTab
            | Self::ToggleVariables
            | Self::SelectArray { .. }
            | Self::MoveArray(_) => true,
            Self::Start | Self::Stop => false,
        }
    }
}

pub(super) struct DebugInput<'a> {
    pub(super) hub: &'a RefCell<DebugHub>,
    pub(super) keys: &'a mut HeldKeys,
    pub(super) contest: &'a Contest,
    pub(super) destination: &'a Path,
    pub(super) runner: &'a RunnerConfig,
    pub(super) now: Instant,
}

impl DebugInput<'_> {
    /// Takes `key` if it is one for the debugging. `used` tells that it already withdrew the
    /// deletion of a User Input: then it does nothing else, and `D` and Esc neither while they are
    /// held down.
    ///
    /// Returns whether the screen changes, or `None` for any other key.
    pub(super) fn handle(&mut self, app: &mut WatchApp, key: KeyEvent, used: bool) -> Option<bool> {
        let request = self.request(app, key)?;
        if used || (self.keys.held && !request.repeats()) {
            return Some(false);
        }
        match request {
            Request::Start => self.start(app),
            Request::Stop => self.stop(),
            Request::SwitchTab => {
                app.select_detail_tab(app.detail_tab().other());
            }
            Request::ToggleVariables => app.toggle_debug_values(),
            Request::SelectArray { is_forward } => {
                return Some(app.debug_values_mut().select_next(is_forward));
            }
            Request::MoveArray(direction) => {
                return Some((app.debug_values_mut()).move_selected(direction, self.now));
            }
        }
        Some(true)
    }

    /// A tab was clicked where it was drawn last. Returns whether the screen changes.
    pub(super) fn tab_clicked(&self, app: &mut WatchApp, tab: DetailTab) -> bool {
        self.is_on_target(app) && app.select_detail_tab(tab)
    }

    fn request(&self, app: &WatchApp, key: KeyEvent) -> Option<Request> {
        if let Some(request) = self.variables_request(app, key) {
            return Some(request);
        }
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if FrontendAction::from_shortcut(key) == Some(FrontendAction::DebugSample) {
            return Some(Request::Start);
        }
        let request = match key.code {
            KeyCode::Escape => Request::Stop,
            KeyCode::Tab
                if !key.modifiers.control && !key.modifiers.alt && !key.modifiers.super_key =>
            {
                Request::SwitchTab
            }
            _ => return None,
        };
        self.is_on_target(app).then_some(request)
    }

    fn variables_request(&self, app: &WatchApp, key: KeyEvent) -> Option<Request> {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
            || key.modifiers.control
            || key.modifiers.alt
            || key.modifiers.super_key
        {
            return None;
        }
        let KeyCode::Char(character) = key.code else {
            return None;
        };
        let request = match character {
            // As `s`: not for a repeat that the terminal tells as such.
            'V' if key.kind == KeyEventKind::Press => Request::ToggleVariables,
            '[' => Request::SelectArray { is_forward: false },
            ']' => Request::SelectArray { is_forward: true },
            'H' => Request::MoveArray(Direction::Left),
            'J' => Request::MoveArray(Direction::Down),
            'K' => Request::MoveArray(Direction::Up),
            'L' => Request::MoveArray(Direction::Right),
            _ => return None,
        };
        let has_variables = app.detail_tab() == DetailTab::Debug
            && self.is_on_target(app)
            && self.hub.borrow().may_have_values()
            && (request == Request::ToggleVariables || app.debug_values().is_visible());
        has_variables.then_some(request)
    }

    fn is_on_target(&self, app: &WatchApp) -> bool {
        let hub = self.hub.borrow();
        hub.target()
            .is_some_and(|target| SampleId::selected(app) == Some(SampleId::of(target)))
    }

    /// Debugs the selected sample from the build on, also if it is debugged already, or tells why
    /// not.
    pub(super) fn start(&mut self, app: &mut WatchApp) {
        let started = match self.selected(app) {
            Ok(target) => (self.hub.borrow_mut().start(target)).map_err(|ended| ended.to_string()),
            Err(reason) => Err(reason.to_owned()),
        };
        match started {
            Ok(()) => {
                app.debug_requested();
                app.debug_notice = None;
            }
            Err(reason) => app.debug_notice = Some(format!("Cannot debug: {reason}")),
        }
    }

    /// Ends what is debugged, or forgets what comes next or what is left, whatever is selected.
    pub(super) fn stop(&mut self) {
        self.hub.borrow_mut().dismiss();
    }

    /// The selected sample with the selected source, as they are now. Nothing takes their place.
    #[cfg(any(target_os = "macos", windows))]
    fn selected(&self, app: &WatchApp) -> Result<Target, &'static str> {
        use crate::debugger::{DebugTarget, StartRequest};
        use std::num::NonZeroUsize;

        let sample = selected_sample(app)?;
        let (Some(index), Some(state)) = (app.selected_problem(), app.current_problem()) else {
            return Err(NO_PROBLEM);
        };
        let problem = (self.contest.problems.iter()).find(|it| it.task_id == state.task_id);
        let (Some(problem), Some(source)) = (problem, state.source.as_ref()) else {
            return Err(NO_SOURCE);
        };
        let request = StartRequest {
            target: DebugTarget {
                contest_directory: self.destination.to_path_buf(),
                contest_id: self.contest.contest_id.clone(),
                labels: (self.contest.problems.iter())
                    .map(|problem| problem.index.clone())
                    .collect(),
                problem: problem.clone(),
                source: source.name().clone(),
            },
            sample: NonZeroUsize::MIN.saturating_add(sample),
            runner: self.runner.clone(),
        };
        Ok(Target::new(app.run_target(index), request))
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn selected(&self, app: &WatchApp) -> Result<Target, &'static str> {
        let _ = (self.contest, self.destination, self.runner);
        Err(selected_sample(app).err().unwrap_or(NO_SOURCE))
    }
}

const NO_PROBLEM: &str = "no selected problem";
const NO_SOURCE: &str = "no source file is selected yet";

/// Why this system debugs nothing at all.
#[cfg(any(target_os = "macos", windows))]
const UNSUPPORTED: Option<&str> = None;
#[cfg(not(any(target_os = "macos", windows)))]
const UNSUPPORTED: Option<&str> = Some(crate::debugger::UNAVAILABLE);

/// Why the selection of `app` cannot be debugged.
pub(super) fn refusal(app: &WatchApp) -> Option<&'static str> {
    selected_sample(app).err()
}

/// The index of the selected sample, or why it cannot be debugged.
fn selected_sample(app: &WatchApp) -> Result<usize, &'static str> {
    selected_sample_on(app, UNSUPPORTED)
}

pub(super) fn selected_sample_on(
    app: &WatchApp,
    unsupported: Option<&'static str>,
) -> Result<usize, &'static str> {
    if let Some(reason) = unsupported {
        return Err(reason);
    }
    let problem = app.current_problem().ok_or(NO_PROBLEM)?;
    let source = problem.source.as_ref().ok_or(NO_SOURCE)?;
    if source.language() != Language::Cpp {
        return Err("only C++ is supported");
    }
    if app.saved_view_enabled && !source.name().is_primary() {
        return Err("Cross-Contest Watch debugs only the main source of a problem");
    }
    if problem.detail_mode != DetailMode::Samples {
        return Err("select a sample first");
    }
    match app.case_selection() {
        Some(CaseSelection::Test(index)) if index < problem.sample_cases => Ok(index),
        Some(CaseSelection::Test(_)) => Err("a Stress case cannot be debugged"),
        Some(CaseSelection::UserInput(_)) => Err("a User Input cannot be debugged"),
        None => Err("no samples"),
    }
}
