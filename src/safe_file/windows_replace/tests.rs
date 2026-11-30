use super::*;
use crate::safe_file::windows_acl_test_support::{self as acl, ParentAcl, Trustee};
use cap_std::{ambient_authority, fs::Dir};
use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::PathBuf;

const ORIGINAL: &[u8] = b"original\n";
const CANDIDATE: &[u8] = b"candidate\n";

struct Case {
    _temp: tempfile::TempDir,
    directory: PathBuf,
    target: PathBuf,
}

impl Case {
    fn new(parent: ParentAcl) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("state");
        fs::create_dir(&directory).unwrap();
        acl::set_parent_acl(&directory, parent);
        let target = directory.join("target.toml");
        fs::write(&target, ORIGINAL).unwrap();
        Self {
            _temp: temp,
            directory,
            target,
        }
    }

    fn dir(&self) -> Dir {
        Dir::open_ambient_dir(&self.directory, ambient_authority()).unwrap()
    }

    fn open_baseline(&self) -> File {
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&self.target)
            .unwrap()
    }

    /// Stages, preserves, and publishes CANDIDATE like the stores do.
    fn replace(&self) -> io::Result<()> {
        let baseline_file = self.open_baseline();
        let baseline = WindowsMetadata::read(&baseline_file)?;
        let dir = self.dir();
        let mut staged = StagedReplacement::create(&dir, ".test-staging-")?;
        staged.file_mut().write_all(CANDIDATE)?;
        preserve(&baseline_file, &baseline, staged.file())?;
        staged.file().sync_all()?;
        let expected = file_id(&baseline_file)?;
        staged.publish(&dir, OsStr::new("target.toml"), |target| {
            Ok(file_id(target)? == expected)
        })
    }

    fn staging_entries(&self) -> Vec<String> {
        fs::read_dir(&self.directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".test-staging-"))
            .collect()
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        // Restore access so the temporary directory can be removed.
        for entry in fs::read_dir(&self.directory)
            .into_iter()
            .flatten()
            .flatten()
        {
            acl::restore_full_control(&entry.path());
            acl::set_attributes(&entry.path(), FILE_ATTRIBUTE_NORMAL);
        }
    }
}

fn file_id(file: &File) -> io::Result<(u64, u128)> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_ID_INFO, FileIdInfo};
    let mut info = FILE_ID_INFO::default();
    // SAFETY: live handle and a writable buffer of the requested class.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((
        info.VolumeSerialNumber,
        u128::from_le_bytes(info.FileId.Identifier),
    ))
}

#[test]
fn every_acl_shape_is_preserved_byte_for_byte_and_never_widens_access() {
    for parent in [ParentAcl::Legacy, ParentAcl::AutoInherited] {
        for shape in acl::dacl_shapes() {
            let label = shape.label;
            let case = Case::new(parent);
            shape.apply(&case.target);
            let dacl = acl::dacl_bytes(&case.target);
            let writable = acl::can_open_for_write(&case.target);
            for round in 0..3 {
                case.replace()
                    .unwrap_or_else(|error| panic!("{parent:?} {label} round {round}: {error}"));
                assert_eq!(
                    acl::dacl_bytes(&case.target),
                    dacl,
                    "{parent:?} {label} round {round}"
                );
                assert_eq!(
                    acl::can_open_for_write(&case.target),
                    writable,
                    "{parent:?} {label} round {round}"
                );
            }
            assert_eq!(fs::read(&case.target).unwrap(), CANDIDATE);
            assert!(case.staging_entries().is_empty(), "{parent:?} {label}");
        }
    }
}

#[test]
fn parent_shapes_produce_the_expected_inheritance_preconditions() {
    let legacy = Case::new(ParentAcl::Legacy);
    assert_eq!(acl::dacl_control(&legacy.target) & 0x1400, 0);
    let auto = Case::new(ParentAcl::AutoInherited);
    assert_eq!(
        acl::dacl_control(&auto.target) & 0x1400,
        SE_DACL_AUTO_INHERITED
    );
}

#[test]
fn candidate_is_owner_only_until_the_baseline_dacl_is_applied() {
    let case = Case::new(ParentAcl::AutoInherited);
    let dir = case.dir();
    let staged = StagedReplacement::create(&dir, ".test-staging-").unwrap();
    let path = case.directory.join(staged.name());
    let dacl = acl::dacl_bytes(&path);
    let control = u16::from_le_bytes([dacl[2], dacl[3]]);
    assert_ne!(control & SE_DACL_PROTECTED, 0);
    // One ACE: the ACL header's AceCount follows the 20-byte descriptor header.
    assert_eq!(u16::from_le_bytes([dacl[24], dacl[25]]), 1);
    assert_eq!(acl::owner_bytes(&path), acl::owner_bytes(&case.target));
    drop(staged);
    assert!(case.staging_entries().is_empty());
}

