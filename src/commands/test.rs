use super::resolve_language;
use crate::comparator::{self, ComparisonResult};
use crate::config::{Config, RunnerConfig};
use crate::error::AppError;
use crate::language::Language;
use crate::model::{Contest, Problem, Sample};
use crate::runner::{self, ExecutionOutcome};
use crate::ui::{Event, Reporter};
use crate::workspace;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy)]
pub(super) enum CaseVerdict {
    Accepted,
    WrongAnswer,
    RuntimeError,
    TimedOut,
}

fn judge_case(sample: &Sample, result: &runner::ExecutionResult) -> CaseVerdict {
    match &result.outcome {
        ExecutionOutcome::TimedOut => CaseVerdict::TimedOut,

        ExecutionOutcome::Exited(status) if !status.success() => CaseVerdict::RuntimeError,

        ExecutionOutcome::Exited(_) if result.stdout_truncated || !result.stdout_is_utf8 => {
            CaseVerdict::WrongAnswer
        }

        ExecutionOutcome::Exited(_) => match comparator::compare(&sample.output, &result.stdout) {
            ComparisonResult::Accepted => CaseVerdict::Accepted,
            ComparisonResult::WrongAnswer => CaseVerdict::WrongAnswer,
        },
    }
}

pub(super) fn report_case_result(
    number: usize,
    sample: &Sample,
    result: &runner::ExecutionResult,
    debug: bool,
    reporter: &mut dyn Reporter,
) -> CaseVerdict {
    let verdict = judge_case(sample, result);

    match verdict {
        CaseVerdict::Accepted => {
            reporter.report(Event::TestCaseAccepted {
                number,
                elapsed: result.elapsed,
            });
        }

        CaseVerdict::WrongAnswer => {
            reporter.report(Event::TestCaseWrongAnswer {
                number,
                elapsed: result.elapsed,
            });
        }

        CaseVerdict::RuntimeError => {
            reporter.report(Event::TestCaseRuntimeError {
                number,
                elapsed: result.elapsed,
            });
        }

        CaseVerdict::TimedOut => {
            reporter.report(Event::TestCaseTimedOut {
                number,
                elapsed: result.elapsed,
            });
        }
    }
    if debug || matches!(verdict, CaseVerdict::WrongAnswer) {
        reporter.report(Event::TestCaseComparison {
            number,
            input: &sample.input,
            expected: &sample.output,
            actual: &result.stdout,
        });
    }

    if !result.stderr.is_empty() {
        reporter.report(Event::TestCaseStderr {
            number,
            stderr: &result.stderr,
        });
    }

    verdict
}

pub(super) fn run_test_cases(
    problem_index: &str,
    samples: &[Sample],
    stress_case: Option<&Sample>,
    debug: bool,
    mut execute_case: impl FnMut(&Sample) -> io::Result<runner::ExecutionResult>,
    reporter: &mut dyn Reporter,
) -> Result<(), AppError> {
    let total_cases = samples.len() + if stress_case.is_some() { 1 } else { 0 };
    reporter.report(Event::TestCaseLayout {
        problem_index,
        sample_cases: samples.len(),
        stress_case,
    });
    reporter.report(Event::TestRunStarted {
        problem_index,
        total_cases,
    });

    let mut accepted = 0;

    for (index, sample) in samples.iter().chain(stress_case).enumerate() {
        let result = execute_case(sample)?;

        let verdict = report_case_result(index + 1, sample, &result, debug, reporter);

        if matches!(verdict, CaseVerdict::Accepted) {
            accepted += 1;
        }
    }

    reporter.report(Event::TestRunFinished {
        problem_index,
        accepted,
        total_cases,
    });

    Ok(())
}

pub(super) fn report_compile_result(
    problem_index: &str,
    result: &runner::ExecutionResult,
    reporter: &mut dyn Reporter,
) -> bool {
    match &result.outcome {
        ExecutionOutcome::Exited(status) if status.success() => {
            if !result.stderr.is_empty() {
                reporter.report(Event::CompileDiagnostics {
                    problem_index,
                    stderr: &result.stderr,
                });
            }
            true
        }

        ExecutionOutcome::Exited(_) => {
            reporter.report(Event::CompileFailed {
                stderr: &result.stderr,
            });
            false
        }

        ExecutionOutcome::TimedOut => {
            reporter.report(Event::CompileTimedOut {
                elapsed: result.elapsed,
            });
            false
        }
    }
}

