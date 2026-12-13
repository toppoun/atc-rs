//! Windows replacement of an existing regular file that keeps its metadata.
//!
//! `ReplaceFileW` re-derives ACL inheritance for the replacement. Depending on
//! the volume and the ACLs, it adds inherited ACEs, re-flags explicit ACEs as
//! inherited, or protects the DACL, and it can widen effective access. See
//! `docs/internal/rc14-windows-dacl-replacement-design.md`.
//!
//! This module instead creates a candidate that only its creator can open,
//! writes the baseline's streams, attributes, creation time, group, and exact
//! DACL descriptor into it, verifies the result, and renames the still-open
//! candidate handle over the destination relative to the directory handle with
//! POSIX semantics. Metadata that cannot be preserved stops the operation before
//! the destination is changed. There is no fallback to `ReplaceFileW`.

use aws_lc_rs::digest::{self, SHA256, SHA256_OUTPUT_LEN};
use std::ffi::{OsStr, OsString, c_void};
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle, FromRawHandle as _, RawHandle};
use std::path::Path;
use std::ptr;

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
    FILE_RENAME_INFORMATION, FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS,
    FILE_SYNCHRONOUS_IO_NONALERT, FileRenameInformationEx, NtCreateFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_HANDLE_EOF, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_FUNCTION,
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_SUPPORTED, GENERIC_READ, GENERIC_WRITE,
    HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, STATUS_PENDING, UNICODE_STRING,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::{
    ACL, ACL_REVISION, ATTRIBUTE_SECURITY_INFORMATION, AddAccessAllowedAce,
    DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetKernelObjectSecurity, GetLengthSid,
    GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, LABEL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERITED,
    SE_DACL_PROTECTED, SE_SACL_PRESENT, SECURITY_DESCRIPTOR, SetKernelObjectSecurity,
    SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM, FILE_ATTRIBUTE_TEMPORARY, FILE_BASIC_INFO,
    FILE_DISPOSITION_INFO, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, FileBasicInfo, FileDispositionInfo,
    FileStandardInfo, FileStreamInfo, GetFileInformationByHandleEx, READ_CONTROL, SYNCHRONIZE,
    SetFileInformationByHandle, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};

const MAX_DESCRIPTOR_BYTES: u32 = 128 * 1024;
const MAX_STREAM_INFO_BYTES: usize = 64 * 1024;
/// Named streams are copied in bounded chunks and refused beyond these limits.
const MAX_NAMED_STREAMS: usize = 16;
const MAX_STREAM_BYTES: u64 = 1024 * 1024;
const COPY_CHUNK: usize = 64 * 1024;
const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
const DEFAULT_STREAM: &str = "::$DATA";

/// Attributes that `FileBasicInfo` can set. Any other attribute (compressed,
/// encrypted, sparse, reparse point, integrity stream, cloud states, ...) on the
/// baseline cannot be reproduced on a new file and stops the replacement.
const SETTABLE_ATTRIBUTES: u32 = FILE_ATTRIBUTE_READONLY
    | FILE_ATTRIBUTE_HIDDEN
    | FILE_ATTRIBUTE_SYSTEM
    | FILE_ATTRIBUTE_ARCHIVE
    | FILE_ATTRIBUTE_TEMPORARY
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;

/// Archive is the system's own change marker: writing and renaming the
/// replacement sets it, so it is not part of the contract (the earlier contract
/// compared only Hidden, Read-only, and System).
const UNCOMPARED_ATTRIBUTES: u32 = FILE_ATTRIBUTE_NORMAL | FILE_ATTRIBUTE_ARCHIVE;

/// Access requested for the candidate. Its creation DACL grants all of it to the
/// creator only, and the handle keeps it after the final DACL is applied.
const STAGED_ACCESS: u32 =
    GENERIC_READ | GENERIC_WRITE | DELETE | READ_CONTROL | WRITE_DAC | WRITE_OWNER | SYNCHRONIZE;

/// The Windows metadata contract of a regular file.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct WindowsMetadata {
    /// Self-relative descriptor holding only the DACL, including control bits.
    dacl: Vec<u8>,
    owner: Vec<u8>,
    group: Vec<u8>,
    /// Integrity label and resource attributes. `None` when the file system
    /// refuses the query, which also refuses a replacement.
    system: Option<Vec<u8>>,
    attributes: u32,
    creation_time: i64,
    /// `None` when the named streams exceed the copy budget or cannot be listed.
    streams: Option<Vec<NamedStream>>,
}

