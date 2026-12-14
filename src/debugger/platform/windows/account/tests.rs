use super::*;
use std::os::windows::io::AsHandle as _;

const ADAPTER: AdapterInstanceId = AdapterInstanceId(1);
use windows_sys::Win32::Security::{
    CreateRestrictedToken, DuplicateTokenEx, SID_AND_ATTRIBUTES, SecurityImpersonation,
    SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TokenPrimary,
};

/// `SE_GROUP_INTEGRITY`.
const INTEGRITY_GROUP: u32 = 0x20;

fn this_token(access: u32) -> OwnedHandle {
    let mut token = std::ptr::null_mut();
    // SAFETY: the pseudo handle is always valid, and a successful call returns an owned handle.
    unsafe {
        assert_ne!(OpenProcessToken(GetCurrentProcess(), access, &mut token), 0);
        OwnedHandle::from_raw_handle(token)
    }
}

/// A copy of the token of this process at another integrity level. Lowering it needs no privilege,
/// as in Microsoft's example for programs at low integrity.
fn copy_at(level: u32) -> OwnedHandle {
    let this = this_token(TOKEN_DUPLICATE | TOKEN_QUERY);
    let mut copy = std::ptr::null_mut();
    // S-1-16-<level>.
    let mut sid = vec![1_u8, 1, 0, 0, 0, 0, 0, 16];
    sid.extend(level.to_le_bytes());
    // SAFETY: valid inputs and outputs. The identifier lives during the calls.
    unsafe {
        assert_ne!(
            DuplicateTokenEx(
                this.as_raw_handle(),
                TOKEN_QUERY | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY,
                std::ptr::null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut copy,
            ),
            0
        );
        let copy = OwnedHandle::from_raw_handle(copy);
        let mandatory = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: sid.as_mut_ptr().cast(),
                Attributes: INTEGRITY_GROUP,
            },
        };
        let set = SetTokenInformation(
            copy.as_raw_handle(),
            TokenIntegrityLevel,
            (&raw const mandatory).cast(),
            (size_of_val(&mandatory) + sid.len()) as u32,
        );
        assert_ne!(set, 0, "{}", io::Error::last_os_error());
        copy
    }
}

#[test]
fn the_account_of_this_process_is_read_and_supported() {
    let account = Account::current().unwrap();
    let own = access::own_accounts().unwrap();
    assert_eq!(account.user, access::name(&own[0]));
    assert!(own.iter().any(|sid| access::name(sid) == account.owner));
    assert_ne!(account.logon, 0);
    // Ordinary rights here, elevated ones on the runners of the CI.
    let support = account.support().unwrap();
    match support {
        Support::Standard => {
            assert!(!account.elevated && account.integrity == MEDIUM);
            assert_eq!(account.owner, account.user);
        }
        Support::Elevated => assert!(account.elevated && account.integrity == HIGH),
    }
    assert!(!account.restricted && !account.app_container);
    assert_eq!(
        Account::check(&account, Account::current().as_ref()),
        Ok(support)
    );
    let session = SessionId::random().unwrap();
    let same = SameAccount::admit(&session, ADAPTER, &account, Account::current()).unwrap();
    assert_eq!((same.account(), same.support()), (&account, support));
    assert_eq!((same.session(), same.adapter()), (&session, ADAPTER));
}

/// A process at low integrity is another account, and one that is not supported.
#[test]
fn a_copy_at_low_integrity_is_not_supported() {
    let low = Account::of_token(copy_at(0x1000).as_handle()).unwrap();
    let this = Account::current().unwrap();
    assert_eq!(low.integrity, 0x1000);
    assert_eq!(this.differences(&low), ["integrity level"]);
    let reason = low.support().unwrap_err();
    assert!(reason.contains("0x1000"), "{reason}");
    for refused in [
        Account::check(&this, Ok(&low)),
        Account::check(&low, Ok(&this)),
    ] {
        assert!(
            matches!(refused, Err(Refusal::Unsupported(_))),
            "{refused:?}"
        );
    }
}

