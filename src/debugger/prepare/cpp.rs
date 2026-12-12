//! The debug build of a C++ source.

use std::io;
use std::path::Path;
use std::time::Duration;

use super::Resolved;
use crate::config::RunnerConfig;
use crate::debugger::store::SessionDir;
use crate::debugger::types::DebuggerError;
use crate::runner::{self, ExecutionOutcome};

/// The program in the session's `program` directory. The editor extension's `lldb-dap`
/// configuration uses the same name.
const PROGRAM: &str = "main";

const TEMP: &str = "tmp";

/// Added after the user's flags, so that they win over any `-O`, `-g`, or `-flto` in them.
const DEBUG_FLAGS: [&str; 3] = ["-g", "-O0", "-fno-lto"];

/// The user's flags for a debug build, and the ones that were left out.
///
/// Later flags override the optimization level, the amount of debug information, and link
/// time optimization. Two kinds of flags cannot be overridden and would make breakpoints
/// useless: those that strip debug information while linking, and those that rewrite source
/// paths in it.
fn debug_flags(flags: &[String]) -> (Vec<String>, Vec<String>) {
    let strips = |option: &str| matches!(option, "-s" | "-S");
    let rewrites_paths = |flag: &str| {
        ["-fdebug-prefix-map=", "-ffile-prefix-map="]
            .iter()
            .any(|prefix| flag.starts_with(prefix))
    };
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    let mut flags = flags.iter().peekable();
    while let Some(flag) = flags.next() {
        if flag == "-Xlinker" && flags.peek().is_some_and(|option| strips(option)) {
            removed.push(format!("-Xlinker {}", flags.next().expect("peeked")));
        } else if flag == "-s" || rewrites_paths(flag) {
            removed.push(flag.clone());
        } else if let Some(options) = flag.strip_prefix("-Wl,")
            && options.split(',').any(strips)
        {
            let rest = options
                .split(',')
                .filter(|option| !strips(option))
                .collect::<Vec<_>>();
            if !rest.is_empty() {
                kept.push(format!("-Wl,{}", rest.join(",")));
            }
            removed.push(flag.clone());
        } else {
            kept.push(flag.clone());
        }
    }
    kept.extend(DEBUG_FLAGS.map(String::from));
    (kept, removed)
}

