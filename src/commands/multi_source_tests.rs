//! M2 regression tests: a run request names one concrete source file, and the
//! production executor runs exactly that file for Sample Test, User Input, and
//! Stress, after reading the name again under the registered problem labels.

use std::fmt;
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::attempt_executor::TestAttemptExecutor;
use crate::attempt::AttemptOutcome;
use crate::config::RunnerConfig;
use crate::language::Language;
use crate::model::{Contest, Problem, Sample};
use crate::source_name::SourceName;
use crate::tui::message::{
    Message, RunKind, RunRequest, RunScope, StressEvent, TestEvent, UserInputRunEvent,
    UserInputRunSnapshot, UserInputRunTarget,
};
use crate::workspace::{self, SourceFileCheck};

const EXPECTED: &str = "expected output that no candidate prints\n";

/// The run time limit of the Python programs in these tests, in seconds.
///
/// These tests check which file runs, not the limit itself, which `RunnerConfig::default`
/// sets to 2 seconds. On Windows CI the interpreter launch alone can take longer while
/// other tests run in parallel; the program then times out, and the stdout the tests
/// compare is never reported.
const RUN_TIMEOUT_SECONDS: f64 = 10.0;

fn python() -> RunnerConfig {
    let python = ["python3", "python"]
        .into_iter()
        .find(|name| {
            std::process::Command::new(name)
                .arg("--version")
                .output()
                .is_ok_and(|output| output.status.success())
        })
        .expect("multi-source executor tests require Python");
    RunnerConfig {
        python: python.into(),
        timeout_seconds: RUN_TIMEOUT_SECONDS,
        ..RunnerConfig::default()
    }
}

fn problem(index: &str, sample_count: usize) -> Problem {
    let task = format!("abc123_{}", index.to_ascii_lowercase().replace('.', "_"));
    Problem {
        index: index.into(),
        title: format!("Problem {index}"),
        url: format!("https://atcoder.jp/contests/abc123/tasks/{task}"),
        task_id: task,
        sample_count,
    }
}

/// A Contest whose first problem has one sample that every candidate fails, so each
/// run reports the output of the file it actually executed.
fn contest(destination: &Path, labels: &[&str]) -> Vec<Problem> {
    let problems: Vec<_> = labels
        .iter()
        .enumerate()
        .map(|(position, label)| problem(label, usize::from(position == 0)))
        .collect();
    workspace::save_metadata(
        destination,
        &Contest {
            contest_id: "abc123".into(),
            problems: problems.clone(),
        },
    )
    .unwrap();
    workspace::save_samples(
        destination,
        &problems[0],
        &[Sample {
            input: "input\n".into(),
            output: EXPECTED.into(),
        }],
    )
    .unwrap();
    problems
}

fn request(problems: &[Problem], name: SourceName, kind: RunKind) -> RunRequest {
    let task = problems
        .iter()
        .find(|problem| problem.index == name.index())
        .map_or(&problems[0].task_id, |problem| &problem.task_id);
    RunRequest {
        source_lifetime: Default::default(),
        run_id: 1,
        target: RunScope::fixture().target(task),
        source: name,
        debug: false,
        kind,
    }
}

fn execute(
    destination: &Path,
    problems: &[Problem],
    config: &RunnerConfig,
    request: RunRequest,
) -> (AttemptOutcome, Vec<Message>) {
    let (tx, rx) = mpsc::channel();
    let executor = TestAttemptExecutor::new(
        destination.to_path_buf(),
        RunScope::fixture(),
        problems.to_vec(),
        config.clone(),
        tx,
    );
    let (completion_tx, _completion_rx) = mpsc::channel();
    let outcome = executor
        .spawn(request, completion_tx)
        .unwrap()
        .join()
        .unwrap();
    drop(executor);
    (outcome, rx.try_iter().collect())
}

/// One attempt from `execute_traced`, with what a failed assertion needs to tell a timeout,
/// a runtime error, or a launch failure apart from running the wrong file.
struct Execution {
    file: String,
    python: String,
    timeout_seconds: f64,
    wall_time: Duration,
    outcome: AttemptOutcome,
    messages: Vec<Message>,
}

