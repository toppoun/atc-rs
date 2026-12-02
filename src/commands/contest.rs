use super::{FetchedContestData, fetch_contest_data, fetch_samples_for_manifest, resolve_language};
use crate::app_context::AppContext;
use crate::atcoder;
use crate::auth::{AuthSnapshot, SessionAuth};
use crate::config::Config;
use crate::error::AppError;
use crate::model::{Contest, Sample};
use crate::safe_file::{self, FileSnapshot};
use crate::template::resolve_source_template;
use crate::ui::{Event, Reporter};
use crate::workspace::{
    self, CheckedContestSamples, ContestDataReplacement, ContestMetadataHealth,
    ContestSamplesHealth, RepairableContestMetadata, TestsHealth,
};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug)]
pub(super) enum ContestTargetHealth {
    MissingDirectory,
    RepairRequired,
    UnsupportedVersion(u32),
    Healthy,
}

pub(super) fn inspect_contest_target(
    destination: &Path,
    contest_id: &str,
) -> io::Result<ContestTargetHealth> {
    inspect_target_with(destination, contest_id, |contest| {
        Ok((
            workspace::inspect_tests_health(destination, contest)?,
            None::<()>,
        ))
    })
    .map(|(health, _)| health)
}

/// [`inspect_contest_target`] for preparing a contest view. The samples are read once, by
/// [`workspace::check_contest_samples`], which accepts what the Workspace watch contest-level
/// check accepts; a healthy target comes with the record of that check. A sample file that
/// changes while it is read is an error rather than a classification.
pub(super) fn inspect_contest_view_target(
    destination: &Path,
    contest_id: &str,
) -> io::Result<(ContestTargetHealth, Option<Box<CheckedContestSamples>>)> {
    inspect_target_with(destination, contest_id, |contest| {
        Ok(
            match workspace::check_contest_samples(destination, contest)? {
                ContestSamplesHealth::Healthy(checked) => (TestsHealth::Healthy, checked),
                ContestSamplesHealth::Broken => (TestsHealth::Broken, None),
            },
        )
    })
}

fn inspect_target_with<T>(
    destination: &Path,
    contest_id: &str,
    inspect_tests: impl FnOnce(&Contest) -> io::Result<(TestsHealth, Option<T>)>,
) -> io::Result<(ContestTargetHealth, Option<T>)> {
    if !workspace::contest_directory_exists(destination)? {
        return Ok((ContestTargetHealth::MissingDirectory, None));
    }

    let metadata_health = workspace::inspect_contest_metadata(destination)?;
    match metadata_health {
        ContestMetadataHealth::Healthy(contest) => {
            workspace::validate_contest_identity(&contest, contest_id)?;
            match inspect_tests(&contest)? {
                (TestsHealth::Healthy, checked) => Ok((ContestTargetHealth::Healthy, checked)),
                (TestsHealth::Broken, _) => Ok((ContestTargetHealth::RepairRequired, None)),
            }
        }
        ContestMetadataHealth::Repairable(manifest) => {
            workspace::validate_contest_identity(&manifest.contest, contest_id)?;
            Ok((ContestTargetHealth::RepairRequired, None))
        }
        ContestMetadataHealth::Missing | ContestMetadataHealth::Invalid => {
            workspace::validate_existing_contest_identity(destination, contest_id)?;
            Ok((ContestTargetHealth::RepairRequired, None))
        }
        ContestMetadataHealth::UnsupportedVersion(version) => {
            Ok((ContestTargetHealth::UnsupportedVersion(version), None))
        }
    }
}

pub(crate) fn contest(contest_id: &str, reporter: &mut dyn Reporter) -> Result<(), AppError> {
    let cwd = std::env::current_dir()?;
    let app_context = AppContext::from_launch_root(&cwd)?;
    let destination = match &app_context {
        AppContext::Workspace { .. } => {
            workspace::resolve_active_workspace_contest_path(&cwd, contest_id)?
        }
        AppContext::Standalone { .. } => workspace::resolve_contest_path(&cwd, contest_id)?,
    };
    let config = Config::load()?;
    let auth_snapshot = AuthSnapshot::load();
    let auth = SessionAuth::from_snapshot(&auth_snapshot);

    contest_at(
        &destination,
        contest_id,
        reporter,
        |destination| confirm_repair(destination).map_err(AppError::from),
        |destination, contest_id, reporter| match &app_context {
            AppContext::Workspace { .. } => create_contest_in_active_workspace(
                &cwd,
                destination,
                contest_id,
                &config,
                &auth,
                reporter,
            ),
            AppContext::Standalone { .. } => {
                create_contest(&cwd, destination, contest_id, &config, &auth, reporter)
            }
        },
        |destination, contest_id, reporter| match &app_context {
            AppContext::Workspace { .. } => {
                repair_contest_in_active_workspace(&cwd, destination, contest_id, &auth, reporter)
            }
            AppContext::Standalone { .. } => {
                repair_contest(destination, contest_id, &auth, reporter)
            }
        },
        |destination, contest_id, _| {
            super::watch_tui::watch_tui_at(
                destination,
                Some(contest_id),
                app_context.clone(),
                config.clone(),
                Arc::clone(&auth),
            )
        },
    )
}

fn contest_at<C, N, R, W>(
    destination: &Path,
    contest_id: &str,
    reporter: &mut dyn Reporter,
    mut confirm: C,
    mut create: N,
    mut repair: R,
    mut watch: W,
) -> Result<(), AppError>
where
    C: FnMut(&Path) -> Result<bool, AppError>,
    N: FnMut(&Path, &str, &mut dyn Reporter) -> Result<(), AppError>,
    R: FnMut(&Path, &str, &mut dyn Reporter) -> Result<(), AppError>,
    W: FnMut(&Path, &str, &mut dyn Reporter) -> Result<(), AppError>,
{
    match inspect_contest_target(destination, contest_id)? {
        ContestTargetHealth::MissingDirectory => create(destination, contest_id, reporter)?,
        ContestTargetHealth::Healthy => {}
        ContestTargetHealth::RepairRequired => {
            if !confirm(destination)? {
                return Ok(());
            }

            repair(destination, contest_id, reporter)?;
        }
        ContestTargetHealth::UnsupportedVersion(version) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "unsupported contest metadata version: {version}; \
                     refusing to repair automatically"
                ),
            )
            .into());
        }
    }

    watch(destination, contest_id, reporter)
}

pub(super) fn create_contest(
    root: &Path,
    destination: &Path,
    contest_id: &str,
    config: &Config,
    auth: &Arc<SessionAuth>,
    reporter: &mut dyn Reporter,
) -> Result<(), AppError> {
    create_contest_with(
        root,
        destination,
        contest_id,
        config,
        auth,
        reporter,
        resolve_source_template,
        create_atcoder_client,
    )
}

