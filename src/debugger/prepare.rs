//! Turns a request into the files of a session: the input and what the adapter launches.
//!
//! The target and the input are handled the same way for every language. Whatever a
//! language needs before its program can be debugged (a build, or nothing at all) is
//! behind [`program`].

use aws_lc_rs::digest;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::store::SessionDir;
use super::types::{DebugCase, DebugTarget, DebuggerError, SourceContent, StartRequest};
use crate::language::Language;
use crate::source_name::parse_source_name;
use crate::workspace::{self, ContestTaskSnapshot, SourceFileCheck};

mod cpp;

#[cfg(windows)]
pub(super) use cpp::PROGRAM;

/// A checked request. Reading it again later gives the same input and expected output.
#[derive(Debug)]
pub(super) struct Resolved {
    /// The contest directory without links, and the source in it. Debug information and the
    /// editor have to name the source by the same path.
    pub(super) contest_directory: PathBuf,
    pub(super) source: PathBuf,
    input: String,
    expected: String,
    metadata: ContestTaskSnapshot,
}

impl Resolved {
    /// Fails if the contest's metadata is no longer what the input was read under.
    pub(super) fn revalidate(&self) -> io::Result<()> {
        self.metadata.revalidate(&self.contest_directory)
    }

    /// What the session debugs, with the source that its program was built from.
    pub(super) fn case(&self, source_sha256: String) -> DebugCase {
        DebugCase {
            input: self.input.clone(),
            expected: self.expected.clone(),
            source: self.source.clone(),
            source_sha256,
        }
    }
}

/// Checks the source and reads the sample. Creates nothing.
pub(super) fn resolve(request: &StartRequest) -> Result<Resolved, DebuggerError> {
    let target = &request.target;
    let contest_directory = fs::canonicalize(&target.contest_directory)?;
    let source = check_source(target, &contest_directory)?;
    let (samples, metadata) =
        workspace::load_test_samples(&contest_directory, &target.contest_id, &target.problem)?;
    let count = samples.len();
    let sample = samples
        .into_iter()
        .nth(request.sample.get() - 1)
        .ok_or_else(|| {
            DebuggerError::Target(match count {
                0 => format!("problem {} has no samples", target.problem.index),
                _ => format!(
                    "problem {} has no sample {} (samples: 1 to {count})",
                    target.problem.index, request.sample
                ),
            })
        })?;
    Ok(Resolved {
        contest_directory,
        source,
        input: sample.input,
        expected: sample.output,
        metadata,
    })
}

/// How the compiler, the debugger, the debug information, and the editor name the contest
/// directory and the source (DBG1_WINDOWS_SPEC.md 7.1). Identities are still checked with the
/// canonical paths of [`Resolved`]. On macOS both are the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ToolPaths {
    pub(super) contest_directory: PathBuf,
    pub(super) source: PathBuf,
}

/// The paths of `resolved` for tools. On Windows, one that a tool cannot use is refused here, and
/// the caller makes nothing before this succeeded.
pub(super) fn tool_paths(resolved: &Resolved) -> Result<ToolPaths, DebuggerError> {
    #[cfg(windows)]
    {
        use super::platform::tool_path;

        let refused = |what: &str, path: &Path, unfit: &dyn std::fmt::Display| {
            DebuggerError::Target(format!(
                "the debugger cannot use {what} {}: {unfit}\nTo debug it, move the contest to a \
                 directory whose path is short and has only ASCII characters. Every other atc \
                 command works where it is.",
                tool_path::shown(path)
            ))
        };
        let contest_directory =
            tool_path::tool_path(&resolved.contest_directory).map_err(|unfit| {
                refused("the contest directory", &resolved.contest_directory, &unfit)
            })?;
        let source = match tool_path::of_existing(&resolved.source)? {
            Ok(source) if source.parent() == Some(contest_directory.as_path()) => source,
            Ok(_) => {
                let unfit = "it is not where the contest directory says";
                return Err(refused("the source", &resolved.source, &unfit));
            }
            Err(unfit) => return Err(refused("the source", &resolved.source, &unfit)),
        };
        Ok(ToolPaths {
            contest_directory,
            source,
        })
    }
    #[cfg(not(windows))]
    Ok(ToolPaths {
        contest_directory: resolved.contest_directory.clone(),
        source: resolved.source.clone(),
    })
}

