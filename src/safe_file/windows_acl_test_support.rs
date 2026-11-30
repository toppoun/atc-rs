//! Test-only helpers that put exact DACLs on test-owned paths.
//!
//! The helpers use low-level descriptor APIs, so a test sees the same ACL on
//! every host regardless of the default ACL of `%TEMP%`. They never touch
//! anything outside the directories a test creates. They depend only on
//! `windows-sys`, so the same tests can also run against older implementations.

use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;
use std::process::Command;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    ACL, ACL_REVISION, AddAccessAllowedAceEx, AddAccessDeniedAceEx, DACL_SECURITY_INFORMATION,
    GROUP_SECURITY_INFORMATION, GetKernelObjectSecurity, GetLengthSid, GetTokenInformation,
    InitializeAcl, InitializeSecurityDescriptor, OWNER_SECURITY_INFORMATION,
    SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERITED, SE_DACL_PROTECTED, SECURITY_DESCRIPTOR,
    SetFileSecurityW, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
    SetSecurityDescriptorGroup, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_WRITE_DATA,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Read, synchronize, and delete only (`0x130089`). Replacing such a file must
/// never make it writable.
pub(crate) const READ_AND_DELETE: u32 = 0x0013_0089;
/// FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES.
pub(crate) const WRITE_WITHOUT_SYNCHRONIZE: u32 = 0x116;
pub(crate) const OBJECT_AND_CONTAINER_INHERIT: u8 = 0x3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trustee {
    CurrentUser,
    System,
    Users,
    Everyone,
}