#[derive(Clone, PartialEq, Eq)]
struct NamedStream {
    name: Vec<u16>,
    size: u64,
    digest: [u8; SHA256_OUTPUT_LEN],
}

impl fmt::Debug for WindowsMetadata {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Stream names and contents are user data; only report their count.
        formatter
            .debug_struct("WindowsMetadata")
            .field("attributes", &format_args!("{:#x}", self.attributes))
            .field("creation_time", &self.creation_time)
            .field("dacl_bytes", &self.dacl.len())
            .field("streams", &self.streams.as_ref().map(Vec::len))
            .finish_non_exhaustive()
    }
}

impl WindowsMetadata {
    /// Reads the contract twice and rejects a change between the reads.
    pub(crate) fn read(file: &File) -> io::Result<Self> {
        let first = Self::capture(file)?;
        if first != Self::capture(file)? {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Windows file metadata changed while it was being read",
            ));
        }
        Ok(first)
    }

    /// Hidden, Read-only, and System, as compared by the earlier contract.
    pub(crate) fn protected_attributes(&self) -> u32 {
        self.attributes & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_SYSTEM)
    }

    fn capture(file: &File) -> io::Result<Self> {
        let handle = file.as_raw_handle();
        let basic = basic_info(handle)?;
        Ok(Self {
            dacl: Descriptor::query(handle, DACL_SECURITY_INFORMATION)?
                .bytes()
                .to_vec(),
            owner: Descriptor::query(handle, OWNER_SECURITY_INFORMATION)?
                .bytes()
                .to_vec(),
            group: Descriptor::query(handle, GROUP_SECURITY_INFORMATION)?
                .bytes()
                .to_vec(),
            system: match Descriptor::query(
                handle,
                LABEL_SECURITY_INFORMATION | ATTRIBUTE_SECURITY_INFORMATION,
            ) {
                Ok(descriptor) => Some(descriptor.bytes().to_vec()),
                Err(error) if is_unsupported(&error) => None,
                Err(error) => return Err(error),
            },
            attributes: basic.FileAttributes & !UNCOMPARED_ATTRIBUTES,
            creation_time: basic.CreationTime,
            streams: read_streams(file)?,
        })
    }

    /// Fails, before anything is changed, when this file's metadata cannot be
    /// reproduced exactly on a replacement.
    fn ensure_replaceable(&self) -> io::Result<()> {
        if self.attributes & FILE_ATTRIBUTE_READONLY != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the file is read-only",
            ));
        }
        let unsupported = self.attributes & !SETTABLE_ATTRIBUTES;
        if unsupported != 0 {
            return Err(unsupported_error(format!(
                "file attributes {unsupported:#x} (for example compression, encryption, or a \
                 reparse point) cannot be preserved by a replacement"
            )));
        }
        match &self.system {
            None => {
                return Err(unsupported_error(
                    "the file system does not report the integrity label of the file",
                ));
            }
            Some(system) if sacl_entry_count(system)? != 0 => {
                return Err(unsupported_error(
                    "an integrity label or resource attribute on the file cannot be preserved",
                ));
            }
            Some(_) => {}
        }
        if self.streams.is_none() {
            return Err(unsupported_error(format!(
                "alternate data streams exceed {MAX_NAMED_STREAMS} streams of {MAX_STREAM_BYTES} \
                 bytes or cannot be listed"
            )));
        }
        Ok(())
    }
}

/// Creates a new candidate named `name` in `directory`. The creation DACL is
/// protected and grants access only to the current user, so no other principal
/// can open the candidate until [`preserve`] applies the baseline DACL.
pub(crate) fn create_staged(directory: &impl AsRawHandle, name: &OsStr) -> io::Result<File> {
    let name = single_component(name)?;
    let descriptor = OwnerOnlyDescriptor::new()?;
    nt_create(
        directory.as_raw_handle(),
        &name,
        STAGED_ACCESS,
        FILE_ATTRIBUTE_NORMAL,
        // The handle holds DELETE, so stream opens and by-name cleanup must share
        // delete. Write sharing is not granted to later opens.
        FILE_SHARE_READ | FILE_SHARE_DELETE,
        FILE_CREATE,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
        descriptor.as_ptr(),
    )
}