impl fmt::Display for Execution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "source file: {}", self.file)?;
        writeln!(
            f,
            "runner: python={:?} timeout_seconds={}",
            self.python, self.timeout_seconds
        )?;
        writeln!(f, "attempt wall time: {:?}", self.wall_time)?;
        writeln!(f, "outcome: {:?}", self.outcome)?;
        write!(f, "messages ({}):", self.messages.len())?;
        for message in &self.messages {
            // Test and Stress events carry the verdict, the elapsed time, stdout, and stderr.
            match message {
                Message::RunEvent { event, .. } => write!(f, "\n  TestEvent::{event:?}")?,
                Message::StressEvent { event, .. } => write!(f, "\n  StressEvent::{event:?}")?,
                other => write!(f, "\n  {other:?}")?,
            }
        }
        Ok(())
    }
}

/// `execute`, keeping the requested file, the runner settings, and the attempt's wall time
/// for failure messages.
fn execute_traced(
    destination: &Path,
    problems: &[Problem],
    config: &RunnerConfig,
    request: RunRequest,
) -> Execution {
    let file = request.source.file_name().to_owned();
    let started = Instant::now();
    let (outcome, messages) = execute(destination, problems, config, request);
    Execution {
        file,
        python: config.python.clone(),
        timeout_seconds: config.timeout_seconds,
        wall_time: started.elapsed(),
        outcome,
        messages,
    }
}

/// The stdout of the single sample case, which no candidate gets right, with Windows
/// line endings normalized.
fn sample_output(messages: &[Message]) -> Option<String> {
    messages.iter().find_map(|message| match message {
        Message::RunEvent {
            event: TestEvent::TestCaseComparison { actual, .. },
            ..
        } => Some(actual.replace("\r\n", "\n")),
        _ => None,
    })
}

fn only_started(messages: &[Message]) -> bool {
    matches!(messages, [Message::RunStarted { .. }])
}

fn failure(outcome: &AttemptOutcome) -> String {
    match outcome {
        AttemptOutcome::Failed(error) => error.to_string(),
        other => panic!("expected a failed attempt, got {other:?}"),
    }
}

#[test]
fn each_requested_python_source_runs_its_own_file() {
    let temp = tempfile::tempdir().unwrap();
    let problems = contest(temp.path(), &["A", "B"]);
    let config = python();
    for (file, output) in [
        ("A.py", "primary"),
        ("A.2.py", "numbered"),
        ("A.retry.py", "named"),
        ("A.1.py", "one is a name"),
    ] {
        std::fs::write(temp.path().join(file), format!("print({output:?})\n")).unwrap();
    }
    for (file, output) in [
        ("A.2.py", "numbered"),
        ("A.py", "primary"),
        ("A.retry.py", "named"),
        ("A.1.py", "one is a name"),
        ("A.2.py", "numbered"),
    ] {
        let name = SourceName::fixture(&["A", "B"], file);
        let run = execute_traced(
            temp.path(),
            &problems,
            &config,
            request(&problems, name, RunKind::Samples),
        );
        assert!(matches!(run.outcome, AttemptOutcome::Completed), "{run}");
        assert_eq!(
            sample_output(&run.messages).as_deref(),
            Some(format!("{output}\n").as_str()),
            "{run}"
        );
    }
}

