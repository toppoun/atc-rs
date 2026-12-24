//! What a watcher tells the interactive debugging about saves.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::source_name::SourceName;

/// The one source that the debugging wants to know about, and whether that may have been saved or
/// removed since it was asked last.
///
/// The hub of the debugging and the watcher of the same Workspace runtime share it, on two threads.
/// However many saves there are, no more than one mark is kept: the hub looks at the source itself,
/// so a mark too many does no harm.
#[derive(Debug, Clone, Default)]
pub(crate) struct DebuggedSource(Arc<Mutex<Option<Wanted>>>);

#[derive(Debug)]
struct Wanted {
    contest_id: String,
    /// Its name in the directory of the contest.
    file_name: String,
    changed: bool,
}

impl DebuggedSource {
    /// Wants the marks of this source and of no other. Keeps the mark of a source that was wanted
    /// already.
    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))] // Nothing is debugged.
    pub(crate) fn want(&self, wanted: Option<(&str, &SourceName)>) {
        let mut state = self.lock();
        let kept = match (&*state, wanted) {
            (Some(kept), Some((contest_id, source))) => kept.is(contest_id, source),
            (None, None) => true,
            _ => false,
        };
        if !kept {
            *state = wanted.map(|(contest_id, source)| Wanted {
                contest_id: contest_id.into(),
                file_name: source.file_name().into(),
                changed: false,
            });
        }
    }

    /// Whether it was marked since the last call.
    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))] // Nothing is debugged.
    pub(crate) fn take_changed(&self) -> bool {
        (self.lock().as_mut()).is_some_and(|wanted| std::mem::take(&mut wanted.changed))
    }

    /// `source` of a contest may have been saved or removed. Call it when that is there to be read.
    pub(crate) fn changed(&self, contest_id: &str, source: &SourceName) {
        if let Some(wanted) = &mut *self.lock()
            && wanted.is(contest_id, source)
        {
            wanted.changed = true;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Wanted>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Wanted {
    fn is(&self, contest_id: &str, source: &SourceName) -> bool {
        self.contest_id == contest_id && self.file_name == source.file_name()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_wanted_source_is_marked_and_the_mark_is_taken_once() {
        let source = |name: &str| SourceName::fixture(&["A", "B"], name);
        let (a, b, alternate) = (source("A.cpp"), source("B.cpp"), source("A.2.cpp"));
        let hub = DebuggedSource::default();
        let watcher = hub.clone();
        watcher.changed("abc123", &a);
        assert!(!hub.take_changed(), "nothing is wanted");

        hub.want(Some(("abc123", &a)));
        assert!(!hub.take_changed(), "it was marked before");
        watcher.changed("abc123", &b);
        watcher.changed("abc123", &alternate);
        watcher.changed("abc124", &a);
        assert!(!hub.take_changed());
        for _ in 0..3 {
            watcher.changed("abc123", &a);
        }
        // Asking for the same again loses nothing.
        hub.want(Some(("abc123", &a)));
        assert!(hub.take_changed());
        assert!(!hub.take_changed());

        // The mark of another one, or of nothing, is not that of the next.
        for next in [Some(("abc123", &b)), Some(("abc124", &a)), None] {
            hub.want(Some(("abc123", &a)));
            watcher.changed("abc123", &a);
            hub.want(next);
            assert!(!hub.take_changed());
            hub.want(Some(("abc123", &a)));
            assert!(!hub.take_changed());
        }
    }
}
