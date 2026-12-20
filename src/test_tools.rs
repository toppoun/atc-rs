//! The external tools of the tests: which Python and which C++ compiler they use, and the first
//! use of each.
//!
//! The first start of a tool on a fresh machine can take many times longer than a later one. On
//! Windows CI it went over 10 seconds, and the time limit of the run under test then reported a
//! timeout (docs/internal/windows-ci-instability-investigation.md). The first test that asks for
//! a tool therefore uses it for real, once per test process and outside every limit under test.
//! Other tests that ask for it wait for that use. The limits of the tests stay as they are.

use std::io;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::config::RunnerConfig;
use crate::runner::{self, ExecutionOutcome, ExecutionResult};

/// Bounds everything that the preparation of one tool runs. A tool that takes longer is broken.
const FIRST_USE_LIMIT: Duration = Duration::from_secs(120);
/// A program that was ended, or a virus scanner, can hold a file for a moment longer.
const REMOVAL_LIMIT: Duration = Duration::from_secs(10);

/// Imports the modules that the test programs use.
const PYTHON_PROGRAM: &str = "import os, pathlib, subprocess, sys, time\n\
    sys.stdout.buffer.write(sys.stdin.buffer.read())\n";

/// Reads the standard headers of `assets/debug.hpp` and of the test programs.
const CPP_PROGRAM: &str = "#include <array>\n#include <concepts>\n#include <cstddef>\n\
    #include <cstdio>\n#include <exception>\n#include <iomanip>\n#include <iostream>\n\
    #include <limits>\n#include <locale>\n#include <mutex>\n#include <queue>\n\
    #include <ranges>\n#include <sstream>\n#include <stack>\n#include <string>\n\
    #include <string_view>\n#include <thread>\n#include <tuple>\n#include <type_traits>\n\
    #include <utility>\n#include <vector>\n\
    #if __has_include(<syncstream>)\n#include <syncstream>\n#endif\n\
    int main() { std::cout << std::cin.rdbuf(); }\n";

/// The Python interpreter of the tests. Fails the test without a working one.
pub(crate) fn python() -> &'static str {
    static PYTHON: Tool = Tool::new(&["python3", "python"], FIRST_USE_LIMIT, run_python);
    match PYTHON.prepared() {
        Ok(name) => name,
        Err(Unusable::NotInstalled(reason) | Unusable::Failed(reason)) => {
            panic!("the tests require Python: {reason}")
        }
    }
}

/// The C++ compiler of the tests, or `None` where none is installed. A compiler that is
/// installed but does not work fails the test: skipping would hide it.
pub(crate) fn cpp_compiler() -> Option<&'static str> {
    static COMPILER: Tool = Tool::new(&["g++", "clang++"], FIRST_USE_LIMIT, build_and_run_cpp);
    match COMPILER.prepared() {
        Ok(name) => Some(name),
        Err(Unusable::NotInstalled(_)) => None,
        Err(Unusable::Failed(reason)) => panic!("the C++ compiler does not work: {reason}"),
    }
}

/// Uses the tool `name` for real in the given directory, until the deadline.
type FirstUse = fn(name: &str, deadline: Instant, directory: &Path) -> Result<(), String>;

struct Tool {
    /// In the order of preference.
    names: &'static [&'static str],
    limit: Duration,
    first_use: FirstUse,
    prepared: OnceLock<Result<&'static str, Unusable>>,
}

#[derive(Debug)]
enum Unusable {
    /// No program of any of the names was found.
    NotInstalled(String),
    Failed(String),
}

