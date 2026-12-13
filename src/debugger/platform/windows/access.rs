//! Who may use the state directory of the debugger.
//!
//! `%LOCALAPPDATA%` and `atc` in it can be open to other accounts, and what is made in them takes
//! that over. So the top directory of the debugger is made with an access list of its own: the
//! current user, the system, and the administrators, and nothing from above. Everything in it
//! takes over that list, and keeps it when it is moved within the directory.
//!
//! Making a directory and judging an existing one are separate. One that exists is used only if
//! nobody else can have used it. It is never repaired: whoever had access may have put something
//! in it.
//!
//! Job objects and pipes are in no directory, so there is nothing to take over. They get a list that
//! names only the current user.
//!
//! The end of a job also asks who owns a process that it may not look at (`own_accounts`, `owner`).

use cap_std::fs::{Dir, MetadataExt as _};
use std::ffi::OsStr;
use std::io;
use std::os::windows::io::{AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle};

use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
};
use windows_sys::Win32::Foundation::GENERIC_ALL;
use windows_sys::Win32::Security::{
    ACL_REVISION, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, GetLengthSid,
    GetTokenInformation, INHERIT_ONLY_ACE, NO_PROPAGATE_INHERIT_ACE, OBJECT_INHERIT_ACE,
    OWNER_SECURITY_INFORMATION, SE_DACL_PRESENT, SE_DACL_PROTECTED, SE_SELF_RELATIVE, TOKEN_OWNER,
    TOKEN_QUERY, TOKEN_USER, TokenOwner,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, SYNCHRONIZE,
};

use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::debugger::store::Privacy;
use crate::safe_file::windows_replace::{Descriptor, current_user, nt_create, single_component};

/// `S-1-5-18`.
const SYSTEM: &[u8] = &[1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
/// `S-1-5-32-544`.
const ADMINISTRATORS: &[u8] = &[1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];

/// The only type of entry that is understood: it allows something to one account.
const ALLOWED: u8 = 0;
/// An entry that files and directories take over, at every depth.
const INHERITED_BY_ALL: u32 = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;

/// Creates a directory of the debugger. It has its owner and its access from the beginning, so
/// there is no moment in which others can open it. Fails if anything has that name.
///
/// The owner is the user also where the system would choose the administrators, as it does for
/// an elevated process. Otherwise the two kinds of processes would refuse each other's.
pub(in crate::debugger) fn create(parent: &Dir, name: &str, privacy: Privacy) -> io::Result<()> {
    let descriptor = match privacy {
        Privacy::Shared => return parent.create_dir(name),
        Privacy::Top => directory_descriptor(&user()?, true),
        Privacy::Inside => directory_descriptor(&user()?, false),
    };
    nt_create(
        parent.as_raw_handle(),
        &single_component(OsStr::new(name))?,
        FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_ATTRIBUTE_NORMAL,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_CREATE,
        FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
        Descriptor::from_bytes(&descriptor).as_ptr(),
    )
    .map(drop)
}

/// Why the open directory must not be used, or `None` if it may be. An error means that this
/// cannot be told, so it must not be used either.
pub(in crate::debugger) fn objection(dir: &Dir, privacy: Privacy) -> io::Result<Option<String>> {
    if dir.dir_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Ok(Some("it is a link".into()));
    }
    let is_top = match privacy {
        // Others may be able to replace what is in it, but not to use it unnoticed: what they put
        // there does not pass for the top directory.
        Privacy::Shared => return Ok(None),
        Privacy::Top => true,
        Privacy::Inside => false,
    };
    let found = Descriptor::query(
        dir.as_raw_handle(),
        OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
    )?;
    Ok(judge(found.bytes(), &user()?, is_top).err())
}

