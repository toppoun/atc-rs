//! The rights with which a process of the debugger runs, as its token tells them.
//!
//! The owner of a session, the atc that the editor runs to check a session, and the host of an
//! adapter have to run the same way. Otherwise one of them can make processes that another may not
//! look at, wait for, or put into a job. Elevating only the editor is the usual way to get there, and
//! it is refused like every other difference, before anything is started (DBG1_WC3_DESIGN.md 3).
//!
//! **The same account is a condition, not a proof.** Two processes with equal accounts may still be
//! denied different things: a process can take rights away from itself, and an access list can name
//! other groups than these. Whatever has to be proved about processes is proved by looking at them.
//!
//! Supported are the ordinary rights of a user. Elevated processes on both sides are a candidate
//! that no elevated system has confirmed (NOT RUN). Other integrity levels, restricted tokens, and
//! app containers are not supported. An account that cannot be read is refused, also when only one
//! of its parts cannot be read: no part is taken to have a value that it was not read to have.
//!
//! A match is always one of a session and one adapter of it ([`SameAccount`]), so that what was
//! checked for one host is not taken for another one (S-2 of DBG1_WC3B1_REVIEW_R1.md).

use serde::{Deserialize, Serialize};
use std::fmt;
use std::io;
use std::os::windows::io::{AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle};

use windows_sys::Win32::Security::{
    GetLengthSid, GetTokenInformation, TOKEN_ELEVATION, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS,
    TOKEN_MANDATORY_LABEL, TOKEN_OWNER, TOKEN_QUERY, TOKEN_STATISTICS, TOKEN_USER, TokenElevation,
    TokenIntegrityLevel, TokenIsAppContainer, TokenOwner, TokenRestrictedSids, TokenSessionId,
    TokenStatistics, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::access;
use crate::debugger::types::{AdapterInstanceId, SessionId};

/// The last part of the identifier of an integrity level.
const MEDIUM: u32 = 0x2000;
const HIGH: u32 = 0x3000;

/// What the token of a process says about its rights.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) struct Account {
    /// The user, like `S-1-5-21-…`.
    user: String,
    /// The default owner of what the process makes: the user, or the administrators for an
    /// elevated process.
    owner: String,
    /// The last part of the integrity level: 0x2000 is medium, 0x3000 high.
    integrity: u32,
    elevated: bool,
    /// The token has restricting identifiers.
    restricted: bool,
    app_container: bool,
    /// The logon session (`AuthenticationId`). Elevated processes of a user have another one than
    /// the others, and so does a process that was started with other credentials.
    logon: u64,
    /// The Windows session: the console and each remote one have their own.
    session: u32,
}

/// Which way of running a supported account is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) enum Support {
    /// The ordinary rights of a user, which the debugger is tested with.
    Standard,
    /// Elevated, with the full token of an administrator. A candidate: no elevated system has
    /// confirmed it (NOT RUN), so it does not count as verified.
    Elevated,
}

/// Why a process may not take part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::debugger) enum Refusal {
    /// Its account could not be read.
    Unreadable(String),
    /// It runs in a way that the debugger does not support.
    Unsupported(String),
    /// It runs another way than the session. The names of what differs.
    Different(Vec<&'static str>),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(error) => write!(f, "the rights of a process cannot be read: {error}"),
            Self::Unsupported(reason) => write!(f, "the debugger does not run {reason}"),
            Self::Different(what) => write!(
                f,
                "VS Code and atc run with different rights ({}). Start both the same way: for \
                 example, run atc in the terminal of VS Code, or start VS Code normally",
                what.join(", ")
            ),
        }
    }
}

/// The host of one adapter runs with the same account as its session, and it is supported. Only
/// [`SameAccount::admit`] makes this, and it is only about that session and that adapter: a ledger
/// takes it for the job of the same adapter only (S-2 of DBG1_WC3B1_REVIEW_R1.md).
#[derive(Debug, Clone)]
pub(in crate::debugger) struct SameAccount {
    /// The account of the host.
    account: Account,
    support: Support,
    session: SessionId,
    adapter: AdapterInstanceId,
}