/// The requested source and no other: the name must still mean the same problem, language,
/// and variant, and the file must be one that `atc` runs.
fn check_source(target: &DebugTarget, directory: &Path) -> Result<PathBuf, DebuggerError> {
    let labels = || target.labels.iter().map(String::as_str);
    let name = target.source.file_name();
    if target.source.index() != target.problem.index
        || parse_source_name(labels(), OsStr::new(name)).as_ref() != Some(&target.source)
    {
        return Err(DebuggerError::Target(format!(
            "{name} is not a source of problem {}",
            target.problem.index
        )));
    }
    let path = directory.join(name);
    match workspace::check_source_file(directory, labels(), &target.source)? {
        SourceFileCheck::Runnable => Ok(path),
        SourceFileCheck::Missing => Err(DebuggerError::Target(format!(
            "source file not found: {}",
            path.display()
        ))),
        SourceFileCheck::StressHelper => Err(DebuggerError::Target(format!(
            "source file is a Stress helper: {}",
            path.display()
        ))),
    }
}

/// What [`materialize`] made.
#[derive(Debug)]
pub(super) struct Prepared {
    /// For the user.
    pub(super) notes: Vec<String>,
    /// Of the source that the program was made from. See [`check_unchanged`].
    pub(super) source_sha256: String,
}