#[test]
fn attributes_creation_time_group_and_streams_are_preserved() {
    let case = Case::new(ParentAcl::Legacy);
    fs::write(
        PathBuf::from(format!("{}:Zone.Identifier", case.target.display())),
        b"[ZoneTransfer]\r\nZoneId=3\r\n",
    )
    .unwrap();
    fs::write(
        PathBuf::from(format!("{}:empty", case.target.display())),
        b"",
    )
    .unwrap();
    acl::set_creation_time(&case.target, 116_444_736_000_000_000);
    acl::set_group(&case.target, Trustee::Users);
    acl::set_attributes(
        &case.target,
        FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED,
    );
    let attributes = acl::attributes(&case.target);
    let created = acl::creation_time(&case.target);
    let group = acl::group_bytes(&case.target);
    let before = WindowsMetadata::read(&case.open_baseline()).unwrap();

    case.replace().unwrap();

    // Archive is the change marker that the replacement itself sets.
    assert_eq!(
        acl::attributes(&case.target) & !FILE_ATTRIBUTE_ARCHIVE,
        attributes & !FILE_ATTRIBUTE_ARCHIVE
    );
    assert_eq!(acl::creation_time(&case.target), created);
    assert_eq!(acl::group_bytes(&case.target), group);
    assert_eq!(
        fs::read(format!("{}:Zone.Identifier", case.target.display())).unwrap(),
        b"[ZoneTransfer]\r\nZoneId=3\r\n"
    );
    assert_eq!(
        WindowsMetadata::read(&case.open_baseline()).unwrap(),
        before
    );
    assert_eq!(fs::read(&case.target).unwrap(), CANDIDATE);
    acl::set_attributes(&case.target, FILE_ATTRIBUTE_NORMAL);
}

fn assert_refused_before_publication(case: &Case, kind: io::ErrorKind) {
    let dacl = acl::dacl_bytes(&case.target);
    let identity = file_id(&case.open_baseline()).unwrap();
    let error = case.replace().unwrap_err();
    assert_eq!(error.kind(), kind, "{error}");
    assert_eq!(fs::read(&case.target).unwrap(), ORIGINAL);
    assert_eq!(acl::dacl_bytes(&case.target), dacl);
    assert_eq!(file_id(&case.open_baseline()).unwrap(), identity);
    assert!(case.staging_entries().is_empty());
}

#[test]
fn unpreservable_files_are_refused_before_the_destination_changes() {
    let case = Case::new(ParentAcl::Legacy);
    acl::set_attributes(&case.target, FILE_ATTRIBUTE_READONLY);
    assert_refused_before_publication(&case, io::ErrorKind::PermissionDenied);
    acl::set_attributes(&case.target, FILE_ATTRIBUTE_NORMAL);

    let case = Case::new(ParentAcl::Legacy);
    acl::compress(&case.target);
    assert_refused_before_publication(&case, io::ErrorKind::Unsupported);

    let case = Case::new(ParentAcl::Legacy);
    acl::set_low_integrity(&case.target);
    assert_refused_before_publication(&case, io::ErrorKind::Unsupported);

    let case = Case::new(ParentAcl::Legacy);
    for index in 0..=MAX_NAMED_STREAMS {
        fs::write(format!("{}:s{index}", case.target.display()), b"x").unwrap();
    }
    assert_refused_before_publication(&case, io::ErrorKind::Unsupported);

    let case = Case::new(ParentAcl::Legacy);
    fs::write(
        format!("{}:large", case.target.display()),
        vec![0_u8; MAX_STREAM_BYTES as usize + 1],
    )
    .unwrap();
    assert_refused_before_publication(&case, io::ErrorKind::Unsupported);
}