/// Copies the baseline metadata to a candidate whose contents are already
/// written, then verifies the complete contract. `baseline_file` must be the
/// file that `baseline` was read from; its named streams are copied and checked
/// against the recorded digests.
pub(crate) fn preserve(
    baseline_file: &File,
    baseline: &WindowsMetadata,
    staged: &File,
) -> io::Result<()> {
    baseline.ensure_replaceable()?;
    let handle = staged.as_raw_handle();
    if Descriptor::query(handle, OWNER_SECURITY_INFORMATION)?.bytes() != baseline.owner {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the file owner differs from the current user, so a replacement cannot preserve it",
        ));
    }
    copy_streams(
        baseline_file,
        baseline.streams.as_deref().unwrap_or_default(),
        staged,
    )?;
    set_basic_info(
        handle,
        baseline.attributes & SETTABLE_ATTRIBUTES,
        baseline.creation_time,
    )?;
    if Descriptor::query(handle, GROUP_SECURITY_INFORMATION)?.bytes() != baseline.group {
        Descriptor::from_bytes(&baseline.group).apply(handle, GROUP_SECURITY_INFORMATION)?;
    }
    // Apply the descriptor as-is. High-level APIs would recompute inheritance.
    // A low-level set keeps SE_DACL_PROTECTED but drops SE_DACL_AUTO_INHERITED
    // unless SE_DACL_AUTO_INHERIT_REQ is also present (measured in the design
    // record); the stored control then matches the baseline byte for byte.
    let mut dacl = Descriptor::from_bytes(&baseline.dacl);
    if dacl.control() & SE_DACL_AUTO_INHERITED != 0 {
        dacl.set_control(SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERIT_REQ)?;
    }
    dacl.apply(handle, DACL_SECURITY_INFORMATION)?;
    if WindowsMetadata::read(staged)? != *baseline {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the staged file's Windows metadata does not match the original file",
        ));
    }
    Ok(())
}

/// A failed publication. `renamed` reports whether the candidate already
/// replaced the destination name, in which case it must not be removed.
#[derive(Debug)]
pub(crate) struct PublishFailure {
    pub(crate) renamed: bool,
    pub(crate) error: io::Error,
}

impl From<PublishFailure> for io::Error {
    fn from(failure: PublishFailure) -> Self {
        failure.error
    }
}

/// Atomically replaces `name` in `directory` with the open candidate.
///
/// Immediately before the rename, the destination is opened without following
/// links and `is_baseline` must accept it. After the rename, the held handle to
/// the replaced file must have lost its last link, which shows that the file
/// that was replaced is the one that was verified. A change between that check
/// and the rename by a writer that does not take the caller's lock is detected
/// afterwards, not prevented.
pub(crate) fn publish(
    directory: &impl AsRawHandle,
    staged: &File,
    name: &OsStr,
    is_baseline: impl FnOnce(&File) -> io::Result<bool>,
) -> Result<(), PublishFailure> {
    let before = |error| PublishFailure {
        renamed: false,
        error,
    };
    let wide = single_component(name).map_err(before)?;
    let target = nt_create(
        directory.as_raw_handle(),
        &wide,
        FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
        ptr::null(),
    )
    .map_err(before)?;
    let attributes = basic_info(target.as_raw_handle())
        .map_err(before)?
        .FileAttributes;
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !is_baseline(&target).map_err(before)? {
        return Err(before(io::Error::other(
            "the destination changed before the replacement was published",
        )));
    }
    rename_replace(staged, directory.as_raw_handle(), &wide).map_err(before)?;
    let after = |error| PublishFailure {
        renamed: true,
        error,
    };
    let standard = standard_info(target.as_raw_handle()).map_err(after)?;
    if standard.NumberOfLinks != 0 && !standard.DeletePending {
        return Err(after(io::Error::other(
            "the replaced file was not the file verified before publication",
        )));
    }
    Ok(())
}