pub(super) fn create_contest_in_active_workspace(
    root: &Path,
    destination: &Path,
    contest_id: &str,
    config: &Config,
    auth: &Arc<SessionAuth>,
    reporter: &mut dyn Reporter,
) -> Result<(), AppError> {
    create_contest_with_install(
        destination,
        contest_id,
        config,
        auth,
        reporter,
        resolve_source_template,
        create_atcoder_client,
        |destination, contest_id, language, template, atcoder, reporter| {
            super::new::new_at_in_active_workspace(
                root,
                destination,
                contest_id,
                language,
                template,
                atcoder,
                reporter,
            )
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn create_contest_with<R, C>(
    root: &Path,
    destination: &Path,
    contest_id: &str,
    config: &Config,
    auth: &Arc<SessionAuth>,
    reporter: &mut dyn Reporter,
    resolve_template: R,
    create_client: C,
) -> Result<(), AppError>
where
    R: FnOnce(crate::language::Language) -> Result<String, AppError>,
    C: FnOnce(&Arc<SessionAuth>) -> Result<atcoder::AtCoderClient, AppError>,
{
    create_contest_with_install(
        destination,
        contest_id,
        config,
        auth,
        reporter,
        resolve_template,
        create_client,
        |destination, contest_id, language, template, atcoder, reporter| {
            super::new::new_at_in_workspace(
                root,
                destination,
                contest_id,
                language,
                template,
                atcoder,
                reporter,
            )
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn create_contest_with_install<R, C, I>(
    destination: &Path,
    contest_id: &str,
    config: &Config,
    auth: &Arc<SessionAuth>,
    reporter: &mut dyn Reporter,
    resolve_template: R,
    create_client: C,
    install: I,
) -> Result<(), AppError>
where
    R: FnOnce(crate::language::Language) -> Result<String, AppError>,
    C: FnOnce(&Arc<SessionAuth>) -> Result<atcoder::AtCoderClient, AppError>,
    I: FnOnce(
        &Path,
        &str,
        crate::language::Language,
        &str,
        &atcoder::AtCoderClient,
        &mut dyn Reporter,
    ) -> Result<(), AppError>,
{
    let language = resolve_language(None, config);
    let template = resolve_template(language)?;
    let atcoder = create_client(auth)?;

    install(
        destination,
        contest_id,
        language,
        &template,
        &atcoder,
        reporter,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn create_contest_in_active_workspace_with_parent_hook<R, C, H>(
    root: &Path,
    destination: &Path,
    contest_id: &str,
    config: &Config,
    auth: &Arc<SessionAuth>,
    reporter: &mut dyn Reporter,
    resolve_template: R,
    create_client: C,
    before_parent_preparation: H,
) -> Result<(), AppError>
where
    R: FnOnce(crate::language::Language) -> Result<String, AppError>,
    C: FnOnce(&Arc<SessionAuth>) -> Result<atcoder::AtCoderClient, AppError>,
    H: FnOnce(),
{
    create_contest_with_install(
        destination,
        contest_id,
        config,
        auth,
        reporter,
        resolve_template,
        create_client,
        |destination, contest_id, language, template, atcoder, reporter| {
            super::new::new_at_in_active_workspace_with_parent_hook(
                root,
                destination,
                contest_id,
                language,
                template,
                atcoder,
                reporter,
                before_parent_preparation,
            )
        },
    )
}

pub(super) fn repair_contest(
    destination: &Path,
    contest_id: &str,
    auth: &Arc<SessionAuth>,
    reporter: &mut dyn Reporter,
) -> Result<(), AppError> {
    let atcoder = create_atcoder_client(auth)?;

    repair_at(destination, contest_id, &atcoder, reporter)
}

pub(super) fn repair_contest_in_active_workspace(
    root: &Path,
    destination: &Path,
    contest_id: &str,
    auth: &Arc<SessionAuth>,
    reporter: &mut dyn Reporter,
) -> Result<(), AppError> {
    let atcoder = create_atcoder_client(auth)?;

    repair_at_with_before_install_and_validation(
        destination,
        contest_id,
        &atcoder,
        reporter,
        || {},
        || {
            workspace::ensure_active_workspace_contest_parent(root, contest_id, destination)
                .map_err(AppError::from)
        },
        || {},
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepairComponent {
    Keep,
    Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepairBasis {
    HealthyManifest,
    MissingOrInvalidManifest,
}

struct RepairPlan {
    contest: Contest,
    samples_by_problem: Vec<Vec<Sample>>,
    metadata: RepairComponent,
    tests: RepairComponent,
    basis: RepairBasis,
    previous_manifest: Option<RepairableContestMetadata>,
    metadata_snapshot: Option<FileSnapshot>,
}

fn repair_at(
    destination: &Path,
    contest_id: &str,
    atcoder: &atcoder::AtCoderClient,
    reporter: &mut dyn Reporter,
) -> Result<(), AppError> {
    repair_at_with_before_install(destination, contest_id, atcoder, reporter, || {})
}

fn repair_at_with_before_install(
    destination: &Path,
    contest_id: &str,
    atcoder: &atcoder::AtCoderClient,
    reporter: &mut dyn Reporter,
    before_install: impl FnOnce(),
) -> Result<(), AppError> {
    repair_at_with_before_install_and_validation(
        destination,
        contest_id,
        atcoder,
        reporter,
        before_install,
        || Ok(()),
        || {},
    )
}

fn repair_at_with_before_install_and_validation(
    destination: &Path,
    contest_id: &str,
    atcoder: &atcoder::AtCoderClient,
    reporter: &mut dyn Reporter,
    before_install: impl FnOnce(),
    mut validate_workspace: impl FnMut() -> Result<(), AppError>,
    after_final_validation: impl FnOnce(),
) -> Result<(), AppError> {
    workspace::validate_refresh_destination(destination, contest_id, true)?;
    let plan = plan_repair(destination, contest_id, atcoder, reporter)?;

    // Active-workspace callers revalidate after the network-bound plan and before even creating
    // temporary managed data. Revalidate again below immediately before the live replacement.
    validate_workspace()?;
    let staging = crate::safe_file::PreservedTempDir::new(
        tempfile::Builder::new()
            .prefix(".atc-repair-")
            .tempdir_in(destination)?,
    );
    workspace::save_metadata(staging.path(), &plan.contest)?;
    if plan.tests == RepairComponent::Restore {
        for (problem, samples) in plan.contest.problems.iter().zip(&plan.samples_by_problem) {
            workspace::save_samples(staging.path(), problem, samples)?;
        }
    }

    before_install();
    validate_workspace()?;
    revalidate_repair_plan(destination, contest_id, &plan)?;
    after_final_validation();

    let replacement = match (plan.metadata, plan.tests) {
        (RepairComponent::Restore, RepairComponent::Keep) => ContestDataReplacement::MetadataOnly,
        (RepairComponent::Keep, RepairComponent::Restore) => ContestDataReplacement::TestsOnly,
        (RepairComponent::Restore, RepairComponent::Restore) => {
            ContestDataReplacement::MetadataAndTests
        }
        (RepairComponent::Keep, RepairComponent::Keep) => {
            return Err(io::Error::other("contest no longer requires repair").into());
        }
    };

    if replacement == ContestDataReplacement::MetadataOnly {
        workspace::replace_metadata_only(
            destination,
            staging.into_temp_dir(),
            true,
            plan.metadata_snapshot,
            || {
                if let Some(previous) = &plan.previous_manifest
                    && repair_tests_health(
                        destination,
                        &plan.contest,
                        Some(&previous.contest),
                        &plan.samples_by_problem,
                    )? != TestsHealth::Healthy
                {
                    return Err(repair_plan_changed_error());
                }
                Ok(())
            },
        )?;
    } else {
        workspace::replace_contest_data_with_snapshot(
            destination,
            staging.into_temp_dir(),
            true,
            replacement,
            plan.metadata_snapshot,
        )?;
    }

    match inspect_contest_target(destination, contest_id)? {
        ContestTargetHealth::Healthy => {
            reporter.report(Event::WorkspaceRepaired { destination });
            Ok(())
        }
        ContestTargetHealth::MissingDirectory => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "contest repair completed but the destination is missing",
        )
        .into()),
        ContestTargetHealth::RepairRequired => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "contest repair completed but contest data still requires repair",
        )
        .into()),
        ContestTargetHealth::UnsupportedVersion(version) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("contest repair installed unsupported metadata version {version}"),
        )
        .into()),
    }
}

fn plan_repair(
    destination: &Path,
    contest_id: &str,
    atcoder: &atcoder::AtCoderClient,
    reporter: &mut dyn Reporter,
) -> Result<RepairPlan, AppError> {
    workspace::validate_existing_contest_identity(destination, contest_id)?;
    let metadata_snapshot =
        safe_file::read_optional_regular_file_snapshot(&destination.join(".atc/contest.toml"))?;
    match workspace::inspect_contest_metadata(destination)? {
        ContestMetadataHealth::Healthy(contest) => {
            workspace::validate_contest_identity(&contest, contest_id)?;
            workspace::validate_contest_paths(&contest)?;
            if workspace::inspect_tests_health(destination, &contest)? == TestsHealth::Healthy {
                return Err(io::Error::other("contest no longer requires repair").into());
            }

            workspace::preflight_tests_update(destination, &contest, false)?;
            let samples_by_problem = fetch_samples_for_manifest(&contest, atcoder, reporter)?;
            Ok(RepairPlan {
                contest,
                samples_by_problem,
                metadata: RepairComponent::Keep,
                tests: RepairComponent::Restore,
                basis: RepairBasis::HealthyManifest,
                previous_manifest: None,
                metadata_snapshot,
            })
        }
        health @ (ContestMetadataHealth::Missing
        | ContestMetadataHealth::Invalid
        | ContestMetadataHealth::Repairable(_)) => {
            let previous_manifest = if let ContestMetadataHealth::Repairable(manifest) = health {
                workspace::validate_contest_identity(&manifest.contest, contest_id)?;
                Some(manifest)
            } else {
                None
            };
            let FetchedContestData {
                contest,
                samples_by_problem,
            } = fetch_contest_data(contest_id, atcoder, reporter)?;
            workspace::validate_contest_identity(&contest, contest_id)?;
            workspace::validate_contest_paths(&contest)?;

            let tests = match repair_tests_health(
                destination,
                &contest,
                previous_manifest.as_ref().map(|manifest| &manifest.contest),
                &samples_by_problem,
            )? {
                TestsHealth::Healthy => RepairComponent::Keep,
                TestsHealth::Broken => RepairComponent::Restore,
            };
            workspace::preflight_tests_update(
                destination,
                &contest,
                tests == RepairComponent::Keep,
            )?;
            Ok(RepairPlan {
                contest,
                samples_by_problem,
                metadata: RepairComponent::Restore,
                tests,
                basis: RepairBasis::MissingOrInvalidManifest,
                previous_manifest,
                metadata_snapshot,
            })
        }
        ContestMetadataHealth::UnsupportedVersion(version) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "unsupported contest metadata version: {version}; refusing to repair automatically"
            ),
        )
        .into()),
    }
}

fn revalidate_repair_plan(
    destination: &Path,
    contest_id: &str,
    plan: &RepairPlan,
) -> Result<(), AppError> {
    workspace::validate_refresh_destination(destination, contest_id, true)?;
    let current =
        safe_file::read_optional_regular_file_snapshot(&destination.join(".atc/contest.toml"))
            .map_err(|_| repair_plan_changed_error())?;
    if current != plan.metadata_snapshot {
        return Err(repair_plan_changed_error().into());
    }
    workspace::validate_existing_contest_identity(destination, contest_id)?;
    match (
        plan.basis,
        workspace::inspect_contest_metadata(destination)?,
    ) {
        (RepairBasis::HealthyManifest, ContestMetadataHealth::Healthy(current))
            if current == plan.contest => {}
        (
            RepairBasis::MissingOrInvalidManifest,
            ContestMetadataHealth::Missing | ContestMetadataHealth::Invalid,
        ) if plan.previous_manifest.is_none() => {}
        (RepairBasis::MissingOrInvalidManifest, ContestMetadataHealth::Repairable(current))
            if plan.previous_manifest.as_ref() == Some(&current) => {}
        _ => return Err(repair_plan_changed_error().into()),
    }

    let current_tests = repair_tests_health(
        destination,
        &plan.contest,
        plan.previous_manifest
            .as_ref()
            .map(|manifest| &manifest.contest),
        &plan.samples_by_problem,
    )?;
    let expected_tests = match plan.tests {
        RepairComponent::Keep => TestsHealth::Healthy,
        RepairComponent::Restore => TestsHealth::Broken,
    };
    if current_tests != expected_tests {
        return Err(repair_plan_changed_error().into());
    }
    workspace::preflight_tests_update(
        destination,
        &plan.contest,
        plan.tests == RepairComponent::Keep,
    )?;

    Ok(())
}

fn repair_tests_health(
    destination: &Path,
    contest: &Contest,
    previous_manifest: Option<&Contest>,
    official_samples: &[Vec<Sample>],
) -> io::Result<TestsHealth> {
    let health = workspace::inspect_tests_health(destination, contest)?;
    let Some(previous) = previous_manifest.filter(|_| health == TestsHealth::Healthy) else {
        return Ok(health);
    };
    for (problem, official) in contest.problems.iter().zip(official_samples) {
        let same_task = previous.problems.iter().any(|old| {
            old.index == problem.index && old.task_id == problem.task_id && old.url == problem.url
        });
        if !same_task && workspace::load_verified_samples(destination, problem)? != *official {
            return Ok(TestsHealth::Broken);
        }
    }
    Ok(TestsHealth::Healthy)
}

fn repair_plan_changed_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "contest data changed while repair was being prepared; retry repair",
    )
}

