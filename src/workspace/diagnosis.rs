use super::{
    CapDir, ContestMetadataHealth, ContestRecoveryError, ContestTaskSnapshot, ExplicitContestRoute,
    MAX_CONTEST_METADATA_BYTES, PhysicalDirectoryIdentity, SampleLayoutError, UnownedTestEntry,
    contest_directory_exists, find_unowned_test_entry, inspect_contest_metadata_text,
    inspect_contest_recovery_state, metadata_contest_owner, open_contest_destination_nofollow,
    open_managed_directory, open_tests_identity, opened_directory_identity, problem_indices,
    validate_path_component, visit_problem_sample_pairs,
};
use crate::model::{Contest, Problem};
use crate::safe_file;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ContestDiagnosis {
    Healthy {
        contest: Contest,
        samples: SampleVerification,
    },
    RepairRequired(RepairReason),
    MigrationRequired(MigrationReason),
    Blocked(BlockReason),
    MissingDirectory,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SampleVerification {
    /// File names, pairs, counts and UTF-8 were checked against the local manifest.
    /// The sample text was not compared with AtCoder.
    StructureOnly,
    /// Workspace watch registration checked ownership, recovery, the manifest and the
    /// tests directory entry only. Sample files are checked by
    /// [`verify_watch_samples`] before the contest is used.
    Deferred,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MetadataIssue {
    Missing,
    Invalid,
    Repairable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RepairReason {
    Metadata(MetadataIssue),
    TestsDirectoryMissing,
    ProblemTestsDirectoryMissing {
        index: String,
    },
    SampleLayout {
        index: String,
        issue: SampleLayoutError,
    },
    SampleCountMismatch {
        index: String,
        expected: usize,
        found: usize,
    },
    InvalidSamples {
        index: String,
    },
}

impl RepairReason {
    pub(crate) fn description(&self) -> String {
        match self {
            Self::Metadata(issue) => format!("contest metadata needs repair ({issue:?})"),
            Self::TestsDirectoryMissing => "tests directory is missing".into(),
            Self::ProblemTestsDirectoryMissing { index } => {
                format!("tests for problem {index} are missing")
            }
            Self::SampleLayout { index, issue } => {
                format!("problem {index} has an invalid sample layout ({issue:?})")
            }
            Self::SampleCountMismatch {
                index,
                expected,
                found,
            } => format!("problem {index} has {found} sample pairs; expected {expected}"),
            Self::InvalidSamples { index } => format!("problem {index} has invalid samples"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MigrationReason {
    /// The schema needs separate handling before the contest can be refreshed.
    UnsupportedVersion(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BlockReason {
    InvalidContestId,
    ContestIdMismatch { actual: String },
    MetadataOwnershipUnknown,
    UnsafeMetadata,
    TestsOwnershipUnknown(MetadataIssue),
    UnownedTestsEntry { path: PathBuf },
    UnsafeEntry { path: PathBuf },
    RecoveryRequired { path: PathBuf },
    Filesystem { path: PathBuf, kind: io::ErrorKind },
}

impl BlockReason {
    pub(crate) fn error_details(&self) -> (io::ErrorKind, String) {
        match self {
            Self::InvalidContestId => (io::ErrorKind::InvalidInput, "invalid contest ID".into()),
            Self::ContestIdMismatch { actual } => (
                io::ErrorKind::InvalidData,
                format!("contest ID mismatch: metadata contains {actual:?}"),
            ),
            Self::MetadataOwnershipUnknown => (
                io::ErrorKind::InvalidData,
                "cannot confirm ownership of existing contest metadata".into(),
            ),
            Self::UnsafeMetadata => (io::ErrorKind::InvalidData, "unsafe contest metadata".into()),
            Self::TestsOwnershipUnknown(_) => (
                io::ErrorKind::InvalidData,
                "cannot confirm ownership of existing tests".into(),
            ),
            Self::UnownedTestsEntry { path } => (
                io::ErrorKind::InvalidData,
                format!("unowned entry in tests: {}", path.display()),
            ),
            Self::UnsafeEntry { path } => (
                io::ErrorKind::InvalidInput,
                format!("unsafe filesystem entry: {}", path.display()),
            ),
            Self::RecoveryRequired { path } => (
                io::ErrorKind::InvalidData,
                format!("contest update requires recovery check: {}", path.display()),
            ),
            Self::Filesystem { path, kind } => {
                (*kind, format!("cannot inspect {}: {kind}", path.display()))
            }
        }
    }
}

/// Inspect an already-resolved contest destination. Enclosing workspace routing is the
/// caller's responsibility. This read-only scan does not lock or authorize a later write.
pub(crate) fn diagnose_contest(destination: &Path, contest_id: &str) -> ContestDiagnosis {
    inspect(destination, contest_id).unwrap_or_else(ContestDiagnosis::Blocked)
}

pub(crate) fn diagnose_watch_contest(
    route: &ExplicitContestRoute,
    contest_id: &str,
) -> io::Result<Option<(Contest, ContestTaskSnapshot)>> {
    validate_path_component(contest_id, "contest ID")
        .map_err(|_| blocked_io_error(BlockReason::InvalidContestId))?;
    let destination = &route.destination;
    let open_path = destination.components().as_path();
    let directory = match open_contest_destination_nofollow(open_path) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(blocked_io_error(entry_error(destination, error))),
    };
    let identity = opened_directory_identity(&directory, destination)?;
    if &identity != route.destination_identity() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "contest changed during Workspace discovery",
        ));
    }
    let recovery = inspect_contest_recovery_state(destination, &directory)
        .map_err(|error| blocked_io_error(recovery_error(destination, error)))?;
    let manifest = read_manifest(destination, &directory, |marker, name, path, limit| {
        let manifest = safe_file::read_bounded_regular_file_snapshot_at(marker, name, path, limit)?;
        let identity = opened_directory_identity(marker, &destination.join(".atc"))?;
        Ok((manifest, identity))
    })
    .map_err(blocked_io_error)?;
    let health = match &manifest {
        Some((manifest, _)) => inspect_manifest(
            std::str::from_utf8(&manifest.bytes)
                .map_err(|_| blocked_io_error(BlockReason::MetadataOwnershipUnknown))?,
            contest_id,
        )
        .map_err(blocked_io_error)?,
        None => ContestMetadataHealth::Missing,
    };
    // Sample files are verified on first use (`verify_watch_samples`), not for every
    // contest at registration. The tests directory entry itself is still checked here.
    let ContestDiagnosis::Healthy { contest, .. } =
        inspect_opened(destination, &directory, health, false, false).map_err(blocked_io_error)?
    else {
        return Ok(None);
    };
    let (manifest, marker) = manifest.expect("healthy diagnosis has a manifest");
    Ok(Some((
        contest,
        ContestTaskSnapshot {
            directory: identity,
            marker,
            recovery,
            manifest,
        },
    )))
}

fn inspect(destination: &Path, contest_id: &str) -> Result<ContestDiagnosis, BlockReason> {
    validate_path_component(contest_id, "contest ID").map_err(|_| BlockReason::InvalidContestId)?;
    // Strip trailing separators and redundant trailing dots for the no-follow open. A
    // separator after a symlink can otherwise make the OS resolve it as an ancestor.
    let open_path = destination.components().as_path();
    if !contest_directory_exists(open_path).map_err(|error| entry_error(destination, error))? {
        return Ok(ContestDiagnosis::MissingDirectory);
    }
    let directory = open_contest_destination_nofollow(open_path)
        .map_err(|error| entry_error(destination, error))?;
    inspect_contest_recovery_state(destination, &directory)
        .map_err(|error| recovery_error(destination, error))?;
    let health = match read_manifest(
        destination,
        &directory,
        safe_file::read_bounded_regular_text_at,
    )? {
        Some(content) => inspect_manifest(&content, contest_id)?,
        None => ContestMetadataHealth::Missing,
    };
    inspect_opened(destination, &directory, health, true, true)
}

pub(crate) struct WatchSamples {
    pub(crate) tests: Option<PhysicalDirectoryIdentity>,
    pub(crate) repair: Option<RepairReason>,
}

/// Contest-level check on the registered directory. The result identifies the `tests`
/// directory actually read. Cancellation is observed between problems.
pub(crate) fn verify_watch_samples(
    destination: &Path,
    identity: &PhysicalDirectoryIdentity,
    problems: &[Problem],
    cancelled: &dyn Fn() -> bool,
) -> io::Result<WatchSamples> {
    let directory = open_watch_destination(destination, identity)?;
    let tests_path = destination.join("tests");
    let (tests, tests_identity) = match open_tests_identity(destination, &directory)? {
        Some((tests, identity)) => (Some(tests), Some(identity)),
        None => (None, None),
    };
    // One problem at a time: the same checks in the same order as one call for all of them.
    for problem in problems {
        if cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "contest-level sample check cancelled",
            ));
        }
        if let Some(reason) =
            inspect_samples(&tests_path, tests.as_ref(), std::slice::from_ref(problem))
                .map_err(blocked_io_error)?
        {
            return Ok(WatchSamples {
                tests: tests_identity,
                repair: Some(reason),
            });
        }
    }
    Ok(WatchSamples {
        tests: tests_identity,
        repair: None,
    })
}

pub(crate) fn watch_tests_identity(
    destination: &Path,
    identity: &PhysicalDirectoryIdentity,
) -> io::Result<Option<PhysicalDirectoryIdentity>> {
    let directory = open_watch_destination(destination, identity)?;
    Ok(open_tests_identity(destination, &directory)?.map(|(_, identity)| identity))
}

fn open_watch_destination(
    destination: &Path,
    identity: &PhysicalDirectoryIdentity,
) -> io::Result<CapDir> {
    let directory = open_contest_destination_nofollow(destination.components().as_path())
        .map_err(|error| blocked_io_error(entry_error(destination, error)))?;
    if opened_directory_identity(&directory, destination)? != *identity {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "contest directory changed after Workspace watch registration",
        ));
    }
    Ok(directory)
}

