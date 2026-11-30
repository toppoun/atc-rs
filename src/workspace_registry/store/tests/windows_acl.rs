//! Windows metadata regression tests for the production Registry write path.
//! ACLs are set only on each test's own temporary directory, so the results do
//! not depend on the host's `%TEMP%` ACL.

use super::*;
use crate::safe_file::windows_acl_test_support::{
    self as acl, ParentAcl, READ_AND_DELETE, Trustee, allow,
};
use std::os::windows::fs::OpenOptionsExt as _;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_SYSTEM, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

const PROTECTED: u16 = 0x1000;

fn applied(fixture: &Fixture, name: &str) {
    let result = fixture
        .store
        .apply(RegistryMutation::Register(&fixture.workspace(name)));
    assert!(
        matches!(result, Ok(RegistryApply::Applied { .. })),
        "{name}: {result:?}"
    );
}

fn read_and_delete(fixture: &Fixture) {
    acl::set_dacl(
        &fixture.registry(),
        &[allow(Trustee::CurrentUser, READ_AND_DELETE)],
        0,
    );
}

#[test]
fn windows_updates_keep_the_exact_dacl_and_never_widen_access() {
    for parent in [ParentAcl::Legacy, ParentAcl::AutoInherited] {
        for shape in acl::dacl_shapes() {
            let label = shape.label;
            let fixture = Fixture::with_parent(parent);
            fixture.register(&fixture.workspace("existing"));
            let path = fixture.registry();
            shape.apply(&path);
            let dacl = acl::dacl_bytes(&path);
            let writable = acl::can_open_for_write(&path);
            for round in 0..3 {
                applied(&fixture, &format!("new-{round}"));
                assert_eq!(acl::dacl_bytes(&path), dacl, "{parent:?} {label} {round}");
                assert_eq!(
                    acl::can_open_for_write(&path),
                    writable,
                    "{parent:?} {label} {round}"
                );
            }
            assert_eq!(fixture.read().entries_by_recent_use().len(), 4);
            fixture.check_no_staging();
        }
    }
}

#[test]
fn windows_updates_keep_attributes_creation_time_and_streams() {
    let fixture = Fixture::new();
    fixture.register(&fixture.workspace("existing"));
    let path = fixture.registry();
    let zone = PathBuf::from(format!("{}:Zone.Identifier", path.display()));
    fs::write(&zone, b"[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    acl::set_creation_time(&path, 116_444_736_000_000_000);
    acl::set_attributes(&path, FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM);
    let attributes = acl::attributes(&path) & !FILE_ATTRIBUTE_ARCHIVE;
    let created = acl::creation_time(&path);

    applied(&fixture, "new");
    applied(&fixture, "newer");

    assert_eq!(acl::attributes(&path) & !FILE_ATTRIBUTE_ARCHIVE, attributes);
    assert_eq!(acl::creation_time(&path), created);
    assert_eq!(fs::read(&zone).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
    acl::set_attributes(&path, FILE_ATTRIBUTE_NORMAL);
    fixture.check_no_staging();
}

#[test]
fn windows_unpreservable_registry_is_refused_before_publication() {
    for (label, setup) in acl::unpreservable_states() {
        let fixture = Fixture::new();
        fixture.register(&fixture.workspace("existing"));
        let path = fixture.registry();
        setup(&path);
        let before = fs::read(&path).unwrap();
        let identity = fixture.identity();
        let dacl = acl::dacl_bytes(&path);
        let result = fixture
            .store
            .apply(RegistryMutation::Register(&fixture.workspace("new")));
        assert!(
            matches!(result, Err(RegistryWriteError::BeforePublish(_))),
            "{label}: {result:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), before, "{label}");
        assert_eq!(fixture.identity(), identity, "{label}");
        assert_eq!(acl::dacl_bytes(&path), dacl, "{label}");
        fixture.check_no_staging();
        acl::set_attributes(&path, FILE_ATTRIBUTE_NORMAL);
    }
}

#[test]
fn windows_candidate_has_only_the_baseline_dacl_before_publication() {
    let fixture = Fixture::new();
    fixture.register(&fixture.workspace("existing"));
    read_and_delete(&fixture);
    let dacl = acl::dacl_bytes(&fixture.registry());
    let mut observed = Vec::new();
    let result = fixture.store.apply_with(
        RegistryMutation::Register(&fixture.workspace("new")),
        LOCK_TIMEOUT,
        |step| {
            if step == WriteStep::BeforePublish {
                for entry in fs::read_dir(&fixture.state)? {
                    let entry = entry?;
                    if entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".workspaces-staging-replace-")
                    {
                        observed.push((
                            acl::dacl_bytes(&entry.path()),
                            acl::can_open_for_write(&entry.path()),
                        ));
                    }
                }
            }
            Ok(())
        },
    );
    assert!(
        matches!(result, Ok(RegistryApply::Applied { .. })),
        "{result:?}"
    );
    assert_eq!(observed, vec![(dacl.clone(), false)]);
    assert_eq!(acl::dacl_bytes(&fixture.registry()), dacl);
}

#[test]
fn windows_failure_before_publication_removes_a_candidate_with_the_final_dacl() {
    for step in [
        WriteStep::SyncStaged,
        WriteStep::BeforeRecheck,
        WriteStep::BeforePublish,
    ] {
        let fixture = Fixture::new();
        fixture.register(&fixture.workspace("existing"));
        read_and_delete(&fixture);
        let before = fs::read(fixture.registry()).unwrap();
        let result = fixture.store.apply_with(
            RegistryMutation::Register(&fixture.workspace("new")),
            LOCK_TIMEOUT,
            |current| {
                if current == step {
                    return Err(io::Error::other("injected failure"));
                }
                Ok(())
            },
        );
        assert!(
            matches!(result, Err(RegistryWriteError::BeforePublish(_))),
            "{step:?}: {result:?}"
        );
        assert_eq!(fs::read(fixture.registry()).unwrap(), before);
        fixture.check_no_staging();
    }
}

#[test]
fn windows_dacl_change_before_publication_is_a_conflict() {
    let fixture = Fixture::new();
    fixture.register(&fixture.workspace("existing"));
    let path = fixture.registry();
    let before = fs::read(&path).unwrap();
    let changed = [allow(Trustee::CurrentUser, FILE_ALL_ACCESS)];
    let result = fixture.store.apply_with(
        RegistryMutation::Register(&fixture.workspace("new")),
        LOCK_TIMEOUT,
        |step| {
            if step == WriteStep::BeforeRecheck {
                acl::set_dacl(&path, &changed, PROTECTED);
            }
            Ok(())
        },
    );
    assert!(
        matches!(result, Err(RegistryWriteError::Conflict)),
        "{result:?}"
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(acl::dacl_control(&path) & PROTECTED, PROTECTED);
    fixture.check_no_staging();
}

#[test]
fn windows_delete_sharing_reader_does_not_block_and_handles_are_released() {
    let fixture = Fixture::new();
    fixture.register(&fixture.workspace("existing"));
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(fixture.registry())
        .unwrap();
    applied(&fixture, "new");
    drop(reader);
    // An exclusive open succeeds only when no handle to the Registry remains.
    drop(
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(fixture.registry())
            .unwrap(),
    );
    assert_eq!(fixture.read().entries_by_recent_use().len(), 2);
    fixture.check_no_staging();
}
