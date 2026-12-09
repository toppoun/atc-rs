use crate::language::Language;
use crate::model::{Contest, Problem, Sample};
use crate::safe_file;
use crate::source_name::SourceName;
use crate::workspace_registry::DirectoryIdentity;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::ambient_authority;
#[cfg(windows)]
use cap_std::fs::MetadataExt as _;
use cap_std::fs::{Dir as CapDir, OpenOptions as CapOpenOptions};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::error::Error;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use tempfile::TempDir;

pub(crate) mod batch;
pub(crate) mod diagnosis;
pub(crate) mod migration;
pub(crate) mod update_cancellation;

use update_cancellation::UpdateCancellation;

const METADATA_VERSION: u32 = 1;
const MAX_CONTEST_METADATA_BYTES: u64 = 16 * 1024 * 1024;
const WORKSPACE_CONFIG_FILE: &str = ".atc-workspace.toml";
const WORKSPACE_CONFIG_VERSION: u32 = 1;

const DEFAULT_WORKSPACE_CONFIG: &str = concat!(
    "# atc workspace configuration\n",
    "#\n",
    "# 各 contest ID を以下の pattern と照合し、保存先を振り分けます。\n",
    "#\n",
    "# 例:\n",
    "#   abc123 -> ABC/abc123\n",
    "#\n",
    "# 1つの pattern に一致した場合、その `path` 配下に contest を配置します。\n",
    "# どの pattern にも一致しない場合は、workspace 直下に配置します。\n",
    "# 複数の pattern に一致した場合はエラーになります。\n",
    "#\n",
    "# 不要な振り分けは、対応する [[paths]] を削除またはコメントアウトしてください。\n",
    "\n",
    "version = 1\n",
    "\n",
    "[[paths]]\n",
    "pattern = \"^abc[0-9]+$\"\n",
    "path = \"ABC\"\n",
    "\n",
    "[[paths]]\n",
    "pattern = \"^arc[0-9]+$\"\n",
    "path = \"ARC\"\n",
    "\n",
    "[[paths]]\n",
    "pattern = \"^agc[0-9]+$\"\n",
    "path = \"AGC\"\n",
);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContestMetadata {
    version: u32,
    contest_id: String,
    problems: Vec<Problem>,
}

#[derive(Deserialize)]
struct ContestMetadataHeader {
    version: u32,
}

pub enum ContestMetadataHealth {
    Healthy(Contest),
    Repairable(RepairableContestMetadata),
    Missing,
    Invalid,
    UnsupportedVersion(u32),
}

#[derive(PartialEq, Eq)]
pub struct RepairableContestMetadata {
    pub(crate) contest: Contest,
    duplicate_task_ids: bool,
    url_mismatches: HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestsHealth {
    Healthy,
    Broken,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceConfigFile {
    version: u32,
    #[serde(default)]
    paths: Vec<WorkspacePathRuleFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspacePathRuleFile {
    pattern: String,
    path: String,
}

#[derive(Clone, PartialEq, Eq)]
struct WorkspaceConfig {
    paths: Vec<WorkspacePathRule>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceConfigInspection {
    pub(crate) path: PathBuf,
    pub(crate) mapping_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceConfigFileState {
    Missing,
    Existing,
}

#[derive(Clone)]
struct WorkspacePathRule {
    pattern: Regex,
    path: WorkspaceRelativePath,
}

impl PartialEq for WorkspacePathRule {
    fn eq(&self, other: &Self) -> bool {
        self.pattern.as_str() == other.pattern.as_str() && self.path == other.path
    }
}

impl Eq for WorkspacePathRule {}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkspaceRelativePath {
    components: Vec<String>,
}

impl WorkspaceRelativePath {
    fn parse(value: &str) -> io::Result<Self> {
        if value.is_empty() {
            return Err(invalid_workspace_path(
                value,
                None,
                "path must not be empty",
            ));
        }

        let components = value
            .split('/')
            .map(|component| {
                validate_workspace_path_component(component)
                    .map_err(|reason| invalid_workspace_path(value, Some(component), reason))?;
                Ok(component.to_owned())
            })
            .collect::<io::Result<Vec<_>>>()?;

        Ok(Self { components })
    }

    fn append_to(&self, root: &Path) -> PathBuf {
        let mut path = root.to_path_buf();
        for component in &self.components {
            path.push(component);
        }
        path
    }

    fn components(&self) -> impl Iterator<Item = &str> {
        self.components.iter().map(String::as_str)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum WorkspaceInitialization {
    Created(PathBuf),
    AlreadyInitialized(PathBuf),
}

#[derive(Debug)]
struct WorkspaceConfigContext {
    action: &'static str,
    path: PathBuf,
    source: Box<dyn Error + Send + Sync>,
}

impl std::fmt::Display for WorkspaceConfigContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "failed to {} workspace config {}: {}",
            self.action,
            self.path.display(),
            self.source
        )
    }
}

impl Error for WorkspaceConfigContext {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.source.as_ref())
    }
}

fn workspace_config_error(
    path: &Path,
    action: &'static str,
    kind: io::ErrorKind,
    source: impl Error + Send + Sync + 'static,
) -> io::Error {
    io::Error::new(
        kind,
        WorkspaceConfigContext {
            action,
            path: path.to_path_buf(),
            source: Box::new(source),
        },
    )
}

fn parse_workspace_config(path: &Path, content: &str) -> io::Result<WorkspaceConfig> {
    let config: WorkspaceConfigFile = toml::from_str(content).map_err(|error| {
        workspace_config_error(path, "parse", io::ErrorKind::InvalidData, error)
    })?;

    if config.version != WORKSPACE_CONFIG_VERSION {
        return Err(workspace_config_error(
            path,
            "validate",
            io::ErrorKind::InvalidData,
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "unsupported workspace config version: {} (expected {WORKSPACE_CONFIG_VERSION})",
                    config.version
                ),
            ),
        ));
    }

    let paths = config
        .paths
        .into_iter()
        .map(|rule| {
            let workspace_path = WorkspaceRelativePath::parse(&rule.path).map_err(|error| {
                workspace_config_error(path, "validate", io::ErrorKind::InvalidData, error)
            })?;

            let pattern = Regex::new(&rule.pattern).map_err(|error| {
                workspace_config_error(path, "validate", io::ErrorKind::InvalidData, error)
            })?;

            Ok(WorkspacePathRule {
                pattern,
                path: workspace_path,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;

    Ok(WorkspaceConfig { paths })
}

fn load_workspace_config_file(path: &Path) -> io::Result<WorkspaceConfig> {
    let content = fs::read_to_string(path)
        .map_err(|error| workspace_config_error(path, "read", error.kind(), error))?;

    parse_workspace_config(path, &content)
}

fn load_workspace_config(root: &Path) -> io::Result<Option<WorkspaceConfig>> {
    let path = workspace_config_path(root);

    if !existing_regular_file(&path, "workspace config")
        .map_err(|error| workspace_config_error(&path, "inspect", error.kind(), error))?
    {
        return Ok(None);
    }

    load_workspace_config_file(&path).map(Some)
}

pub(crate) fn inspect_workspace_config(
    root: &Path,
) -> io::Result<Option<WorkspaceConfigInspection>> {
    let path = workspace_config_path(root);

    load_workspace_config(root).map(|config| {
        config.map(|config| WorkspaceConfigInspection {
            path,
            mapping_count: config.paths.len(),
        })
    })
}

pub(crate) fn workspace_config_path(root: &Path) -> PathBuf {
    root.join(WORKSPACE_CONFIG_FILE)
}

pub(crate) fn inspect_workspace_config_file(root: &Path) -> io::Result<WorkspaceConfigFileState> {
    let path = workspace_config_path(root);
    if !existing_regular_file(&path, "workspace config")
        .map_err(|error| workspace_config_error(&path, "inspect", error.kind(), error))?
    {
        return Ok(WorkspaceConfigFileState::Missing);
    }

    fs::File::open(&path)
        .map_err(|error| workspace_config_error(&path, "open", error.kind(), error))?;
    Ok(WorkspaceConfigFileState::Existing)
}

/// The directory handle anchors marker inspection and the Registry identity observation.
pub(crate) struct LauncherWorkspace {
    _directory: CapDir,
    pub(crate) identity: Option<DirectoryIdentity>,
    pub(crate) initialized: bool,
}

pub(crate) fn inspect_launcher_workspace(root: &Path) -> io::Result<LauncherWorkspace> {
    let directory = open_workspace_root_nofollow(root)?;
    #[cfg(any(unix, windows))]
    let identity = Some(DirectoryIdentity::from_open_directory(
        &directory.try_clone()?.into_std_file(),
    )?);
    #[cfg(not(any(unix, windows)))]
    let identity = None;
    let initialized = load_existing_workspace_config(root, &directory)?.is_some();
    Ok(LauncherWorkspace {
        _directory: directory,
        identity,
        initialized,
    })
}

fn open_workspace_root_nofollow(root: &Path) -> io::Result<CapDir> {
    if !root.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Workspace path must be absolute",
        ));
    }
    // A trailing separator or '/.' can make Unix follow the final symlink despite O_NOFOLLOW.
    // Check the final named component while leaving the caller's path unchanged.
    let lookup = root
        .file_name()
        .zip(root.parent())
        .map_or_else(|| root.to_path_buf(), |(name, parent)| parent.join(name));
    open_contest_destination_nofollow(&lookup)
        .map_err(|error| workspace_directory_error(root, "open Workspace directory", error))
}

fn is_regular_workspace_config(metadata: &cap_std::fs::Metadata) -> bool {
    #[cfg(windows)]
    if metadata.file_attributes()
        & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
        != 0
    {
        return false;
    }
    metadata.file_type().is_file()
}

fn load_existing_workspace_config(
    root: &Path,
    directory: &CapDir,
) -> io::Result<Option<WorkspaceConfig>> {
    let path = root.join(WORKSPACE_CONFIG_FILE);

    match directory.symlink_metadata(WORKSPACE_CONFIG_FILE) {
        Ok(metadata) if is_regular_workspace_config(&metadata) => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("workspace config is not a regular file: {}", path.display()),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(workspace_config_error(
                &path,
                "inspect",
                error.kind(),
                error,
            ));
        }
    }

    let mut options = CapOpenOptions::new();
    options.read(true).follow(FollowSymlinks::No).nonblock(true);

    let mut file = match directory.open_with(WORKSPACE_CONFIG_FILE, &options) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(workspace_config_error(&path, "open", error.kind(), error));
        }
    };

    let metadata = file
        .metadata()
        .map_err(|error| workspace_config_error(&path, "inspect open", error.kind(), error))?;
    if !is_regular_workspace_config(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("workspace config is not a regular file: {}", path.display()),
        ));
    }

    let mut content = String::new();
    file.read_to_string(&mut content)
        .map_err(|error| workspace_config_error(&path, "read", error.kind(), error))?;

    parse_workspace_config(&path, &content).map(Some)
}

fn create_default_workspace_config(path: &Path) -> io::Result<()> {
    safe_file::install_noclobber(path, DEFAULT_WORKSPACE_CONFIG.as_bytes(), ".atc-workspace-")
        .map_err(|error| workspace_config_error(path, "create", error.kind(), error))
}

pub fn initialize_workspace(root: &Path) -> io::Result<WorkspaceInitialization> {
    let path = root.join(WORKSPACE_CONFIG_FILE);
    let directory = CapDir::open_ambient_dir(root, ambient_authority()).map_err(|error| {
        workspace_config_error(&path, "open parent directory for", error.kind(), error)
    })?;

    if load_existing_workspace_config(root, &directory)?.is_some() {
        return Ok(WorkspaceInitialization::AlreadyInitialized(path));
    }

    match create_default_workspace_config(&path) {
        Ok(()) => Ok(WorkspaceInitialization::Created(path)),
        Err(create_error) if create_error.kind() == io::ErrorKind::AlreadyExists => {
            match load_existing_workspace_config(root, &directory)? {
                Some(_) => Ok(WorkspaceInitialization::AlreadyInitialized(path)),
                None => Err(create_error),
            }
        }
        Err(error) => Err(error),
    }
}

pub fn resolve_contest_path(root: &Path, contest_id: &str) -> io::Result<PathBuf> {
    validate_path_component(contest_id, "contest ID")?;

    let Some(config) = load_workspace_config(root)? else {
        return contest_path(root, contest_id);
    };

    match matching_workspace_path(&config, contest_id)? {
        Some(path) => {
            walk_workspace_mapping(root, path, false)?;
            contest_path(&path.append_to(root), contest_id)
        }
        None => contest_path(root, contest_id),
    }
}

/// The Workspace settings and directory identities used to resolve an explicit `-c` target.
#[derive(PartialEq, Eq)]
pub(crate) struct ExplicitContestRoute {
    pub(crate) destination: PathBuf,
    config: Option<WorkspaceConfig>,
    root_identity: PhysicalDirectoryIdentity,
    parent_identity: PhysicalDirectoryIdentity,
    destination_identity: PhysicalDirectoryIdentity,
}

impl ExplicitContestRoute {
    pub(crate) fn resolve(root: &Path, contest_id: &str) -> io::Result<Self> {
        validate_path_component(contest_id, "contest ID")?;
        let directory = open_workspace_root_nofollow(root)?;
        let root_identity = opened_directory_identity(&directory, root)?;
        let config = load_existing_workspace_config(root, &directory)?;
        let mapping = match &config {
            Some(config) => matching_workspace_path(config, contest_id)?,
            None => None,
        };
        let parent_path = mapping.map_or_else(|| root.to_path_buf(), |path| path.append_to(root));
        let requested = parent_path.join(contest_id);
        let parent = match mapping {
            Some(mapping) => open_workspace_update_parent(root, &directory, mapping)?
                .ok_or_else(|| missing_contest_directory(&requested))?,
            None => directory,
        };
        let parent_identity = opened_directory_identity(&parent, &parent_path)?;
        let name = unique_contest_spelling(&parent, &parent_path, contest_id)?
            .ok_or_else(|| missing_contest_directory(&requested))?;
        let destination = parent_path.join(&name);
        let target = open_managed_directory(&parent, &name, &destination, "contest directory")?
            .ok_or_else(|| missing_contest_directory(&destination))?;
        reject_nested_workspace(&target, &destination)?;
        if name != contest_id || has_uppercase(&name) {
            let owner = infer_contest_id(&target, &destination, &name)?;
            validate_contest_id_match(&owner, contest_id)?;
        }
        let destination_identity = opened_directory_identity(&target, &destination)?;
        Ok(Self {
            destination,
            config,
            root_identity,
            parent_identity,
            destination_identity,
        })
    }

    pub(crate) fn revalidate(&self, root: &Path, contest_id: &str) -> io::Result<()> {
        let current = Self::resolve(root, contest_id)?;
        if current != *self {
            let changed = if current.destination == self.destination
                && current.destination_identity != self.destination_identity
            {
                "contest destination changed"
            } else {
                "Workspace route changed"
            };
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                format!(
                    "{changed} while preparing the update: {}",
                    self.destination.display()
                ),
            ));
        }
        Ok(())
    }

    pub(crate) fn require_workspace(self) -> io::Result<Self> {
        if self.config.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Workspace Config is missing",
            ));
        }
        Ok(self)
    }

    pub(crate) fn revalidate_workspace_owner(
        &self,
        root: &Path,
        contest_id: &str,
    ) -> io::Result<()> {
        let current = Self::resolve(root, contest_id)?.require_workspace()?;
        if !self.same_owner(&current) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                format!(
                    "Workspace ownership changed: {}",
                    self.destination.display()
                ),
            ));
        }
        Ok(())
    }

    pub(crate) fn same_owner(&self, current: &Self) -> bool {
        current.destination == self.destination
            && current.root_identity == self.root_identity
            && current.parent_identity == self.parent_identity
            && current.destination_identity == self.destination_identity
    }

    pub(crate) fn destination_identity(&self) -> &PhysicalDirectoryIdentity {
        &self.destination_identity
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct WatchManifestStamp {
    size: u64,
    created: Option<std::time::SystemTime>,
    modified: Option<std::time::SystemTime>,
}

impl WatchManifestStamp {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            size: metadata.len(),
            created: metadata.created().ok(),
            modified: metadata.modified().ok(),
        }
    }
}

pub(crate) fn watch_manifest_stamp(destination: &Path) -> Option<WatchManifestStamp> {
    let marker = destination.join(".atc");
    let directory = fs::symlink_metadata(&marker).ok()?;
    if !directory.is_dir() || metadata_is_reparse(&directory) {
        return None;
    }
    let manifest = fs::symlink_metadata(marker.join("contest.toml")).ok()?;
    if !manifest.is_file() || metadata_is_reparse(&manifest) {
        return None;
    }
    // A discovery hint. RunContext verifies identity and metadata before admission.
    Some(WatchManifestStamp::from_metadata(&manifest))
}

pub(crate) fn watched_source_stamp(
    path: &Path,
    expected_directory: &PhysicalDirectoryIdentity,
) -> io::Result<Option<safe_file::WatchedFileStamp>> {
    let Some((directory, name)) = open_watched_source_parent(path, expected_directory)? else {
        return Ok(None);
    };
    match safe_file::read_watched_file_stamp_at(&directory, name, path) {
        Ok(stamp) => Ok(Some(stamp)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn watched_source_exists(
    path: &Path,
    expected_directory: &PhysicalDirectoryIdentity,
) -> io::Result<bool> {
    let Some((directory, name)) = open_watched_source_parent(path, expected_directory)? else {
        return Ok(false);
    };
    safe_file::regular_file_exists_at(&directory, name, path)
}

fn open_watched_source_parent<'a>(
    path: &'a Path,
    expected_directory: &PhysicalDirectoryIdentity,
) -> io::Result<Option<(CapDir, &'a OsStr)>> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid watched source path",
        ));
    };
    let directory = open_contest_destination_nofollow(parent)?;
    if &opened_directory_identity(&directory, parent)? != expected_directory {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "watched source directory changed",
        ));
    }
    // Use the exact spelling also when the filesystem itself ignores case.
    if !safe_file::regular_file_exists_at(&directory, name, path)? {
        return Ok(None);
    }
    for entry in directory.entries()? {
        if entry?.file_name() == name {
            return Ok(Some((directory, name)));
        }
    }
    Ok(None)
}

/// Keep routing, metadata, and subsequent file access relative to opened directories.
pub(crate) fn open_local_contest(
    root: &Path,
    contest_id: &str,
) -> io::Result<(PathBuf, CapDir, Contest)> {
    validate_path_component(contest_id, "contest ID")?;
    if !is_safe_atcoder_id(contest_id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid contest ID: {contest_id:?}"),
        ));
    }
    let directory = open_workspace_root_nofollow(root)?;
    let config = load_existing_workspace_config(root, &directory)?;
    let mapping = match config.as_ref() {
        Some(config) => matching_workspace_path(config, contest_id)?,
        None => None,
    };
    let (destination, parent) = if let Some(mapping) = mapping {
        let destination = mapping.append_to(root).join(contest_id);
        let parent = walk_workspace_mapping_in(root, directory, mapping, false)?
            .ok_or_else(|| missing_contest_directory(&destination))?;
        (destination, parent)
    } else {
        (root.join(contest_id), directory)
    };
    let directory = open_managed_directory(&parent, contest_id, &destination, "contest directory")?
        .ok_or_else(|| missing_contest_directory(&destination))?;
    contest_recovery_state(&destination, &directory)?;

    let marker_path = destination.join(".atc");
    let marker = open_managed_directory(&directory, ".atc", &marker_path, "workspace marker")?
        .ok_or_else(|| missing_workspace_marker(&marker_path))?;
    let metadata_path = marker_path.join("contest.toml");
    let name = OsStr::new("contest.toml");
    if !safe_file::regular_file_exists_at(&marker, name, &metadata_path)? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("contest metadata not found: {}", metadata_path.display()),
        ));
    }
    let content = safe_file::read_bounded_regular_text_at(
        &marker,
        name,
        &metadata_path,
        MAX_CONTEST_METADATA_BYTES,
    )?;
    let contest = parse_contest_metadata(&content).map_err(|error| {
        workspace_directory_error(&metadata_path, "validate contest metadata", error)
    })?;
    validate_contest_identity(&contest, contest_id)?;
    Ok((destination, directory, contest))
}

/// Resolve routing for an already-active workspace identity.
///
/// Unlike the cold-start compatibility resolver, losing the marker cannot silently turn the
/// active workspace into an implicit `root/<contest-id>` layout.
pub(crate) fn resolve_active_workspace_contest_path(
    root: &Path,
    contest_id: &str,
) -> io::Result<PathBuf> {
    validate_path_component(contest_id, "contest ID")?;
    let Some(config) = load_workspace_config(root)? else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "workspace config is missing; repair or reinitialize the workspace before opening a contest: {}",
                workspace_config_path(root).display()
            ),
        ));
    };

    match matching_workspace_path(&config, contest_id)? {
        Some(path) => {
            walk_workspace_mapping(root, path, false)?;
            contest_path(&path.append_to(root), contest_id)
        }
        None => contest_path(root, contest_id),
    }
}

#[derive(Debug)]
struct WorkspaceDirectoryContext {
    action: &'static str,
    path: PathBuf,
    source: io::Error,
}

impl std::fmt::Display for WorkspaceDirectoryContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "failed to {} {}: {}",
            self.action,
            self.path.display(),
            self.source
        )
    }
}

impl Error for WorkspaceDirectoryContext {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

fn workspace_directory_error(path: &Path, action: &'static str, source: io::Error) -> io::Error {
    let kind = source.kind();
    io::Error::new(
        kind,
        WorkspaceDirectoryContext {
            action,
            path: path.to_path_buf(),
            source,
        },
    )
}

pub fn ensure_workspace_contest_parent(
    root: &Path,
    contest_id: &str,
    expected_destination: &Path,
) -> io::Result<()> {
    validate_path_component(contest_id, "contest ID")?;

    let config = load_workspace_config(root)?;
    let mapping = match config.as_ref() {
        Some(config) => matching_workspace_path(config, contest_id)?,
        None => None,
    };

    let actual_destination = match mapping {
        Some(path) => contest_path(&path.append_to(root), contest_id)?,
        None => contest_path(root, contest_id)?,
    };
    if actual_destination != expected_destination {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "workspace config changed while preparing contest {contest_id:?}: expected {}, now resolves to {}",
                expected_destination.display(),
                actual_destination.display()
            ),
        ));
    }

    if let Some(path) = mapping {
        walk_workspace_mapping(root, path, true)?;
    }

    Ok(())
}

/// Revalidate routing and prepare the parent for an already-active workspace identity.
///
/// This deliberately differs from [`ensure_workspace_contest_parent`]: the compatibility
/// helper permits a missing marker to mean the legacy `root/<contest-id>` layout, while an
/// active workspace must retain its marker until the contest mutation begins.
pub(crate) fn ensure_active_workspace_contest_parent(
    root: &Path,
    contest_id: &str,
    expected_destination: &Path,
) -> io::Result<()> {
    validate_path_component(contest_id, "contest ID")?;

    let Some(config) = load_workspace_config(root)? else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "workspace config is missing; repair or reinitialize the workspace before creating a contest: {}",
                workspace_config_path(root).display()
            ),
        ));
    };
    let mapping = matching_workspace_path(&config, contest_id)?;
    let actual_destination = match mapping {
        Some(path) => contest_path(&path.append_to(root), contest_id)?,
        None => contest_path(root, contest_id)?,
    };
    if actual_destination != expected_destination {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "workspace config changed while preparing contest {contest_id:?}: expected {}, now resolves to {}",
                expected_destination.display(),
                actual_destination.display()
            ),
        ));
    }

    if let Some(path) = mapping {
        walk_workspace_mapping(root, path, true)?;
    }

    Ok(())
}

fn matching_workspace_path<'a>(
    config: &'a WorkspaceConfig,
    contest_id: &str,
) -> io::Result<Option<&'a WorkspaceRelativePath>> {
    let mut matched_path = None;

    for rule in &config.paths {
        if !rule.pattern.is_match(contest_id) {
            continue;
        }

        if matched_path.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("multiple workspace path rules match contest ID {contest_id:?}"),
            ));
        }

        matched_path = Some(&rule.path);
    }

    Ok(matched_path)
}

fn walk_workspace_mapping(
    root: &Path,
    mapping: &WorkspaceRelativePath,
    create_missing: bool,
) -> io::Result<()> {
    let directory = CapDir::open_ambient_dir(root, ambient_authority())
        .map_err(|error| workspace_directory_error(root, "open workspace root", error))?;
    walk_workspace_mapping_in(root, directory, mapping, create_missing).map(|_| ())
}