/// Writes the input and prepares the program. Tools get the paths of `tools`.
pub(super) fn materialize(
    request: &StartRequest,
    resolved: &Resolved,
    tools: &ToolPaths,
    directory: &SessionDir,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<Prepared, DebuggerError> {
    directory
        .root
        .create_file(SessionDir::INPUT, resolved.input.as_bytes())?;
    check_source(&request.target, &resolved.contest_directory)?;
    let source_sha256 = sha256(&resolved.source)?;
    let notes = program(request, tools, &source_sha256, directory, is_cancelled)?;
    let failed = match sha256(&resolved.source) {
        Ok(found) if found == source_sha256 => {
            return Ok(Prepared {
                notes,
                source_sha256,
            });
        }
        Ok(_) => "the source changed while it was compiled; run the command again".into(),
        Err(error) => DebuggerError::from(error).to_string(),
    };
    Err(DebuggerError::Build {
        message: failed,
        output: String::new(),
        source_sha256: source_sha256.into(),
    })
}

/// Fails with the reason if the source is not the one that the program was made from. The
/// editor would show other lines than the program has.
///
/// Only this file and only its content now are compared. Changed headers, and a source that
/// was changed and changed back during the build, are not noticed.
pub(super) fn check_unchanged(source: &Path, expected: &str) -> Result<(), String> {
    let name = source.file_name().unwrap_or_default().display();
    match sha256(source) {
        Ok(found) if found == expected => Ok(()),
        Ok(_) => Err(format!(
            "{name} was changed after it was built; start the debugger again"
        )),
        Err(error) => Err(format!("{name} cannot be read: {error}")),
    }
}

/// What [`check_unchanged`] looks at, for a front end that asks at any time.
pub(super) fn content(source: &Path) -> SourceContent {
    match sha256(source) {
        Ok(found) => SourceContent::Sha256(found),
        Err(error) if error.kind() == io::ErrorKind::NotFound => SourceContent::Missing,
        Err(error) => SourceContent::Unreadable(error.to_string()),
    }
}

/// How much of a source is read at once.
const CHUNK: usize = 64 * 1024;

fn sha256(source: &Path) -> io::Result<String> {
    // The name can have come to mean something that cannot be read to its end.
    if !fs::metadata(source)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut file = fs::File::open(source)?;
    let mut context = digest::Context::new(&digest::SHA256);
    let mut chunk = vec![0; CHUNK];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(length) => context.update(&chunk[..length]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let hash = context.finish();
    let mut text = String::with_capacity(2 * hash.as_ref().len());
    for byte in hash.as_ref() {
        write!(text, "{byte:02x}").expect("a string can be written to");
    }
    Ok(text)
}

fn program(
    request: &StartRequest,
    tools: &ToolPaths,
    source_sha256: &str,
    directory: &SessionDir,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<Vec<String>, DebuggerError> {
    match request.target.source.language() {
        Language::Cpp => cpp::build(
            &request.runner,
            tools,
            source_sha256,
            directory,
            is_cancelled,
        ),
        // `adapter::select` already refused the request.
        Language::Python => Err(DebuggerError::Unsupported(
            "Python sources cannot be debugged yet".into(),
        )),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::config::RunnerConfig;
    use crate::debugger::store::Store;
    use crate::debugger::types::SessionId;
    use crate::model::{Contest, Problem, Sample};
    use crate::source_name::SourceName;
    use std::num::NonZeroUsize;

    pub(in crate::debugger) const PROGRAM: &str = "int main() { return 0; }\n";

    /// A contest with problem A (two samples) and problem B (no samples).
    pub(in crate::debugger) fn contest(root: &Path) -> PathBuf {
        contest_named(root, "abc 日本語")
    }

    /// The same in the directory `name`.
    pub(in crate::debugger) fn contest_named(root: &Path, name: &str) -> PathBuf {
        let destination = root.join(name);
        fs::create_dir_all(destination.join(".atc")).unwrap();
        let problem = |index: &str, sample_count| Problem {
            index: index.into(),
            title: index.into(),
            task_id: format!("abc123_{}", index.to_ascii_lowercase()),
            url: format!(
                "https://atcoder.jp/contests/abc123/tasks/abc123_{}",
                index.to_ascii_lowercase()
            ),
            sample_count,
        };
        let problems = vec![problem("A", 2), problem("B", 0)];
        workspace::save_metadata(
            &destination,
            &Contest {
                contest_id: "abc123".into(),
                problems: problems.clone(),
            },
        )
        .unwrap();
        let sample = |input: &str| Sample {
            input: input.into(),
            output: "0\n".into(),
        };
        workspace::save_samples(
            &destination,
            &problems[0],
            &[sample("1 2\r\n"), sample("あ\n\u{1a}last line without end")],
        )
        .unwrap();
        fs::write(destination.join("A.cpp"), PROGRAM).unwrap();
        destination
    }

    pub(in crate::debugger) fn request(
        destination: &Path,
        source: &str,
        sample: usize,
    ) -> StartRequest {
        let contest = workspace::load_metadata(destination).unwrap();
        let source = SourceName::fixture(&["A", "B"], source);
        StartRequest {
            target: DebugTarget {
                contest_directory: destination.to_path_buf(),
                contest_id: contest.contest_id.clone(),
                labels: vec!["A".into(), "B".into()],
                problem: contest
                    .problems
                    .iter()
                    .find(|problem| problem.index == source.index())
                    .unwrap()
                    .clone(),
                source,
            },
            sample: NonZeroUsize::new(sample).unwrap(),
            runner: RunnerConfig::default(),
        }
    }

    fn message(result: Result<Resolved, DebuggerError>) -> String {
        match result.unwrap_err() {
            DebuggerError::Target(message) => message,
            error => panic!("unexpected error: {error:?}"),
        }
    }

    #[test]
    fn primary_numbered_and_named_sources_are_found_and_nothing_else_is_tried() {
        let temp = tempfile::tempdir().unwrap();
        let destination = contest(temp.path());
        for source in ["A.2.cpp", "A.retry.cpp"] {
            // The primary source exists but is not a substitute.
            assert!(message(resolve(&request(&destination, source, 1))).contains(source));
            fs::write(destination.join(source), PROGRAM).unwrap();
        }
        for source in ["A.cpp", "A.2.cpp", "A.retry.cpp"] {
            let resolved = resolve(&request(&destination, source, 1)).unwrap();
            assert_eq!(resolved.source.file_name().unwrap(), source);
            assert_eq!(
                resolved.contest_directory,
                fs::canonicalize(&destination).unwrap()
            );
        }
    }

    #[test]
    fn a_source_name_is_read_again_under_the_current_labels() {
        let temp = tempfile::tempdir().unwrap();
        let destination = contest(temp.path());
        fs::write(destination.join("A.2.cpp"), PROGRAM).unwrap();
        let mut request = request(&destination, "A.2.cpp", 1);
        // `A.2` became a problem of its own.
        request.target.labels.push("A.2".into());
        assert!(message(resolve(&request)).contains("not a source of problem A"));
    }

    #[test]
    fn only_existing_samples_are_accepted() {
        let temp = tempfile::tempdir().unwrap();
        let destination = contest(temp.path());
        fs::write(destination.join("B.cpp"), PROGRAM).unwrap();
        let text = message(resolve(&request(&destination, "A.cpp", 3)));
        assert!(text.contains("no sample 3") && text.contains("1 to 2"));
        assert!(message(resolve(&request(&destination, "B.cpp", 1))).contains("has no samples"));
    }

    #[test]
    fn the_input_is_the_exact_sample_and_does_not_follow_later_changes() {
        let temp = tempfile::tempdir().unwrap();
        let destination = contest(temp.path());
        let request = request(&destination, "A.cpp", 2);
        let resolved = resolve(&request).unwrap();
        let sample = destination.join("tests").join("A").join("sample-2.in");
        let expected = fs::read(&sample).unwrap();
        assert_eq!(resolved.input.as_bytes(), expected);
        let output = sample.with_extension("out");
        let expected_output = fs::read_to_string(&output).unwrap();

        let store = Store::open_at(&temp.path().join("state"), &["atc", "debugger"]).unwrap();
        let directory = SessionDir::create(&store.sessions, &SessionId::random().unwrap()).unwrap();
        fs::write(&sample, "changed\n").unwrap();
        fs::write(&output, "changed too\n").unwrap();
        directory
            .root
            .create_file(SessionDir::INPUT, resolved.input.as_bytes())
            .unwrap();
        assert_eq!(
            fs::read(directory.root.file(SessionDir::INPUT)).unwrap(),
            expected
        );
        let case = resolved.case("hash".into());
        assert_eq!(case.input.as_bytes(), expected);
        assert_eq!(case.expected, expected_output);
        assert_eq!(
            (case.source, case.source_sha256.as_str()),
            (resolved.source.clone(), "hash")
        );
        // The metadata itself is checked again before the request is published.
        resolved.revalidate().unwrap();
        let manifest = destination.join(".atc").join("contest.toml");
        let mut text = fs::read_to_string(&manifest).unwrap();
        text.push('\n');
        fs::write(&manifest, text).unwrap();
        assert!(resolved.revalidate().is_err());
    }

    #[test]
    fn a_source_that_is_not_the_built_one_is_noticed() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("A.cpp");
        fs::write(&source, "abc").unwrap();
        let built = sha256(&source).unwrap();
        assert_eq!(
            built,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(check_unchanged(&source, &built), Ok(()));
        // Written again with the same content: the lines still fit.
        fs::write(&source, "abc").unwrap();
        assert_eq!(check_unchanged(&source, &built), Ok(()));
        fs::write(&source, "abd").unwrap();
        let message = check_unchanged(&source, &built).unwrap_err();
        assert!(message.contains("A.cpp was changed after it was built"));
        fs::remove_file(&source).unwrap();
        assert!(check_unchanged(&source, &built).is_err());
        fs::create_dir(&source).unwrap();
        assert!(check_unchanged(&source, &built).is_err());
    }

    #[test]
    fn a_source_is_the_same_changed_missing_or_unreadable() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("A.cpp");
        fs::write(&source, "abc").unwrap();
        let built = SourceContent::Sha256(sha256(&source).unwrap());
        assert_eq!(content(&source), built);
        fs::write(&source, "abd").unwrap();
        let changed = content(&source);
        assert!(matches!(changed, SourceContent::Sha256(_)) && changed != built);
        fs::write(&source, "abc").unwrap();
        assert_eq!(content(&source), built);
        fs::remove_file(&source).unwrap();
        assert_eq!(content(&source), SourceContent::Missing);
        fs::create_dir(&source).unwrap();
        assert_eq!(
            content(&source),
            SourceContent::Unreadable("not a regular file".into())
        );
    }

    /// A source is read in parts, and every part counts.
    #[test]
    fn the_hash_of_a_source_does_not_depend_on_how_it_is_read() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("A.cpp");
        for length in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 3 * CHUNK + 7] {
            let content = (0..length)
                .map(|index| u8::try_from(index % 251).unwrap())
                .collect::<Vec<_>>();
            fs::write(&source, &content).unwrap();
            let whole = digest::digest(&digest::SHA256, &content);
            let expected = whole
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            assert_eq!(sha256(&source).unwrap(), expected, "{length}");
        }
    }

    /// Tools get the contest and the source without the prefix of a canonical path, and a contest
    /// that they cannot use is refused with what to do about it (DBG1_WINDOWS_SPEC.md 7.2).
    #[cfg(windows)]
    #[test]
    fn tools_get_paths_that_they_can_use_or_the_start_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let destination = contest_named(temp.path(), "abc 123");
        let resolved = resolve(&request(&destination, "A.cpp", 1)).unwrap();
        let tools = tool_paths(&resolved).unwrap();
        let canonical = resolved.contest_directory.to_str().unwrap();
        assert_eq!(
            tools.contest_directory.to_str().unwrap(),
            canonical.strip_prefix(r"\\?\").unwrap()
        );
        assert_eq!(tools.source, tools.contest_directory.join("A.cpp"));

        let destination = contest(temp.path());
        let resolved = resolve(&request(&destination, "A.cpp", 1)).unwrap();
        let DebuggerError::Target(message) = tool_paths(&resolved).unwrap_err() else {
            panic!("not a refusal of the target");
        };
        assert!(message.contains("ASCII"), "{message}");
        assert!(
            message.contains("Every other atc command works"),
            "{message}"
        );
        assert!(!message.contains(r"\\?\"), "{message}");

        let deep = temp.path().join("d".repeat(200)).join("e".repeat(60));
        std::fs::create_dir_all(&deep).unwrap();
        let destination = contest_named(&deep, "abc");
        let resolved = resolve(&request(&destination, "A.cpp", 1)).unwrap();
        let message = tool_paths(&resolved).unwrap_err().to_string();
        assert!(message.contains("characters long"), "{message}");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_contest_directory_resolves_to_the_real_source_path() {
        let temp = tempfile::tempdir().unwrap();
        let destination = contest(temp.path());
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&destination, &link).unwrap();
        // An alternate source that is itself a link is refused, as everywhere in atc.
        std::os::unix::fs::symlink(destination.join("A.cpp"), destination.join("A.alt.cpp"))
            .unwrap();
        assert!(resolve(&request(&destination, "A.alt.cpp", 1)).is_err());
        let real = fs::canonicalize(&destination).unwrap();
        let mut request = request(&destination, "A.cpp", 1);
        request.target.contest_directory = link;
        assert_eq!(resolve(&request).unwrap().source, real.join("A.cpp"));
    }
}