#[test]
fn owner_mismatch_is_refused_before_any_change() {
    let case = Case::new(ParentAcl::Legacy);
    let baseline_file = case.open_baseline();
    let mut baseline = WindowsMetadata::read(&baseline_file).unwrap();
    // A different owner cannot be created without privileges; alter the record.
    baseline.owner = Descriptor::query(baseline_file.as_raw_handle(), GROUP_SECURITY_INFORMATION)
        .unwrap()
        .bytes()
        .to_vec();
    let dir = case.dir();
    let mut staged = StagedReplacement::create(&dir, ".test-staging-").unwrap();
    staged.file_mut().write_all(CANDIDATE).unwrap();
    let error = preserve(&baseline_file, &baseline, staged.file()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
    drop(staged);
    assert_eq!(fs::read(&case.target).unwrap(), ORIGINAL);
    assert!(case.staging_entries().is_empty());
}

fn staged_for(case: &Case, dir: &Dir) -> (File, StagedReplacement, WindowsMetadata) {
    let baseline_file = case.open_baseline();
    let baseline = WindowsMetadata::read(&baseline_file).unwrap();
    let mut staged = StagedReplacement::create(dir, ".test-staging-").unwrap();
    staged.file_mut().write_all(CANDIDATE).unwrap();
    preserve(&baseline_file, &baseline, staged.file()).unwrap();
    (baseline_file, staged, baseline)
}

#[test]
fn a_destination_changed_before_the_rename_is_not_replaced() {
    // Replaced by a different file.
    let case = Case::new(ParentAcl::Legacy);
    let dir = case.dir();
    let (baseline_file, staged, _) = staged_for(&case, &dir);
    let expected = file_id(&baseline_file).unwrap();
    drop(baseline_file);
    let moved = case.directory.join("moved.toml");
    fs::rename(&case.target, &moved).unwrap();
    fs::write(&case.target, b"external\n").unwrap();
    let error = staged
        .publish(&dir, OsStr::new("target.toml"), |target| {
            Ok(file_id(target)? == expected)
        })
        .unwrap_err();
    assert!(error.to_string().contains("changed before"), "{error}");
    assert_eq!(fs::read(&case.target).unwrap(), b"external\n");
    assert!(case.staging_entries().is_empty());

    // Removed.
    let case = Case::new(ParentAcl::Legacy);
    let dir = case.dir();
    let (_baseline_file, staged, _) = staged_for(&case, &dir);
    fs::rename(&case.target, case.directory.join("moved.toml")).unwrap();
    let error = staged
        .publish(&dir, OsStr::new("target.toml"), |_| Ok(true))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    assert!(!case.target.exists());
    assert!(case.staging_entries().is_empty());
}

#[test]
fn a_symlink_destination_is_refused_and_not_followed() {
    let case = Case::new(ParentAcl::Legacy);
    let dir = case.dir();
    let (_baseline_file, staged, _) = staged_for(&case, &dir);
    let real = case.directory.join("real.toml");
    fs::rename(&case.target, &real).unwrap();
    if std::os::windows::fs::symlink_file(&real, &case.target).is_err() {
        // Creating symlinks needs Developer Mode or a privilege. The stores
        // reject links earlier and have their own symlink tests.
        return;
    }
    let error = staged
        .publish(&dir, OsStr::new("target.toml"), |_| Ok(true))
        .unwrap_err();
    assert!(error.to_string().contains("changed before"), "{error}");
    assert!(
        fs::symlink_metadata(&case.target)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(&real).unwrap(), ORIGINAL);
    fs::remove_file(&case.target).unwrap();
}

#[test]
fn open_handles_follow_existing_sharing_rules() {
    // A handle that allows delete sharing does not block the replacement.
    let case = Case::new(ParentAcl::Legacy);
    let holder = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(&case.target)
        .unwrap();
    case.replace().unwrap();
    assert_eq!(fs::read(&case.target).unwrap(), CANDIDATE);
    drop(holder);

    // A handle without delete sharing is a sharing violation before any change.
    let case = Case::new(ParentAcl::Legacy);
    let holder = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&case.target)
        .unwrap();
    let error = case.replace().unwrap_err();
    assert_eq!(error.raw_os_error(), None, "{error}");
    assert!(error.to_string().contains("os error 32"), "{error}");
    assert_eq!(fs::read(&case.target).unwrap(), ORIGINAL);
    assert!(case.staging_entries().is_empty());
    drop(holder);
}

#[test]
fn publication_releases_every_handle() {
    let case = Case::new(ParentAcl::AutoInherited);
    case.replace().unwrap();
    // An exclusive open succeeds only when no handle to the file remains.
    OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&case.target)
        .unwrap();
    fs::remove_file(&case.target).unwrap();
}

#[test]
fn names_must_be_single_components() {
    for name in ["", ".", "..", "a\\b", "a/b", "a:b", "C:\\x"] {
        assert_eq!(
            single_component(OsStr::new(name)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "{name:?}"
        );
    }
    assert!(single_component(OsStr::new("workspaces.toml")).is_ok());
}
