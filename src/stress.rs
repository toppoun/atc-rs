use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::ambient_authority;
use cap_std::fs::{Dir as CapDir, OpenOptions as CapOpenOptions};
use serde::{Deserialize, Serialize};

use crate::attempt::io_error_is_clean_cancellation;
use crate::comparator::{self, ComparisonResult};
use crate::error::AppError;
use crate::language::Language;
use crate::model::Sample;
use crate::runner::{self, ExecutionOutcome};
use crate::safe_file;
use crate::ui::{Event, Reporter};
use crate::workspace;

const FAILURE_FORMAT_VERSION: u32 = 3;
const UNBOUND_FAILURE_FORMAT_VERSION: u32 = 2;
const LEGACY_FAILURE_FORMAT_VERSION: u32 = 1;
const FAILURE_GENERATION_FILES: [&str; 5] = [
    "failed.in",
    "actual.out",
    "expected.out",
    "stderr.txt",
    "meta.toml",
];
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// The Stress helpers of a problem sit next to its sources as
/// `<index>_gen.py` and `<index>_brute.py`. Source naming excludes exactly
/// these names, so both rules read the suffixes from here.
pub(crate) const GENERATOR_FILE_SUFFIX: &str = "_gen.py";
pub(crate) const BRUTE_FILE_SUFFIX: &str = "_brute.py";

#[derive(Debug)]
struct UnscopedStagingError(String);

impl fmt::Display for UnscopedStagingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for UnscopedStagingError {}

pub(crate) fn is_unscoped_load_error(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|source| source.is::<UnscopedStagingError>())
}

fn unscoped_staging_error(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, UnscopedStagingError(message))
}

#[derive(Debug)]
struct ProblemSavedCaseError {
    problem_index: String,
    source: io::Error,
}

impl fmt::Display for ProblemSavedCaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "cannot load saved stress case at .atc/stress/{}: {}",
            self.problem_index, self.source
        )
    }
}

impl std::error::Error for ProblemSavedCaseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

fn problem_saved_case_error(problem_index: &str, source: io::Error) -> io::Error {
    io::Error::new(
        source.kind(),
        ProblemSavedCaseError {
            problem_index: problem_index.to_owned(),
            source,
        },
    )
}

pub(crate) fn automatic_seed() -> io::Result<u64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| io::Error::other(format!("system clock is before UNIX epoch: {error}")))?;

    u64::try_from(elapsed.as_nanos()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "current time does not fit in a u64 stress seed",
        )
    })
}

#[derive(Debug, Clone)]
pub(crate) struct StressRequest {
    pub(crate) destination: PathBuf,
    pub(crate) contest_id: String,
    pub(crate) problem_index: String,
    pub(crate) task_id: String,
    pub(crate) candidate_source: PathBuf,
    pub(crate) candidate_language: Language,
    pub(crate) generator_source: PathBuf,
    pub(crate) reference_source: PathBuf,
    pub(crate) python: String,
    pub(crate) cpp_compiler: String,
    pub(crate) cpp_flags: Vec<String>,
    pub(crate) candidate_timeout: Duration,
    pub(crate) generator_timeout: Duration,
    pub(crate) reference_timeout: Duration,
    pub(crate) compile_timeout: Duration,
    pub(crate) base_seed: u64,
    pub(crate) count: Option<NonZeroU64>,
    pub(crate) debug: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateFailureKind {
    WrongAnswer,
    RuntimeError,
    TimedOut,
}

impl CandidateFailureKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::WrongAnswer => "WA",
            Self::RuntimeError => "RE",
            Self::TimedOut => "TLE",
        }
    }

    fn metadata_name(self) -> &'static str {
        match self {
            Self::WrongAnswer => "wrong-answer",
            Self::RuntimeError => "runtime-error",
            Self::TimedOut => "timed-out",
        }
    }
}

#[derive(Debug, Clone)]
pub struct StressFailure {
    pub(crate) kind: CandidateFailureKind,
    pub(crate) case_number: u64,
    pub(crate) base_seed: u64,
    pub(crate) seed: u64,
    pub(crate) input: String,
    pub(crate) expected: String,
    pub(crate) actual: String,
    pub(crate) stderr: String,
    pub(crate) elapsed: Duration,
}

#[derive(Debug, Clone)]
pub(crate) enum StressOutcome {
    Completed {
        cases: u64,
        elapsed: Duration,
    },
    Failed {
        failure: StressFailure,
        saved_to: PathBuf,
        elapsed: Duration,
    },
    Cancelled {
        cases: u64,
        elapsed: Duration,
    },
}

#[derive(Debug)]
pub enum StressError {
    CandidateCompileFailed { stderr: String },
    CandidateCompileTimedOut { elapsed: Duration },
    GeneratorRuntimeError { seed: u64, stderr: String },
    GeneratorTimedOut { seed: u64, elapsed: Duration },
    GeneratorOutputLimit { seed: u64 },
    GeneratorInvalidUtf8 { seed: u64 },
    ReferenceRuntimeError { seed: u64, stderr: String },
    ReferenceTimedOut { seed: u64, elapsed: Duration },
    ReferenceOutputLimit { seed: u64 },
    ReferenceInvalidUtf8 { seed: u64 },
    SeedOverflow { base_seed: u64, case_number: u64 },
}

impl fmt::Display for StressError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CandidateCompileFailed { stderr } => {
                write!(formatter, "candidate compilation failed")?;
                if !stderr.is_empty() {
                    write!(formatter, ":\n{stderr}")?;
                }
                Ok(())
            }
            Self::CandidateCompileTimedOut { elapsed } => {
                write!(
                    formatter,
                    "candidate compilation timed out after {elapsed:.2?}"
                )
            }
            Self::GeneratorRuntimeError { seed, stderr } => {
                write!(formatter, "generator failed for seed {seed}")?;
                if !stderr.is_empty() {
                    write!(formatter, ":\n{stderr}")?;
                }
                Ok(())
            }
            Self::GeneratorTimedOut { seed, elapsed } => {
                write!(
                    formatter,
                    "generator timed out for seed {seed} after {elapsed:.2?}"
                )
            }
            Self::GeneratorInvalidUtf8 { seed } => {
                write!(formatter, "generator emitted invalid UTF-8 for seed {seed}")
            }
            Self::GeneratorOutputLimit { seed } => {
                write!(
                    formatter,
                    "generator output exceeded the capture limit for seed {seed}"
                )
            }
            Self::ReferenceRuntimeError { seed, stderr } => {
                write!(formatter, "reference program failed for seed {seed}")?;
                if !stderr.is_empty() {
                    write!(formatter, ":\n{stderr}")?;
                }
                Ok(())
            }
            Self::ReferenceTimedOut { seed, elapsed } => {
                write!(
                    formatter,
                    "reference program timed out for seed {seed} after {elapsed:.2?}"
                )
            }
            Self::ReferenceInvalidUtf8 { seed } => {
                write!(
                    formatter,
                    "reference program emitted invalid UTF-8 for seed {seed}"
                )
            }
            Self::ReferenceOutputLimit { seed } => write!(
                formatter,
                "reference program output exceeded the capture limit for seed {seed}"
            ),
            Self::SeedOverflow {
                base_seed,
                case_number,
            } => write!(
                formatter,
                "stress seed overflow: base seed {base_seed}, case {case_number}"
            ),
        }
    }
}

impl std::error::Error for StressError {}

