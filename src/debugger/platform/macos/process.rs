//! Process identities. A process number alone is never enough to signal a process: the
//! start time recorded while the process was known must still match.

use std::io;
use std::mem;

use super::check;
use crate::debugger::bridge::ProcessId;

/// What has a process number now.
#[derive(Debug, Clone, Copy)]
pub(super) struct Found {
    pub(super) id: ProcessId,
    /// It has ended and only waits for its parent to take notice (a zombie). It runs no code
    /// and holds nothing but its number.
    pub(super) ended: bool,
    parent: libc::pid_t,
    group: libc::pid_t,
}

/// Looks up the number `pid`. `None` when nothing has it. An error says nothing about the
/// process; a process of another user is one.
pub(super) fn find(pid: libc::pid_t) -> io::Result<Option<Found>> {
    // With this argument the kernel also answers for processes that have ended.
    const INCLUDE_ENDED: u64 = 1;

    // SAFETY: a zeroed proc_bsdinfo is valid, and the kernel writes at most `size` bytes.
    let mut data: libc::proc_bsdinfo = unsafe { mem::zeroed() };
    let size = mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            INCLUDE_ENDED,
            (&raw mut data).cast(),
            size,
        )
    };
    if written != size {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ESRCH) => Ok(None),
            _ => Err(io::Error::new(
                error.kind(),
                format!("process {pid} cannot be looked up: {error}"),
            )),
        };
    }
    Ok(Some(Found {
        id: ProcessId {
            pid,
            start_seconds: data.pbi_start_tvsec,
            start_microseconds: data.pbi_start_tvusec,
        },
        ended: data.pbi_status == libc::SZOMB,
        parent: data.pbi_ppid as libc::pid_t,
        group: data.pbi_pgid as libc::pid_t,
    }))
}

/// The running process with number `pid`.
pub(in crate::debugger) fn identify(pid: libc::pid_t) -> io::Result<Option<ProcessId>> {
    Ok(find(pid)?
        .filter(|found| !found.ended)
        .map(|found| found.id))
}

pub(super) fn parent_of(pid: libc::pid_t) -> io::Result<Option<libc::pid_t>> {
    Ok(find(pid)?.map(|found| found.parent))
}

/// Whether exactly this process is known to run. `false` also covers a failed lookup, so it
/// permits nothing: use [`find`] to establish that a process is gone.
pub(super) fn is_running(process: ProcessId) -> bool {
    matches!(identify(process.pid), Ok(Some(current)) if current == process)
}

/// Whether any process has this number. Only a hint: numbers are reused.
pub(in crate::debugger) fn process_number_in_use(pid: i32) -> bool {
    pid > 0 && matches!(identify(pid), Ok(Some(_)) | Err(_))
}

/// The members of a process group, including ended ones. Empty only when the group does not
/// exist; a group whose members cannot be listed or looked up is an error.
pub(super) fn group_members(group: libc::pid_t) -> io::Result<Vec<Found>> {
    // SAFETY: signal 0 checks for existence and delivers nothing.
    if let Err(error) = check(unsafe { libc::kill(-group, 0) })
        && error.raw_os_error() == Some(libc::ESRCH)
    {
        return Ok(Vec::new());
    }
    let pids = list(|buffer, size| unsafe { libc::proc_listpgrppids(group, buffer, size) })?;
    if pids.is_empty() {
        // It can have ended just now. Whoever needs to know looks again.
        return Err(io::Error::other(format!(
            "process group {group} exists but shows no member"
        )));
    }
    let mut members = Vec::new();
    for pid in pids {
        members.extend(find(pid)?.filter(|found| found.group == group));
    }
    Ok(members)
}

/// Kills this process if it still is the recorded one.
pub(super) fn kill_exactly(process: ProcessId) {
    if is_running(process) {
        // SAFETY: plain system call. Checked just above to be the recorded process.
        unsafe { libc::kill(process.pid, libc::SIGKILL) };
    }
}

/// Kills the process group that `leader` leads, if `leader` still is the recorded process.
pub(super) fn kill_group_of(leader: ProcessId) {
    if is_running(leader) {
        // SAFETY: plain system call. A live leader keeps its number, so this is its group.
        unsafe { libc::kill(-leader.pid, libc::SIGKILL) };
    }
}

/// The running children of `parent` and their children. `parent` must be a child of this
/// process that was not waited for, so that its number is still its own.
pub(super) fn descendants(parent: libc::pid_t) -> io::Result<Vec<ProcessId>> {
    let mut found = Vec::new();
    for child in children(parent)? {
        found.extend(children(child.pid)?);
        found.push(child);
    }
    Ok(found)
}

fn children(parent: libc::pid_t) -> io::Result<Vec<ProcessId>> {
    let mut children = Vec::new();
    for pid in list(|buffer, size| unsafe { libc::proc_listchildpids(parent, buffer, size) })? {
        let child = find(pid)?.filter(|found| found.parent == parent && !found.ended);
        children.extend(child.map(|found| found.id));
    }
    Ok(children)
}

