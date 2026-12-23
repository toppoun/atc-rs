mod attempt_executor;
mod batch;
mod config;
mod contest;
mod create;
#[cfg(any(target_os = "macos", windows))]
mod debugger;
mod doctor;
mod init;
mod login;
mod migrate;
mod new;
mod refresh;
mod run_scheduler;
mod source;
pub(crate) mod stress;
pub(crate) mod submit;
mod template;
mod test;
mod user_input_run;
mod watch;
mod watch_source;
mod watch_tui;
mod watch_worker;
mod workspace_watch;

#[cfg(test)]
pub(crate) use user_input_run::execute_user_input_for_test;

pub(crate) use batch::{BatchOperation, run_batch};
pub(crate) use config::{config_init, initialize_config_at};
pub(crate) use contest::contest;
#[cfg(test)]
pub(crate) use create::create_source_from_templates;
pub(crate) use create::{create, create_source};
#[cfg(any(target_os = "macos", windows))]
pub(crate) use debugger::debugger;
pub(crate) use doctor::doctor;
pub(crate) use init::init;
pub(crate) use login::login;
pub(crate) use migrate::migrate;
pub(crate) use new::new;
pub(crate) use refresh::refresh;
pub(crate) use source::source;
pub(crate) use stress::{stress, stress_init};
pub(crate) use submit::submit;
pub(crate) use template::{initialize_source_templates_at, template_init};
pub(crate) use test::test;
pub(crate) use watch::watch;
pub(crate) use watch_tui::{run_application, watch_tui};

use crate::atcoder;
use crate::config::Config;
use crate::error::AppError;
use crate::language::Language;
use crate::model::{Contest, Sample};
use crate::ui::{Event, Reporter};
use crate::workspace::update_cancellation::UpdateCancellation;
use std::io;
use std::path::Path;

#[cfg(test)]
use create::create_at;
#[cfg(test)]
use new::new_at_with_install_hook;
#[cfg(test)]
use new::{new_at, new_at_in_workspace, prepare_new};
#[cfg(test)]
use refresh::{apply_refresh, prepare_refresh, refresh_at, refresh_from};
#[cfg(test)]
use test::{
    find_problem, report_case_result, report_compile_result, run_test_cases, test_problem,
    test_problem_with_debug_header, validate_debug_language,
};

#[cfg(test)]
use crate::config::RunnerConfig;
#[cfg(test)]
use crate::runner::{self, ExecutionOutcome};
#[cfg(test)]
use crate::template::{builtin_template, resolve_source_template_in};
#[cfg(test)]
use std::time::Duration;

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn debugger(
    _command: crate::cli::DebuggerCommand,
) -> Result<std::process::ExitCode, AppError> {
    Err(crate::debugger::DebuggerError::Unsupported(crate::debugger::UNAVAILABLE.into()).into())
}

#[derive(Clone, Copy)]
struct ContestUpdateChecks<'a> {
    validate_route: &'a dyn Fn(&Path) -> io::Result<()>,
    cancellation: UpdateCancellation<'a>,
}

impl Default for ContestUpdateChecks<'_> {
    fn default() -> Self {
        Self {
            validate_route: &|_| Ok(()),
            cancellation: UpdateCancellation::default(),
        }
    }
}

struct FetchedContestData {
    contest: Contest,
    samples_by_problem: Vec<Vec<Sample>>,
}

fn fetch_contest_data(
    contest_id: &str,
    atcoder: &atcoder::AtCoderClient,
    reporter: &mut dyn Reporter,
) -> Result<FetchedContestData, AppError> {
    reporter.report(Event::ContestFetching { contest_id });

    let outline = atcoder.fetch_contest(contest_id)?;

    reporter.report(Event::ContestFetched {
        contest_id: &outline.contest_id,
        problems: outline.problems.len(),
    });

    for problem in &outline.problems {
        crate::workspace::validate_problem_index(&problem.index)?;
    }

    let total = outline.problems.len();
    let mut samples_by_problem = Vec::with_capacity(total);
    let mut problems = Vec::with_capacity(total);

    for (i, problem) in outline.problems.into_iter().enumerate() {
        reporter.report(Event::ProblemFetching {
            index: &problem.index,
            current: i + 1,
            total,
        });
        let samples = fetch_problem_samples(atcoder, &problem, reporter)?;
        problems.push(crate::model::Problem {
            index: problem.index,
            title: problem.title,
            task_id: problem.task_id,
            url: problem.url,
            sample_count: samples.len(),
        });
        samples_by_problem.push(samples);
    }
    let contest = Contest {
        contest_id: outline.contest_id,
        problems,
    };
    Ok(FetchedContestData {
        contest,
        samples_by_problem,
    })
}

impl FetchedContestData {
    fn stage(self, destination: &std::path::Path) -> std::io::Result<()> {
        for (problem, samples) in self.contest.problems.iter().zip(self.samples_by_problem) {
            crate::workspace::save_samples(destination, problem, &samples)?;
        }
        crate::workspace::save_metadata(destination, &self.contest)
    }
}

fn fetch_samples_for_manifest(
    contest: &Contest,
    atcoder: &atcoder::AtCoderClient,
    reporter: &mut dyn Reporter,
) -> Result<Vec<Vec<Sample>>, AppError> {
    let total = contest.problems.len();
    let mut samples_by_problem = Vec::with_capacity(total);

    for (i, problem) in contest.problems.iter().enumerate() {
        if problem.sample_count == 0 {
            samples_by_problem.push(Vec::new());
            continue;
        }

        reporter.report(Event::ProblemFetching {
            index: &problem.index,
            current: i + 1,
            total,
        });
        let outline = atcoder::ProblemOutline::from(problem);
        let samples = fetch_problem_samples(atcoder, &outline, reporter)?;

        if samples.len() != problem.sample_count {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "remote sample count for problem {} is {}, but the local manifest requires {}; run `atc refresh` to synchronize remote changes",
                    problem.index,
                    samples.len(),
                    problem.sample_count
                ),
            )
            .into());
        }

        samples_by_problem.push(samples);
    }

    Ok(samples_by_problem)
}

fn fetch_problem_samples(
    atcoder: &atcoder::AtCoderClient,
    problem: &atcoder::ProblemOutline,
    reporter: &mut dyn Reporter,
) -> Result<Vec<Sample>, AppError> {
    let (samples, external_zip) = match atcoder.fetch_samples(problem) {
        Ok(atcoder::ProblemSamples::Normal(samples)) => (samples, false),
        Ok(atcoder::ProblemSamples::ExternalZip) => (Vec::new(), true),
        Err(error) => {
            reporter.report(Event::ProblemFetchFailed {
                index: &problem.index,
                error: &error.to_string(),
            });
            return Err(error.into());
        }
    };
    reporter.report(Event::ProblemFetched {
        index: &problem.index,
        samples: samples.len(),
        external_zip,
    });
    Ok(samples)
}

fn resolve_language(cli_language: Option<Language>, config: &Config) -> Language {
    cli_language.unwrap_or(config.defaults.language)
}

#[cfg(test)]
pub(crate) mod controlled_runs;
#[cfg(test)]
mod multi_source_tests;
#[cfg(test)]
mod tests;