/// A token with restricting identifiers: some of what its user may do, it may not.
#[test]
fn a_restricted_token_is_not_supported() {
    let this = this_token(TOKEN_DUPLICATE | TOKEN_QUERY);
    let mut user = access::own_accounts().unwrap().swap_remove(0);
    let restricting = SID_AND_ATTRIBUTES {
        Sid: user.as_mut_ptr().cast(),
        Attributes: 0,
    };
    let mut restricted = std::ptr::null_mut();
    // SAFETY: valid inputs and outputs; the identifier lives during the call.
    let restricted = unsafe {
        let made = CreateRestrictedToken(
            this.as_raw_handle(),
            0,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            1,
            &restricting,
            &mut restricted,
        );
        assert_ne!(made, 0, "{}", io::Error::last_os_error());
        OwnedHandle::from_raw_handle(restricted)
    };
    let account = Account::of_token(restricted.as_handle()).unwrap();
    assert!(account.restricted);
    let current = Account::current().unwrap();
    assert_eq!(current.differences(&account), ["restricted token"]);
    let refused = Account::check(&current, Ok(&account)).unwrap_err();
    assert!(matches!(&refused, Refusal::Unsupported(reason) if reason.contains("restricted")));
}

/// Every difference is refused and named, also those that a test cannot make with real tokens:
/// another logon session, another Windows session, an app container.
#[test]
fn every_difference_is_refused() {
    let this = Account::current().unwrap();
    let changed = |change: fn(&mut Account)| {
        let mut account = this.clone();
        change(&mut account);
        account
    };
    type Change = fn(&mut Account);
    let supported: [(Change, &str); 4] = [
        (|account| account.user.push('1'), "user"),
        (|account| account.owner.push('1'), "owner of new files"),
        (|account| account.logon ^= 1, "logon session"),
        (|account| account.session += 1, "Windows session"),
    ];
    for (change, name) in supported {
        let refused = Account::check(&this, Ok(&changed(change))).unwrap_err();
        assert_eq!(refused, Refusal::Different(vec![name]));
        assert!(
            refused.to_string().contains("different rights"),
            "{refused}"
        );
    }
    let unsupported: [Change; 5] = [
        |account| account.restricted = true,
        |account| account.app_container = true,
        |account| account.elevated = !account.elevated,
        |account| account.integrity = 0x1000,
        |account| account.integrity = 0x4000,
    ];
    for change in unsupported {
        let other = changed(change);
        for refused in [
            Account::check(&this, Ok(&other)),
            Account::check(&other, Ok(&this)),
        ] {
            assert!(
                matches!(refused, Err(Refusal::Unsupported(_))),
                "{refused:?}"
            );
        }
    }

    // Elevated on both sides is a candidate. It is still compared with the other side.
    let elevated = Account {
        integrity: HIGH,
        elevated: true,
        ..this.clone()
    };
    let standard = Account {
        integrity: MEDIUM,
        elevated: false,
        ..this.clone()
    };
    assert_eq!(
        Account::check(&elevated, Ok(&elevated)),
        Ok(Support::Elevated)
    );
    for (session, process) in [(&elevated, &standard), (&standard, &elevated)] {
        let refused = Account::check(session, Ok(process)).unwrap_err();
        assert_eq!(
            refused,
            Refusal::Different(vec!["administrator", "integrity level"])
        );
    }
}

/// An account that cannot be read admits nothing, and is not taken for another one.
#[test]
fn an_account_that_cannot_be_read_admits_nothing() {
    let this = Account::current().unwrap();
    let session = SessionId::random().unwrap();
    let error = io::Error::other("no token");
    let refused = Account::check(&this, Err(&error)).unwrap_err();
    assert_eq!(refused, Refusal::Unreadable("no token".into()));
    let refused = SameAccount::admit(&session, ADAPTER, &this, Err(error)).unwrap_err();
    assert_eq!(refused, Refusal::Unreadable("no token".into()));
    assert!(refused.to_string().contains("cannot be read"), "{refused}");
    // A token that may not be queried.
    let token = this_token(TOKEN_DUPLICATE);
    let error = Account::of_token(token.as_handle()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
}

/// What is recorded in the files of a session is text that reads back the same.
#[test]
fn an_account_is_kept_as_text() {
    let this = Account::current().unwrap();
    let text = serde_json::to_string(&this).unwrap();
    assert!(text.contains(&this.user), "{text}");
    assert!(text.contains("\"appContainer\":false"), "{text}");
    assert_eq!(serde_json::from_str::<Account>(&text).unwrap(), this);
}
