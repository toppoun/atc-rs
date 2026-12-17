//! The process that the editor starts as the debug adapter.
//!
//! It starts the real adapter with the same standard input and output, never reads the
//! debug protocol, and makes sure that the adapter and everything it started end when the
//! editor, the owner of the session, or the adapter itself does. Before it releases its
//! lock it records whether all of them are confirmed to be gone.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

use super::lock::{self, FileLock};
use super::reclaim::{self, POLL, Remaining};
use super::wake::{Wake, Waker};
use super::{check, pipe, process};
use crate::debugger::adapter::{self, AdapterKind};
use crate::debugger::bridge::{
    self, AdapterEnd, AdapterProcess, AdapterResult, AdapterStarted, CLAIM, Claim, PROTOCOL,
    ProcessId, Request, StopCause,
};
use crate::debugger::prepare;
use crate::debugger::session::Limits;
use crate::debugger::store::{SessionDir, Store};
use crate::debugger::types::{AdapterInstanceId, EditorInstanceId, EditorStart, Nonce, SessionId};

/// How long the launch hook may take at least to finish a launch that is already under way.
/// Ending the adapter in that moment could leave a program that nobody recorded. It gets the
/// rest of the time that the owner gave the launch, if that is longer (R3-1 of DBG1_REVIEW_R3.md).
pub(in crate::debugger) const LAUNCH_GRACE: Duration = Duration::from_secs(3);

/// How long the launch hook may take to end a program through the debugger. A debug server
/// that is killed instead leaves the program it traces as a zombie.
const PROGRAM_GRACE: Duration = Duration::from_millis(1500);

/// How long the adapter may take to report the end of the program to the editor.
const ADAPTER_GRACE: Duration = Duration::from_millis(300);

/// How long the processes may take to end by themselves after the adapter.
const END_GRACE: Duration = Duration::from_millis(700);

/// How long to wait for the confirmation that everything is gone.
const CONFIRM_LIMIT: Duration = Duration::from_secs(10);

/// How long an editor that closed its end of the protocol streams may take to disappear.
const EDITOR_GRACE: Duration = Duration::from_millis(500);

/// How long a host needs at most from the end of the time for a launch until it has recorded its
/// result: the program and the adapter end, and everything is confirmed to be gone. The owner
/// waits as long for a host whose program was still being created (R3-1 of DBG1_REVIEW_R3.md).
pub(in crate::debugger) const AFTER_LAUNCH: Duration = PROGRAM_GRACE
    .saturating_add(ADAPTER_GRACE)
    .saturating_add(CONFIRM_LIMIT)
    .saturating_add(Duration::from_secs(1));

/// Why the adapter is no longer needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trigger {
    AdapterEnded,
    Stop(StopCause),
}

/// Runs one adapter for `session` and returns its exit code.
pub(in crate::debugger) fn run(
    session: &SessionId,
    instance: &EditorInstanceId,
    start: EditorStart,
) -> io::Result<u8> {
    let store = Store::open()?;
    let directory = SessionDir::open(&store.sessions, session)?;
    let request = bridge::checked_request(&directory)
        .map_err(|refusal| io::Error::new(io::ErrorKind::InvalidInput, refusal.0))?;
    let claimed = directory.root.read::<Claim>(CLAIM)?;
    if claimed.is_none_or(|claim| claim.session != *session || claim.instance != *instance) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "this editor window did not claim the session",
        ));
    }

    // The lock exists before the owner is checked. An owner that gives up releases its own
    // lock first and looks for adapter locks afterwards, so one of the two sees the other.
    let (adapter, _lock) = allocate(&directory)?;
    if !lock::is_locked(&directory.owner_lock())? {
        return Err(io::Error::other("the owner of the session is gone"));
    }
    let nonce = Nonce::random()?;
    directory.adapters.publish(
        &bridge::numbered(adapter.0, "started"),
        &AdapterStarted {
            protocol: PROTOCOL,
            adapter,
            nonce: nonce.clone(),
            start,
        },
    )?;

    // From here on the owner learns what happened from the result, also when nothing ran.
    let outcome = supervise(&directory, session, &request, adapter, &nonce);
    let (end, remaining, code) = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            let message = error.to_string();
            (AdapterEnd::NotStarted { message }, Remaining::default(), 1)
        }
    };
    directory.adapters.publish(
        &bridge::numbered(adapter.0, "result"),
        &AdapterResult {
            nonce,
            end: end.clone(),
            left: remaining.left(),
        },
    )?;
    match end {
        AdapterEnd::NotStarted { message } => Err(io::Error::other(message)),
        _ => Ok(code),
    }
}