/// Says why a directory with this descriptor is not private to `user`.
fn judge(descriptor: &[u8], user: &[u8], is_top: bool) -> Result<(), String> {
    let unreadable = || "its security descriptor is invalid".to_owned();

    let control = u16_at(descriptor, 2).ok_or_else(unreadable)?;
    let owner = u32_at(descriptor, 4)
        .and_then(|offset| sid_at(descriptor, offset as usize))
        .ok_or_else(unreadable)?;
    if owner != user {
        return Err(format!("it belongs to another account ({})", name(owner)));
    }
    let list = u32_at(descriptor, 16).ok_or_else(unreadable)? as usize;
    if control & SE_DACL_PRESENT == 0 || list == 0 {
        return Err("it has no access list, so everyone can use it".into());
    }
    if is_top && control & SE_DACL_PROTECTED == 0 {
        return Err("it takes over the access to the directory that contains it".into());
    }
    let mut is_usable = false;
    for entry in entries(descriptor, list).ok_or_else(unreadable)? {
        // One that denies something gives nothing to others, but atc makes none, and it could
        // keep atc from removing what it has made.
        let Some(sid) = entry.sid.filter(|_| entry.kind == ALLOWED) else {
            return Err("its access list has an entry that atc does not use".into());
        };
        if ![user, SYSTEM, ADMINISTRATORS].contains(&sid) {
            return Err(format!(
                "it gives access to another account ({})",
                name(sid)
            ));
        }
        let inheritance = INHERITED_BY_ALL | NO_PROPAGATE_INHERIT_ACE | INHERIT_ONLY_ACE;
        is_usable |= sid == user
            && entry.mask & FILE_ALL_ACCESS == FILE_ALL_ACCESS
            && u32::from(entry.flags) & inheritance == INHERITED_BY_ALL;
    }
    // Without an entry to take over, the system gives new files a list that nobody has judged.
    if !is_usable {
        return Err("it does not give you full access to everything in it".into());
    }
    Ok(())
}

struct Entry<'a> {
    kind: u8,
    flags: u8,
    mask: u32,
    /// `None` for types that have something else in this place.
    sid: Option<&'a [u8]>,
}

/// The entries of the access list at `offset`, or `None` if it is not complete.
fn entries(descriptor: &[u8], offset: usize) -> Option<Vec<Entry<'_>>> {
    let count = u16_at(descriptor, offset + 4)?;
    let mut at = offset + 8;
    let mut entries = Vec::new();
    for _ in 0..count {
        let size = usize::from(u16_at(descriptor, at + 2)?);
        let entry = descriptor.get(at..at + size)?;
        entries.push(Entry {
            kind: *entry.first()?,
            flags: *entry.get(1)?,
            mask: u32_at(entry, 4)?,
            sid: sid_at(entry, 8),
        });
        at += size;
    }
    Some(entries)
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The security identifier at `at`: revision, count, authority, and `count` numbers. Nothing
/// else is there at offset 0, where a missing one points to.
fn sid_at(bytes: &[u8], at: usize) -> Option<&[u8]> {
    let count = usize::from(*bytes.get(at + 1).filter(|_| at != 0)?);
    bytes.get(at..at + 8 + 4 * count)
}

/// `S-1-5-18` and so on.
pub(super) fn name(sid: &[u8]) -> String {
    let authority = sid[2..8]
        .iter()
        .fold(0_u64, |value, &byte| value << 8 | u64::from(byte));
    let numbers = sid[8..]
        .chunks_exact(4)
        .map(|number| format!("-{}", u32_at(number, 0).unwrap_or_default()))
        .collect::<String>();
    format!("S-{}-{authority}{numbers}", sid[0])
}

/// The security identifier of the current user.
fn user() -> io::Result<Vec<u8>> {
    let token = current_user()?;
    // SAFETY: TOKEN_USER is at the start of the aligned buffer, and its SID is in the same one.
    let sid = unsafe {
        let sid = (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize)
    };
    Ok(sid.to_vec())
}

/// The accounts that own what this process makes: its user, and the default owner of its token. That
/// is the user, or the administrators for a process with the full token of one of them. A process
/// that this one or one of its descendants starts belongs to the latter, unless somebody changed it.
pub(in crate::debugger) fn own_accounts() -> io::Result<Vec<Vec<u8>>> {
    let mut accounts = vec![user()?];
    let owner = default_owner()?;
    if !accounts.contains(&owner) {
        accounts.push(owner);
    }
    Ok(accounts)
}