fn inspect_opened(
    destination: &Path,
    directory: &CapDir,
    health: ContestMetadataHealth,
    require_owned_tests: bool,
    verify_samples: bool,
) -> Result<ContestDiagnosis, BlockReason> {
    use ContestDiagnosis::{Healthy, MigrationRequired, RepairRequired};

    let tests_path = destination.join("tests");
    let open_tests = || open_directory(directory, "tests", &tests_path, "tests directory");
    let (contest, metadata_issue) = match health {
        ContestMetadataHealth::Healthy(contest) => (contest, None),
        ContestMetadataHealth::Repairable(manifest) => {
            (manifest.contest, Some(MetadataIssue::Repairable))
        }
        health @ (ContestMetadataHealth::Missing | ContestMetadataHealth::Invalid) => {
            let issue = if matches!(health, ContestMetadataHealth::Missing) {
                MetadataIssue::Missing
            } else {
                MetadataIssue::Invalid
            };
            if open_tests()?.is_some() {
                return Err(BlockReason::TestsOwnershipUnknown(issue));
            }
            return Ok(RepairRequired(RepairReason::Metadata(issue)));
        }
        ContestMetadataHealth::UnsupportedVersion(version) => {
            return Ok(MigrationRequired(MigrationReason::UnsupportedVersion(
                version,
            )));
        }
    };

    let tests = open_tests()?;
    if require_owned_tests && let Some(tests) = &tests {
        let unowned = find_unowned_test_entry(&tests_path, tests, &problem_indices(&contest))
            .map_err(|error| entry_error(&tests_path, error))?;
        match unowned {
            Some(UnownedTestEntry::Unsafe(path)) => return Err(BlockReason::UnsafeEntry { path }),
            Some(UnownedTestEntry::Unrecognized(path)) => {
                return Err(BlockReason::UnownedTestsEntry { path });
            }
            None => {}
        }
        if let Some(issue) = metadata_issue
            && tests
                .entries()
                .and_then(|mut entries| entries.next().transpose())
                .map_err(|error| entry_error(&tests_path, error))?
                .is_some()
        {
            // A repairable manifest requires corroboration with the official task list.
            return Err(BlockReason::TestsOwnershipUnknown(issue));
        }
    }

    if let Some(issue) = metadata_issue {
        return Ok(RepairRequired(RepairReason::Metadata(issue)));
    }
    if !verify_samples {
        return Ok(Healthy {
            contest,
            samples: SampleVerification::Deferred,
        });
    }
    if let Some(reason) = inspect_samples(&tests_path, tests.as_ref(), &contest.problems)? {
        return Ok(RepairRequired(reason));
    }
    Ok(Healthy {
        contest,
        samples: SampleVerification::StructureOnly,
    })
}