fn exit_code(status: ExitStatus) -> u8 {
    match (status.code(), status.signal()) {
        (Some(code), _) => u8::try_from(code).unwrap_or(1),
        (None, Some(signal)) => u8::try_from(128 + signal).unwrap_or(1),
        (None, None) => 1,
    }
}

/// Takes the first unused adapter number by creating its lock.
fn allocate(directory: &SessionDir) -> io::Result<(AdapterInstanceId, FileLock)> {
    for number in 1..=1000 {
        let adapter = AdapterInstanceId(number);
        match FileLock::create(&directory.adapters.file(&bridge::adapter_lock(adapter))) {
            Ok(lock) => return Ok((adapter, lock)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("the session started too many adapters"))
}

/// Starts the adapter and sees to it that everything it started ends with it. An error means
/// that the adapter never ran.
fn supervise(
    directory: &SessionDir,
    session: &SessionId,
    request: &Request,
    adapter: AdapterInstanceId,
    nonce: &Nonce,
) -> io::Result<(AdapterEnd, Remaining, u8)> {
    let kind = AdapterKind::from_name(&request.adapter).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!("unknown debug adapter {:?}", request.adapter),
        )
    })?;
    prepare::check_unchanged(&request.source, &request.source_sha256).map_err(io::Error::other)?;

    let hook = format!("{adapter}.hook.py");
    directory
        .adapters
        .create_file(&hook, adapter::launch_hook(kind).as_bytes())?;

    let waker = Waker::new()?;
    waker.watch_release(lock::open_for_wait(&directory.owner_lock())?)?;
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        waker.watch_signal(signal)?;
    }
    // SAFETY: plain system call. The editor is this process's parent; without one, the
    // parent is process 1.
    let editor = unsafe { libc::getppid() };
    if editor <= 1 || !waker.watch_exit(editor)? {
        return Err(io::Error::other("the editor is gone"));
    }

    let mut command = Command::new(adapter::locate(kind).map_err(io::Error::other)?);
    // The end of file of this pipe tells the launch hook to end the program; that also
    // happens when this process disappears.
    let (hook_end, end) = pipe()?;
    command
        .process_group(0)
        .current_dir(directory.root.path())
        .envs(adapter::hook_environment(
            session,
            adapter,
            nonce,
            directory,
            &hook,
            &std::env::current_exe()?,
            hook_end.as_raw_fd(),
        ));
    let mut child = command.spawn()?;
    drop(hook_end);

    // From here on every path has to end the adapter.
    let trigger = watch(directory, adapter, &child, &waker);
    let mut seen = Seen::default();
    if !matches!(trigger, Ok(Trigger::AdapterEnded)) {
        wind_down(
            directory,
            adapter,
            child.id() as libc::pid_t,
            end,
            &mut seen,
            Limits::default().launch,
        );
    }
    end_group(&child);
    let status = child.wait();
    let end = match (trigger, &status) {
        (Err(error), _) => AdapterEnd::Unwatched {
            message: error.to_string(),
        },
        (_, Err(error)) => AdapterEnd::Unwatched {
            message: error.to_string(),
        },
        (Ok(Trigger::Stop(cause)), _) => AdapterEnd::Stopped { cause },
        (Ok(Trigger::AdapterEnded), Ok(status)) if status.success() => {
            AdapterEnd::Exited { code: 0 }
        }
        // `lldb-dap` aborts when the editor closes the streams without a word. That is the end
        // of the editor, not a failure of the adapter.
        (Ok(Trigger::AdapterEnded), Ok(_)) if editor_is_gone(&waker, editor) => {
            AdapterEnd::Stopped {
                cause: StopCause::EditorGone,
            }
        }
        (Ok(Trigger::AdapterEnded), Ok(status)) => match status.signal() {
            Some(signal) => AdapterEnd::Signalled { signal },
            None => AdapterEnd::Exited {
                code: status.code().unwrap_or(-1),
            },
        },
    };
    let code = status.map_or(1, exit_code);
    Ok((end, confirm(directory, adapter, &seen), code))
}