/// The default owner of the token of this process.
fn default_owner() -> io::Result<Vec<u8>> {
    let mut token = std::ptr::null_mut();
    // SAFETY: the pseudo handle is always valid, and a successful call returns an owned handle.
    let token = unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(token)
    };
    let mut buffer = [0_u64; 16];
    let mut size = 0;
    // SAFETY: an open token and an aligned buffer of the stated size.
    let asked = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenOwner,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut size,
        )
    };
    if asked == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: TOKEN_OWNER is at the start of the aligned buffer, and its SID is in the same one.
    let sid = unsafe {
        let sid = (*buffer.as_ptr().cast::<TOKEN_OWNER>()).Owner;
        std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize)
    };
    Ok(sid.to_vec())
}

/// The owner of an object, from a handle that may read its security descriptor.
pub(in crate::debugger) fn owner(object: BorrowedHandle<'_>) -> io::Result<Vec<u8>> {
    let found = Descriptor::query(object.as_raw_handle(), OWNER_SECURITY_INFORMATION)?;
    let unreadable = || io::Error::other("the security descriptor has no owner");
    let offset = u32_at(found.bytes(), 4).ok_or_else(unreadable)? as usize;
    Ok(sid_at(found.bytes(), offset)
        .ok_or_else(unreadable)?
        .to_vec())
}

/// For a new job object or pipe: it belongs to the current user, who can do everything with it, and
/// nobody else can do anything. The system turns the general right into those of the object.
pub(in crate::debugger) fn only_this_user() -> io::Result<Descriptor> {
    let user = user()?;
    Ok(Descriptor::from_bytes(&descriptor(
        &user,
        Some((&[&user], 0, GENERIC_ALL)),
    )))
}

/// For a new directory of `user`. Without a list of its own, it takes over that of its parent.
fn directory_descriptor(user: &[u8], has_list: bool) -> Vec<u8> {
    let accounts = [user, SYSTEM, ADMINISTRATORS];
    descriptor(
        user,
        has_list.then_some((&accounts, INHERITED_BY_ALL, FILE_ALL_ACCESS)),
    )
}

/// A self-relative descriptor with an owner and, unless the system is to choose it, a protected
/// list: the accounts, the inheritance of their entries, and what they may do.
fn descriptor(owner: &[u8], allowed: Option<(&[&[u8]], u32, u32)>) -> Vec<u8> {
    const HEADER: usize = 20;

    let mut list = Vec::new();
    if let Some((accounts, inheritance, mask)) = allowed {
        let size = 8 + accounts.iter().map(|sid| 8 + sid.len()).sum::<usize>();
        list.extend([ACL_REVISION as u8, 0]);
        list.extend((size as u16).to_le_bytes());
        list.extend((accounts.len() as u16).to_le_bytes());
        list.extend([0, 0]);
        for &sid in accounts {
            list.extend([ALLOWED, inheritance as u8]);
            list.extend((8 + sid.len() as u16).to_le_bytes());
            list.extend(mask.to_le_bytes());
            list.extend(sid);
        }
    }
    let (control, list_offset) = if allowed.is_some() {
        (SE_DACL_PRESENT | SE_DACL_PROTECTED, HEADER + owner.len())
    } else {
        (0, 0)
    };
    let mut descriptor = vec![1, 0];
    descriptor.extend((control | SE_SELF_RELATIVE).to_le_bytes());
    // Owner, group (the default one), system list (none), access list.
    for offset in [HEADER, 0, 0, list_offset] {
        descriptor.extend((offset as u32).to_le_bytes());
    }
    descriptor.extend(owner);
    descriptor.extend(list);
    descriptor
}

/// Lets the current user do `mask` and nobody anything else, for a test that restricts a process.
#[cfg(test)]
pub(super) fn only_this_user_may(mask: u32) -> Descriptor {
    let user = user().unwrap();
    Descriptor::from_bytes(&descriptor(&user, Some((&[&user], 0, mask))))
}

/// Checks that an open job object or pipe belongs to the current user, and that its protected list
/// has one entry, which gives `everything` to them.
#[cfg(test)]
pub(super) fn assert_only_this_user(
    object: &impl std::os::windows::io::AsRawHandle,
    everything: u32,
) {
    // Not `Descriptor::query`: a pipe reports another size than it fills.
    let mut buffer = [0_u64; 64];
    let mut size = 0;
    // SAFETY: an open handle and an aligned buffer of the stated size.
    let asked = unsafe {
        windows_sys::Win32::Security::GetKernelObjectSecurity(
            object.as_raw_handle(),
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut size,
        )
    };
    assert_ne!(asked, 0, "{}", io::Error::last_os_error());
    let found = buffer.map(u64::to_le_bytes).concat();
    let user = user().unwrap();
    let owner = u32_at(&found, 4).unwrap() as usize;
    assert_eq!(sid_at(&found, owner), Some(&user[..]));
    assert_ne!(u16_at(&found, 2).unwrap() & SE_DACL_PROTECTED, 0);
    let list = u32_at(&found, 16).unwrap() as usize;
    let entries = entries(&found, list).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].sid, Some(&user[..]));
    assert_eq!((entries[0].kind, entries[0].flags), (ALLOWED, 0));
    assert_eq!(entries[0].mask, everything);
}