/// Builds the source into the session. A failed or cancelled build leaves files only in the
/// session directory, which the caller removes.
pub(super) fn build(
    runner: &RunnerConfig,
    resolved: &Resolved,
    directory: &SessionDir,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<Vec<String>, DebuggerError> {
    let failed = |message: String, output: String| Err(DebuggerError::Build { message, output });
    let (flags, removed) = debug_flags(&runner.cpp_flags);
    let temp = directory.root.create_child(TEMP)?;
    let program = directory.program.file(PROGRAM);
    let timeout = Duration::try_from_secs_f64(runner.compile_timeout_seconds)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;

    let result = runner::compile_cpp_with_temp_dir_in(
        &resolved.source,
        &program,
        &runner.cpp_compiler,
        &flags,
        timeout,
        temp.path(),
        is_cancelled,
        &resolved.contest_directory,
    )
    .map_err(|error| match DebuggerError::from(error) {
        DebuggerError::Io(error) => DebuggerError::Build {
            message: format!(
                "the compiler {:?} could not be run: {error}",
                runner.cpp_compiler
            ),
            output: String::new(),
        },
        error => error,
    })?;
    match result.outcome {
        ExecutionOutcome::Exited(status) if status.success() => {}
        ExecutionOutcome::Exited(_) => {
            return failed("the source could not be compiled".into(), result.stderr);
        }
        ExecutionOutcome::TimedOut => {
            return failed(
                format!(
                    "compiling took longer than runner.compile_timeout_seconds ({})",
                    runner.compile_timeout_seconds
                ),
                result.stderr,
            );
        }
    }
    check_debug_information(&program, &result.stderr)?;
    directory.root.remove_child(TEMP)?;

    let mut notes = Vec::new();
    if !removed.is_empty() {
        notes.push(format!(
            "left out of the debug build because they prevent breakpoints: {}",
            removed.join(" ")
        ));
    }
    if !result.stderr.trim().is_empty() {
        notes.push(result.stderr.trim_end().to_owned());
    }
    Ok(notes)
}

/// On macOS the compiler driver collects the debug information in `main.dSYM`. Some flags
/// (for example from a response file) leave it empty without an error.
#[cfg(target_os = "macos")]
fn check_debug_information(program: &Path, output: &str) -> Result<(), DebuggerError> {
    let symbols = program
        .with_extension("dSYM")
        .join("Contents/Resources/DWARF")
        .join(PROGRAM);
    let section = b"__debug_info";
    let found = std::fs::read(symbols).is_ok_and(|contents| {
        contents
            .windows(section.len())
            .any(|window| window == section)
    });
    if found {
        return Ok(());
    }
    Err(DebuggerError::Build {
        message: "the compiler produced no debug information; check runner.cpp_flags".into(),
        output: output.to_owned(),
    })
}

#[cfg(not(target_os = "macos"))]
fn check_debug_information(_program: &Path, _output: &str) -> Result<(), DebuggerError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(flags: &[&str]) -> Vec<String> {
        flags.iter().copied().map(String::from).collect()
    }

    #[test]
    fn user_flags_come_first_and_debug_flags_win() {
        let user = strings(&[
            "-std=c++23",
            "-O2",
            "-g0",
            "-flto",
            "-Wall",
            "-I/opt/acl",
            "-DLOCAL",
            "-D_GLIBCXX_DEBUG",
            "-Wl,-dead_strip",
        ]);
        let (flags, removed) = debug_flags(&user);
        assert_eq!(flags[..user.len()], user[..]);
        assert_eq!(flags[user.len()..], ["-g", "-O0", "-fno-lto"]);
        assert!(removed.is_empty());
    }

    #[test]
    fn nothing_is_defined_for_the_user() {
        let (flags, _) = debug_flags(&RunnerConfig::default().cpp_flags);
        assert!(flags.iter().all(|flag| !flag.starts_with("-D")));
    }

    #[test]
    fn only_flags_that_cannot_be_overridden_are_left_out() {
        let (flags, removed) = debug_flags(&strings(&[
            "-s",
            "-Xlinker",
            "-S",
            "-Wl,-dead_strip,-s,-x",
            "-Wl,-S",
            "-ffile-prefix-map=/a=/b",
            "-fdebug-prefix-map=/a=/b",
            "-std=c++20",
            "-Xlinker",
            "-x",
        ]));
        assert_eq!(
            flags,
            [
                "-Wl,-dead_strip,-x",
                "-std=c++20",
                "-Xlinker",
                "-x",
                "-g",
                "-O0",
                "-fno-lto"
            ]
        );
        assert_eq!(removed.len(), 6);
    }

    #[cfg(target_os = "macos")]
    mod build {
        use super::super::*;
        use crate::debugger::prepare::tests::{contest, request};
        use crate::debugger::prepare::{materialize, resolve};
        use crate::debugger::store::Store;
        use crate::debugger::types::{SessionId, StartRequest};
        use std::fs;
        use std::path::PathBuf;

        struct Fixture {
            temp: tempfile::TempDir,
            destination: PathBuf,
            directory: SessionDir,
        }

        impl Fixture {
            fn new() -> Option<Self> {
                // As elsewhere, tests that need a compiler are skipped without one.
                let compiler = std::process::Command::new("g++").arg("--version").output();
                if !compiler.is_ok_and(|output| output.status.success()) {
                    eprintln!("skipped: no C++ compiler");
                    return None;
                }
                let temp = tempfile::tempdir().unwrap();
                let destination = contest(temp.path());
                let state = temp.path().join("state 状態");
                let store = Store::open_at(&state, &["atc", "debugger"]).unwrap();
                Some(Self {
                    destination,
                    directory: SessionDir::create(&store.sessions, &SessionId::random().unwrap())
                        .unwrap(),
                    temp,
                })
            }

            fn request(&self, flags: &[&str]) -> StartRequest {
                let mut request = request(&self.destination, "A.cpp", 1);
                request.runner.compile_timeout_seconds = 60.0;
                request
                    .runner
                    .cpp_flags
                    .extend(flags.iter().copied().map(String::from));
                request
            }

            fn build(
                &self,
                request: &StartRequest,
                is_cancelled: &dyn Fn() -> bool,
            ) -> Result<Vec<String>, DebuggerError> {
                let resolved = resolve(request).unwrap();
                materialize(request, &resolved, &self.directory, is_cancelled)
                    .map(|prepared| prepared.notes)
            }

            fn program(&self) -> PathBuf {
                self.directory.program.file(PROGRAM)
            }
        }

        #[test]
        fn a_debug_build_stays_in_the_session_and_keeps_its_debug_information() {
            let Some(fixture) = Fixture::new() else {
                return;
            };
            let before = fs::read_dir(&fixture.destination).unwrap().count();
            let request = fixture.request(&["-s", "-flto"]);
            let notes = fixture.build(&request, &|| false).unwrap();
            assert!(notes[0].contains("-s"), "{notes:?}");
            assert!(fixture.program().is_file());
            assert_eq!(fs::read_dir(&fixture.destination).unwrap().count(), before);
            assert!(!fixture.directory.root.contains(TEMP).unwrap());
            assert_eq!(
                fs::read(fixture.directory.root.file(SessionDir::INPUT)).unwrap(),
                b"1 2\r\n"
            );
        }

        #[test]
        fn a_build_without_debug_information_is_an_error() {
            let Some(fixture) = Fixture::new() else {
                return;
            };
            // atc does not look into response files, so only the result shows the problem.
            let response = fixture.temp.path().join("flags.txt");
            fs::write(&response, "-Wl,-S\n").unwrap();
            let request = fixture.request(&[&format!("@{}", response.display())]);
            let error = fixture.build(&request, &|| false).unwrap_err();
            assert!(
                error.to_string().contains("no debug information"),
                "{error}"
            );
        }

        #[test]
        fn compile_errors_and_missing_compilers_are_reported() {
            let Some(fixture) = Fixture::new() else {
                return;
            };
            fs::write(fixture.destination.join("A.cpp"), "int main() { x; }\n").unwrap();
            let error = fixture.build(&fixture.request(&[]), &|| false).unwrap_err();
            assert!(matches!(&error, DebuggerError::Build { output, .. }
                if output.contains("A.cpp")));
            assert!(!fixture.program().exists());

            let Some(fixture) = Fixture::new() else {
                return;
            };
            let mut request = fixture.request(&[]);
            request.runner.cpp_compiler = "atc-no-such-compiler".into();
            let error = fixture.build(&request, &|| false).unwrap_err();
            assert!(error.to_string().contains("could not be run"), "{error}");
        }

        #[test]
        fn a_source_that_changes_during_the_build_is_an_error() {
            let Some(fixture) = Fixture::new() else {
                return;
            };
            let compiler = fixture.temp.path().join("changing compiler");
            fs::write(&compiler, "#!/bin/sh\necho >> A.cpp\nexec g++ \"$@\"\n").unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
            fs::set_permissions(&compiler, mode).unwrap();
            let mut request = fixture.request(&[]);
            request.runner.cpp_compiler = compiler.to_str().unwrap().into();
            let error = fixture.build(&request, &|| false).unwrap_err();
            assert!(error.to_string().contains("changed while it was compiled"));
        }

        #[test]
        fn a_cancelled_build_leaves_no_process_and_nothing_outside_the_session() {
            let Some(fixture) = Fixture::new() else {
                return;
            };
            // Never finishes by itself; its name finds exactly this process again.
            let compiler = fixture.temp.path().join("slow compiler");
            fs::write(
                &compiler,
                "#!/bin/sh\n: > \"$TMPDIR/partial.o\"\nsleep 600\n",
            )
            .unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
            fs::set_permissions(&compiler, mode).unwrap();
            let mut request = fixture.request(&[]);
            request.runner.cpp_compiler = compiler.to_str().unwrap().into();
            let partial = fixture.directory.root.file(TEMP).join("partial.o");

            let error = fixture.build(&request, &|| partial.exists()).unwrap_err();
            assert!(matches!(error, DebuggerError::Cancelled), "{error:?}");
            let processes = std::process::Command::new("/bin/ps")
                .args(["-axww", "-o", "command="])
                .output()
                .unwrap();
            assert!(
                !String::from_utf8_lossy(&processes.stdout).contains(compiler.to_str().unwrap())
            );
            assert!(!fixture.program().exists());
        }
    }
}
