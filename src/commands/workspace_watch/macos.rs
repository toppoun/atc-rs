use super::{WatchIndex, WorkspaceRegistration};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const REGISTRATION_RETRY: Duration = Duration::from_secs(1);

type Paths = BTreeMap<PathBuf, WorkspaceRegistration>;

#[derive(Default)]
pub(super) struct Registrations {
    pub(super) anchors: Paths,
    failed: BTreeMap<PathBuf, FailedRegistration>,
    last_error: String,
}

struct FailedRegistration {
    registration: WorkspaceRegistration,
    retry_at: Instant,
}

impl Registrations {
    pub(super) fn retry_due(&self, now: Instant) -> bool {
        self.failed.values().any(|entry| entry.retry_at <= now)
    }

    #[cfg(test)]
    pub(super) fn make_retries_due_for_test(&mut self) {
        let now = Instant::now();
        for entry in self.failed.values_mut() {
            entry.retry_at = now;
        }
    }

    pub(super) fn failed_epoch(&self, path: &Path, epoch: u64) -> bool {
        self.failed
            .get(path)
            .is_some_and(|entry| entry.registration.epoch == Some(epoch))
    }

    pub(super) fn warning(&self) -> Option<String> {
        let count = self.failed.len();
        (count != 0).then(|| {
            format!(
                "{count} FSEvents registrations pending retry: {}",
                self.last_error
            )
        })
    }
}

impl WatchIndex {
    pub(super) fn sync_macos_registrations(&mut self, selected: Option<&str>) -> io::Result<bool> {
        if self.is_stopping() {
            return Ok(false);
        }
        // Keep the anchors and already-confirmed logical watches throughout background
        // initialization. Batch the new background watches once their baselines are done.
        // An Open may take its Contest's baselines and register it ahead of that batch.
        let batch_ready = !self.has_init_work();
        let baselining = self.baselining_epochs();
        let state = &mut self.macos_registrations;
        let mut desired = state.anchors.clone();
        for (id, contest) in &self.contests {
            let path = &contest.directory;
            let registration = &contest.registration;
            if !baselining.contains(&contest.epoch)
                && (batch_ready
                    || selected == Some(id.as_str())
                    || self.installed.get(path) == Some(registration)
                    || state.failed.contains_key(path))
            {
                desired.insert(path.clone(), registration.clone());
            }
        }

        // A failed registration's delay belongs to its exact identity and epoch. Drop it
        // when discovery retires that generation, even if a new one uses the same path.
        state
            .failed
            .retain(|path, entry| desired.get(path) == Some(&entry.registration));
        let now = Instant::now();
        // Retry one failed path per update. A permanently bad path must not keep other
        // missing registrations in a batch that fails before the backend can visit them.
        let retry = state
            .failed
            .iter()
            .filter(|(_, entry)| entry.retry_at <= now)
            .min_by_key(|(_, entry)| entry.retry_at)
            .map(|(path, _)| path);
        desired.retain(|path, _| !state.failed.contains_key(path) || retry == Some(path));
        if self.installed == desired {
            return Ok(false);
        }

        let mut applicable = desired.clone();
        applicable.retain(|path, registration| {
            if self.installed.get(path) == Some(registration) {
                return true;
            }
            let live = crate::workspace::contest_directory_identity(path);
            if live.is_ok_and(|identity| identity == registration.identity) {
                return true;
            }
            state.last_error = format!(
                "FSEvents directory changed before registration: {}",
                path.display()
            );
            // Discover the current owner on the next topology turn.
            self.topology_dirty = true;
            false
        });
        self.file_watcher.replace_registrations(
            &mut self.installed,
            &applicable,
            &self.stop,
            |error| state.last_error = error,
        )?;
        let retry_at = Instant::now() + REGISTRATION_RETRY;
        for (path, registration) in desired {
            if self.installed.get(&path) == Some(&registration) {
                state.failed.remove(&path);
            } else {
                state.failed.insert(
                    path,
                    FailedRegistration {
                        registration,
                        retry_at,
                    },
                );
            }
        }
        Ok(true)
    }

    pub(super) fn ensure_macos_ready(&self, id: &str) -> io::Result<()> {
        if let Some(contest) = self.contests.get(id)
            && self.installed.get(&contest.directory) != Some(&contest.registration)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "FSEvents registration for {id} is not ready; retry Open after the watch warning clears"
                ),
            ));
        }
        Ok(())
    }
}
