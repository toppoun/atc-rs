//! What the screen shows of the debugging, in its words.
//!
//! [`DebugView`] is made from the [`DebugHub`] right before each drawing. The keys do not use it:
//! what they do is decided by the hub itself (`debug_keys`), because several of them can come before
//! the next drawing.

use std::borrow::Cow;

use super::app::{CaseSelection, DetailMode, ProblemState, WatchApp};
use super::debug_hub::{DebugHub, Target};
#[cfg(any(target_os = "macos", windows))]
use {
    super::debug_hub::{Current, CurrentState, Followed, RunKey, SourceState},
    crate::debugger::{
        Completion, DebugCase, DebuggerError, EditorUnavailable, EndKind, EndReason, NOT_COMPILED,
        Phase, PrepareStep, SessionSnapshot,
    },
    std::fmt::Write,
    std::sync::Arc,
};

/// Shown while [`DebugView::warning`]. The terminal gets the whole explanation after the end of atc.
pub(super) const WARNING: &str =
    "An earlier debugged program may still be running. Tests still work.";

/// A sample with the source that it is debugged with, whatever the generation of its contest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SampleId {
    contest_id: String,
    task_id: String,
    /// The file name.
    source: String,
    /// From 1.
    number: usize,
}

impl SampleId {
    pub(super) fn of(target: &Target) -> Self {
        Self {
            contest_id: target.contest_id().into(),
            task_id: target.task_id().into(),
            source: target.source().file_name().into(),
            number: target.sample().get(),
        }
    }

    /// The official sample that is selected in the Watch, with the selected source.
    pub(super) fn selected(app: &WatchApp) -> Option<Self> {
        let problem = app.current_problem()?;
        let Some(CaseSelection::Test(index)) = app.case_selection() else {
            return None;
        };
        if problem.detail_mode != DetailMode::Samples || index >= problem.sample_cases {
            return None;
        }
        Some(Self {
            contest_id: app.contest_id().into(),
            task_id: problem.task_id.clone(),
            source: problem.source.as_ref()?.name().file_name().into(),
            number: index + 1,
        })
    }

    /// Whether both are samples of the same source.
    pub(super) fn has_source_of(&self, other: &Self) -> bool {
        self.contest_id == other.contest_id
            && self.task_id == other.task_id
            && self.source == other.source
    }

    /// Whether `app` shows its problem, with whatever source and sample.
    fn is_of_problem(&self, app: &WatchApp) -> bool {
        self.contest_id == app.contest_id()
            && (app.current_problem()).is_some_and(|problem| problem.task_id == self.task_id)
    }

    fn is_of(&self, contest_id: &str, problem: &ProblemState) -> bool {
        self.contest_id == contest_id
            && self.task_id == problem.task_id
            && (problem.source.as_ref())
                .is_some_and(|source| source.name().file_name() == self.source)
    }
}

/// How a part of the title is coloured.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))] // Nothing has one there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    /// Something goes on that will be over soon, or that needs a look.
    Active,
    /// The program can be debugged now.
    Debugging,
    Failed,
    Plain,
    /// It needs nobody.
    Faint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TitlePart {
    pub(super) text: String,
    pub(super) tone: Tone,
    /// Stands behind the text with [`MARK_TONE`].
    pub(super) mark: Option<&'static str>,
}

/// Of what [`DebugDetail::mark`] tells.
pub(super) const MARK_TONE: Tone = Tone::Active;

/// How much the top line has room for, from the most to the least.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TitleForm {
    Full,
    /// Without what is told about the source.
    Unmarked,
    /// What is ending has no name either if something follows it.
    Short,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct DebugView {
    target: Option<TargetView>,
    /// The name of what atc is ending now.
    stopping: Option<String>,
    /// Something of an earlier session may still run.
    pub(super) warning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TargetView {
    sample: SampleId,
    name: String,
    state: &'static str,
    tone: Tone,
    /// Only its result is left.
    over: bool,
    /// What is wrong with its source.
    mark: Option<&'static str>,
    #[cfg(any(target_os = "macos", windows))]
    kept: Kept,
}

/// What the details are made from when they are drawn. It is shared with the hub, so comparing it
/// with what was there before costs little.
#[cfg(any(target_os = "macos", windows))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    notes: Vec<Arc<str>>,
    case: Option<Arc<DebugCase>>,
    run: Option<RunKey>,
    outcome: Option<Outcome>,
}