/// Marks an open candidate for deletion through its own handle.
pub(crate) fn dispose(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the handle is live and was opened with DELETE; info is a valid input buffer.
    let result = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            ptr::from_ref(&info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A candidate owned by one replacement. Dropping it before a successful rename
/// removes it through its handle.
pub(crate) struct StagedReplacement {
    file: Option<File>,
    name: OsString,
}

impl StagedReplacement {
    pub(crate) fn create(directory: &impl AsRawHandle, prefix: &str) -> io::Result<Self> {
        let staging = tempfile::Builder::new()
            .prefix(prefix)
            .disable_cleanup(true)
            .make_in(".", |path| {
                create_staged(directory, path.file_name().unwrap_or_default())
            })?;
        let (file, path) = staging.into_parts();
        let name = path.file_name().unwrap_or_default().to_owned();
        Ok(Self {
            file: Some(file),
            name,
        })
    }

    pub(crate) fn name(&self) -> &OsStr {
        &self.name
    }

    pub(crate) fn file(&self) -> &File {
        self.file
            .as_ref()
            .expect("staged file is open until publication")
    }

    pub(crate) fn file_mut(&mut self) -> &mut File {
        self.file
            .as_mut()
            .expect("staged file is open until publication")
    }

    pub(crate) fn publish(
        mut self,
        directory: &impl AsRawHandle,
        name: &OsStr,
        is_baseline: impl FnOnce(&File) -> io::Result<bool>,
    ) -> io::Result<()> {
        let result = publish(directory, self.file(), name, is_baseline);
        if result.is_ok() || result.as_ref().is_err_and(|failure| failure.renamed) {
            // The candidate now owns the destination name; close without removal.
            self.file = None;
        }
        result.map_err(io::Error::from)
    }
}

impl Drop for StagedReplacement {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = dispose(&file);
        }
    }
}

pub(crate) fn single_component(name: &OsStr) -> io::Result<Vec<u16>> {
    let wide = name.encode_wide().collect::<Vec<_>>();
    let invalid = wide.is_empty()
        || name == OsStr::new(".")
        || name == OsStr::new("..")
        || wide
            .iter()
            .any(|&unit| matches!(unit, 0 | 0x2f | 0x3a | 0x5c));
    if invalid || Path::new(name).components().count() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "replacement names must be a single file name",
        ));
    }
    Ok(wide)
}

fn is_unsupported(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION)
    )
}

fn unsupported_error(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}

fn nt_error(status: NTSTATUS, operation: &str) -> io::Error {
    // SAFETY: a pure status translation.
    let error = io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32);
    io::Error::new(
        error.kind(),
        format!("{operation}: {error} (NTSTATUS {:#010X})", status as u32),
    )
}