fn walk_workspace_mapping_in(
    root: &Path,
    mut current: CapDir,
    mapping: &WorkspaceRelativePath,
    create_missing: bool,
) -> io::Result<Option<CapDir>> {
    let mut current_path = root.to_path_buf();

    for component in mapping.components() {
        current_path.push(component);

        #[cfg(windows)]
        reject_windows_reparse_point(&current, component, &current_path)?;

        match current.open_dir_nofollow(component) {
            Ok(directory) => {
                #[cfg(windows)]
                validate_windows_mapping_directory(&directory.dir_metadata()?, &current_path)?;
                current = directory;
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound && !create_missing => {
                return Ok(None);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match current.create_dir(component) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => {
                        return Err(workspace_directory_error(
                            &current_path,
                            "create workspace mapping directory",
                            error,
                        ));
                    }
                }
            }
            Err(error) => {
                return Err(workspace_directory_error(
                    &current_path,
                    "open workspace mapping directory without following links",
                    error,
                ));
            }
        }

        #[cfg(windows)]
        reject_windows_reparse_point(&current, component, &current_path)?;

        current = current.open_dir_nofollow(component).map_err(|error| {
            workspace_directory_error(
                &current_path,
                "open workspace mapping directory without following links",
                error,
            )
        })?;
        #[cfg(windows)]
        validate_windows_mapping_directory(&current.dir_metadata()?, &current_path)?;
    }

    Ok(Some(current))
}

#[cfg(windows)]
fn reject_windows_reparse_point(parent: &CapDir, component: &str, path: &Path) -> io::Result<()> {
    match parent.symlink_metadata(component) {
        Ok(metadata) => validate_windows_mapping_directory(&metadata, path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(workspace_directory_error(
            path,
            "inspect workspace mapping directory for reparse points",
            error,
        )),
    }
}

#[cfg(windows)]
fn validate_windows_mapping_directory(
    metadata: &cap_std::fs::Metadata,
    path: &Path,
) -> io::Result<()> {
    // FILE_ATTRIBUTE_REPARSE_POINT. Keep the numeric value local so the existing
    // windows-sys feature set does not need to expand for one stable attribute bit.
    const REPARSE_POINT_ATTRIBUTE: u32 = 0x0400;

    if metadata.file_attributes() & REPARSE_POINT_ATTRIBUTE != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "workspace mapping directory must not be a reparse point: {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

pub fn resolve_contest_target(root: &Path, contest_id: Option<&str>) -> io::Result<PathBuf> {
    match contest_id {
        Some(contest_id) => resolve_contest_path(root, contest_id),
        None => Ok(root.to_path_buf()),
    }
}

pub fn contest_path(root: &Path, contest_id: &str) -> io::Result<PathBuf> {
    validate_path_component(contest_id, "contest ID")?;
    Ok(root.join(contest_id))
}

pub fn save_metadata(destination: &Path, contest: &Contest) -> io::Result<()> {
    validate_contest_paths(contest)?;

    let atc_dir = destination.join(".atc");

    fs::create_dir_all(&atc_dir)?;

    let metadata = ContestMetadata {
        version: METADATA_VERSION,
        contest_id: contest.contest_id.clone(),
        problems: contest.problems.clone(),
    };

    let content = toml::to_string_pretty(&metadata).map_err(io::Error::other)?;

    fs::write(atc_dir.join("contest.toml"), content)?;

    Ok(())
}

pub fn load_metadata(destination: &Path) -> io::Result<Contest> {
    ensure_contest_recovery_state(destination)?;
    load_metadata_unchecked(destination)
}

fn load_metadata_unchecked(destination: &Path) -> io::Result<Contest> {
    validate_workspace_marker(destination)?;
    let path = destination.join(".atc").join("contest.toml");

    if !existing_regular_file(&path, "contest metadata")? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("contest metadata not found: {}", path.display()),
        ));
    }

    parse_contest_metadata(&fs::read_to_string(&path)?)
}

fn parse_contest_metadata(content: &str) -> io::Result<Contest> {
    let metadata: ContestMetadata = toml::from_str(content)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;

    if metadata.version != METADATA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "unsupported contest metadata version: {} (expected {METADATA_VERSION})",
                metadata.version
            ),
        ));
    }

    let contest = Contest {
        contest_id: metadata.contest_id,
        problems: metadata.problems,
    };
    validate_contest_paths(&contest)?;
    Ok(contest)
}

pub fn contest_directory_exists(destination: &Path) -> io::Result<bool> {
    existing_real_directory(destination, "contest directory")
}

pub fn ensure_contest_parent(destination: &Path) -> io::Result<()> {
    let parent = destination.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "contest destination has no parent directory: {}",
                destination.display()
            ),
        )
    })?;

    if existing_real_directory(parent, "contest parent directory")? {
        return Ok(());
    }

    match fs::create_dir(parent) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if existing_real_directory(parent, "contest parent directory")? {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "contest parent is not a real directory: {}",
                        parent.display()
                    ),
                ))
            }
        }
        Err(error) => Err(error),
    }
}

fn ensure_contest_recovery_state(destination: &Path) -> io::Result<()> {
    validate_contest_directory(destination)?;
    let directory = open_contest_destination_nofollow(destination)?;
    contest_recovery_state(destination, &directory).map(|_| ())
}

/// Serialize managed Contest replacements with Stress publication. Keep the lock file in place
/// so concurrent processes always lock the same object, including during marker creation.
pub(crate) fn lock_contest_update(destination: &Path, shared: bool) -> io::Result<fs::File> {
    let directory = open_contest_destination_nofollow(destination)?;
    lock_contest_update_in(&directory, shared)
}

fn lock_contest_update_in(directory: &CapDir, shared: bool) -> io::Result<fs::File> {
    let mut options = CapOpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .follow(FollowSymlinks::No)
        .nonblock(true);
    let file = directory
        .open_with(".atc-update.lock", &options)?
        .into_std();
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata_is_reparse(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "contest update lock is not a regular file",
        ));
    }
    let result = if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    match result {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "contest or Stress data is being updated; retry after the update",
        )),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

fn contest_recovery_state(destination: &Path, directory: &CapDir) -> io::Result<HashSet<String>> {
    inspect_contest_recovery_state(destination, directory).map_err(|error| match error {
        ContestRecoveryError::Scan(source) | ContestRecoveryError::Area { source, .. } => source,
    })
}

enum ContestRecoveryError {
    Scan(io::Error),
    Area { path: PathBuf, source: io::Error },
}

pub(crate) fn is_contest_staging_name(name: &str) -> bool {
    name.starts_with(".atc-refresh-")
        || name.starts_with(".atc-repair-")
        || name.starts_with(".atc-migrate-")
}

fn is_contest_recovery_name(name: &str) -> bool {
    name.starts_with(".atc-recovery-") || name.starts_with(".atc-aborted-")
}

fn inspect_contest_recovery_state(
    destination: &Path,
    directory: &CapDir,
) -> Result<HashSet<String>, ContestRecoveryError> {
    let mut finalized = HashSet::new();
    for entry in directory.entries().map_err(ContestRecoveryError::Scan)? {
        let entry = entry.map_err(ContestRecoveryError::Scan)?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let is_recovery = is_contest_recovery_name(&name);
        if !is_recovery && !is_contest_staging_name(&name) {
            continue;
        }
        let path = destination.join(&name);
        if let Err(source) = inspect_contest_recovery_area(directory, &name, &path, is_recovery) {
            return Err(ContestRecoveryError::Area { path, source });
        }
        if is_recovery {
            finalized.insert(name);
        }
    }
    Ok(finalized)
}

fn inspect_contest_recovery_area(
    directory: &CapDir,
    name: &str,
    path: &Path,
    is_recovery: bool,
) -> io::Result<()> {
    let recovery = open_managed_directory(directory, name, path, "contest recovery directory")?
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("contest recovery directory disappeared: {}", path.display()),
            )
        })?;
    if is_recovery {
        let read_record = |name: &str| {
            safe_file::read_regular_file_snapshot_at(&recovery, OsStr::new(name), &path.join(name))
        };
        let identity = safe_file::parse_completed_recovery(
            &read_record(safe_file::RECOVERY_INTENT)?.bytes,
            &read_record(safe_file::RECOVERY_COMPLETE)?.bytes,
        )?;
        if !identity.is_contest() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "contest recovery area has invalid ownership: {}",
                    path.display()
                ),
            ));
        }
    } else if entry_exists(&recovery, safe_file::RECOVERY_INTENT)?
        || entry_exists(&recovery, "previous-tests")?
        || entry_exists(&recovery, "previous-contest.toml")?
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("contest update requires recovery check: {}", path.display()),
        ));
    }
    Ok(())
}

fn entry_exists(directory: &CapDir, name: &str) -> io::Result<bool> {
    match directory.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn reject_nested_workspace(directory: &CapDir, path: &Path) -> io::Result<()> {
    if entry_exists(directory, WORKSPACE_CONFIG_FILE)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Workspace boundary at {}: run this command from that Workspace root with `-c <contest-id>` or `--all`",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn open_workspace_update_parent(
    root: &Path,
    directory: &CapDir,
    parent: &WorkspaceRelativePath,
) -> io::Result<Option<CapDir>> {
    let mut directory = directory.try_clone()?;
    let mut path = root.to_path_buf();
    for component in parent.components() {
        path.push(component);
        let Some(child) =
            open_managed_directory(&directory, component, &path, "workspace mapping directory")?
        else {
            return Ok(None);
        };
        reject_nested_workspace(&child, &path)?;
        directory = child;
    }
    Ok(Some(directory))
}

pub(crate) fn validate_workspace_update_target(destination: &Path) -> io::Result<()> {
    match open_contest_destination_nofollow(destination.components().as_path()) {
        Ok(directory) => reject_nested_workspace(&directory, destination),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Resolve the actual entry spelling even if the OS opens it through a case alias.
pub(crate) fn implicit_contest_name(destination: &Path) -> io::Result<String> {
    let name = destination
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "current directory has no UTF-8 directory name",
            )
        })?;
    let parent_path = destination.parent().filter(|p| !p.as_os_str().is_empty());
    let parent_path = parent_path.unwrap_or_else(|| Path::new("."));
    let parent = CapDir::open_ambient_dir(parent_path, ambient_authority())?;
    unique_contest_spelling(&parent, parent_path, name)?
        .ok_or_else(|| missing_contest_directory(destination))
}

fn contest_spellings(directory: &CapDir, id: &str) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in directory.entries()? {
        if let Some(name) = entry?
            .file_name()
            .to_str()
            .filter(|name| name.eq_ignore_ascii_case(id))
        {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

fn unique_contest_spelling(
    directory: &CapDir,
    path: &Path,
    id: &str,
) -> io::Result<Option<String>> {
    let mut names = contest_spellings(directory, id)?;
    if names.len() > 1 {
        names.sort_unstable();
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "duplicate contest ID {id:?}: case-conflicting entries in {}: {}",
                path.display(),
                names.join(", ")
            ),
        ));
    }
    Ok(names.pop())
}

pub(crate) fn has_uppercase(name: &str) -> bool {
    name.bytes().any(|byte| byte.is_ascii_uppercase())
}

pub(crate) fn infer_implicit_contest_id(destination: &Path) -> io::Result<String> {
    let name = implicit_contest_name(destination)?;
    let directory = open_contest_destination_nofollow(destination.components().as_path())?;
    infer_contest_id(&directory, destination, &name)
}

pub(crate) fn revalidate_implicit_contest_route(
    destination: &Path,
    contest_id: &str,
) -> io::Result<()> {
    validate_workspace_update_target(destination)?;
    let current = infer_implicit_contest_id(destination)?;
    validate_contest_id_match(&current, contest_id)
}

fn infer_contest_id(directory: &CapDir, path: &Path, name: &str) -> io::Result<String> {
    let metadata = if has_uppercase(name) {
        read_contest_metadata_snapshot_from(directory, path)?
    } else {
        None
    };
    infer_contest_id_from_metadata(path, name, metadata.as_ref())
}

pub(crate) fn infer_contest_id_from_metadata(
    path: &Path,
    name: &str,
    metadata: Option<&safe_file::FileSnapshot>,
) -> io::Result<String> {
    validate_path_component(name, "contest ID")?;
    if !is_safe_atcoder_id(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid contest ID: {name:?}"),
        ));
    }
    if !has_uppercase(name) {
        return Ok(name.to_owned());
    }

    let unproven = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "cannot confirm contest ownership for {}: a case-variant directory requires current metadata with a matching contest ID; verify the official contest ID and correct the directory name manually before retrying",
                path.display()
            ),
        )
    };
    let content = metadata
        .and_then(|metadata| std::str::from_utf8(&metadata.bytes).ok())
        .ok_or_else(unproven)?;
    let owner = metadata_contest_owner(content).ok_or_else(unproven)?;
    let folded = name.to_ascii_lowercase();
    if !owner.eq_ignore_ascii_case(name)
        || (standard_contest_series(&folded).is_some() && owner != folded)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "contest ID mismatch: directory {} does not match metadata contest ID {owner:?}",
                path.display()
            ),
        ));
    }
    match inspect_contest_metadata_text(content)? {
        ContestMetadataHealth::Healthy(_) => Ok(owner),
        ContestMetadataHealth::Repairable(manifest) if manifest.url_mismatches.is_empty() => {
            Ok(owner)
        }
        _ => Err(unproven()),
    }
}

pub fn inspect_contest_metadata(destination: &Path) -> io::Result<ContestMetadataHealth> {
    ensure_contest_recovery_state(destination)?;
    inspect_contest_metadata_unchecked(destination)
}

fn inspect_contest_metadata_unchecked(destination: &Path) -> io::Result<ContestMetadataHealth> {
    validate_contest_directory(destination)?;
    let marker = destination.join(".atc");

    if !existing_real_directory(&marker, "workspace marker")? {
        return Ok(ContestMetadataHealth::Missing);
    }

    let path = marker.join("contest.toml");

    if !existing_regular_file(&path, "contest metadata")? {
        return Ok(ContestMetadataHealth::Missing);
    }

    inspect_contest_metadata_text(&fs::read_to_string(&path)?)
}

fn inspect_contest_metadata_text(content: &str) -> io::Result<ContestMetadataHealth> {
    let metadata: ContestMetadata = match toml::from_str(content) {
        Ok(metadata) => metadata,
        Err(_) => {
            return Ok(match toml::from_str::<ContestMetadataHeader>(content) {
                Ok(header) if header.version != METADATA_VERSION => {
                    ContestMetadataHealth::UnsupportedVersion(header.version)
                }
                _ => ContestMetadataHealth::Invalid,
            });
        }
    };
    if metadata.version != METADATA_VERSION {
        return Ok(ContestMetadataHealth::UnsupportedVersion(metadata.version));
    }

    let contest = Contest {
        contest_id: metadata.contest_id,
        problems: metadata.problems,
    };
    validate_contest_index_components(&contest)?;
    if contest.problems.is_empty() {
        return Ok(ContestMetadataHealth::Invalid);
    }
    let manifest = RepairableContestMetadata {
        duplicate_task_ids: duplicate_task_id(&contest).is_some(),
        url_mismatches: problem_url_mismatches(&contest)?,
        contest,
    };
    if manifest.duplicate_task_ids || !manifest.url_mismatches.is_empty() {
        return Ok(ContestMetadataHealth::Repairable(manifest));
    }
    Ok(ContestMetadataHealth::Healthy(manifest.contest))
}

pub(crate) fn validate_existing_contest_identity(
    destination: &Path,
    expected_contest_id: &str,
) -> io::Result<()> {
    match inspect_contest_metadata(destination)? {
        ContestMetadataHealth::Missing => Ok(()),
        ContestMetadataHealth::Healthy(contest)
        | ContestMetadataHealth::Repairable(RepairableContestMetadata { contest, .. }) => {
            validate_contest_identity(&contest, expected_contest_id)
        }
        ContestMetadataHealth::Invalid => {
            let path = destination.join(".atc/contest.toml");
            let bytes = safe_file::read_regular_file_snapshot(&path)?.bytes;
            let content = std::str::from_utf8(&bytes).map_err(|_| unknown_contest_owner_error())?;
            let contest_id =
                metadata_contest_owner(content).ok_or_else(unknown_contest_owner_error)?;
            validate_contest_id_match(&contest_id, expected_contest_id)
        }
        ContestMetadataHealth::UnsupportedVersion(_) => Err(unknown_contest_owner_error()),
    }
}

pub(crate) fn metadata_contest_owner(content: &str) -> Option<String> {
    // Ownership is independent of the manifest schema. TOML parsing rejects duplicate keys.
    let metadata: toml::Value = toml::from_str(content).ok()?;
    Some(metadata.get("contest_id")?.as_str()?.to_owned())
}

fn validate_contest_update_lock_entry(directory: &CapDir, destination: &Path) -> io::Result<()> {
    const NAME: &str = ".atc-update.lock";
    safe_file::regular_file_exists_at(directory, OsStr::new(NAME), &destination.join(NAME))?;
    Ok(())
}

fn snapshot_tests(
    root: &CapDir,
    destination: &Path,
    name: &str,
) -> io::Result<Option<safe_file::TreeSnapshot>> {
    read_tests_snapshot(root, destination, name, safe_file::read_tree_snapshot_in)
}

fn fingerprint_tests(
    root: &CapDir,
    destination: &Path,
) -> io::Result<Option<safe_file::TreeFingerprint>> {
    read_tests_snapshot(
        root,
        destination,
        "tests",
        safe_file::read_tree_fingerprint_in,
    )
}

fn read_tests_snapshot<T>(
    root: &CapDir,
    destination: &Path,
    name: &str,
    read: impl FnOnce(&CapDir, &Path) -> io::Result<T>,
) -> io::Result<Option<T>> {
    let path = destination.join(name);
    let snapshot = open_managed_directory(root, name, &path, "tests directory")?
        .map(|tests| read(&tests, &path))
        .transpose();
    snapshot.map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot safely back up {}: {error}", path.display()),
        )
    })
}

pub(crate) fn fingerprint_contest_tests(
    destination: &Path,
) -> io::Result<Option<safe_file::TreeFingerprint>> {
    let directory = open_contest_destination_nofollow(destination)?;
    validate_contest_update_lock_entry(&directory, destination)?;
    fingerprint_tests(&directory, destination)
}

pub(crate) fn read_contest_metadata_snapshot(
    destination: &Path,
) -> io::Result<Option<safe_file::FileSnapshot>> {
    let directory = open_contest_destination_nofollow(destination)?;
    read_contest_metadata_snapshot_from(&directory, destination)
}

fn read_contest_metadata_snapshot_from(
    directory: &CapDir,
    destination: &Path,
) -> io::Result<Option<safe_file::FileSnapshot>> {
    let marker_path = destination.join(".atc");
    let Some(marker) = open_managed_directory(directory, ".atc", &marker_path, "workspace marker")?
    else {
        return Ok(None);
    };
    read_contest_metadata_snapshot_in(&marker, &marker_path)
}

fn read_contest_metadata_snapshot_in(
    marker: &CapDir,
    marker_path: &Path,
) -> io::Result<Option<safe_file::FileSnapshot>> {
    let name = OsStr::new("contest.toml");
    let path = marker_path.join(name);
    if !safe_file::regular_file_exists_at(marker, name, &path)? {
        return Ok(None);
    }
    safe_file::read_bounded_regular_file_snapshot_at(
        marker,
        name,
        &path,
        MAX_CONTEST_METADATA_BYTES,
    )
    .map(Some)
}

fn unknown_contest_owner_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "cannot confirm ownership of existing contest metadata; back it up and restore it manually before retrying",
    )
}

pub fn save_samples(destination: &Path, problem: &Problem, samples: &[Sample]) -> io::Result<()> {
    if samples.is_empty() {
        return Ok(());
    }

    validate_path_component(&problem.index, "problem index")?;

    let test_dir = destination.join("tests").join(&problem.index);

    fs::create_dir_all(&test_dir)?;

    for (i, sample) in samples.iter().enumerate() {
        let number = i + 1;

        fs::write(test_dir.join(format!("sample-{number}.in")), &sample.input)?;

        fs::write(
            test_dir.join(format!("sample-{number}.out")),
            &sample.output,
        )?;
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleFileKind {
    Input,
    Output,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleLayoutError {
    NumberGap { expected: usize, found: usize },
    MissingFile { number: usize, kind: SampleFileKind },
}

impl std::fmt::Display for SampleLayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NumberGap { expected, found } => write!(
                f,
                "sample numbers must be consecutive from 1: expected {expected}, found {found}"
            ),
            Self::MissingFile { number, kind } => {
                let extension = match kind {
                    SampleFileKind::Input => "in",
                    SampleFileKind::Output => "out",
                };
                write!(f, "sample-{number}.{extension} is missing")
            }
        }
    }
}

impl Error for SampleLayoutError {}

#[derive(Debug, Default)]
struct SampleFiles {
    input: Option<std::ffi::OsString>,
    output: Option<std::ffi::OsString>,
}

fn parse_sample_filename(name: &OsStr) -> io::Result<Option<(usize, SampleFileKind)>> {
    let Some(name) = name.to_str() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "sample directory contains a non-UTF-8 file name",
        ));
    };

    let Some(rest) = name.strip_prefix("sample-") else {
        return Ok(None);
    };

    let Some((number, extension)) = rest.rsplit_once('.') else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid sample file name: {name}"),
        ));
    };

    let number_text = number;
    let number = number_text.parse::<usize>().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid sample number in file name: {name}"),
        )
    })?;

    if number == 0 || number.to_string() != number_text {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("sample number must use its canonical positive form: {name}"),
        ));
    }

    let kind = match extension {
        "in" => SampleFileKind::Input,
        "out" => SampleFileKind::Output,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid sample file extension: {name}"),
            ));
        }
    };

    Ok(Some((number, kind)))
}

pub fn load_samples(destination: &Path, problem_index: &str) -> io::Result<Vec<Sample>> {
    validate_path_component(problem_index, "problem index")?;
    let directory = match open_contest_destination_nofollow(destination) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    load_samples_in(destination, &directory, problem_index)
}

fn open_managed_directory(
    parent: &CapDir,
    name: &str,
    path: &Path,
    kind: &str,
) -> io::Result<Option<CapDir>> {
    match parent.symlink_metadata(name) {
        Ok(metadata) => {
            open_managed_directory_with_metadata(parent, name, path, kind, metadata).map(Some)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn open_managed_directory_with_metadata(
    parent: &CapDir,
    name: &str,
    path: &Path,
    kind: &str,
    metadata: cap_std::fs::Metadata,
) -> io::Result<CapDir> {
    let validate = |metadata: cap_std::fs::Metadata| {
        if managed_metadata_is_reparse(&metadata) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{kind} is a reparse point: {}", path.display()),
            ));
        }
        if !metadata.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{kind} is not a real directory: {}", path.display()),
            ));
        }
        Ok(())
    };
    validate(metadata)?;
    let directory = parent.open_dir_nofollow(name)?;
    validate(directory.dir_metadata()?)?;
    Ok(directory)
}

#[cfg(windows)]
fn managed_metadata_is_reparse(metadata: &cap_std::fs::Metadata) -> bool {
    metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn managed_metadata_is_reparse(_metadata: &cap_std::fs::Metadata) -> bool {
    false
}

fn load_samples_in(
    destination: &Path,
    directory: &CapDir,
    problem_index: &str,
) -> io::Result<Vec<Sample>> {
    let tests_dir = destination.join("tests");
    let Some(tests) = open_managed_directory(directory, "tests", &tests_dir, "tests directory")?
    else {
        return Ok(Vec::new());
    };

    let test_dir = tests_dir.join(problem_index);
    let Some(problem_dir) =
        open_managed_directory(&tests, problem_index, &test_dir, "problem tests directory")?
    else {
        return Ok(Vec::new());
    };

    load_problem_samples(&test_dir, &problem_dir)
}

fn load_problem_samples(test_dir: &Path, problem_dir: &CapDir) -> io::Result<Vec<Sample>> {
    #[cfg(test)]
    sample_reads::record(test_dir);
    let mut samples = Vec::new();
    let read_sample = |name: &OsStr| {
        let bytes =
            safe_file::read_regular_file_snapshot_at(problem_dir, name, &test_dir.join(name))?
                .bytes;
        String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    };
    visit_problem_sample_pairs(test_dir, problem_dir, |input, output| {
        samples.push(Sample {
            input: read_sample(input)?,
            output: read_sample(output)?,
        });
        Ok(())
    })?;
    Ok(samples)
}

fn visit_problem_sample_pairs(
    test_dir: &Path,
    problem_dir: &CapDir,
    mut visit: impl FnMut(&OsStr, &OsStr) -> io::Result<()>,
) -> io::Result<usize> {
    let mut files = BTreeMap::<usize, SampleFiles>::new();

    for entry in problem_dir.entries()? {
        let entry = entry?;
        let name = entry.file_name();

        let Some((number, kind)) = parse_sample_filename(&name)? else {
            continue;
        };

        if !entry.file_type()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "sample file is not a regular file: {}",
                    test_dir.join(&name).display()
                ),
            ));
        }

        let sample = files.entry(number).or_default();

        match kind {
            SampleFileKind::Input => {
                if sample.input.replace(name).is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("duplicate sample input for sample {number}"),
                    ));
                }
            }

            SampleFileKind::Output => {
                if sample.output.replace(name).is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("duplicate sample output for sample {number}"),
                    ));
                }
            }
        }
    }

    let count = files.len();

    for (expected_number, (number, sample_files)) in (1usize..).zip(files) {
        if number != expected_number {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                SampleLayoutError::NumberGap {
                    expected: expected_number,
                    found: number,
                },
            ));
        }

        let input_name = sample_files.input.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                SampleLayoutError::MissingFile {
                    number,
                    kind: SampleFileKind::Input,
                },
            )
        })?;

        let output_name = sample_files.output.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                SampleLayoutError::MissingFile {
                    number,
                    kind: SampleFileKind::Output,
                },
            )
        })?;

        visit(&input_name, &output_name)?;
    }

    Ok(count)
}