impl SameAccount {
    /// Whether the host of `adapter` of `session` may take part. `session_account` is what the
    /// session recorded, and `host` what the host read for itself, which is the host's own account
    /// when the host asks, and what it recorded when the owner does.
    pub(in crate::debugger) fn admit(
        session: &SessionId,
        adapter: AdapterInstanceId,
        session_account: &Account,
        host: io::Result<Account>,
    ) -> Result<Self, Refusal> {
        let support = Account::check(session_account, host.as_ref())?;
        let account = host.map_err(|error| Refusal::Unreadable(error.to_string()))?;
        Ok(Self {
            account,
            support,
            session: session.clone(),
            adapter,
        })
    }

    pub(in crate::debugger) fn account(&self) -> &Account {
        &self.account
    }

    pub(in crate::debugger) fn support(&self) -> Support {
        self.support
    }

    pub(in crate::debugger) fn session(&self) -> &SessionId {
        &self.session
    }

    pub(in crate::debugger) fn adapter(&self) -> AdapterInstanceId {
        self.adapter
    }
}

impl Account {
    /// The account of this process.
    pub(in crate::debugger) fn current() -> io::Result<Self> {
        let mut token = std::ptr::null_mut();
        // SAFETY: the pseudo handle is always valid, and a successful call returns an owned handle.
        let token = unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(token)
        };
        Self::of_token(std::os::windows::io::AsHandle::as_handle(&token))
    }

    /// The account of a token that may be queried.
    pub(super) fn of_token(token: BorrowedHandle<'_>) -> io::Result<Self> {
        let user = sid_text(&information(token, TokenUser)?, |buffer| {
            // SAFETY: the buffer begins with this structure, and its identifier is in the buffer.
            unsafe { (*buffer.cast::<TOKEN_USER>()).User.Sid }
        })?;
        let owner = sid_text(&information(token, TokenOwner)?, |buffer| {
            // SAFETY: as above.
            unsafe { (*buffer.cast::<TOKEN_OWNER>()).Owner }
        })?;
        let label = information(token, TokenIntegrityLevel)?;
        // SAFETY: as above.
        let level = sid(&label, unsafe {
            (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid
        })?;
        // An integrity level has one part after its authority (S-1-16-<level>).
        let integrity = (level.len() == 12 && level[1] == 1)
            .then(|| u32::from_le_bytes([level[8], level[9], level[10], level[11]]))
            .ok_or_else(|| io::Error::other("the integrity level of the token is invalid"))?;
        let elevation = information(token, TokenElevation)?;
        // SAFETY: as above.
        let elevated = unsafe { (*elevation.as_ptr().cast::<TOKEN_ELEVATION>()).TokenIsElevated };
        let app_container = information(token, TokenIsAppContainer)?;
        let statistics = information(token, TokenStatistics)?;
        // SAFETY: as above.
        let logon = unsafe { (*statistics.as_ptr().cast::<TOKEN_STATISTICS>()).AuthenticationId };
        let session = information(token, TokenSessionId)?;
        // `IsTokenRestricted` answers "not restricted" also when it fails (S-1 of
        // DBG1_WC3B1_REVIEW_R1.md), so the restricting identifiers are read like the rest.
        let restricting = information(token, TokenRestrictedSids)?;
        // SAFETY: as above.
        let restricted = unsafe { (*restricting.as_ptr().cast::<TOKEN_GROUPS>()).GroupCount } != 0;
        Ok(Self {
            user,
            owner,
            integrity,
            elevated: elevated != 0,
            restricted,
            app_container: first_word(&app_container) != 0,
            logon: u64::from(logon.HighPart as u32) << 32 | u64::from(logon.LowPart),
            session: first_word(&session),
        })
    }

    /// The Windows session. A name in the `Local\` namespace, like that of a job, is known only in
    /// the Windows session that made it.
    pub(in crate::debugger) fn windows_session(&self) -> u32 {
        self.session
    }

    /// Whether the debugger runs this way, and as what.
    pub(in crate::debugger) fn support(&self) -> Result<Support, String> {
        if self.restricted {
            return Err("with a restricted token".into());
        }
        if self.app_container {
            return Err("in an app container".into());
        }
        match (self.integrity, self.elevated) {
            (MEDIUM, false) => Ok(Support::Standard),
            (HIGH, true) => Ok(Support::Elevated),
            (integrity, elevated) => Err(format!(
                "at integrity level {integrity:#x}{}",
                if elevated { ", elevated" } else { "" }
            )),
        }
    }

    /// Whether a process may take part in the session whose account is `session`, and how it is
    /// supported. `process` is what the process read for itself. This is for a process that is no
    /// host, or for a host before it has an adapter number; whatever is proved about the processes
    /// of an adapter takes a [`SameAccount`].
    pub(in crate::debugger) fn check(
        session: &Self,
        process: Result<&Self, &io::Error>,
    ) -> Result<Support, Refusal> {
        let process = process.map_err(|error| Refusal::Unreadable(error.to_string()))?;
        let support = session.support().map_err(Refusal::Unsupported)?;
        process.support().map_err(Refusal::Unsupported)?;
        let different = session.differences(process);
        if !different.is_empty() {
            return Err(Refusal::Different(different));
        }
        Ok(support)
    }

    /// The names of what differs, in the words of the user.
    fn differences(&self, other: &Self) -> Vec<&'static str> {
        let Self {
            user,
            owner,
            integrity,
            elevated,
            restricted,
            app_container,
            logon,
            session,
        } = self;
        [
            (*user != other.user, "user"),
            (*elevated != other.elevated, "administrator"),
            (*integrity != other.integrity, "integrity level"),
            (*owner != other.owner, "owner of new files"),
            (*restricted != other.restricted, "restricted token"),
            (*app_container != other.app_container, "app container"),
            (*logon != other.logon, "logon session"),
            (*session != other.session, "Windows session"),
        ]
        .into_iter()
        .filter_map(|(differs, name)| differs.then_some(name))
        .collect()
    }
}