/// Opens or creates `name` in the open directory `root`. With `descriptor`, a new object has that
/// owner and access from the beginning.
#[allow(clippy::too_many_arguments)]
pub(crate) fn nt_create(
    root: RawHandle,
    name: &[u16],
    access: u32,
    attributes: u32,
    share: u32,
    disposition: u32,
    options: u32,
    descriptor: *const SECURITY_DESCRIPTOR,
) -> io::Result<File> {
    let bytes = name
        .len()
        .checked_mul(size_of::<u16>())
        .and_then(|bytes| u16::try_from(bytes).ok())
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut buffer = name.to_vec();
    let object_name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: buffer.as_mut_ptr(),
    };
    let object = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: root,
        ObjectName: &object_name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: descriptor,
        SecurityQualityOfService: ptr::null(),
    };
    let mut handle: HANDLE = ptr::null_mut();
    let mut completion = IO_STATUS_BLOCK::default();
    // SAFETY: every pointer refers to a live, initialized local for the call;
    // the name is relative to a live root handle and never follows ambient paths.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &object,
            &mut completion,
            ptr::null(),
            attributes,
            share,
            disposition,
            options,
            ptr::null(),
            0,
        )
    };
    if status < 0 {
        return Err(nt_error(status, "NtCreateFile"));
    }
    // SAFETY: a successful NtCreateFile returns an owned handle.
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn rename_replace(staged: &File, directory: RawHandle, name: &[u16]) -> io::Result<()> {
    let header = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);
    let length =
        (header + (name.len() + 1) * size_of::<u16>()).max(size_of::<FILE_RENAME_INFORMATION>());
    let mut buffer = vec![0_u64; length.div_ceil(size_of::<u64>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    // SAFETY: the zeroed, 8-byte aligned buffer holds the header and the name.
    unsafe {
        (*info).Anonymous.Flags = FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
        (*info).RootDirectory = directory;
        (*info).FileNameLength = size_of_val(name) as u32;
        ptr::copy_nonoverlapping(
            name.as_ptr(),
            buffer.as_mut_ptr().cast::<u8>().add(header).cast::<u16>(),
            name.len(),
        );
    }
    let mut completion = IO_STATUS_BLOCK::default();
    // SAFETY: live handles, a valid request buffer, and a writable completion block.
    let mut status = unsafe {
        NtSetInformationFile(
            staged.as_raw_handle(),
            &mut completion,
            buffer.as_ptr().cast(),
            length as u32,
            FileRenameInformationEx,
        )
    };
    if status == STATUS_PENDING {
        // The candidate is synchronous. Never release the buffers while the
        // kernel might still use them.
        // SAFETY: the handle is live and was opened with SYNCHRONIZE.
        if unsafe { WaitForSingleObject(staged.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
            std::process::abort();
        }
        // SAFETY: the completed request wrote the status.
        status = unsafe { completion.Anonymous.Status };
        if status == STATUS_PENDING {
            std::process::abort();
        }
    }
    if status >= 0 {
        return Ok(());
    }
    const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002_u32 as i32;
    const STATUS_INVALID_INFO_CLASS: NTSTATUS = 0xC000_0003_u32 as i32;
    const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000D_u32 as i32;
    const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BB_u32 as i32;
    if matches!(
        status,
        STATUS_NOT_IMPLEMENTED
            | STATUS_INVALID_INFO_CLASS
            | STATUS_INVALID_PARAMETER
            | STATUS_NOT_SUPPORTED
    ) {
        return Err(unsupported_error(format!(
            "the file system does not support a POSIX replacing rename (NTSTATUS {:#010X})",
            status as u32
        )));
    }
    Err(nt_error(
        status,
        "NtSetInformationFile(FileRenameInformationEx)",
    ))
}

fn basic_info(handle: RawHandle) -> io::Result<FILE_BASIC_INFO> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: live handle and a writable buffer of the requested class.
    let result = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            ptr::from_mut(&mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn standard_info(handle: RawHandle) -> io::Result<FILE_STANDARD_INFO> {
    let mut info = FILE_STANDARD_INFO::default();
    // SAFETY: live handle and a writable buffer of the requested class.
    let result = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileStandardInfo,
            ptr::from_mut(&mut info).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn set_basic_info(handle: RawHandle, attributes: u32, creation_time: i64) -> io::Result<()> {
    // Zero times leave the corresponding timestamps unchanged.
    let info = FILE_BASIC_INFO {
        CreationTime: creation_time,
        LastAccessTime: 0,
        LastWriteTime: 0,
        ChangeTime: 0,
        FileAttributes: if attributes == 0 {
            FILE_ATTRIBUTE_NORMAL
        } else {
            attributes
        },
    };
    // SAFETY: live handle with FILE_WRITE_ATTRIBUTES and a valid input buffer.
    let result = unsafe {
        SetFileInformationByHandle(
            handle,
            FileBasicInfo,
            ptr::from_ref(&info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Lists named streams. Returns `None` when they exceed the budget or the file
/// system cannot list them.
fn read_streams(file: &File) -> io::Result<Option<Vec<NamedStream>>> {
    let mut capacity = 4096;
    let buffer = loop {
        let mut buffer = vec![0_u64; capacity / size_of::<u64>()];
        // SAFETY: live handle and a writable, aligned buffer of the given length.
        let result = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStreamInfo,
                buffer.as_mut_ptr().cast(),
                capacity as u32,
            )
        };
        if result != 0 {
            break buffer;
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_HANDLE_EOF) => return Ok(Some(Vec::new())),
            Some(ERROR_MORE_DATA) if capacity < MAX_STREAM_INFO_BYTES => capacity *= 2,
            Some(ERROR_MORE_DATA) => return Ok(None),
            _ if is_unsupported(&error) => return Ok(None),
            _ => return Err(error),
        }
    };
    let bytes = buffer.as_slice();
    // SAFETY: plain bytes of the aligned buffer.
    let bytes = unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<u8>(), capacity) };
    let mut streams = Vec::new();
    let mut offset = 0_usize;
    loop {
        let field = |at: usize, width: usize| {
            bytes
                .get(offset + at..offset + at + width)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated stream list"))
        };
        let next = u32::from_le_bytes(field(0, 4)?.try_into().expect("4 bytes")) as usize;
        let name_bytes = u32::from_le_bytes(field(4, 4)?.try_into().expect("4 bytes")) as usize;
        let size = i64::from_le_bytes(field(8, 8)?.try_into().expect("8 bytes"));
        let name = field(24, name_bytes)?
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect::<Vec<_>>();
        if name != DEFAULT_STREAM.encode_utf16().collect::<Vec<_>>() {
            let Ok(size) = u64::try_from(size) else {
                return Ok(None);
            };
            if streams.len() == MAX_NAMED_STREAMS || size > MAX_STREAM_BYTES {
                return Ok(None);
            }
            let digest = hash_stream(file, &name, size)?;
            streams.push(NamedStream { name, size, digest });
        }
        if next == 0 {
            break;
        }
        offset = offset
            .checked_add(next)
            .filter(|offset| *offset < capacity)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid stream list"))?;
    }
    streams.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(Some(streams))
}

fn open_stream(file: &File, name: &[u16], access: u32, disposition: u32) -> io::Result<File> {
    // A name starting with ':' opened relative to a file handle refers to a
    // stream of that same file; no path is resolved.
    nt_create(
        file.as_raw_handle(),
        name,
        access | SYNCHRONIZE,
        FILE_ATTRIBUTE_NORMAL,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        disposition,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
        ptr::null(),
    )
}

/// Reads a stream within its recorded size and returns its digest.
fn hash_stream(file: &File, name: &[u16], size: u64) -> io::Result<[u8; SHA256_OUTPUT_LEN]> {
    copy_stream(file, name, size, None)
}

fn copy_stream(
    file: &File,
    name: &[u16],
    size: u64,
    mut destination: Option<&mut File>,
) -> io::Result<[u8; SHA256_OUTPUT_LEN]> {
    let stream = open_stream(file, name, FILE_READ_DATA, FILE_OPEN)?;
    let mut reader = stream.take(size + 1);
    let mut context = digest::Context::new(&SHA256);
    let mut chunk = vec![0_u8; COPY_CHUNK];
    let mut total = 0_u64;
    loop {
        let read = reader.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        context.update(&chunk[..read]);
        if let Some(destination) = destination.as_deref_mut() {
            destination.write_all(&chunk[..read])?;
        }
    }
    if total != size {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "an alternate data stream changed while it was being read",
        ));
    }
    let mut digest = [0; SHA256_OUTPUT_LEN];
    digest.copy_from_slice(context.finish().as_ref());
    Ok(digest)
}

fn copy_streams(source: &File, streams: &[NamedStream], staged: &File) -> io::Result<()> {
    for stream in streams {
        let mut destination = open_stream(staged, &stream.name, GENERIC_WRITE, FILE_CREATE)?;
        if copy_stream(source, &stream.name, stream.size, Some(&mut destination))? != stream.digest
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "an alternate data stream changed before it was copied",
            ));
        }
    }
    Ok(())
}