impl Trustee {
    fn sid(self) -> Vec<u8> {
        // Revision, sub-authority count, identifier authority, sub-authorities.
        let well_known = |authority: u8, subauthorities: &[u32]| {
            let mut sid = vec![1, subauthorities.len() as u8, 0, 0, 0, 0, 0, authority];
            for value in subauthorities {
                sid.extend_from_slice(&value.to_le_bytes());
            }
            sid
        };
        match self {
            Self::CurrentUser => current_user_sid(),
            Self::System => well_known(5, &[18]),
            Self::Users => well_known(5, &[32, 545]),
            Self::Everyone => well_known(1, &[0]),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Ace {
    pub(crate) allow: bool,
    pub(crate) flags: u8,
    pub(crate) mask: u32,
    pub(crate) trustee: Trustee,
}

pub(crate) const fn allow(trustee: Trustee, mask: u32) -> Ace {
    Ace {
        allow: true,
        flags: 0,
        mask,
        trustee,
    }
}

pub(crate) const fn deny(trustee: Trustee, mask: u32) -> Ace {
    Ace {
        allow: false,
        flags: 0,
        mask,
        trustee,
    }
}

pub(crate) const fn inheritable(mut ace: Ace) -> Ace {
    ace.flags |= OBJECT_AND_CONTAINER_INHERIT;
    ace
}

/// The inheritable ACEs used for both test parent directories.
pub(crate) fn parent_aces() -> [Ace; 3] {
    [
        inheritable(allow(Trustee::CurrentUser, FILE_ALL_ACCESS)),
        inheritable(allow(Trustee::System, FILE_ALL_ACCESS)),
        inheritable(allow(Trustee::Users, FILE_GENERIC_READ)),
    ]
}

/// A file DACL used by the regression tests. `None` keeps the DACL that the
/// file inherited from its parent.
pub(crate) struct DaclShape {
    pub(crate) label: &'static str,
    dacl: Option<(Vec<Ace>, u16)>,
}

impl DaclShape {
    pub(crate) fn apply(&self, path: &Path) {
        if let Some((aces, control)) = &self.dacl {
            set_dacl(path, aces, *control);
        }
    }
}

/// Inherited, protected, unprotected allow, unprotected deny first, and the
/// read-and-delete-only shapes that `ReplaceFileW` made writable.
pub(crate) fn dacl_shapes() -> Vec<DaclShape> {
    let shape = |label, dacl| DaclShape { label, dacl };
    vec![
        shape("inherited default", None),
        shape(
            "protected explicit",
            Some((
                vec![
                    allow(Trustee::CurrentUser, FILE_ALL_ACCESS),
                    allow(Trustee::System, FILE_ALL_ACCESS),
                ],
                SE_DACL_PROTECTED,
            )),
        ),
        shape(
            "unprotected explicit allow",
            Some((
                vec![
                    allow(Trustee::CurrentUser, FILE_ALL_ACCESS),
                    allow(Trustee::Everyone, 0x0012_0089),
                ],
                0,
            )),
        ),
        shape(
            "unprotected explicit deny first",
            Some((
                vec![
                    deny(Trustee::Users, WRITE_WITHOUT_SYNCHRONIZE),
                    allow(Trustee::CurrentUser, FILE_ALL_ACCESS),
                    allow(Trustee::System, FILE_ALL_ACCESS),
                ],
                0,
            )),
        ),
        shape(
            "read and delete only",
            Some((vec![allow(Trustee::CurrentUser, READ_AND_DELETE)], 0)),
        ),
        shape(
            "read and delete only, auto-inherited flag",
            Some((
                vec![allow(Trustee::CurrentUser, READ_AND_DELETE)],
                SE_DACL_AUTO_INHERITED,
            )),
        ),
    ]
}

/// A file state that a replacement cannot preserve, and how to create it.
pub(crate) type Unpreservable = (&'static str, fn(&Path));

pub(crate) fn unpreservable_states() -> [Unpreservable; 3] {
    [
        ("read-only", |path| {
            set_attributes(
                path,
                windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_READONLY,
            )
        }),
        ("NTFS compressed", compress),
        ("low integrity label", set_low_integrity),
    ]
}

/// The parent shapes from the rc14 investigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParentAcl {
    /// Unprotected, without SE_DACL_AUTO_INHERITED (`0x8004`). CI failed here.
    Legacy,
    /// Protected and auto-inherited (`0x9404`); children get inherited ACEs
    /// and SE_DACL_AUTO_INHERITED (`0x8404`), like a normal `%TEMP%` child.
    AutoInherited,
}

pub(crate) fn set_parent_acl(directory: &Path, parent: ParentAcl) {
    let control = match parent {
        ParentAcl::Legacy => 0,
        ParentAcl::AutoInherited => SE_DACL_PROTECTED | SE_DACL_AUTO_INHERITED,
    };
    set_dacl(directory, &parent_aces(), control);
}

/// Sets exactly `aces` and the given control bits, without recomputing
/// inheritance. `control` may contain SE_DACL_PROTECTED and
/// SE_DACL_AUTO_INHERITED.
pub(crate) fn set_dacl(path: &Path, aces: &[Ace], control: u16) {
    let sids = aces.iter().map(|ace| ace.trustee.sid()).collect::<Vec<_>>();
    let length = size_of::<ACL>() + sids.iter().map(|sid| 8 + sid.len()).sum::<usize>();
    let mut acl = vec![0_u64; length.div_ceil(8)];
    let acl_ptr = acl.as_mut_ptr().cast::<ACL>();
    // SAFETY: the aligned ACL buffer has `length` bytes and outlives its use.
    unsafe {
        assert_ne!(InitializeAcl(acl_ptr, length as u32, ACL_REVISION), 0);
        for (ace, sid) in aces.iter().zip(&sids) {
            let sid = sid.as_ptr().cast_mut().cast::<c_void>();
            let added = if ace.allow {
                AddAccessAllowedAceEx(acl_ptr, ACL_REVISION, ace.flags.into(), ace.mask, sid)
            } else {
                AddAccessDeniedAceEx(acl_ptr, ACL_REVISION, ace.flags.into(), ace.mask, sid)
            };
            assert_ne!(added, 0, "{}", io::Error::last_os_error());
        }
    }
    let mut descriptor = empty_descriptor();
    let descriptor_ptr = ptr::from_mut(&mut descriptor).cast::<c_void>();
    let mut bits = control & (SE_DACL_PROTECTED | SE_DACL_AUTO_INHERITED);
    if bits & SE_DACL_AUTO_INHERITED != 0 {
        // Without the request bit a low-level set drops SE_DACL_AUTO_INHERITED.
        bits |= SE_DACL_AUTO_INHERIT_REQ;
    }
    // SAFETY: the descriptor and ACL stay alive through SetFileSecurityW.
    unsafe {
        assert_ne!(InitializeSecurityDescriptor(descriptor_ptr, 1), 0);
        assert_ne!(SetSecurityDescriptorDacl(descriptor_ptr, 1, acl_ptr, 0), 0);
        assert_ne!(
            SetSecurityDescriptorControl(
                descriptor_ptr,
                SE_DACL_PROTECTED | SE_DACL_AUTO_INHERITED | SE_DACL_AUTO_INHERIT_REQ,
                bits,
            ),
            0
        );
        assert_ne!(
            SetFileSecurityW(
                wide(path).as_ptr(),
                DACL_SECURITY_INFORMATION,
                descriptor_ptr
            ),
            0,
            "SetFileSecurityW: {}",
            io::Error::last_os_error()
        );
    }
}

pub(crate) fn set_group(path: &Path, trustee: Trustee) {
    let sid = trustee.sid();
    let mut descriptor = empty_descriptor();
    let descriptor_ptr = ptr::from_mut(&mut descriptor).cast::<c_void>();
    // SAFETY: the descriptor and SID stay alive through SetFileSecurityW.
    unsafe {
        assert_ne!(InitializeSecurityDescriptor(descriptor_ptr, 1), 0);
        assert_ne!(
            SetSecurityDescriptorGroup(descriptor_ptr, sid.as_ptr().cast_mut().cast(), 0),
            0
        );
        assert_ne!(
            SetFileSecurityW(
                wide(path).as_ptr(),
                GROUP_SECURITY_INFORMATION,
                descriptor_ptr
            ),
            0,
            "SetFileSecurityW(group): {}",
            io::Error::last_os_error()
        );
    }
}

/// The DACL-only self-relative descriptor bytes, including the control bits.
pub(crate) fn dacl_bytes(path: &Path) -> Vec<u8> {
    descriptor_bytes(path, DACL_SECURITY_INFORMATION)
}

pub(crate) fn group_bytes(path: &Path) -> Vec<u8> {
    descriptor_bytes(path, GROUP_SECURITY_INFORMATION)
}

pub(crate) fn owner_bytes(path: &Path) -> Vec<u8> {
    descriptor_bytes(path, OWNER_SECURITY_INFORMATION)
}

pub(crate) fn dacl_control(path: &Path) -> u16 {
    let bytes = dacl_bytes(path);
    u16::from_le_bytes([bytes[2], bytes[3]])
}

/// Whether the current process can open the file for writing data, as decided
/// by the actual access check.
pub(crate) fn can_open_for_write(path: &Path) -> bool {
    match OpenOptions::new()
        .access_mode(FILE_WRITE_DATA)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(path)
    {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => false,
        Err(error) => panic!("unexpected error opening {}: {error}", path.display()),
    }
}

/// Grants the current user full control again so a test can clean up.
pub(crate) fn restore_full_control(path: &Path) {
    set_dacl(path, &[allow(Trustee::CurrentUser, FILE_ALL_ACCESS)], 0);
}

/// Compresses a file with NTFS compression.
pub(crate) fn compress(path: &Path) {
    let output = Command::new("compact")
        .arg("/c")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "compact failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

/// Sets a Low mandatory integrity label on a file.
pub(crate) fn set_low_integrity(path: &Path) {
    let output = Command::new("icacls")
        .arg(path)
        .args(["/setintegritylevel", "low"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "icacls failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

pub(crate) fn set_attributes(path: &Path, attributes: u32) {
    use windows_sys::Win32::Storage::FileSystem::SetFileAttributesW;
    // SAFETY: a NUL-terminated path.
    assert_ne!(
        unsafe { SetFileAttributesW(wide(path).as_ptr(), attributes) },
        0,
        "{}",
        io::Error::last_os_error()
    );
}

pub(crate) fn attributes(path: &Path) -> u32 {
    use std::os::windows::fs::MetadataExt as _;
    fs::symlink_metadata(path).unwrap().file_attributes()
}

pub(crate) fn creation_time(path: &Path) -> u64 {
    use std::os::windows::fs::MetadataExt as _;
    fs::metadata(path).unwrap().creation_time()
}

/// Sets the creation time of a file to a fixed, recognizable value.
pub(crate) fn set_creation_time(path: &Path, value: i64) {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_WRITE_ATTRIBUTES, FileBasicInfo, SetFileInformationByHandle,
    };
    let file = OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .open(path)
        .unwrap();
    let info = FILE_BASIC_INFO {
        CreationTime: value,
        ..Default::default()
    };
    // SAFETY: live handle with FILE_WRITE_ATTRIBUTES and a valid buffer.
    assert_ne!(
        unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileBasicInfo,
                ptr::from_ref(&info).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        },
        0
    );
}

fn descriptor_bytes(path: &Path, information: u32) -> Vec<u8> {
    let file = OpenOptions::new()
        .access_mode(windows_sys::Win32::Storage::FileSystem::READ_CONTROL)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .unwrap();
    descriptor_of(&file, information)
}

fn descriptor_of(file: &File, information: u32) -> Vec<u8> {
    let mut size = 0;
    // SAFETY: a zero-length request reports the required size.
    unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle(),
            information,
            ptr::null_mut(),
            0,
            &mut size,
        )
    };
    assert!(size > 0, "{}", io::Error::last_os_error());
    let mut buffer = vec![0_u64; (size as usize).div_ceil(8)];
    // SAFETY: the aligned buffer has `size` writable bytes.
    assert_ne!(
        unsafe {
            GetKernelObjectSecurity(
                file.as_raw_handle(),
                information,
                buffer.as_mut_ptr().cast(),
                size,
                &mut size,
            )
        },
        0
    );
    // SAFETY: the first `size` bytes are initialized.
    unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size as usize) }.to_vec()
}

fn current_user_sid() -> Vec<u8> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: the pseudo handle is valid; token receives an owned handle.
    assert_ne!(
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) },
        0
    );
    let mut size = 0;
    // SAFETY: a zero-length request reports the required size.
    unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut size) };
    let mut buffer = vec![0_u64; (size as usize).div_ceil(8)];
    // SAFETY: the aligned buffer has `size` writable bytes.
    assert_ne!(
        unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size,
                &mut size,
            )
        },
        0
    );
    // SAFETY: token is owned; TOKEN_USER starts the buffer and its SID lives in it.
    unsafe {
        CloseHandle(token);
        let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize).to_vec()
    }
}

fn empty_descriptor() -> SECURITY_DESCRIPTOR {
    SECURITY_DESCRIPTOR {
        Revision: 0,
        Sbz1: 0,
        Control: 0,
        Owner: ptr::null_mut(),
        Group: ptr::null_mut(),
        Sacl: ptr::null_mut(),
        Dacl: ptr::null_mut(),
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}
