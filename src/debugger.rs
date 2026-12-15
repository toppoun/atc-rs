//! Interactive debugging in an editor.
//!
//! A front end resolves what to debug, calls [`start`], and then works with the returned
//! [`SessionHandle`]: commands in, [`Event`]s out, output on request. This module does not
//! know the front end, the debug protocol, or the scheduler of ordinary runs.
//!
//! ```text
//! start ─▶ adapter, editor   can the session run here at all?
//!       ─▶ prepare           fix the input, build the program
//!       ─▶ owner             publish the request, then drive `session` until the end
//! ```
//!
//! What depends on the language is in `prepare`, on the debug adapter in `adapter`, on the
//! editor in `editor`, and on the operating system in `platform`.

mod adapter;
mod bridge;
mod editor;
mod output;
mod platform;
mod prepare;
mod requests;
mod session;
mod store;
mod types;
mod wording;

// On Windows the owner runs, but no session can be started yet: `adapter::select` refuses every
// language there until the checks of DBG1-WF are done.
#[cfg(any(target_os = "macos", windows))]
mod owner;

#[cfg(target_os = "macos")]
pub(crate) use owner::group_guard;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use owner::{SessionHandle, adapter_host, check_request, start, state_answer};
pub(crate) use types::DebuggerError;
#[cfg(all(test, any(target_os = "macos", windows)))]
pub(crate) use types::EndReason;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use types::{
    Completion, DebugTarget, EditorStart, Event, ExecutionGeneration, Reclaim, StartRequest, Stream,
};
#[cfg(any(target_os = "macos", windows))]
pub(crate) use wording::SYSTEM;
#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) use wording::UNAVAILABLE;