fn create_atcoder_client(auth: &Arc<SessionAuth>) -> Result<atcoder::AtCoderClient, AppError> {
    if let Some(path) = std::env::var_os("ATC_FIXTURE_DIR") {
        Ok(atcoder::AtCoderClient::fixture(path))
    } else {
        Ok(atcoder::AtCoderClient::from_session_auth(Arc::clone(auth))?)
    }
}

fn confirm_repair(destination: &Path) -> io::Result<bool> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    confirm_repair_with(destination, &mut stdin.lock(), &mut stdout.lock())
}

fn confirm_repair_with(
    destination: &Path,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> io::Result<bool> {
    write!(
        output,
        "Contest data is missing or structurally inconsistent:\n{}\nRepair only unusable atc-managed components? [y/N] ",
        destination.display()
    )?;
    output.flush()?;

    let mut answer = String::new();
    input.read_line(&mut answer)?;

    Ok(matches!(answer.trim(), "y" | "Y"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Contest, Problem};
    use crate::ui::NullReporter;
    use std::cell::RefCell;
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::rc::Rc;

    fn save_contest(destination: &Path, contest_id: &str) {
        workspace::save_metadata(
            destination,
            &Contest {
                contest_id: contest_id.to_string(),
                problems: vec![Problem {
                    index: "A".to_string(),
                    title: "Problem A".to_string(),
                    task_id: format!("{contest_id}_a"),
                    url: format!("https://atcoder.jp/contests/{contest_id}/tasks/{contest_id}_a"),
                    sample_count: 0,
                }],
            },
        )
        .unwrap();
    }

    fn abc466_snapshot() -> FetchedContestData {
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = NullReporter;
        fetch_contest_data("abc466", &client, &mut reporter).unwrap()
    }

    fn save_snapshot_tests(destination: &Path, fetched: &FetchedContestData) {
        for (problem, samples) in fetched
            .contest
            .problems
            .iter()
            .zip(&fetched.samples_by_problem)
        {
            workspace::save_samples(destination, problem, samples).unwrap();
        }
    }

    fn save_duplicate_task_metadata(destination: &Path, fetched: &FetchedContestData) -> String {
        workspace::save_metadata(destination, &fetched.contest).unwrap();
        let metadata = destination.join(".atc/contest.toml");
        let duplicate = std::fs::read_to_string(&metadata)
            .unwrap()
            .replace("abc466_e", "abc466_a");
        std::fs::write(&metadata, &duplicate).unwrap();
        duplicate
    }

    #[test]
    fn target_classification_matches_cli_repair_and_hard_error_boundaries() {
        let missing = tempfile::tempdir().unwrap();
        assert!(matches!(
            inspect_contest_target(missing.path(), "abc466").unwrap(),
            ContestTargetHealth::RepairRequired
        ));

        let invalid = tempfile::tempdir().unwrap();
        std::fs::create_dir(invalid.path().join(".atc")).unwrap();
        std::fs::write(invalid.path().join(".atc/contest.toml"), "invalid").unwrap();
        assert!(inspect_contest_target(invalid.path(), "abc466").is_err());

        let old_schema = tempfile::tempdir().unwrap();
        std::fs::create_dir(old_schema.path().join(".atc")).unwrap();
        std::fs::write(
            old_schema.path().join(".atc/contest.toml"),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"A\"\n",
                "title = \"A\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://example.invalid/a\"\n",
            ),
        )
        .unwrap();
        assert!(matches!(
            inspect_contest_target(old_schema.path(), "abc466").unwrap(),
            ContestTargetHealth::RepairRequired
        ));

        let empty_manifest = tempfile::tempdir().unwrap();
        std::fs::create_dir(empty_manifest.path().join(".atc")).unwrap();
        std::fs::write(
            empty_manifest.path().join(".atc/contest.toml"),
            "version = 1\ncontest_id = \"abc466\"\nproblems = []\n",
        )
        .unwrap();
        assert!(matches!(
            inspect_contest_target(empty_manifest.path(), "abc466").unwrap(),
            ContestTargetHealth::RepairRequired
        ));

        let mismatched_task_url = tempfile::tempdir().unwrap();
        std::fs::create_dir(mismatched_task_url.path().join(".atc")).unwrap();
        std::fs::write(
            mismatched_task_url.path().join(".atc/contest.toml"),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"A\"\n",
                "title = \"Problem A\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_b\"\n",
                "sample_count = 3\n",
            ),
        )
        .unwrap();
        assert!(matches!(
            inspect_contest_target(mismatched_task_url.path(), "abc466").unwrap(),
            ContestTargetHealth::RepairRequired
        ));

        let unsupported = tempfile::tempdir().unwrap();
        std::fs::create_dir(unsupported.path().join(".atc")).unwrap();
        std::fs::write(
            unsupported.path().join(".atc/contest.toml"),
            "version = 99\ncontest_id = \"abc466\"\nproblems = []\n",
        )
        .unwrap();
        assert!(matches!(
            inspect_contest_target(unsupported.path(), "abc466").unwrap(),
            ContestTargetHealth::UnsupportedVersion(99)
        ));

        let mismatch = tempfile::tempdir().unwrap();
        save_contest(mismatch.path(), "arc001");
        let Err(error) = inspect_contest_target(mismatch.path(), "abc466") else {
            panic!("identity mismatch must be a hard error");
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        let unsafe_problem = tempfile::tempdir().unwrap();
        std::fs::create_dir(unsafe_problem.path().join(".atc")).unwrap();
        std::fs::write(
            unsafe_problem.path().join(".atc/contest.toml"),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"../A\"\n",
                "title = \"unsafe\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://example.invalid/a\"\n",
                "sample_count = 0\n",
            ),
        )
        .unwrap();
        let Err(error) = inspect_contest_target(unsafe_problem.path(), "abc466") else {
            panic!("unsafe problem path must be a hard error");
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        let broken_tests = tempfile::tempdir().unwrap();
        workspace::save_metadata(
            broken_tests.path(),
            &Contest {
                contest_id: "abc466".to_string(),
                problems: vec![crate::model::Problem {
                    index: "A".to_string(),
                    title: "A".to_string(),
                    task_id: "abc466_a".to_string(),
                    url: "https://atcoder.jp/contests/abc466/tasks/abc466_a".to_string(),
                    sample_count: 1,
                }],
            },
        )
        .unwrap();
        assert!(matches!(
            inspect_contest_target(broken_tests.path(), "abc466").unwrap(),
            ContestTargetHealth::RepairRequired
        ));
    }

    #[test]
    fn unknown_metadata_owner_cannot_offer_repair_or_change_files() {
        let temp = tempfile::tempdir().unwrap();
        let metadata = temp.path().join(".atc/contest.toml");
        std::fs::create_dir(metadata.parent().unwrap()).unwrap();
        let original = b"version = ???\n";
        std::fs::write(&metadata, original).unwrap();
        let mut reporter = NullReporter;
        let error = contest_at(
            temp.path(),
            "abc466",
            &mut reporter,
            |_| panic!("unknown owner must not reach confirmation"),
            |_, _, _| panic!("existing directory must not be created"),
            |_, _, _| panic!("unknown owner must not be repaired"),
            |_, _, _| panic!("unknown owner must not open TUI"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("cannot confirm ownership"));
        assert!(std::fs::read(metadata).unwrap() == original);
    }

    #[test]
    fn duplicate_task_ids_reach_repair_confirmation_and_cancel_preserves_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir_all(destination.join(".atc")).unwrap();
        let metadata = concat!(
            "version = 1\ncontest_id = \"abc466\"\n",
            "[[problems]]\nindex = \"A\"\ntitle = \"A\"\n",
            "task_id = \"abc466_a\"\n",
            "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
            "sample_count = 0\n",
            "[[problems]]\nindex = \"B\"\ntitle = \"B\"\n",
            "task_id = \"abc466_a\"\n",
            "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
            "sample_count = 0\n",
        );
        let path = destination.join(".atc/contest.toml");
        std::fs::write(&path, metadata).unwrap();
        assert!(workspace::load_metadata(&destination).is_err());
        assert!(matches!(
            inspect_contest_target(&destination, "abc466").unwrap(),
            ContestTargetHealth::RepairRequired
        ));
        let mut reporter = NullReporter;
        let mut confirmations = 0;
        contest_at(
            &destination,
            "abc466",
            &mut reporter,
            |_| {
                confirmations += 1;
                Ok(false)
            },
            |_, _, _| panic!("existing contest must not be recreated"),
            |_, _, _| panic!("cancelled repair must not run"),
            |_, _, _| panic!("cancelled repair must not open TUI"),
        )
        .unwrap();
        assert_eq!(confirmations, 1);
        assert_eq!(std::fs::read_to_string(path).unwrap(), metadata);
    }

    #[test]
    fn duplicate_task_repair_replaces_only_proven_owned_tests() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir_all(destination.join(".atc")).unwrap();
        std::fs::create_dir_all(destination.join("tests/Z")).unwrap();
        std::fs::write(destination.join("tests/Z/sample-1.in"), "old input\n").unwrap();
        std::fs::write(destination.join("tests/Z/sample-1.out"), "old output\n").unwrap();
        std::fs::write(destination.join("Z.cpp"), "user source\n").unwrap();
        std::fs::write(
            destination.join(".atc/contest.toml"),
            concat!(
                "version = 1\ncontest_id = \"abc466\"\n",
                "[[problems]]\nindex = \"A\"\ntitle = \"A\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
                "sample_count = 3\n",
                "[[problems]]\nindex = \"Z\"\ntitle = \"Z\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
                "sample_count = 1\n",
            ),
        )
        .unwrap();
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixture);
        let mut reporter = NullReporter;

        repair_at(&destination, "abc466", &client, &mut reporter).unwrap();

        assert_eq!(
            workspace::load_metadata(&destination).unwrap(),
            abc466_snapshot().contest
        );
        assert_eq!(
            workspace::inspect_tests_health(&destination, &abc466_snapshot().contest).unwrap(),
            TestsHealth::Healthy
        );
        assert!(!destination.join("tests/Z").exists());
        assert_eq!(
            std::fs::read_to_string(destination.join("Z.cpp")).unwrap(),
            "user source\n"
        );
    }

    #[test]
    fn rc13_repair_checks_samples_when_duplicate_task_has_mismatched_url() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir(&destination).unwrap();
        let fetched = abc466_snapshot();
        let [a, e] = [0, 4];
        assert_eq!(fetched.contest.problems[e].index, "E");
        assert_eq!(
            fetched.samples_by_problem[a].len(),
            fetched.samples_by_problem[e].len()
        );
        assert_ne!(fetched.samples_by_problem[a], fetched.samples_by_problem[e]);
        save_snapshot_tests(&destination, &fetched);
        workspace::save_samples(
            &destination,
            &fetched.contest.problems[e],
            &fetched.samples_by_problem[a],
        )
        .unwrap();
        workspace::save_metadata(&destination, &fetched.contest).unwrap();
        let manifest = destination.join(".atc/contest.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(
            &manifest,
            text.replace("task_id = \"abc466_e\"", "task_id = \"abc466_a\""),
        )
        .unwrap();

        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        repair_at(&destination, "abc466", &client, &mut NullReporter).unwrap();

        assert_eq!(
            workspace::load_samples(&destination, "E").unwrap(),
            fetched.samples_by_problem[e]
        );
    }

    fn assert_foreign_url_tests_are_preserved(
        foreign_index: &str,
        update: impl FnOnce(&Path, &atcoder::AtCoderClient) -> Result<(), AppError>,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        let metadata = destination.join(".atc/contest.toml");
        let foreign_tests = destination.join("tests").join(foreign_index);
        std::fs::create_dir_all(metadata.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&foreign_tests).unwrap();
        let original = format!(
            concat!(
                "version = 1\ncontest_id = \"abc466\"\n",
                "[[problems]]\nindex = \"A\"\ntitle = \"A\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
                "sample_count = 3\n",
                "[[problems]]\nindex = \"B\"\ntitle = \"B\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_b\"\n",
                "sample_count = 2\n",
                "[[problems]]\nindex = \"{}\"\ntitle = \"Foreign\"\n",
                "task_id = \"abc999_z\"\n",
                "url = \"https://atcoder.jp/contests/abc999/tasks/abc999_z\"\n",
                "sample_count = 1\n",
            ),
            foreign_index
        );
        std::fs::write(&metadata, &original).unwrap();
        std::fs::write(foreign_tests.join("sample-1.in"), "keep input\n").unwrap();
        std::fs::write(foreign_tests.join("sample-1.out"), "keep output\n").unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);

        let error = update(&destination, &client)
            .expect_err("unrelated duplicate task IDs cannot authorize moving foreign tests")
            .to_string();

        assert!(error.contains("unowned entry"), "{error}");
        assert!(
            error.contains(foreign_tests.to_string_lossy().as_ref()),
            "{error}"
        );
        assert_eq!(std::fs::read(&metadata).unwrap(), original.as_bytes());
        assert_eq!(
            std::fs::read(foreign_tests.join("sample-1.in")).unwrap(),
            b"keep input\n"
        );
        assert_eq!(
            std::fs::read(foreign_tests.join("sample-1.out")).unwrap(),
            b"keep output\n"
        );
    }

    #[test]
    fn contest_repair_preserves_foreign_url_tests_with_unrelated_duplicate_tasks() {
        for index in ["Z", "E"] {
            assert_foreign_url_tests_are_preserved(index, |destination, client| {
                repair_at(destination, "abc466", client, &mut NullReporter)
            });
        }
    }

    #[test]
    fn forced_refresh_preserves_foreign_url_tests_with_unrelated_duplicate_tasks() {
        for index in ["Z", "E"] {
            assert_foreign_url_tests_are_preserved(index, |destination, client| {
                super::super::refresh::refresh_at(
                    destination,
                    "abc466",
                    true,
                    client,
                    &mut NullReporter,
                )
            });
        }
    }

    #[test]
    fn matching_official_samples_do_not_establish_ownership_for_either_update() {
        let fetched = abc466_snapshot();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        for force_refresh in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let destination = temp.path().join("abc466");
            save_snapshot_tests(&destination, &fetched);
            workspace::save_metadata(&destination, &fetched.contest).unwrap();
            let metadata = destination.join(".atc/contest.toml");
            let original = std::fs::read_to_string(&metadata)
                .unwrap()
                .replace("task_id = \"abc466_b\"", "task_id = \"abc466_a\"")
                .replace("task_id = \"abc466_e\"", "task_id = \"abc999_z\"")
                .replace("/abc466/tasks/abc466_e", "/abc999/tasks/abc999_z");
            std::fs::write(&metadata, &original).unwrap();
            let tests = destination.join("tests");
            let before = safe_file::read_tree_snapshot(&tests).unwrap();

            let result = if force_refresh {
                super::super::refresh::refresh_at(
                    &destination,
                    "abc466",
                    true,
                    &client,
                    &mut NullReporter,
                )
            } else {
                repair_at(&destination, "abc466", &client, &mut NullReporter)
            };
            let error = result.unwrap_err().to_string();
            assert!(error.contains("unowned entry"), "{error}");
            assert!(error.contains(tests.join("E").to_str().unwrap()), "{error}");
            assert_eq!(std::fs::read_to_string(metadata).unwrap(), original);
            assert_eq!(safe_file::read_tree_snapshot(&tests).unwrap(), before);

            if force_refresh {
                let staging = std::fs::read_dir(&destination)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| {
                        path.file_name()
                            .unwrap()
                            .to_str()
                            .unwrap()
                            .starts_with(".atc-refresh-")
                    })
                    .expect("refused refresh keeps its staging directory");
                assert!(error.contains(staging.to_str().unwrap()), "{error}");
                assert_eq!(workspace::load_metadata(&staging).unwrap(), fetched.contest);
                assert!(staging.join("tests/E/sample-1.in").is_file());
                assert!(!staging.join(safe_file::RECOVERY_INTENT).exists());
            }
        }
    }

    #[test]
    fn duplicate_task_repair_retains_proven_owned_samples_when_binding_is_corrected() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        let fetched = abc466_snapshot();
        save_snapshot_tests(&destination, &fetched);
        save_duplicate_task_metadata(&destination, &fetched);
        let tests = destination.join("tests");
        std::fs::write(tests.join("A/sample-1.in"), "local sample edit\n").unwrap();
        let before = safe_file::read_tree_snapshot(&tests).unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);

        repair_at(&destination, "abc466", &client, &mut NullReporter).unwrap();

        assert_eq!(
            workspace::load_metadata(&destination).unwrap(),
            fetched.contest
        );
        assert_eq!(safe_file::read_tree_snapshot(&tests).unwrap(), before);
    }

    #[test]
    fn duplicate_task_repair_restores_official_samples_even_when_counts_match() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir(&destination).unwrap();
        let fetched = abc466_snapshot();
        let a = 0;
        let e = 4;
        assert_eq!(fetched.contest.problems[a].index, "A");
        assert_eq!(fetched.contest.problems[e].index, "E");
        assert_eq!(
            fetched.samples_by_problem[a].len(),
            fetched.samples_by_problem[e].len()
        );
        assert_ne!(fetched.samples_by_problem[a], fetched.samples_by_problem[e]);
        save_snapshot_tests(&destination, &fetched);
        workspace::save_samples(
            &destination,
            &fetched.contest.problems[e],
            &fetched.samples_by_problem[a],
        )
        .unwrap();
        let duplicate = save_duplicate_task_metadata(&destination, &fetched);
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixture);

        repair_at(&destination, "abc466", &client, &mut NullReporter).unwrap();

        assert_eq!(
            workspace::load_metadata(&destination).unwrap(),
            fetched.contest
        );
        assert_eq!(
            workspace::load_samples(&destination, "E").unwrap(),
            fetched.samples_by_problem[e]
        );
        let recovery = std::fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".atc-recovery-repair-")
            })
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(recovery.join("previous-contest.toml")).unwrap(),
            duplicate
        );
        assert_eq!(
            std::fs::read_to_string(recovery.join("previous-tests/E/sample-1.in")).unwrap(),
            fetched.samples_by_problem[a][0].input
        );
    }

    #[test]
    fn duplicate_task_repair_keeps_recovery_pending_if_retained_samples_change() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir(&destination).unwrap();
        let fetched = abc466_snapshot();
        save_snapshot_tests(&destination, &fetched);
        let duplicate = save_duplicate_task_metadata(&destination, &fetched);
        let edited_sample = destination.join("tests/E/sample-1.in");
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixture);

        let error = repair_at_with_before_install_and_validation(
            &destination,
            "abc466",
            &client,
            &mut NullReporter,
            || {},
            || Ok(()),
            || std::fs::write(&edited_sample, "late edit\n").unwrap(),
        )
        .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("retained samples could not be verified")
        );
        assert!(
            workspace::load_metadata(&destination)
                .unwrap_err()
                .to_string()
                .contains("requires recovery check")
        );
        assert_eq!(
            std::fs::read_to_string(&edited_sample).unwrap(),
            "late edit\n"
        );
        let staging = std::fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".atc-repair-")
            })
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(staging.join("previous-contest.toml")).unwrap(),
            duplicate
        );
        assert!(!staging.join(safe_file::RECOVERY_COMPLETE).exists());
    }

    #[test]
    fn forced_refresh_uses_duplicate_manifest_ownership_but_refuses_unknown_tests() {
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = NullReporter;
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir_all(destination.join(".atc")).unwrap();
        std::fs::create_dir_all(destination.join("tests/Z")).unwrap();
        std::fs::write(destination.join("tests/Z/sample-1.in"), "old input\n").unwrap();
        std::fs::write(destination.join("tests/Z/sample-1.out"), "old output\n").unwrap();
        let metadata_path = destination.join(".atc/contest.toml");
        let duplicate = concat!(
            "version = 1\ncontest_id = \"abc466\"\n",
            "[[problems]]\nindex = \"A\"\ntitle = \"A\"\n",
            "task_id = \"abc466_a\"\n",
            "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
            "sample_count = 3\n",
            "[[problems]]\nindex = \"Z\"\ntitle = \"Z\"\n",
            "task_id = \"abc466_a\"\n",
            "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
            "sample_count = 1\n",
        );
        std::fs::write(&metadata_path, duplicate).unwrap();
        super::super::refresh::refresh_at(&destination, "abc466", true, &client, &mut reporter)
            .unwrap();
        assert_eq!(
            workspace::load_metadata(&destination).unwrap(),
            abc466_snapshot().contest
        );
        assert!(!destination.join("tests/Z").exists());

        std::fs::write(&metadata_path, "invalid metadata").unwrap();
        let sample_before = std::fs::read(destination.join("tests/A/sample-1.in")).unwrap();
        let unknown_error =
            super::super::refresh::refresh_at(&destination, "abc466", true, &client, &mut reporter)
                .unwrap_err();
        assert!(
            unknown_error
                .to_string()
                .contains("cannot confirm ownership")
        );
        assert_eq!(
            std::fs::read(destination.join("tests/A/sample-1.in")).unwrap(),
            sample_before
        );

        std::fs::create_dir_all(destination.join("tests/Z")).unwrap();
        std::fs::write(destination.join("tests/Z/sample-1.in"), "user input\n").unwrap();
        let before = std::fs::read(&metadata_path).unwrap();
        let error =
            super::super::refresh::refresh_at(&destination, "abc466", true, &client, &mut reporter)
                .unwrap_err();
        assert!(error.to_string().contains("cannot confirm ownership"));
        assert_eq!(std::fs::read(&metadata_path).unwrap(), before);
        assert_eq!(
            std::fs::read_to_string(destination.join("tests/Z/sample-1.in")).unwrap(),
            "user input\n"
        );
    }

    #[test]
    fn duplicate_task_manifest_with_wrong_contest_id_cannot_offer_repair() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir_all(destination.join(".atc")).unwrap();
        std::fs::write(
            destination.join(".atc/contest.toml"),
            concat!(
                "version = 1\ncontest_id = \"abc467\"\n",
                "[[problems]]\nindex = \"A\"\ntitle = \"A\"\n",
                "task_id = \"abc467_a\"\n",
                "url = \"https://atcoder.jp/contests/abc467/tasks/abc467_a\"\n",
                "sample_count = 0\n",
                "[[problems]]\nindex = \"B\"\ntitle = \"B\"\n",
                "task_id = \"abc467_a\"\n",
                "url = \"https://atcoder.jp/contests/abc467/tasks/abc467_a\"\n",
                "sample_count = 0\n",
            ),
        )
        .unwrap();
        assert!(inspect_contest_target(&destination, "abc466").is_err());
        let error = super::super::refresh::refresh_from(
            temp.path(),
            Some("abc466"),
            false,
            || panic!("identity mismatch must be detected before client initialization"),
            &mut NullReporter,
        )
        .unwrap_err();
        assert!(error.to_string().contains("contest ID mismatch"));
    }

    #[test]
    fn duplicate_task_repair_rechecks_the_original_manifest_before_install() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir_all(destination.join(".atc")).unwrap();
        let metadata_path = destination.join(".atc/contest.toml");
        let original = concat!(
            "version = 1\ncontest_id = \"abc466\"\n",
            "[[problems]]\nindex = \"A\"\ntitle = \"A\"\n",
            "task_id = \"abc466_a\"\n",
            "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
            "sample_count = 0\n",
            "[[problems]]\nindex = \"B\"\ntitle = \"B\"\n",
            "task_id = \"abc466_a\"\n",
            "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
            "sample_count = 0\n",
        );
        std::fs::write(&metadata_path, original).unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = NullReporter;
        let changed = format!("{original}# edited during fetch\n");

        let error =
            repair_at_with_before_install(&destination, "abc466", &client, &mut reporter, || {
                std::fs::write(&metadata_path, &changed).unwrap()
            })
            .unwrap_err();
        assert!(error.to_string().contains("changed while repair"));
        assert_eq!(std::fs::read_to_string(&metadata_path).unwrap(), changed);
        assert!(!destination.join("tests").exists());
    }

    #[test]
    fn healthy_workflow_watches_without_create_or_repair() {
        let temp = tempfile::tempdir().unwrap();
        save_contest(temp.path(), "abc466");
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut reporter = NullReporter;

        contest_at(
            temp.path(),
            "abc466",
            &mut reporter,
            |_| panic!("healthy metadata must not prompt"),
            |_, _, _| panic!("healthy contest must not be created"),
            |_, _, _| panic!("healthy contest must not be repaired"),
            {
                let calls = Rc::clone(&calls);
                move |destination, id, _| {
                    calls
                        .borrow_mut()
                        .push(format!("watch:{}:{id}", destination.display()));
                    Ok(())
                }
            },
        )
        .unwrap();

        assert_eq!(
            calls.borrow().as_slice(),
            [format!("watch:{}:abc466", temp.path().display())]
        );
    }

    #[test]
    fn repair_with_healthy_metadata_restores_only_tests() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir(&destination).unwrap();
        let fetched = abc466_snapshot();
        workspace::save_metadata(&destination, &fetched.contest).unwrap();
        let metadata_before = std::fs::read(destination.join(".atc/contest.toml")).unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = NullReporter;

        repair_at(&destination, "abc466", &client, &mut reporter).unwrap();

        assert_eq!(
            std::fs::read(destination.join(".atc/contest.toml")).unwrap(),
            metadata_before
        );
        assert_eq!(
            workspace::inspect_tests_health(&destination, &fetched.contest).unwrap(),
            TestsHealth::Healthy
        );
        assert!(!destination.join("tests/C").exists());
    }

    #[test]
    fn duplicate_repair_preserves_comment_changed_after_final_validation() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir_all(destination.join(".atc")).unwrap();
        let metadata_path = destination.join(".atc/contest.toml");
        let original = concat!(
            "version = 1\ncontest_id = \"abc466\"\n",
            "[[problems]]\nindex = \"A\"\ntitle = \"A\"\n",
            "task_id = \"abc466_a\"\n",
            "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
            "sample_count = 0\n",
            "[[problems]]\nindex = \"B\"\ntitle = \"B\"\n",
            "task_id = \"abc466_a\"\n",
            "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
            "sample_count = 0\n",
        );
        std::fs::write(&metadata_path, original).unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = NullReporter;
        let changed = format!("{original}# edited after validation\n");

        let result = repair_at_with_before_install_and_validation(
            &destination,
            "abc466",
            &client,
            &mut reporter,
            || {},
            || Ok(()),
            || std::fs::write(&metadata_path, &changed).unwrap(),
        );
        assert!(
            result.is_err(),
            "a late comment edit must block replacement"
        );
        assert_eq!(std::fs::read_to_string(&metadata_path).unwrap(), changed);
    }

    #[test]
    fn repair_treats_safe_task_url_mismatch_as_invalid_and_rebuilds_from_remote_outline() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir_all(destination.join(".atc")).unwrap();
        std::fs::write(
            destination.join(".atc/contest.toml"),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"A\"\n",
                "title = \"Compromise\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_e\"\n",
                "sample_count = 3\n",
            ),
        )
        .unwrap();
        let fetched = abc466_snapshot();
        assert_eq!(
            fetched.contest.problems[0].sample_count, fetched.contest.problems[4].sample_count,
            "the mismatched A/E task URLs must have the same remote count for this regression"
        );
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = NullReporter;

        repair_at(&destination, "abc466", &client, &mut reporter).unwrap();

        assert_eq!(
            workspace::load_metadata(&destination).unwrap(),
            fetched.contest
        );
        assert_eq!(
            std::fs::read_to_string(destination.join("tests/A/sample-1.in")).unwrap(),
            fetched.samples_by_problem[0][0].input
        );
    }

    #[test]
    fn zero_count_tests_only_repair_uses_local_manifest_without_remote_fetch() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("mini");
        std::fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "mini".to_string(),
            problems: vec![Problem {
                index: "A".to_string(),
                title: "Problem A".to_string(),
                task_id: "mini_a".to_string(),
                url: "https://atcoder.jp/contests/mini/tasks/mini_a".to_string(),
                sample_count: 0,
            }],
        };
        workspace::save_metadata(&destination, &contest).unwrap();
        std::fs::create_dir_all(destination.join("tests/A")).unwrap();
        std::fs::write(destination.join("tests/A/sample-1.in"), "local input\n").unwrap();
        std::fs::write(destination.join("tests/A/sample-1.out"), "local output\n").unwrap();
        let client = atcoder::AtCoderClient::fixture(temp.path().join("no-fixtures"));
        let mut reporter = NullReporter;

        repair_at(&destination, "mini", &client, &mut reporter).unwrap();

        assert_eq!(workspace::load_metadata(&destination).unwrap(), contest);
        assert!(!destination.join("tests").exists());
    }

    #[test]
    fn repair_refuses_healthy_tests_when_broken_metadata_cannot_establish_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir(&destination).unwrap();
        let fetched = abc466_snapshot();
        save_snapshot_tests(&destination, &fetched);
        let tests = destination.join("tests");
        let before = safe_file::read_tree_snapshot(&tests).unwrap();
        std::fs::create_dir(destination.join(".atc")).unwrap();
        let metadata = destination.join(".atc/contest.toml");
        let original = "version = 1\ncontest_id = \"abc466\"\nproblems = []\n";
        std::fs::write(&metadata, original).unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = NullReporter;

        let error = repair_at(&destination, "abc466", &client, &mut reporter).unwrap_err();

        assert!(error.to_string().contains("cannot confirm ownership"));
        assert_eq!(std::fs::read_to_string(metadata).unwrap(), original);
        assert_eq!(safe_file::read_tree_snapshot(&tests).unwrap(), before);
    }

    #[test]
    fn repair_with_broken_metadata_and_missing_tests_restores_both() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir(&destination).unwrap();
        std::fs::create_dir(destination.join(".atc")).unwrap();
        std::fs::write(
            destination.join(".atc/contest.toml"),
            "version = 1\ncontest_id = \"abc466\"\nproblems = []\n",
        )
        .unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = NullReporter;

        repair_at(&destination, "abc466", &client, &mut reporter).unwrap();

        let contest = workspace::load_metadata(&destination).unwrap();
        assert_eq!(
            workspace::inspect_tests_health(&destination, &contest).unwrap(),
            TestsHealth::Healthy
        );
        assert!(destination.join("tests/A/sample-3.out").is_file());
        assert!(!destination.join("tests/C").exists());
    }

    #[test]
    fn repair_refuses_unmanaged_broken_tests_before_metadata_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        std::fs::create_dir(&destination).unwrap();
        std::fs::create_dir(destination.join(".atc")).unwrap();
        let metadata = destination.join(".atc/contest.toml");
        let original = "version = 1\ncontest_id = \"abc466\"\nproblems = []\n";
        std::fs::write(&metadata, original).unwrap();
        std::fs::create_dir_all(destination.join("tests/A")).unwrap();
        let memo = destination.join("tests/A/memo.txt");
        std::fs::write(&memo, "keep me").unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = NullReporter;

        let error = repair_at(&destination, "abc466", &client, &mut reporter)
            .expect_err("unmanaged tests content must refuse repair before mutation");

        assert!(error.to_string().contains("memo.txt"));
        assert_eq!(std::fs::read_to_string(metadata).unwrap(), original);
        assert_eq!(std::fs::read_to_string(memo).unwrap(), "keep me");
    }

    #[test]
    fn tests_only_repair_refuses_remote_count_change_and_preserves_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("mini");
        std::fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "mini".to_string(),
            problems: vec![crate::model::Problem {
                index: "A".to_string(),
                title: "A".to_string(),
                task_id: "mini_a".to_string(),
                url: "https://atcoder.jp/contests/mini/tasks/mini_a".to_string(),
                sample_count: 2,
            }],
        };
        workspace::save_metadata(&destination, &contest).unwrap();
        let metadata_before = std::fs::read(destination.join(".atc/contest.toml")).unwrap();
        let fixtures = temp.path().join("fixtures");
        std::fs::create_dir_all(fixtures.join("problems")).unwrap();
        std::fs::write(
            fixtures.join("problems/mini_a.html"),
            r#"<div id="task-statement"><span class="lang-en">
                <div class="part"><section><h3>Sample Input 1</h3><pre>1</pre></section></div>
                <div class="part"><section><h3>Sample Output 1</h3><pre>2</pre></section></div>
            </span></div>"#,
        )
        .unwrap();
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = NullReporter;

        let error = repair_at(&destination, "mini", &client, &mut reporter)
            .expect_err("repair must not update an authoritative local count");

        assert!(error.to_string().contains("`atc refresh`"));
        assert_eq!(
            std::fs::read(destination.join(".atc/contest.toml")).unwrap(),
            metadata_before
        );
        assert!(!destination.join("tests").exists());
    }

    #[test]
    fn repair_revalidates_metadata_and_tests_after_fetch_before_install() {
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");

        let tests_only_root = tempfile::tempdir().unwrap();
        let tests_only = tests_only_root.path().join("abc466");
        std::fs::create_dir(&tests_only).unwrap();
        let fetched = abc466_snapshot();
        workspace::save_metadata(&tests_only, &fetched.contest).unwrap();
        let client = atcoder::AtCoderClient::fixture(&fixtures);
        let mut reporter = NullReporter;
        let mut changed = fetched.contest.clone();
        changed.problems[0].title = "changed while fetching".to_string();
        let error =
            repair_at_with_before_install(&tests_only, "abc466", &client, &mut reporter, || {
                workspace::save_metadata(&tests_only, &changed).unwrap()
            })
            .expect_err("changed live metadata must abort tests-only repair");
        assert!(error.to_string().contains("retry repair"));
        assert!(!tests_only.join("tests").exists());

        let metadata_only_root = tempfile::tempdir().unwrap();
        let metadata_only = metadata_only_root.path().join("abc466");
        std::fs::create_dir(&metadata_only).unwrap();
        save_snapshot_tests(&metadata_only, &fetched);
        let invalid_metadata = metadata_only.join(".atc/contest.toml");
        let original = save_duplicate_task_metadata(&metadata_only, &fetched);
        let removed_sample = metadata_only.join("tests/A/sample-1.in");
        let client = atcoder::AtCoderClient::fixture(fixtures);
        let error =
            repair_at_with_before_install(&metadata_only, "abc466", &client, &mut reporter, || {
                std::fs::remove_file(&removed_sample).unwrap()
            })
            .expect_err("tests changing from healthy to broken must abort metadata-only repair");
        assert!(error.to_string().contains("retry repair"));
        assert_eq!(std::fs::read_to_string(invalid_metadata).unwrap(), original);
    }

    #[test]
    fn missing_or_invalid_metadata_repairs_only_after_confirmation() {
        for (answer, expected) in [(false, Vec::<&str>::new()), (true, vec!["repair", "watch"])] {
            let temp = tempfile::tempdir().unwrap();
            if answer {
                std::fs::create_dir(temp.path().join(".atc")).unwrap();
                std::fs::write(
                    temp.path().join(".atc").join("contest.toml"),
                    "version = 1\ncontest_id = \"abc466\"\nproblems = []\n",
                )
                .unwrap();
            }
            let calls = Rc::new(RefCell::new(Vec::new()));
            let mut reporter = NullReporter;

            contest_at(
                temp.path(),
                "abc466",
                &mut reporter,
                move |_| Ok(answer),
                |_, _, _| panic!("existing directory must not be created"),
                {
                    let calls = Rc::clone(&calls);
                    move |destination, id, _| {
                        calls.borrow_mut().push("repair");
                        save_contest(destination, id);
                        Ok(())
                    }
                },
                {
                    let calls = Rc::clone(&calls);
                    move |_, _, _| {
                        calls.borrow_mut().push("watch");
                        Ok(())
                    }
                },
            )
            .unwrap();

            assert_eq!(calls.borrow().as_slice(), expected);
        }
    }

    #[test]
    fn missing_destination_is_created_at_the_resolved_path_then_watched() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("mapped").join("abc466");
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut reporter = NullReporter;

        contest_at(
            &destination,
            "abc466",
            &mut reporter,
            |_| panic!("a missing destination must not prompt for repair"),
            {
                let calls = Rc::clone(&calls);
                move |destination, id, _| {
                    calls.borrow_mut().push("create");
                    workspace::ensure_contest_parent(destination)?;
                    std::fs::create_dir(destination)?;
                    save_contest(destination, id);
                    Ok(())
                }
            },
            |_, _, _| panic!("a missing destination must not be repaired"),
            {
                let calls = Rc::clone(&calls);
                move |destination, _, _| {
                    assert!(destination.is_dir());
                    calls.borrow_mut().push("watch");
                    Ok(())
                }
            },
        )
        .unwrap();

        assert_eq!(calls.borrow().as_slice(), ["create", "watch"]);
    }

    #[test]
    fn missing_contest_creation_uses_the_passed_config_and_live_template() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        let templates_dir = temp.path().join("templates");
        std::fs::create_dir(&templates_dir).unwrap();
        std::fs::write(templates_dir.join("python.py"), "# contest custom\n").unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let mut reporter = NullReporter;
        let config = Config::parse("[defaults]\nlanguage = \"python\"\n").unwrap();
        let auth = SessionAuth::configured_for_test("REVEL_SESSION=contest-create-test");

        create_contest_with(
            temp.path(),
            &destination,
            "abc466",
            &config,
            &auth,
            &mut reporter,
            |language| crate::template::resolve_source_template_in(&templates_dir, language),
            |_| Ok(atcoder::AtCoderClient::fixture(&fixtures)),
        )
        .unwrap();

        assert_eq!(
            std::fs::read_to_string(destination.join("A.py")).unwrap(),
            "# contest custom\n"
        );
    }

    #[test]
    fn mismatch_and_newer_metadata_are_hard_errors_without_repair_or_watch() {
        let mismatch = tempfile::tempdir().unwrap();
        save_contest(mismatch.path(), "arc001");
        let mut reporter = NullReporter;
        let result = contest_at(
            mismatch.path(),
            "abc466",
            &mut reporter,
            |_| panic!("mismatch must not prompt"),
            |_, _, _| panic!("mismatch must not create"),
            |_, _, _| panic!("mismatch must not repair"),
            |_, _, _| panic!("mismatch must not watch"),
        );
        assert!(result.is_err());

        let newer = tempfile::tempdir().unwrap();
        std::fs::create_dir(newer.path().join(".atc")).unwrap();
        std::fs::write(
            newer.path().join(".atc").join("contest.toml"),
            "version = 99\ncontest_id = \"abc466\"\nproblems = []\n",
        )
        .unwrap();
        let result = contest_at(
            newer.path(),
            "abc466",
            &mut reporter,
            |_| panic!("newer metadata must not prompt"),
            |_, _, _| panic!("newer metadata must not create"),
            |_, _, _| panic!("newer metadata must not repair"),
            |_, _, _| panic!("newer metadata must not watch"),
        );
        assert!(result.is_err());
    }

    #[test]
    fn repair_prompt_defaults_to_no_on_eof() {
        let temp = tempfile::tempdir().unwrap();
        let mut input = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::new();

        assert!(!confirm_repair_with(temp.path(), &mut input, &mut output).unwrap());
        assert!(String::from_utf8(output).unwrap().contains("[y/N]"));
    }
}