impl Tool {
    const fn new(names: &'static [&'static str], limit: Duration, first_use: FirstUse) -> Self {
        Self {
            names,
            limit,
            first_use,
            prepared: OnceLock::new(),
        }
    }

    /// Both outcomes are kept, so a failure is neither repeated nor does it leave the tests
    /// waiting that asked meanwhile.
    fn prepared(&self) -> &Result<&'static str, Unusable> {
        self.prepared.get_or_init(|| self.prepare())
    }

    fn prepare(&self) -> Result<&'static str, Unusable> {
        let deadline = Instant::now() + self.limit;
        let temp = tempfile::Builder::new()
            .prefix("atc-test-tool-")
            .tempdir()
            .map_err(|error| Unusable::Failed(format!("no temporary directory: {error}")))?;
        let prepared = self.find(deadline, temp.path()).and_then(|name| {
            // The tests use this name, so another one does not stand in for its failure.
            (self.first_use)(name, deadline, temp.path())
                .map(|()| name)
                .map_err(|reason| Unusable::Failed(format!("the first use of {name}: {reason}")))
        });
        if let Err(error) = remove_directory(temp.path()) {
            let left = format!("{} was not removed: {error}", temp.path().display());
            match prepared {
                // The tool works. What is left is reported, but is no reason to fail the tests.
                Ok(_) => eprintln!("{left}"),
                Err(Unusable::NotInstalled(reason) | Unusable::Failed(reason)) => {
                    return Err(Unusable::Failed(format!("{reason}; {left}")));
                }
            }
        }
        prepared
    }

    /// The first name whose `--version` succeeds. Windows can have a `python3` that only
    /// advertises the store and fails, so a name that fails gives way to the next one.
    fn find(&self, deadline: Instant, directory: &Path) -> Result<&'static str, Unusable> {
        let mut reasons = Vec::new();
        let mut installed = false;
        for name in self.names {
            let version = runner::execute_in(
                Path::new(name),
                &["--version".into()],
                "",
                remaining(deadline),
                directory,
            );
            installed |= !matches!(&version, Err(error) if error.kind() == io::ErrorKind::NotFound);
            match finished(version) {
                Ok(_) => return Ok(name),
                Err(reason) => reasons.push(format!("{name} --version: {reason}")),
            }
        }
        let reasons = reasons.join("; ");
        Err(if installed {
            Unusable::Failed(reasons)
        } else {
            Unusable::NotInstalled(reasons)
        })
    }
}

/// As the tests do it: a source file, run in its directory with standard input.
fn run_python(name: &str, deadline: Instant, directory: &Path) -> Result<(), String> {
    let source = directory.join("first_use.py");
    std::fs::write(&source, PYTHON_PROGRAM).map_err(|error| error.to_string())?;
    echoes(runner::execute_python_in(
        &source,
        "ready\n",
        name,
        remaining(deadline),
        directory,
    ))
}