fn read_manifest<T>(
    destination: &Path,
    directory: &CapDir,
    read: impl FnOnce(&CapDir, &OsStr, &Path, u64) -> io::Result<T>,
) -> Result<Option<T>, BlockReason> {
    let marker_path = destination.join(".atc");
    let Some(marker) = open_directory(directory, ".atc", &marker_path, "workspace marker")? else {
        return Ok(None);
    };
    let name = OsStr::new("contest.toml");
    let path = marker_path.join(name);
    if !safe_file::regular_file_exists_at(&marker, name, &path)
        .map_err(|error| entry_error(&path, error))?
    {
        return Ok(None);
    }
    read(&marker, name, &path, MAX_CONTEST_METADATA_BYTES)
        .map(Some)
        .map_err(|error| match error.kind() {
            io::ErrorKind::InvalidData => BlockReason::MetadataOwnershipUnknown,
            _ => entry_error(&path, error),
        })
}

fn inspect_manifest(content: &str, contest_id: &str) -> Result<ContestMetadataHealth, BlockReason> {
    let health = inspect_contest_metadata_text(content).map_err(|_| BlockReason::UnsafeMetadata)?;
    let actual = match &health {
        ContestMetadataHealth::Healthy(contest) => contest.contest_id.clone(),
        ContestMetadataHealth::Repairable(manifest) => manifest.contest.contest_id.clone(),
        _ => metadata_contest_owner(content).ok_or(BlockReason::MetadataOwnershipUnknown)?,
    };
    if contest_id != actual {
        return Err(BlockReason::ContestIdMismatch { actual });
    }
    Ok(health)
}

