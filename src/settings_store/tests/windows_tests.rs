//! Windows metadata regression tests for the production Global Settings save
//! path. ACLs are set only on each test's own temporary directory, so the
//! results do not depend on the host's `%TEMP%` ACL.

use super::*;
use crate::safe_file::windows_acl_test_support::{
    self as acl, ParentAcl, READ_AND_DELETE, Trustee, allow,
};
use std::os::windows::fs::OpenOptionsExt as _;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_SYSTEM, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

const ORIGINAL: &str = "[runner]\npython = \"python3\"\n";
const PROTECTED: u16 = 0x1000;

struct Config {
    _temp: tempfile::TempDir,
    directory: PathBuf,
    path: PathBuf,
}

impl Config {
    fn new(parent: ParentAcl) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("atc");
        fs::create_dir(&directory).unwrap();
        acl::set_parent_acl(&directory, parent);
        let path = directory.join("config.toml");
        fs::write(&path, ORIGINAL).unwrap();
        Self {
            _temp: temp,
            directory,
            path,
        }
    }

    fn read_and_delete(&self) {
        acl::set_dacl(
            &self.path,
            &[allow(Trustee::CurrentUser, READ_AND_DELETE)],
            0,
        );
    }

    fn save(&self, value: &str) -> Result<SaveOutcome, SettingsSaveError> {
        let mut store = SettingsStore::load(&self.path).unwrap();
        set_python(&mut store, value);
        store.save()
    }

    fn assert_unchanged(&self, dacl: &[u8]) {
        assert_eq!(fs::read_to_string(&self.path).unwrap(), ORIGINAL);
        assert_eq!(acl::dacl_bytes(&self.path), dacl);
        assert!(staging_entries(&self.directory).is_empty());
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        if self.path.exists() {
            acl::restore_full_control(&self.path);
            acl::set_attributes(&self.path, FILE_ATTRIBUTE_NORMAL);
        }
    }
}

#[test]
fn windows_saves_keep_the_exact_dacl_and_never_widen_access() {
    for parent in [ParentAcl::Legacy, ParentAcl::AutoInherited] {
        for shape in acl::dacl_shapes() {
            let label = shape.label;
            let config = Config::new(parent);
            shape.apply(&config.path);
            let dacl = acl::dacl_bytes(&config.path);
            let writable = acl::can_open_for_write(&config.path);
            let mut store = SettingsStore::load(&config.path).unwrap();
            for round in 0..3 {
                set_python(&mut store, &format!("python-{round}"));
                assert_eq!(
                    store.save().unwrap(),
                    SaveOutcome::Saved,
                    "{parent:?} {label} {round}"
                );
                assert_eq!(
                    acl::dacl_bytes(&config.path),
                    dacl,
                    "{parent:?} {label} {round}"
                );
                assert_eq!(
                    acl::can_open_for_write(&config.path),
                    writable,
                    "{parent:?} {label} {round}"
                );
            }
            assert!(
                fs::read_to_string(&config.path)
                    .unwrap()
                    .contains("python-2")
            );
            assert!(staging_entries(&config.directory).is_empty());
        }
    }
}

#[test]
fn windows_saves_keep_attributes_creation_time_and_streams() {
    let config = Config::new(ParentAcl::AutoInherited);
    let zone = PathBuf::from(format!("{}:Zone.Identifier", config.path.display()));
    fs::write(&zone, b"[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    acl::set_creation_time(&config.path, 116_444_736_000_000_000);
    acl::set_attributes(&config.path, FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM);
    let attributes = acl::attributes(&config.path) & !FILE_ATTRIBUTE_ARCHIVE;
    let created = acl::creation_time(&config.path);

    assert_eq!(config.save("python-custom").unwrap(), SaveOutcome::Saved);

    assert_eq!(
        acl::attributes(&config.path) & !FILE_ATTRIBUTE_ARCHIVE,
        attributes
    );
    assert_eq!(acl::creation_time(&config.path), created);
    assert_eq!(fs::read(&zone).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
    assert!(staging_entries(&config.directory).is_empty());
}

#[test]
fn windows_dacl_change_after_load_is_a_conflict() {
    let config = Config::new(ParentAcl::Legacy);
    let mut store = SettingsStore::load(&config.path).unwrap();
    set_python(&mut store, "python-custom");
    acl::set_dacl(
        &config.path,
        &[allow(Trustee::CurrentUser, FILE_ALL_ACCESS)],
        PROTECTED,
    );
    let dacl = acl::dacl_bytes(&config.path);

    assert!(matches!(store.save(), Err(SettingsSaveError::Conflict(_))));
    config.assert_unchanged(&dacl);
}

#[test]
fn windows_unpreservable_settings_are_refused_before_commit() {
    for (label, setup) in acl::unpreservable_states() {
        let config = Config::new(ParentAcl::Legacy);
        setup(&config.path);
        let dacl = acl::dacl_bytes(&config.path);
        let result = config.save("python-custom");
        assert!(
            matches!(result, Err(SettingsSaveError::BeforeCommit(_))),
            "{label}: {result:?}"
        );
        config.assert_unchanged(&dacl);
    }
}

#[test]
fn windows_candidate_has_only_the_baseline_dacl_at_publication() {
    let config = Config::new(ParentAcl::AutoInherited);
    config.read_and_delete();
    let dacl = acl::dacl_bytes(&config.path);
    let mut store = SettingsStore::load(&config.path).unwrap();
    set_python(&mut store, "python-custom");
    let mut observed = None;
    let result = store.save_existing_with_test_hooks(
        |publication| {
            observed = Some((
                acl::dacl_bytes(publication.staged()),
                acl::can_open_for_write(publication.staged()),
            ));
            publication.publish()
        },
        |_| Ok(()),
    );
    assert_eq!(result.unwrap(), SaveOutcome::Saved);
    assert_eq!(observed, Some((dacl.clone(), false)));
    assert_eq!(acl::dacl_bytes(&config.path), dacl);
    assert!(!acl::can_open_for_write(&config.path));
    assert!(staging_entries(&config.directory).is_empty());
}

#[test]
fn windows_failure_before_publication_removes_a_candidate_with_the_final_dacl() {
    let config = Config::new(ParentAcl::Legacy);
    config.read_and_delete();
    let dacl = acl::dacl_bytes(&config.path);
    let mut store = SettingsStore::load(&config.path).unwrap();
    set_python(&mut store, "python-custom");
    let result = store.save_existing_with_test_hooks(
        |_| Err(io::Error::other("injected replace failure")),
        |_| Ok(()),
    );
    assert!(matches!(result, Err(SettingsSaveError::BeforeCommit(_))));
    config.assert_unchanged(&dacl);
}

#[test]
fn windows_sharing_rules_and_handle_release() {
    // A reader that allows delete sharing does not block the save.
    let config = Config::new(ParentAcl::Legacy);
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(&config.path)
        .unwrap();
    assert_eq!(config.save("python-custom").unwrap(), SaveOutcome::Saved);
    drop(reader);
    // An exclusive open succeeds only when no handle to the file remains.
    drop(
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&config.path)
            .unwrap(),
    );

    // A reader without delete sharing is a sharing violation before commit.
    let config = Config::new(ParentAcl::Legacy);
    let dacl = acl::dacl_bytes(&config.path);
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&config.path)
        .unwrap();
    let result = config.save("python-custom");
    assert!(
        matches!(result, Err(SettingsSaveError::BeforeCommit(_))),
        "{result:?}"
    );
    drop(reader);
    config.assert_unchanged(&dacl);
}