/// Compiles and links with the default flags, then runs the program: it loads the runtime
/// libraries of the compiler, and a test leaves its program only two seconds by default.
fn build_and_run_cpp(name: &str, deadline: Instant, directory: &Path) -> Result<(), String> {
    let source = directory.join("first_use.cpp");
    let program = directory.join(format!("first_use{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&source, CPP_PROGRAM).map_err(|error| error.to_string())?;
    // The intermediate files go to the same directory: a compiler that is ended leaves them.
    finished(runner::compile_cpp_with_temp_dir_in(
        &source,
        &program,
        name,
        &RunnerConfig::default().cpp_flags,
        remaining(deadline),
        directory,
        &|| false,
        directory,
    ))
    .map_err(|reason| format!("compile: {reason}"))?;
    echoes(runner::execute_in(
        &program,
        &[],
        "ready\n",
        remaining(deadline),
        directory,
    ))
    .map_err(|reason| format!("run: {reason}"))
}

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// The result of a program that ended by itself and succeeded. The runner ends a program that
/// is past its limit together with its descendants, and waits for them.
fn finished(result: io::Result<ExecutionResult>) -> Result<ExecutionResult, String> {
    let result = result.map_err(|error| format!("not started: {error}"))?;
    let outcome = match result.outcome {
        ExecutionOutcome::Exited(status) if status.success() => return Ok(result),
        ExecutionOutcome::Exited(status) => format!("{status}"),
        ExecutionOutcome::TimedOut => {
            format!("did not finish in time, ended after {:?}", result.elapsed)
        }
    };
    Err(format!(
        "{outcome}, stdout {:?}, stderr {:?}",
        result.stdout, result.stderr
    ))
}

fn echoes(result: io::Result<ExecutionResult>) -> Result<(), String> {
    let result = finished(result)?;
    if result.stdout.trim_end() == "ready" {
        Ok(())
    } else {
        Err(format!("unexpected stdout {:?}", result.stdout))
    }
}

fn remove_directory(directory: &Path) -> io::Result<()> {
    let deadline = Instant::now() + REMOVAL_LIMIT;
    loop {
        match std::fs::remove_dir_all(directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn reason(tool: &Tool) -> &str {
        match tool.prepared() {
            Err(Unusable::Failed(reason)) => reason,
            other => panic!("expected a failed preparation, got {other:?}"),
        }
    }

    /// This test program is an installed program that does not know `--version`.
    fn names_after_a_broken_one(next: &[&'static str]) -> &'static [&'static str] {
        let broken = std::env::current_exe().unwrap();
        let mut names = vec![&*String::leak(broken.to_str().unwrap().to_owned())];
        names.extend(next);
        Vec::leak(names)
    }

    #[test]
    fn a_tool_that_is_not_installed_is_told_from_one_that_fails() {
        fn unexpected(name: &str, _: Instant, _: &Path) -> Result<(), String> {
            panic!("{name} was used")
        }
        let missing = &["atc-test-no-such-tool", "atc-test-no-such-tool-2"];
        let tool = Tool::new(missing, LONG, unexpected);
        assert!(
            matches!(tool.prepared(), Err(Unusable::NotInstalled(reason))
                if missing.iter().all(|name| reason.contains(name))),
            "{:?}",
            tool.prepared()
        );

        let names = names_after_a_broken_one(&["atc-test-no-such-tool"]);
        let tool = Tool::new(names, LONG, unexpected);
        let reason = reason(&tool);
        assert!(reason.contains("version"), "{reason}");
        assert!(reason.contains("atc-test-no-such-tool"), "{reason}");
    }

    #[test]
    fn the_first_name_that_answers_is_used_and_its_failure_is_not_covered_by_another() {
        static USED: Mutex<Vec<String>> = Mutex::new(Vec::new());
        fn refuse(name: &str, _: Instant, _: &Path) -> Result<(), String> {
            USED.lock().unwrap().push(name.to_owned());
            Err("refused".into())
        }
        let python = python();
        let tool = Tool::new(names_after_a_broken_one(&[python, python]), LONG, refuse);
        let reason = reason(&tool);
        assert!(
            reason.contains(python) && reason.contains("refused"),
            "{reason}"
        );
        assert_eq!(*USED.lock().unwrap(), [python]);
    }

    #[test]
    fn every_test_that_waits_gets_the_one_failure_with_its_reason() {
        static USES: AtomicUsize = AtomicUsize::new(0);
        fn fail_late(name: &str, deadline: Instant, directory: &Path) -> Result<(), String> {
            USES.fetch_add(1, Ordering::SeqCst);
            let source = directory.join("fail.py");
            std::fs::write(&source, "import sys\nsys.exit('broken on purpose')\n").unwrap();
            echoes(runner::execute_python_in(
                &source,
                "",
                name,
                remaining(deadline),
                directory,
            ))
        }
        // Its first use is not charged to the limit of this tool.
        python();
        let tool = Tool::new(&["python3", "python"], LONG, fail_late);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let reason = reason(&tool);
                    assert!(reason.contains("broken on purpose"), "{reason}");
                });
            }
        });
        assert_eq!(USES.load(Ordering::SeqCst), 1);
    }

    /// The descendant starts in the directory and inherits the output pipes, so the return and
    /// the removed directory show that it has ended too.
    #[test]
    fn a_first_use_past_its_limit_ends_with_its_processes_and_files() {
        static DIRECTORY: Mutex<Option<PathBuf>> = Mutex::new(None);
        fn hang(name: &str, deadline: Instant, directory: &Path) -> Result<(), String> {
            *DIRECTORY.lock().unwrap() = Some(directory.to_owned());
            let source = directory.join("hang.py");
            std::fs::write(
                &source,
                "import subprocess, sys, time\n\
                 open('held', 'w').write('x')\n\
                 subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n\
                 time.sleep(60)\n",
            )
            .unwrap();
            echoes(runner::execute_python_in(
                &source,
                "",
                name,
                remaining(deadline),
                directory,
            ))
        }
        // Warm, so that the program is likely to start its descendant before it is ended.
        python();
        let started = Instant::now();
        let tool = Tool::new(&["python3", "python"], Duration::from_secs(2), hang);
        let reason = reason(&tool);
        assert!(reason.contains("did not finish in time"), "{reason}");
        assert!(!reason.contains("was not removed"), "{reason}");
        assert!(started.elapsed() < LONG / 2, "{:?}", started.elapsed());
        // Unset only if two seconds were not enough for `--version`.
        if let Some(directory) = DIRECTORY.lock().unwrap().take() {
            assert!(!directory.exists(), "{} was left", directory.display());
        }
    }
}