pub(crate) fn run(
    request: &StressRequest,
    reporter: &mut dyn Reporter,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<StressOutcome, AppError> {
    let started = Instant::now();

    if is_cancelled() {
        let outcome = StressOutcome::Cancelled {
            cases: 0,
            elapsed: started.elapsed(),
        };
        report_terminal_outcome(request, &outcome, reporter);
        return Ok(outcome);
    }

    let contest = workspace::ContestTaskSnapshot::capture(
        &request.destination,
        &request.contest_id,
        &request.problem_index,
        &request.task_id,
    )?;
    load_bound_saved_case(
        &request.destination,
        &request.contest_id,
        &request.problem_index,
        &request.task_id,
        &contest,
    )?;
    let prepared = match PreparedCandidate::prepare(request, reporter, is_cancelled)? {
        PrepareOutcome::Ready(candidate) => candidate,
        PrepareOutcome::Cancelled => {
            let outcome = StressOutcome::Cancelled {
                cases: 0,
                elapsed: started.elapsed(),
            };
            report_terminal_outcome(request, &outcome, reporter);
            return Ok(outcome);
        }
    };

    reporter.report(Event::StressStarted {
        problem_index: &request.problem_index,
        base_seed: request.base_seed,
        case_limit: request.count.map(NonZeroU64::get),
    });

    let loop_started = Instant::now();
    let mut passed = 0_u64;
    let mut case_number = 1_u64;
    let mut last_progress = loop_started;

    loop {
        if let Some(limit) = request.count
            && passed >= limit.get()
        {
            contest.revalidate(&request.destination)?;
            let outcome = StressOutcome::Completed {
                cases: passed,
                elapsed: loop_started.elapsed(),
            };
            report_terminal_outcome(request, &outcome, reporter);
            return Ok(outcome);
        }

        if is_cancelled() {
            let outcome = StressOutcome::Cancelled {
                cases: passed,
                elapsed: loop_started.elapsed(),
            };
            report_terminal_outcome(request, &outcome, reporter);
            return Ok(outcome);
        }

        let seed = seed_for_case(request.base_seed, case_number)?;

        let input = match run_generator(request, seed, is_cancelled)? {
            ProcessStep::Completed(input) => input,
            ProcessStep::Cancelled => {
                let outcome = StressOutcome::Cancelled {
                    cases: passed,
                    elapsed: loop_started.elapsed(),
                };
                report_terminal_outcome(request, &outcome, reporter);
                return Ok(outcome);
            }
        };

        let candidate = match prepared.execute(request, &input, is_cancelled)? {
            ProcessStep::Completed(result) => result,
            ProcessStep::Cancelled => {
                let outcome = StressOutcome::Cancelled {
                    cases: passed,
                    elapsed: loop_started.elapsed(),
                };
                report_terminal_outcome(request, &outcome, reporter);
                return Ok(outcome);
            }
        };

        let candidate_failure = candidate_failure_kind(&candidate);

        let expected = match run_reference(request, &input, seed, is_cancelled)? {
            ProcessStep::Completed(expected) => expected,
            ProcessStep::Cancelled => {
                let outcome = StressOutcome::Cancelled {
                    cases: passed,
                    elapsed: loop_started.elapsed(),
                };
                report_terminal_outcome(request, &outcome, reporter);
                return Ok(outcome);
            }
        };

        let failure_kind = candidate_failure.or_else(|| {
            matches!(
                comparator::compare(&expected, &candidate.stdout),
                ComparisonResult::WrongAnswer
            )
            .then_some(CandidateFailureKind::WrongAnswer)
        });

        if let Some(kind) = failure_kind {
            let failure = StressFailure {
                kind,
                case_number,
                base_seed: request.base_seed,
                seed,
                input,
                expected,
                actual: candidate.stdout,
                stderr: candidate.stderr,
                elapsed: candidate.elapsed,
            };

            return finish_failure(
                request,
                &contest,
                failure,
                passed,
                loop_started,
                reporter,
                is_cancelled,
            );
        }

        passed = passed.checked_add(1).ok_or_else(|| {
            AppError::from(StressError::SeedOverflow {
                base_seed: request.base_seed,
                case_number,
            })
        })?;

        let now = Instant::now();
        if now.duration_since(last_progress) >= PROGRESS_INTERVAL {
            let elapsed = loop_started.elapsed();
            reporter.report(Event::StressProgress {
                problem_index: &request.problem_index,
                case_number,
                seed,
                passed,
                elapsed,
                cases_per_second: rate(passed, elapsed),
            });
            last_progress = now;
        }

        if let Some(limit) = request.count
            && passed >= limit.get()
        {
            contest.revalidate(&request.destination)?;
            let outcome = StressOutcome::Completed {
                cases: passed,
                elapsed: loop_started.elapsed(),
            };
            report_terminal_outcome(request, &outcome, reporter);
            return Ok(outcome);
        }

        case_number = case_number.checked_add(1).ok_or_else(|| {
            AppError::from(StressError::SeedOverflow {
                base_seed: request.base_seed,
                case_number: u64::MAX,
            })
        })?;
    }
}

fn finish_failure(
    request: &StressRequest,
    contest: &workspace::ContestTaskSnapshot,
    failure: StressFailure,
    passed: u64,
    loop_started: Instant,
    reporter: &mut dyn Reporter,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<StressOutcome, AppError> {
    if is_cancelled() {
        let outcome = StressOutcome::Cancelled {
            cases: passed,
            elapsed: loop_started.elapsed(),
        };
        report_terminal_outcome(request, &outcome, reporter);
        return Ok(outcome);
    }

    let saved_to = match persist_failure_for_task(request, contest, &failure, is_cancelled)? {
        PersistenceOutcome::Saved(path) => path,
        PersistenceOutcome::Cancelled => {
            let outcome = StressOutcome::Cancelled {
                cases: passed,
                elapsed: loop_started.elapsed(),
            };
            report_terminal_outcome(request, &outcome, reporter);
            return Ok(outcome);
        }
    };

    let outcome = StressOutcome::Failed {
        failure,
        saved_to,
        elapsed: loop_started.elapsed(),
    };
    report_terminal_outcome(request, &outcome, reporter);
    Ok(outcome)
}

fn report_terminal_outcome(
    request: &StressRequest,
    outcome: &StressOutcome,
    reporter: &mut dyn Reporter,
) {
    match outcome {
        StressOutcome::Completed { cases, elapsed } => {
            reporter.report(Event::StressFinished {
                problem_index: &request.problem_index,
                cases: *cases,
                elapsed: *elapsed,
            });
        }
        StressOutcome::Failed {
            failure,
            saved_to,
            elapsed,
        } => {
            reporter.report(Event::StressFailed {
                problem_index: &request.problem_index,
                failure,
                saved_to,
                elapsed: *elapsed,
            });
        }
        StressOutcome::Cancelled { cases, elapsed } => {
            reporter.report(Event::StressCancelled {
                problem_index: &request.problem_index,
                cases: *cases,
                elapsed: *elapsed,
            });
        }
    }
}

fn seed_for_case(base_seed: u64, case_number: u64) -> Result<u64, AppError> {
    let offset = case_number.checked_sub(1).ok_or_else(|| {
        AppError::from(StressError::SeedOverflow {
            base_seed,
            case_number,
        })
    })?;

    base_seed.checked_add(offset).ok_or_else(|| {
        AppError::from(StressError::SeedOverflow {
            base_seed,
            case_number,
        })
    })
}

fn rate(cases: u64, elapsed: Duration) -> f64 {
    let seconds = elapsed.as_secs_f64();
    if seconds == 0.0 {
        0.0
    } else {
        cases as f64 / seconds
    }
}

enum PrepareOutcome {
    Ready(PreparedCandidate),
    Cancelled,
}

enum PreparedCandidate {
    Python {
        source: PathBuf,
    },
    Cpp {
        _build_dir: tempfile::TempDir,
        executable: PathBuf,
    },
}

impl PreparedCandidate {
    fn prepare(
        request: &StressRequest,
        reporter: &mut dyn Reporter,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<PrepareOutcome, AppError> {
        match request.candidate_language {
            Language::Python => Ok(PrepareOutcome::Ready(Self::Python {
                source: request.candidate_source.clone(),
            })),
            Language::Cpp => {
                let build_dir = tempfile::tempdir()?;
                let executable = build_dir.path().join(format!(
                    "{}{}",
                    request.problem_index,
                    std::env::consts::EXE_SUFFIX
                ));

                let build_options = if request.debug {
                    runner::BuildOptions {
                        debug_include_dir: Some(crate::debug::materialize_debug_header()?),
                    }
                } else {
                    runner::BuildOptions::default()
                };

                let result = match runner::compile_cpp_with_cancel_in(
                    &request.candidate_source,
                    &executable,
                    &request.cpp_compiler,
                    &request.cpp_flags,
                    request.compile_timeout,
                    &build_options,
                    is_cancelled,
                    &request.destination,
                ) {
                    Ok(result) => result,
                    Err(error) if io_error_is_clean_cancellation(&error) => {
                        return Ok(PrepareOutcome::Cancelled);
                    }
                    Err(error) => return Err(error.into()),
                };

                match result.outcome {
                    ExecutionOutcome::Exited(status) if status.success() => {
                        if !result.stderr.is_empty() {
                            reporter.report(Event::CompileDiagnostics {
                                problem_index: &request.problem_index,
                                stderr: &result.stderr,
                            });
                        }
                    }
                    ExecutionOutcome::Exited(_) => {
                        return Err(StressError::CandidateCompileFailed {
                            stderr: result.stderr,
                        }
                        .into());
                    }
                    ExecutionOutcome::TimedOut => {
                        return Err(StressError::CandidateCompileTimedOut {
                            elapsed: result.elapsed,
                        }
                        .into());
                    }
                }

                Ok(PrepareOutcome::Ready(Self::Cpp {
                    _build_dir: build_dir,
                    executable,
                }))
            }
        }
    }

    fn execute(
        &self,
        request: &StressRequest,
        input: &str,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<ProcessStep<runner::ExecutionResult>, AppError> {
        let result = match self {
            Self::Python { source } => runner::execute_python_with_cancel_in(
                source,
                input,
                &request.python,
                request.candidate_timeout,
                is_cancelled,
                &request.destination,
            ),
            Self::Cpp { executable, .. } => runner::execute_with_cancel_in(
                executable,
                &[],
                input,
                request.candidate_timeout,
                is_cancelled,
                &request.destination,
            ),
        };

        process_step(result)
    }
}

enum ProcessStep<T> {
    Completed(T),
    Cancelled,
}

fn process_step<T>(result: io::Result<T>) -> Result<ProcessStep<T>, AppError> {
    match result {
        Ok(value) => Ok(ProcessStep::Completed(value)),
        Err(error) if io_error_is_clean_cancellation(&error) => Ok(ProcessStep::Cancelled),
        Err(error) => Err(error.into()),
    }
}

fn run_generator(
    request: &StressRequest,
    seed: u64,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<ProcessStep<String>, AppError> {
    let args = vec![
        request.generator_source.as_os_str().to_owned(),
        OsString::from(seed.to_string()),
    ];

    let result = match process_step(runner::execute_with_cancel_in(
        Path::new(&request.python),
        &args,
        "",
        request.generator_timeout,
        is_cancelled,
        &request.destination,
    ))? {
        ProcessStep::Completed(result) => result,
        ProcessStep::Cancelled => return Ok(ProcessStep::Cancelled),
    };

    match result.outcome {
        ExecutionOutcome::Exited(status) if status.success() && result.stdout_truncated => {
            Err(StressError::GeneratorOutputLimit { seed }.into())
        }
        ExecutionOutcome::Exited(status) if status.success() && result.stdout_is_utf8 => {
            Ok(ProcessStep::Completed(result.stdout))
        }
        ExecutionOutcome::Exited(status) if status.success() => {
            Err(StressError::GeneratorInvalidUtf8 { seed }.into())
        }
        ExecutionOutcome::Exited(_) => Err(StressError::GeneratorRuntimeError {
            seed,
            stderr: result.stderr,
        }
        .into()),
        ExecutionOutcome::TimedOut => Err(StressError::GeneratorTimedOut {
            seed,
            elapsed: result.elapsed,
        }
        .into()),
    }
}

fn run_reference(
    request: &StressRequest,
    input: &str,
    seed: u64,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<ProcessStep<String>, AppError> {
    let result = match process_step(runner::execute_python_with_cancel_in(
        &request.reference_source,
        input,
        &request.python,
        request.reference_timeout,
        is_cancelled,
        &request.destination,
    ))? {
        ProcessStep::Completed(result) => result,
        ProcessStep::Cancelled => return Ok(ProcessStep::Cancelled),
    };

    match result.outcome {
        ExecutionOutcome::Exited(status) if status.success() && result.stdout_truncated => {
            Err(StressError::ReferenceOutputLimit { seed }.into())
        }
        ExecutionOutcome::Exited(status) if status.success() && result.stdout_is_utf8 => {
            Ok(ProcessStep::Completed(result.stdout))
        }
        ExecutionOutcome::Exited(status) if status.success() => {
            Err(StressError::ReferenceInvalidUtf8 { seed }.into())
        }
        ExecutionOutcome::Exited(_) => Err(StressError::ReferenceRuntimeError {
            seed,
            stderr: result.stderr,
        }
        .into()),
        ExecutionOutcome::TimedOut => Err(StressError::ReferenceTimedOut {
            seed,
            elapsed: result.elapsed,
        }
        .into()),
    }
}

fn candidate_failure_kind(result: &runner::ExecutionResult) -> Option<CandidateFailureKind> {
    match &result.outcome {
        ExecutionOutcome::TimedOut => Some(CandidateFailureKind::TimedOut),
        ExecutionOutcome::Exited(status) if !status.success() => {
            Some(CandidateFailureKind::RuntimeError)
        }
        ExecutionOutcome::Exited(_) if result.stdout_truncated || !result.stdout_is_utf8 => {
            Some(CandidateFailureKind::WrongAnswer)
        }
        ExecutionOutcome::Exited(_) => None,
    }
}

#[derive(Serialize)]
struct FailureMetadata<'a> {
    version: u32,
    contest: &'a str,
    problem: &'a str,
    task_id: &'a str,
    kind: &'a str,
    case: u64,
    base_seed: u64,
    seed: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredFailureMetadata {
    version: u32,
    contest: String,
    problem: String,
    task_id: Option<String>,
    kind: String,
    case: u64,
    base_seed: u64,
    seed: u64,
}

#[derive(Debug)]
enum PersistenceOutcome {
    Saved(PathBuf),
    Cancelled,
}

fn persist_failure_for_task(
    request: &StressRequest,
    contest: &workspace::ContestTaskSnapshot,
    failure: &StressFailure,
    is_cancelled: &dyn Fn() -> bool,
) -> io::Result<PersistenceOutcome> {
    persist_failure_inner(
        request,
        failure,
        is_cancelled,
        Some(contest),
        || {},
        || {},
        || {},
    )
}

#[cfg(test)]
fn persist_failure(
    request: &StressRequest,
    failure: &StressFailure,
    is_cancelled: &dyn Fn() -> bool,
) -> io::Result<PersistenceOutcome> {
    persist_failure_with_hooks(request, failure, is_cancelled, || {}, || {})
}

#[cfg(test)]
fn persist_failure_with_hooks(
    request: &StressRequest,
    failure: &StressFailure,
    is_cancelled: &dyn Fn() -> bool,
    before_install: impl FnOnce(),
    before_recovery_cleanup: impl FnOnce(),
) -> io::Result<PersistenceOutcome> {
    persist_failure_with_cleanup_hook(
        request,
        failure,
        is_cancelled,
        before_install,
        before_recovery_cleanup,
        || {},
    )
}

#[cfg(test)]
fn persist_failure_with_cleanup_hook(
    request: &StressRequest,
    failure: &StressFailure,
    is_cancelled: &dyn Fn() -> bool,
    before_install: impl FnOnce(),
    before_recovery_cleanup: impl FnOnce(),
    before_staging_cleanup: impl FnOnce(),
) -> io::Result<PersistenceOutcome> {
    persist_failure_inner(
        request,
        failure,
        is_cancelled,
        None,
        before_install,
        before_recovery_cleanup,
        before_staging_cleanup,
    )
}

fn persist_failure_inner(
    request: &StressRequest,
    failure: &StressFailure,
    is_cancelled: &dyn Fn() -> bool,
    contest: Option<&workspace::ContestTaskSnapshot>,
    before_install: impl FnOnce(),
    before_recovery_cleanup: impl FnOnce(),
    before_staging_cleanup: impl FnOnce(),
) -> io::Result<PersistenceOutcome> {
    workspace::validate_problem_index(&request.problem_index)?;
    workspace::validate_workspace_marker(&request.destination)?;
    let revalidate_contest =
        || contest.map_or(Ok(()), |contest| contest.revalidate(&request.destination));
    revalidate_contest()?;

    let stress_root = request.destination.join(".atc").join("stress");
    ensure_real_directory(&stress_root, "stress directory")?;
    let stress_directory = open_stress_directory(&request.destination)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("stress directory disappeared: {}", stress_root.display()),
        )
    })?;
    let generation_lock = open_stress_lock(&stress_directory, &request.problem_index)?;

    if is_cancelled() {
        return Ok(PersistenceOutcome::Cancelled);
    }

    loop {
        if is_cancelled() {
            return Ok(PersistenceOutcome::Cancelled);
        }

        match generation_lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    let _contest_lock = contest
        .map(|_| workspace::lock_contest_update(&request.destination, true))
        .transpose()?;
    revalidate_contest()?;
    ensure_no_interrupted_generation(
        &stress_directory,
        &request.contest_id,
        &request.problem_index,
        &generation_lock,
    )?;
    let target = stress_root.join(saved_generation_name(
        &stress_directory,
        &request.problem_index,
    )?);
    let target_exists = existing_real_directory(&target, "stress failure directory")?;
    let previous_snapshot = if target_exists {
        validate_failure_generation(&target, request)?;
        Some(safe_file::read_tree_snapshot(&target)?)
    } else {
        None
    };

    let staging_prefix = format!(
        ".stress-staging-{}-{}-",
        request.problem_index.len(),
        request.problem_index
    );
    let staging = safe_file::PreservedTempDir::new(
        tempfile::Builder::new()
            .prefix(&staging_prefix)
            .tempdir_in(&stress_root)?,
    );
    let new_generation = staging.path().join("new");
    let previous_generation = staging.path().join("previous");
    fs::create_dir(&new_generation)?;

    write_new_file(&new_generation.join("failed.in"), &failure.input)?;
    write_new_file(&new_generation.join("actual.out"), &failure.actual)?;

    write_new_file(&new_generation.join("expected.out"), &failure.expected)?;

    if !failure.stderr.is_empty() {
        write_new_file(&new_generation.join("stderr.txt"), &failure.stderr)?;
    }

    let metadata = FailureMetadata {
        version: FAILURE_FORMAT_VERSION,
        contest: &request.contest_id,
        problem: &request.problem_index,
        task_id: &request.task_id,
        kind: failure.kind.metadata_name(),
        case: failure.case_number,
        base_seed: failure.base_seed,
        seed: failure.seed,
    };
    let metadata = toml::to_string_pretty(&metadata).map_err(io::Error::other)?;
    write_new_file(&new_generation.join("meta.toml"), &metadata)?;
    sync_directory(&new_generation)?;

    let recovery_identity = safe_file::RecoveryIdentity::new(
        "stress",
        &request.contest_id,
        Some(&request.problem_index),
    );
    safe_file::write_recovery_intent(staging.path(), &recovery_identity)?;

    // Once the old generation is moved, cancellation can no longer win without either hiding a
    // committed failure or requiring a destructive rollback.
    if is_cancelled() {
        complete_stress_recovery(staging, &recovery_identity, "aborted")?;
        return Ok(PersistenceOutcome::Cancelled);
    }

    // destructive swap直前に再検査する。symlinkやfileへ差し替わっていたら止める。
    let target_still_exists = existing_real_directory(&target, "stress failure directory")?;
    if target_still_exists != target_exists {
        let error = io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "stress failure destination changed while preparing update: {}",
                target.display()
            ),
        );
        return Err(abort_stress_recovery(staging, &recovery_identity, error));
    }

    if target_exists {
        let staged_snapshot = safe_file::read_tree_snapshot(&new_generation)?;
        if let Err(error) = safe_file::rename_noclobber(&target, &previous_generation) {
            let unchanged = revalidate_contest()
                .and_then(|()| {
                    validate_previous_failure_snapshot(&target, previous_snapshot.as_ref().unwrap())
                })
                .and_then(|()| {
                    validate_previous_failure_snapshot(&new_generation, &staged_snapshot)
                })
                .and_then(|()| safe_file::require_absent(&previous_generation));
            return Err(match unchanged {
                Ok(()) => abort_stress_recovery(staging, &recovery_identity, error),
                Err(check) => incomplete_stress_recovery(staging, error, check),
            });
        }
        if let Err(error) =
            validate_failure_generation(&previous_generation, request).and_then(|()| {
                validate_previous_failure_snapshot(
                    &previous_generation,
                    previous_snapshot.as_ref().unwrap(),
                )
            })
        {
            return Err(rollback_previous_generation(
                staging,
                &target,
                &previous_generation,
                &recovery_identity,
                error,
            ));
        }
    }

    before_install();

    if let Err(error) =
        revalidate_contest().and_then(|()| safe_file::rename_noclobber(&new_generation, &target))
    {
        if target_exists {
            return Err(rollback_previous_generation(
                staging,
                &target,
                &previous_generation,
                &recovery_identity,
                error,
            ));
        }

        return Err(abort_stress_recovery(staging, &recovery_identity, error));
    }

    before_recovery_cleanup();
    if target_exists
        && let Err(error) =
            validate_failure_generation(&previous_generation, request).and_then(|()| {
                validate_previous_failure_snapshot(
                    &previous_generation,
                    previous_snapshot.as_ref().unwrap(),
                )
            })
    {
        let kind = error.kind();
        let recovery_path = staging.keep();
        return Err(io::Error::new(
            kind,
            format!(
                "installed new stress failure {}, but the previous generation changed before cleanup: {error}; recovery data kept at {}",
                target.display(),
                recovery_path.display()
            ),
        ));
    }

    before_staging_cleanup();
    if let Err(error) = revalidate_contest() {
        return Err(incomplete_stress_recovery(
            staging,
            io::Error::other("new stress failure installed before the contest changed"),
            error,
        ));
    }
    let staging_path = staging.path().to_path_buf();
    if let Err(error) = complete_stress_staging(staging, request, target_exists, &recovery_identity)
    {
        return Err(io::Error::new(
            error.kind(),
            format!(
                "stress failure installed at {}, but recovery completion failed at {}: {error}; recovery check required before another save",
                target.display(),
                staging_path.display()
            ),
        ));
    }

    Ok(PersistenceOutcome::Saved(target))
}

fn validate_previous_failure_snapshot(
    path: &Path,
    expected: &safe_file::TreeSnapshot,
) -> io::Result<()> {
    if &safe_file::read_tree_snapshot(path)? != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "previous stress generation changed during update: {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn complete_stress_staging(
    staging: safe_file::PreservedTempDir,
    request: &StressRequest,
    had_previous: bool,
    recovery_identity: &safe_file::RecoveryIdentity,
) -> io::Result<()> {
    let root = staging.path();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        if entry.file_name() != safe_file::RECOVERY_INTENT
            && (entry.file_name() != "previous" || !had_previous)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "stress staging contains an unowned entry: {}",
                    entry.path().display()
                ),
            ));
        }
    }
    if had_previous {
        let previous = root.join("previous");
        if !existing_real_directory(&previous, "previous stress generation")? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "previous stress generation is missing: {}",
                    previous.display()
                ),
            ));
        }
        validate_failure_generation(&previous, request)?;
    }
    complete_stress_recovery(staging, recovery_identity, "recovery").map(|_| ())
}

fn complete_stress_recovery(
    staging: safe_file::PreservedTempDir,
    identity: &safe_file::RecoveryIdentity,
    state: &str,
) -> io::Result<PathBuf> {
    let root = staging.path();
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "stress staging name is not Unicode",
            )
        })?;
    let suffix = name.strip_prefix(".stress-staging-").ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "unexpected stress staging name")
    })?;
    let completed = root.with_file_name(format!(".stress-{state}-{suffix}"));
    safe_file::complete_recovery(staging, &completed, identity)
}

fn abort_stress_recovery(
    staging: safe_file::PreservedTempDir,
    identity: &safe_file::RecoveryIdentity,
    original: io::Error,
) -> io::Error {
    let kind = original.kind();
    match complete_stress_recovery(staging, identity, "aborted") {
        Ok(path) => io::Error::new(
            kind,
            format!(
                "{original}; attempted generation kept at {}",
                path.display()
            ),
        ),
        Err(error) => io::Error::new(
            kind,
            format!("{original}; recovery completion also failed: {error}"),
        ),
    }
}

fn incomplete_stress_recovery(
    staging: safe_file::PreservedTempDir,
    original: io::Error,
    verification: io::Error,
) -> io::Error {
    io::Error::new(
        original.kind(),
        format!(
            "{original}; could not verify a safe final state: {verification}; recovery data kept at {}",
            staging.keep().display()
        ),
    )
}

fn validate_failure_generation(path: &Path, request: &StressRequest) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "stress failure generation contains a non-Unicode entry: {}",
                    entry.path().display()
                ),
            )
        })?;

        if stress_entry_is_reparse(&entry.path())?
            || !FAILURE_GENERATION_FILES.contains(&name)
            || !entry.file_type()?.is_file()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "stress failure generation contains an unowned entry: {}",
                    entry.path().display()
                ),
            ));
        }
    }

    for required in ["failed.in", "actual.out", "meta.toml"] {
        if !existing_regular_file(&path.join(required), "stress failure file")? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "stress failure generation is missing {required}: {}",
                    path.display()
                ),
            ));
        }
    }

    let metadata_path = path.join("meta.toml");
    let metadata: StoredFailureMetadata = toml::from_str(&fs::read_to_string(&metadata_path)?)
        .map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "invalid stress metadata {}: {error}",
                    metadata_path.display()
                ),
            )
        })?;

    if !matches!(
        metadata.version,
        LEGACY_FAILURE_FORMAT_VERSION | UNBOUND_FAILURE_FORMAT_VERSION | FAILURE_FORMAT_VERSION
    ) || metadata.contest != request.contest_id
        || !metadata
            .problem
            .eq_ignore_ascii_case(&request.problem_index)
        || metadata.case == 0
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "stress failure metadata does not own generation {}",
                path.display()
            ),
        ));
    }

    let expected_seed = metadata
        .case
        .checked_sub(1)
        .and_then(|offset| metadata.base_seed.checked_add(offset));
    if expected_seed != Some(metadata.seed) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "stress failure metadata has inconsistent seed mapping: {}",
                metadata_path.display()
            ),
        ));
    }

    match metadata.kind.as_str() {
        "wrong-answer" => {
            if !existing_regular_file(&path.join("expected.out"), "stress expected output")? {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "wrong-answer stress generation is missing expected.out: {}",
                        path.display()
                    ),
                ));
            }
        }
        // Historical v1 RE/TLE generations did not include expected.out. New generations do.
        "runtime-error" | "timed-out" if metadata.version == LEGACY_FAILURE_FORMAT_VERSION => {}
        "runtime-error" | "timed-out" => {
            if !existing_regular_file(&path.join("expected.out"), "stress expected output")? {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "stress generation is missing expected.out: {}",
                        path.display()
                    ),
                ));
            }
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown stress failure kind in {}", metadata_path.display()),
            ));
        }
    }

    // Use the same snapshot and content checks as ordinary tests before moving the old
    // generation. A legacy RE/TLE without expected.out remains valid but cannot be replayed.
    let generation = CapDir::open_ambient_dir(path, ambient_authority())?;
    let snapshot = open_saved_case_snapshot(&generation)?;
    read_saved_case_snapshot(
        snapshot,
        &request.contest_id,
        &request.problem_index,
        Some(&request.task_id),
    )?;

    Ok(())
}

