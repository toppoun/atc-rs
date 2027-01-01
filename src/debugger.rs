//! Interactive debugging in an editor.
//!
//! A front end resolves what to debug, calls [`start`], and then works with the returned
//! [`SessionHandle`], which never makes it wait except when it is dropped:
//!
//! - commands: `EndHandle::end` and `EndHandle::force`, which also cancel the preparation;
//! - queries: `SessionHandle::snapshot`, `SessionHandle::request`, `SessionHandle::case`,
//!   `SessionHandle::output`, and `SessionHandle::values`, which gives the variables that the front
//!   end asked for with `SessionHandle::show_values`;
//! - [`Event`]s, in order, from `SessionHandle::next_event`, with a `Wake` that asks the front
//!   end to look.
//!
//! [`read_source`] tells what a source is now, also without a session. Its answer comes later.
//!
//! This module does not know the front end, the debug protocol, or the scheduler of ordinary
//! runs. Its contracts are in DBG2_DESIGN.md 5 to 7.
//!
//! ```text
//! start ─▶ session thread: adapter, editor   can the session run here at all?
//!                          prepare           fix the input, build the program
//!                          owner             publish the request, drive `session` until the end
//! ```
//!
//! What depends on the language is in `prepare`, on the debug adapter in `adapter`, on the
//! editor in `editor`, and on the operating system in `platform`. What the end of the terminal does
//! to the sessions of a front end that asks for it is in `closing`.

mod adapter;
mod bridge;
// macOS does not hear of it yet.
#[cfg(windows)]
mod closing;
mod editor;
mod output;
mod platform;
mod prepare;
mod requests;
mod session;
mod store;
mod types;
// Only GDB on Windows fills it.
#[cfg_attr(not(windows), allow(dead_code))]
mod values;
mod wording;

// Other systems have no debugger: `atc debugger` says so (`UNAVAILABLE`).
#[cfg(any(target_os = "macos", windows))]
mod owner;

#[cfg(windows)]
pub(crate) use closing::end_with_the_terminal;
#[cfg(target_os = "macos")]
pub(crate) use owner::group_guard;
#[cfg(all(test, windows))]
pub(crate) use owner::start_working;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use owner::{SessionHandle, adapter_host, check_request, start, state_answer};
pub(crate) use types::DebuggerError;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use types::{
    Completion, DebugTarget, EditorStart, EndReason, Event, PrepareStep, Reclaim, RunEnd,
    StartRequest, Stream,
};
// The rest of the boundary, for the TUI (DBG4): the CLI does not need it.
#[cfg(any(target_os = "macos", windows))]
pub(crate) use wording::SYSTEM;
#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) use wording::UNAVAILABLE;
#[cfg(any(target_os = "macos", windows))]
#[allow(unused_imports)]
pub(crate) use {
    editor::{EditorUnavailable, INSTALL as INSTALL_EDITOR_EXTENSION},
    output::{OutputChunk, StreamState},
    owner::{EndHandle, Wake, read_source},
    types::{DebugCase, EndKind, NOT_COMPILED, Phase, RunStatus, SessionSnapshot, SourceContent},
};
// The variables, for the TUI. What draws them is the same on every system.
pub(crate) use types::ExecutionGeneration;
#[allow(unused_imports)]
pub(crate) use values::{
    ArrayPart, Function, FunctionKey, HIDDEN, Index, Kind, Marks, Missing, Question, Reading, Row,
    RowContent, Rows, Shown, Space, Values, ValuesSnapshot, ValuesStatus, ValuesView, Variable,
    VariableKey, ViewSize, first_column, start_of,
};