#[cfg(any(target_os = "macos", windows))]
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Ended(Arc<Completion>),
    NotStarted(Arc<str>),
    GenerationEnded,
}

/// What the details of the target tell, in their order.
pub(super) struct DebugDetail<'a> {
    pub(super) state: Cow<'static, str>,
    pub(super) tone: Tone,
    /// The program is not that of the source any more, or atc could not find out.
    pub(super) mark: Option<&'static str>,
    pub(super) notes: Vec<&'a str>,
    /// Why it ended, if that is not clear from the state.
    pub(super) reason: Option<String>,
    pub(super) compiler_output: Option<&'a str>,
    /// The input and the expected output that the program gets. Not before they are fixed.
    pub(super) case: Option<(&'a str, &'a str)>,
}

impl DebugView {
    /// `contest_id` is the contest that is shown.
    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn of(hub: &DebugHub, contest_id: &str) -> Self {
        let target = hub.current().map(|current| {
            let (state, tone, over) = state(&current.state);
            TargetView {
                sample: SampleId::of(current.target),
                name: name(current.target, contest_id),
                state,
                tone,
                over,
                mark: match current.source {
                    SourceState::Current => None,
                    SourceState::Outdated => Some("(outdated)"),
                    SourceState::Unverified => Some("(source not checked)"),
                },
                kept: Kept::of(&current),
            }
        });
        Self {
            target,
            stopping: hub.ending().map(|target| name(target, contest_id)),
            warning: hub.has_warnings(),
        }
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    pub(crate) fn of(_: &DebugHub, _: &str) -> Self {
        Self::default()
    }

    /// The sample that has the mark, and the tabs when it is selected.
    pub(super) fn target(&self) -> Option<&SampleId> {
        self.target.as_ref().map(|target| &target.sample)
    }

    /// Whether only the result of [`Self::target`] is left.
    pub(super) fn is_over(&self) -> bool {
        self.target.as_ref().is_some_and(|target| target.over)
    }

    /// The number of the sample of `problem` that is the target, with the source that is selected.
    pub(super) fn target_in(&self, contest_id: &str, problem: &ProblemState) -> Option<usize> {
        self.target()
            .filter(|sample| sample.is_of(contest_id, problem))
            .map(|sample| sample.number)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(super) fn detail(&self) -> Option<DebugDetail<'_>> {
        self.target.as_ref().map(TargetView::detail)
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    pub(super) fn detail(&self) -> Option<DebugDetail<'_>> {
        None
    }

    /// The run whose output belongs to [`Self::detail`].
    #[cfg(any(target_os = "macos", windows))]
    pub(super) fn run(&self) -> Option<RunKey> {
        self.target.as_ref()?.kept.run
    }

    /// Whether the details of the target are the same as in `other`.
    pub(super) fn has_target_of(&self, other: &Self) -> bool {
        self.target == other.target
    }

    /// The parts that the top line gets while `app` shows its problem. Without debugging there are
    /// none. A result is told only beside its own problem: it is over, and nobody waits for it.
    pub(super) fn title(&self, app: &WatchApp, form: TitleForm) -> Vec<TitlePart> {
        let stopping = self.stopping.as_ref().map(|name| TitlePart {
            text: if form == TitleForm::Short && self.target.is_some() {
                "Stopping".into()
            } else {
                format!("Stopping {name}")
            },
            tone: Tone::Faint,
            mark: None,
        });
        let target = (self.target.as_ref())
            .filter(|target| !target.over || target.sample.is_of_problem(app))
            .map(|target| TitlePart {
                text: format!("▶ {} {}", target.state, target.name),
                tone: target.tone,
                mark: target.mark.filter(|_| form == TitleForm::Full),
            });
        stopping.into_iter().chain(target).collect()
    }
}

#[cfg(any(target_os = "macos", windows))]
impl Kept {
    fn of(current: &Current<'_>) -> Self {
        let followed = current.followed;
        Self {
            notes: followed.map(|it| it.notes().to_vec()).unwrap_or_default(),
            case: followed.and_then(Followed::case),
            run: followed.and_then(Followed::run),
            outcome: match &current.state {
                CurrentState::Next | CurrentState::Running(_) => None,
                CurrentState::Ended(completion) => Some(Outcome::Ended((*completion).clone())),
                CurrentState::NotStarted(reason) => Some(Outcome::NotStarted((*reason).clone())),
                CurrentState::GenerationEnded => Some(Outcome::GenerationEnded),
            },
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
impl TargetView {
    fn detail(&self) -> DebugDetail<'_> {
        let (state, reason, compiler_output) = match &self.kept.outcome {
            None => (self.state.into(), None, None),
            Some(Outcome::Ended(completion)) => self.ended_detail(completion),
            Some(Outcome::NotStarted(reason)) => {
                (self.state.into(), Some(reason.to_string()), None)
            }
            Some(Outcome::GenerationEnded) => (
                self.state.into(),
                Some(super::debug_hub::GenerationEnded.to_string()),
                None,
            ),
        };
        DebugDetail {
            state,
            tone: self.tone,
            mark: self.mark,
            notes: self.kept.notes.iter().map(|note| &**note).collect(),
            reason,
            compiler_output,
            case: (self.kept.case.as_ref())
                .map(|case| (case.input.as_str(), case.expected.as_str())),
        }
    }

    fn ended_detail<'a>(
        &self,
        completion: &'a Completion,
    ) -> (Cow<'static, str>, Option<String>, Option<&'a str>) {
        if let EndReason::NotPrepared(DebuggerError::Build {
            message, output, ..
        }) = &completion.reason
        {
            let output = Some(output.trim_end()).filter(|output| !output.is_empty());
            return match message.as_str() {
                NOT_COMPILED if output.is_some() => ("Compile Error".into(), None, output),
                NOT_COMPILED => ("Compile Error".into(), Some(message.clone()), None),
                _ => (self.state.into(), Some(for_the_watch(message)), output),
            };
        }
        let reason = Some(reason(&completion.reason));
        match completion.kind {
            EndKind::Finished => ("Exited (exit code 0)".into(), None, None),
            EndKind::RuntimeError { exit_code } => {
                let state = format!("Runtime Error (exit code {exit_code})");
                (state.into(), None, None)
            }
            EndKind::StartFailed => (self.state.into(), reason, None),
            EndKind::StoppedInEditor | EndKind::EndedByCaller | EndKind::Unidentified => {
                ("Ended, but atc could not confirm why".into(), reason, None)
            }
        }
    }
}

/// Why a session ended, for someone who pressed a key in the Watch. The words of the debugger are
/// those of a command in a terminal.
#[cfg(any(target_os = "macos", windows))]
fn reason(reason: &EndReason) -> String {
    match reason {
        EndReason::NotPrepared(DebuggerError::Editor(error)) => editor_unavailable(error),
        _ => for_the_watch(&reason.to_string()),
    }
}

#[cfg(any(target_os = "macos", windows))]
fn for_the_watch(reason: &str) -> String {
    reason
        .replace("run the command again", "press D again")
        .replace("start the debugger again", "press D again")
}

#[cfg(any(target_os = "macos", windows))]
fn editor_unavailable(error: &EditorUnavailable) -> String {
    let open = |contest: &std::path::Path| {
        format!(
            "No VS Code window has this contest open.\n\
             Open {} (or a folder that contains it)\n\
             in VS Code, then press D again.",
            contest.display()
        )
    };
    let install = crate::debugger::INSTALL_EDITOR_EXTENSION;
    match error {
        EditorUnavailable::NotInstalled => format!(
            "The atc debugger extension for VS Code was not found.\n\
             It is not published. Install it from a copy of the atc-rs repository:\n  \
             {install}"
        ),
        EditorUnavailable::NotRunning { contest } => {
            let mut text = open(contest);
            // There the extension needs atc before it can tell that it runs.
            if cfg!(windows) {
                let _ = write!(
                    text,
                    "\n\nIf it is open there already, see the output \"atc Debugger\" in VS Code."
                );
            }
            text
        }
        EditorUnavailable::OtherWorkspace { contest } => open(contest),
        EditorUnavailable::Incompatible { extension, .. } => format!(
            "The atc debugger extension {extension} does not match this atc.\n\
             Install both again from one copy of the atc-rs repository:\n  \
             {install}\n\
             Then reload the VS Code windows and press D again."
        ),
    }
}

/// `D #2`, with the file name if that is not the main source of its problem, and with the contest
/// if that is not `contest_id`.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))] // Nothing has one there.
fn name(target: &Target, contest_id: &str) -> String {
    let source = target.source();
    let source = if source.is_primary() {
        source.index()
    } else {
        source.file_name()
    };
    let number = target.sample();
    if target.contest_id() == contest_id {
        format!("{source} #{number}")
    } else {
        format!("{} {source} #{number}", target.contest_id())
    }
}

/// The name without the contest.
pub(super) fn short_name(target: &Target) -> String {
    name(target, target.contest_id())
}

/// The word for a state, and whether only the result is left.
#[cfg(any(target_os = "macos", windows))]
fn state(state: &CurrentState<'_>) -> (&'static str, Tone, bool) {
    match state {
        CurrentState::Next => ("Next", Tone::Active, false),
        CurrentState::Running(snapshot) => {
            let word = running(snapshot);
            let tone = if word == DEBUGGING {
                Tone::Debugging
            } else {
                Tone::Active
            };
            (word, tone, false)
        }
        CurrentState::Ended(completion) => {
            let (word, tone) = ended(completion);
            (word, tone, true)
        }
        CurrentState::NotStarted(_) => ("Debug failed", Tone::Failed, true),
        CurrentState::GenerationEnded => ("Debug ended", Tone::Plain, true),
    }
}

#[cfg(any(target_os = "macos", windows))]
const DEBUGGING: &str = "Debugging";

#[cfg(any(target_os = "macos", windows))]
fn running(snapshot: &SessionSnapshot) -> &'static str {
    match snapshot.phase {
        Phase::Preparing(PrepareStep::Checking) => "Checking",
        Phase::Preparing(PrepareStep::WaitingForEarlier) => "Waiting for an earlier session",
        Phase::Preparing(PrepareStep::Building) => "Building",
        Phase::WaitingForEditor => "Waiting for VS Code",
        Phase::StartingDebugger => "Starting",
        // The first run. Before a later one, after a Restart in the editor, it stays as it was.
        Phase::Launching(_) if snapshot.run.is_none() => "Starting",
        Phase::Launching(_) | Phase::Running(_) | Phase::BetweenRuns => DEBUGGING,
        // Not because atc asked for it: then it is no target any more.
        Phase::Ending { .. } | Phase::Reclaiming { .. } | Phase::Completed => "Finishing",
    }
}

#[cfg(any(target_os = "macos", windows))]
fn ended(completion: &Completion) -> (&'static str, Tone) {
    match completion.kind {
        EndKind::Finished => ("Exited", Tone::Plain),
        EndKind::RuntimeError { .. } => ("Runtime Error", Tone::Failed),
        EndKind::StartFailed => ("Debug failed", Tone::Failed),
        // The first two leave no result.
        EndKind::StoppedInEditor | EndKind::EndedByCaller | EndKind::Unidentified => {
            ("Ended", Tone::Plain)
        }
    }
}
