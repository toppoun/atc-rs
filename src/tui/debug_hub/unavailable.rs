//! [`DebugHub`] for the systems without a debugger: nothing is ever debugged, so nothing is held,
//! and nothing has to be waited for. There is no [`Target`] either, so nothing can be asked for.

use std::fmt;
use std::num::NonZeroUsize;
use std::time::Instant;

use crate::source_name::SourceName;
use crate::tui::message::DebugHolds;

/// What to debug: nothing.
#[derive(Debug, Clone)]
pub(crate) enum Target {}

#[allow(dead_code)]
impl Target {
    pub(crate) fn contest_id(&self) -> &str {
        match *self {}
    }

    pub(crate) fn task_id(&self) -> &str {
        match *self {}
    }

    pub(crate) fn source(&self) -> &SourceName {
        match *self {}
    }

    pub(crate) fn sample(&self) -> NonZeroUsize {
        match *self {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GenerationEnded {}

impl fmt::Display for GenerationEnded {
    fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {}
    }
}

#[derive(Default)]
pub(crate) struct DebugHub {
    holds: DebugHolds,
}

#[allow(dead_code)]
impl DebugHub {
    pub(crate) fn holds(&self) -> DebugHolds {
        self.holds.clone()
    }

    pub(crate) fn is_active(&self) -> bool {
        false
    }

    pub(crate) fn target(&self) -> Option<&Target> {
        None
    }

    pub(crate) fn ending(&self) -> Option<&Target> {
        None
    }

    pub(crate) fn start(&mut self, target: Target, _now: Instant) -> Result<(), GenerationEnded> {
        match target {}
    }

    pub(crate) fn restart(&mut self, target: Target, _now: Instant) -> Result<(), GenerationEnded> {
        match target {}
    }

    pub(crate) fn dismiss(&mut self) {}

    pub(crate) fn source_changed(
        &mut self,
        _contest_id: &str,
        _task_id: &str,
        _source: &SourceName,
        _now: Instant,
    ) {
    }

    pub(crate) fn leave_all(&mut self) {}

    pub(crate) fn leave_contest(&mut self, _contest_id: &str) {}

    pub(crate) fn request_exit(&mut self) {}

    pub(crate) fn force_end(&mut self) {}

    pub(crate) fn poll(&mut self, _now: Instant) {}
}