#[test]
fn same_language_cpp_sources_build_separately() {
    let Some(compiler) = super::tests::available_cpp_compiler() else {
        eprintln!("skipped: no C++ compiler");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let problems = contest(temp.path(), &["A"]);
    let config = RunnerConfig {
        cpp_compiler: compiler,
        compile_timeout_seconds: 60.0,
        ..RunnerConfig::default()
    };
    for (file, output) in [("A.cpp", "primary"), ("A.2.cpp", "numbered")] {
        std::fs::write(
            temp.path().join(file),
            format!("#include <cstdio>\nint main() {{ std::puts(\"{output}\"); }}\n"),
        )
        .unwrap();
    }
    // Back to back, in both orders: no build output is reused across sources.
    for (file, output) in [
        ("A.cpp", "primary"),
        ("A.2.cpp", "numbered"),
        ("A.cpp", "primary"),
    ] {
        let name = SourceName::fixture(&["A"], file);
        let (outcome, messages) = execute(
            temp.path(),
            &problems,
            &config,
            request(&problems, name, RunKind::Samples),
        );
        assert!(matches!(outcome, AttemptOutcome::Completed), "{file}");
        assert_eq!(
            sample_output(&messages).as_deref(),
            Some(format!("{output}\n").as_str()),
            "{file}"
        );
    }
}

#[test]
fn names_are_read_again_under_the_registered_labels() {
    let temp = tempfile::tempdir().unwrap();
    let config = python();
    std::fs::write(temp.path().join("A.py"), "print('primary')\n").unwrap();
    std::fs::write(temp.path().join("A.5.py"), "print('five')\n").unwrap();

    // Issued as source 5 of A, but A.5 is a label now: A.5.py is its primary source.
    let problems = contest(temp.path(), &["A", "A.5"]);
    let stale = SourceName::fixture(&["A"], "A.5.py");
    assert_eq!(stale.index(), "A");
    let (outcome, messages) = execute(
        temp.path(),
        &problems,
        &config,
        request(&problems, stale, RunKind::Samples),
    );
    assert!(failure(&outcome).contains("is not a source of problem A"));
    assert!(only_started(&messages));

    // Issued as the primary source of A.5, which is no longer a label.
    let problems = contest(temp.path(), &["A"]);
    let removed = SourceName::fixture(&["A", "A.5"], "A.5.py");
    let mut request = request(&problems, removed, RunKind::Samples);
    request.target = RunScope::fixture().target(&problems[0].task_id);
    let (outcome, messages) = execute(temp.path(), &problems, &config, request);
    assert!(failure(&outcome).contains("is not a source of problem A"));
    assert!(only_started(&messages));
}

#[test]
fn a_missing_requested_source_never_falls_back_to_another_source() {
    let temp = tempfile::tempdir().unwrap();
    let problems = contest(temp.path(), &["A"]);
    let config = python();
    std::fs::write(temp.path().join("A.py"), "print('primary')\n").unwrap();
    std::fs::write(temp.path().join("A.retry.py"), "print('named')\n").unwrap();

    // Never created.
    let never = request(
        &problems,
        SourceName::fixture(&["A"], "A.2.py"),
        RunKind::Samples,
    );
    // Deleted after the request was issued.
    std::fs::write(temp.path().join("A.3.py"), "print('three')\n").unwrap();
    let deleted = request(
        &problems,
        SourceName::fixture(&["A"], "A.3.py"),
        RunKind::Samples,
    );
    std::fs::remove_file(temp.path().join("A.3.py")).unwrap();

    for request in [never, deleted] {
        let file = request.source.file_name().to_owned();
        let (outcome, messages) = execute(temp.path(), &problems, &config, request);
        let error = failure(&outcome);
        assert!(error.contains("source file not found"), "{file}: {error}");
        assert!(error.contains(&file), "{file}: {error}");
        assert!(only_started(&messages), "{file}");
    }
}

#[test]
fn alternate_entries_that_are_not_regular_files_are_not_run() {
    let temp = tempfile::tempdir().unwrap();
    let problems = contest(temp.path(), &["A"]);
    let config = python();
    std::fs::write(temp.path().join("A.py"), "print('primary')\n").unwrap();
    std::fs::create_dir(temp.path().join("A.2.py")).unwrap();
    let (outcome, messages) = execute(
        temp.path(),
        &problems,
        &config,
        request(
            &problems,
            SourceName::fixture(&["A"], "A.2.py"),
            RunKind::Samples,
        ),
    );
    assert!(failure(&outcome).contains("not a regular file"));
    assert!(only_started(&messages));

    let link = temp.path().join("A.link.py");
    match create_file_symlink(&temp.path().join("A.py"), &link) {
        Ok(()) => {
            let (outcome, messages) = execute(
                temp.path(),
                &problems,
                &config,
                request(
                    &problems,
                    SourceName::fixture(&["A"], "A.link.py"),
                    RunKind::Samples,
                ),
            );
            let error = failure(&outcome);
            assert!(
                error.contains("not a regular file") || error.contains("reparse point"),
                "{error}"
            );
            assert!(only_started(&messages));
        }
        Err(error) => eprintln!("skipped the symlink case: {error}"),
    }
}

#[cfg(unix)]
fn create_file_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_file_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[test]
fn a_linked_primary_source_keeps_running_as_before() {
    let temp = tempfile::tempdir().unwrap();
    let problems = contest(temp.path(), &["A"]);
    let config = python();
    let target = temp.path().join("elsewhere.txt");
    std::fs::write(&target, "print('linked primary')\n").unwrap();
    if let Err(error) = create_file_symlink(&target, &temp.path().join("A.py")) {
        eprintln!("skipped: {error}");
        return;
    }
    let run = execute_traced(
        temp.path(),
        &problems,
        &config,
        request(
            &problems,
            SourceName::primary_fixture("A", Language::Python),
            RunKind::Samples,
        ),
    );
    assert!(matches!(run.outcome, AttemptOutcome::Completed), "{run}");
    assert_eq!(
        sample_output(&run.messages).as_deref(),
        Some("linked primary\n"),
        "{run}"
    );
}

#[test]
fn an_alternate_that_is_a_stress_helper_file_is_not_run() {
    let temp = tempfile::tempdir().unwrap();
    let problems = contest(temp.path(), &["A", "B"]);
    let config = python();
    let alternate = temp.path().join("A.gen.py");
    std::fs::write(&alternate, "print(1)\n").unwrap();
    // The same file is what Stress opens as the generator of B.
    std::fs::hard_link(&alternate, temp.path().join("B_gen.py")).unwrap();
    let name = SourceName::fixture(&["A", "B"], "A.gen.py");
    assert_eq!(
        workspace::check_source_file(temp.path(), ["A", "B"], &name).unwrap(),
        SourceFileCheck::StressHelper
    );
    let (outcome, messages) = execute(
        temp.path(),
        &problems,
        &config,
        request(&problems, name, RunKind::Samples),
    );
    assert!(failure(&outcome).contains("Stress helper"));
    assert!(only_started(&messages));
}

/// Labels `A` and `A.2`: `A.2_GEN.py` parses as a named source of `A`. Where the volume
/// ignores case it is the file Stress opens as `A.2_gen.py`, so it is not a source to run;
/// where the volume respects case it is a separate file and runs. The test observes which
/// case applies from the directory itself, not from the operating system name.
#[test]
fn a_case_alias_of_a_stress_helper_is_excluded_only_where_it_is_the_same_file() {
    let temp = tempfile::tempdir().unwrap();
    let labels = ["A", "A.2"];
    let alias = temp.path().join("A.2_GEN.py");
    std::fs::write(&alias, "print(1)\n").unwrap();
    let name = SourceName::fixture(&labels, "A.2_GEN.py");
    assert_eq!(name.index(), "A");
    let helper = temp.path().join("A.2_gen.py");
    let ignores_case = helper.is_file();
    let check = workspace::check_source_file(temp.path(), labels, &name).unwrap();
    if ignores_case {
        assert_eq!(check, SourceFileCheck::StressHelper);
    } else {
        assert_eq!(check, SourceFileCheck::Runnable);
        // A distinct helper file next to it does not make the alias a helper.
        std::fs::write(&helper, "print(2)\n").unwrap();
        assert_eq!(
            workspace::check_source_file(temp.path(), labels, &name).unwrap(),
            SourceFileCheck::Runnable
        );
    }
    eprintln!("volume ignores case: {ignores_case}");
}

#[test]
fn an_entry_spelled_differently_is_not_the_requested_source() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("a.2.py"), "print(1)\n").unwrap();
    let name = SourceName::fixture(&["a", "A"], "A.2.py");
    // On a volume that ignores case `A.2.py` opens `a.2.py`; the listing decides.
    assert_eq!(
        workspace::check_source_file(temp.path(), ["a", "A"], &name).unwrap(),
        SourceFileCheck::Missing
    );
}