/// Waits until the adapter ended or has to end.
fn watch(
    directory: &SessionDir,
    adapter: AdapterInstanceId,
    child: &Child,
    waker: &Waker,
) -> io::Result<Trigger> {
    let pid = child.id() as libc::pid_t;
    let running = waker.watch_exit(pid)?;
    if let Some(process) = process::identify(pid)? {
        directory.adapters.publish(
            &bridge::numbered(adapter.0, "process"),
            &AdapterProcess { process },
        )?;
    }
    // Only the adapter uses the protocol streams from now on, so the editor and the
    // adapter notice at once when the other closes them.
    detach_standard_streams()?;
    if !running {
        return Ok(Trigger::AdapterEnded);
    }
    loop {
        let cause = match waker.wait(None)? {
            Some(Wake::Exited(ended)) if ended == pid => return Ok(Trigger::AdapterEnded),
            Some(Wake::Exited(_)) => StopCause::EditorGone,
            Some(Wake::Released) => StopCause::OwnerGone,
            Some(Wake::Signal(_)) => StopCause::Asked,
            None => continue,
        };
        // An adapter that ended before this process could end it ended by itself. It was not
        // waited for, so its number is still its own.
        let ended = process::identify(pid)?.is_none();
        return Ok(if ended && cause != StopCause::EditorGone {
            Trigger::AdapterEnded
        } else {
            Trigger::Stop(cause)
        });
    }
}