fn valid_failure_metadata(
    metadata: &StoredFailureMetadata,
    contest_id: &str,
    problem_index: &str,
) -> bool {
    matches!(
        metadata.version,
        LEGACY_FAILURE_FORMAT_VERSION | UNBOUND_FAILURE_FORMAT_VERSION | FAILURE_FORMAT_VERSION
    ) && metadata.contest == contest_id
        && metadata.problem.eq_ignore_ascii_case(problem_index)
        && match metadata.version {
            FAILURE_FORMAT_VERSION => metadata
                .task_id
                .as_deref()
                .is_some_and(workspace::is_safe_atcoder_id),
            _ => metadata.task_id.is_none(),
        }
        && metadata.case != 0
        && metadata
            .case
            .checked_sub(1)
            .and_then(|offset| metadata.base_seed.checked_add(offset))
            == Some(metadata.seed)
        && matches!(
            metadata.kind.as_str(),
            "wrong-answer" | "runtime-error" | "timed-out"
        )
}

fn rollback_previous_generation(
    staging: safe_file::PreservedTempDir,
    target: &Path,
    previous_generation: &Path,
    identity: &safe_file::RecoveryIdentity,
    original: io::Error,
) -> io::Error {
    if let Err(rollback_error) = safe_file::rename_noclobber(previous_generation, target) {
        let kind = original.kind();
        let recovery_path = staging.keep();
        return io::Error::new(
            kind,
            format!(
                "failed to replace stress failure {}: {original}; rollback also failed: {rollback_error}; recovery data kept at {}",
                target.display(),
                recovery_path.display()
            ),
        );
    }

    abort_stress_recovery(staging, identity, original)
}

/// Saved Stress cases of every problem of `contest`, for one view preparation step.
///
/// One snapshot binds the contest and all of its problems up front (two manifest reads and
/// one parse, instead of a capture per problem). Each problem opens the Stress directory
/// from revalidated Contest and marker handles. It keeps its own shared generation lock
/// and revalidates the binding after the read.
///
/// The outer `Err` is a contest-wide failure (as `is_unscoped_load_error`). The inner results
/// are problem-local failures, one per problem in order.
pub(crate) fn load_saved_cases_for_view(
    destination: &Path,
    contest: &crate::model::Contest,
) -> io::Result<Vec<io::Result<Option<Sample>>>> {
    load_saved_cases_for_view_with_hook(destination, contest, |_| {})
}

/// `load_saved_cases_for_view` with a hook at `Some(position)` before each problem's
/// load, or at `None` after the absence of `.atc/stress` was observed.
fn load_saved_cases_for_view_with_hook(
    destination: &Path,
    contest: &crate::model::Contest,
    mut at: impl FnMut(Option<usize>),
) -> io::Result<Vec<io::Result<Option<Sample>>>> {
    if contest.problems.is_empty() {
        return Ok(Vec::new());
    }
    let (snapshot, directories) = workspace::ContestTaskSnapshot::capture_problems(
        destination,
        &contest.contest_id,
        &contest.problems,
    )
    .map_err(unscoped_binding_error)?;
    let mut storage = match open_stress_at(&directories.marker, destination) {
        Ok(None) => {
            drop(directories);
            at(None);
            snapshot
                .revalidate(destination)
                .map_err(unscoped_binding_error)?;
            return Ok(contest.problems.iter().map(|_| Ok(None)).collect());
        }
        Ok(Some((_, identity))) => Some(identity),
        // Let each problem report an inaccessible or unsafe Stress entry.
        Err(_) => None,
    };
    drop(directories);
    let mut cases = Vec::with_capacity(contest.problems.len());
    for (position, problem) in contest.problems.iter().enumerate() {
        at(Some(position));
        match load_bound_saved_case_in(
            destination,
            &contest.contest_id,
            &problem.index,
            &problem.task_id,
            &snapshot,
            &mut storage,
            |_| {},
        ) {
            Ok(SavedCaseLoad::Replay(sample)) => cases.push(Ok(Some(sample))),
            Ok(SavedCaseLoad::Absent | SavedCaseLoad::AmbiguousV1WithoutExpected { .. }) => {
                cases.push(Ok(None));
            }
            Err(error) if is_unscoped_load_error(&error) => return Err(error),
            Err(error) => cases.push(Err(error)),
        }
    }
    Ok(cases)
}

pub(crate) fn load_saved_case_for_task(
    destination: &Path,
    contest_id: &str,
    problem: &crate::model::Problem,
    contest: &workspace::ContestTaskSnapshot,
) -> io::Result<SavedCaseLoad> {
    load_bound_saved_case(
        destination,
        contest_id,
        &problem.index,
        &problem.task_id,
        contest,
    )
}

fn load_bound_saved_case(
    destination: &Path,
    contest_id: &str,
    problem_index: &str,
    task_id: &str,
    contest: &workspace::ContestTaskSnapshot,
) -> io::Result<SavedCaseLoad> {
    load_bound_saved_case_in(
        destination,
        contest_id,
        problem_index,
        task_id,
        contest,
        &mut None,
        |_| {},
    )
}

fn load_bound_saved_case_in(
    destination: &Path,
    contest_id: &str,
    problem_index: &str,
    task_id: &str,
    contest: &workspace::ContestTaskSnapshot,
    storage: &mut Option<workspace::PhysicalDirectoryIdentity>,
    after_verify: impl FnOnce(&CapDir),
) -> io::Result<SavedCaseLoad> {
    let directories = contest
        .open_revalidated(destination)
        .map_err(unscoped_binding_error)?;
    after_verify(&directories.marker);

    let result = (|| {
        workspace::validate_problem_index(problem_index)?;
        let opened = open_stress_at(&directories.marker, destination)?;
        require_stress_identity(storage.as_ref(), opened.as_ref().map(|(_, id)| id))?;
        let Some((stress_directory, identity)) = opened else {
            return Ok(SavedCaseLoad::Absent);
        };
        *storage = Some(identity.clone());

        let open_lock = |index: &str| {
            open_shared_stress_lock(&stress_directory, index, || {
                // The updater lock can itself be created. Verify before opening it, and
                // verify again with it held to fence Refresh/Migrate at file creation.
                revalidate_stress_binding(destination, contest, Some(&identity))?;
                let guard = directories
                    .try_lock_update_shared()
                    .map_err(unscoped_binding_error)?;
                revalidate_stress_binding(destination, contest, Some(&identity))?;
                Ok(guard)
            })
        };
        load_saved_case_in(
            &stress_directory,
            contest_id,
            problem_index,
            Some(task_id),
            open_lock,
            || {},
        )
    })();

    drop(directories);
    revalidate_stress_binding(destination, contest, storage.as_ref())?;
    result
}

fn unscoped_binding_error(error: io::Error) -> io::Error {
    unscoped_staging_error(error.to_string())
}

fn require_stress_identity(
    expected: Option<&workspace::PhysicalDirectoryIdentity>,
    actual: Option<&workspace::PhysicalDirectoryIdentity>,
) -> io::Result<()> {
    if expected.is_some() && expected != actual {
        return Err(unscoped_staging_error(
            "stress directory changed during the operation; reopen the contest and retry".into(),
        ));
    }
    Ok(())
}

fn revalidate_stress_binding(
    destination: &Path,
    contest: &workspace::ContestTaskSnapshot,
    expected: Option<&workspace::PhysicalDirectoryIdentity>,
) -> io::Result<()> {
    let directories = contest
        .open_revalidated(destination)
        .map_err(unscoped_binding_error)?;
    if expected.is_some() {
        let current =
            open_stress_at(&directories.marker, destination).map_err(unscoped_binding_error)?;
        require_stress_identity(expected, current.as_ref().map(|(_, id)| id))?;
    }
    Ok(())
}

#[cfg(test)]
fn load_saved_case(
    destination: &Path,
    contest_id: &str,
    problem_index: &str,
) -> io::Result<Option<Sample>> {
    load_saved_case_with_hook(destination, contest_id, problem_index, || {})
}

pub(crate) enum SavedCaseLoad {
    Absent,
    Replay(Sample),
    AmbiguousV1WithoutExpected { kind: &'static str },
}

#[cfg(test)]
fn load_saved_case_status(
    destination: &Path,
    contest_id: &str,
    problem_index: &str,
) -> io::Result<SavedCaseLoad> {
    load_saved_case_status_with_hook(destination, contest_id, problem_index, None, || {})
}

#[cfg(test)]
fn load_saved_case_with_hook(
    destination: &Path,
    contest_id: &str,
    problem_index: &str,
    before_shared_lock: impl FnOnce(),
) -> io::Result<Option<Sample>> {
    match load_saved_case_status_with_hook(
        destination,
        contest_id,
        problem_index,
        None,
        before_shared_lock,
    )? {
        SavedCaseLoad::Replay(sample) => Ok(Some(sample)),
        SavedCaseLoad::Absent | SavedCaseLoad::AmbiguousV1WithoutExpected { .. } => Ok(None),
    }
}

#[cfg(test)]
fn load_saved_case_status_with_hook(
    destination: &Path,
    contest_id: &str,
    problem_index: &str,
    task_id: Option<&str>,
    before_shared_lock: impl FnOnce(),
) -> io::Result<SavedCaseLoad> {
    workspace::validate_problem_index(problem_index)?;

    let Some(stress_directory) = open_stress_directory(destination)? else {
        return Ok(SavedCaseLoad::Absent);
    };

    load_saved_case_in(
        &stress_directory,
        contest_id,
        problem_index,
        task_id,
        |index| open_shared_stress_lock(&stress_directory, index, || Ok(())),
        before_shared_lock,
    )
}

fn load_saved_case_in(
    stress_directory: &CapDir,
    contest_id: &str,
    problem_index: &str,
    task_id: Option<&str>,
    open_lock: impl Fn(&str) -> io::Result<fs::File>,
    before_shared_lock: impl FnOnce(),
) -> io::Result<SavedCaseLoad> {
    let problem_error = |error| problem_saved_case_error(problem_index, error);
    let generation_lock = open_lock(problem_index).map_err(|error| {
        if is_unscoped_load_error(&error) {
            error
        } else {
            problem_error(error)
        }
    })?;
    before_shared_lock();
    generation_lock.lock_shared().map_err(problem_error)?;

    ensure_no_interrupted_generation_with_hook(
        stress_directory,
        contest_id,
        problem_index,
        &generation_lock,
        open_lock,
        |_| {},
    )?;

    let name = saved_generation_name(stress_directory, problem_index).map_err(problem_error)?;
    let Some(generation) =
        open_optional_directory(stress_directory, &name).map_err(problem_error)?
    else {
        return Ok(SavedCaseLoad::Absent);
    };

    let snapshot = open_saved_case_snapshot(&generation).map_err(problem_error)?;

    // Keep the shared lock through the reads. On Windows, no-follow file handles intentionally
    // block a directory rename, so releasing the lock before closing them would make the writer's
    // generation swap fail instead of merely waiting for this coherent read to finish.
    drop(generation);
    let result = read_saved_case_snapshot(snapshot, contest_id, problem_index, task_id);
    drop(generation_lock);
    result.map_err(problem_error)
}

fn saved_generation_name(directory: &CapDir, problem_index: &str) -> io::Result<String> {
    let mut names = directory.entries()?.filter_map(|entry| match entry {
        Ok(entry) => entry
            .file_name()
            .into_string()
            .ok()
            .filter(|name| name.eq_ignore_ascii_case(problem_index))
            .map(Ok),
        Err(error) => Some(Err(error)),
    });
    let name = names
        .next()
        .transpose()?
        .unwrap_or_else(|| problem_index.to_owned());
    if names.next().transpose()?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "multiple saved stress paths for problem {problem_index}; recovery check required"
            ),
        ));
    }
    Ok(name)
}

fn ensure_no_interrupted_generation(
    stress_directory: &CapDir,
    contest_id: &str,
    problem_index: &str,
    generation_lock: &fs::File,
) -> io::Result<()> {
    ensure_no_interrupted_generation_with_hook(
        stress_directory,
        contest_id,
        problem_index,
        generation_lock,
        |index| open_shared_stress_lock(stress_directory, index, || Ok(())),
        |_| {},
    )
}

fn ensure_no_interrupted_generation_with_hook(
    stress_directory: &CapDir,
    contest_id: &str,
    problem_index: &str,
    generation_lock: &fs::File,
    open_lock: impl Fn(&str) -> io::Result<fs::File>,
    mut after_staging_listed: impl FnMut(&str),
) -> io::Result<()> {
    let owned_prefix = format!("{}-{}-", problem_index.len(), problem_index);
    // A problem-local error must not hide a later entry with unknown ownership.
    let mut problem_error = None;
    for entry in stress_directory.entries()? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            if name.to_string_lossy().starts_with(".stress-staging-") {
                return Err(unscoped_staging_error(
                    "stress staging has a non-Unicode name; recovery check required".to_string(),
                ));
            }
            continue;
        };
        let aliases_held_lock = |owner: &str| {
            if owner.eq_ignore_ascii_case(problem_index) {
                return Ok(true);
            }
            open_regular_file(stress_directory, &stress_lock_name(owner))?
                .map_or(Ok(false), |lock| {
                    safe_file::same_open_file(&lock, generation_lock)
                })
        };
        if let Some(suffix) = name
            .strip_prefix(".stress-recovery-")
            .or_else(|| name.strip_prefix(".stress-aborted-"))
        {
            if problem_error.is_none() {
                let owner = if suffix
                    .get(..owned_prefix.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(&owned_prefix))
                {
                    Some(problem_index)
                } else {
                    staging_problem_suffix(suffix).ok().flatten()
                };
                if let Some(owner) = owner
                    && aliases_held_lock(owner)?
                {
                    problem_error =
                        validate_stress_recovery_archive(stress_directory, name, contest_id, owner)
                            .err();
                }
            }
            continue;
        }
        if !name.starts_with(".stress-staging-") {
            continue;
        }
        after_staging_listed(name);
        let (requires_review, unscoped) = match current_staging_problem(name) {
            Ok(Some(owner)) => {
                let recovery_error = |error| {
                    unscoped_staging_error(format!(
                        "{}: {error}",
                        staging_review_message(problem_index, name)
                    ))
                };
                let mut own_stage = owner.eq_ignore_ascii_case(problem_index);
                // Inspect only while holding the named problem's lock. Our caller already holds
                // its own lock, and another writer may be midway through its update.
                let _other_lock = if own_stage {
                    None
                } else {
                    let lock = open_lock(owner).map_err(recovery_error)?;
                    // A native alias can open the same lock file under another spelling.
                    // Detect it before trying to take a shared lock against our own writer.
                    own_stage = safe_file::same_open_file(&lock, generation_lock)
                        .map_err(recovery_error)?;
                    if own_stage {
                        None
                    } else {
                        match lock.try_lock_shared() {
                            Ok(()) => Some(lock),
                            Err(fs::TryLockError::WouldBlock) => continue,
                            Err(fs::TryLockError::Error(error)) => {
                                return Err(recovery_error(error));
                            }
                        }
                    }
                };
                match open_optional_directory(stress_directory, name) {
                    Ok(Some(staging)) => {
                        let conflicts =
                            current_staging_metadata_conflicts(&staging, contest_id, owner)
                                .unwrap_or(true);
                        (own_stage || conflicts, conflicts)
                    }
                    // The other writer may have finished after enumeration and released its lock.
                    Ok(None) => (own_stage, false),
                    Err(_) => (true, true),
                }
            }
            Ok(None) => match legacy_staging_owner(stress_directory, name) {
                Some((contest, owner)) if contest == contest_id => {
                    (aliases_held_lock(&owner).unwrap_or(true), false)
                }
                _ => (true, true),
            },
            Err(()) => (true, true),
        };
        if requires_review {
            if unscoped {
                return Err(unscoped_staging_error(staging_review_message(
                    problem_index,
                    name,
                )));
            }
            problem_error.get_or_insert_with(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    staging_review_message(problem_index, name),
                )
            });
        }
    }
    problem_error.map_or(Ok(()), |error| {
        Err(problem_saved_case_error(problem_index, error))
    })
}

fn staging_review_message(problem_index: &str, name: &str) -> String {
    format!(
        "saved stress case for problem {problem_index} requires recovery check: .atc/stress/{name}"
    )
}