pub(super) fn inspect_samples(
    tests_path: &Path,
    tests: Option<&CapDir>,
    problems: &[Problem],
) -> Result<Option<RepairReason>, BlockReason> {
    let Some(tests) = tests else {
        return Ok(problems
            .iter()
            .any(|problem| problem.sample_count != 0)
            .then_some(RepairReason::TestsDirectoryMissing));
    };
    for problem in problems {
        let index = &problem.index;
        let path = tests_path.join(index);
        let Some(directory) = open_directory(tests, index, &path, "problem tests directory")?
        else {
            if problem.sample_count != 0 {
                return Ok(Some(RepairReason::ProblemTestsDirectoryMissing {
                    index: index.clone(),
                }));
            }
            continue;
        };
        #[cfg(test)]
        super::sample_reads::record(&path);
        let count = visit_problem_sample_pairs(&path, &directory, |input, output| {
            safe_file::validate_regular_utf8_at(&directory, input, &path.join(input))?;
            safe_file::validate_regular_utf8_at(&directory, output, &path.join(output))
        });
        match count {
            Ok(found) if found == problem.sample_count => {}
            Ok(found) => {
                return Ok(Some(RepairReason::SampleCountMismatch {
                    index: index.clone(),
                    expected: problem.sample_count,
                    found,
                }));
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                let reason = match error
                    .get_ref()
                    .and_then(|cause| cause.downcast_ref::<SampleLayoutError>())
                {
                    Some(issue) => RepairReason::SampleLayout {
                        index: index.clone(),
                        issue: *issue,
                    },
                    None => RepairReason::InvalidSamples {
                        index: index.clone(),
                    },
                };
                return Ok(Some(reason));
            }
            Err(error) => return Err(entry_error(&path, error)),
        }
    }
    Ok(None)
}

fn open_directory(
    parent: &CapDir,
    name: &str,
    path: &Path,
    kind: &str,
) -> Result<Option<CapDir>, BlockReason> {
    open_managed_directory(parent, name, path, kind).map_err(|error| entry_error(path, error))
}

fn entry_error(path: &Path, error: io::Error) -> BlockReason {
    if error.kind() == io::ErrorKind::InvalidInput {
        BlockReason::UnsafeEntry {
            path: path.to_path_buf(),
        }
    } else {
        BlockReason::Filesystem {
            path: path.to_path_buf(),
            kind: error.kind(),
        }
    }
}

fn recovery_error(destination: &Path, error: ContestRecoveryError) -> BlockReason {
    match error {
        ContestRecoveryError::Area { path, .. } => BlockReason::RecoveryRequired { path },
        ContestRecoveryError::Scan(source) => entry_error(destination, source),
    }
}

pub(super) fn blocked_io_error(reason: BlockReason) -> io::Error {
    let (kind, message) = reason.error_details();
    io::Error::new(kind, message)
}
