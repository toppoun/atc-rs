//! The debug build of a C++ source.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::ToolPaths;
use crate::config::RunnerConfig;
use crate::debugger::store::SessionDir;
use crate::debugger::types::{DebuggerError, NOT_COMPILED};
use crate::runner::{self, ExecutionOutcome};

/// The program in the session's `program` directory. The launch configurations of the editor
/// extension use the same name.
#[cfg(not(windows))]
pub(in crate::debugger) const PROGRAM: &str = "main";
/// The program in the session's `program` directory. The compiler is given the whole name, so that
/// it does not depend on the driver adding the extension.
#[cfg(windows)]
pub(in crate::debugger) const PROGRAM: &str = "main.exe";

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

/// Builds the source, whose content has the hash `source_sha256`, into the session. A failed or
/// cancelled build leaves files only in the session directory, which the caller removes. The
/// compiler runs in the contest directory and gets every path in the form for tools, which the
/// debug information keeps.
pub(super) fn build(
    runner: &RunnerConfig,
    tools: &ToolPaths,
    source_sha256: &str,
    directory: &SessionDir,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<Vec<String>, DebuggerError> {
    let failed = |message: String, output: String| DebuggerError::Build {
        message,
        output,
        source_sha256: source_sha256.into(),
    };
    let (flags, removed) = debug_flags(&runner.cpp_flags);
    let temp = directory.root.create_child(TEMP)?;
    let program = for_tools(directory.program.path())?.join(PROGRAM);
    let timeout = Duration::try_from_secs_f64(runner.compile_timeout_seconds)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;

    let result = runner::compile_cpp_with_temp_dir_in(
        &tools.source,
        &program,
        &runner.cpp_compiler,
        &flags,
        timeout,
        &for_tools(temp.path())?,
        is_cancelled,
        &tools.contest_directory,
    )
    .map_err(|error| match DebuggerError::from(error) {
        DebuggerError::Io { message, .. } => failed(
            format!(
                "the compiler {:?} could not be run: {message}",
                runner.cpp_compiler
            ),
            String::new(),
        ),
        error => error,
    })?;
    match result.outcome {
        ExecutionOutcome::Exited(status) if status.success() => {}
        ExecutionOutcome::Exited(_) => {
            return Err(failed(NOT_COMPILED.into(), result.stderr));
        }
        ExecutionOutcome::TimedOut => {
            return Err(failed(
                format!(
                    "compiling took longer than runner.compile_timeout_seconds ({})",
                    runner.compile_timeout_seconds
                ),
                result.stderr,
            ));
        }
    }
    if !program_has_debug_information(&program) {
        return Err(failed(
            "the compiler produced no debug information; check runner.cpp_flags".into(),
            result.stderr,
        ));
    }
    // Windows does not remove a directory that is open.
    drop(temp);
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
fn program_has_debug_information(program: &Path) -> bool {
    let symbols = program
        .with_extension("dSYM")
        .join("Contents/Resources/DWARF")
        .join(PROGRAM);
    let section = b"__debug_info";
    std::fs::read(symbols).is_ok_and(|contents| {
        contents
            .windows(section.len())
            .any(|window| window == section)
    })
}

/// On Windows the debug information is in the program itself, in the section `.debug_info`. Some
/// flags (for example from a response file) leave it out without an error.
#[cfg(windows)]
fn program_has_debug_information(program: &Path) -> bool {
    std::fs::read(program).is_ok_and(|image| has_debug_information(&image))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn program_has_debug_information(_program: &Path) -> bool {
    true
}

/// A directory of the session as the compiler is to get it.
#[cfg(windows)]
fn for_tools(directory: &Path) -> Result<PathBuf, DebuggerError> {
    use crate::debugger::platform::tool_path;

    tool_path::of_existing(directory)?.map_err(|unfit| {
        DebuggerError::Unsupported(format!(
            "the debugger cannot use its directory {}: {unfit}",
            directory.display()
        ))
    })
}

#[cfg(not(windows))]
fn for_tools(directory: &Path) -> Result<PathBuf, DebuggerError> {
    Ok(directory.to_path_buf())
}

/// Whether a PE image has a section `.debug_info` with content. MinGW keeps the long names of
/// sections in the string table of the COFF symbols, as `/<offset>` (PE/COFF specification 3.1).
#[cfg(any(windows, test))]
fn has_debug_information(image: &[u8]) -> bool {
    sections(image).is_some_and(|sections| {
        sections
            .iter()
            .any(|(name, size)| name == ".debug_info" && *size > 0)
    })
}

/// The names of the sections of a PE image, and how many bytes each has in the file.
#[cfg(any(windows, test))]
fn sections(image: &[u8]) -> Option<Vec<(String, u32)>> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(image.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(image.get(at..at + 4)?.try_into().ok()?));
    if image.get(..2)? != b"MZ" {
        return None;
    }
    let signature = usize::try_from(u32_at(0x3c)?).ok()?;
    if image.get(signature..signature.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let header = signature + 4;
    let count = usize::from(u16_at(header + 2)?);
    let symbols = usize::try_from(u32_at(header + 8)?).ok()?;
    let symbol_count = usize::try_from(u32_at(header + 12)?).ok()?;
    let strings = symbols.checked_add(symbol_count.checked_mul(18)?)?;
    let table = header + 20 + usize::from(u16_at(header + 16)?);
    let text = |bytes: &[u8]| {
        let end = bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(bytes.len());
        String::from_utf8(bytes[..end].to_vec()).ok()
    };
    (0..count)
        .map(|index| {
            let start = table.checked_add(index.checked_mul(40)?)?;
            let section = image.get(start..start.checked_add(40)?)?;
            let short = &section[..8];
            let name = match short.strip_prefix(b"/") {
                Some(offset) => {
                    let start = strings.checked_add(text(offset)?.parse().ok()?)?;
                    let rest = image.get(start..)?;
                    text(&rest[..rest.len().min(256)])?
                }
                None => text(short)?,
            };
            Some((name, u32::from_le_bytes(section[16..20].try_into().ok()?)))
        })
        .collect()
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

    /// A PE image with the sections `.text` and, by a long name, `name` of `size` bytes.
    fn image(name: &str, size: u32) -> Vec<u8> {
        let mut image = vec![0_u8; 0x40];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&0x40_u32.to_le_bytes());
        image.extend(b"PE\0\0");
        let header = image.len();
        image.resize(header + 20, 0);
        image[header + 2..header + 4].copy_from_slice(&2_u16.to_le_bytes());
        let table = header + 20;
        let strings = table + 2 * 40;
        image[header + 8..header + 12].copy_from_slice(&(strings as u32).to_le_bytes());
        let mut section = |short: &[u8], size: u32| {
            let mut entry = [0_u8; 40];
            entry[..short.len()].copy_from_slice(short);
            entry[16..20].copy_from_slice(&size.to_le_bytes());
            image.extend(entry);
        };
        section(b".text", 512);
        section(b"/4", size);
        // The string table starts with its own length, which offsets count.
        let mut table = (4 + name.len() as u32 + 1).to_le_bytes().to_vec();
        table.extend(name.as_bytes());
        table.push(0);
        image.extend(table);
        image
    }

    #[test]
    fn debug_information_is_found_by_the_long_name_of_its_section() {
        assert!(has_debug_information(&image(".debug_info", 4096)));
        assert_eq!(
            sections(&image(".debug_info", 4096)).unwrap(),
            [(".text".to_owned(), 512), (".debug_info".to_owned(), 4096)]
        );
        assert!(!has_debug_information(&image(".debug_info", 0)));
        assert!(!has_debug_information(&image(".debug_line", 4096)));
        let whole = image(".debug_info", 4096);
        for cut in [0, 2, 0x40, 0x44, 0x60, whole.len() - 20] {
            assert!(!has_debug_information(&whole[..cut]), "{cut}");
        }
        assert!(!has_debug_information(b"#!/bin/sh\n"));
    }

    /// The debug build on Windows with the compiler on `PATH`, in a contest whose path tools can use.
    #[cfg(windows)]
    mod build_on_windows {
        use super::super::*;
        use crate::debugger::prepare::tests::{contest_named, request};
        use crate::debugger::prepare::{materialize, resolve, sha256, tool_paths};
        use crate::debugger::store::Store;
        use crate::debugger::types::{SessionId, StartRequest};
        use std::fs;

        /// The build, and the session directory that it made, or `None` without a compiler.
        fn build(
            flags: &[&str],
        ) -> Option<(
            tempfile::TempDir,
            SessionDir,
            Result<Vec<String>, DebuggerError>,
        )> {
            build_while(flags, |_| {})
        }

        /// The same with `during`, which gets the source, again and again during the build.
        fn build_while(
            flags: &[&str],
            during: impl Fn(&Path),
        ) -> Option<(
            tempfile::TempDir,
            SessionDir,
            Result<Vec<String>, DebuggerError>,
        )> {
            let compiler = std::process::Command::new("g++").arg("--version").output();
            if !compiler.is_ok_and(|output| output.status.success()) {
                eprintln!("skipped: no C++ compiler");
                return None;
            }
            let temp = tempfile::tempdir().unwrap();
            let destination = contest_named(temp.path(), "abc 123");
            let store = Store::open_at(&temp.path().join("state"), &["atc", "debugger"]).unwrap();
            let directory =
                SessionDir::create(&store.sessions, &SessionId::random().unwrap()).unwrap();
            let mut request: StartRequest = request(&destination, "A.cpp", 1);
            request.runner.compile_timeout_seconds = 120.0;
            request
                .runner
                .cpp_flags
                .extend(flags.iter().copied().map(String::from));
            let resolved = resolve(&request).unwrap();
            let tools = tool_paths(&resolved).unwrap();
            let built = materialize(&request, &resolved, &tools, &directory, &|| {
                during(&resolved.source);
                false
            })
            .map(|prepared| prepared.notes);
            Some((temp, directory, built))
        }

        #[test]
        fn a_debug_build_makes_main_exe_with_its_debug_information() {
            let Some((_temp, directory, built)) = build(&["-s", "-flto"]) else {
                return;
            };
            let notes = built.unwrap();
            assert!(notes[0].contains("-s"), "{notes:?}");
            let image = fs::read(directory.program.file("main.exe")).unwrap();
            assert!(has_debug_information(&image));
            assert!(!directory.root.contains(TEMP).unwrap());
        }

        #[test]
        fn a_build_without_debug_information_is_an_error() {
            // atc does not look into response files, so only the result shows the problem.
            let flags = tempfile::tempdir().unwrap();
            let response = flags.path().join("flags.txt");
            fs::write(&response, "-Wl,-S\n").unwrap();
            let Some((_temp, directory, built)) = build(&[&format!("@{}", response.display())])
            else {
                return;
            };
            let error = built.unwrap_err();
            assert!(
                error.to_string().contains("no debug information"),
                "{error}"
            );
            assert!(directory.program.contains("main.exe").unwrap());
        }

        /// So that a front end can compare a later save with it.
        #[test]
        fn a_failed_build_tells_the_content_that_it_was_for() {
            let before = {
                let temp = tempfile::tempdir().unwrap();
                sha256(&contest_named(temp.path(), "abc 123").join("A.cpp")).unwrap()
            };
            type During = fn(&Path);
            let cases: [(&[&str], During, &str); 3] = [
                (&["-Dmain="], |_| {}, NOT_COMPILED),
                (
                    &[],
                    |source| fs::write(source, "int main() { return 1; }\n").unwrap(),
                    "the source changed while it was compiled; run the command again",
                ),
                // Either the compiler does not find it, or the look after it.
                (&[], |source| drop(fs::remove_file(source)), ""),
            ];
            for (flags, during, expected) in cases {
                let Some((_temp, _, built)) = build_while(flags, during) else {
                    return;
                };
                let error = built.unwrap_err();
                let DebuggerError::Build {
                    message,
                    source_sha256,
                    ..
                } = &error
                else {
                    panic!("{error}");
                };
                assert!(message.starts_with(expected), "{error}");
                assert_eq!(**source_sha256, *before, "{error}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    mod build {
        use super::super::*;
        use crate::debugger::prepare::tests::{contest, request};
        use crate::debugger::prepare::{materialize, resolve, tool_paths};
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
                let tools = tool_paths(&resolved).unwrap();
                materialize(request, &resolved, &tools, &self.directory, is_cancelled)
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
            assert!(
                matches!(&error, DebuggerError::Build { output, source_sha256, .. }
                if output.contains("A.cpp") && source_sha256.len() == 64)
            );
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
