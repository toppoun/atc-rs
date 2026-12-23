//! Starts children so that they inherit no pipe that another thread of atc is just making.
//!
//! macOS cannot make a pipe that is closed on `exec` in one step, and neither can the standard
//! library for the streams of a child. A child that another thread starts in between keeps the
//! sending end for as long as it runs, and whoever waits for the end of that pipe waits as long: an
//! editor can hold up the end of a debug session. So both happen one after the other there. The
//! other systems have no such gap, and nothing is locked.
//!
//! Every start of a child in this process goes through [`spawn`], and every other pipe that is made
//! in it is made under [`starting_nothing`]. The adapter host and the group guard of the debugger are
//! processes of their own, which this does not concern.

use std::io;
use std::process::{Child, Command};

#[cfg(target_os = "macos")]
static STARTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Keeps every other thread from starting a child until it is dropped. Never wait for anything
/// meanwhile, and do not start a child with [`spawn`].
#[cfg(target_os = "macos")]
pub(crate) fn starting_nothing() -> std::sync::MutexGuard<'static, ()> {
    // It protects no data, so a panic of its holder leaves nothing half done.
    STARTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// [`Command::spawn`]. It returns once the program was started, not once it has ended.
pub(crate) fn spawn(command: &mut Command) -> io::Result<Child> {
    #[cfg(target_os = "macos")]
    let _alone = starting_nothing();
    command.spawn()
}