pub fn load_verified_samples(destination: &Path, problem: &Problem) -> io::Result<Vec<Sample>> {
    verify_sample_count(load_samples(destination, &problem.index)?, problem)
}

fn open_tests_identity(
    destination: &Path,
    directory: &CapDir,
) -> io::Result<Option<(CapDir, PhysicalDirectoryIdentity)>> {
    let path = destination.join("tests");
    open_managed_directory(directory, "tests", &path, "tests directory")?
        .map(|tests| {
            let identity = opened_directory_identity(&tests, &path)?;
            Ok((tests, identity))
        })
        .transpose()
}

/// One contest-level read of every sample of `contest`, for preparing its view.
///
/// It classifies like [`inspect_tests_health`]: [`TestsHealth::Broken`] for invalid data, `Err` for an
/// unsafe entry, a sample file that changed while it was read, or another filesystem error.
/// The contest directory and `tests` are opened once without following links.
pub(crate) fn check_contest_samples(
    destination: &Path,
    contest: &Contest,
) -> io::Result<TestsHealth> {
    validate_contest_paths(contest)?;
    let directory = open_contest_destination_nofollow(destination.components().as_path())?;
    let tests_path = destination.join("tests");
    let tests = open_managed_directory(&directory, "tests", &tests_path, "tests directory")?;
    let repair = diagnosis::inspect_samples(&tests_path, tests.as_ref(), &contest.problems)
        .map_err(diagnosis::blocked_io_error)?;
    Ok(if repair.is_some() {
        TestsHealth::Broken
    } else {
        TestsHealth::Healthy
    })
}

/// Test-only count of problem sample directories whose files were read, by directory path,
/// so that tests can show which steps read the samples. Paths are under each test's own
/// temporary directory, so concurrent tests do not share entries.
#[cfg(test)]
pub(crate) mod sample_reads {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static READS: Mutex<Option<HashMap<PathBuf, usize>>> = Mutex::new(None);

    pub(crate) fn record(problem_dir: &Path) {
        let mut reads = READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *reads
            .get_or_insert_with(HashMap::new)
            .entry(problem_dir.to_path_buf())
            .or_default() += 1;
    }

    /// Reads of sample directories of contests under `root` so far.
    pub(crate) fn under(root: &Path) -> usize {
        READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or(0, |reads| {
                reads
                    .iter()
                    .filter(|(path, _)| path.starts_with(root))
                    .map(|(_, count)| count)
                    .sum()
            })
    }
}

/// Test-only counts of contest manifest snapshot reads (`test_manifest_snapshot`) and
/// snapshot parses (`ContestTaskSnapshot::contest`) made on the current thread, so tests can
/// show how often one preparation step reads and parses the manifest.
#[cfg(test)]
pub(crate) mod manifest_reads {
    use std::cell::Cell;

    thread_local! {
        static READS: Cell<usize> = const { Cell::new(0) };
        static PARSES: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn record_read() {
        READS.with(|reads| reads.set(reads.get() + 1));
    }

    pub(super) fn record_parse() {
        PARSES.with(|parses| parses.set(parses.get() + 1));
    }

    /// `(reads, parses)` on this thread so far.
    pub(crate) fn counts() -> (usize, usize) {
        (READS.with(Cell::get), PARSES.with(Cell::get))
    }
}

fn verify_sample_count(samples: Vec<Sample>, problem: &Problem) -> io::Result<Vec<Sample>> {
    if samples.len() != problem.sample_count {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "problem {} has {} local samples, but contest metadata requires {}",
                problem.index,
                samples.len(),
                problem.sample_count
            ),
        ));
    }
    Ok(samples)
}

pub(crate) fn load_test_samples(
    destination: &Path,
    contest_id: &str,
    selected: &Problem,
) -> io::Result<(Vec<Sample>, ContestTaskSnapshot)> {
    load_test_samples_with_hook(destination, contest_id, selected, || {})
}

fn load_test_samples_with_hook(
    destination: &Path,
    contest_id: &str,
    selected: &Problem,
    after_samples: impl FnOnce(),
) -> io::Result<(Vec<Sample>, ContestTaskSnapshot)> {
    let directory = open_contest_destination_nofollow(destination)?;
    let snapshot = ContestTaskSnapshot::read(destination, &directory)?;
    let problem = snapshot.problem(contest_id, &selected.index, &selected.task_id)?;
    let samples = verify_sample_count(
        load_samples_in(destination, &directory, &problem.index)?,
        &problem,
    )?;
    after_samples();

    // Managed replacements publish an intent before moving live files and keep a uniquely
    // named archive afterwards. Comparing both scans detects even a replacement that starts
    // and finishes during the read. Recheck the files for edits outside that protocol as well.
    if samples != load_samples_in(destination, &directory, &problem.index)? {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "contest data changed while loading test samples; retry the test",
        ));
    }
    snapshot.revalidate(destination)?;
    Ok((samples, snapshot))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ContestTaskSnapshot {
    directory: PhysicalDirectoryIdentity,
    marker: PhysicalDirectoryIdentity,
    recovery: HashSet<String>,
    manifest: safe_file::FileSnapshot,
}

/// Open handles used for the successful ownership check. Managed children must be
/// opened relative to these handles when that check authorizes filesystem operations.
pub(crate) struct RevalidatedContest {
    directory: CapDir,
    pub(crate) marker: CapDir,
}

impl RevalidatedContest {
    pub(crate) fn try_lock_update_shared(&self) -> io::Result<fs::File> {
        lock_contest_update_in(&self.directory, true)
    }
}

impl ContestTaskSnapshot {
    fn read(destination: &Path, directory: &CapDir) -> io::Result<Self> {
        Self::read_with_manifest_metadata(destination, directory).map(|(snapshot, _, _)| snapshot)
    }

    fn read_with_manifest_metadata(
        destination: &Path,
        directory: &CapDir,
    ) -> io::Result<(Self, fs::Metadata, CapDir)> {
        let directory_identity = opened_directory_identity(directory, destination)?;
        let recovery = contest_recovery_state(destination, directory)?;
        let (manifest, attributes, marker) = test_manifest_snapshot(destination, directory)?;
        let marker_identity = opened_directory_identity(&marker, &destination.join(".atc"))?;
        Ok((
            Self {
                directory: directory_identity,
                marker: marker_identity,
                recovery,
                manifest,
            },
            attributes,
            marker,
        ))
    }

    pub(crate) fn capture(
        destination: &Path,
        contest_id: &str,
        problem_index: &str,
        task_id: &str,
    ) -> io::Result<Self> {
        let snapshot = Self::read(
            destination,
            &open_contest_destination_nofollow(destination)?,
        )?;
        snapshot.problem(contest_id, problem_index, task_id)?;
        snapshot.revalidate(destination)?;
        Ok(snapshot)
    }

    /// Binds every problem of `problems` to one snapshot, for one view preparation step.
    /// The manifest is read and parsed once. As `capture` does for one problem, the contest ID
    /// and each problem's index and task ID must be in it, and the binding is revalidated
    /// before anything bound to it is read.
    pub(crate) fn capture_problems(
        destination: &Path,
        contest_id: &str,
        problems: &[Problem],
    ) -> io::Result<(Self, RevalidatedContest)> {
        let snapshot = Self::read(
            destination,
            &open_contest_destination_nofollow(destination)?,
        )?;
        let contest = snapshot.contest()?;
        validate_contest_identity(&contest, contest_id)?;
        for problem in problems {
            bound_problem(&contest, &problem.index, &problem.task_id)?;
        }
        let directory = snapshot.open_revalidated(destination)?;
        Ok((snapshot, directory))
    }

    pub(crate) fn capture_contest(destination: &Path, expected: &Contest) -> io::Result<Self> {
        let directory = open_contest_destination_nofollow(destination)?;
        let snapshot = Self::read(destination, &directory)?;
        if snapshot.contest()? != *expected {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "contest metadata changed while preparing execution",
            ));
        }
        snapshot.revalidate(destination)?;
        Ok(snapshot)
    }

    pub(crate) fn revalidate(&self, destination: &Path) -> io::Result<()> {
        self.open_revalidated(destination).map(|_| ())
    }

    pub(crate) fn revalidate_watch(&self, destination: &Path) -> io::Result<WatchManifestStamp> {
        self.open_revalidated_with_manifest_metadata(destination)
            .map(|(_, metadata)| WatchManifestStamp::from_metadata(&metadata))
    }

    pub(crate) fn open_revalidated(&self, destination: &Path) -> io::Result<RevalidatedContest> {
        self.open_revalidated_with_manifest_metadata(destination)
            .map(|(directories, _)| directories)
    }

    fn open_revalidated_with_manifest_metadata(
        &self,
        destination: &Path,
    ) -> io::Result<(RevalidatedContest, fs::Metadata)> {
        let directory = open_contest_destination_nofollow(destination.components().as_path())?;
        let (current, attributes, marker) =
            Self::read_with_manifest_metadata(destination, &directory)?;
        if *self == current {
            return Ok((RevalidatedContest { directory, marker }, attributes));
        }
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "contest data or task changed during the operation; reopen the contest and retry",
        ))
    }

    fn contest(&self) -> io::Result<Contest> {
        #[cfg(test)]
        manifest_reads::record_parse();
        parse_contest_metadata(
            std::str::from_utf8(&self.manifest.bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
        )
    }

    fn problem(&self, contest_id: &str, index: &str, task_id: &str) -> io::Result<Problem> {
        let contest = self.contest()?;
        validate_contest_identity(&contest, contest_id)?;
        bound_problem(&contest, index, task_id).cloned()
    }
}

fn bound_problem<'a>(contest: &'a Contest, index: &str, task_id: &str) -> io::Result<&'a Problem> {
    contest
        .problems
        .iter()
        .find(|problem| problem.index == index && problem.task_id == task_id)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Interrupted,
                format!("task for problem {index} changed; reopen the contest and retry"),
            )
        })
}

fn test_manifest_snapshot(
    destination: &Path,
    directory: &CapDir,
) -> io::Result<(safe_file::FileSnapshot, fs::Metadata, CapDir)> {
    #[cfg(test)]
    manifest_reads::record_read();
    let marker_path = destination.join(".atc");
    let marker = open_managed_directory(directory, ".atc", &marker_path, "workspace marker")?
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("workspace marker not found: {}", marker_path.display()),
            )
        })?;
    let (snapshot, metadata) = safe_file::read_bounded_regular_file_snapshot_with_metadata_at(
        &marker,
        OsStr::new("contest.toml"),
        &marker_path.join("contest.toml"),
        MAX_CONTEST_METADATA_BYTES,
    )?;
    Ok((snapshot, metadata, marker))
}

pub fn inspect_tests_health(destination: &Path, contest: &Contest) -> io::Result<TestsHealth> {
    validate_contest_paths(contest)?;

    for problem in &contest.problems {
        match load_samples(destination, &problem.index) {
            Ok(samples) if samples.len() == problem.sample_count => {}
            Ok(_) => return Ok(TestsHealth::Broken),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                return Ok(TestsHealth::Broken);
            }
            Err(error) => return Err(error),
        }
    }

    Ok(TestsHealth::Healthy)
}

pub fn create_source_file(
    destination: &Path,
    name: &str,
    language: Language,
    template: &str,
) -> io::Result<PathBuf> {
    let path = source_file_path(destination, name, language)?;

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;

    file.write_all(template.as_bytes())?;

    Ok(path)
}

pub(crate) fn source_file_path(
    destination: &Path,
    name: &str,
    language: Language,
) -> io::Result<PathBuf> {
    validate_path_component(name, "source name")?;

    Ok(destination.join(format!("{}.{}", name, language.extension())))
}

/// What [`check_source_file`] found for a source name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceFileCheck {
    /// A file that may be recognized and run as this source.
    Runnable,
    /// No such file. For an alternate source this also covers an entry whose exact
    /// spelling differs (a case variant on a volume that ignores case).
    Missing,
    /// An alternate source that is the file a Stress helper path of some label opens.
    StressHelper,
}

/// Checks the source `name` directly in the Contest directory `destination` when a save is
/// recognized and again right before it runs. `labels` are the problem labels `name` was
/// read under.
///
/// - A primary source keeps its historical check, `Path::is_file`, which follows links.
/// - An alternate source must be a regular file (not a symlink, reparse point, directory, or
///   other entry type; `Err` otherwise), opened without following links from the Contest
///   directory, spelled exactly `name` in the directory listing even where the filesystem
///   ignores case, and not the file that a Stress helper path (`<label>_gen.py`,
///   `<label>_brute.py`) of any label reaches. On a volume that ignores case, `A.2_GEN.py`
///   parses as a named source of `A` but is what Stress opens as the generator of `A.2`.
///   The comparison uses file identity (`safe_file::RegularFileId`), so a volume that
///   respects case keeps both files, and hard links or a link at the Helper path count as
///   the same file. Each Helper path is looked up once (Unix: `stat`, never an open, so a
///   FIFO cannot block; Windows: an attribute-only handle); the candidate is opened at most
///   once, without following links and without blocking. Identification errors are `Err`.
///
/// The result describes the moment of the check. The compiler or interpreter later opens
/// the path by name; a replacement in between is not detected.
pub(crate) fn check_source_file<'l>(
    destination: &Path,
    labels: impl IntoIterator<Item = &'l str>,
    name: &SourceName,
) -> io::Result<SourceFileCheck> {
    let path = destination.join(name.file_name());
    if name.is_primary() {
        return Ok(if path.is_file() {
            SourceFileCheck::Runnable
        } else {
            SourceFileCheck::Missing
        });
    }
    let file_name = OsStr::new(name.file_name());
    let directory = open_contest_destination_nofollow(destination)?;
    if !safe_file::regular_file_exists_at(&directory, file_name, &path)? {
        return Ok(SourceFileCheck::Missing);
    }
    let mut spelled_exactly = false;
    for entry in directory.entries()? {
        if entry?.file_name() == file_name {
            spelled_exactly = true;
            break;
        }
    }
    if !spelled_exactly {
        return Ok(SourceFileCheck::Missing);
    }
    if name.language() == Language::Python {
        // Each Helper path is looked up once. The candidate is opened at most once per
        // check, when the first existing Helper needs comparing.
        let mut candidate = None;
        for label in labels {
            for suffix in [
                crate::stress::GENERATOR_FILE_SUFFIX,
                crate::stress::BRUTE_FILE_SUFFIX,
            ] {
                let helper = destination.join(format!("{label}{suffix}"));
                let Some(helper) = safe_file::followed_regular_file_id(&helper)? else {
                    continue;
                };
                if candidate.is_none() {
                    candidate = Some(safe_file::regular_file_id_at(&directory, file_name, &path)?);
                }
                if candidate
                    .as_ref()
                    .expect("candidate identity was loaded")
                    .is_same_file(&helper)?
                {
                    return Ok(SourceFileCheck::StressHelper);
                }
            }
        }
    }
    Ok(SourceFileCheck::Runnable)
}

pub fn create_source_files(
    destination: &Path,
    problems: &[Problem],
    language: Language,
    template: &str,
) -> io::Result<()> {
    for problem in problems {
        match create_source_file(destination, &problem.index, language, template) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }

    Ok(())
}

pub(crate) fn validate_path_component(value: &str, kind: &str) -> io::Result<()> {
    let contains_path_separator = value.contains('/') || value.contains('\\');

    let mut components = Path::new(value).components();
    let is_single_normal_component = matches!(
        components.next(),
        Some(Component::Normal(component)) if component == OsStr::new(value)
    ) && components.next().is_none();

    if is_single_normal_component
        && !contains_path_separator
        && is_safe_portable_path_component(value)
    {
        return Ok(());
    }

    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("invalid {kind} for a file name: {value:?}"),
    ))
}

fn invalid_workspace_path(value: &str, component: Option<&str>, reason: &'static str) -> io::Error {
    let message = match component {
        Some(component) => {
            format!("invalid workspace path component {component:?} in {value:?}: {reason}")
        }
        None => format!("invalid workspace path {value:?}: {reason}"),
    };

    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub(crate) fn validate_workspace_path_component(component: &str) -> Result<(), &'static str> {
    if component.is_empty() {
        return Err("components must not be empty");
    }
    if matches!(component, "." | "..") {
        return Err("components must not be `.` or `..`");
    }
    if component.contains(['/', '\\']) {
        return Err("`/` is the only separator and cannot appear inside a component");
    }
    if component
        .chars()
        .any(|character| character <= '\u{1f}' || r#"<>:\"|?*"#.contains(character))
    {
        return Err("component contains a character that is not portable to Windows");
    }
    if component.ends_with([' ', '.']) {
        return Err("components must not end with a space or period");
    }

    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) || matches!(
        // Windows recognizes the ISO-8859-1 superscript digits as COM/LPT
        // device-number aliases as well.
        stem.as_str(),
        "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "COM¹"
            | "COM²"
            | "COM³"
    ) || matches!(
        stem.as_str(),
        "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "LPT¹"
            | "LPT²"
            | "LPT³"
    ) {
        return Err("component uses a reserved Windows device name");
    }

    Ok(())
}

fn is_safe_portable_path_component(value: &str) -> bool {
    validate_workspace_path_component(value).is_ok()
}

fn problem_url_mismatches(contest: &Contest) -> io::Result<HashSet<String>> {
    let mut mismatches = HashSet::new();

    for problem in &contest.problems {
        if !is_safe_atcoder_id(&problem.task_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "contest metadata contains an unsafe task ID: {:?}",
                    problem.task_id
                ),
            ));
        }

        let parsed = reqwest::Url::parse(&problem.url).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "contest metadata contains an unsafe problem URL: {:?}",
                    problem.url
                ),
            )
        })?;
        let url_is_safe = parsed.scheme() == "https"
            && parsed.host_str() == Some("atcoder.jp")
            && parsed.port().is_none()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.path().starts_with("/contests/")
            && parsed.path().contains("/tasks/");
        if !url_is_safe {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "contest metadata contains an unsafe problem URL: {:?}",
                    problem.url
                ),
            ));
        }

        let expected_url = format!(
            "https://atcoder.jp/contests/{}/tasks/{}",
            contest.contest_id, problem.task_id
        );
        if problem.url != expected_url {
            mismatches.insert(problem.index.clone());
        }
    }

    Ok(mismatches)
}

pub(crate) fn is_safe_atcoder_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn standard_contest_series(id: &str) -> Option<&'static str> {
    ["abc", "arc", "agc", "ahc"].into_iter().find(|prefix| {
        id.strip_prefix(prefix).is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        })
    })
}

fn validate_contest_index_components(contest: &Contest) -> io::Result<()> {
    validate_path_component(&contest.contest_id, "contest ID")?;
    let mut problem_indices = HashSet::new();
    for problem in &contest.problems {
        validate_problem_index(&problem.index)?;
        if !problem_indices.insert(problem.index.to_ascii_lowercase()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "duplicate problem index ignoring ASCII case: {:?}",
                    problem.index
                ),
            ));
        }
    }
    Ok(())
}

fn duplicate_task_id(contest: &Contest) -> Option<&str> {
    let mut task_ids = HashSet::new();
    contest
        .problems
        .iter()
        .map(|problem| problem.task_id.as_str())
        .find(|task_id| !task_ids.insert(*task_id))
}

fn validate_contest_path_components(contest: &Contest) -> io::Result<()> {
    validate_contest_index_components(contest)?;
    if let Some(task_id) = duplicate_task_id(contest) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("duplicate task ID: {task_id:?}"),
        ));
    }
    Ok(())
}

pub fn validate_contest_paths(contest: &Contest) -> io::Result<()> {
    validate_contest_path_components(contest)?;
    if contest.problems.is_empty() || !problem_url_mismatches(contest)?.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "contest metadata is not an authoritative non-empty AtCoder task manifest",
        ));
    }
    Ok(())
}

pub(crate) fn validate_problem_index(problem_index: &str) -> io::Result<()> {
    validate_path_component(problem_index, "problem index")
}

pub fn validate_contest_identity(contest: &Contest, expected_contest_id: &str) -> io::Result<()> {
    validate_contest_id_match(&contest.contest_id, expected_contest_id)
}

fn validate_contest_id_match(contest_id: &str, expected_contest_id: &str) -> io::Result<()> {
    validate_path_component(expected_contest_id, "contest ID")?;

    if contest_id == expected_contest_id {
        return Ok(());
    }

    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "contest ID mismatch: requested {expected_contest_id:?}, but metadata contains {contest_id:?}"
        ),
    ))
}

fn validate_contest_directory(destination: &Path) -> io::Result<()> {
    if existing_real_directory(destination, "contest directory")? {
        return Ok(());
    }

    Err(missing_contest_directory(destination))
}

pub(crate) fn missing_contest_directory(destination: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("contest directory not found: {}", destination.display()),
    )
}

pub fn validate_workspace_marker(destination: &Path) -> io::Result<()> {
    validate_contest_directory(destination)?;

    let marker = destination.join(".atc");

    if existing_real_directory(&marker, "workspace marker")? {
        return Ok(());
    }

    Err(missing_workspace_marker(&marker))
}

fn missing_workspace_marker(marker: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("workspace marker not found: {}", marker.display()),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PhysicalDirectoryIdentity {
    #[cfg(unix)]
    Unix { device: u64, inode: u64 },
    #[cfg(windows)]
    Windows {
        volume_serial_number: u32,
        file_index: u64,
    },
    #[cfg(not(any(unix, windows)))]
    Other { canonical_path: PathBuf },
}

pub(crate) fn contest_directory_identity(
    destination: &Path,
) -> io::Result<PhysicalDirectoryIdentity> {
    let directory = open_contest_destination_nofollow(destination.components().as_path())?;
    opened_directory_identity(&directory, destination)
}

#[cfg(unix)]
fn open_contest_destination_nofollow(destination: &Path) -> io::Result<CapDir> {
    use std::os::unix::fs::OpenOptionsExt as _;

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(destination)?;
    if !file.metadata()?.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "contest directory is not a real directory: {}",
                destination.display()
            ),
        ));
    }
    Ok(CapDir::from_std_file(file))
}

#[cfg(windows)]
fn open_contest_destination_nofollow(destination: &Path) -> io::Result<CapDir> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(destination)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "contest directory is a reparse point: {}",
                destination.display()
            ),
        ));
    }
    if !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "contest directory is not a real directory: {}",
                destination.display()
            ),
        ));
    }
    Ok(CapDir::from_std_file(file))
}

#[cfg(not(any(unix, windows)))]
fn open_contest_destination_nofollow(destination: &Path) -> io::Result<CapDir> {
    let directory = CapDir::open_ambient_dir(destination, ambient_authority())?;
    if !directory.dir_metadata()?.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "contest directory is not a real directory: {}",
                destination.display()
            ),
        ));
    }
    Ok(directory)
}