/// Collects process numbers. The listing functions return 0 both when there are none and
/// when they fail; only `errno` tells the difference.
fn list(
    fill: impl Fn(*mut libc::c_void, libc::c_int) -> libc::c_int,
) -> io::Result<Vec<libc::pid_t>> {
    const MOST: usize = 1 << 18;

    let mut pids: Vec<libc::pid_t> = vec![0; 1024];
    loop {
        // SAFETY: `__error` returns this thread's `errno`.
        unsafe { *libc::__error() = 0 };
        let count = fill(
            pids.as_mut_ptr().cast(),
            mem::size_of_val(pids.as_slice()) as libc::c_int,
        );
        let error = io::Error::last_os_error();
        let count = usize::try_from(count).unwrap_or(0);
        if count == 0 && error.raw_os_error() != Some(0) {
            return Err(io::Error::new(
                error.kind(),
                format!("processes cannot be listed: {error}"),
            ));
        }
        if count < pids.len() {
            pids.truncate(count);
            pids.retain(|&pid| pid > 0);
            return Ok(pids);
        }
        if pids.len() >= MOST {
            return Err(io::Error::other("too many processes to list"));
        }
        pids.resize(pids.len() * 4, 0);
    }
}

/// Identifies the running system. A process recorded under another value is gone.
pub(in crate::debugger) fn boot_session() -> io::Result<String> {
    let mut buffer = [0_u8; 64];
    let mut length = buffer.len();
    // SAFETY: the name is NUL-terminated and the kernel writes at most `length` bytes.
    check(unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            buffer.as_mut_ptr().cast(),
            &raw mut length,
            std::ptr::null_mut(),
            0,
        )
    })?;
    let value = std::ffi::CStr::from_bytes_until_nul(&buffer[..length])
        .ok()
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| io::Error::other("the system has no boot session ID"))?;
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt as _;
    use std::process::{Child, Command};

    fn sleeper() -> Child {
        Command::new("/bin/sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap()
    }

    #[test]
    fn a_different_start_time_is_a_different_process() {
        let mut child = sleeper();
        let id = identify(child.id() as i32).unwrap().unwrap();
        let reused = ProcessId {
            start_seconds: id.start_seconds - 1,
            ..id
        };
        assert!(is_running(id));
        assert!(!is_running(reused));
        // Neither signal reaches the process that now has the recorded number.
        kill_exactly(reused);
        kill_group_of(reused);
        assert!(child.try_wait().unwrap().is_none());
        assert!(
            descendants(std::process::id() as i32)
                .unwrap()
                .contains(&id)
        );
        kill_group_of(id);
        child.wait().unwrap();
        assert!(!process_number_in_use(id.pid));
    }

    #[test]
    fn a_process_that_nobody_waited_for_is_neither_running_nor_gone() {
        let mut child = sleeper();
        let id = identify(child.id() as i32).unwrap().unwrap();
        let members = group_members(id.pid).unwrap();
        assert!(matches!(members[..], [member] if member.id == id && !member.ended));
        child.kill().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while is_running(id) {
            assert!(std::time::Instant::now() < deadline);
        }
        // Its identity is still known, also as a member of its group.
        assert!(matches!(find(id.pid).unwrap(), Some(found) if found.ended && found.id == id));
        assert!(matches!(group_members(id.pid).unwrap()[..], [member] if member.ended));
        child.wait().unwrap();
        assert!(find(id.pid).unwrap().is_none());
        assert!(group_members(id.pid).unwrap().is_empty());
    }

    #[test]
    fn a_failed_lookup_is_not_an_absent_process() {
        // Process 1 belongs to another user.
        assert!(find(1).is_err());
        assert!(process_number_in_use(1));

        let fail = |_: *mut libc::c_void, _: libc::c_int| {
            // SAFETY: `__error` returns this thread's `errno`.
            unsafe { *libc::__error() = libc::ENOMEM };
            0
        };
        assert!(list(fail).is_err());
        assert!(list(|_, _| 0).unwrap().is_empty());
        // More entries than fit are asked for again with more room.
        let many = |buffer: *mut libc::c_void, size: libc::c_int| {
            let room = size as usize / mem::size_of::<libc::pid_t>();
            for index in 0..room.min(3000) {
                // SAFETY: within the buffer that `list` passed.
                unsafe { buffer.cast::<libc::pid_t>().add(index).write(7) };
            }
            room.min(3000) as libc::c_int
        };
        assert_eq!(list(many).unwrap().len(), 3000);
    }

    #[test]
    fn the_boot_session_does_not_change_while_running() {
        assert_eq!(boot_session().unwrap(), boot_session().unwrap());
    }
}
