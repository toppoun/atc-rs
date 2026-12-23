//! [`DebugHub`] for the systems without a debugger: nothing is ever debugged, so nothing is held,
//! and nothing has to be waited for. What starts a session is not here, because its request does
//! not exist on these systems either.

use std::time::Instant;

use crate::source_name::SourceName;
use crate::tui::message::DebugHolds;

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