fn validate_stress_recovery_archive(
    stress_directory: &CapDir,
    name: &str,
    contest_id: &str,
    problem_index: &str,
) -> io::Result<()> {
    let archive = stress_directory.open_dir_nofollow(name)?;
    let mut intent = open_regular_file(&archive, safe_file::RECOVERY_INTENT)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "stress recovery intent is missing",
        )
    })?;
    let mut complete =
        open_regular_file(&archive, safe_file::RECOVERY_COMPLETE)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "stress recovery completion is missing",
            )
        })?;
    let mut intent_bytes = Vec::new();
    let mut complete_bytes = Vec::new();
    intent.read_to_end(&mut intent_bytes)?;
    complete.read_to_end(&mut complete_bytes)?;
    if !safe_file::parse_completed_recovery(&intent_bytes, &complete_bytes)?
        .is_stress_for(contest_id, problem_index)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("stress recovery area requires review: .atc/stress/{name}"),
        ));
    }
    Ok(())
}

fn current_staging_problem(name: &str) -> Result<Option<&str>, ()> {
    staging_problem_suffix(name.strip_prefix(".stress-staging-").ok_or(())?)
}

fn staging_problem_suffix(suffix: &str) -> Result<Option<&str>, ()> {
    if !suffix.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return Ok(None);
    }
    // The old tempfile suffix was alphanumeric and could start with a digit.
    let Some((length_text, remainder)) = suffix.split_once('-') else {
        return Ok(None);
    };
    let length = length_text.parse::<usize>().map_err(|_| ())?;
    if length == 0 || length.to_string() != length_text {
        return Err(());
    }
    let problem = remainder.get(..length).ok_or(())?;
    let random = remainder
        .get(length..)
        .and_then(|tail| tail.strip_prefix('-'))
        .ok_or(())?;
    if random.is_empty()
        || !random.bytes().all(|byte| byte.is_ascii_alphanumeric())
        || workspace::validate_problem_index(problem).is_err()
    {
        return Err(());
    }
    Ok(Some(problem))
}

fn current_staging_metadata_conflicts(
    staging: &CapDir,
    contest_id: &str,
    named_problem: &str,
) -> io::Result<bool> {
    let recovery_owner = [
        ("kind", "stress"),
        ("contest_id", contest_id),
        ("problem_index", named_problem),
    ];
    for record in [safe_file::RECOVERY_INTENT, safe_file::RECOVERY_COMPLETE] {
        if staging_metadata_conflicts(staging, record, &recovery_owner)? {
            return Ok(true);
        }
    }

    let generation_owner = [("contest", contest_id), ("problem", named_problem)];
    for generation_name in ["previous", "new"] {
        let Some(generation) = open_optional_directory(staging, generation_name)? else {
            continue;
        };
        if staging_metadata_conflicts(&generation, "meta.toml", &generation_owner)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn staging_metadata_conflicts(
    directory: &CapDir,
    name: &str,
    owner_fields: &[(&str, &str)],
) -> io::Result<bool> {
    let Some(mut file) = open_regular_file(directory, name)? else {
        return Ok(false);
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    // A write can be interrupted before the file is valid TOML. The directory name still
    // blocks its own problem. Only evidence of conflicting ownership widens that scope.
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(false);
    };
    let Ok(metadata) = toml::from_str::<toml::Table>(text) else {
        return Ok(false);
    };
    Ok(owner_fields.iter().any(|&(key, expected)| {
        metadata.get(key).is_some_and(|value| {
            if matches!(key, "problem" | "problem_index") {
                !value
                    .as_str()
                    .is_some_and(|owner| owner.eq_ignore_ascii_case(expected))
            } else {
                value.as_str() != Some(expected)
            }
        })
    }))
}

fn legacy_staging_owner(stress_directory: &CapDir, name: &str) -> Option<(String, String)> {
    let staging = stress_directory.open_dir_nofollow(name).ok()?;
    let mut known_owner: Option<(String, String)> = None;
    for generation_name in ["previous", "new"] {
        let Some(generation) = open_optional_directory(&staging, generation_name).ok()? else {
            continue;
        };
        let mut metadata_file = open_regular_file(&generation, "meta.toml").ok()??;
        let mut metadata_text = String::new();
        metadata_file.read_to_string(&mut metadata_text).ok()?;
        let metadata = toml::from_str::<StoredFailureMetadata>(&metadata_text).ok()?;
        if !valid_failure_metadata(&metadata, &metadata.contest, &metadata.problem)
            || workspace::validate_problem_index(&metadata.problem).is_err()
        {
            return None;
        }
        let owner = (metadata.contest, metadata.problem);
        if known_owner
            .as_ref()
            .is_some_and(|known| known.0 != owner.0 || !known.1.eq_ignore_ascii_case(&owner.1))
        {
            return None;
        }
        known_owner = Some(owner);
    }
    known_owner
}

struct SavedCaseSnapshot {
    metadata: fs::File,
    actual: fs::File,
    input: fs::File,
    expected: Option<fs::File>,
    stderr: Option<fs::File>,
}

fn open_saved_case_snapshot(generation: &CapDir) -> io::Result<SavedCaseSnapshot> {
    validate_saved_generation_entries(generation)?;

    let metadata = require_saved_case_file(generation, "meta.toml")?;
    let actual = require_saved_case_file(generation, "actual.out")?;
    let input = require_saved_case_file(generation, "failed.in")?;
    // Historical v1 RE/TLE generations did not have expected.out. They remain valid
    // stored failures, but cannot be replayed as ordinary test cases.
    let expected = open_regular_file(generation, "expected.out")?;
    let stderr = open_regular_file(generation, "stderr.txt").map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot open saved stress stderr.txt: {error}"),
        )
    })?;

    Ok(SavedCaseSnapshot {
        metadata,
        actual,
        input,
        expected,
        stderr,
    })
}

fn require_saved_case_file(generation: &CapDir, name: &str) -> io::Result<fs::File> {
    open_regular_file(generation, name)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("saved stress case is missing {name}"),
        )
    })
}

fn validate_saved_generation_entries(generation: &CapDir) -> io::Result<()> {
    for entry in generation.entries()? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "saved stress case contains a non-Unicode entry",
            ));
        };

        if !FAILURE_GENERATION_FILES.contains(&name) || !entry.file_type()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("saved stress case contains an unowned entry: {name}"),
            ));
        }
    }

    Ok(())
}

fn read_saved_case_snapshot(
    mut snapshot: SavedCaseSnapshot,
    contest_id: &str,
    problem_index: &str,
    task_id: Option<&str>,
) -> io::Result<SavedCaseLoad> {
    let metadata_text = read_saved_case_utf8(&mut snapshot.metadata, "meta.toml")?;
    let metadata = toml::from_str::<StoredFailureMetadata>(&metadata_text).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid saved stress metadata: {error}"),
        )
    })?;
    if !valid_failure_metadata(&metadata, contest_id, problem_index) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "saved stress metadata does not match the current contest and problem",
        ));
    }
    if let (Some(saved), Some(current)) = (metadata.task_id.as_deref(), task_id)
        && saved != current
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "saved stress case belongs to a different task ID; back it up before retrying",
        ));
    }

    let input = read_saved_case_utf8(&mut snapshot.input, "failed.in")?;
    read_saved_case_bytes(&mut snapshot.actual, "actual.out")?;
    if let Some(stderr) = snapshot.stderr.as_mut() {
        read_saved_case_bytes(stderr, "stderr.txt")?;
    }

    let Some(expected_file) = snapshot.expected.as_mut() else {
        let kind = match (metadata.version, metadata.kind.as_str()) {
            (LEGACY_FAILURE_FORMAT_VERSION, "runtime-error") => "runtime-error",
            (LEGACY_FAILURE_FORMAT_VERSION, "timed-out") => "timed-out",
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "saved stress case is missing expected.out",
                ));
            }
        };
        return Ok(SavedCaseLoad::AmbiguousV1WithoutExpected { kind });
    };
    let expected = read_saved_case_utf8(expected_file, "expected.out")?;

    Ok(SavedCaseLoad::Replay(Sample {
        input,
        output: expected,
    }))
}

fn read_saved_case_bytes(file: &mut fs::File, name: &str) -> io::Result<()> {
    io::copy(file, &mut io::sink()).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot read saved stress {name}: {error}"),
        )
    })?;
    Ok(())
}

fn read_saved_case_utf8(file: &mut fs::File, name: &str) -> io::Result<String> {
    let mut content = String::new();
    file.read_to_string(&mut content).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot read saved stress {name}: {error}"),
        )
    })?;
    Ok(content)
}

fn open_stress_directory(destination: &Path) -> io::Result<Option<CapDir>> {
    let workspace = CapDir::open_ambient_dir(destination, ambient_authority())?;
    let Some(marker) = open_optional_directory(&workspace, ".atc")? else {
        return Ok(None);
    };

    open_optional_directory(&marker, "stress")
}

fn open_stress_at(
    marker: &CapDir,
    destination: &Path,
) -> io::Result<Option<(CapDir, workspace::PhysicalDirectoryIdentity)>> {
    let Some(directory) = open_optional_directory(marker, "stress")? else {
        return Ok(None);
    };
    let identity =
        workspace::opened_directory_identity(&directory, &destination.join(".atc/stress"))?;
    Ok(Some((directory, identity)))
}

fn open_optional_directory(parent: &CapDir, name: &str) -> io::Result<Option<CapDir>> {
    match parent.open_dir_nofollow(name) {
        Ok(directory) => {
            let metadata = directory.try_clone()?.into_std_file().metadata()?;
            if !metadata.is_dir() || stress_metadata_is_reparse(&metadata) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("stress entry is not a real directory: {name}"),
                ));
            }
            Ok(Some(directory))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn open_regular_file(directory: &CapDir, name: &str) -> io::Result<Option<fs::File>> {
    let mut options = CapOpenOptions::new();
    options.read(true).follow(FollowSymlinks::No).nonblock(true);

    let file = match directory.open_with(name, &options) {
        Ok(file) => file.into_std(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || stress_metadata_is_reparse(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("stress generation entry is not a regular file: {name}"),
        ));
    }

    Ok(Some(file))
}

fn open_stress_lock(stress_directory: &CapDir, problem_index: &str) -> io::Result<fs::File> {
    let name = stress_lock_name(problem_index);
    open_writable_stress_lock(stress_directory, &name, false)
}

fn open_shared_stress_lock<Guard>(
    stress_directory: &CapDir,
    problem_index: &str,
    before_create: impl FnOnce() -> io::Result<Guard>,
) -> io::Result<fs::File> {
    let name = stress_lock_name(problem_index);
    if let Some(lock) = open_regular_file(stress_directory, &name)? {
        return Ok(lock);
    }
    let _guard = before_create()?;
    match open_writable_stress_lock(stress_directory, &name, true) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            open_regular_file(stress_directory, &name)?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("stress generation lock disappeared: {name}"),
                )
            })
        }
        result => result,
    }
}

fn stress_lock_name(problem_index: &str) -> String {
    // The contest manifest already treats ASCII case variants as the same index.
    format!(".{}.lock", problem_index.to_ascii_uppercase())
}

fn open_writable_stress_lock(
    stress_directory: &CapDir,
    name: &str,
    create_new: bool,
) -> io::Result<fs::File> {
    let mut options = CapOpenOptions::new();
    // Readers and writers must both open the same persistent lock file. Never remove it:
    // recreating the name could leave concurrent processes locking different file objects.
    options
        .read(true)
        .write(true)
        .create(true)
        .create_new(create_new)
        .truncate(false)
        .follow(FollowSymlinks::No)
        .nonblock(true);

    let file = stress_directory.open_with(name, &options)?.into_std();
    let metadata = file.metadata()?;
    if !metadata.is_file() || stress_metadata_is_reparse(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("stress generation lock is not a regular file: {name}"),
        ));
    }

    Ok(file)
}

fn ensure_real_directory(path: &Path, kind: &str) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if stress_metadata_is_reparse(&metadata) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} is a reparse point: {}", path.display()),
        )),
        Ok(metadata) if metadata.file_type().is_dir() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} is not a real directory: {}", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(path),
        Err(error) => Err(error),
    }
}

fn existing_real_directory(path: &Path, kind: &str) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if stress_metadata_is_reparse(&metadata) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} is a reparse point: {}", path.display()),
        )),
        Ok(metadata) if metadata.file_type().is_dir() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} is not a real directory: {}", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn existing_regular_file(path: &Path, kind: &str) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if stress_metadata_is_reparse(&metadata) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} is a reparse point: {}", path.display()),
        )),
        Ok(metadata) if metadata.file_type().is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} is not a real file: {}", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn stress_entry_is_reparse(path: &Path) -> io::Result<bool> {
    Ok(stress_metadata_is_reparse(&fs::symlink_metadata(path)?))
}

#[cfg(not(windows))]
fn stress_entry_is_reparse(_path: &Path) -> io::Result<bool> {
    Ok(false)
}