#[test]
fn user_input_runs_the_requested_source() {
    let temp = tempfile::tempdir().unwrap();
    let problems = contest(temp.path(), &["A"]);
    let config = python();
    std::fs::write(temp.path().join("A.py"), "print('primary', input())\n").unwrap();
    std::fs::write(temp.path().join("A.2.py"), "print('numbered', input())\n").unwrap();
    for (file, output) in [("A.2.py", "numbered stdin\n"), ("A.py", "primary stdin\n")] {
        let snapshot = Arc::new(UserInputRunSnapshot {
            problem_index: "A".into(),
            target: UserInputRunTarget::Draft(1),
            input: Arc::from("stdin\n"),
            source_revision: 1,
            start_gate: Default::default(),
        });
        let (outcome, messages) = execute(
            temp.path(),
            &problems,
            &config,
            request(
                &problems,
                SourceName::fixture(&["A"], file),
                RunKind::UserInput(snapshot),
            ),
        );
        assert!(matches!(outcome, AttemptOutcome::Completed), "{file}");
        let stdout = messages.iter().find_map(|message| match message {
            Message::UserInputRunEvent {
                event: UserInputRunEvent::Finished(result),
                ..
            } => Some(result.stdout.replace("\r\n", "\n")),
            _ => None,
        });
        assert_eq!(stdout.as_deref(), Some(output), "{file}");
    }
}