pub(super) fn find_problem<'a>(
    contest: &'a Contest,
    problem_index: &str,
) -> io::Result<&'a Problem> {
    let mut matches = contest
        .problems
        .iter()
        .filter(|problem| problem.index.eq_ignore_ascii_case(problem_index));

    let problem = matches.next().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("problem not found in this contest: {problem_index}"),
        )
    })?;

    if matches.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("ambiguous problem index in contest metadata: {problem_index}"),
        ));
    }

    Ok(problem)
}

pub(super) fn validate_debug_language(language: Language, debug: bool) -> io::Result<()> {
    if debug && language != Language::Cpp {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--debug is only supported for C++",
        ));
    }

    Ok(())
}

pub(crate) fn test(
    problem_index: &str,
    cli_contest: Option<&str>,
    cli_language: Option<Language>,
    debug: bool,
    reporter: &mut dyn Reporter,
) -> Result<(), AppError> {
    let cwd = std::env::current_dir()?;

    let destination = workspace::resolve_contest_target(&cwd, cli_contest)?;

    workspace::validate_workspace_marker(&destination)?;

    // このcontestに本当にそのproblemがあるか
    let contest = workspace::load_metadata(&destination)?;

    workspace::validate_contest_paths(&contest)?;
    if let Some(contest_id) = cli_contest {
        workspace::validate_contest_identity(&contest, contest_id)?;
    }

    let problem = find_problem(&contest, problem_index)?;

    let config = Config::load()?;
    let language = resolve_language(cli_language, &config);

    validate_debug_language(language, debug)?;

    // The CLI keeps testing the primary source `<index>.<extension>`.
    let source = primary_source_path(&destination, &contest, problem, language)?;
    test_problem(
        &destination,
        &contest.contest_id,
        problem,
        &source,
        language,
        &config.runner,
        debug,
        reporter,
    )
}

/// The path of the primary source of `problem`, named explicitly under the labels of
/// `contest`. The CLI commands run only primary sources.
pub(super) fn primary_source_path(
    destination: &Path,
    contest: &Contest,
    problem: &Problem,
    language: Language,
) -> io::Result<PathBuf> {
    let labels = contest
        .problems
        .iter()
        .map(|problem| problem.index.as_str());
    let name = crate::source_name::primary_source_name(labels, &problem.index, language)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid problem index: {}", problem.index),
            )
        })?;
    Ok(destination.join(name.file_name()))
}

// 通常の test / plain watch 用。
// cancel は絶対に発生しない。
// `source` は呼び出し側が確定したソースファイル（`language` はその言語）。
#[allow(clippy::too_many_arguments)]
pub(super) fn test_problem(
    destination: &Path,
    contest_id: &str,
    problem: &Problem,
    source: &Path,
    language: Language,
    runner_config: &RunnerConfig,
    debug: bool,
    reporter: &mut dyn Reporter,
) -> Result<(), AppError> {
    test_problem_with_debug_header_and_cancel(
        destination,
        contest_id,
        problem,
        source,
        language,
        runner_config,
        debug,
        reporter,
        crate::debug::materialize_debug_header,
        None,
    )
}

// TUI worker 用。
// worker の shutdown flag を is_cancelled として受け取る。
#[allow(clippy::too_many_arguments)]
pub(super) fn test_problem_with_cancel(
    destination: &Path,
    contest_id: &str,
    problem: &Problem,
    source: &Path,
    language: Language,
    runner_config: &RunnerConfig,
    debug: bool,
    reporter: &mut dyn Reporter,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<(), AppError> {
    test_problem_with_debug_header_and_cancel(
        destination,
        contest_id,
        problem,
        source,
        language,
        runner_config,
        debug,
        reporter,
        crate::debug::materialize_debug_header,
        Some(is_cancelled),
    )
}

// 既存テスト用。
// debug.hpp を作る処理だけ差し替えられる。
// cancel は発生しない。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn test_problem_with_debug_header(
    destination: &Path,
    contest_id: &str,
    problem: &Problem,
    source: &Path,
    language: Language,
    runner_config: &RunnerConfig,
    debug: bool,
    reporter: &mut dyn Reporter,
    materialize_debug_header: impl FnOnce() -> Result<std::path::PathBuf, AppError>,
) -> Result<(), AppError> {
    test_problem_with_debug_header_and_cancel(
        destination,
        contest_id,
        problem,
        source,
        language,
        runner_config,
        debug,
        reporter,
        materialize_debug_header,
        None,
    )
}