/// A self-relative security descriptor in an aligned buffer.
pub(crate) struct Descriptor {
    buffer: Vec<u64>,
    len: usize,
}

impl Descriptor {
    pub(crate) fn query(handle: RawHandle, information: u32) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: a zero-length request reports the required size.
        let result =
            unsafe { GetKernelObjectSecurity(handle, information, ptr::null_mut(), 0, &mut size) };
        let error = io::Error::last_os_error();
        if result != 0 || error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(if result != 0 {
                io::Error::other("invalid security descriptor length")
            } else {
                error
            });
        }
        if size == 0 || size > MAX_DESCRIPTOR_BYTES {
            return Err(io::Error::other("invalid security descriptor length"));
        }
        let mut descriptor = Self {
            buffer: vec![0; (size as usize).div_ceil(size_of::<u64>())],
            len: size as usize,
        };
        let mut written = 0;
        // SAFETY: the aligned buffer has at least `size` writable bytes.
        if unsafe {
            GetKernelObjectSecurity(
                handle,
                information,
                descriptor.buffer.as_mut_ptr().cast(),
                size,
                &mut written,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if written != size {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "a security descriptor changed while it was being read",
            ));
        }
        Ok(descriptor)
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Self {
        let mut buffer = vec![0_u64; bytes.len().div_ceil(size_of::<u64>())];
        // SAFETY: the buffer has at least bytes.len() bytes.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.as_mut_ptr().cast(), bytes.len())
        };
        Self {
            buffer,
            len: bytes.len(),
        }
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        // SAFETY: the first `len` bytes of the buffer are initialized.
        unsafe { std::slice::from_raw_parts(self.buffer.as_ptr().cast(), self.len) }
    }

    pub(crate) fn as_ptr(&self) -> *const SECURITY_DESCRIPTOR {
        self.buffer.as_ptr().cast()
    }

    fn control(&self) -> u16 {
        self.bytes()
            .get(2..4)
            .map_or(0, |bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn set_control(&mut self, mask: u16, bits: u16) -> io::Result<()> {
        // SAFETY: the buffer holds a valid self-relative descriptor.
        if unsafe { SetSecurityDescriptorControl(self.buffer.as_mut_ptr().cast(), mask, bits) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn apply(&mut self, handle: RawHandle, information: u32) -> io::Result<()> {
        // SAFETY: live handle opened with the rights for `information`, and a
        // valid self-relative descriptor.
        if unsafe { SetKernelObjectSecurity(handle, information, self.buffer.as_mut_ptr().cast()) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Counts the ACEs of the SACL in a self-relative descriptor.
fn sacl_entry_count(descriptor: &[u8]) -> io::Result<u16> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid security descriptor");
    let read_u16 = |at: usize| {
        descriptor
            .get(at..at + 2)
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
            .ok_or_else(invalid)
    };
    if read_u16(2)? & SE_SACL_PRESENT == 0 {
        return Ok(0);
    }
    let offset = descriptor
        .get(12..16)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("4 bytes")) as usize)
        .ok_or_else(invalid)?;
    if offset == 0 {
        return Ok(0);
    }
    read_u16(offset + 4)
}

/// An absolute descriptor whose protected DACL grants all access to the
/// current user only. The owner and group come from the token defaults.
struct OwnerOnlyDescriptor {
    descriptor: Box<SECURITY_DESCRIPTOR>,
    _acl: Vec<u64>,
}

impl OwnerOnlyDescriptor {
    fn new() -> io::Result<Self> {
        let user = current_user()?;
        // SAFETY: TOKEN_USER is at the start of the aligned token buffer.
        let sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        // SAFETY: the SID belongs to the live token buffer.
        let sid_length = unsafe { GetLengthSid(sid) } as usize;
        // ACL header, ACCESS_ALLOWED_ACE header and mask, then the SID.
        let acl_length = size_of::<ACL>() + 8 + sid_length;
        let mut acl = vec![0_u64; acl_length.div_ceil(size_of::<u64>())];
        let acl_ptr = acl.as_mut_ptr().cast::<ACL>();
        let mut descriptor = Box::new(SECURITY_DESCRIPTOR {
            Revision: 0,
            Sbz1: 0,
            Control: 0,
            Owner: ptr::null_mut(),
            Group: ptr::null_mut(),
            Sacl: ptr::null_mut(),
            Dacl: ptr::null_mut(),
        });
        let descriptor_ptr = ptr::from_mut(descriptor.as_mut()).cast::<c_void>();
        // SAFETY: the buffers outlive the descriptor, which keeps a pointer to the ACL.
        let ok = unsafe {
            InitializeAcl(acl_ptr, acl_length as u32, ACL_REVISION) != 0
                && AddAccessAllowedAce(acl_ptr, ACL_REVISION, FILE_ALL_ACCESS, sid) != 0
                && InitializeSecurityDescriptor(descriptor_ptr, SECURITY_DESCRIPTOR_REVISION) != 0
                && SetSecurityDescriptorDacl(descriptor_ptr, 1, acl_ptr, 0) != 0
                && SetSecurityDescriptorControl(
                    descriptor_ptr,
                    SE_DACL_PROTECTED,
                    SE_DACL_PROTECTED,
                ) != 0
        };
        if !ok {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            descriptor,
            _acl: acl,
        })
    }

    fn as_ptr(&self) -> *const SECURITY_DESCRIPTOR {
        self.descriptor.as_ref()
    }
}

/// Returns an aligned buffer holding the process token's TOKEN_USER.
pub(crate) fn current_user() -> io::Result<Vec<u64>> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: the pseudo handle is always valid; token receives an owned handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        let mut size = 0;
        // SAFETY: a zero-length request reports the required size.
        unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut size) };
        if size == 0 || size > MAX_DESCRIPTOR_BYTES {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0_u64; (size as usize).div_ceil(size_of::<u64>())];
        // SAFETY: the aligned buffer has at least `size` writable bytes.
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size,
                &mut size,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(buffer)
    })();
    // SAFETY: token is an owned handle.
    unsafe { CloseHandle(token) };
    result
}

#[cfg(test)]
mod tests;
