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

#[cfg(target_os = "macos")]
mod owner;

#[cfg(target_os = "macos")]
pub(crate) use owner::{SessionHandle, adapter_host, check_request, group_guard, start};
pub(crate) use types::DebuggerError;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use types::EndReason;
#[cfg(target_os = "macos")]
pub(crate) use types::{
    Completion, DebugTarget, EditorStart, Event, ExecutionGeneration, Reclaim, StartRequest, Stream,
};
#[cfg(target_os = "macos")]
pub(crate) use wording::SYSTEM;
#[cfg(not(target_os = "macos"))]
pub(crate) use wording::UNAVAILABLE;
