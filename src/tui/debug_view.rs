//! What the screen shows of the debugging, in its words.
//!
//! [`DebugView`] is made from the [`DebugHub`] right before each drawing. The keys do not use it:
//! what they do is decided by the hub itself (`debug_keys`), because several of them can come before
//! the next drawing.

use super::app::{CaseSelection, DetailMode, ProblemState, WatchApp};
use super::debug_hub::{DebugHub, Target};
#[cfg(any(target_os = "macos", windows))]
use {
    super::debug_hub::CurrentState,
    crate::debugger::{Completion, EndKind, Phase, PrepareStep, SessionSnapshot},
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
    /// Something goes on.
    Active,
    Failed,
    Plain,
    /// It needs nobody.
    Faint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TitlePart {
    pub(super) text: String,
    pub(super) tone: Tone,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct DebugView {
    target: Option<TargetView>,
    /// The name of what atc is ending now.
    stopping: Option<String>,
    /// The task ID and the file name of the source of this contest whose tests wait for the end.
    held: Option<(String, String)>,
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
    unverified: bool,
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
                unverified: current.unverified,
            }
        });
        let held = hub.holds().held_source();
        Self {
            target,
            stopping: hub.ending().map(|target| name(target, contest_id)),
            held: held
                .filter(|(held, ..)| **held == *contest_id)
                .map(|(_, task_id, source)| (task_id.to_string(), source.file_name().into())),
            warning: hub.has_warnings(),
        }
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    pub(crate) fn of(_: &DebugHub, _: &str) -> Self {
        Self::default()
    }

    /// What `r` and Esc act on when it is selected, and what the mark is at.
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

    /// Whether the normal tests of `source` wait until its debugging is over.
    pub(super) fn holds_tests_of(&self, task_id: &str, source: &str) -> bool {
        self.held
            .as_ref()
            .is_some_and(|(task, file)| task == task_id && file == source)
    }

    /// The parts that the top line gets. Without debugging there are none. In the short form, what
    /// is ending has no name if something follows it.
    pub(super) fn title(&self, short: bool) -> Vec<TitlePart> {
        let stopping = self.stopping.as_ref().map(|name| TitlePart {
            text: if short && self.target.is_some() {
                "Stopping".into()
            } else {
                format!("Stopping {name}")
            },
            tone: Tone::Faint,
        });
        let target = self.target.as_ref().map(|target| TitlePart {
            text: format!(
                "▶ {} {}{}",
                target.state,
                target.name,
                if target.unverified {
                    " (source not checked)"
                } else {
                    ""
                }
            ),
            tone: target.tone,
        });
        stopping.into_iter().chain(target).collect()
    }
}

/// `D #2`, with the file name if that is not the main source of its problem, and with the contest
/// if that is not `contest_id`.
#[cfg(any(target_os = "macos", windows))]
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

/// The word for a state, and whether only the result is left.
#[cfg(any(target_os = "macos", windows))]
fn state(state: &CurrentState<'_>) -> (&'static str, Tone, bool) {
    match state {
        CurrentState::Next => ("Next", Tone::Active, false),
        CurrentState::Running(snapshot) => (running(snapshot), Tone::Active, false),
        CurrentState::Ended(completion) => {
            let (word, tone) = ended(completion);
            (word, tone, true)
        }
        CurrentState::NotStarted(_) => ("Debug failed", Tone::Failed, true),
        CurrentState::GenerationEnded => ("Debug ended", Tone::Plain, true),
    }
}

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
        Phase::Launching(_) | Phase::Running(_) | Phase::BetweenRuns => "Debugging",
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