#[cfg(unix)]
pub(crate) fn opened_directory_identity(
    directory: &CapDir,
    _destination: &Path,
) -> io::Result<PhysicalDirectoryIdentity> {
    use std::os::unix::fs::MetadataExt as _;

    let metadata = directory.try_clone()?.into_std_file().metadata()?;
    Ok(PhysicalDirectoryIdentity::Unix {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

#[cfg(windows)]
pub(crate) fn opened_directory_identity(
    directory: &CapDir,
    _destination: &Path,
) -> io::Result<PhysicalDirectoryIdentity> {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let file = directory.try_clone()?.into_std_file();
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` keeps the handle valid for the call and `information` points to writable
    // storage of the exact structure required by Win32.
    if unsafe {
        GetFileInformationByHandle(file.as_raw_handle(), std::ptr::from_mut(&mut information))
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let file_index =
        (u64::from(information.nFileIndexHigh) << 32) | u64::from(information.nFileIndexLow);
    Ok(PhysicalDirectoryIdentity::Windows {
        volume_serial_number: information.dwVolumeSerialNumber,
        file_index,
    })
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn opened_directory_identity(
    _directory: &CapDir,
    destination: &Path,
) -> io::Result<PhysicalDirectoryIdentity> {
    Ok(PhysicalDirectoryIdentity::Other {
        canonical_path: fs::canonicalize(destination)?,
    })
}

fn changed_contest_destination_error(destination: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        format!(
            "contest destination changed while opening workspace state: {}",
            destination.display()
        ),
    )
}

fn validate_workspace_marker_in_opened_directory(
    destination: &Path,
    directory: &CapDir,
) -> io::Result<()> {
    let marker_path = destination.join(".atc");
    let metadata = match directory.symlink_metadata(".atc") {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("workspace marker not found: {}", marker_path.display()),
            ));
        }
        Err(error) => return Err(error),
    };

    #[cfg(windows)]
    if metadata.file_attributes() & 0x400 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "workspace marker is a reparse point: {}",
                marker_path.display()
            ),
        ));
    }
    if !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "workspace marker is not a real directory: {}",
                marker_path.display()
            ),
        ));
    }
    Ok(())
}

fn open_validated_contest_destination_with_hook(
    destination: &Path,
    after_validation: impl FnOnce() -> io::Result<()>,
) -> io::Result<CapDir> {
    // Open the boundary first so marker validation is relative to a pinned physical directory,
    // rather than validating one path target and opening another. If opening fails, retain the
    // existing contest-directory error policy where it can provide the more specific error.
    let expected_directory = match open_contest_destination_nofollow(destination) {
        Ok(directory) => directory,
        Err(open_error) => match validate_contest_directory(destination) {
            Ok(()) => return Err(open_error),
            Err(validation_error) => return Err(validation_error),
        },
    };
    let expected_identity = opened_directory_identity(&expected_directory, destination)?;
    validate_workspace_marker_in_opened_directory(destination, &expected_directory)?;
    drop(expected_directory);

    after_validation()?;

    // Reopen the path and compare the physical directory, so only the directory whose marker was
    // validated can become the capability used by the caller.
    let opened_directory = open_contest_destination_nofollow(destination)?;
    if opened_directory_identity(&opened_directory, destination)? != expected_identity {
        return Err(changed_contest_destination_error(destination));
    }
    Ok(opened_directory)
}

pub(crate) fn open_validated_contest_destination_after(
    destination: &Path,
    after_validation: impl FnOnce() -> io::Result<()>,
) -> io::Result<CapDir> {
    open_validated_contest_destination_with_hook(destination, after_validation)
}

pub fn validate_refresh_destination(
    cwd: &Path,
    contest_id: &str,
    allow_missing_marker: bool,
) -> std::io::Result<()> {
    validate_path_component(contest_id, "contest ID")?;
    validate_contest_directory(cwd)?;

    let marker = cwd.join(".atc");
    if !existing_real_directory(&marker, "workspace marker")? && !allow_missing_marker {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("workspace marker not found: {}", marker.display()),
        ));
    }

    let directory_name = cwd.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "current directory has no directory name",
        )
    })?;

    if let Some(name) = directory_name
        .to_str()
        .filter(|name| name != &contest_id && name.eq_ignore_ascii_case(contest_id))
    {
        let metadata = read_contest_metadata_snapshot(cwd)?;
        let owner = infer_contest_id_from_metadata(cwd, name, metadata.as_ref())?;
        return validate_contest_id_match(&owner, contest_id);
    }
    if directory_name != OsStr::new(contest_id) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("current directory is not {contest_id}: {}", cwd.display()),
        ));
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContestDataReplacement {
    MetadataOnly,
    TestsOnly,
    MetadataAndTests,
}

pub(crate) fn preflight_tests_update(
    destination: &Path,
    contest: &Contest,
    retain_tests: bool,
) -> io::Result<()> {
    validate_contest_directory(destination)?;
    validate_contest_paths(contest)?;

    let tests = destination.join("tests");
    if !existing_real_directory(&tests, "existing tests path")? {
        return Ok(());
    }

    validate_existing_owned_tests(destination, contest)?;
    if retain_tests {
        validate_refresh_owned_tests(&tests, &problem_indices(contest))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn replace_contest_data(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
    replacement: ContestDataReplacement,
) -> io::Result<()> {
    let expected_metadata =
        safe_file::read_optional_regular_file_snapshot(&destination.join(".atc/contest.toml"))?;
    replace_contest_data_with_snapshot(
        destination,
        staging,
        allow_missing_marker,
        replacement,
        expected_metadata,
    )
}

pub(crate) fn replace_contest_data_with_snapshot(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
    replacement: ContestDataReplacement,
    expected_metadata: Option<safe_file::FileSnapshot>,
) -> io::Result<()> {
    replace_contest_data_with_hooks_and_snapshot(
        destination,
        staging,
        allow_missing_marker,
        replacement,
        expected_metadata,
        || {},
        || {},
        || {},
    )
}

#[cfg(test)]
pub fn replace_refresh_data(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
) -> io::Result<()> {
    let expected_metadata =
        safe_file::read_optional_regular_file_snapshot(&destination.join(".atc/contest.toml"))?;
    replace_refresh_data_with_snapshot(
        destination,
        staging,
        allow_missing_marker,
        expected_metadata,
        |_| Ok(()),
        UpdateCancellation::default(),
    )
}

pub(crate) fn replace_refresh_data_with_snapshot(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
    expected_metadata: Option<safe_file::FileSnapshot>,
    validate_update: impl FnOnce(Option<&safe_file::TreeSnapshot>) -> io::Result<()>,
    cancellation: UpdateCancellation<'_>,
) -> io::Result<()> {
    let staging = safe_file::PreservedTempDir::new(staging);
    let staged_contest = match load_metadata(staging.path()) {
        Ok(contest) => contest,
        Err(error) => return Err(refresh_update_error(staging, error, Vec::new())),
    };
    if let Err(error) = validate_existing_contest_identity(destination, &staged_contest.contest_id)
    {
        return Err(refresh_update_error(staging, error, Vec::new()));
    }
    replace_refresh_data_with_cleanup_hook_and_snapshot(
        destination,
        staging.into_temp_dir(),
        allow_missing_marker,
        || {},
        || {},
        || {},
        || {},
        expected_metadata,
        validate_update,
        cancellation,
    )
}

#[cfg(test)]
fn replace_contest_data_with_hooks(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
    replacement: ContestDataReplacement,
    before_tests_backup: impl FnOnce(),
    before_tests_install: impl FnOnce(),
    before_recovery_cleanup: impl FnOnce(),
) -> io::Result<()> {
    let expected_metadata =
        safe_file::read_optional_regular_file_snapshot(&destination.join(".atc/contest.toml"))?;
    replace_contest_data_with_hooks_and_snapshot(
        destination,
        staging,
        allow_missing_marker,
        replacement,
        expected_metadata,
        before_tests_backup,
        before_tests_install,
        before_recovery_cleanup,
    )
}

fn replace_contest_data_with_hooks_and_snapshot(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
    replacement: ContestDataReplacement,
    expected_metadata: Option<safe_file::FileSnapshot>,
    before_tests_backup: impl FnOnce(),
    before_tests_install: impl FnOnce(),
    before_recovery_cleanup: impl FnOnce(),
) -> io::Result<()> {
    match replacement {
        ContestDataReplacement::MetadataOnly => replace_metadata_only(
            destination,
            staging,
            allow_missing_marker,
            expected_metadata,
            || Ok(()),
        ),
        ContestDataReplacement::TestsOnly => replace_tests_only_with_hooks(
            destination,
            staging,
            allow_missing_marker,
            expected_metadata,
            before_tests_backup,
            before_tests_install,
            before_recovery_cleanup,
        ),
        ContestDataReplacement::MetadataAndTests => {
            replace_refresh_data_with_cleanup_hook_and_snapshot(
                destination,
                staging,
                allow_missing_marker,
                before_tests_backup,
                before_tests_install,
                before_recovery_cleanup,
                || {},
                expected_metadata,
                |_| Ok(()),
                UpdateCancellation::default(),
            )
        }
    }
}

pub(crate) fn replace_metadata_only(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
    expected_metadata: Option<safe_file::FileSnapshot>,
    validate_retained_tests: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let staging = safe_file::PreservedTempDir::new(staging);
    validate_contest_directory(destination)?;
    let _update_lock = lock_contest_update(destination, false)?;
    ensure_contest_recovery_state(destination)?;

    let staging_root = staging.path();
    let destination_marker = destination.join(".atc");
    let destination_metadata = destination_marker.join("contest.toml");
    let staged_metadata = staging_root.join(".atc/contest.toml");
    let backup_metadata = staging_root.join("previous-contest.toml");

    let had_destination_marker = existing_real_directory(&destination_marker, "workspace marker")?;
    if !had_destination_marker && !allow_missing_marker {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "workspace marker not found: {}",
                destination_marker.display()
            ),
        ));
    }
    if !existing_regular_file(&staged_metadata, "staged metadata path")? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("staged metadata not found: {}", staged_metadata.display()),
        ));
    }
    let had_destination_metadata = had_destination_marker
        && existing_regular_file(&destination_metadata, "existing metadata path")?;
    if safe_file::read_optional_regular_file_snapshot(&destination_metadata)? != expected_metadata {
        return Err(changed_contest_metadata_error());
    }
    let staged_contest = load_metadata(staging_root)?;
    preflight_tests_update(destination, &staged_contest, true)
        .map_err(|error| preserved_staging_error(staging_root, error))?;
    let staged_snapshot = safe_file::read_regular_file_snapshot(&staged_metadata)?;
    let recovery_identity =
        safe_file::RecoveryIdentity::new("contest", &staged_contest.contest_id, None);
    safe_file::write_recovery_intent(staging_root, &recovery_identity)?;
    if had_destination_metadata {
        if let Err(error) = safe_file::rename_noclobber(&destination_metadata, &backup_metadata) {
            let unchanged = validate_metadata_snapshot(&destination_metadata, &expected_metadata)
                .and_then(|()| validate_file_snapshot(&staged_metadata, &staged_snapshot))
                .and_then(|()| safe_file::require_absent(&backup_metadata));
            return Err(finish_failed_contest_start(
                staging,
                error,
                &recovery_identity,
                unchanged,
            ));
        }
        if safe_file::read_regular_file_snapshot(&backup_metadata)
            .ok()
            .as_ref()
            != expected_metadata.as_ref()
        {
            let rollback_errors =
                safe_file::rename_noclobber(&backup_metadata, &destination_metadata)
                    .err()
                    .map(|error| format!("failed to restore changed metadata: {error}"))
                    .into_iter()
                    .collect();
            return Err(refresh_update_error(
                staging,
                changed_contest_metadata_error(),
                rollback_errors,
            ));
        }
    }

    let created_destination_marker = if had_destination_marker {
        false
    } else if let Err(error) = fs::create_dir(&destination_marker) {
        return Err(error);
    } else {
        true
    };

    if let Err(error) = safe_file::rename_noclobber(&staged_metadata, &destination_metadata) {
        let mut rollback_errors = Vec::new();
        if had_destination_metadata
            && let Err(rollback_error) =
                safe_file::rename_noclobber(&backup_metadata, &destination_metadata)
        {
            rollback_errors.push(format!(
                "failed to restore metadata {}: {rollback_error}",
                destination_metadata.display()
            ));
        }
        if created_destination_marker
            && let Err(rollback_error) = fs::remove_dir(&destination_marker)
        {
            rollback_errors.push(format!(
                "failed to remove new workspace marker {}: {rollback_error}",
                destination_marker.display()
            ));
        }
        if !had_destination_metadata && rollback_errors.is_empty() {
            let unchanged = validate_metadata_snapshot(&destination_metadata, &expected_metadata)
                .and_then(|()| validate_file_snapshot(&staged_metadata, &staged_snapshot))
                .and_then(|()| safe_file::require_absent(&backup_metadata));
            return Err(finish_failed_contest_start(
                staging,
                error,
                &recovery_identity,
                unchanged,
            ));
        }
        return Err(refresh_update_error(staging, error, rollback_errors));
    }

    if let Err(error) = validate_retained_tests() {
        let recovery_path = staging.keep();
        return Err(io::Error::new(
            error.kind(),
            format!(
                "contest repair installed new data, but retained samples could not be verified: {error}; recovery data kept at {}",
                recovery_path.display()
            ),
        ));
    }
    let recovery_path = staging.path().to_path_buf();
    if let Err(error) = complete_contest_staging(
        staging,
        false,
        had_destination_metadata,
        false,
        &HashSet::new(),
        None,
        expected_metadata.as_ref(),
        &recovery_identity,
    ) {
        return Err(io::Error::new(
            error.kind(),
            format!(
                "contest metadata installed, but recovery completion failed: {error}; recovery data kept at {}",
                recovery_path.display()
            ),
        ));
    }
    Ok(())
}

fn replace_tests_only_with_hooks(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
    expected_metadata: Option<safe_file::FileSnapshot>,
    before_tests_backup: impl FnOnce(),
    before_tests_install: impl FnOnce(),
    before_recovery_cleanup: impl FnOnce(),
) -> io::Result<()> {
    let staging = safe_file::PreservedTempDir::new(staging);
    validate_contest_directory(destination)?;
    let _update_lock = lock_contest_update(destination, false)?;
    ensure_contest_recovery_state(destination)?;

    let staging_root = staging.path().to_path_buf();
    let destination_marker = destination.join(".atc");
    if !existing_real_directory(&destination_marker, "workspace marker")? && !allow_missing_marker {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "workspace marker not found: {}",
                destination_marker.display()
            ),
        ));
    }

    let destination_tests = destination.join("tests");
    let staged_tests = staging_root.join("tests");
    let backup_tests = staging_root.join("previous-tests");
    let staged_contest = load_metadata(&staging_root)?;
    validate_metadata_snapshot(&destination_marker.join("contest.toml"), &expected_metadata)?;
    validate_live_tests_manifest(destination, &staged_contest)?;
    let had_destination_tests = existing_real_directory(&destination_tests, "existing tests path")?;
    let has_staged_tests = existing_real_directory(&staged_tests, "staged tests path")?;
    let owned_problem_indices = if had_destination_tests {
        validate_existing_owned_tests(destination, &staged_contest)?
    } else {
        HashSet::new()
    };
    let previous_tests_snapshot = if had_destination_tests {
        Some(safe_file::read_tree_snapshot(&destination_tests)?)
    } else {
        None
    };
    let staged_tests_snapshot = if has_staged_tests {
        Some(safe_file::read_tree_snapshot(&staged_tests)?)
    } else {
        None
    };

    let recovery_identity =
        safe_file::RecoveryIdentity::new("contest", &staged_contest.contest_id, None);
    safe_file::write_recovery_intent(&staging_root, &recovery_identity)?;

    let rollback = |staging, original, new_tests_moved, old_tests_moved| {
        let mut errors = rollback_tests(
            &destination_tests,
            &staged_tests,
            &backup_tests,
            new_tests_moved,
            old_tests_moved,
        );
        if errors.is_empty() {
            let restored =
                validate_restored_tests(&destination_tests, previous_tests_snapshot.as_ref())
                    .and_then(|()| {
                        validate_restored_tests(&staged_tests, staged_tests_snapshot.as_ref())
                    })
                    .and_then(|()| validate_restored_tests(&backup_tests, None))
                    .and_then(|()| validate_restored_test_bindings(destination, &staged_contest));
            match restored {
                Ok(()) => {
                    return complete_aborted_contest_update(staging, original, &recovery_identity);
                }
                Err(error) => errors.push(format!("could not verify the restored state: {error}")),
            }
        }
        refresh_update_error(staging, original, errors)
    };

    before_tests_backup();
    if had_destination_tests {
        if let Err(error) = safe_file::rename_noclobber(&destination_tests, &backup_tests) {
            return Err(rollback(staging, error, false, false));
        }
        if let Err(error) = validate_refresh_owned_tests(&backup_tests, &owned_problem_indices)
            .and_then(|()| {
                validate_previous_tests_snapshot(
                    &backup_tests,
                    previous_tests_snapshot.as_ref().unwrap(),
                )
            })
        {
            return Err(rollback(staging, error, false, true));
        }
    }

    before_tests_install();
    if let Err(error) =
        validate_metadata_snapshot(&destination_marker.join("contest.toml"), &expected_metadata)
            .and_then(|()| validate_live_tests_manifest(destination, &staged_contest))
    {
        return Err(rollback(staging, error, false, had_destination_tests));
    }
    if has_staged_tests
        && let Err(error) = safe_file::rename_noclobber(&staged_tests, &destination_tests)
    {
        return Err(rollback(staging, error, false, had_destination_tests));
    }

    before_recovery_cleanup();
    if let Err(error) =
        validate_metadata_snapshot(&destination_marker.join("contest.toml"), &expected_metadata)
            .and_then(|()| validate_live_tests_manifest(destination, &staged_contest))
    {
        return Err(rollback(
            staging,
            error,
            has_staged_tests,
            had_destination_tests,
        ));
    }
    if had_destination_tests
        && let Err(error) = validate_refresh_owned_tests(&backup_tests, &owned_problem_indices)
            .and_then(|()| {
                validate_previous_tests_snapshot(
                    &backup_tests,
                    previous_tests_snapshot.as_ref().unwrap(),
                )
            })
    {
        let kind = error.kind();
        let recovery_path = staging.keep();
        return Err(io::Error::new(
            kind,
            format!(
                "tests replacement installed new data, but the previous tests changed before cleanup: {error}; recovery data kept at {}",
                recovery_path.display()
            ),
        ));
    }

    let recovery_path = staging.path().to_path_buf();
    if let Err(error) = complete_contest_staging(
        staging,
        had_destination_tests,
        false,
        true,
        &owned_problem_indices,
        previous_tests_snapshot.as_ref(),
        None,
        &recovery_identity,
    ) {
        return Err(io::Error::new(
            error.kind(),
            format!(
                "tests replacement installed new data, but recovery completion failed: {error}; recovery data kept at {}",
                recovery_path.display()
            ),
        ));
    }
    Ok(())
}

fn validate_live_tests_manifest(destination: &Path, staged_contest: &Contest) -> io::Result<()> {
    match inspect_contest_metadata_unchecked(destination)? {
        ContestMetadataHealth::Healthy(current) if current == *staged_contest => Ok(()),
        _ => Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "live contest metadata changed during tests replacement; retry repair",
        )),
    }
}

fn validate_restored_tests(
    path: &Path,
    expected: Option<&safe_file::TreeSnapshot>,
) -> io::Result<()> {
    if let Some(expected) = expected {
        return validate_previous_tests_snapshot(path, expected);
    }
    safe_file::require_absent(path)
}

fn validate_restored_test_bindings(destination: &Path, expected: &Contest) -> io::Result<()> {
    let live = load_metadata_unchecked(destination)?;
    // A comment or title edit does not change which task owns a directory of tests.
    if live.contest_id == expected.contest_id
        && live.problems.len() == expected.problems.len()
        && live
            .problems
            .iter()
            .zip(&expected.problems)
            .all(|(live, expected)| {
                live.index == expected.index
                    && live.task_id == expected.task_id
                    && live.sample_count == expected.sample_count
            })
    {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::Interrupted,
        "contest task bindings changed during rollback",
    ))
}

fn complete_aborted_contest_update(
    staging: safe_file::PreservedTempDir,
    original: io::Error,
    identity: &safe_file::RecoveryIdentity,
) -> io::Error {
    let root = staging.path().to_path_buf();
    let result = contest_staging_archive(&root, ".atc-aborted-")
        .and_then(|archive| safe_file::complete_recovery(staging, &archive, identity));
    let message = match result {
        Ok(archive) => format!(
            "contest data update failed and was rolled back: {original}; attempted data kept at {}",
            archive.display()
        ),
        Err(error) => format!(
            "contest data update failed and was rolled back: {original}; could not finalize recovery at {}: {error}",
            root.display()
        ),
    };
    io::Error::new(original.kind(), message)
}

fn finish_failed_contest_start(
    staging: safe_file::PreservedTempDir,
    original: io::Error,
    identity: &safe_file::RecoveryIdentity,
    unchanged: io::Result<()>,
) -> io::Error {
    match unchanged {
        Ok(()) => complete_aborted_contest_update(staging, original, identity),
        Err(check) => refresh_update_error(
            staging,
            original,
            vec![format!("could not verify unchanged data: {check}")],
        ),
    }
}

fn validate_file_snapshot(path: &Path, expected: &safe_file::FileSnapshot) -> io::Result<()> {
    if &safe_file::read_regular_file_snapshot(path)? == expected {
        return Ok(());
    }
    Err(changed_contest_metadata_error())
}

fn validate_metadata_snapshot(
    path: &Path,
    expected: &Option<safe_file::FileSnapshot>,
) -> io::Result<()> {
    if &safe_file::read_optional_regular_file_snapshot(path)? != expected {
        return Err(changed_contest_metadata_error());
    }
    Ok(())
}

#[cfg(test)]
fn replace_refresh_data_with_hooks(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
    before_tests_backup: impl FnOnce(),
    before_tests_install: impl FnOnce(),
    before_recovery_cleanup: impl FnOnce(),
) -> io::Result<()> {
    let expected_metadata =
        safe_file::read_optional_regular_file_snapshot(&destination.join(".atc/contest.toml"))?;
    replace_refresh_data_with_cleanup_hook_and_snapshot(
        destination,
        staging,
        allow_missing_marker,
        before_tests_backup,
        before_tests_install,
        before_recovery_cleanup,
        || {},
        expected_metadata,
        |_| Ok(()),
        UpdateCancellation::default(),
    )
}

#[cfg(test)]
fn replace_refresh_data_with_cleanup_hook(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
    before_tests_backup: impl FnOnce(),
    before_tests_install: impl FnOnce(),
    before_recovery_cleanup: impl FnOnce(),
    before_staging_cleanup: impl FnOnce(),
) -> io::Result<()> {
    let expected_metadata =
        safe_file::read_optional_regular_file_snapshot(&destination.join(".atc/contest.toml"))?;
    replace_refresh_data_with_cleanup_hook_and_snapshot(
        destination,
        staging,
        allow_missing_marker,
        before_tests_backup,
        before_tests_install,
        before_recovery_cleanup,
        before_staging_cleanup,
        expected_metadata,
        |_| Ok(()),
        UpdateCancellation::default(),
    )
}

fn replace_refresh_data_with_cleanup_hook_and_snapshot(
    destination: &Path,
    staging: TempDir,
    allow_missing_marker: bool,
    before_tests_backup: impl FnOnce(),
    before_tests_install: impl FnOnce(),
    before_recovery_cleanup: impl FnOnce(),
    before_staging_cleanup: impl FnOnce(),
    expected_metadata: Option<safe_file::FileSnapshot>,
    validate_update: impl FnOnce(Option<&safe_file::TreeSnapshot>) -> io::Result<()>,
    cancellation: UpdateCancellation<'_>,
) -> io::Result<()> {
    let staging = safe_file::PreservedTempDir::new(staging);
    validate_contest_directory(destination)?;
    let _update_lock = lock_contest_update(destination, false)?;
    ensure_contest_recovery_state(destination)?;

    let staging_root = staging.path().to_path_buf();
    let destination_tests = destination.join("tests");
    let staged_tests = staging_root.join("tests");
    let backup_tests = staging_root.join("previous-tests");
    let destination_marker = destination.join(".atc");
    let destination_metadata = destination_marker.join("contest.toml");
    let staged_metadata = staging_root.join(".atc").join("contest.toml");
    let backup_metadata = staging_root.join("previous-contest.toml");

    let had_destination_marker = existing_real_directory(&destination_marker, "workspace marker")?;
    if !had_destination_marker && !allow_missing_marker {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "workspace marker not found: {}",
                destination_marker.display()
            ),
        ));
    }

    let had_destination_tests = existing_real_directory(&destination_tests, "existing tests path")
        .map_err(|error| preserved_staging_error(&staging_root, error))?;
    let has_staged_tests = existing_real_directory(&staged_tests, "staged tests path")?;
    let had_destination_metadata = had_destination_marker
        && existing_regular_file(&destination_metadata, "existing metadata path")?;
    if !existing_regular_file(&staged_metadata, "staged metadata path")? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("staged metadata not found: {}", staged_metadata.display()),
        ));
    }

    let staged_contest = load_metadata(&staging_root)?;
    let owned_problem_indices = if had_destination_tests {
        validate_existing_owned_tests(destination, &staged_contest)
            .map_err(|error| preserved_staging_error(&staging_root, error))?
    } else {
        HashSet::new()
    };
    let staged_metadata_snapshot = safe_file::read_regular_file_snapshot(&staged_metadata)?;
    let staged_tests_snapshot = has_staged_tests
        .then(|| safe_file::read_tree_snapshot(&staged_tests))
        .transpose()?;

    // Take the live snapshot under lock after checking staged data. The moves below still
    // verify the backups so an edit outside the lock cannot silently authorize a replacement.
    validate_metadata_snapshot(&destination_metadata, &expected_metadata)?;
    let previous_tests_snapshot = if had_destination_tests {
        Some(safe_file::read_tree_snapshot(&destination_tests)?)
    } else {
        safe_file::require_absent(&destination_tests)?;
        None
    };

    let recovery_identity =
        safe_file::RecoveryIdentity::new("contest", &staged_contest.contest_id, None);
    #[cfg(test)]
    if let Some(checkpoint) = cancellation.checkpoint {
        checkpoint(update_cancellation::UpdateCheckpoint::UnderLock);
    }
    validate_update(previous_tests_snapshot.as_ref())
        .map_err(|error| preserved_staging_error(&staging_root, error))?;
    cancellation.record_intent(&staging_root, || {
        safe_file::write_recovery_intent(&staging_root, &recovery_identity)
    })?;

    let verify_unchanged = || {
        validate_metadata_snapshot(&destination_metadata, &expected_metadata)?;
        validate_file_snapshot(&staged_metadata, &staged_metadata_snapshot)?;
        validate_restored_tests(&destination_tests, previous_tests_snapshot.as_ref())?;
        validate_restored_tests(&staged_tests, staged_tests_snapshot.as_ref())?;
        safe_file::require_absent(&backup_tests)?;
        safe_file::require_absent(&backup_metadata)
    };
    before_tests_backup();

    if had_destination_tests {
        if let Err(error) = safe_file::rename_noclobber(&destination_tests, &backup_tests) {
            return Err(finish_failed_contest_start(
                staging,
                error,
                &recovery_identity,
                verify_unchanged(),
            ));
        }
        if let Err(error) = validate_refresh_owned_tests(&backup_tests, &owned_problem_indices)
            .and_then(|()| {
                validate_previous_tests_snapshot(
                    &backup_tests,
                    previous_tests_snapshot.as_ref().unwrap(),
                )
            })
        {
            let rollback_errors = rollback_tests(
                &destination_tests,
                &staged_tests,
                &backup_tests,
                false,
                true,
            );
            return Err(refresh_update_error(staging, error, rollback_errors));
        }
    }

    before_tests_install();

    if has_staged_tests
        && let Err(error) = safe_file::rename_noclobber(&staged_tests, &destination_tests)
    {
        if !had_destination_tests {
            return Err(finish_failed_contest_start(
                staging,
                error,
                &recovery_identity,
                verify_unchanged(),
            ));
        }
        let rollback_errors = rollback_tests(
            &destination_tests,
            &staged_tests,
            &backup_tests,
            false,
            had_destination_tests,
        );
        return Err(refresh_update_error(staging, error, rollback_errors));
    }

    if had_destination_metadata
        && let Err(error) = safe_file::rename_noclobber(&destination_metadata, &backup_metadata)
    {
        if !had_destination_tests && !has_staged_tests {
            return Err(finish_failed_contest_start(
                staging,
                error,
                &recovery_identity,
                verify_unchanged(),
            ));
        }
        let rollback_errors = rollback_tests(
            &destination_tests,
            &staged_tests,
            &backup_tests,
            has_staged_tests,
            had_destination_tests,
        );
        return Err(refresh_update_error(staging, error, rollback_errors));
    }
    if had_destination_metadata
        && safe_file::read_regular_file_snapshot(&backup_metadata)
            .ok()
            .as_ref()
            != expected_metadata.as_ref()
    {
        let mut rollback_errors = Vec::new();
        if let Err(error) = safe_file::rename_noclobber(&backup_metadata, &destination_metadata) {
            rollback_errors.push(format!("failed to restore changed metadata: {error}"));
        }
        rollback_errors.extend(rollback_tests(
            &destination_tests,
            &staged_tests,
            &backup_tests,
            has_staged_tests,
            had_destination_tests,
        ));
        return Err(refresh_update_error(
            staging,
            changed_contest_metadata_error(),
            rollback_errors,
        ));
    }

    let created_destination_marker = if had_destination_marker {
        false
    } else if let Err(error) = fs::create_dir(&destination_marker) {
        let rollback_errors = rollback_tests(
            &destination_tests,
            &staged_tests,
            &backup_tests,
            has_staged_tests,
            had_destination_tests,
        );
        return Err(refresh_update_error(staging, error, rollback_errors));
    } else {
        true
    };

    if let Err(error) = safe_file::rename_noclobber(&staged_metadata, &destination_metadata) {
        let mut rollback_errors = Vec::new();
        if had_destination_metadata
            && let Err(rollback_error) =
                safe_file::rename_noclobber(&backup_metadata, &destination_metadata)
        {
            rollback_errors.push(format!(
                "failed to restore metadata {}: {rollback_error}",
                destination_metadata.display()
            ));
        }
        if created_destination_marker
            && let Err(rollback_error) = fs::remove_dir(&destination_marker)
        {
            rollback_errors.push(format!(
                "failed to remove new workspace marker {}: {rollback_error}",
                destination_marker.display()
            ));
        }
        rollback_errors.extend(rollback_tests(
            &destination_tests,
            &staged_tests,
            &backup_tests,
            has_staged_tests,
            had_destination_tests,
        ));
        return Err(refresh_update_error(staging, error, rollback_errors));
    }

    before_recovery_cleanup();
    if had_destination_tests
        && let Err(error) = validate_refresh_owned_tests(&backup_tests, &owned_problem_indices)
            .and_then(|()| {
                validate_previous_tests_snapshot(
                    &backup_tests,
                    previous_tests_snapshot.as_ref().unwrap(),
                )
            })
    {
        let kind = error.kind();
        let recovery_path = staging.keep();
        return Err(io::Error::new(
            kind,
            format!(
                "refresh installed new data, but the previous tests changed before cleanup: {error}; recovery data kept at {}",
                recovery_path.display()
            ),
        ));
    }

    before_staging_cleanup();
    let recovery_path = staging.path().to_path_buf();
    if let Err(error) = complete_contest_staging(
        staging,
        had_destination_tests,
        had_destination_metadata,
        false,
        &owned_problem_indices,
        previous_tests_snapshot.as_ref(),
        expected_metadata.as_ref(),
        &recovery_identity,
    ) {
        return Err(io::Error::new(
            error.kind(),
            format!(
                "refresh installed new data, but recovery completion failed: {error}; recovery data kept at {}",
                recovery_path.display()
            ),
        ));
    }
    Ok(())
}

fn complete_contest_staging(
    staging: safe_file::PreservedTempDir,
    had_previous_tests: bool,
    had_previous_metadata: bool,
    staged_metadata_remains: bool,
    owned_problem_indices: &HashSet<String>,
    expected_previous_tests: Option<&safe_file::TreeSnapshot>,
    expected_previous_metadata: Option<&safe_file::FileSnapshot>,
    identity: &safe_file::RecoveryIdentity,
) -> io::Result<()> {
    let root = staging.path().to_path_buf();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let name = entry.file_name();
        if name != ".atc"
            && name != safe_file::RECOVERY_INTENT
            && !(had_previous_tests && name == "previous-tests")
            && !(had_previous_metadata && name == "previous-contest.toml")
        {
            return Err(unowned_refresh_test_error(&entry.path()));
        }
    }
    let marker = root.join(".atc");
    if !existing_real_directory(&marker, "staging metadata directory")? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "staging metadata directory changed before cleanup: {}",
                marker.display()
            ),
        ));
    }
    for entry in fs::read_dir(&marker)? {
        let entry = entry?;
        if !staged_metadata_remains || entry.file_name() != "contest.toml" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "staging metadata directory contains an unowned entry: {}",
                    entry.path().display()
                ),
            ));
        }
    }
    let remaining_metadata = marker.join("contest.toml");
    if staged_metadata_remains
        && !existing_regular_file(&remaining_metadata, "staged contest metadata")?
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "staged contest metadata disappeared before cleanup",
        ));
    }
    let previous_tests = root.join("previous-tests");
    if had_previous_tests {
        if !existing_real_directory(&previous_tests, "previous tests directory")? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "previous tests disappeared before cleanup",
            ));
        }
        validate_refresh_owned_tests(&previous_tests, owned_problem_indices)?;
        if let Some(expected) = expected_previous_tests {
            validate_previous_tests_snapshot(&previous_tests, expected)?;
        }
    }
    let previous_metadata = root.join("previous-contest.toml");
    if had_previous_metadata
        && !existing_regular_file(&previous_metadata, "previous contest metadata")?
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "previous contest metadata disappeared before cleanup",
        ));
    }
    if had_previous_metadata
        && safe_file::read_regular_file_snapshot(&previous_metadata)
            .ok()
            .as_ref()
            != expected_previous_metadata
    {
        return Err(changed_contest_metadata_error());
    }

    let completed = contest_staging_archive(&root, ".atc-recovery-")?;
    safe_file::complete_recovery(staging, &completed, identity).map(|_| ())
}

fn contest_staging_archive(root: &Path, prefix: &str) -> io::Result<PathBuf> {
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "contest staging name is not Unicode",
            )
        })?;
    let suffix = name
        .strip_prefix(".atc-")
        .filter(|suffix| {
            suffix.starts_with("refresh-")
                || suffix.starts_with("repair-")
                || suffix.starts_with("migrate-")
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected contest staging name",
            )
        })?;
    Ok(root.with_file_name(format!("{prefix}{suffix}")))
}

fn validate_existing_owned_tests(
    destination: &Path,
    replacement: &Contest,
) -> io::Result<HashSet<String>> {
    let indices = existing_owned_problem_indices(destination, replacement)?;
    validate_refresh_owned_tests(&destination.join("tests"), &indices)?;
    Ok(indices)
}

fn problem_indices(contest: &Contest) -> HashSet<String> {
    contest
        .problems
        .iter()
        .map(|problem| problem.index.clone())
        .collect()
}

fn existing_owned_problem_indices(
    destination: &Path,
    replacement: &Contest,
) -> io::Result<HashSet<String>> {
    let mut replacement_indices = problem_indices(replacement);
    let (previous, url_mismatches) = match inspect_contest_metadata(destination) {
        Ok(ContestMetadataHealth::Healthy(contest)) => (contest, None),
        Ok(ContestMetadataHealth::Repairable(manifest)) => {
            (manifest.contest, Some(manifest.url_mismatches))
        }
        Ok(_) => {
            validate_refresh_owned_tests(&destination.join("tests"), &replacement_indices)?;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "cannot confirm ownership of existing tests from contest metadata; move tests to a safe location and restore metadata manually before retrying",
            ));
        }
        Err(error) => {
            validate_refresh_owned_tests(&destination.join("tests"), &replacement_indices)?;
            return Err(error);
        }
    };
    if let Err(error) = validate_contest_identity(&previous, &replacement.contest_id) {
        validate_refresh_owned_tests(&destination.join("tests"), &replacement_indices)?;
        return Err(error);
    }

    if let Some(url_mismatches) = url_mismatches {
        // A consistent old task/URL pair can be corroborated even if its label disappeared.
        // A conflicting pair needs the official URL for the same label to establish ownership.
        return Ok(previous
            .problems
            .iter()
            .filter(|old| {
                replacement.problems.iter().any(|official| {
                    official.url == old.url
                        && (!url_mismatches.contains(&old.index)
                            || official.index.eq_ignore_ascii_case(&old.index))
                })
            })
            .map(|problem| problem.index.clone())
            .collect());
    }

    // Use the existing spelling when both manifests describe the same logical label.
    // The replacement spelling may address a different directory on this volume.
    for problem in previous.problems {
        replacement_indices.retain(|index| !index.eq_ignore_ascii_case(&problem.index));
        replacement_indices.insert(problem.index);
    }
    Ok(replacement_indices)
}

fn validate_refresh_owned_tests(
    tests_directory: &Path,
    owned_problem_indices: &HashSet<String>,
) -> io::Result<()> {
    let tests = open_contest_destination_nofollow(tests_directory)?;
    match find_unowned_test_entry(tests_directory, &tests, owned_problem_indices)? {
        Some(UnownedTestEntry::Unsafe(path) | UnownedTestEntry::Unrecognized(path)) => {
            Err(unowned_refresh_test_error(&path))
        }
        None => Ok(()),
    }
}

enum UnownedTestEntry {
    Unsafe(PathBuf),
    Unrecognized(PathBuf),
}

fn find_unowned_test_entry(
    tests_directory: &Path,
    tests: &CapDir,
    owned_problem_indices: &HashSet<String>,
) -> io::Result<Option<UnownedTestEntry>> {
    for problem_entry in tests.entries()? {
        let problem_name = problem_entry?.file_name();
        let problem_path = tests_directory.join(&problem_name);
        let metadata = tests.symlink_metadata(&problem_name)?;
        let file_type = metadata.file_type();
        if managed_metadata_is_reparse(&metadata) || (!file_type.is_dir() && !file_type.is_file()) {
            return Ok(Some(UnownedTestEntry::Unsafe(problem_path)));
        }
        let Some(problem_index) = problem_name.to_str() else {
            return Ok(Some(UnownedTestEntry::Unrecognized(problem_path)));
        };
        if !file_type.is_dir()
            || (!owned_problem_indices.contains(problem_index)
                && !matches_owned_problem_alias(
                    tests,
                    tests_directory,
                    problem_index,
                    owned_problem_indices,
                )?)
        {
            return Ok(Some(UnownedTestEntry::Unrecognized(problem_path)));
        }

        let problem_dir = open_managed_directory(
            tests,
            problem_index,
            &problem_path,
            "problem tests directory",
        )?
        .ok_or_else(|| unowned_refresh_test_error(&problem_path))?;
        for sample_entry in problem_dir.entries()? {
            let sample_name = sample_entry?.file_name();
            let sample_path = problem_path.join(&sample_name);
            let metadata = problem_dir.symlink_metadata(&sample_name)?;
            let file_type = metadata.file_type();
            if managed_metadata_is_reparse(&metadata)
                || (!file_type.is_file() && !file_type.is_dir())
            {
                return Ok(Some(UnownedTestEntry::Unsafe(sample_path)));
            }
            if file_type.is_dir() || !matches!(parse_sample_filename(&sample_name), Ok(Some(_))) {
                return Ok(Some(UnownedTestEntry::Unrecognized(sample_path)));
            }
        }
    }

    Ok(None)
}

fn matches_owned_problem_alias(
    tests: &CapDir,
    tests_directory: &Path,
    actual_index: &str,
    owned_problem_indices: &HashSet<String>,
) -> io::Result<bool> {
    for index in owned_problem_indices
        .iter()
        .filter(|index| index.eq_ignore_ascii_case(actual_index))
    {
        let expected_path = tests_directory.join(index);
        let actual_path = tests_directory.join(actual_index);
        let Some(expected) =
            open_managed_directory(tests, index, &expected_path, "problem tests directory")?
        else {
            continue;
        };
        let Some(actual) =
            open_managed_directory(tests, actual_index, &actual_path, "problem tests directory")?
        else {
            return Err(unowned_refresh_test_error(&actual_path));
        };
        if opened_directory_identity(&expected, &expected_path)?
            == opened_directory_identity(&actual, &actual_path)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_previous_tests_snapshot(
    path: &Path,
    expected: &safe_file::TreeSnapshot,
) -> io::Result<()> {
    if &safe_file::read_tree_snapshot(path)? != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "previous tests changed during replacement: {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn unowned_refresh_test_error(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "refusing to replace tests because it contains an unowned entry: {}; move it outside tests and retry",
            path.display()
        ),
    )
}

fn existing_real_directory(path: &Path, kind: &str) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata_is_reparse(&metadata) => Err(io::Error::new(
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
        Ok(metadata) if metadata_is_reparse(&metadata) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} is a reparse point: {}", path.display()),
        )),
        Ok(metadata) if metadata.file_type().is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} is not a regular file: {}", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn metadata_is_reparse(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn metadata_is_reparse(_metadata: &fs::Metadata) -> bool {
    false
}

fn rollback_tests(
    destination_tests: &Path,
    staged_tests: &Path,
    backup_tests: &Path,
    new_tests_were_moved: bool,
    old_tests_were_moved: bool,
) -> Vec<String> {
    let mut errors = Vec::new();

    if new_tests_were_moved
        && let Err(error) = safe_file::rename_noclobber(destination_tests, staged_tests)
    {
        errors.push(format!(
            "failed to move new tests out of {}: {error}",
            destination_tests.display()
        ));
    }
    if old_tests_were_moved
        && let Err(error) = safe_file::rename_noclobber(backup_tests, destination_tests)
    {
        errors.push(format!(
            "failed to restore previous tests {}: {error}",
            destination_tests.display()
        ));
    }

    errors
}

fn refresh_update_error(
    staging: safe_file::PreservedTempDir,
    original: io::Error,
    rollback_errors: Vec<String>,
) -> io::Error {
    let kind = original.kind();
    let recovery_path = staging.keep();
    if rollback_errors.is_empty() {
        return preserved_staging_error(&recovery_path, original);
    }
    io::Error::new(
        kind,
        format!(
            "contest data update failed: {original}; rollback also failed: {}; recovery data kept at {}",
            rollback_errors.join("; "),
            recovery_path.display()
        ),
    )
}

fn preserved_staging_error(path: &Path, original: io::Error) -> io::Error {
    io::Error::new(
        original.kind(),
        format!(
            "contest data update failed: {original}; staging data kept at {}",
            path.display()
        ),
    )
}

fn changed_contest_metadata_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "contest metadata changed during replacement; original file retained for recovery review",
    )
}

#[cfg(test)]
mod tests {
    mod diagnosis;

    use super::*;

    #[derive(Serialize)]
    struct TestWorkspaceConfig<'a> {
        version: u32,
        paths: Vec<TestWorkspacePathRule<'a>>,
    }

    #[derive(Serialize)]
    struct TestWorkspacePathRule<'a> {
        pattern: &'a str,
        path: &'a str,
    }

    fn write_workspace_config(root: &Path, body: &str) {
        fs::write(root.join(WORKSPACE_CONFIG_FILE), body).unwrap();
    }

    fn workspace_config_with_path(path: &str) -> String {
        toml::to_string(&TestWorkspaceConfig {
            version: WORKSPACE_CONFIG_VERSION,
            paths: vec![TestWorkspacePathRule {
                pattern: "^abc[0-9]+$",
                path,
            }],
        })
        .unwrap()
    }

    fn write_metadata_text(destination: &Path, body: &str) {
        fs::create_dir_all(destination.join(".atc")).unwrap();
        fs::write(destination.join(".atc").join("contest.toml"), body).unwrap();
    }

    fn problem(index: &str) -> Problem {
        Problem {
            index: index.to_string(),
            title: format!("Problem {index}"),
            task_id: format!("abc466_{}", index.to_ascii_lowercase()),
            url: format!(
                "https://atcoder.jp/contests/abc466/tasks/abc466_{}",
                index.to_ascii_lowercase()
            ),
            sample_count: 0,
        }
    }

    fn problem_with_sample_count(index: &str, sample_count: usize) -> Problem {
        Problem {
            sample_count,
            ..problem(index)
        }
    }

    fn write_sample_pair(destination: &Path, index: &str, number: usize, contents: &str) {
        let directory = destination.join("tests").join(index);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join(format!("sample-{number}.in")), contents).unwrap();
        fs::write(directory.join(format!("sample-{number}.out")), contents).unwrap();
    }

    fn create_directory_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        let result = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let result = std::os::windows::fs::symlink_dir(target, link);

        match result {
            Ok(()) => true,
            #[cfg(windows)]
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    || error.raw_os_error() == Some(1314) =>
            {
                false
            }
            Err(error) => panic!("failed to create directory symlink: {error}"),
        }
    }

    fn create_file_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        let result = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let result = std::os::windows::fs::symlink_file(target, link);

        match result {
            Ok(()) => true,
            #[cfg(windows)]
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    || error.raw_os_error() == Some(1314) =>
            {
                false
            }
            Err(error) => panic!("failed to create file symlink: {error}"),
        }
    }

    #[test]
    fn contest_resolver_uses_only_the_explicit_root_config() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().join("cwd");
        fs::create_dir(&cwd).unwrap();

        assert_eq!(
            resolve_contest_path(&cwd, "abc466").unwrap(),
            cwd.join("abc466")
        );

        write_workspace_config(
            temp.path(),
            "version = 1\n[[paths]]\npattern = \"^abc\"\npath = \"parent-only\"\n",
        );
        assert_eq!(
            resolve_contest_path(&cwd, "abc466").unwrap(),
            cwd.join("abc466"),
            "the resolver must not search parent directories"
        );
    }

    #[test]
    fn contest_resolver_falls_back_without_a_match_and_rejects_ambiguity() {
        let temp = tempfile::tempdir().unwrap();
        write_workspace_config(
            temp.path(),
            concat!(
                "version = 1\n",
                "[[paths]]\npattern = \"^abc\"\npath = \"abc\"\n",
                "[[paths]]\npattern = \"^arc\"\npath = \"arc\"\n",
            ),
        );
        assert_eq!(
            resolve_contest_path(temp.path(), "abc466").unwrap(),
            temp.path().join("abc").join("abc466")
        );
        assert_eq!(
            resolve_contest_path(temp.path(), "agc001").unwrap(),
            temp.path().join("agc001")
        );

        write_workspace_config(
            temp.path(),
            concat!(
                "version = 1\n",
                "[[paths]]\npattern = \"abc\"\npath = \"same\"\n",
                "[[paths]]\npattern = \"^abc466$\"\npath = \"same\"\n",
            ),
        );
        assert!(
            resolve_contest_path(temp.path(), "abc466").is_err(),
            "multiple matching rules remain ambiguous even when their paths are equal"
        );
    }

    #[test]
    fn active_workspace_resolver_requires_a_present_strict_marker() {
        let temp = tempfile::tempdir().unwrap();

        let missing = resolve_active_workspace_contest_path(temp.path(), "abc466").unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        assert!(missing.to_string().contains("workspace config is missing"));

        write_workspace_config(temp.path(), "not valid toml");
        let malformed = resolve_active_workspace_contest_path(temp.path(), "abc466").unwrap_err();
        assert_eq!(malformed.kind(), io::ErrorKind::InvalidData);

        write_workspace_config(
            temp.path(),
            "version = 1\n[[paths]]\npattern = \"^abc\"\npath = \"ABC\"\n",
        );
        assert_eq!(
            resolve_active_workspace_contest_path(temp.path(), "abc466").unwrap(),
            temp.path().join("ABC").join("abc466")
        );
    }

    #[test]
    fn workspace_parser_treats_omitted_paths_as_an_empty_rule_list() {
        let path = Path::new(WORKSPACE_CONFIG_FILE);

        let config = parse_workspace_config(path, "version = 1\n").unwrap();

        assert!(config.paths.is_empty());
    }

    #[test]
    fn workspace_parser_rejects_unknown_fields() {
        let path = Path::new(WORKSPACE_CONFIG_FILE);

        for content in [
            concat!("version = 1\n", "unexpected = true\n",),
            concat!(
                "version = 1\n",
                "[[paths]]\n",
                "pattern = \"^abc[0-9]+$\"\n",
                "path = \"ABC\"\n",
                "unexpected = true\n",
            ),
        ] {
            let error = match parse_workspace_config(path, content) {
                Ok(_) => panic!("unknown workspace config fields must be rejected"),
                Err(error) => error,
            };

            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn contest_resolver_places_contest_at_root_when_paths_are_omitted() {
        let temp = tempfile::tempdir().unwrap();
        write_workspace_config(temp.path(), "version = 1\n");

        assert_eq!(
            resolve_contest_path(temp.path(), "abc466").unwrap(),
            temp.path().join("abc466")
        );
    }

    #[test]
    fn contest_resolver_supports_portable_nested_workspace_paths() {
        let temp = tempfile::tempdir().unwrap();
        write_workspace_config(
            temp.path(),
            &workspace_config_with_path("AtCoder/Contests/ABC"),
        );

        assert_eq!(
            resolve_contest_path(temp.path(), "abc123").unwrap(),
            temp.path()
                .join("AtCoder")
                .join("Contests")
                .join("ABC")
                .join("abc123")
        );
        assert!(
            !temp.path().join("AtCoder").exists(),
            "resolution alone must not create mapped directories"
        );

        write_workspace_config(temp.path(), &workspace_config_with_path("競技/ABC"));
        assert_eq!(
            resolve_contest_path(temp.path(), "abc123").unwrap(),
            temp.path().join("競技").join("ABC").join("abc123")
        );
    }

    #[test]
    fn workspace_parser_rejects_nonportable_mapping_paths_on_every_os() {
        for mapping in [
            "",
            ".",
            "..",
            "../ABC",
            "ABC/../ARC",
            "ABC/./ARC",
            "/ABC",
            "ABC/",
            "ABC//ARC",
            "ABC\\Nested",
            "\\ABC",
            "\\\\server\\share",
            "//server/share",
            "C:/ABC",
            "C:ABC",
            "NUL",
            "NUL.txt",
            "CON",
            "con.cpp",
            "COM1",
            "COM¹",
            "com².txt",
            "COM³",
            "LPT¹",
            "lpt².log",
            "LPT³",
            "LPT9.log",
            "CONIN$",
            "CONOUT$.txt",
            "name.",
            "name ",
            "name<bad",
            "control\u{1f}name",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join(WORKSPACE_CONFIG_FILE);
            let bytes = workspace_config_with_path(mapping).into_bytes();
            fs::write(&path, &bytes).unwrap();

            let error = resolve_contest_path(temp.path(), "abc123")
                .expect_err("nonportable mappings must fail during normal resolution");
            assert_eq!(
                error.kind(),
                io::ErrorKind::InvalidData,
                "mapping {mapping:?}"
            );
            assert!(error.to_string().contains(&path.display().to_string()));
            assert!(error.to_string().contains(&format!("{mapping:?}")));

            assert_eq!(
                initialize_workspace(temp.path()).unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "mapping {mapping:?}"
            );
            assert_eq!(fs::read(path).unwrap(), bytes, "mapping {mapping:?}");
        }
    }

    #[test]
    fn workspace_initializer_creates_the_exact_default_configuration() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(WORKSPACE_CONFIG_FILE);

        assert_eq!(
            initialize_workspace(temp.path()).unwrap(),
            WorkspaceInitialization::Created(path.clone())
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            DEFAULT_WORKSPACE_CONFIG.as_bytes()
        );
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.ends_with(b"\n"));
        assert!(!bytes.contains(&b'\r'));
        assert!(
            std::str::from_utf8(&bytes)
                .unwrap()
                .contains("#   abc123 -> ABC/abc123\n")
        );

        let raw: WorkspaceConfigFile = toml::from_str(DEFAULT_WORKSPACE_CONFIG).unwrap();
        assert_eq!(raw.version, WORKSPACE_CONFIG_VERSION);
        assert_eq!(raw.paths.len(), 3);
        assert_eq!(raw.paths[0].pattern, "^abc[0-9]+$");
        assert_eq!(raw.paths[0].path, "ABC");
        assert_eq!(raw.paths[1].pattern, "^arc[0-9]+$");
        assert_eq!(raw.paths[1].path, "ARC");
        assert_eq!(raw.paths[2].pattern, "^agc[0-9]+$");
        assert_eq!(raw.paths[2].path, "AGC");

        for (contest_id, relative) in [
            ("abc123", PathBuf::from("ABC").join("abc123")),
            ("arc123", PathBuf::from("ARC").join("arc123")),
            ("agc123", PathBuf::from("AGC").join("agc123")),
            ("typical90", PathBuf::from("typical90")),
        ] {
            assert_eq!(
                resolve_contest_path(temp.path(), contest_id).unwrap(),
                temp.path().join(relative)
            );
        }

        let entries = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(entries, [OsStr::new(WORKSPACE_CONFIG_FILE)]);
    }

    #[test]
    fn workspace_initializer_is_idempotent_without_changing_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(WORKSPACE_CONFIG_FILE);

        assert!(matches!(
            initialize_workspace(temp.path()).unwrap(),
            WorkspaceInitialization::Created(_)
        ));
        let original = fs::read(&path).unwrap();
        assert_eq!(
            initialize_workspace(temp.path()).unwrap(),
            WorkspaceInitialization::AlreadyInitialized(path.clone())
        );
        assert_eq!(fs::read(path).unwrap(), original);
    }

    #[test]
    fn workspace_initializer_preserves_custom_valid_configuration() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(WORKSPACE_CONFIG_FILE);
        let custom = concat!(
            "# user customization\n",
            "version = 1\n",
            "[[paths]]\n",
            "pattern = \"^abc[0-9]+$\"\n",
            "path = \"AtCoder/ABC\"\n",
        );
        fs::write(&path, custom).unwrap();

        assert_eq!(
            initialize_workspace(temp.path()).unwrap(),
            WorkspaceInitialization::AlreadyInitialized(path.clone())
        );
        assert_eq!(fs::read(&path).unwrap(), custom.as_bytes());
        assert_eq!(
            resolve_contest_path(temp.path(), "agc123").unwrap(),
            temp.path().join("agc123")
        );
    }

    #[test]
    fn workspace_initializer_rejects_invalid_toml_without_modifying_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(WORKSPACE_CONFIG_FILE);
        let invalid = b"version = [\n";
        fs::write(&path, invalid).unwrap();

        let error = initialize_workspace(temp.path()).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains(&path.display().to_string()));
        let context = error
            .get_ref()
            .expect("the path context should be retained");
        assert!(
            context.source().is_some(),
            "the parser error should remain in the source chain"
        );
        assert_eq!(fs::read(path).unwrap(), invalid);
    }

    #[test]
    fn workspace_initializer_rejects_unsupported_version_without_modifying_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(WORKSPACE_CONFIG_FILE);
        let unsupported = b"version = 999\npaths = []\n";
        fs::write(&path, unsupported).unwrap();

        let error = initialize_workspace(temp.path()).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error
                .to_string()
                .contains("unsupported workspace config version: 999")
        );
        assert!(error.to_string().contains(&path.display().to_string()));
        assert_eq!(fs::read(path).unwrap(), unsupported);
    }

    #[test]
    fn workspace_initializer_rejects_invalid_mapping_without_modifying_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(WORKSPACE_CONFIG_FILE);
        let invalid = b"version = 1\n[[paths]]\npattern = \"[\"\npath = \"ABC\"\n";
        fs::write(&path, invalid).unwrap();

        assert_eq!(
            initialize_workspace(temp.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(path).unwrap(), invalid);
    }

    #[test]
    fn workspace_initializer_rejects_a_directory_target_without_touching_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(WORKSPACE_CONFIG_FILE);
        fs::create_dir(&path).unwrap();

        let error = initialize_workspace(temp.path()).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(path.is_dir());
        assert!(fs::read_dir(path).unwrap().next().is_none());
    }

    #[test]
    fn workspace_initializer_rejects_a_symlink_target_without_following_it() {
        let temp = tempfile::tempdir().unwrap();
        let external = tempfile::NamedTempFile::new().unwrap();
        fs::write(external.path(), "external user data").unwrap();
        let path = temp.path().join(WORKSPACE_CONFIG_FILE);
        if !create_file_symlink(external.path(), &path) {
            return;
        }

        let error = initialize_workspace(temp.path()).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            fs::read_to_string(external.path()).unwrap(),
            "external user data"
        );
        assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
    }

    #[test]
    fn default_creation_primitive_never_clobbers_an_existing_target() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(WORKSPACE_CONFIG_FILE);
        let existing = b"user data that must not be truncated";
        fs::write(&path, existing).unwrap();

        let error = create_default_workspace_config(&path).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), existing);
        let entries = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(entries, [OsStr::new(WORKSPACE_CONFIG_FILE)]);
    }

    #[test]
    fn contest_resolver_rejects_invalid_rules_ids_and_versions() {
        let temp = tempfile::tempdir().unwrap();
        for id in ["..", "a/b", "a\\b"] {
            assert_eq!(
                resolve_contest_path(temp.path(), id).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        let absolute = temp.path().join("absolute").to_string_lossy().into_owned();
        assert_eq!(
            resolve_contest_path(temp.path(), &absolute)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );

        write_workspace_config(
            temp.path(),
            "version = 1\n[[paths]]\npattern = \"[\"\npath = \"abc\"\n",
        );
        assert_eq!(
            resolve_contest_path(temp.path(), "abc466")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        write_workspace_config(
            temp.path(),
            "version = 1\n[[paths]]\npattern = \".*\"\npath = \"../outside\"\n",
        );
        assert_eq!(
            resolve_contest_path(temp.path(), "abc466")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        write_workspace_config(temp.path(), "version = 2\npaths = []\n");
        assert_eq!(
            resolve_contest_path(temp.path(), "abc466")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn contest_resolver_rejects_nonportable_ids_on_every_os() {
        let temp = tempfile::tempdir().unwrap();
        for id in ["abc466:stream", "CON", "nul.txt", "abc466.", "abc466?x"] {
            assert_eq!(
                resolve_contest_path(temp.path(), id).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "nonportable path component: {id:?}"
            );
        }
    }

    #[test]
    fn contest_resolver_rejects_non_file_workspace_config() {
        let directory_root = tempfile::tempdir().unwrap();
        fs::create_dir(directory_root.path().join(WORKSPACE_CONFIG_FILE)).unwrap();
        assert_eq!(
            resolve_contest_path(directory_root.path(), "abc466")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );

        let symlink_root = tempfile::tempdir().unwrap();
        let external = tempfile::NamedTempFile::new().unwrap();
        if !create_file_symlink(
            external.path(),
            &symlink_root.path().join(WORKSPACE_CONFIG_FILE),
        ) {
            return;
        }
        assert_eq!(
            resolve_contest_path(symlink_root.path(), "abc466")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn workspace_config_file_inspection_preserves_policy_without_parsing_contents() {
        let missing_root = tempfile::tempdir().unwrap();
        assert_eq!(
            inspect_workspace_config_file(missing_root.path()).unwrap(),
            WorkspaceConfigFileState::Missing
        );

        let invalid_root = tempfile::tempdir().unwrap();
        let invalid = workspace_config_path(invalid_root.path());
        fs::write(&invalid, [0xff, 0xfe, 0x80]).unwrap();
        assert_eq!(
            inspect_workspace_config_file(invalid_root.path()).unwrap(),
            WorkspaceConfigFileState::Existing
        );

        let directory_root = tempfile::tempdir().unwrap();
        fs::create_dir(workspace_config_path(directory_root.path())).unwrap();
        assert_eq!(
            inspect_workspace_config_file(directory_root.path())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );

        let symlink_root = tempfile::tempdir().unwrap();
        let external = tempfile::NamedTempFile::new().unwrap();
        if create_file_symlink(external.path(), &workspace_config_path(symlink_root.path())) {
            assert_eq!(
                inspect_workspace_config_file(symlink_root.path())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }

    #[test]
    fn metadata_health_distinguishes_missing_invalid_unsupported_and_healthy() {
        let temp = tempfile::tempdir().unwrap();
        assert!(matches!(
            inspect_contest_metadata(temp.path()).unwrap(),
            ContestMetadataHealth::Missing
        ));

        fs::create_dir(temp.path().join(".atc")).unwrap();
        assert!(matches!(
            inspect_contest_metadata(temp.path()).unwrap(),
            ContestMetadataHealth::Missing
        ));

        for invalid in [
            "version = ???",
            "contest_id = \"abc466\"\nproblems = []\n",
            "version = 1\ncontest_id = \"abc466\"\nproblems = []\n",
            concat!(
                "version = 1\ncontest_id = \"abc466\"\nproblems = []\n",
                "source = \"A.py\"\ntests = \"tests/A\"\n"
            ),
        ] {
            write_metadata_text(temp.path(), invalid);
            assert!(matches!(
                inspect_contest_metadata(temp.path()).unwrap(),
                ContestMetadataHealth::Invalid
            ));
        }

        write_metadata_text(
            temp.path(),
            "version = 99\ncontest_id = \"abc466\"\nproblems = []\nunknown = true\n",
        );
        assert!(matches!(
            inspect_contest_metadata(temp.path()).unwrap(),
            ContestMetadataHealth::UnsupportedVersion(99)
        ));

        write_metadata_text(
            temp.path(),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"A\"\n",
                "title = \"Problem A\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
                "sample_count = 0\n",
            ),
        );
        assert!(matches!(
            inspect_contest_metadata(temp.path()).unwrap(),
            ContestMetadataHealth::Healthy(Contest { contest_id, problems })
                if contest_id == "abc466" && problems.len() == 1
        ));
    }

    #[test]
    fn metadata_health_distinguishes_repairable_task_url_mismatch_from_unsafe_url() {
        let temp = tempfile::tempdir().unwrap();
        write_metadata_text(
            temp.path(),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"A\"\n",
                "title = \"Problem A\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_b\"\n",
                "sample_count = 3\n",
                "[[problems]]\n",
                "index = \"B\"\n",
                "title = \"Problem B\"\n",
                "task_id = \"abc466_b\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_b\"\n",
                "sample_count = 2\n",
            ),
        );
        assert!(matches!(
            inspect_contest_metadata(temp.path()).unwrap(),
            ContestMetadataHealth::Repairable(manifest)
                if !manifest.duplicate_task_ids && manifest.url_mismatches == HashSet::from(["A".into()])
        ));

        write_metadata_text(
            temp.path(),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"A\"\n",
                "title = \"Problem A\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://example.invalid/contests/abc466/tasks/abc466_a\"\n",
                "sample_count = 3\n",
            ),
        );
        let Err(error) = inspect_contest_metadata(temp.path()) else {
            panic!("unsafe problem URL unexpectedly passed metadata inspection");
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn metadata_hard_errors_dominate_safe_identity_mismatches_in_any_problem_order() {
        let temp = tempfile::tempdir().unwrap();

        for metadata in [
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"A\"\n",
                "title = \"Safe mismatch\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_e\"\n",
                "sample_count = 3\n",
                "[[problems]]\n",
                "index = \"B\"\n",
                "title = \"Off origin\"\n",
                "task_id = \"abc466_b\"\n",
                "url = \"https://example.invalid/contests/abc466/tasks/abc466_b\"\n",
                "sample_count = 2\n",
            ),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"A\"\n",
                "title = \"Unsafe task ID\"\n",
                "task_id = \"../abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
                "sample_count = 3\n",
                "[[problems]]\n",
                "index = \"B\"\n",
                "title = \"Safe mismatch\"\n",
                "task_id = \"abc466_b\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_e\"\n",
                "sample_count = 2\n",
            ),
        ] {
            write_metadata_text(temp.path(), metadata);
            let Err(error) = inspect_contest_metadata(temp.path()) else {
                panic!("a hard safety error must dominate repairable URL mismatches");
            };
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn old_problem_schema_without_sample_count_is_invalid_not_unsupported() {
        let temp = tempfile::tempdir().unwrap();
        write_metadata_text(
            temp.path(),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"A\"\n",
                "title = \"Problem A\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
            ),
        );

        assert!(matches!(
            inspect_contest_metadata(temp.path()).unwrap(),
            ContestMetadataHealth::Invalid
        ));
    }

    #[test]
    fn metadata_health_rejects_symlinked_marker_and_metadata() {
        let marker_root = tempfile::tempdir().unwrap();
        let external_marker = tempfile::tempdir().unwrap();
        if !create_directory_symlink(external_marker.path(), &marker_root.path().join(".atc")) {
            return;
        }
        assert_eq!(
            inspect_contest_metadata(marker_root.path())
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidInput
        );

        let file_root = tempfile::tempdir().unwrap();
        let external_file = tempfile::NamedTempFile::new().unwrap();
        fs::create_dir(file_root.path().join(".atc")).unwrap();
        if !create_file_symlink(
            external_file.path(),
            &file_root.path().join(".atc").join("contest.toml"),
        ) {
            return;
        }
        assert_eq!(
            inspect_contest_metadata(file_root.path())
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            load_metadata(file_root.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn contest_operations_reject_a_symlinked_destination_directory() {
        let temp = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        save_metadata(
            external.path(),
            &Contest {
                contest_id: "abc466".to_string(),
                problems: vec![problem("A")],
            },
        )
        .unwrap();
        let destination = temp.path().join("abc466");
        if !create_directory_symlink(external.path(), &destination) {
            return;
        }

        for result in [
            validate_workspace_marker(&destination),
            validate_refresh_destination(&destination, "abc466", true),
            inspect_contest_metadata(&destination).map(|_| ()),
        ] {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn contest_parent_creation_rejects_a_symlinked_mapped_directory() {
        let temp = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let mapped = temp.path().join("mapped");
        if !create_directory_symlink(external.path(), &mapped) {
            return;
        }

        let error = ensure_contest_parent(&mapped.join("abc466"))
            .expect_err("a mapped symlink must not be used as a staging parent");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!external.path().join("abc466").exists());
    }

    #[test]
    fn workspace_parent_preparation_creates_a_fully_missing_nested_hierarchy() {
        let temp = tempfile::tempdir().unwrap();
        write_workspace_config(
            temp.path(),
            &workspace_config_with_path("AtCoder/Contests/ABC"),
        );
        let destination = temp
            .path()
            .join("AtCoder")
            .join("Contests")
            .join("ABC")
            .join("abc123");

        ensure_workspace_contest_parent(temp.path(), "abc123", &destination).unwrap();

        for directory in [
            temp.path().join("AtCoder"),
            temp.path().join("AtCoder").join("Contests"),
            temp.path().join("AtCoder").join("Contests").join("ABC"),
        ] {
            assert!(
                fs::symlink_metadata(directory)
                    .unwrap()
                    .file_type()
                    .is_dir()
            );
        }
        assert!(!destination.exists());
    }

    #[test]
    fn missing_marker_keeps_legacy_parent_compatibility_but_blocks_active_workspace_parent() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("abc123");

        ensure_workspace_contest_parent(root.path(), "abc123", &destination)
            .expect("standalone compatibility keeps the root/contest-id fallback");
        let error = ensure_active_workspace_contest_parent(root.path(), "abc123", &destination)
            .expect_err("an active workspace may not lose its identity marker");

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("workspace config is missing"));
        assert!(!destination.exists());
    }

    #[test]
    fn workspace_parent_preparation_accepts_partial_and_complete_real_hierarchies() {
        for existing_components in [1, 3] {
            let temp = tempfile::tempdir().unwrap();
            write_workspace_config(
                temp.path(),
                &workspace_config_with_path("AtCoder/Contests/ABC"),
            );
            let mapped = temp.path().join("AtCoder").join("Contests").join("ABC");
            let existing = match existing_components {
                1 => temp.path().join("AtCoder"),
                3 => mapped.clone(),
                _ => unreachable!(),
            };
            fs::create_dir_all(existing).unwrap();
            let destination = mapped.join("abc123");

            ensure_workspace_contest_parent(temp.path(), "abc123", &destination).unwrap();

            assert!(fs::symlink_metadata(&mapped).unwrap().file_type().is_dir());
            assert!(!destination.exists());
        }
    }

    #[test]
    fn workspace_parent_preparation_rejects_an_intermediate_file() {
        let temp = tempfile::tempdir().unwrap();
        write_workspace_config(
            temp.path(),
            &workspace_config_with_path("AtCoder/Contests/ABC"),
        );
        fs::create_dir(temp.path().join("AtCoder")).unwrap();
        let blocking_file = temp.path().join("AtCoder").join("Contests");
        fs::write(&blocking_file, "user data").unwrap();
        let destination = blocking_file.join("ABC").join("abc123");

        let resolution_error = resolve_contest_path(temp.path(), "abc123")
            .expect_err("resolution must reject an existing intermediate file");
        assert!(
            resolution_error
                .to_string()
                .contains(&blocking_file.display().to_string())
        );

        let error = ensure_workspace_contest_parent(temp.path(), "abc123", &destination)
            .expect_err("an intermediate file must not be traversed or replaced");

        assert!(
            error
                .to_string()
                .contains(&blocking_file.display().to_string())
        );
        assert_eq!(fs::read_to_string(blocking_file).unwrap(), "user data");
    }

    #[test]
    fn workspace_mapping_rejects_an_existing_intermediate_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        write_workspace_config(
            temp.path(),
            &workspace_config_with_path("AtCoder/Contests/ABC"),
        );
        let mapped_link = temp.path().join("AtCoder");
        if !create_directory_symlink(external.path(), &mapped_link) {
            return;
        }
        let destination = mapped_link.join("Contests").join("ABC").join("abc123");

        resolve_contest_path(temp.path(), "abc123")
            .expect_err("resolution must reject an existing mapped symlink");
        ensure_workspace_contest_parent(temp.path(), "abc123", &destination)
            .expect_err("preparation must reject an existing mapped symlink");

        assert!(fs::read_dir(external.path()).unwrap().next().is_none());
        assert!(
            fs::symlink_metadata(mapped_link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn save_and_load_metadata() {
        let temp = tempfile::tempdir().unwrap();

        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![
                Problem {
                    index: "A".to_string(),
                    title: "Compromise".to_string(),
                    task_id: "abc466_a".to_string(),
                    url: "https://atcoder.jp/contests/abc466/tasks/abc466_a".to_string(),
                    sample_count: 3,
                },
                Problem {
                    index: "B".to_string(),
                    title: "Representative Balls".to_string(),
                    task_id: "abc466_b".to_string(),
                    url: "https://atcoder.jp/contests/abc466/tasks/abc466_b".to_string(),
                    sample_count: 2,
                },
            ],
        };

        save_metadata(temp.path(), &contest).unwrap();

        let loaded = load_metadata(temp.path()).unwrap();

        assert_eq!(loaded, contest);
    }

    #[test]
    fn loaded_metadata_rejects_duplicate_task_ids_across_indices() {
        let temp = tempfile::tempdir().unwrap();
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
        write_metadata_text(temp.path(), metadata);

        let error = load_metadata(temp.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("duplicate task ID"));
        assert_eq!(
            fs::read_to_string(temp.path().join(".atc/contest.toml")).unwrap(),
            metadata
        );
    }

    #[test]
    fn contest_paths_reject_case_insensitive_problem_index_collisions() {
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A"), problem("a")],
        };

        let error = validate_contest_paths(&contest).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("duplicate problem index"));
    }

    #[test]
    fn saves_samples_with_expected_names_and_contents() {
        let temp = tempfile::tempdir().unwrap();
        let samples = vec![
            Sample {
                input: "1 2\n".to_string(),
                output: "3\n".to_string(),
            },
            Sample {
                input: "4 5\n".to_string(),
                output: "9\n".to_string(),
            },
        ];

        save_samples(temp.path(), &problem("A"), &samples).unwrap();

        let test_dir = temp.path().join("tests").join("A");
        assert_eq!(
            fs::read_to_string(test_dir.join("sample-1.in")).unwrap(),
            "1 2\n"
        );
        assert_eq!(
            fs::read_to_string(test_dir.join("sample-1.out")).unwrap(),
            "3\n"
        );
        assert_eq!(
            fs::read_to_string(test_dir.join("sample-2.in")).unwrap(),
            "4 5\n"
        );
        assert_eq!(
            fs::read_to_string(test_dir.join("sample-2.out")).unwrap(),
            "9\n"
        );
    }

    #[test]
    fn empty_samples_do_not_create_tests_directory() {
        let temp = tempfile::tempdir().unwrap();

        save_samples(temp.path(), &problem("A"), &[]).unwrap();

        assert!(!temp.path().join("tests").exists());
    }

    #[test]
    fn loads_samples_in_numeric_order() {
        let temp = tempfile::tempdir().unwrap();
        let test_dir = temp.path().join("tests").join("A");
        fs::create_dir_all(&test_dir).unwrap();
        fs::write(test_dir.join("sample-2.out"), "second output\n").unwrap();
        fs::write(test_dir.join("sample-1.in"), "first input\n").unwrap();
        fs::write(test_dir.join("sample-2.in"), "second input\n").unwrap();
        fs::write(test_dir.join("sample-1.out"), "first output\n").unwrap();
        fs::write(test_dir.join("README.txt"), "ignored").unwrap();

        let samples = load_samples(temp.path(), "A").unwrap();

        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].input, "first input\n");
        assert_eq!(samples[0].output, "first output\n");
        assert_eq!(samples[1].input, "second input\n");
        assert_eq!(samples[1].output, "second output\n");
    }

    #[test]
    fn missing_or_empty_problem_tests_returns_no_samples() {
        let temp = tempfile::tempdir().unwrap();

        assert!(load_samples(temp.path(), "A").unwrap().is_empty());

        fs::create_dir_all(temp.path().join("tests").join("A")).unwrap();
        assert!(load_samples(temp.path(), "A").unwrap().is_empty());
    }

    #[test]
    fn verified_samples_keep_zero_count_and_ignore_user_and_stress_data() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".atc")).unwrap();
        crate::user_input::create_user_input(temp.path(), "A", "custom input\n").unwrap();
        let stress_dir = temp.path().join(".atc/stress/A");
        fs::create_dir_all(&stress_dir).unwrap();
        fs::write(stress_dir.join("failed.in"), "stress input\n").unwrap();

        let zero = problem_with_sample_count("A", 0);
        assert!(
            load_verified_samples(temp.path(), &zero)
                .unwrap()
                .is_empty()
        );
        let one = problem_with_sample_count("A", 1);
        let error = load_verified_samples(temp.path(), &one).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("0 local samples"));
        assert_eq!(
            crate::user_input::load_user_inputs(temp.path(), "A").unwrap()[0].content,
            "custom input\n"
        );
        assert_eq!(
            fs::read_to_string(stress_dir.join("failed.in")).unwrap(),
            "stress input\n"
        );
    }

    #[test]
    fn tests_health_accepts_abc466_counts_without_interactive_problem_directory() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: [
                ("A", 3),
                ("B", 2),
                ("C", 0),
                ("D", 2),
                ("E", 3),
                ("F", 1),
                ("G", 3),
            ]
            .into_iter()
            .map(|(index, count)| problem_with_sample_count(index, count))
            .collect(),
        };
        for problem in &contest.problems {
            if problem.sample_count == 0 {
                continue;
            }
            for number in 1..=problem.sample_count {
                write_sample_pair(temp.path(), &problem.index, number, "edited UTF-8\n");
            }
        }

        assert_eq!(
            inspect_tests_health(temp.path(), &contest).unwrap(),
            TestsHealth::Healthy
        );

        fs::create_dir(temp.path().join("tests/C")).unwrap();
        assert_eq!(
            inspect_tests_health(temp.path(), &contest).unwrap(),
            TestsHealth::Healthy
        );

        write_sample_pair(temp.path(), "C", 1, "unexpected\n");
        assert_eq!(
            inspect_tests_health(temp.path(), &contest).unwrap(),
            TestsHealth::Broken
        );
    }

    #[test]
    fn tests_health_requires_the_exact_positive_canonical_structure() {
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 3)],
        };

        let missing = tempfile::tempdir().unwrap();
        assert_eq!(
            inspect_tests_health(missing.path(), &contest).unwrap(),
            TestsHealth::Broken
        );

        let empty = tempfile::tempdir().unwrap();
        fs::create_dir_all(empty.path().join("tests/A")).unwrap();
        assert_eq!(
            inspect_tests_health(empty.path(), &contest).unwrap(),
            TestsHealth::Broken
        );

        for scenario in ["two", "missing-pair", "gap", "extra"] {
            let temp = tempfile::tempdir().unwrap();
            match scenario {
                "two" => {
                    write_sample_pair(temp.path(), "A", 1, "one\n");
                    write_sample_pair(temp.path(), "A", 2, "two\n");
                }
                "missing-pair" => {
                    for number in 1..=3 {
                        write_sample_pair(temp.path(), "A", number, "sample\n");
                    }
                    fs::remove_file(temp.path().join("tests/A/sample-2.out")).unwrap();
                }
                "gap" => {
                    write_sample_pair(temp.path(), "A", 1, "one\n");
                    write_sample_pair(temp.path(), "A", 3, "three\n");
                }
                "extra" => {
                    for number in 1..=4 {
                        write_sample_pair(temp.path(), "A", number, "sample\n");
                    }
                }
                _ => unreachable!(),
            }
            assert_eq!(
                inspect_tests_health(temp.path(), &contest).unwrap(),
                TestsHealth::Broken,
                "{scenario}"
            );
        }

        let healthy = tempfile::tempdir().unwrap();
        for number in 1..=3 {
            write_sample_pair(healthy.path(), "A", number, "locally edited UTF-8\n");
        }
        fs::write(healthy.path().join("tests/memo.txt"), "unrelated").unwrap();
        fs::write(healthy.path().join("tests/A/memo.txt"), "unrelated").unwrap();
        assert_eq!(
            inspect_tests_health(healthy.path(), &contest).unwrap(),
            TestsHealth::Healthy
        );

        fs::write(healthy.path().join("tests/A/sample-2.in"), [0xff, 0xfe]).unwrap();
        assert_eq!(
            inspect_tests_health(healthy.path(), &contest).unwrap(),
            TestsHealth::Broken
        );
    }

    #[test]
    fn test_samples_reject_an_interrupted_or_completed_update_during_the_read() {
        for complete in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let destination = temp.path();
            let contest = Contest {
                contest_id: "abc466".into(),
                problems: vec![problem_with_sample_count("A", 1)],
            };
            let problem = &contest.problems[0];
            save_metadata(destination, &contest).unwrap();
            write_sample_pair(destination, "A", 1, "same\n");
            let staging = tempfile::Builder::new()
                .prefix(".atc-repair-")
                .tempdir_in(destination)
                .unwrap();
            save_metadata(staging.path(), &contest).unwrap();
            write_sample_pair(staging.path(), "A", 1, "same\n");

            let error =
                load_test_samples_with_hook(destination, &contest.contest_id, problem, || {
                    if complete {
                        replace_contest_data(
                            destination,
                            staging,
                            false,
                            ContestDataReplacement::TestsOnly,
                        )
                        .unwrap();
                    } else {
                        let staging = staging.keep();
                        safe_file::write_recovery_intent(
                            &staging,
                            &safe_file::RecoveryIdentity::new("contest", &contest.contest_id, None),
                        )
                        .unwrap();
                    }
                })
                .unwrap_err();

            if complete {
                assert_eq!(error.kind(), io::ErrorKind::Interrupted);
                assert_eq!(
                    load_test_samples(destination, &contest.contest_id, problem)
                        .unwrap()
                        .0
                        .len(),
                    1
                );
            } else {
                assert!(error.to_string().contains("requires recovery check"));
            }
        }
    }

    #[test]
    fn test_samples_use_the_live_count_and_reject_a_changed_task_binding() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path();
        let selected = problem_with_sample_count("A", 0);
        let mut contest = Contest {
            contest_id: "abc466".into(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        save_metadata(destination, &contest).unwrap();
        write_sample_pair(destination, "A", 1, "new sample\n");
        assert_eq!(
            load_test_samples(destination, &contest.contest_id, &selected)
                .unwrap()
                .0
                .len(),
            1
        );

        contest.problems[0].task_id = "abc466_changed".into();
        contest.problems[0].url = "https://atcoder.jp/contests/abc466/tasks/abc466_changed".into();
        save_metadata(destination, &contest).unwrap();
        let error = load_test_samples(destination, &contest.contest_id, &selected).unwrap_err();
        assert!(error.to_string().contains("task for problem A changed"));
    }

    #[test]
    fn load_samples_rejects_unsafe_problem_index_and_non_directories() {
        let temp = tempfile::tempdir().unwrap();

        let error = load_samples(temp.path(), "../outside").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        fs::write(temp.path().join("tests"), "not a directory").unwrap();
        let error = load_samples(temp.path(), "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        let second = tempfile::tempdir().unwrap();
        fs::create_dir(second.path().join("tests")).unwrap();
        fs::write(second.path().join("tests").join("A"), "not a directory").unwrap();
        let error = load_samples(second.path(), "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn rejects_missing_sample_pair_and_number_gap() {
        let temp = tempfile::tempdir().unwrap();
        let missing_pair = temp.path().join("tests").join("A");
        fs::create_dir_all(&missing_pair).unwrap();
        fs::write(missing_pair.join("sample-1.in"), "input").unwrap();

        let error = load_samples(temp.path(), "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("sample-1.out is missing"));

        let gap = temp.path().join("tests").join("B");
        fs::create_dir_all(&gap).unwrap();
        for number in [1, 3] {
            fs::write(gap.join(format!("sample-{number}.in")), "input").unwrap();
            fs::write(gap.join(format!("sample-{number}.out")), "output").unwrap();
        }

        let error = load_samples(temp.path(), "B").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("expected 2, found 3"));
    }

    #[test]
    fn rejects_noncanonical_and_invalid_sample_names() {
        let temp = tempfile::tempdir().unwrap();
        let duplicate = temp.path().join("tests").join("A");
        fs::create_dir_all(&duplicate).unwrap();
        fs::write(duplicate.join("sample-1.in"), "input").unwrap();
        fs::write(duplicate.join("sample-01.in"), "duplicate").unwrap();
        fs::write(duplicate.join("sample-1.out"), "output").unwrap();

        let error = load_samples(temp.path(), "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("canonical positive form"));

        let invalid = temp.path().join("tests").join("B");
        fs::create_dir_all(&invalid).unwrap();
        fs::write(invalid.join("sample-0.in"), "input").unwrap();

        let error = load_samples(temp.path(), "B").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_directory_used_as_sample_file() {
        let temp = tempfile::tempdir().unwrap();
        let test_dir = temp.path().join("tests").join("A");
        fs::create_dir_all(test_dir.join("sample-1.in")).unwrap();
        fs::write(test_dir.join("sample-1.out"), "output").unwrap();

        let error = load_samples(temp.path(), "A").unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn rejects_non_utf8_sample_contents() {
        let temp = tempfile::tempdir().unwrap();
        let test_dir = temp.path().join("tests").join("A");
        fs::create_dir_all(&test_dir).unwrap();
        fs::write(test_dir.join("sample-1.in"), [0xff]).unwrap();
        fs::write(test_dir.join("sample-1.out"), "output").unwrap();

        let error = load_samples(temp.path(), "A").unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_symlinked_tests_directory_and_sample_file() {
        let temp = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let external_problem = external.path().join("A");
        fs::create_dir(&external_problem).unwrap();
        fs::write(external_problem.join("sample-1.in"), "input").unwrap();
        fs::write(external_problem.join("sample-1.out"), "output").unwrap();

        if !create_directory_symlink(external.path(), &temp.path().join("tests")) {
            return;
        }
        let error = load_samples(temp.path(), "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        let second = tempfile::tempdir().unwrap();
        let problem_dir = second.path().join("tests").join("A");
        fs::create_dir_all(&problem_dir).unwrap();
        if !create_file_symlink(
            &external_problem.join("sample-1.in"),
            &problem_dir.join("sample-1.in"),
        ) {
            return;
        }
        fs::write(problem_dir.join("sample-1.out"), "output").unwrap();

        let error = load_samples(second.path(), "A").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rejects_non_utf8_file_name_in_sample_directory() {
        use std::os::unix::ffi::OsStringExt;

        let temp = tempfile::tempdir().unwrap();
        let test_dir = temp.path().join("tests").join("A");
        fs::create_dir_all(&test_dir).unwrap();

        let invalid_name = std::ffi::OsString::from_vec(vec![0xff]);
        fs::write(test_dir.join(invalid_name), "invalid").unwrap();

        let error = load_samples(temp.path(), "A").unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[cfg(windows)]
    #[test]
    fn rejects_non_unicode_sample_file_name() {
        use std::os::windows::ffi::OsStringExt;

        let invalid_name = std::ffi::OsString::from_wide(&[0xd800]);

        let error = parse_sample_filename(&invalid_name).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn creates_a_source_file_for_each_problem() {
        let temp = tempfile::tempdir().unwrap();
        let problems = vec![problem("A"), problem("B"), problem("C")];

        create_source_files(temp.path(), &problems, Language::Cpp, "template").unwrap();

        for problem in problems {
            assert_eq!(
                fs::read_to_string(temp.path().join(format!("{}.cpp", problem.index))).unwrap(),
                "template"
            );
        }
    }

    #[test]
    fn creates_one_source_file_with_the_requested_extension_and_contents() {
        let cpp = tempfile::tempdir().unwrap();
        let cpp_path = create_source_file(cpp.path(), "A", Language::Cpp, "cpp template").unwrap();
        assert_eq!(cpp_path, cpp.path().join("A.cpp"));
        assert_eq!(fs::read_to_string(cpp_path).unwrap(), "cpp template");

        let python = tempfile::tempdir().unwrap();
        let python_path =
            create_source_file(python.path(), "A", Language::Python, "python template").unwrap();
        assert_eq!(python_path, python.path().join("A.py"));
        assert_eq!(fs::read_to_string(python_path).unwrap(), "python template");
    }

    #[test]
    fn creating_one_source_file_returns_already_exists_without_overwriting() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("A.cpp");
        fs::write(&source, "complete user source").unwrap();

        let error = create_source_file(temp.path(), "A", Language::Cpp, "template")
            .expect_err("an existing source must not be overwritten");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(source).unwrap(), "complete user source");
    }

    #[test]
    fn creating_one_source_file_rejects_unsafe_names() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("cwd");
        fs::create_dir(&destination).unwrap();
        let absolute = temp.path().join("absolute");
        let unsafe_names = vec![
            "../outside".to_string(),
            "foo/bar".to_string(),
            "foo\\bar".to_string(),
            absolute
                .to_str()
                .expect("temporary path should be UTF-8")
                .to_string(),
        ];

        for name in unsafe_names {
            let error = create_source_file(&destination, &name, Language::Cpp, "template")
                .expect_err("an unsafe name must be rejected");
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "name: {name:?}");
        }

        assert!(!temp.path().join("outside.cpp").exists());
        assert!(!absolute.with_extension("cpp").exists());
        assert!(!destination.join("foo").exists());
    }

    #[cfg(windows)]
    #[test]
    fn creating_one_source_file_rejects_windows_alternate_data_stream_names() {
        let temp = tempfile::tempdir().unwrap();

        let error = create_source_file(temp.path(), "base:stream", Language::Cpp, "template")
            .expect_err("an alternate data stream name must be rejected");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!temp.path().join("base").exists());
    }

    #[test]
    fn creating_one_source_file_does_not_replace_a_directory_or_follow_a_symlink() {
        let directory_root = tempfile::tempdir().unwrap();
        let source_directory = directory_root.path().join("A.cpp");
        fs::create_dir(&source_directory).unwrap();

        create_source_file(directory_root.path(), "A", Language::Cpp, "template")
            .expect_err("a directory must not be replaced");
        assert!(source_directory.is_dir());

        let symlink_root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let external_source = external.path().join("user.cpp");
        fs::write(&external_source, "external user source").unwrap();
        let source_symlink = symlink_root.path().join("A.cpp");
        if !create_file_symlink(&external_source, &source_symlink) {
            return;
        }

        create_source_file(symlink_root.path(), "A", Language::Cpp, "template")
            .expect_err("a symlink must not be followed or replaced");
        assert_eq!(
            fs::read_to_string(external_source).unwrap(),
            "external user source"
        );
        assert!(
            fs::symlink_metadata(source_symlink)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(windows)]
    #[test]
    fn creating_one_source_file_respects_case_insensitive_existing_paths() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("A.cpp");
        fs::write(&source, "user source").unwrap();

        let error = create_source_file(temp.path(), "a", Language::Cpp, "template")
            .expect_err("a differently-cased existing source must not be overwritten");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(source).unwrap(), "user source");
    }

    #[test]
    fn existing_source_file_is_not_overwritten() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("A.cpp");
        fs::write(&source, "user source").unwrap();

        create_source_files(temp.path(), &[problem("A")], Language::Cpp, "template").unwrap();

        assert_eq!(fs::read_to_string(source).unwrap(), "user source");
    }

    #[test]
    fn creates_python_source_files_with_the_python_extension() {
        let temp = tempfile::tempdir().unwrap();
        let problems = vec![problem("A"), problem("B")];

        create_source_files(temp.path(), &problems, Language::Python, "python template").unwrap();

        for problem in problems {
            assert_eq!(
                fs::read_to_string(temp.path().join(format!("{}.py", problem.index))).unwrap(),
                "python template"
            );
            assert!(!temp.path().join(format!("{}.cpp", problem.index)).exists());
        }
    }

    #[test]
    fn existing_python_source_file_is_not_overwritten() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("A.py");
        fs::write(&source, "user source").unwrap();

        create_source_files(
            temp.path(),
            &[problem("A")],
            Language::Python,
            "python template",
        )
        .unwrap();

        assert_eq!(fs::read_to_string(source).unwrap(), "user source");
    }

    #[test]
    fn bulk_source_creation_propagates_non_already_exists_errors() {
        let temp = tempfile::tempdir().unwrap();
        let missing_destination = temp.path().join("missing");

        let error = create_source_files(
            &missing_destination,
            &[problem("A")],
            Language::Cpp,
            "template",
        )
        .expect_err("a missing destination error must be propagated");

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!missing_destination.exists());
    }

    #[test]
    fn rejects_problem_index_that_escapes_destination() {
        let temp = tempfile::tempdir().unwrap();

        let error = create_source_files(
            temp.path(),
            &[problem("../outside")],
            Language::Cpp,
            "template",
        )
        .expect_err("unsafe problem index should fail");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!temp.path().join("outside.cpp").exists());
    }

    #[test]
    fn rejects_unknown_metadata_version() {
        let temp = tempfile::tempdir().unwrap();
        let atc_dir = temp.path().join(".atc");
        fs::create_dir(&atc_dir).unwrap();
        fs::write(
            atc_dir.join("contest.toml"),
            "version = 2\ncontest_id = \"abc466\"\nproblems = []\n",
        )
        .unwrap();

        let error = load_metadata(temp.path()).expect_err("unknown version should fail");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_contest_id_that_escapes_root() {
        let temp = tempfile::tempdir().unwrap();

        let error = contest_path(temp.path(), "../outside")
            .expect_err("unsafe contest ID should be rejected");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn forced_refresh_rejects_a_symlinked_workspace_marker() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc350");
        let external = tempfile::tempdir().unwrap();
        fs::create_dir(&destination).unwrap();

        if !create_directory_symlink(external.path(), &destination.join(".atc")) {
            return;
        }

        let error = validate_refresh_destination(&destination, "abc350", true)
            .expect_err("force must not accept a symlinked marker");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn malformed_metadata_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let atc_dir = temp.path().join(".atc");
        fs::create_dir(&atc_dir).unwrap();

        fs::write(atc_dir.join("contest.toml"), "version = ???").unwrap();

        let error = load_metadata(temp.path()).expect_err("malformed metadata should fail");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn missing_required_metadata_field_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let atc_dir = temp.path().join(".atc");
        fs::create_dir(&atc_dir).unwrap();

        fs::write(atc_dir.join("contest.toml"), "version = 1\nproblems = []\n").unwrap();

        let error = load_metadata(temp.path()).expect_err("missing required field should fail");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn unknown_metadata_field_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let atc_dir = temp.path().join(".atc");
        fs::create_dir(&atc_dir).unwrap();

        fs::write(
            atc_dir.join("contest.toml"),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "problems = []\n",
                "unexpected = true\n",
            ),
        )
        .unwrap();

        let error = load_metadata(temp.path()).expect_err("unknown field should fail");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn metadata_only_replacement_rejects_unmanaged_tests_without_changing_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let old_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("OLD", 0)],
        };
        save_metadata(&destination, &old_contest).unwrap();
        fs::write(destination.join("tests"), "unmanaged and not a directory").unwrap();
        let tests_before = fs::read(destination.join("tests")).unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-repair-")
            .tempdir_in(&destination)
            .unwrap();
        let new_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 0)],
        };
        save_metadata(staging.path(), &new_contest).unwrap();

        let error = replace_contest_data(
            &destination,
            staging,
            false,
            ContestDataReplacement::MetadataOnly,
        )
        .expect_err("metadata-only repair must verify retained tests before installing metadata");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(load_metadata(&destination).unwrap(), old_contest);
        assert_eq!(fs::read(destination.join("tests")).unwrap(), tests_before);
    }

    #[test]
    fn tests_only_replacement_keeps_live_metadata_bytes_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        save_metadata(&destination, &contest).unwrap();
        write_sample_pair(&destination, "A", 1, "old\n");
        let metadata_before = fs::read(destination.join(".atc/contest.toml")).unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-repair-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        replace_contest_data(
            &destination,
            staging,
            false,
            ContestDataReplacement::TestsOnly,
        )
        .unwrap();

        assert_eq!(
            fs::read(destination.join(".atc/contest.toml")).unwrap(),
            metadata_before
        );
        assert_eq!(
            fs::read_to_string(destination.join("tests/A/sample-1.in")).unwrap(),
            "new input\n"
        );
    }

    #[test]
    fn tests_only_rolls_back_when_metadata_changes_after_old_tests_move() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        let mut changed_contest = contest.clone();
        changed_contest.problems[0].title = "Changed Problem A".to_string();
        save_metadata(&destination, &contest).unwrap();
        write_sample_pair(&destination, "A", 1, "old\n");

        let staging = tempfile::Builder::new()
            .prefix(".atc-repair-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_contest_data_with_hooks(
            &destination,
            staging,
            false,
            ContestDataReplacement::TestsOnly,
            || {},
            || save_metadata(&destination, &changed_contest).unwrap(),
            || {},
        )
        .expect_err("metadata changing after backup must abort and restore old tests");

        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(error.to_string().contains("was rolled back"));
        assert_eq!(load_metadata(&destination).unwrap(), changed_contest);
        assert_eq!(
            fs::read_to_string(destination.join("tests/A/sample-1.in")).unwrap(),
            "old\n"
        );
    }

    #[test]
    fn tests_only_rolls_back_when_metadata_comment_changes_after_old_tests_move() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        save_metadata(&destination, &contest).unwrap();
        write_sample_pair(&destination, "A", 1, "old\n");
        let metadata_path = destination.join(".atc/contest.toml");
        let original = fs::read(&metadata_path).unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-repair-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_contest_data_with_hooks(
            &destination,
            staging,
            false,
            ContestDataReplacement::TestsOnly,
            || {},
            || {
                let mut changed = original.clone();
                changed.extend_from_slice(b"# edited while repair was running\n");
                fs::write(&metadata_path, changed).unwrap();
            },
            || {},
        )
        .expect_err("comment-only changes must abort tests replacement");

        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(load_metadata(&destination).unwrap(), contest);
        let retained = fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".atc-aborted-repair-")
            })
            .expect("the attempted generation must be retained in a finalized abort archive");
        assert!(
            safe_file::read_completed_recovery(&retained)
                .unwrap()
                .is_contest()
        );
        assert_eq!(
            fs::read_to_string(retained.join("tests/A/sample-1.in")).unwrap(),
            "new input\n"
        );
        assert!(
            fs::read(&metadata_path)
                .unwrap()
                .ends_with(b"# edited while repair was running\n")
        );
        assert_eq!(
            fs::read_to_string(destination.join("tests/A/sample-1.in")).unwrap(),
            "old\n"
        );
    }

    #[test]
    fn tests_only_rolls_back_when_metadata_changes_after_new_tests_install() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        let mut changed_contest = contest.clone();
        changed_contest.problems[0].title = "Changed Problem A".to_string();
        save_metadata(&destination, &contest).unwrap();
        write_sample_pair(&destination, "A", 1, "old\n");

        let staging = tempfile::Builder::new()
            .prefix(".atc-repair-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_contest_data_with_hooks(
            &destination,
            staging,
            false,
            ContestDataReplacement::TestsOnly,
            || {},
            || {},
            || save_metadata(&destination, &changed_contest).unwrap(),
        )
        .expect_err("metadata changing after install must roll new tests back");

        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(error.to_string().contains("was rolled back"));
        assert_eq!(load_metadata(&destination).unwrap(), changed_contest);
        assert_eq!(
            fs::read_to_string(destination.join("tests/A/sample-1.in")).unwrap(),
            "old\n"
        );
    }

    #[test]
    fn tests_only_late_metadata_rollback_retains_a_modified_installed_generation() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        let mut changed_contest = contest.clone();
        changed_contest.problems[0].title = "Changed Problem A".to_string();
        save_metadata(&destination, &contest).unwrap();
        write_sample_pair(&destination, "A", 1, "old\n");

        let staging = tempfile::Builder::new()
            .prefix(".atc-repair-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_contest_data_with_hooks(
            &destination,
            staging,
            false,
            ContestDataReplacement::TestsOnly,
            || {},
            || {},
            || {
                fs::write(destination.join("tests/A/memo.txt"), "late user data\n").unwrap();
                save_metadata(&destination, &changed_contest).unwrap();
            },
        )
        .expect_err("late metadata change must retain the modified installed generation");

        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(load_metadata(&destination).is_err());
        assert_eq!(
            load_metadata_unchecked(&destination).unwrap(),
            changed_contest
        );
        assert_eq!(
            fs::read_to_string(destination.join("tests/A/sample-1.in")).unwrap(),
            "old\n"
        );
        assert!(!destination.join("tests/A/memo.txt").exists());

        let recovery = fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".atc-repair-")
            })
            .expect("the moved-out installed generation must be retained");
        assert!(error.to_string().contains(&recovery.display().to_string()));
        assert_eq!(
            fs::read_to_string(recovery.join("tests/A/sample-1.in")).unwrap(),
            "new input\n"
        );
        assert_eq!(
            fs::read_to_string(recovery.join("tests/A/memo.txt")).unwrap(),
            "late user data\n"
        );
    }

    #[test]
    fn tests_only_post_move_reinspection_rolls_back_late_unowned_content() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        save_metadata(&destination, &contest).unwrap();
        write_sample_pair(&destination, "A", 1, "old\n");
        let metadata_before = fs::read(destination.join(".atc/contest.toml")).unwrap();
        let old_tests = destination.join("tests/A");

        let staging = tempfile::Builder::new()
            .prefix(".atc-repair-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_contest_data_with_hooks(
            &destination,
            staging,
            false,
            ContestDataReplacement::TestsOnly,
            || fs::write(old_tests.join("memo.txt"), "late user data").unwrap(),
            || {},
            || {},
        )
        .expect_err("late unmanaged content must be detected after moving tests");

        assert!(error.to_string().contains("memo.txt"));
        assert_eq!(
            fs::read_to_string(destination.join("tests/A/sample-1.in")).unwrap(),
            "old\n"
        );
        assert_eq!(
            fs::read_to_string(destination.join("tests/A/memo.txt")).unwrap(),
            "late user data"
        );
        assert_eq!(
            fs::read(destination.join(".atc/contest.toml")).unwrap(),
            metadata_before
        );
    }

    #[test]
    fn tests_only_install_race_retains_recovery_without_touching_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        save_metadata(&destination, &contest).unwrap();
        write_sample_pair(&destination, "A", 1, "old\n");
        let metadata_before = fs::read(destination.join(".atc/contest.toml")).unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-repair-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();
        let competing_tests = destination.join("tests");

        let error = replace_contest_data_with_hooks(
            &destination,
            staging,
            false,
            ContestDataReplacement::TestsOnly,
            || {},
            || {
                fs::create_dir(&competing_tests).unwrap();
                fs::write(competing_tests.join("competitor.txt"), "keep me").unwrap();
            },
            || {},
        )
        .expect_err("a competing tests generation must block install and rollback");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(error.to_string().contains("rollback also failed"));
        assert_eq!(
            fs::read_to_string(competing_tests.join("competitor.txt")).unwrap(),
            "keep me"
        );
        assert_eq!(
            fs::read(destination.join(".atc/contest.toml")).unwrap(),
            metadata_before
        );
        let recovery = fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".atc-repair-")
            })
            .expect("failed rollback must retain both tests generations");
        assert_eq!(
            fs::read_to_string(recovery.join("previous-tests/A/sample-1.in")).unwrap(),
            "old\n"
        );
        assert_eq!(
            fs::read_to_string(recovery.join("tests/A/sample-1.in")).unwrap(),
            "new input\n"
        );
    }

    #[test]
    fn tests_replacement_preflight_separates_health_from_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 3)],
        };
        write_sample_pair(temp.path(), "A", 1, "one\n");
        write_sample_pair(temp.path(), "A", 2, "two\n");
        fs::write(temp.path().join("tests/A/memo.txt"), "keep me").unwrap();

        assert_eq!(
            inspect_tests_health(temp.path(), &contest).unwrap(),
            TestsHealth::Broken
        );
        let error = preflight_tests_update(temp.path(), &contest, false)
            .expect_err("unmanaged content must block whole-tests replacement");
        assert!(error.to_string().contains("memo.txt"));
        assert_eq!(
            fs::read_to_string(temp.path().join("tests/A/memo.txt")).unwrap(),
            "keep me"
        );
    }

    #[test]
    fn refresh_replacement_rejects_tests_file_without_changing_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let old_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("OLD")],
        };
        save_metadata(&destination, &old_contest).unwrap();
        fs::write(destination.join("tests"), "user file").unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        let new_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("NEW")],
        };
        save_metadata(staging.path(), &new_contest).unwrap();

        let error = replace_refresh_data(&destination, staging, false)
            .expect_err("a tests file must not be deleted as a directory");

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            fs::read_to_string(destination.join("tests")).unwrap(),
            "user file"
        );
        assert_eq!(load_metadata(&destination).unwrap(), old_contest);
    }

    #[test]
    fn refresh_replacement_preserves_unowned_entries_and_leaves_workspace_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let old_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(&destination, &old_contest).unwrap();
        let old_tests = destination.join("tests").join("A");
        fs::create_dir_all(&old_tests).unwrap();
        fs::write(old_tests.join("sample-1.in"), "old input\n").unwrap();
        fs::write(old_tests.join("sample-1.out"), "old output\n").unwrap();
        fs::write(old_tests.join("README.txt"), "user notes\n").unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        let new_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(staging.path(), &new_contest).unwrap();
        save_samples(
            staging.path(),
            &new_contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_refresh_data(&destination, staging, false)
            .expect_err("refresh must not delete an unowned test entry");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("README.txt"));
        assert_eq!(
            fs::read_to_string(old_tests.join("README.txt")).unwrap(),
            "user notes\n"
        );
        assert_eq!(
            fs::read_to_string(old_tests.join("sample-1.in")).unwrap(),
            "old input\n"
        );
        assert_eq!(load_metadata(&destination).unwrap(), old_contest);
    }

    #[test]
    fn duplicate_task_manifest_contributes_safe_old_indices_to_refresh_ownership() {
        let destination = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        fs::create_dir(destination.path().join(".atc")).unwrap();
        fs::write(
            destination.path().join(".atc/contest.toml"),
            concat!(
                "version = 1\ncontest_id = \"abc466\"\n",
                "[[problems]]\nindex = \"A\"\ntitle = \"A\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
                "sample_count = 0\n",
                "[[problems]]\nindex = \"Z\"\ntitle = \"Z\"\n",
                "task_id = \"abc466_a\"\n",
                "url = \"https://atcoder.jp/contests/abc466/tasks/abc466_a\"\n",
                "sample_count = 0\n",
            ),
        )
        .unwrap();
        save_metadata(
            staging.path(),
            &Contest {
                contest_id: "abc466".to_string(),
                problems: vec![Problem {
                    index: "A".to_string(),
                    title: "A".to_string(),
                    task_id: "abc466_a".to_string(),
                    url: "https://atcoder.jp/contests/abc466/tasks/abc466_a".to_string(),
                    sample_count: 0,
                }],
            },
        )
        .unwrap();

        let replacement = load_metadata(staging.path()).unwrap();
        let indices = existing_owned_problem_indices(destination.path(), &replacement).unwrap();
        assert_eq!(indices, HashSet::from(["A".to_string(), "Z".to_string()]));
    }

    #[test]
    fn refresh_ownership_distinguishes_case_aliases_from_distinct_directories() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("Z")],
        };
        save_metadata(&destination, &contest).unwrap();
        let metadata = destination.join(".atc/contest.toml");
        let original = fs::read(&metadata).unwrap();
        write_sample_pair(&destination, "z", 1, "lowercase\n");
        let uppercase = destination.join("tests/Z");
        let is_alias = uppercase.try_exists().unwrap();
        if !is_alias {
            write_sample_pair(&destination, "Z", 1, "uppercase\n");
        }

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        write_sample_pair(staging.path(), "Z", 1, "official\n");
        let result = replace_refresh_data(&destination, staging, false);

        if is_alias {
            result.expect("the alternate spelling refers to the managed directory");
            assert_eq!(
                fs::read(uppercase.join("sample-1.in")).unwrap(),
                b"official\n"
            );
        } else {
            let error = result.expect_err("the lowercase directory is a different object");
            assert!(error.to_string().contains("unowned entry"));
            assert!(
                error
                    .to_string()
                    .contains(destination.join("tests/z").to_str().unwrap())
            );
            assert_eq!(fs::read(&metadata).unwrap(), original);
            assert_eq!(
                fs::read(uppercase.join("sample-1.in")).unwrap(),
                b"uppercase\n"
            );
            assert_eq!(
                fs::read(destination.join("tests/z/sample-1.in")).unwrap(),
                b"lowercase\n"
            );
        }
    }

    #[test]
    fn refresh_replacement_does_not_claim_a_noncanonical_sample_name() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let old_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(&destination, &old_contest).unwrap();
        let old_tests = destination.join("tests").join("A");
        fs::create_dir_all(&old_tests).unwrap();
        fs::write(old_tests.join("sample-01.in"), "user input\n").unwrap();
        fs::write(old_tests.join("sample-01.out"), "user output\n").unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &old_contest).unwrap();
        save_samples(
            staging.path(),
            &old_contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_refresh_data(&destination, staging, false)
            .expect_err("a noncanonical sample name must not be treated as refresh-owned");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("sample-01.in"));
        assert_eq!(
            fs::read_to_string(old_tests.join("sample-01.in")).unwrap(),
            "user input\n"
        );
        assert_eq!(load_metadata(&destination).unwrap(), old_contest);
    }

    #[test]
    fn refresh_replacement_does_not_follow_or_claim_a_sample_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(&destination, &contest).unwrap();
        let old_tests = destination.join("tests").join("A");
        fs::create_dir_all(&old_tests).unwrap();
        let external_input = temp.path().join("external-input.txt");
        fs::write(&external_input, "external user input\n").unwrap();
        let linked_input = old_tests.join("sample-1.in");
        if !create_file_symlink(&external_input, &linked_input) {
            return;
        }
        fs::write(old_tests.join("sample-1.out"), "old output\n").unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_refresh_data(&destination, staging, false)
            .expect_err("a sample symlink must not be treated as refresh-owned");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            fs::read_to_string(&external_input).unwrap(),
            "external user input\n"
        );
        assert!(
            fs::symlink_metadata(&linked_input)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(load_metadata(&destination).unwrap(), contest);
    }

    #[test]
    fn wrong_contest_prior_metadata_cannot_broaden_refresh_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let unrelated_contest = Contest {
            contest_id: "other-contest".to_string(),
            problems: vec![Problem {
                index: "LOCAL".to_string(),
                title: "Local problem".to_string(),
                task_id: "other-contest_local".to_string(),
                url: "https://atcoder.jp/contests/other-contest/tasks/other-contest_local"
                    .to_string(),
                sample_count: 0,
            }],
        };
        save_metadata(&destination, &unrelated_contest).unwrap();
        let local_tests = destination.join("tests").join("LOCAL");
        fs::create_dir_all(&local_tests).unwrap();
        fs::write(local_tests.join("sample-1.in"), "user input\n").unwrap();
        fs::write(local_tests.join("sample-1.out"), "user output\n").unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        let new_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(staging.path(), &new_contest).unwrap();
        save_samples(
            staging.path(),
            &new_contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_refresh_data(&destination, staging, false)
            .expect_err("wrong-contest metadata must not claim the LOCAL test namespace");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("contest ID mismatch"));
        assert_eq!(
            fs::read_to_string(local_tests.join("sample-1.in")).unwrap(),
            "user input\n"
        );
        assert_eq!(load_metadata(&destination).unwrap(), unrelated_contest);
    }

    #[test]
    fn duplicate_prior_metadata_cannot_broaden_refresh_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir_all(destination.join(".atc")).unwrap();
        fs::write(
            destination.join(".atc").join("contest.toml"),
            concat!(
                "version = 1\n",
                "contest_id = \"abc466\"\n",
                "[[problems]]\n",
                "index = \"LOCAL\"\n",
                "title = \"Local\"\n",
                "task_id = \"local\"\n",
                "url = \"https://example.invalid/local\"\n",
                "sample_count = 0\n",
                "[[problems]]\n",
                "index = \"local\"\n",
                "title = \"Duplicate\"\n",
                "task_id = \"duplicate\"\n",
                "url = \"https://example.invalid/duplicate\"\n",
                "sample_count = 0\n",
            ),
        )
        .unwrap();
        let local_tests = destination.join("tests").join("LOCAL");
        fs::create_dir_all(&local_tests).unwrap();
        fs::write(local_tests.join("sample-1.in"), "user input\n").unwrap();
        fs::write(local_tests.join("sample-1.out"), "user output\n").unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        let new_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(staging.path(), &new_contest).unwrap();

        let error = replace_refresh_data(&destination, staging, false)
            .expect_err("duplicate prior indices must invalidate all prior ownership claims");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("duplicate problem index"));
        assert_eq!(
            fs::read_to_string(local_tests.join("sample-1.in")).unwrap(),
            "user input\n"
        );
    }

    #[test]
    fn refresh_post_move_reinspection_restores_a_late_unowned_entry() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(&destination, &contest).unwrap();
        let old_tests = destination.join("tests").join("A");
        fs::create_dir_all(&old_tests).unwrap();
        fs::write(old_tests.join("sample-1.in"), "old input\n").unwrap();
        fs::write(old_tests.join("sample-1.out"), "old output\n").unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_refresh_data_with_hooks(
            &destination,
            staging,
            false,
            || fs::write(old_tests.join("notes.txt"), "late user data\n").unwrap(),
            || {},
            || {},
        )
        .expect_err("post-move validation must detect the late unowned entry");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            fs::read_to_string(old_tests.join("notes.txt")).unwrap(),
            "late user data\n"
        );
        assert_eq!(
            fs::read_to_string(old_tests.join("sample-1.in")).unwrap(),
            "old input\n"
        );
        assert!(load_metadata(&destination).is_err());
        assert_eq!(load_metadata_unchecked(&destination).unwrap(), contest);
        let retained_staging = fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".atc-refresh-")
            })
            .expect("failed replacement retains staged files for recovery review");
        assert_eq!(
            fs::read_to_string(retained_staging.join("tests/A/sample-1.in")).unwrap(),
            "new input\n"
        );
    }

    #[test]
    fn refresh_install_and_rollback_race_preserves_competitor_and_recovery_data() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(&destination, &contest).unwrap();
        let old_tests = destination.join("tests").join("A");
        fs::create_dir_all(&old_tests).unwrap();
        fs::write(old_tests.join("sample-1.in"), "old input\n").unwrap();
        fs::write(old_tests.join("sample-1.out"), "old output\n").unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let competing_tests = destination.join("tests");
        let error = replace_refresh_data_with_hooks(
            &destination,
            staging,
            false,
            || {},
            || {
                fs::create_dir(&competing_tests).unwrap();
                fs::write(competing_tests.join("competitor.txt"), "keep me\n").unwrap();
            },
            || {},
        )
        .expect_err("a competing tests destination must block install and rollback");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(error.to_string().contains("rollback also failed"));
        assert!(error.to_string().contains("recovery data kept at"));
        assert_eq!(
            fs::read_to_string(competing_tests.join("competitor.txt")).unwrap(),
            "keep me\n"
        );
        let recovery = fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".atc-refresh-")
            })
            .expect("failed rollback must retain the refresh staging directory");
        assert_eq!(
            fs::read_to_string(
                recovery
                    .join("previous-tests")
                    .join("A")
                    .join("sample-1.in")
            )
            .unwrap(),
            "old input\n"
        );
        assert_eq!(
            fs::read_to_string(recovery.join("tests").join("A").join("sample-1.in")).unwrap(),
            "new input\n"
        );
        assert!(load_metadata(&destination).is_err());
        assert_eq!(load_metadata_unchecked(&destination).unwrap(), contest);
    }

    #[test]
    fn refresh_cleanup_preserves_a_late_unowned_staging_file() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(&destination, &contest).unwrap();
        let old_tests = destination.join("tests/A");
        fs::create_dir_all(&old_tests).unwrap();
        fs::write(old_tests.join("sample-1.in"), "old input\n").unwrap();
        fs::write(old_tests.join("sample-1.out"), "old output\n").unwrap();
        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        let staging_path = staging.path().to_path_buf();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();
        let inserted = staging_path.join("user-note.txt");

        let result = replace_refresh_data_with_cleanup_hook(
            &destination,
            staging,
            false,
            || {},
            || {},
            || {},
            || fs::write(&inserted, "keep me\n").unwrap(),
        );
        assert!(
            result.is_err(),
            "unknown staging content must prevent success"
        );
        assert_eq!(fs::read_to_string(&inserted).unwrap(), "keep me\n");
        assert_eq!(
            fs::read_to_string(destination.join("tests/A/sample-1.in")).unwrap(),
            "new input\n"
        );
    }

    #[test]
    #[cfg(windows)]
    fn rc13_refresh_retries_after_first_move_sharing_violation() {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path();
        let contest = Contest {
            contest_id: "abc466".into(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        save_metadata(destination, &contest).unwrap();
        write_sample_pair(destination, "A", 1, "old\n");
        let stage = || {
            let staging = tempfile::Builder::new()
                .prefix(".atc-refresh-")
                .tempdir_in(destination)
                .unwrap();
            save_metadata(staging.path(), &contest).unwrap();
            write_sample_pair(staging.path(), "A", 1, "new\n");
            staging
        };
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(destination.join("tests"))
            .unwrap();
        let error = replace_refresh_data(destination, stage(), false).unwrap_err();
        drop(held);
        assert!(error.to_string().contains("os error 32"));
        assert_eq!(load_metadata(destination).unwrap(), contest);
        assert_eq!(load_samples(destination, "A").unwrap()[0].input, "old\n");
        let aborted = fs::read_dir(destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".atc-aborted-")
            })
            .unwrap();
        assert_eq!(
            fs::read_to_string(aborted.join("tests/A/sample-1.in")).unwrap(),
            "new\n"
        );
        replace_refresh_data(destination, stage(), false).unwrap();
        assert_eq!(load_samples(destination, "A").unwrap()[0].input, "new\n");
    }

    #[test]
    fn completed_contest_refresh_retains_previous_metadata_and_tests() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let old = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        save_metadata(&destination, &old).unwrap();
        write_sample_pair(&destination, "A", 1, "old\n");
        let old_metadata = fs::read(destination.join(".atc/contest.toml")).unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        let new = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("B", 1)],
        };
        save_metadata(staging.path(), &new).unwrap();
        save_samples(
            staging.path(),
            &new.problems[0],
            &[Sample {
                input: "new\n".to_string(),
                output: "new\n".to_string(),
            }],
        )
        .unwrap();
        replace_refresh_data(&destination, staging, false).unwrap();

        let recovery = fs::read_dir(&destination)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".atc-recovery-")
            })
            .expect("completed refresh must retain previous files");
        assert_eq!(
            fs::read(recovery.join("previous-contest.toml")).unwrap(),
            old_metadata
        );
        assert_eq!(
            fs::read_to_string(recovery.join("previous-tests/A/sample-1.in")).unwrap(),
            "old\n"
        );
        assert_eq!(load_metadata(&destination).unwrap(), new);
    }

    #[test]
    fn valid_external_edit_of_previous_tests_aborts_refresh_completion() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let old = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        save_metadata(&destination, &old).unwrap();
        write_sample_pair(&destination, "A", 1, "old\n");
        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &old).unwrap();
        save_samples(
            staging.path(),
            &old.problems[0],
            &[Sample {
                input: "new\n".to_string(),
                output: "new\n".to_string(),
            }],
        )
        .unwrap();
        let staging_path = staging.path().to_path_buf();
        let result = replace_refresh_data_with_cleanup_hook(
            &destination,
            staging,
            false,
            || {},
            || {},
            || {},
            || {
                fs::write(
                    staging_path.join("previous-tests/A/sample-1.in"),
                    "external\n",
                )
                .unwrap()
            },
        );
        assert!(result.is_err(), "external edit must stop completion");
        assert_eq!(
            fs::read_to_string(staging_path.join("previous-tests/A/sample-1.in")).unwrap(),
            "external\n"
        );
    }

    #[test]
    fn same_content_tests_directory_replacement_is_detected_by_identity() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem_with_sample_count("A", 1)],
        };
        save_metadata(&destination, &contest).unwrap();
        write_sample_pair(&destination, "A", 1, "old\n");
        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new\n".to_string(),
                output: "new\n".to_string(),
            }],
        )
        .unwrap();
        let moved_original = temp.path().join("original-tests");
        let result = replace_refresh_data_with_cleanup_hook(
            &destination,
            staging,
            false,
            || {
                fs::rename(destination.join("tests"), &moved_original).unwrap();
                write_sample_pair(&destination, "A", 1, "old\n");
            },
            || {},
            || {},
            || {},
        );
        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(moved_original.join("A/sample-1.in")).unwrap(),
            "old\n"
        );
    }

    #[test]
    fn incomplete_contest_staging_is_not_a_completed_recovery_area() {
        for stage in ["prepared", "old-moved", "new-installed"] {
            let temp = tempfile::tempdir().unwrap();
            let destination = temp.path().join("abc466");
            fs::create_dir(&destination).unwrap();
            let old = Contest {
                contest_id: "abc466".to_string(),
                problems: vec![problem("A")],
            };
            save_metadata(&destination, &old).unwrap();
            let old_bytes = fs::read(destination.join(".atc/contest.toml")).unwrap();
            let staging = destination.join(".atc-refresh-interrupted");
            fs::create_dir(&staging).unwrap();
            safe_file::write_recovery_intent(
                &staging,
                &safe_file::RecoveryIdentity::new("contest", "abc466", None),
            )
            .unwrap();
            if stage != "prepared" {
                fs::write(staging.join("previous-contest.toml"), &old_bytes).unwrap();
            }
            if stage == "new-installed" {
                let new = Contest {
                    contest_id: "abc466".to_string(),
                    problems: vec![problem("B")],
                };
                save_metadata(&destination, &new).unwrap();
            }
            assert!(load_metadata(&destination).is_err(), "{stage}");
            assert!(fs::read(staging.join("recovery-intent.toml")).is_ok());
        }
    }

    #[test]
    fn failed_contest_completion_record_preserves_staging_and_blocks_read() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(&destination, &contest).unwrap();
        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        let staging_path = staging.path().to_path_buf();
        save_metadata(staging.path(), &contest).unwrap();
        let error = replace_refresh_data_with_cleanup_hook(
            &destination,
            staging,
            false,
            || {},
            || {},
            || {},
            || fs::write(staging_path.join("recovery-complete.toml"), "partial\n").unwrap(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("recovery completion failed"));
        assert_eq!(
            fs::read_to_string(staging_path.join("recovery-complete.toml")).unwrap(),
            "partial\n"
        );
        assert!(load_metadata(&destination).is_err());
    }

    #[test]
    fn refresh_preflight_failure_preserves_unowned_staging_content() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        let staging_path = staging.path().to_path_buf();
        fs::create_dir(staging_path.join(".atc")).unwrap();
        fs::write(staging_path.join(".atc/contest.toml"), "broken = [\n").unwrap();
        let note = staging_path.join("user-note.txt");
        fs::write(&note, "keep me\n").unwrap();

        let error = replace_refresh_data_with_snapshot(
            &destination,
            staging,
            true,
            None,
            |_| Ok(()),
            UpdateCancellation::default(),
        )
        .expect_err("invalid staged metadata must stop refresh");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error
                .to_string()
                .contains(&staging_path.display().to_string())
        );
        assert_eq!(fs::read_to_string(&note).unwrap(), "keep me\n");
    }

    #[test]
    fn metadata_replacement_detects_a_late_same_bytes_file_swap() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(&destination, &contest).unwrap();
        let metadata_path = destination.join(".atc/contest.toml");
        let original = fs::read(&metadata_path).unwrap();
        let moved_by_editor = destination.join("editor-original.toml");
        let old_tests = destination.join("tests/A");
        fs::create_dir_all(&old_tests).unwrap();
        fs::write(old_tests.join("sample-1.in"), "old input\n").unwrap();
        fs::write(old_tests.join("sample-1.out"), "old output\n").unwrap();
        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_refresh_data_with_hooks(
            &destination,
            staging,
            false,
            || {},
            || {
                fs::rename(&metadata_path, &moved_by_editor).unwrap();
                fs::write(&metadata_path, &original).unwrap();
            },
            || {},
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(fs::read(&metadata_path).unwrap(), original);
        assert_eq!(fs::read(&moved_by_editor).unwrap(), original);
        assert_eq!(
            fs::read_to_string(old_tests.join("sample-1.in")).unwrap(),
            "old input\n"
        );
    }

    #[test]
    fn metadata_replacement_preserves_a_previous_file_edited_after_move() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(&destination, &contest).unwrap();
        let old_tests = destination.join("tests/A");
        fs::create_dir_all(&old_tests).unwrap();
        fs::write(old_tests.join("sample-1.in"), "old input\n").unwrap();
        fs::write(old_tests.join("sample-1.out"), "old output\n").unwrap();
        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        let staging_path = staging.path().to_path_buf();
        save_metadata(staging.path(), &contest).unwrap();
        save_samples(
            staging.path(),
            &contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let previous = staging_path.join("previous-contest.toml");
        let error = replace_refresh_data_with_hooks(
            &destination,
            staging,
            false,
            || {},
            || {},
            || {
                let mut metadata = fs::read(&previous).unwrap();
                metadata.extend_from_slice(b"# concurrent comment\n");
                fs::write(&previous, metadata).unwrap();
            },
        )
        .expect_err("changed previous metadata must remain available for recovery");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(error.to_string().contains("recovery data kept at"));
        assert!(
            fs::read(&previous)
                .unwrap()
                .ends_with(b"# concurrent comment\n")
        );
        assert_eq!(
            fs::read_to_string(destination.join("tests/A/sample-1.in")).unwrap(),
            "new input\n"
        );
    }

    #[test]
    fn refresh_final_reinspection_keeps_a_late_changed_previous_generation() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc466");
        fs::create_dir(&destination).unwrap();
        let old_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("A")],
        };
        save_metadata(&destination, &old_contest).unwrap();
        let old_tests = destination.join("tests").join("A");
        fs::create_dir_all(&old_tests).unwrap();
        fs::write(old_tests.join("sample-1.in"), "old input\n").unwrap();
        fs::write(old_tests.join("sample-1.out"), "old output\n").unwrap();

        let staging = tempfile::Builder::new()
            .prefix(".atc-refresh-")
            .tempdir_in(&destination)
            .unwrap();
        let staging_path = staging.path().to_path_buf();
        let new_contest = Contest {
            contest_id: "abc466".to_string(),
            problems: vec![problem("B")],
        };
        save_metadata(staging.path(), &new_contest).unwrap();
        save_samples(
            staging.path(),
            &new_contest.problems[0],
            &[Sample {
                input: "new input\n".to_string(),
                output: "new output\n".to_string(),
            }],
        )
        .unwrap();

        let error = replace_refresh_data_with_hooks(
            &destination,
            staging,
            false,
            || {},
            || {},
            || {
                fs::write(
                    staging_path
                        .join("previous-tests")
                        .join("A")
                        .join("notes.txt"),
                    "late user data\n",
                )
                .unwrap();
            },
        )
        .expect_err("a changed previous generation must be retained instead of cleaned");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("recovery data kept at"));
        assert_eq!(
            fs::read_to_string(
                staging_path
                    .join("previous-tests")
                    .join("A")
                    .join("notes.txt")
            )
            .unwrap(),
            "late user data\n"
        );
        assert_eq!(
            fs::read_to_string(
                staging_path
                    .join("previous-tests")
                    .join("A")
                    .join("sample-1.in")
            )
            .unwrap(),
            "old input\n"
        );
        assert_eq!(
            fs::read_to_string(destination.join("tests").join("B").join("sample-1.in")).unwrap(),
            "new input\n"
        );
        assert!(load_metadata(&destination).is_err());
        assert_eq!(load_metadata_unchecked(&destination).unwrap(), new_contest);
    }

    #[test]
    fn task_manifest_snapshot_enforces_the_diagnostic_size_limit() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("abc483");
        let marker = destination.join(".atc");
        fs::create_dir_all(&marker).unwrap();
        let manifest = marker.join("contest.toml");
        let directory = open_contest_destination_nofollow(&destination).unwrap();
        let file = fs::File::create(&manifest).unwrap();

        for size in [
            MAX_CONTEST_METADATA_BYTES - 1,
            MAX_CONTEST_METADATA_BYTES,
            MAX_CONTEST_METADATA_BYTES + 1,
        ] {
            file.set_len(size).unwrap();
            let snapshot = test_manifest_snapshot(&destination, &directory);
            if size <= MAX_CONTEST_METADATA_BYTES {
                let (snapshot, metadata, _) = snapshot.unwrap();
                assert_eq!(snapshot.bytes.len() as u64, size);
                assert_eq!(metadata.len(), size);
                assert!(
                    snapshot.bytes.capacity() < 2 * snapshot.bytes.len(),
                    "the bounded read doubled the buffer for a {size}-byte manifest"
                );
            } else {
                assert_eq!(snapshot.unwrap_err().kind(), io::ErrorKind::InvalidData);
            }
        }
    }
}