#[test]
fn stress_uses_the_requested_candidate_and_the_problem_helpers() {
    let temp = tempfile::tempdir().unwrap();
    let problems = contest(temp.path(), &["A"]);
    let config = python();
    std::fs::write(temp.path().join("A_gen.py"), "print(42)\n").unwrap();
    std::fs::write(temp.path().join("A_brute.py"), "print(input())\n").unwrap();
    std::fs::write(temp.path().join("A.py"), "print('wrong')\n").unwrap();
    std::fs::write(temp.path().join("A.2.py"), "print(input())\n").unwrap();
    let stress = RunKind::Stress {
        base_seed: 1,
        count: NonZeroU64::new(1),
    };

    let run = execute_traced(
        temp.path(),
        &problems,
        &config,
        request(
            &problems,
            SourceName::fixture(&["A"], "A.2.py"),
            stress.clone(),
        ),
    );
    assert!(matches!(run.outcome, AttemptOutcome::Completed), "{run}");
    assert!(
        run.messages.iter().any(|message| matches!(
            message,
            Message::StressEvent {
                event: StressEvent::Finished { cases: 1, .. },
                ..
            }
        )),
        "{run}"
    );

    let run = execute_traced(
        temp.path(),
        &problems,
        &config,
        request(
            &problems,
            SourceName::primary_fixture("A", Language::Python),
            stress,
        ),
    );
    assert!(matches!(run.outcome, AttemptOutcome::Completed), "{run}");
    let actual = run.messages.iter().find_map(|message| match message {
        Message::StressEvent {
            event: StressEvent::Failed { actual, .. },
            ..
        } => Some(actual.replace("\r\n", "\n")),
        _ => None,
    });
    assert_eq!(actual.as_deref(), Some("wrong\n"), "{run}");
}

/// Manual measurement of `check_source_file` for a Python alternate, the only part of a
/// save's recognition and a run's last check that grows with the Stress helpers. It times the
/// check alone: no compilation, execution, or notification debounce.
///
/// Each condition has `problems` labels with a primary `.cpp` each, `helpers` helper files
/// (both helpers of the first `helpers / 2` labels), and the candidate `P000.alt.py`.
#[test]
#[ignore = "manual measurement of the Stress helper alias check"]
fn measure_stress_helper_alias_check() {
    const WARM_UP: usize = 20;
    const SAMPLES: usize = 300;
    for (problems, helpers) in [(7, 0), (7, 14), (90, 18), (90, 180), (151, 302)] {
        let temp = tempfile::tempdir().unwrap();
        let labels: Vec<String> = (0..problems).map(|index| format!("P{index:03}")).collect();
        for label in &labels {
            std::fs::write(temp.path().join(format!("{label}.cpp")), "int main() {}\n").unwrap();
        }
        for label in labels.iter().take(helpers / 2) {
            std::fs::write(temp.path().join(format!("{label}_gen.py")), "print(1)\n").unwrap();
            std::fs::write(temp.path().join(format!("{label}_brute.py")), "print(1)\n").unwrap();
        }
        std::fs::write(temp.path().join("P000.alt.py"), "print(2)\n").unwrap();
        let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let name = SourceName::fixture(&label_refs, "P000.alt.py");
        let mut durations = Vec::with_capacity(SAMPLES);
        for round in 0..WARM_UP + SAMPLES {
            let started = std::time::Instant::now();
            let check =
                workspace::check_source_file(temp.path(), label_refs.iter().copied(), &name)
                    .unwrap();
            let elapsed = started.elapsed();
            assert_eq!(check, SourceFileCheck::Runnable);
            if round >= WARM_UP {
                durations.push(elapsed);
            }
        }
        durations.sort();
        let median = durations[SAMPLES / 2];
        let p95 = durations[SAMPLES * 95 / 100];
        eprintln!(
            "problems={problems:3} helpers={helpers:3} median={:8.3}ms p95={:8.3}ms",
            median.as_secs_f64() * 1000.0,
            p95.as_secs_f64() * 1000.0
        );
    }
}