// 実際の test 処理は全部ここ。
// 上3つの関数は、この共通実装への入口。
#[allow(clippy::too_many_arguments)]
fn test_problem_with_debug_header_and_cancel(
    destination: &Path,
    contest_id: &str,
    problem: &Problem,
    source: &Path,
    language: Language,
    runner_config: &RunnerConfig,
    debug: bool,
    reporter: &mut dyn Reporter,
    materialize_debug_header: impl FnOnce() -> Result<std::path::PathBuf, AppError>,
    is_cancelled: Option<&dyn Fn() -> bool>,
) -> Result<(), AppError> {
    if !source.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("source file not found: {}", source.display()),
        )
        .into());
    }

    let (samples, snapshot) = workspace::load_test_samples(destination, contest_id, problem)?;
    let stress_case = match crate::stress::load_saved_case_for_task(
        destination,
        contest_id,
        problem,
        &snapshot,
    )? {
        crate::stress::SavedCaseLoad::Absent => None,
        crate::stress::SavedCaseLoad::Replay(sample) => Some(sample),
        crate::stress::SavedCaseLoad::AmbiguousV1WithoutExpected { kind } => {
            let reason = format!(
                "v1 {kind} has no expected.out; the saved case is unverified (historical or damaged). Review .atc/stress/{} and its recovery areas",
                problem.index
            );
            reporter.report(Event::SavedStressCaseSkipped {
                problem_index: &problem.index,
                reason: &reason,
            });
            None
        }
    };

    if samples.is_empty() && stress_case.is_none() {
        reporter.report(Event::NoSamples {
            problem_index: &problem.index,
        });

        return Ok(());
    }

    let timeout = duration_from_seconds(runner_config.timeout_seconds, "runner.timeout_seconds")?;

    let compile_timeout = duration_from_seconds(
        runner_config.compile_timeout_seconds,
        "runner.compile_timeout_seconds",
    )?;

    match language {
        Language::Python => {
            run_test_cases(
                &problem.index,
                &samples,
                stress_case.as_ref(),
                debug,
                |sample| {
                    if let Some(is_cancelled) = is_cancelled {
                        runner::execute_python_with_cancel_in(
                            source,
                            &sample.input,
                            &runner_config.python,
                            timeout,
                            is_cancelled,
                            destination,
                        )
                    } else {
                        runner::execute_python_in(
                            source,
                            &sample.input,
                            &runner_config.python,
                            timeout,
                            destination,
                        )
                    }
                },
                reporter,
            )?;
        }

        Language::Cpp => {
            let build_dir = tempfile::tempdir()?;

            let output =
                build_dir
                    .path()
                    .join(format!("{}{}", problem.index, std::env::consts::EXE_SUFFIX));

            let build_options = if debug {
                runner::BuildOptions {
                    debug_include_dir: Some(materialize_debug_header()?),
                }
            } else {
                runner::BuildOptions::default()
            };

            let compile_result = if let Some(is_cancelled) = is_cancelled {
                runner::compile_cpp_with_cancel_in(
                    source,
                    &output,
                    &runner_config.cpp_compiler,
                    &runner_config.cpp_flags,
                    compile_timeout,
                    &build_options,
                    is_cancelled,
                    destination,
                )?
            } else {
                runner::compile_cpp_in(
                    source,
                    &output,
                    &runner_config.cpp_compiler,
                    &runner_config.cpp_flags,
                    compile_timeout,
                    &build_options,
                    destination,
                )?
            };

            if !report_compile_result(&problem.index, &compile_result, reporter) {
                return Ok(());
            }

            run_test_cases(
                &problem.index,
                &samples,
                stress_case.as_ref(),
                debug,
                |sample| {
                    if let Some(is_cancelled) = is_cancelled {
                        runner::execute_with_cancel_in(
                            &output,
                            &[],
                            &sample.input,
                            timeout,
                            is_cancelled,
                            destination,
                        )
                    } else {
                        runner::execute_in(&output, &[], &sample.input, timeout, destination)
                    }
                },
                reporter,
            )?;
        }
    }

    Ok(())
}

pub(super) fn duration_from_seconds(seconds: f64, name: &str) -> io::Result<Duration> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{name} must be a positive finite duration"),
        ));
    }

    let duration = Duration::try_from_secs_f64(seconds).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid {name}: {error}"),
        )
    })?;

    if duration.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{name} is too small to represent as a positive duration"),
        ));
    }

    Ok(duration)
}