/// What the token says about `class`, in an aligned buffer of the size that it asks for. Some
/// classes take only their exact size.
fn information(token: BorrowedHandle<'_>, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
    let mut size = 0;
    // SAFETY: asks for the size only. The call fails then, and the size tells whether it may.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            std::ptr::null_mut(),
            0,
            &mut size,
        );
    }
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0_u64; (size as usize).div_ceil(size_of::<u64>())];
    // SAFETY: an open token and an aligned buffer of at least the stated size.
    let asked = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    };
    if asked == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}

fn first_word(buffer: &[u64]) -> u32 {
    // Little endian: the first four bytes are the lower half.
    buffer[0] as u32
}

/// The identifier that `pointer` finds in `buffer`, as text.
fn sid_text(
    buffer: &[u64],
    pointer: impl FnOnce(*const u64) -> *mut std::ffi::c_void,
) -> io::Result<String> {
    Ok(access::name(&sid(buffer, pointer(buffer.as_ptr()))?))
}

/// The bytes of an identifier that the token put into `buffer`.
fn sid(buffer: &[u64], sid: *mut std::ffi::c_void) -> io::Result<Vec<u8>> {
    let start = buffer.as_ptr() as usize;
    let end = start + size_of_val(buffer);
    let at = sid as usize;
    if sid.is_null() || at < start || at + 8 > end {
        return Err(io::Error::other("the token has an invalid identifier"));
    }
    // SAFETY: the identifier is in the buffer, which the call filled.
    let length = unsafe { GetLengthSid(sid) } as usize;
    if at + length > end {
        return Err(io::Error::other("the token has an invalid identifier"));
    }
    // SAFETY: checked to be in the buffer.
    Ok(unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), length) }.to_vec())
}

#[cfg(test)]
mod tests;
