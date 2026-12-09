use std::io;
use std::path::{Path, PathBuf};

use crate::language::Language;
use crate::model::Contest;
use crate::source_name::{SourceName, parse_source_name, primary_source_name};
use crate::workspace::{self, SourceFileCheck};

/// The primary sources of a Contest, for the Cross-Contest Watch index. That index still
/// knows only these names; other sources are recognized there in a later phase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WatchedSource {
    pub problem: usize,
    pub path: PathBuf,
    pub name: SourceName,
}

pub(super) fn build_watched_sources(
    destination: &Path,
    contest: &Contest,
) -> io::Result<Vec<WatchedSource>> {
    let labels = || {
        contest
            .problems
            .iter()
            .map(|problem| problem.index.as_str())
    };
    let mut sources = Vec::new();

    for (problem_index, problem) in contest.problems.iter().enumerate() {
        for language in [Language::Cpp, Language::Python] {
            // The same component check as before, now through the shared naming rules.
            workspace::validate_path_component(&problem.index, "source name")?;
            let name =
                primary_source_name(labels(), &problem.index, language).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("invalid problem index: {}", problem.index),
                    )
                })?;
            sources.push(WatchedSource {
                problem: problem_index,
                path: destination.join(name.file_name()),
                name,
            });
        }
    }

    Ok(sources)
}

/// Recognizes saves in one Contest directory by file name, with the naming rules of
/// `source_name`, for the Plain Watch and the single-Contest TUI Watch. A file created after
/// the watch started is recognized like any other; nothing is registered per file.
#[derive(Debug, Clone)]
pub(super) struct ContestSources {
    destination: PathBuf,
    labels: Vec<String>,
}

impl ContestSources {
    pub(super) fn new(destination: &Path, contest: &Contest) -> Self {
        Self {
            destination: destination.to_path_buf(),
            labels: contest
                .problems
                .iter()
                .map(|problem| problem.index.clone())
                .collect(),
        }
    }

    fn labels(&self) -> impl Iterator<Item = &str> + Clone {
        self.labels.iter().map(String::as_str)
    }

    /// The problem position (metadata order) and source name of `path`, when `path` is
    /// directly in the Contest directory and its file name is a source of a known label.
    /// This reads names only; [`Self::check`] looks at the file.
    pub(super) fn classify(&self, path: &Path) -> Option<(usize, SourceName)> {
        if path.parent() != Some(self.destination.as_path()) {
            return None;
        }
        let name = parse_source_name(self.labels(), path.file_name()?)?;
        let problem = self.labels.iter().position(|label| label == name.index())?;
        Some((problem, name))
    }

    /// Whether the source `name` is a file that may run now.
    pub(super) fn check(&self, name: &SourceName) -> io::Result<SourceFileCheck> {
        workspace::check_source_file(&self.destination, self.labels(), name)
    }

    /// Whether `name` is runnable now. Errors count as not runnable.
    pub(super) fn is_runnable(&self, name: &SourceName) -> bool {
        matches!(self.check(name), Ok(SourceFileCheck::Runnable))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Problem;

    fn problem(index: &str) -> Problem {
        Problem {
            index: index.to_string(),
            title: format!("Problem {index}"),
            task_id: format!("contest_{}", index.to_ascii_lowercase()),
            url: format!("https://example.invalid/{index}"),
            sample_count: 0,
        }
    }

    #[test]
    fn builds_cpp_and_python_sources_in_metadata_order() {
        let destination = Path::new("workspace");

        let contest = Contest {
            contest_id: "contest".to_string(),
            problems: vec![problem("A"), problem("D")],
        };

        let sources = build_watched_sources(destination, &contest).unwrap();

        assert_eq!(sources.len(), 4);

        assert_eq!(sources[0].problem, 0);
        assert_eq!(sources[0].path, destination.join("A.cpp"));
        assert_eq!(sources[0].name.language(), Language::Cpp);
        assert!(sources[0].name.is_primary());

        assert_eq!(sources[1].problem, 0);
        assert_eq!(sources[1].path, destination.join("A.py"));
        assert_eq!(sources[1].name.language(), Language::Python);

        assert_eq!(sources[2].problem, 1);
        assert_eq!(sources[2].path, destination.join("D.cpp"));
        assert_eq!(sources[2].name.language(), Language::Cpp);

        assert_eq!(sources[3].problem, 1);
        assert_eq!(sources[3].path, destination.join("D.py"));
        assert_eq!(sources[3].name.language(), Language::Python);
        assert!(sources.iter().all(|source| source.name.is_primary()));
    }
}