/// Whether the editor has ended or ends within [`EDITOR_GRACE`].
fn editor_is_gone(waker: &Waker, editor: libc::pid_t) -> bool {
    let deadline = Instant::now() + EDITOR_GRACE;
    loop {
        // SAFETY: plain system call.
        if unsafe { libc::getppid() } != editor {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        match waker.wait(Some(left)) {
            Ok(Some(Wake::Exited(ended))) if ended == editor => return true,
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return false,
        }
    }
}

/// What was seen below the adapter while it was ended, in case it disappears before its hook
/// recorded a process.
#[derive(Default)]
struct Seen {
    processes: Vec<ProcessId>,
    /// Why some of them may have been missed.
    error: Option<String>,
}

/// Asks the launch hook to end the program and gives the adapter a moment to finish by
/// itself. A program that is still being created gets the rest of `launch_limit`, the time
/// that the owner gives a launch: the hook ends it once it exists.
fn wind_down(
    directory: &SessionDir,
    adapter: AdapterInstanceId,
    pid: libc::pid_t,
    end: OwnedFd,
    seen: &mut Seen,
    launch_limit: Duration,
) {
    drop(end);
    let started = Instant::now();
    let mut launch_until = None;
    let mut programs_since = None;
    let mut ended = None;
    loop {
        match process::identify(pid) {
            Ok(Some(_)) => {}
            Ok(None) => return,
            Err(error) => seen.error = Some(error.to_string()),
        }
        match process::descendants(pid) {
            Ok(processes) => {
                for process in processes {
                    if !seen.processes.contains(&process) {
                        seen.processes.push(process);
                    }
                }
            }
            Err(error) => seen.error = Some(error.to_string()),
        }
        let remaining = reclaim::remaining(directory, adapter, false, &[]);
        let waited = if !remaining.in_flight.is_empty() {
            // Until the hook records what came of the launch, nothing can show that no program
            // runs. Its time counts from the owner's answer, not from now.
            let until = *launch_until.get_or_insert_with(|| {
                let left = reclaim::launch_time_left(directory, &remaining.in_flight, launch_limit);
                (started + LAUNCH_GRACE).max(Instant::now() + left)
            });
            Instant::now() >= until
        } else if !remaining.programs.is_empty() {
            // From when the program is known, also after a long launch.
            programs_since.get_or_insert_with(Instant::now).elapsed() >= PROGRAM_GRACE
        } else {
            ended.get_or_insert_with(Instant::now).elapsed() >= ADAPTER_GRACE
        };
        if waited {
            return;
        }
        std::thread::sleep(POLL);
    }
}

/// Kills what is left in the adapter's own process group.
fn end_group(child: &Child) {
    // SAFETY: plain system call. The child was started as the leader of its group and was
    // not waited for, so its number cannot belong to anything else.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
}

/// Waits until nothing that the adapter started runs. What does not end by itself and is
/// still the recorded process is killed.
fn confirm(directory: &SessionDir, adapter: AdapterInstanceId, seen: &Seen) -> Remaining {
    let look = || reclaim::remaining(directory, adapter, false, &seen.processes);
    let mut remaining = reclaim::wait(CONFIRM_LIMIT, look, |remaining, elapsed| {
        if elapsed >= END_GRACE {
            for &process in &remaining.others {
                process::kill_exactly(process);
            }
            for &program in &remaining.programs {
                process::kill_group_of(program);
            }
        }
    });
    if let Some(error) = &seen.error {
        let detail = format!("the processes of the debug adapter could not be followed: {error}");
        remaining.unclear.push(detail);
    }
    remaining
}

fn detach_standard_streams() -> io::Result<()> {
    let null = File::options().read(true).write(true).open("/dev/null")?;
    for stream in [libc::STDIN_FILENO, libc::STDOUT_FILENO] {
        // SAFETY: plain system call on open descriptors. This process does not use its
        // standard input or output after this.
        check(unsafe { libc::dup2(null.as_raw_fd(), stream) })?;
    }
    Ok(())
}

/// The end of a host while its launch hook creates a program (R3-1 of DBG1_REVIEW_R3.md), with
/// the real records and a process in place of the adapter.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::debugger::bridge::{
        FileReference, GenerationRequest, Grant, Launched, Ready, ReadyAnswer,
    };
    use crate::debugger::types::ExecutionGeneration;
    use std::time::SystemTime;

    const ADAPTER: AdapterInstanceId = AdapterInstanceId(1);

    struct Fixture {
        _temp: tempfile::TempDir,
        session: SessionId,
        directory: SessionDir,
        /// Stands in for the adapter.
        adapter: Child,
    }

    impl Fixture {
        /// A host whose first generation was answered, and whose program is being created.
        fn launching() -> (Self, Nonce) {
            let temp = tempfile::tempdir().unwrap();
            let store = Store::open_at(temp.path(), &["atc", "debugger"]).unwrap();
            let session = SessionId::random().unwrap();
            let fixture = Self {
                directory: SessionDir::create(&store.sessions, &session).unwrap(),
                session,
                adapter: Command::new("/bin/sleep")
                    .arg("60")
                    .process_group(0)
                    .spawn()
                    .unwrap(),
                _temp: temp,
            };
            let nonce = fixture.answer(1);
            (fixture, nonce)
        }

        fn answer(&self, number: u32) -> Nonce {
            let nonce = Nonce::random().unwrap();
            let generation = ExecutionGeneration(number);
            let file = FileReference {
                path: "x".into(),
                device: 0,
                inode: 0,
            };
            let request = GenerationRequest {
                session: self.session.clone(),
                adapter: ADAPTER,
                adapter_nonce: Nonce::random().unwrap(),
                generation,
                nonce: nonce.clone(),
            };
            let ready = Ready {
                session: self.session.clone(),
                adapter: ADAPTER,
                generation,
                nonce: nonce.clone(),
                answer: ReadyAnswer::Launch {
                    grant: Grant::Files {
                        stdin: file.clone(),
                        stdout: file.clone(),
                        stderr: file,
                        cwd: "/".into(),
                    },
                },
            };
            let files = &self.directory.generations;
            files
                .publish(&bridge::numbered(number, "request"), &request)
                .unwrap();
            files
                .publish(&bridge::numbered(number, "ready"), &ready)
                .unwrap();
            nonce
        }

        /// The answer was written this long ago.
        fn answered_before(&self, age: Duration) {
            let path = self.directory.generations.file("1.ready.json");
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(SystemTime::now() - age)
                .unwrap();
        }

        /// Winds the host down as it does after a request to end, and returns how long it took.
        fn wind_down(&self, launch_limit: Duration) -> Duration {
            let (_hook_end, end) = pipe().unwrap();
            let started = Instant::now();
            let pid = self.adapter.id() as libc::pid_t;
            wind_down(
                &self.directory,
                ADAPTER,
                pid,
                end,
                &mut Seen::default(),
                launch_limit,
            );
            started.elapsed()
        }

        fn in_flight(&self) -> Vec<u32> {
            reclaim::remaining(&self.directory, ADAPTER, false, &[]).in_flight
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.adapter.kill();
            let _ = self.adapter.wait();
        }
    }

    const SECOND: Duration = Duration::from_secs(1);

    /// The hook records the program later than `LAUNCH_GRACE`, but within the time for the
    /// launch. The host waits for that, and then gives the program its own grace to end, counted
    /// from the record.
    #[test]
    fn a_launch_under_way_gets_the_rest_of_its_time() {
        let (fixture, nonce) = Fixture::launching();
        let took = std::thread::scope(|scope| {
            let hook = scope.spawn(|| {
                std::thread::sleep(4 * SECOND);
                let program = Command::new("/bin/sleep")
                    .arg("0.6")
                    .process_group(0)
                    .spawn()
                    .unwrap();
                let process = process::identify(program.id() as i32).unwrap().unwrap();
                let launched = Launched { nonce, process };
                fixture
                    .directory
                    .generations
                    .publish("1.launched.json", &launched)
                    .unwrap();
                program
            });
            let took = fixture.wind_down(30 * SECOND);
            hook.join().unwrap().wait().unwrap();
            took
        });
        assert!(took >= 4 * SECOND + Duration::from_millis(500), "{took:?}");
        assert!(took < 8 * SECOND, "{took:?}");
        assert!(fixture.in_flight().is_empty());
    }

    /// An end does not start the time for the launch anew: what was left of it is all.
    #[test]
    fn a_launch_gets_no_more_than_its_time() {
        let (fixture, _) = Fixture::launching();
        fixture.answered_before(58 * SECOND);
        let took = fixture.wind_down(60 * SECOND);
        // `LAUNCH_GRACE` at least, as before.
        assert!(
            took >= LAUNCH_GRACE && took < LAUNCH_GRACE + 2 * SECOND,
            "{took:?}"
        );
        assert_eq!(fixture.in_flight(), [1], "nothing was recorded");

        let (fixture, _) = Fixture::launching();
        let limit = LAUNCH_GRACE + 2 * SECOND;
        let took = fixture.wind_down(limit);
        assert!(took >= limit - Duration::from_millis(200), "{took:?}");
        assert!(took < limit + 2 * SECOND, "{took:?}");
        assert_eq!(fixture.in_flight(), [1]);
    }

    /// An adapter that disappears in the middle takes the creation with it. Nothing is waited
    /// for then, and the launch stays unconfirmed.
    #[test]
    fn an_adapter_that_ends_during_a_launch_is_not_waited_for() {
        let (mut fixture, _) = Fixture::launching();
        let pid = fixture.adapter.id() as libc::pid_t;
        let took = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(SECOND / 2);
                // SAFETY: plain system call on a child that was not waited for.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            });
            fixture.wind_down(30 * SECOND)
        });
        assert!(took < 2 * SECOND, "{took:?}");
        fixture.adapter.wait().unwrap();
        assert_eq!(fixture.in_flight(), [1]);
    }
}