/// The accounts to which the access list of a file or directory gives anything, in order.
#[cfg(test)]
pub(in crate::debugger) fn accounts_with_access(path: &std::path::Path) -> Vec<String> {
    let descriptor = crate::safe_file::windows_acl_test_support::dacl_bytes(path);
    let list = u32_at(&descriptor, 16).unwrap() as usize;
    let mut accounts = entries(&descriptor, list)
        .unwrap()
        .iter()
        .map(|entry| name(entry.sid.unwrap()))
        .collect::<Vec<_>>();
    accounts.sort();
    accounts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safe_file::windows_acl_test_support as acl;
    use cap_std::ambient_authority;
    use std::path::Path;

    const USERS: &[u8] = &[1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0];

    fn open(path: &Path) -> Dir {
        Dir::open_ambient_dir(path, ambient_authority()).unwrap()
    }

    /// Adds an entry to the list at the end of a descriptor made by [`directory_descriptor`].
    fn with_entry(mut made: Vec<u8>, kind: u8, flags: u32, mask: u32, sid: &[u8]) -> Vec<u8> {
        let list = u32_at(&made, 16).unwrap() as usize;
        made.extend([kind, flags as u8]);
        made.extend((8 + sid.len() as u16).to_le_bytes());
        made.extend(mask.to_le_bytes());
        made.extend(sid);
        let size = (made.len() - list) as u16;
        let count = u16_at(&made, list + 4).unwrap() + 1;
        made[list + 2..list + 4].copy_from_slice(&size.to_le_bytes());
        made[list + 4..list + 6].copy_from_slice(&count.to_le_bytes());
        made
    }

    /// A process that this one starts belongs to the default owner, which `own_accounts` names, as
    /// it names the user. Only with the full token of an administrator are the two different (NOT
    /// RUN here).
    #[test]
    fn own_accounts_are_the_user_and_the_owner_of_what_this_process_starts() {
        use std::os::windows::io::AsHandle as _;

        let accounts = own_accounts().unwrap();
        assert_eq!(accounts[0], user().unwrap());
        assert!((1..=2).contains(&accounts.len()));
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let started = owner(child.as_handle()).unwrap();
        child.wait().unwrap();
        assert_eq!(started, default_owner().unwrap());
        assert!(accounts.contains(&started));
    }

    #[test]
    fn a_new_directory_is_private_at_once_and_the_system_agrees() {
        let temp = tempfile::tempdir().unwrap();
        // As open as a parent can be: everything made in it is open to others.
        acl::set_parent_acl(temp.path(), acl::ParentAcl::AutoInherited);
        let parent = open(temp.path());
        create(&parent, "top", Privacy::Top).unwrap();
        let top = parent.open_dir("top").unwrap();
        assert_eq!(objection(&top, Privacy::Top).unwrap(), None);
        // What the system stored is what was asked for, byte by byte.
        let asked = directory_descriptor(&user().unwrap(), true);
        let list = u32_at(&asked, 16).unwrap() as usize;
        let stored = acl::dacl_bytes(&temp.path().join("top"));
        let stored_list = u32_at(&stored, 16).unwrap() as usize;
        assert_eq!(stored[stored_list..], asked[list..]);
        assert_ne!(
            acl::dacl_control(&temp.path().join("top")) & SE_DACL_PROTECTED,
            0
        );

        create(&top, "inside", Privacy::Inside).unwrap();
        let inside = top.open_dir("inside").unwrap();
        assert_eq!(objection(&inside, Privacy::Inside).unwrap(), None);
        // The list that it took over is not its own.
        let reason = objection(&inside, Privacy::Top).unwrap().unwrap();
        assert!(reason.contains("takes over"), "{reason}");

        // The same parent gives an ordinary directory to others.
        create(&parent, "shared", Privacy::Shared).unwrap();
        let shared = parent.open_dir("shared").unwrap();
        assert_eq!(objection(&shared, Privacy::Shared).unwrap(), None);
        for privacy in [Privacy::Top, Privacy::Inside] {
            assert!(objection(&shared, privacy).unwrap().is_some());
        }

        for privacy in [Privacy::Shared, Privacy::Top, Privacy::Inside] {
            let error = create(&parent, "top", privacy).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{privacy:?}");
        }
        for name in ["", ".", "..", r"top\inner", "top/inner", "top:stream"] {
            assert!(create(&parent, name, Privacy::Top).is_err(), "{name}");
        }
    }

    #[test]
    fn a_directory_of_another_account_is_refused() {
        let system = std::env::var_os("SystemRoot").unwrap();
        for privacy in [Privacy::Top, Privacy::Inside] {
            let reason = objection(&open(Path::new(&system)), privacy)
                .unwrap()
                .unwrap();
            assert!(
                reason.contains("belongs to another account (S-1-5-"),
                "{reason}"
            );
        }
    }

    #[test]
    fn only_a_list_that_gives_nothing_to_others_is_accepted() {
        let user = user().unwrap();
        let good = directory_descriptor(&user, true);
        assert_eq!(judge(&good, &user, true), Ok(()));
        let refused = |changed: &[u8], expected: &str| {
            for is_top in [true, false] {
                let reason = judge(changed, &user, is_top).unwrap_err();
                assert!(reason.contains(expected), "{expected}: {reason}");
            }
        };

        refused(
            &directory_descriptor(USERS, true),
            "belongs to another account (S-1-5-32-545)",
        );
        // Without a list, and with one that says nothing: both let everyone in.
        refused(&directory_descriptor(&user, false), "no access list");
        let mut empty = good.clone();
        empty[16..20].fill(0);
        refused(&empty, "no access list");

        let creator = &[1, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0][..];
        for (sid, shown) in [(USERS, "S-1-5-32-545"), (creator, "S-1-3-0")] {
            // Also one that is only passed on, and one that gives hardly anything.
            for flags in [0, INHERITED_BY_ALL, INHERITED_BY_ALL | INHERIT_ONLY_ACE] {
                refused(&with_entry(good.clone(), ALLOWED, flags, 1, sid), shown);
            }
        }
        // Denied, for an application, and with a condition.
        for kind in [1, 5, 9] {
            let changed = with_entry(good.clone(), kind, 0, FILE_ALL_ACCESS, &user);
            refused(&changed, "an entry that atc does not use");
        }
    }

    #[test]
    fn a_list_that_files_do_not_take_over_is_refused() {
        let user = user().unwrap();
        let good = directory_descriptor(&user, true);
        let entry = u32_at(&good, 16).unwrap() as usize + 8;
        let refused = |at: usize, value: u32| {
            let mut changed = good.clone();
            changed[at] = value as u8;
            let reason = judge(&changed, &user, true).unwrap_err();
            assert!(reason.contains("full access"), "{reason}");
        };
        for flags in [
            0,
            OBJECT_INHERIT_ACE,
            CONTAINER_INHERIT_ACE,
            INHERITED_BY_ALL | INHERIT_ONLY_ACE,
            INHERITED_BY_ALL | NO_PROPAGATE_INHERIT_ACE,
        ] {
            refused(entry + 1, flags);
        }
        // The lowest byte of the mask: no right to read the entries of the directory.
        refused(entry + 4, 0xFE);
    }

    #[test]
    fn an_incomplete_descriptor_is_never_accepted() {
        let user = user().unwrap();
        let good = directory_descriptor(&user, true);
        for length in 0..good.len() {
            assert!(judge(&good[..length], &user, true).is_err(), "{length}");
        }
        // An entry that claims to have no size, and one that is larger than the list.
        let entry = u32_at(&good, 16).unwrap() as usize + 8;
        for size in [0_u16, u16::MAX] {
            let mut changed = good.clone();
            changed[entry + 2..entry + 4].copy_from_slice(&size.to_le_bytes());
            assert!(judge(&changed, &user, true).is_err(), "{size}");
        }
    }
}