#[cfg(windows)]
fn stress_metadata_is_reparse(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn stress_metadata_is_reparse(_metadata: &fs::Metadata) -> bool {
    false
}

fn write_new_file(path: &Path, content: &str) -> io::Result<()> {
    use std::io::Write as _;

    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(windows)]
fn sync_directory(_path: &Path) -> io::Result<()> {
    // std does not expose a portable way to flush a Windows directory handle. Each generation
    // file is still flushed individually before the same-volume directory rename.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn request(destination: &Path, base_seed: u64) -> StressRequest {
        StressRequest {
            destination: destination.to_path_buf(),
            contest_id: "abc123".to_string(),
            problem_index: "A".to_string(),
            task_id: "abc123_a".to_string(),
            candidate_source: destination.join("A.cpp"),
            candidate_language: Language::Cpp,
            generator_source: destination.join("A_gen.py"),
            reference_source: destination.join("A_brute.py"),
            python: "python".to_string(),
            cpp_compiler: "g++".to_string(),
            cpp_flags: Vec::new(),
            candidate_timeout: Duration::from_secs(1),
            generator_timeout: Duration::from_secs(1),
            reference_timeout: Duration::from_secs(1),
            compile_timeout: Duration::from_secs(1),
            base_seed,
            count: NonZeroU64::new(100),
            debug: false,
        }
    }

    fn save_request_manifest(request: &StressRequest, task_id: &str) {
        workspace::save_metadata(
            &request.destination,
            &crate::model::Contest {
                contest_id: request.contest_id.clone(),
                problems: vec![crate::model::Problem {
                    index: request.problem_index.clone(),
                    title: "A".into(),
                    task_id: task_id.into(),
                    url: format!(
                        "https://atcoder.jp/contests/{}/tasks/{task_id}",
                        request.contest_id
                    ),
                    sample_count: 0,
                }],
            },
        )
        .unwrap();
    }

    #[test]
    fn rc13_stress_revalidates_after_backup_and_excludes_managed_contest_updates() {
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), 10);
        save_request_manifest(&request, &request.task_id);
        let contest = workspace::ContestTaskSnapshot::capture(
            &request.destination,
            &request.contest_id,
            &request.problem_index,
            &request.task_id,
        )
        .unwrap();
        let previous = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "old\n".into(),
            expected: "1\n".into(),
            actual: "2\n".into(),
            stderr: String::new(),
            elapsed: Duration::ZERO,
        };
        let target = persisted_path(persist_failure_for_task(
            &request,
            &contest,
            &previous,
            &|| false,
        ));
        let replacement = StressFailure {
            input: "new\n".into(),
            ..previous
        };
        let error = persist_failure_inner(
            &request,
            &replacement,
            &|| false,
            Some(&contest),
            || {
                assert_eq!(
                    workspace::lock_contest_update(&request.destination, false)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::WouldBlock
                );
                save_request_manifest(&request, "abc123_changed");
            },
            || {},
            || {},
        )
        .unwrap_err();
        assert!(error.to_string().contains("task changed"));
        assert_eq!(
            fs::read_to_string(target.join("failed.in")).unwrap(),
            "old\n"
        );
    }

    fn persisted_path(result: io::Result<PersistenceOutcome>) -> PathBuf {
        match result.unwrap() {
            PersistenceOutcome::Saved(path) => path,
            PersistenceOutcome::Cancelled => panic!("persistence unexpectedly cancelled"),
        }
    }

    fn write_v1_generation(
        target: &Path,
        contest: &str,
        problem: &str,
        kind: &str,
        input: &str,
        expected: Option<&str>,
    ) {
        fs::create_dir_all(target).unwrap();
        fs::write(target.join("failed.in"), input).unwrap();
        fs::write(target.join("actual.out"), "old actual\n").unwrap();
        if let Some(expected) = expected {
            fs::write(target.join("expected.out"), expected).unwrap();
        }
        fs::write(
            target.join("meta.toml"),
            format!(
                "version = 1\ncontest = {contest:?}\nproblem = {problem:?}\nkind = {kind:?}\ncase = 1\nbase_seed = 10\nseed = 10\n"
            ),
        )
        .unwrap();
    }

    #[derive(Default)]
    struct TerminalReporter {
        terminal: Vec<&'static str>,
    }

    impl Reporter for TerminalReporter {
        fn report(&mut self, event: Event<'_>) {
            match event {
                Event::StressFailed { .. } => self.terminal.push("failed"),
                Event::StressCancelled { .. } => self.terminal.push("cancelled"),
                Event::StressFinished { .. } => self.terminal.push("finished"),
                _ => {}
            }
        }
    }

    #[test]
    fn seed_is_base_plus_one_origin_case_offset() {
        assert_eq!(seed_for_case(100, 1).unwrap(), 100);
        assert_eq!(seed_for_case(100, 2).unwrap(), 101);
        assert_eq!(seed_for_case(100, 1000).unwrap(), 1099);
    }

    #[test]
    fn seed_overflow_is_an_explicit_stress_error() {
        let error = seed_for_case(u64::MAX, 2).unwrap_err();

        assert!(matches!(
            error,
            AppError::Stress(StressError::SeedOverflow {
                base_seed: u64::MAX,
                case_number: 2,
            })
        ));
    }

    #[test]
    fn save_refuses_unreadable_previous_case_before_moving_it() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let target = temp.path().join(".atc/stress/A");
        write_v1_generation(
            &target,
            "abc123",
            "A",
            "wrong-answer",
            "old\n",
            Some("answer\n"),
        );
        let original = vec![0xff, 0xfe, b'\n'];
        fs::write(target.join("failed.in"), &original).unwrap();
        assert!(load_saved_case(temp.path(), "abc123", "A").is_err());

        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "new\n".to_string(),
            expected: "new answer\n".to_string(),
            actual: "actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let error = persist_failure(&request(temp.path(), 10), &failure, &|| false).unwrap_err();
        assert!(error.to_string().contains("failed.in"));
        assert_eq!(fs::read(target.join("failed.in")).unwrap(), original);
        assert_eq!(
            fs::read_to_string(target.join("expected.out")).unwrap(),
            "answer\n"
        );
    }

    #[test]
    fn replacing_failure_generation_does_not_leave_stale_optional_files() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();

        let request = request(temp.path(), 10);

        let wa = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "1\n".to_string(),
            expected: "2\n".to_string(),
            actual: "3\n".to_string(),
            stderr: "debug\n".to_string(),
            elapsed: Duration::from_millis(5),
        };

        let target = persisted_path(persist_failure(&request, &wa, &|| false));
        assert_eq!(
            fs::read_to_string(target.join("expected.out")).unwrap(),
            "2\n"
        );
        assert_eq!(
            fs::read_to_string(target.join("stderr.txt")).unwrap(),
            "debug\n"
        );

        let re = StressFailure {
            kind: CandidateFailureKind::RuntimeError,
            case_number: 2,
            base_seed: 10,
            seed: 11,
            input: "4\n".to_string(),
            expected: "5\n".to_string(),
            actual: String::new(),
            stderr: String::new(),
            elapsed: Duration::from_millis(7),
        };

        let target = persisted_path(persist_failure(&request, &re, &|| false));
        assert_eq!(
            fs::read_to_string(target.join("expected.out")).unwrap(),
            "5\n"
        );
        assert!(!target.join("stderr.txt").exists());
        assert_eq!(fs::read_to_string(target.join("failed.in")).unwrap(), "4\n");

        let metadata = fs::read_to_string(target.join("meta.toml")).unwrap();
        assert!(metadata.contains("version = 3"));
        assert!(metadata.contains("task_id = \"abc123_a\""));
        assert!(metadata.contains("kind = \"runtime-error\""));
        assert!(metadata.contains("seed = 11"));
        assert_eq!(
            load_saved_case(temp.path(), "abc123", "A").unwrap(),
            Some(Sample {
                input: "4\n".to_string(),
                output: "5\n".to_string(),
            })
        );
        assert!(
            fs::read_dir(target.parent().unwrap())
                .unwrap()
                .all(|entry| !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".stress-staging-"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn unreadable_diagnostic_file_refuses_replacement() {
        use std::os::windows::fs::OpenOptionsExt;

        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let target = temp.path().join(".atc/stress/A");
        write_v1_generation(
            &target,
            "abc123",
            "A",
            "wrong-answer",
            "old\n",
            Some("answer\n"),
        );
        let diagnostic = target.join("stderr.txt");
        fs::write(&diagnostic, [0xff, 0x00, 0xfe]).unwrap();
        // Permit rename, but deny another reader while this handle is alive.
        let blocker = fs::OpenOptions::new()
            .read(true)
            .share_mode(0x2 | 0x4)
            .open(&diagnostic)
            .unwrap();

        let request = request(temp.path(), 10);
        let validation_error = validate_failure_generation(&target, &request).unwrap_err();
        assert!(
            validation_error.to_string().contains("stderr.txt"),
            "{validation_error}"
        );

        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "new\n".to_string(),
            expected: "new answer\n".to_string(),
            actual: "wrong\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let error = persist_failure(&request, &failure, &|| false).unwrap_err();
        assert!(error.to_string().contains("stderr.txt"), "{error}");
        drop(blocker);
        assert_eq!(fs::read(&diagnostic).unwrap(), [0xff, 0x00, 0xfe]);
        assert_eq!(
            fs::read_to_string(target.join("failed.in")).unwrap(),
            "old\n"
        );
    }

    #[test]
    fn binary_diagnostics_remain_valid_and_are_kept_in_previous_generation() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let target = temp.path().join(".atc/stress/A");
        write_v1_generation(
            &target,
            "abc123",
            "A",
            "wrong-answer",
            "old\n",
            Some("answer\n"),
        );
        fs::write(target.join("actual.out"), [0xff, 0x00]).unwrap();
        fs::write(target.join("stderr.txt"), [0xfe, 0x00]).unwrap();
        let request = request(temp.path(), 10);
        validate_failure_generation(&target, &request).unwrap();
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "new\n".to_string(),
            expected: "new answer\n".to_string(),
            actual: "wrong\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        persisted_path(persist_failure(&request, &failure, &|| false));
        let recovery = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".stress-recovery-")
                    && path.join("previous/failed.in").exists()
            })
            .unwrap();
        assert_eq!(
            fs::read(recovery.join("previous/actual.out")).unwrap(),
            [0xff, 0x00]
        );
        assert_eq!(
            fs::read(recovery.join("previous/stderr.txt")).unwrap(),
            [0xfe, 0x00]
        );
        assert!(
            load_saved_case(temp.path(), "abc123", "A")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn valid_external_edit_of_previous_generation_aborts_completion() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let target = temp.path().join(".atc/stress/A");
        write_v1_generation(
            &target,
            "abc123",
            "A",
            "wrong-answer",
            "old\n",
            Some("answer\n"),
        );
        let request = request(temp.path(), 10);
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "new\n".to_string(),
            expected: "new answer\n".to_string(),
            actual: "wrong\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let stress_root = target.parent().unwrap();
        let changed = std::cell::RefCell::new(None);
        let result = persist_failure_with_hooks(
            &request,
            &failure,
            &|| false,
            || {},
            || {
                let staging = fs::read_dir(stress_root)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| {
                        path.file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with(".stress-staging-")
                    })
                    .unwrap();
                let input = staging.join("previous/failed.in");
                fs::write(&input, "externally edited\n").unwrap();
                *changed.borrow_mut() = Some(input);
            },
        );
        assert!(result.is_err(), "external edit must stop completion");
        assert_eq!(
            fs::read_to_string(changed.into_inner().unwrap()).unwrap(),
            "externally edited\n"
        );
    }

    #[test]
    fn same_name_replacement_of_previous_file_is_detected_by_identity() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let target = temp.path().join(".atc/stress/A");
        write_v1_generation(
            &target,
            "abc123",
            "A",
            "wrong-answer",
            "old\n",
            Some("answer\n"),
        );
        let moved_original = temp.path().join("original-failed.in");
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "new\n".to_string(),
            expected: "new answer\n".to_string(),
            actual: "wrong\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let stress_root = target.parent().unwrap();
        let result = persist_failure_with_hooks(
            &request(temp.path(), 10),
            &failure,
            &|| false,
            || {},
            || {
                let staging = fs::read_dir(stress_root)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| {
                        path.file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with(".stress-staging-")
                    })
                    .unwrap();
                let input = staging.join("previous/failed.in");
                fs::rename(&input, &moved_original).unwrap();
                fs::write(&input, "old\n").unwrap();
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&moved_original).unwrap(), "old\n");
    }

    #[test]
    fn completed_stress_update_retains_previous_generation_without_blocking_load() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let request = request(temp.path(), 10);
        let first = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "old input\n".to_string(),
            expected: "old expected\n".to_string(),
            actual: "old actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        persisted_path(persist_failure(&request, &first, &|| false));
        let second = StressFailure {
            input: "new input\n".to_string(),
            expected: "new expected\n".to_string(),
            actual: "new actual\n".to_string(),
            ..first
        };
        persisted_path(persist_failure(&request, &second, &|| false));

        let stress_root = temp.path().join(".atc/stress");
        let recovery = fs::read_dir(&stress_root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".stress-recovery-1-A-")
                    && path.join("previous/failed.in").is_file()
            })
            .expect("completed update must retain its previous generation");
        assert_eq!(
            fs::read_to_string(recovery.join("previous/failed.in")).unwrap(),
            "old input\n"
        );
        assert_eq!(
            load_saved_case(temp.path(), "abc123", "A")
                .unwrap()
                .unwrap()
                .input,
            "new input\n"
        );
    }

    #[test]
    fn failed_stress_completion_record_keeps_both_generations_for_review() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let request = request(temp.path(), 10);
        let first = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "old\n".to_string(),
            expected: "old expected\n".to_string(),
            actual: "old actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        persisted_path(persist_failure(&request, &first, &|| false));
        let second = StressFailure {
            input: "new\n".to_string(),
            ..first
        };
        let root = temp.path().join(".atc/stress");
        let error = persist_failure_with_cleanup_hook(
            &request,
            &second,
            &|| false,
            || {},
            || {},
            || {
                let staging = fs::read_dir(&root)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| {
                        path.file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with(".stress-staging-1-A-")
                    })
                    .unwrap();
                fs::write(staging.join("recovery-complete.toml"), "partial\n").unwrap();
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("recovery completion failed"));
        let staging = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".stress-staging-1-A-")
            })
            .unwrap();
        assert_eq!(
            fs::read_to_string(staging.join("previous/failed.in")).unwrap(),
            "old\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("A/failed.in")).unwrap(),
            "new\n"
        );
        assert!(load_saved_case(temp.path(), "abc123", "A").is_err());
    }

    #[test]
    fn cancellation_before_persistence_commit_preserves_the_previous_generation() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let request = request(temp.path(), 10);

        let previous = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "old input\n".to_string(),
            expected: "old expected\n".to_string(),
            actual: "old actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let target = persisted_path(persist_failure(&request, &previous, &|| false));

        let replacement = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 2,
            base_seed: 10,
            seed: 11,
            input: "new input\n".to_string(),
            expected: "new expected\n".to_string(),
            actual: "new actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let checks = Cell::new(0_u8);
        let is_cancelled = || {
            let check = checks.get();
            checks.set(check + 1);
            check >= 2
        };
        let mut reporter = TerminalReporter::default();
        save_request_manifest(&request, &request.task_id);
        let contest = workspace::ContestTaskSnapshot::capture(
            temp.path(),
            &request.contest_id,
            &request.problem_index,
            &request.task_id,
        )
        .unwrap();

        let outcome = finish_failure(
            &request,
            &contest,
            replacement,
            1,
            Instant::now(),
            &mut reporter,
            &is_cancelled,
        )
        .unwrap();

        assert!(matches!(outcome, StressOutcome::Cancelled { cases: 1, .. }));
        assert_eq!(reporter.terminal, ["cancelled"]);
        assert_eq!(
            fs::read_to_string(target.join("failed.in")).unwrap(),
            "old input\n"
        );
    }

    #[test]
    fn persistence_refuses_to_delete_an_unowned_target_directory() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join(".atc").join("stress").join("A");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("important.txt"), "keep me\n").unwrap();

        let request = request(temp.path(), 10);
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "1\n".to_string(),
            expected: "2\n".to_string(),
            actual: "3\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };

        let error = persist_failure(&request, &failure, &|| false).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            fs::read_to_string(target.join("important.txt")).unwrap(),
            "keep me\n"
        );
        assert!(!target.join("failed.in").exists());
    }

    #[test]
    fn persistence_destination_race_preserves_the_competing_generation() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let request = request(temp.path(), 10);
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "new input\n".to_string(),
            expected: "new expected\n".to_string(),
            actual: "new actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let target = temp.path().join(".atc").join("stress").join("A");

        let error = persist_failure_with_hooks(
            &request,
            &failure,
            &|| false,
            || {
                fs::create_dir(&target).unwrap();
                fs::write(target.join("competitor.txt"), "keep me\n").unwrap();
            },
            || {},
        )
        .expect_err("a target created immediately before install must win the race");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read_to_string(target.join("competitor.txt")).unwrap(),
            "keep me\n"
        );
        assert!(
            fs::read_dir(temp.path().join(".atc").join("stress"))
                .unwrap()
                .all(|entry| !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".stress-staging-"))
        );
    }

    #[test]
    fn persistence_rollback_race_preserves_competitor_and_both_generations() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let request = request(temp.path(), 10);
        let previous = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "old input\n".to_string(),
            expected: "old expected\n".to_string(),
            actual: "old actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let target = persisted_path(persist_failure(&request, &previous, &|| false));
        let replacement = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 2,
            base_seed: 10,
            seed: 11,
            input: "new input\n".to_string(),
            expected: "new expected\n".to_string(),
            actual: "new actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };

        let error = persist_failure_with_hooks(
            &request,
            &replacement,
            &|| false,
            || {
                fs::create_dir(&target).unwrap();
                fs::write(target.join("competitor.txt"), "keep me\n").unwrap();
            },
            || {},
        )
        .expect_err("a competing target must block both install and rollback");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(error.to_string().contains("rollback also failed"));
        assert!(error.to_string().contains("recovery data kept at"));
        assert_eq!(
            fs::read_to_string(target.join("competitor.txt")).unwrap(),
            "keep me\n"
        );
        let stress_root = temp.path().join(".atc").join("stress");
        let recovery = fs::read_dir(&stress_root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".stress-staging-")
            })
            .expect("failed rollback must retain stress staging");
        assert_eq!(
            fs::read_to_string(recovery.join("previous").join("failed.in")).unwrap(),
            "old input\n"
        );
        assert_eq!(
            fs::read_to_string(recovery.join("new").join("failed.in")).unwrap(),
            "new input\n"
        );
    }

    #[test]
    fn persistence_final_reinspection_keeps_a_late_changed_previous_generation() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let request = request(temp.path(), 10);
        let previous = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "old input\n".to_string(),
            expected: "old expected\n".to_string(),
            actual: "old actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let target = persisted_path(persist_failure(&request, &previous, &|| false));
        let replacement = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 2,
            base_seed: 10,
            seed: 11,
            input: "new input\n".to_string(),
            expected: "new expected\n".to_string(),
            actual: "new actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let stress_root = temp.path().join(".atc").join("stress");

        let error = persist_failure_with_hooks(
            &request,
            &replacement,
            &|| false,
            || {},
            || {
                let recovery = fs::read_dir(&stress_root)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| {
                        path.file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with(".stress-staging-")
                    })
                    .unwrap();
                fs::write(recovery.join("previous").join("important.txt"), "keep me\n").unwrap();
            },
        )
        .expect_err("a changed previous generation must be retained instead of cleaned");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("recovery data kept at"));
        assert_eq!(
            fs::read_to_string(target.join("failed.in")).unwrap(),
            "new input\n"
        );
        let recovery = fs::read_dir(&stress_root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".stress-staging-")
            })
            .expect("late mutation must retain stress staging");
        assert_eq!(
            fs::read_to_string(recovery.join("previous").join("failed.in")).unwrap(),
            "old input\n"
        );
        assert_eq!(
            fs::read_to_string(recovery.join("previous").join("important.txt")).unwrap(),
            "keep me\n"
        );
    }

    #[cfg(windows)]
    #[test]
    fn installed_failure_with_blocked_staging_cleanup_is_not_reported_as_saved() {
        use std::os::windows::fs::OpenOptionsExt;

        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let request = request(temp.path(), 10);
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "new input\n".to_string(),
            expected: "new expected\n".to_string(),
            actual: "wrong\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let stress_root = temp.path().join(".atc/stress");
        let blocked_file = std::cell::RefCell::new(None);
        let result = persist_failure_with_hooks(
            &request,
            &failure,
            &|| false,
            || {},
            || {
                let staging = fs::read_dir(&stress_root)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| {
                        path.file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with(".stress-staging-")
                    })
                    .unwrap();
                let blocker = staging.join("cleanup-blocker");
                fs::write(&blocker, "keep until return\n").unwrap();
                *blocked_file.borrow_mut() = Some(
                    fs::OpenOptions::new()
                        .read(true)
                        .share_mode(0)
                        .open(&blocker)
                        .unwrap(),
                );
            },
        );
        let error = result.expect_err("installed case with failed cleanup needs recovery review");
        assert!(error.to_string().contains("cleanup"));
        assert!(error.to_string().contains("installed"));
        assert!(error.to_string().contains(".stress-staging-"));
        assert_eq!(
            fs::read_to_string(stress_root.join("A/failed.in")).unwrap(),
            "new input\n"
        );
        assert!(fs::read_dir(&stress_root).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".stress-staging-")
        }));
        assert!(load_saved_case(temp.path(), "abc123", "A").is_err());
        assert!(persist_failure(&request, &failure, &|| false).is_err());
        assert_eq!(
            fs::read_to_string(stress_root.join("A/failed.in")).unwrap(),
            "new input\n"
        );
        drop(blocked_file.take());
    }

    #[test]
    fn staging_cleanup_preserves_a_late_unowned_file() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let request = request(temp.path(), 10);
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "new input\n".to_string(),
            expected: "new expected\n".to_string(),
            actual: "wrong\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let stress_root = temp.path().join(".atc/stress");
        let inserted = std::cell::RefCell::new(None);
        let result = persist_failure_with_cleanup_hook(
            &request,
            &failure,
            &|| false,
            || {},
            || {},
            || {
                let staging = fs::read_dir(&stress_root)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| {
                        path.file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with(".stress-staging-")
                    })
                    .unwrap();
                let path = staging.join("user-note.txt");
                fs::write(&path, "keep me\n").unwrap();
                *inserted.borrow_mut() = Some(path);
            },
        );
        assert!(
            result.is_err(),
            "unknown staging content must prevent success"
        );
        let path = inserted.into_inner().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep me\n");
        assert_eq!(
            fs::read_to_string(stress_root.join("A/failed.in")).unwrap(),
            "new input\n"
        );
    }

    #[test]
    fn loader_and_writer_both_reject_a_generation_with_unowned_entries() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join(".atc").join("stress").join("A");
        write_v1_generation(
            &target,
            "abc123",
            "A",
            "wrong-answer",
            "old input\n",
            Some("old expected\n"),
        );
        fs::write(target.join("important.txt"), "user data\n").unwrap();

        let error = load_saved_case(temp.path(), "abc123", "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("unowned entry"));

        let request = request(temp.path(), 10);
        let replacement = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "new input\n".to_string(),
            expected: "new expected\n".to_string(),
            actual: "new actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };

        let error = persist_failure(&request, &replacement, &|| false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            fs::read_to_string(target.join("important.txt")).unwrap(),
            "user data\n"
        );
    }

    #[test]
    fn unusable_saved_generations_return_errors_without_modifying_files() {
        for damaged in ["input", "actual", "expected", "metadata", "unowned"] {
            let temp = tempfile::tempdir().unwrap();
            let target = temp.path().join(".atc/stress/A");
            write_v1_generation(
                &target,
                "abc123",
                "A",
                "wrong-answer",
                "input\n",
                Some("expected\n"),
            );
            match damaged {
                "input" => fs::remove_file(target.join("failed.in")).unwrap(),
                "actual" => fs::remove_file(target.join("actual.out")).unwrap(),
                "expected" => fs::remove_file(target.join("expected.out")).unwrap(),
                "metadata" => fs::write(target.join("meta.toml"), "invalid TOML = [").unwrap(),
                "unowned" => fs::write(target.join("important.txt"), "user data\n").unwrap(),
                _ => unreachable!(),
            }
            let before = fs::read_dir(&target)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    (entry.file_name(), fs::read(entry.path()).unwrap())
                })
                .collect::<std::collections::BTreeMap<_, _>>();

            let error = load_saved_case(temp.path(), "abc123", "A").unwrap_err();
            assert_eq!(
                error.kind(),
                io::ErrorKind::InvalidData,
                "{damaged}: {error}"
            );
            let after = fs::read_dir(&target)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    (entry.file_name(), fs::read(entry.path()).unwrap())
                })
                .collect::<std::collections::BTreeMap<_, _>>();
            assert_eq!(after, before, "{damaged}");
        }
    }

    #[test]
    fn absent_saved_case_is_distinct_from_a_valid_case_and_unknown_staging() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(load_saved_case(temp.path(), "abc123", "A").unwrap(), None);

        let target = temp.path().join(".atc/stress/A");
        write_v1_generation(
            &target,
            "abc123",
            "A",
            "wrong-answer",
            "input\n",
            Some("expected\n"),
        );
        fs::write(target.join("stderr.txt"), "diagnostic\n").unwrap();
        assert_eq!(
            load_saved_case(temp.path(), "abc123", "A").unwrap(),
            Some(Sample {
                input: "input\n".to_string(),
                output: "expected\n".to_string()
            })
        );
        let unknown = target.parent().unwrap().join(".stress-staging-old");
        fs::create_dir(&unknown).unwrap();
        let error = load_saved_case(temp.path(), "abc123", "A").unwrap_err();
        assert!(error.to_string().contains("recovery"));
        assert!(unknown.is_dir());
    }

    #[test]
    fn interrupted_replacement_with_previous_generation_is_not_absence() {
        let temp = tempfile::tempdir().unwrap();
        let stress_root = temp.path().join(".atc/stress");
        let target = stress_root.join("A");
        write_v1_generation(
            &target,
            "abc123",
            "A",
            "wrong-answer",
            "old input\n",
            Some("old expected\n"),
        );
        let staging = stress_root.join(".stress-staging-interrupted");
        fs::create_dir(&staging).unwrap();
        fs::rename(&target, staging.join("previous")).unwrap();
        write_v1_generation(
            &stress_root.join("B"),
            "abc123",
            "B",
            "wrong-answer",
            "B input\n",
            Some("B expected\n"),
        );

        let error = load_saved_case(temp.path(), "abc123", "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("recovery"));
        assert_eq!(
            fs::read_to_string(staging.join("previous/failed.in")).unwrap(),
            "old input\n"
        );
        assert!(!target.exists());
        assert_eq!(
            load_saved_case(temp.path(), "abc123", "B").unwrap(),
            Some(Sample {
                input: "B input\n".to_string(),
                output: "B expected\n".to_string(),
            })
        );
    }

    #[test]
    fn unfinished_current_staging_only_blocks_its_named_problem() {
        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join(".atc/stress/.stress-staging-1-B-empty");
        fs::create_dir_all(&staging).unwrap();

        assert_eq!(load_saved_case(temp.path(), "abc123", "A").unwrap(), None);
        let error = load_saved_case(temp.path(), "abc123", "B").unwrap_err();
        assert!(error.to_string().contains("recovery"));
        assert!(staging.is_dir());
    }

    #[test]
    fn malformed_current_staging_names_and_metadata_mismatch_fail_closed() {
        for name in [
            ".stress-staging-01-B-random",
            ".stress-staging-1-B-",
            ".stress-staging-1-BC-random",
            ".stress-staging-2-B-random",
        ] {
            let temp = tempfile::tempdir().unwrap();
            fs::create_dir_all(temp.path().join(".atc/stress").join(name)).unwrap();
            assert!(
                load_saved_case(temp.path(), "abc123", "A").is_err(),
                "{name}"
            );
        }

        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join(".atc/stress/.stress-staging-1-B-mismatch");
        write_v1_generation(
            &staging.join("new"),
            "abc123",
            "A",
            "wrong-answer",
            "old\n",
            Some("expected\n"),
        );
        assert!(load_saved_case(temp.path(), "abc123", "A").is_err());
        assert!(load_saved_case(temp.path(), "abc123", "B").is_err());
        assert!(staging.join("new/failed.in").is_file());

        for metadata in ["problem = \"A\"\n", "contest = \"other\"\n"] {
            let temp = tempfile::tempdir().unwrap();
            let staging = temp.path().join(".atc/stress/.stress-staging-1-B-partial");
            fs::create_dir_all(staging.join("new")).unwrap();
            fs::write(staging.join("new/meta.toml"), metadata).unwrap();
            assert!(load_saved_case(temp.path(), "abc123", "A").is_err());
            assert_eq!(
                fs::read_to_string(staging.join("new/meta.toml")).unwrap(),
                metadata
            );
        }
    }

    #[test]
    fn current_staging_owner_uses_exact_length_and_separator() {
        assert_eq!(
            current_staging_problem(".stress-staging-1-A-random"),
            Ok(Some("A"))
        );
        assert_eq!(
            current_staging_problem(".stress-staging-2-AA-random"),
            Ok(Some("AA"))
        );
        assert_eq!(
            current_staging_problem(".stress-staging-3-A-B-random"),
            Ok(Some("A-B"))
        );
        assert_eq!(
            current_staging_problem(".stress-staging-2-Å-random"),
            Ok(Some("Å"))
        );
        assert_eq!(
            current_staging_problem(".stress-staging-1-AA-random"),
            Err(())
        );
        assert_eq!(
            current_staging_problem(".stress-staging-2-A-random"),
            Err(())
        );
    }

    #[test]
    fn reading_a_does_not_wait_for_an_active_b_save() {
        let temp = tempfile::tempdir().unwrap();
        let stress_root = temp.path().join(".atc/stress");
        fs::create_dir_all(&stress_root).unwrap();
        let stress_directory = open_stress_directory(temp.path()).unwrap().unwrap();
        let writer_lock = open_stress_lock(&stress_directory, "B").unwrap();
        writer_lock.lock().unwrap();
        let staging = stress_root.join(".stress-staging-1-B-active");
        fs::create_dir(&staging).unwrap();
        // This can be a partially written metadata file while B owns the lock.
        fs::create_dir(staging.join("new")).unwrap();
        fs::write(staging.join("new/meta.toml"), "version =").unwrap();

        let started = std::time::Instant::now();
        assert_eq!(load_saved_case(temp.path(), "abc123", "A").unwrap(), None);
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(writer_lock);
        assert_eq!(load_saved_case(temp.path(), "abc123", "A").unwrap(), None);
        let error = load_saved_case(temp.path(), "abc123", "B").unwrap_err();
        assert!(error.to_string().contains("recovery"));
        assert_eq!(
            fs::read_to_string(staging.join("new/meta.toml")).unwrap(),
            "version ="
        );
    }

    #[test]
    fn another_problems_staging_can_finish_after_it_is_listed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".atc/stress");
        fs::create_dir_all(&root).unwrap();
        let directory = open_stress_directory(temp.path()).unwrap().unwrap();
        let a_lock = open_stress_lock(&directory, "A").unwrap();
        a_lock.lock_shared().unwrap();
        let b_lock = open_stress_lock(&directory, "B").unwrap();
        b_lock.lock().unwrap();
        let staging = safe_file::PreservedTempDir::new(
            tempfile::Builder::new()
                .prefix(".stress-staging-1-B-")
                .tempdir_in(&root)
                .unwrap(),
        );
        let identity = safe_file::RecoveryIdentity::new("stress", "abc123", Some("B"));
        safe_file::write_recovery_intent(staging.path(), &identity).unwrap();
        let staging_path = staging.path().to_path_buf();
        let mut writer = Some((staging, b_lock));
        let mut archive = None;
        ensure_no_interrupted_generation_with_hook(
            &directory,
            "abc123",
            "A",
            &a_lock,
            |index| open_shared_stress_lock(&directory, index, || Ok(())),
            |name| {
                if staging_path.file_name().unwrap() == name {
                    let (staging, lock) = writer.take().unwrap();
                    archive =
                        Some(complete_stress_recovery(staging, &identity, "recovery").unwrap());
                    drop(lock);
                }
            },
        )
        .unwrap();

        assert!(!staging_path.exists());
        assert_eq!(
            safe_file::read_completed_recovery(&archive.unwrap()).unwrap(),
            identity
        );
        assert_eq!(load_saved_case(temp.path(), "abc123", "B").unwrap(), None);

        // A path that still exists with the wrong file type is a recovery error.
        fs::write(&staging_path, "unowned data").unwrap();
        let error = load_saved_case(temp.path(), "abc123", "A").unwrap_err();
        assert!(is_unscoped_load_error(&error));
        assert_eq!(fs::read_to_string(&staging_path).unwrap(), "unowned data");
    }

    #[test]
    fn digit_prefixed_legacy_staging_uses_its_metadata_owner() {
        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join(".atc/stress/.stress-staging-2b123X");
        write_v1_generation(
            &staging.join("previous"),
            "abc123",
            "B",
            "wrong-answer",
            "old\n",
            Some("expected\n"),
        );
        assert_eq!(load_saved_case(temp.path(), "abc123", "A").unwrap(), None);
        let error = load_saved_case(temp.path(), "abc123", "B").unwrap_err();
        assert!(error.to_string().contains(".stress-staging-2b123X"));
        assert!(!is_unscoped_load_error(&error));
        assert_eq!(
            fs::read_to_string(staging.join("previous/failed.in")).unwrap(),
            "old\n"
        );
    }

    #[test]
    fn interrupted_first_install_and_post_install_cleanup_require_review() {
        for installed in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let stress_root = temp.path().join(".atc/stress");
            fs::create_dir_all(&stress_root).unwrap();
            let staging = stress_root.join(if installed {
                ".stress-staging-legacy-interrupted"
            } else {
                ".stress-staging-1-A-interrupted"
            });
            fs::create_dir(&staging).unwrap();
            if installed {
                write_v1_generation(
                    &staging.join("previous"),
                    "abc123",
                    "A",
                    "wrong-answer",
                    "old\n",
                    Some("old expected\n"),
                );
                write_v1_generation(
                    &stress_root.join("A"),
                    "abc123",
                    "A",
                    "wrong-answer",
                    "new\n",
                    Some("new expected\n"),
                );
            } else {
                write_v1_generation(
                    &staging.join("new"),
                    "abc123",
                    "A",
                    "wrong-answer",
                    "new\n",
                    Some("new expected\n"),
                );
            }

            let error = load_saved_case(temp.path(), "abc123", "A").unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("recovery"));
            assert_eq!(load_saved_case(temp.path(), "abc123", "B").unwrap(), None);
            let preserved = if installed {
                staging.join("previous/failed.in")
            } else {
                staging.join("new/failed.in")
            };
            assert_eq!(
                fs::read_to_string(preserved).unwrap(),
                if installed { "old\n" } else { "new\n" }
            );
        }
    }

    #[test]
    fn interrupted_replacement_blocks_a_new_stress_save_without_touching_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let stress_root = temp.path().join(".atc/stress");
        let target = stress_root.join("A");
        write_v1_generation(
            &target,
            "abc123",
            "A",
            "wrong-answer",
            "old\n",
            Some("old expected\n"),
        );
        let staging = stress_root.join(".stress-staging-interrupted");
        fs::create_dir(&staging).unwrap();
        fs::rename(&target, staging.join("previous")).unwrap();
        let replacement = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "replacement\n".to_string(),
            expected: "replacement expected\n".to_string(),
            actual: "wrong\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };

        let error =
            persist_failure(&request(temp.path(), 10), &replacement, &|| false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("recovery"));
        assert_eq!(
            fs::read_to_string(staging.join("previous/failed.in")).unwrap(),
            "old\n"
        );
        assert!(!target.exists());
    }

    #[test]
    fn metadata_preserves_the_full_u64_seed_range() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let request = request(temp.path(), u64::MAX);
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: u64::MAX,
            seed: u64::MAX,
            input: "1\n".to_string(),
            expected: "2\n".to_string(),
            actual: "3\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };

        let target = persisted_path(persist_failure(&request, &failure, &|| false));
        validate_failure_generation(&target, &request).unwrap();

        let metadata = fs::read_to_string(target.join("meta.toml")).unwrap();
        assert!(metadata.contains("base_seed = 18446744073709551615"));
        assert!(metadata.contains("seed = 18446744073709551615"));
    }

    #[test]
    fn partial_generation_is_not_promoted() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join(".atc").join("stress").join("A");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("failed.in"), "1 2\n").unwrap();
        fs::write(target.join("expected.out"), "3\n").unwrap();

        let error = load_saved_case(temp.path(), "abc123", "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("missing meta.toml"));
    }

    #[test]
    fn saved_case_problem_index_cannot_escape_the_stress_directory() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".atc").join("stress")).unwrap();

        let error = load_saved_case(temp.path(), "abc123", "../outside").unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn old_v1_wrong_answer_is_promoted_but_old_re_without_expected_is_not() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join(".atc").join("stress").join("A");
        write_v1_generation(&target, "abc123", "A", "wrong-answer", "1 2\n", Some("3\n"));

        assert_eq!(
            load_saved_case(temp.path(), "abc123", "A").unwrap(),
            Some(Sample {
                input: "1 2\n".to_string(),
                output: "3\n".to_string(),
            })
        );

        fs::remove_dir_all(&target).unwrap();
        write_v1_generation(&target, "abc123", "A", "runtime-error", "4\n", None);
        assert_eq!(load_saved_case(temp.path(), "abc123", "A").unwrap(), None);
    }

    #[test]
    fn only_legacy_v1_runtime_failures_may_omit_expected_output() {
        for kind in ["runtime-error", "timed-out"] {
            let temp = tempfile::tempdir().unwrap();
            let target = temp.path().join(".atc/stress/A");
            write_v1_generation(&target, "abc123", "A", kind, "input\n", None);
            assert!(matches!(
                load_saved_case_status(temp.path(), "abc123", "A").unwrap(),
                SavedCaseLoad::AmbiguousV1WithoutExpected { kind: loaded_kind } if loaded_kind == kind
            ));
            assert!(!target.join("expected.out").exists());
        }

        for (version, kind) in [
            (1, "wrong-answer"),
            (2, "wrong-answer"),
            (2, "runtime-error"),
            (2, "timed-out"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let target = temp.path().join(".atc/stress/A");
            write_v1_generation(&target, "abc123", "A", kind, "input\n", None);
            if version == 2 {
                let metadata = fs::read_to_string(target.join("meta.toml")).unwrap();
                fs::write(
                    target.join("meta.toml"),
                    metadata.replace("version = 1", "version = 2"),
                )
                .unwrap();
            }
            let before = fs::read(target.join("meta.toml")).unwrap();
            let error = load_saved_case_status(temp.path(), "abc123", "A")
                .err()
                .expect("missing expected output must be rejected");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("expected.out"));
            assert_eq!(fs::read(target.join("meta.toml")).unwrap(), before);
        }
    }

    #[test]
    fn v1_wrong_answer_and_all_v2_failure_kinds_replay_with_expected_output() {
        for (version, kind) in [
            (1, "wrong-answer"),
            (2, "wrong-answer"),
            (2, "runtime-error"),
            (2, "timed-out"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let target = temp.path().join(".atc/stress/A");
            write_v1_generation(&target, "abc123", "A", kind, "input\n", Some("expected\n"));
            if version == 2 {
                let metadata = fs::read_to_string(target.join("meta.toml")).unwrap();
                fs::write(
                    target.join("meta.toml"),
                    metadata.replace("version = 1", "version = 2"),
                )
                .unwrap();
            }
            assert!(matches!(
                load_saved_case_status(temp.path(), "abc123", "A").unwrap(),
                SavedCaseLoad::Replay(Sample { input, output })
                    if input == "input\n" && output == "expected\n"
            ));
        }
    }

    #[test]
    fn malformed_or_unknown_metadata_cannot_be_treated_as_legacy_runtime_failure() {
        for replacement in ["version = 9", "version = 0", "version = \"1\""] {
            let temp = tempfile::tempdir().unwrap();
            let target = temp.path().join(".atc/stress/A");
            write_v1_generation(&target, "abc123", "A", "runtime-error", "input\n", None);
            let metadata = fs::read_to_string(target.join("meta.toml")).unwrap();
            fs::write(
                target.join("meta.toml"),
                metadata.replace("version = 1", replacement),
            )
            .unwrap();
            assert!(load_saved_case_status(temp.path(), "abc123", "A").is_err());
        }

        for version in [1, 2] {
            let temp = tempfile::tempdir().unwrap();
            let target = temp.path().join(".atc/stress/A");
            write_v1_generation(&target, "abc123", "A", "runtime-error", "input\n", None);
            let metadata = fs::read_to_string(target.join("meta.toml")).unwrap();
            let metadata = metadata
                .replace("version = 1", &format!("version = {version}"))
                .replace("\nseed = 10", "\nseed = 11");
            fs::write(target.join("meta.toml"), &metadata).unwrap();
            let error = load_saved_case_status(temp.path(), "abc123", "A")
                .err()
                .expect("inconsistent metadata must be rejected");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(!target.join("expected.out").exists());
            assert_eq!(
                fs::read_to_string(target.join("meta.toml")).unwrap(),
                metadata
            );
        }
    }

    #[test]
    fn replacing_legacy_v1_runtime_failure_keeps_its_unreplayable_generation() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let target = temp.path().join(".atc/stress/A");
        write_v1_generation(&target, "abc123", "A", "runtime-error", "old\n", None);
        let old_metadata = fs::read(target.join("meta.toml")).unwrap();
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "new\n".to_string(),
            expected: "answer\n".to_string(),
            actual: "wrong\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        persisted_path(persist_failure(
            &request(temp.path(), 10),
            &failure,
            &|| false,
        ));
        let recovery = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".stress-recovery-")
                    && path.join("previous/meta.toml").exists()
            })
            .unwrap();
        assert_eq!(
            fs::read(recovery.join("previous/meta.toml")).unwrap(),
            old_metadata
        );
        assert_eq!(
            fs::read_to_string(recovery.join("previous/failed.in")).unwrap(),
            "old\n"
        );
        assert!(!recovery.join("previous/expected.out").exists());
    }

    #[test]
    fn saved_case_metadata_must_match_the_current_contest_and_problem() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join(".atc").join("stress").join("A");
        write_v1_generation(
            &target,
            "other-contest",
            "A",
            "wrong-answer",
            "1\n",
            Some("2\n"),
        );

        let error = load_saved_case(temp.path(), "abc123", "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("does not match"));

        fs::write(
            target.join("meta.toml"),
            "version = 1\ncontest = \"abc123\"\nproblem = \"B\"\nkind = \"wrong-answer\"\ncase = 1\nbase_seed = 10\nseed = 10\n",
        )
        .unwrap();
        let error = load_saved_case(temp.path(), "abc123", "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("does not match"));
    }

    #[test]
    fn loader_waits_for_generation_replacement_and_reads_only_the_new_generation() {
        let temp = tempfile::tempdir().unwrap();
        let stress_root = temp.path().join(".atc").join("stress");
        let target = stress_root.join("A");
        write_v1_generation(
            &target,
            "abc123",
            "A",
            "wrong-answer",
            "old input\n",
            Some("old expected\n"),
        );

        let stress_directory = open_stress_directory(temp.path()).unwrap().unwrap();
        let writer_lock = open_stress_lock(&stress_directory, "A").unwrap();
        writer_lock.lock().unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        std::thread::scope(|scope| {
            let loader = scope.spawn(|| {
                load_saved_case_with_hook(temp.path(), "abc123", "A", || {
                    ready_tx.send(()).unwrap();
                })
                .unwrap()
            });
            ready_rx.recv().unwrap();

            let previous = stress_root.join("previous");
            fs::rename(&target, &previous).unwrap();
            write_v1_generation(
                &target,
                "abc123",
                "A",
                "wrong-answer",
                "new input\n",
                Some("new expected\n"),
            );
            drop(writer_lock);

            assert_eq!(
                loader.join().unwrap(),
                Some(Sample {
                    input: "new input\n".to_string(),
                    output: "new expected\n".to_string(),
                })
            );
        });
    }

    #[test]
    fn first_save_lock_creation_cannot_expose_active_staging_to_loader() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().to_path_buf();
        let stress_root = destination.join(".atc/stress");
        fs::create_dir_all(&stress_root).unwrap();
        assert!(!stress_root.join(".A.lock").exists());
        let writer = std::cell::RefCell::new(None);

        let loaded = load_saved_case_with_hook(&destination, "abc123", "A", || {
            let writer_destination = destination.clone();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let handle = std::thread::spawn(move || {
                let stress_root = writer_destination.join(".atc/stress");
                let stress_directory = open_stress_directory(&writer_destination).unwrap().unwrap();
                let lock = open_stress_lock(&stress_directory, "A").unwrap();
                lock.lock().unwrap();
                let staging = stress_root.join(".stress-staging-1-A-active");
                fs::create_dir(&staging).unwrap();
                ready_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                write_v1_generation(
                    &stress_root.join("A"),
                    "abc123",
                    "A",
                    "wrong-answer",
                    "new input\n",
                    Some("new expected\n"),
                );
                fs::remove_dir(&staging).unwrap();
                drop(lock);
            });
            ready_rx.recv().unwrap();
            *writer.borrow_mut() = Some(handle);
        });
        writer.into_inner().unwrap().join().unwrap();
        assert_eq!(
            loaded.unwrap(),
            Some(Sample {
                input: "new input\n".to_string(),
                output: "new expected\n".to_string(),
            })
        );
        assert!(stress_root.join(".A.lock").exists());
    }

    #[test]
    fn lock_open_failure_never_falls_back_to_unlocked_read_or_write() {
        let temp = tempfile::tempdir().unwrap();
        let stress_root = temp.path().join(".atc/stress");
        fs::create_dir_all(stress_root.join(".A.lock")).unwrap();
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "input\n".to_string(),
            expected: "expected\n".to_string(),
            actual: "actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };

        assert!(load_saved_case(temp.path(), "abc123", "A").is_err());
        assert!(persist_failure(&request(temp.path(), 10), &failure, &|| false).is_err());
        assert!(!stress_root.join("A").exists());
        assert_eq!(load_saved_case(temp.path(), "abc123", "B").unwrap(), None);
        assert!(stress_root.join(".A.lock").is_dir());
    }

    #[test]
    fn same_problem_saves_serialize_while_another_problem_can_save() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        let first_request = request(temp.path(), 10);
        let second_request = first_request.clone();
        let mut other_request = first_request.clone();
        other_request.problem_index = "B".to_string();
        let failure = StressFailure {
            kind: CandidateFailureKind::WrongAnswer,
            case_number: 1,
            base_seed: 10,
            seed: 10,
            input: "first\n".to_string(),
            expected: "expected\n".to_string(),
            actual: "actual\n".to_string(),
            stderr: String::new(),
            elapsed: Duration::from_millis(1),
        };
        let mut second_failure = failure.clone();
        second_failure.input = "second\n".to_string();
        let mut other_failure = failure.clone();
        other_failure.input = "other\n".to_string();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();

        std::thread::scope(|scope| {
            let first = scope.spawn(move || {
                persist_failure_with_hooks(
                    &first_request,
                    &failure,
                    &|| false,
                    || {
                        ready_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                    },
                    || {},
                )
                .unwrap()
            });
            ready_rx.recv().unwrap();
            let second = scope.spawn(move || {
                persist_failure(&second_request, &second_failure, &|| false).unwrap()
            });
            let other = persisted_path(persist_failure(&other_request, &other_failure, &|| false));
            assert_eq!(
                fs::read_to_string(other.join("failed.in")).unwrap(),
                "other\n"
            );
            release_tx.send(()).unwrap();
            assert!(matches!(
                first.join().unwrap(),
                PersistenceOutcome::Saved(_)
            ));
            assert!(matches!(
                second.join().unwrap(),
                PersistenceOutcome::Saved(_)
            ));
        });

        assert_eq!(
            load_saved_case(temp.path(), "abc123", "A")
                .unwrap()
                .unwrap()
                .input,
            "second\n"
        );
        assert_eq!(
            load_saved_case(temp.path(), "abc123", "B")
                .unwrap()
                .unwrap()
                .input,
            "other\n"
        );
    }

    mod view_load {
        //! P4D: one view preparation step binds the contest once and keeps each problem's
        //! shared lock and revalidation.
        use super::*;
        use crate::model::{Contest, Problem};

        const ID: &str = "abc123";

        fn problem(index: &str) -> Problem {
            let task_id = format!("{ID}_{}", index.to_ascii_lowercase());
            Problem {
                index: index.into(),
                title: format!("Problem {index}"),
                url: format!("https://atcoder.jp/contests/{ID}/tasks/{task_id}"),
                task_id,
                sample_count: 0,
            }
        }

        fn contest(indices: &[&str]) -> Contest {
            Contest {
                contest_id: ID.into(),
                problems: indices.iter().map(|index| problem(index)).collect(),
            }
        }

        fn save_contest(destination: &Path, indices: &[&str]) -> Contest {
            let contest = contest(indices);
            workspace::save_metadata(destination, &contest).unwrap();
            contest
        }

        /// Saves a current-format case through the production persistence path.
        fn save_current_case(destination: &Path, index: &str, input: &str, expected: &str) {
            let problem = problem(index);
            let request = StressRequest {
                problem_index: problem.index.clone(),
                task_id: problem.task_id.clone(),
                ..request(destination, 10)
            };
            let snapshot = workspace::ContestTaskSnapshot::capture(
                destination,
                ID,
                &problem.index,
                &problem.task_id,
            )
            .unwrap();
            let failure = StressFailure {
                kind: CandidateFailureKind::WrongAnswer,
                case_number: 1,
                base_seed: 10,
                seed: 10,
                input: input.into(),
                expected: expected.into(),
                actual: "actual\n".into(),
                stderr: String::new(),
                elapsed: Duration::ZERO,
            };
            persisted_path(persist_failure_for_task(
                &request,
                &snapshot,
                &failure,
                &|| false,
            ));
        }

        fn case(input: &str, output: &str) -> Option<Sample> {
            Some(Sample {
                input: input.into(),
                output: output.into(),
            })
        }

        fn counted<T>(load: impl FnOnce() -> T) -> (T, (usize, usize)) {
            let (reads, parses) = workspace::manifest_reads::counts();
            let value = load();
            let (after_reads, after_parses) = workspace::manifest_reads::counts();
            (value, (after_reads - reads, after_parses - parses))
        }

        /// The pre-P4D count: a capture, the old read path and a post-read check per problem.
        fn legacy_per_problem(destination: &Path, contest: &Contest) {
            for problem in &contest.problems {
                let snapshot = workspace::ContestTaskSnapshot::capture(
                    destination,
                    ID,
                    &problem.index,
                    &problem.task_id,
                )
                .unwrap();
                load_saved_case_status_with_hook(
                    destination,
                    ID,
                    &problem.index,
                    Some(&problem.task_id),
                    || {},
                )
                .unwrap();
                snapshot.revalidate(destination).unwrap();
            }
        }

        fn ok_cases(loaded: Vec<io::Result<Option<Sample>>>) -> Vec<Option<Sample>> {
            loaded.into_iter().map(Result::unwrap).collect()
        }

        #[test]
        fn without_saved_stress_directory_reads_the_manifest_three_times_and_parses_once() {
            let temp = tempfile::tempdir().unwrap();
            let contest = save_contest(temp.path(), &["A", "B", "C", "D", "E"]);
            assert!(!temp.path().join(".atc/stress").exists());

            let (loaded, counts) = counted(|| load_saved_cases_for_view(temp.path(), &contest));
            assert_eq!(ok_cases(loaded.unwrap()), vec![None; 5]);
            assert_eq!(counts, (3, 1));
            let ((), legacy) = counted(|| legacy_per_problem(temp.path(), &contest));
            assert_eq!(legacy, (15, 5));
            assert!(!temp.path().join(".atc/stress").exists());
        }

        #[test]
        fn saved_cases_read_twice_per_problem_and_parse_once() {
            let temp = tempfile::tempdir().unwrap();
            let contest = save_contest(temp.path(), &["A", "B", "C", "D", "E"]);
            save_current_case(temp.path(), "A", "a in\n", "a out\n");
            save_current_case(temp.path(), "D", "d in\n", "d out\n");
            let stress = temp.path().join(".atc/stress");
            write_v1_generation(
                &stress.join("B"),
                ID,
                "B",
                "wrong-answer",
                "b in\n",
                Some("b out\n"),
            );
            // A historical v1 runtime error without expected.out is never shown as a sample.
            write_v1_generation(&stress.join("C"), ID, "C", "runtime-error", "c\n", None);

            let (loaded, counts) = counted(|| load_saved_cases_for_view(temp.path(), &contest));
            assert_eq!(
                ok_cases(loaded.unwrap()),
                [
                    case("a in\n", "a out\n"),
                    case("b in\n", "b out\n"),
                    None,
                    case("d in\n", "d out\n"),
                    None,
                ]
            );
            // Three newly created locks (B, C, E) check before and under the update lock.
            assert_eq!(counts, (2 + 2 * 5 + 2 * 3, 1));
            let (loaded, warm) = counted(|| load_saved_cases_for_view(temp.path(), &contest));
            assert!(loaded.is_ok());
            assert_eq!(warm, (2 + 2 * 5, 1));
            let ((), legacy) = counted(|| legacy_per_problem(temp.path(), &contest));
            assert_eq!(legacy, (15, 5));
        }

        #[test]
        fn empty_problem_list_reads_nothing() {
            let temp = tempfile::tempdir().unwrap();
            save_contest(temp.path(), &["A"]);
            let contest = contest(&[]);
            let (loaded, counts) = counted(|| load_saved_cases_for_view(temp.path(), &contest));
            assert!(loaded.unwrap().is_empty());
            assert_eq!(counts, (0, 0));
        }

        #[test]
        fn binding_rejects_a_changed_task_or_contest_before_any_problem() {
            let temp = tempfile::tempdir().unwrap();
            save_contest(temp.path(), &["A", "B"]);
            save_current_case(temp.path(), "A", "a\n", "a\n");
            let mut changed_task = contest(&["A", "B"]);
            changed_task.problems[1].task_id = "abc123_other".into();
            let mut other_contest = contest(&["A", "B"]);
            other_contest.contest_id = "abc999".into();
            let mut missing_problem = contest(&["A", "B"]);
            missing_problem.problems.push(problem("C"));
            for (expected, message) in [
                (changed_task, "task for problem B changed"),
                (other_contest, "contest ID mismatch"),
                (missing_problem, "task for problem C changed"),
            ] {
                let mut visited = Vec::new();
                let error = load_saved_cases_for_view_with_hook(temp.path(), &expected, |at| {
                    visited.push(at)
                })
                .unwrap_err();
                assert!(is_unscoped_load_error(&error), "{error}");
                assert!(error.to_string().contains(message), "{error}");
                assert!(
                    visited.is_empty(),
                    "no problem is read after a failed binding"
                );
            }
        }

        /// Applies `change` before problem B's load (or after the absence of `.atc/stress`
        /// was observed) and expects the whole step to fail before reading the rest.
        fn assert_change_rejects_the_rest(saved_cases: bool, change: impl Fn(&Path)) {
            let temp = tempfile::tempdir().unwrap();
            let contest = save_contest(temp.path(), &["A", "B", "C"]);
            if saved_cases {
                for index in ["A", "B", "C"] {
                    save_current_case(temp.path(), index, "in\n", "out\n");
                }
            }
            let trigger = if saved_cases { Some(1) } else { None };
            let mut visited = Vec::new();
            let error = load_saved_cases_for_view_with_hook(temp.path(), &contest, |at| {
                visited.push(at);
                if at == trigger {
                    change(temp.path());
                }
            })
            .unwrap_err();
            assert!(is_unscoped_load_error(&error), "{error}");
            if saved_cases {
                assert_eq!(visited, [Some(0), Some(1)], "problem C must not be read");
            } else {
                assert_eq!(visited, [None]);
            }
        }

        fn rewrite_manifest(destination: &Path, edit: impl Fn(String) -> String) {
            let path = destination.join(".atc/contest.toml");
            let next = destination.join(".atc/contest.toml.next");
            fs::write(&next, edit(fs::read_to_string(&path).unwrap())).unwrap();
            fs::rename(&next, &path).unwrap();
        }

        #[test]
        fn manifest_content_change_during_the_step_stops_the_remaining_problems() {
            for saved_cases in [true, false] {
                assert_change_rejects_the_rest(saved_cases, |destination| {
                    rewrite_manifest(destination, |text| text.replace("Problem C", "Renamed C"));
                });
            }
        }

        #[test]
        fn same_content_manifest_replacement_during_the_step_is_rejected() {
            for saved_cases in [true, false] {
                assert_change_rejects_the_rest(saved_cases, |destination| {
                    rewrite_manifest(destination, |text| text);
                });
            }
        }

        #[test]
        fn task_list_change_during_the_step_is_rejected() {
            for saved_cases in [true, false] {
                assert_change_rejects_the_rest(saved_cases, |destination| {
                    rewrite_manifest(destination, |text| text.replace("abc123_c", "abc123_x"));
                });
            }
        }

        #[test]
        fn contest_recovery_transition_during_the_step_is_rejected() {
            for saved_cases in [true, false] {
                assert_change_rejects_the_rest(saved_cases, |destination| {
                    fs::create_dir(destination.join(".atc-recovery-p4d")).unwrap();
                });
            }
        }

        #[test]
        fn contest_directory_replacement_during_the_step_is_rejected() {
            for saved_cases in [true, false] {
                assert_change_rejects_the_rest(saved_cases, |destination| {
                    let copy = destination.with_extension("copy");
                    copy_tree(destination, &copy);
                    let moved = destination.with_extension("moved");
                    fs::rename(destination, &moved).unwrap();
                    fs::rename(&copy, destination).unwrap();
                });
            }
        }

        /// Replays the review's A-to-B boundary with both later lock files absent.
        fn assert_ownership_change_preserves_tree(change: impl FnOnce(&Path)) {
            let temp = tempfile::tempdir().unwrap();
            let dest = temp.path().join(ID);
            let original = save_contest(&dest, &["A", "B", "C"]);
            fs::create_dir(dest.join(".atc/stress")).unwrap();
            let mut change = Some(change);
            let mut expected = None;
            let error = load_saved_cases_for_view_with_hook(&dest, &original, |point| {
                if point != Some(1) {
                    return;
                }
                assert!(dest.join(".atc/stress/.A.lock").is_file());
                change.take().unwrap()(&dest);
                let stress = dest.join(".atc/stress");
                write_v1_generation(
                    &stress.join("B"),
                    ID,
                    "B",
                    "wrong-answer",
                    "old input\n",
                    Some("old expected\n"),
                );
                let staging = stress.join(".stress-staging-1-C-review");
                fs::create_dir(&staging).unwrap();
                fs::write(staging.join("preserved.txt"), "staging contents\n").unwrap();
                assert!(!stress.join(".B.lock").exists());
                assert!(!stress.join(".C.lock").exists());
                expected = Some(safe_file::read_tree_snapshot(&dest).unwrap());
            })
            .unwrap_err();

            assert!(is_unscoped_load_error(&error), "{error}");
            assert_eq!(
                (
                    dest.join(".atc/stress/.B.lock").exists(),
                    dest.join(".atc/stress/.C.lock").exists(),
                ),
                (false, false),
                "{error}"
            );
            assert_eq!(
                safe_file::read_tree_snapshot(&dest).unwrap(),
                expected.unwrap()
            );
        }

        fn replace_contest_directory(destination: &Path, owner: &str) {
            let new = destination.with_extension("replacement");
            let mut next = contest(&["A", "B", "C"]);
            if owner != ID {
                next.contest_id = owner.into();
                for problem in &mut next.problems {
                    problem.task_id = problem.task_id.replace(ID, owner);
                    problem.url = problem.url.replace(ID, owner);
                }
            }
            workspace::save_metadata(&new, &next).unwrap();
            fs::create_dir(new.join(".atc/stress")).unwrap();
            fs::rename(destination, destination.with_extension("retired")).unwrap();
            fs::rename(new, destination).unwrap();
        }

        #[test]
        fn ownership_rejects_foreign_contest_before_creating_locks() {
            assert_ownership_change_preserves_tree(|dest| {
                replace_contest_directory(dest, "abc999")
            });
        }

        #[test]
        fn ownership_rejects_identical_contest_at_new_directory_before_creating_locks() {
            assert_ownership_change_preserves_tree(|dest| replace_contest_directory(dest, ID));
        }

        #[test]
        fn ownership_rejects_changed_manifest_before_creating_locks() {
            assert_ownership_change_preserves_tree(|dest| {
                rewrite_manifest(dest, |text| text.replace("Problem B", "Renamed B"));
            });
        }

        #[test]
        fn ownership_rejects_same_bytes_at_new_manifest_before_creating_locks() {
            assert_ownership_change_preserves_tree(|dest| rewrite_manifest(dest, |text| text));
        }

        #[test]
        fn ownership_rejects_changed_task_before_creating_locks() {
            assert_ownership_change_preserves_tree(|dest| {
                rewrite_manifest(dest, |text| text.replace("abc123_b", "abc123_b_new"));
            });
        }

        #[test]
        fn ownership_rejects_recovery_before_creating_locks() {
            assert_ownership_change_preserves_tree(|dest| {
                fs::create_dir(dest.join(".atc-recovery-review")).unwrap();
            });
        }

        #[test]
        fn ownership_rejects_a_refreshed_manifest_before_creating_locks() {
            assert_ownership_change_preserves_tree(|dest| {
                let stage = tempfile::Builder::new()
                    .prefix(".atc-refresh-")
                    .tempdir_in(dest)
                    .unwrap();
                save_contest(stage.path(), &["A", "B", "C"]);
                workspace::replace_refresh_data(dest, stage, false).unwrap();
            });
        }

        #[test]
        fn ownership_rejects_a_migrated_manifest_before_creating_locks() {
            assert_ownership_change_preserves_tree(|dest| {
                use workspace::migration::{MigrationInspection, inspect};

                rewrite_manifest(dest, |text| text.replace("version = 1", "version = 999"));
                let MigrationInspection::Ready(plan) =
                    inspect(dest.to_path_buf(), ID.into()).unwrap()
                else {
                    panic!("fixture must be eligible for migration");
                };
                let stage = tempfile::Builder::new()
                    .prefix(".atc-migrate-")
                    .tempdir_in(dest)
                    .unwrap();
                save_contest(stage.path(), &["A", "B", "C"]);
                plan.apply_checked(
                    safe_file::PreservedTempDir::new(stage),
                    |_| Ok(()),
                    Default::default(),
                )
                .unwrap();
            });
        }

        #[test]
        fn ownership_rejects_marker_replacement_even_when_manifest_file_is_unchanged() {
            assert_ownership_change_preserves_tree(|dest| {
                let old = dest.join("old-marker");
                let marker = dest.join(".atc");
                fs::rename(&marker, &old).unwrap();
                fs::create_dir_all(marker.join("stress")).unwrap();
                fs::rename(old.join("contest.toml"), marker.join("contest.toml")).unwrap();
            });
        }

        #[test]
        fn ownership_rejects_stress_directory_replacement_before_creating_locks() {
            assert_ownership_change_preserves_tree(|dest| {
                let stress = dest.join(".atc/stress");
                fs::rename(&stress, dest.join(".atc/old-stress")).unwrap();
                fs::create_dir(stress).unwrap();
            });
        }

        #[cfg(unix)]
        #[test]
        fn ownership_uses_the_verified_marker_after_ambient_destination_changes() {
            for replace_directory in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let dest = temp.path().join(ID);
                let contest = save_contest(&dest, &["A", "B", "C"]);
                let stress = dest.join(".atc/stress");
                fs::create_dir(&stress).unwrap();
                let expected_storage = workspace::contest_directory_identity(&stress).unwrap();
                let problem = &contest.problems[1];
                let snapshot = workspace::ContestTaskSnapshot::capture(
                    &dest,
                    ID,
                    &problem.index,
                    &problem.task_id,
                )
                .unwrap();
                let mut resolved_storage = None;
                let mut replacement = None;
                let error = load_bound_saved_case_in(
                    &dest,
                    ID,
                    &problem.index,
                    &problem.task_id,
                    &snapshot,
                    &mut resolved_storage,
                    |_| {
                        if replace_directory {
                            replace_contest_directory(&dest, "abc999");
                        } else {
                            fs::rename(dest.join(".atc"), dest.join("retired-marker")).unwrap();
                            save_contest(&dest, &["A", "B", "C"]);
                            fs::create_dir(&stress).unwrap();
                        }
                        fs::create_dir(stress.join(".stress-staging-1-C-review")).unwrap();
                        replacement = Some(safe_file::read_tree_snapshot(&dest).unwrap());
                    },
                )
                .err()
                .unwrap();

                assert!(is_unscoped_load_error(&error));
                assert_eq!(resolved_storage, Some(expected_storage));
                assert_eq!(
                    safe_file::read_tree_snapshot(&dest).unwrap(),
                    replacement.unwrap()
                );
            }
        }

        #[test]
        fn ownership_fences_lock_creation_during_a_managed_contest_update() {
            for existing_problem_lock in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let dest = temp.path().join(ID);
                let contest = save_contest(&dest, &["B", "C"]);
                let stress = dest.join(".atc/stress");
                fs::create_dir_all(stress.join(".stress-staging-1-C-review")).unwrap();
                if existing_problem_lock {
                    let directory = open_stress_directory(&dest).unwrap().unwrap();
                    open_stress_lock(&directory, "B").unwrap();
                }
                let update = workspace::lock_contest_update(&dest, false).unwrap();
                let before = safe_file::read_tree_snapshot(&stress).unwrap();
                let error = load_saved_cases_for_view(&dest, &contest).unwrap_err();
                assert!(error.to_string().contains("being updated"), "{error}");
                assert_eq!(safe_file::read_tree_snapshot(&stress).unwrap(), before);
                drop(update);

                let cases = load_saved_cases_for_view(&dest, &contest).unwrap();
                assert!(matches!(cases[0], Ok(None)));
                assert!(cases[1].is_err());
                assert!(stress.join(".B.lock").is_file() && stress.join(".C.lock").is_file());
            }
        }

        #[test]
        fn ownership_rejects_a_stale_sample_test_snapshot_before_creating_locks() {
            let temp = tempfile::tempdir().unwrap();
            let dest = temp.path().join(ID);
            let contest = save_contest(&dest, &["A", "B", "C"]);
            let selected = &contest.problems[1];
            let (_, snapshot) = workspace::load_test_samples(&dest, ID, selected).unwrap();
            replace_contest_directory(&dest, "abc999");
            let stress = dest.join(".atc/stress");
            fs::create_dir(stress.join(".stress-staging-1-C-review")).unwrap();
            let before = safe_file::read_tree_snapshot(&dest).unwrap();
            let error = load_saved_case_for_task(&dest, ID, selected, &snapshot)
                .err()
                .unwrap();
            assert!(is_unscoped_load_error(&error));
            assert_eq!(safe_file::read_tree_snapshot(&dest).unwrap(), before);
        }

        fn copy_tree(from: &Path, to: &Path) {
            fs::create_dir(to).unwrap();
            for entry in fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let target = to.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    copy_tree(&entry.path(), &target);
                } else {
                    fs::copy(entry.path(), &target).unwrap();
                }
            }
        }

        #[test]
        fn stress_save_and_delete_between_problems_show_each_problems_coherent_generation() {
            let temp = tempfile::tempdir().unwrap();
            let contest = save_contest(temp.path(), &["A", "B", "C"]);
            save_current_case(temp.path(), "A", "a old\n", "a old out\n");
            save_current_case(temp.path(), "B", "b old\n", "b old out\n");
            save_current_case(temp.path(), "C", "c\n", "c out\n");
            let loaded = load_saved_cases_for_view_with_hook(temp.path(), &contest, |at| {
                if at == Some(1) {
                    // A newer save of B and a deletion of C after A was read: each problem
                    // shows one whole generation at the time of its own locked read.
                    save_current_case(temp.path(), "B", "b new\n", "b new out\n");
                    fs::remove_dir_all(temp.path().join(".atc/stress/C")).unwrap();
                }
            })
            .unwrap();
            assert_eq!(
                ok_cases(loaded),
                [
                    case("a old\n", "a old out\n"),
                    case("b new\n", "b new out\n"),
                    None,
                ]
            );
        }

        #[test]
        fn view_load_waits_for_a_locked_generation_replacement_and_reads_only_the_new_one() {
            let temp = tempfile::tempdir().unwrap();
            let contest = save_contest(temp.path(), &["A", "B"]);
            let stress = temp.path().join(".atc/stress");
            for index in ["A", "B"] {
                write_v1_generation(
                    &stress.join(index),
                    ID,
                    index,
                    "wrong-answer",
                    "old input\n",
                    Some("old expected\n"),
                );
            }
            let writer = std::cell::RefCell::new(None);
            let loaded = load_saved_cases_for_view_with_hook(temp.path(), &contest, |at| {
                if at != Some(1) {
                    return;
                }
                let stress_directory = open_stress_directory(temp.path()).unwrap().unwrap();
                let lock = open_stress_lock(&stress_directory, "B").unwrap();
                lock.lock().unwrap();
                let stress = stress.clone();
                *writer.borrow_mut() = Some(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(150));
                    let target = stress.join("B");
                    fs::rename(&target, stress.join("previous-B")).unwrap();
                    write_v1_generation(
                        &target,
                        ID,
                        "B",
                        "wrong-answer",
                        "new input\n",
                        Some("new expected\n"),
                    );
                    drop(lock);
                }));
            })
            .unwrap();
            writer.into_inner().unwrap().join().unwrap();
            assert_eq!(
                ok_cases(loaded),
                [
                    case("old input\n", "old expected\n"),
                    case("new input\n", "new expected\n"),
                ]
            );
        }

        #[test]
        fn problem_local_errors_stay_local_and_unowned_staging_rejects_the_step() {
            let temp = tempfile::tempdir().unwrap();
            let contest = save_contest(temp.path(), &["A", "B", "C"]);
            save_current_case(temp.path(), "A", "a\n", "a out\n");
            let stress = temp.path().join(".atc/stress");
            fs::create_dir_all(stress.join("B")).unwrap();
            fs::write(stress.join("B/meta.toml"), "broken = [").unwrap();
            fs::create_dir(stress.join(".stress-staging-1-C-interrupted")).unwrap();
            let loaded = load_saved_cases_for_view(temp.path(), &contest).unwrap();
            assert_eq!(loaded[0].as_ref().unwrap(), &case("a\n", "a out\n"));
            for local in &loaded[1..] {
                let error = local.as_ref().unwrap_err();
                assert!(!is_unscoped_load_error(error), "{error}");
            }

            fs::create_dir(stress.join(".stress-staging-zunknown")).unwrap();
            let error = load_saved_cases_for_view(temp.path(), &contest).unwrap_err();
            assert!(is_unscoped_load_error(&error), "{error}");
            assert!(error.to_string().contains(".stress-staging-zunknown"));
        }

        #[test]
        fn unusable_stress_directory_is_reported_per_problem_as_before() {
            let temp = tempfile::tempdir().unwrap();
            let contest = save_contest(temp.path(), &["A", "B"]);
            // Not a directory: the absence shortcut must not hide the error.
            fs::write(temp.path().join(".atc/stress"), "not a directory").unwrap();
            let loaded = load_saved_cases_for_view(temp.path(), &contest).unwrap();
            assert_eq!(loaded.len(), 2);
            for (problem, result) in contest.problems.iter().zip(&loaded) {
                let legacy = load_saved_case_status(temp.path(), ID, &problem.index)
                    .err()
                    .unwrap();
                let error = result.as_ref().unwrap_err();
                assert!(!is_unscoped_load_error(error), "{error}");
                assert_eq!(error.kind(), legacy.kind());
            }
            assert_eq!(
                fs::read_to_string(temp.path().join(".atc/stress")).unwrap(),
                "not a directory"
            );
        }

        #[cfg(unix)]
        #[test]
        fn symlinked_stress_directory_is_not_followed_or_treated_as_absent() {
            let temp = tempfile::tempdir().unwrap();
            let contest = save_contest(temp.path(), &["A"]);
            let elsewhere = tempfile::tempdir().unwrap();
            write_v1_generation(
                &elsewhere.path().join("A"),
                ID,
                "A",
                "wrong-answer",
                "outside\n",
                Some("outside\n"),
            );
            std::os::unix::fs::symlink(elsewhere.path(), temp.path().join(".atc/stress")).unwrap();
            let loaded = load_saved_cases_for_view(temp.path(), &contest).unwrap();
            assert!(loaded[0].is_err());
        }

        #[cfg(windows)]
        #[test]
        fn junction_stress_directory_is_not_followed_or_treated_as_absent() {
            let temp = tempfile::tempdir().unwrap();
            let contest = save_contest(temp.path(), &["A"]);
            let elsewhere = tempfile::tempdir().unwrap();
            write_v1_generation(
                &elsewhere.path().join("A"),
                ID,
                "A",
                "wrong-answer",
                "outside\n",
                Some("outside\n"),
            );
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(temp.path().join(".atc").join("stress"))
                .arg(elsewhere.path())
                .output()
                .unwrap();
            assert!(status.status.success(), "mklink /J failed");
            let loaded = load_saved_cases_for_view(temp.path(), &contest).unwrap();
            assert!(loaded[0].is_err());
        }
    }
}
