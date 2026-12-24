//! `atc debugger`: a provisional front end of the debugger. It resolves what to debug, shows
//! what happens, and turns Ctrl+C into requests to end the session.
//!
//! `adapter-host`, `check`, and `state` work for the editor extension, and `group-guard` for the
//! launch hook on macOS.

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;

#[cfg(target_os = "macos")]
use crate::cli::GroupGuardArgs;
use crate::cli::{DebuggerCommand, DebuggerStartArgs};
use crate::config::Config;
use crate::debugger::{
    self, Completion, DebugTarget, DebuggerError, EditorStart, EndReason, Event,
    ExecutionGeneration, PrepareStep, Reclaim, RunEnd, SYSTEM, SessionHandle, StartRequest, Stream,
};
use crate::error::AppError;
use crate::language::Language;
use crate::source_name::{parse_source_name, primary_source_name};
use crate::tui::debug_hub::DebugHub;
use crate::workspace;

/// How often output and interrupts are looked at.
const POLL: Duration = Duration::from_millis(30);

/// Most output copied at once, so that a fast program does not hold back messages.
const CHUNK: usize = 64 * 1024;

pub(crate) fn debugger(command: DebuggerCommand) -> Result<ExitCode, AppError> {
    match command {
        DebuggerCommand::Start(args) => start(args),
        DebuggerCommand::AdapterHost {
            session,
            instance,
            start,
        } => Ok(debugger::adapter_host(
            &identifier(&session, "session")?,
            &identifier(&instance, "editor instance")?,
            EditorStart(start.get()),
        )?
        .into()),
        #[cfg(target_os = "macos")]
        DebuggerCommand::GroupGuard(args) => group_guard(args),
        // Windows keeps a program in the job of its adapter instead.
        #[cfg(windows)]
        DebuggerCommand::GroupGuard(_) => Err(DebuggerError::Unsupported(
            "process groups are not guarded on Windows".into(),
        )
        .into()),
        DebuggerCommand::Check { session } => {
            let session = identifier(&session, "session")?;
            println!("{}", debugger::check_request(&session));
            Ok(ExitCode::SUCCESS)
        }
        DebuggerCommand::State => {
            println!("{}", debugger::state_answer());
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn identifier<T: std::str::FromStr<Err = String>>(value: &str, name: &str) -> io::Result<T> {
    value.parse().map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid {name} ID: {error}"),
        )
    })
}

#[cfg(target_os = "macos")]
fn group_guard(args: GroupGuardArgs) -> Result<ExitCode, AppError> {
    debugger::group_guard(
        identifier(&args.session, "session")?,
        ExecutionGeneration(args.generation),
        identifier(&args.nonce, "request")?,
        args.pid,
        args.start_seconds,
        args.start_microseconds,
    )?;
    Ok(ExitCode::FAILURE)
}

fn start(args: DebuggerStartArgs) -> Result<ExitCode, AppError> {
    let request = resolve(args)?;
    interrupts::install()?;
    let mut console = Console::new(io::stdout(), io::stderr());
    // Interrupts work from the start: while the session is prepared, they cancel it.
    let session = debugger::start(request, None)?;
    let watch = InterruptWatch::start(&session)?;
    let completion = follow(&session, &mut console, &watch);
    // A session that was not prepared fails as the command did before it had events.
    if let EndReason::NotPrepared(error) = completion.reason {
        report_reclaim(&completion.reclaim, &mut console);
        interrupts::done();
        return Err(error.into());
    }
    let code = report(&completion, &mut console);
    interrupts::done();
    Ok(code)
}

/// Resolves the problem and the source the way `atc test` does. Without `--source` the
/// primary C++ source is used, because C++ is the only language with a debugger.
fn resolve(args: DebuggerStartArgs) -> Result<StartRequest, AppError> {
    let cwd = std::env::current_dir()?;
    let destination = workspace::resolve_contest_target(&cwd, args.contest.as_deref())?;
    workspace::validate_workspace_marker(&destination)?;
    let contest = workspace::load_metadata(&destination)?;
    workspace::validate_contest_paths(&contest)?;
    if let Some(contest_id) = &args.contest {
        workspace::validate_contest_identity(&contest, contest_id)?;
    }
    let problem = super::test::find_problem(&contest, &args.problem)?.clone();
    let labels = contest
        .problems
        .iter()
        .map(|problem| problem.index.clone())
        .collect::<Vec<_>>();
    let names = labels.iter().map(String::as_str);
    let source = match &args.source {
        Some(name) => parse_source_name(names, name.as_ref()).ok_or_else(|| {
            DebuggerError::Target(format!(
                "{name:?} is not the file name of a source in this contest"
            ))
        })?,
        None => primary_source_name(names, &problem.index, Language::Cpp).ok_or_else(|| {
            DebuggerError::Target(format!("invalid problem index: {}", problem.index))
        })?,
    };
    Ok(StartRequest {
        target: DebugTarget {
            contest_directory: destination,
            contest_id: contest.contest_id,
            labels,
            problem,
            source,
        },
        sample: args.sample,
        runner: Config::load()?.runner,
    })
}

/// Shows events and output until the session is over, and tells `watch` when the request was
/// published.
fn follow(
    session: &SessionHandle,
    console: &mut Console<impl Write, impl Write>,
    watch: &InterruptWatch,
) -> Completion {
    let mut shown = Shown::default();
    loop {
        let event = session.next_event(POLL);
        // Output that came before the event belongs before its message.
        let is_last = matches!(event, Some(Event::Expired { .. } | Event::Completed(_)));
        shown.pump(session, console, is_last);
        match event {
            None
            | Some(Event::Output { .. } | Event::Launching { .. } | Event::StoppedInEditor) => {}
            Some(Event::Preparing(step)) => match step {
                PrepareStep::Checking => {}
                PrepareStep::WaitingForEarlier => {
                    console.message("waiting for an earlier debug session to end");
                }
                PrepareStep::Building => console.message("building the program for debugging"),
            },
            Some(Event::Note(note)) => console.message(&note),
            Some(Event::Published) => {
                watch.published();
                console.message("waiting for VS Code (Ctrl+C ends the debug session)");
            }
            Some(Event::Claimed) => console.message("VS Code is starting the debugger"),
            Some(Event::Started { generation, pid }) => {
                console.message(&format!("run {generation} started (process {pid})"));
                shown.follow(generation);
            }
            Some(Event::Expired { generation }) => shown.close(generation, console),
            Some(Event::Exited {
                generation,
                exit_code,
            }) => console.message(&run_ended(generation, RunEnd::Exited(exit_code))),
            Some(Event::ExitUnknown { generation }) => {
                console.message(&run_ended(generation, RunEnd::Unknown));
            }
            Some(Event::Stopped { generation }) => {
                console.message(&run_ended(generation, RunEnd::Stopped));
            }
            Some(Event::Stopping) => console.message("ending the debug session"),
            Some(Event::Forcing) => console.message("ending the debugger without the editor"),
            // The usual checks say nothing. A launch is waited for as long as it may still take.
            Some(Event::Reclaiming { awaits_launch, .. }) => {
                if awaits_launch {
                    console.message(
                        "the debugger was still starting the program; waiting until it is done \
                         with that, so that nothing of the program is left running",
                    );
                }
            }
            Some(Event::Completed(completion)) => {
                shown.finish(console);
                return completion;
            }
        }
    }
}

/// How a run ended. `tools/debugger-check` looks for the first of these.
fn run_ended(generation: ExecutionGeneration, end: RunEnd) -> String {
    match end {
        RunEnd::Exited(exit_code) => format!("run {generation} exited with code {exit_code}"),
        RunEnd::Unknown => format!("run {generation} ended, but atc could not confirm why"),
        RunEnd::Stopped => format!("run {generation} was ended together with the session"),
    }
}

/// Shows why the session ended and what is left of it. Each of them alone can make the
/// command fail.
fn report(completion: &Completion, console: &mut Console<impl Write, impl Write>) -> ExitCode {
    console.message(&completion.reason.to_string());
    let reclaimed = report_reclaim(&completion.reclaim, console);
    if reclaimed && !completion.reason.is_failure() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Shows what is left of a session. Returns whether nothing of it runs.
fn report_reclaim(reclaim: &Reclaim, console: &mut Console<impl Write, impl Write>) -> bool {
    match reclaim {
        Reclaim::NotStarted { files } => {
            if let Some(error) = files {
                console.message(&format!(
                    "the files of the session could not be removed: {error}"
                ));
            }
            true
        }
        Reclaim::Reclaimed => {
            console.message("every process of the session has ended and its files were removed");
            true
        }
        Reclaim::ReclaimedWithWarning { zombies, files } => {
            console.message("nothing of the session runs any more");
            if *zombies > 0 {
                console.message(&format!(
                    "warning: {zombies} ended process(es) {}, because the debugger did not release \
                     them",
                    SYSTEM.process_table()
                ));
            }
            if let Some(error) = files {
                console.message(&format!(
                    "warning: its files could not be removed; a later session removes them: \
                     {error}"
                ));
            }
            true
        }
        Reclaim::Unconfirmed { directory, detail } => {
            report_unconfirmed(directory.as_deref(), detail, console);
            false
        }
    }
}

/// Explains that something of a session may still run, and what that means for the next one.
fn report_unconfirmed(
    directory: Option<&Path>,
    detail: &str,
    console: &mut Console<impl Write, impl Write>,
) {
    console.message(&format!(
        "could not confirm that every process of the session ended: {detail}"
    ));
    console.message(&match directory {
        #[cfg(target_os = "macos")]
        Some(directory) => format!(
            "Its files were kept in {}\n\
             No new debug session starts while its program may still run. {}",
            directory.display(),
            SYSTEM.how_to_recover()
        ),
        // A restart is not advised: atc does not remove such a session after one yet
        // (C-8 of DBG1_WC3_DESIGN.md 20.9).
        #[cfg(windows)]
        Some(directory) => format!(
            "Its files were kept in {}\n\
             No new debug session starts while its program may still run.",
            directory.display(),
        ),
        None => SYSTEM.how_to_be_safe(),
    });
}

/// Explains the same for the sessions of the Watch. The Watch itself has only one line for it, so
/// this is for the terminal after its end.
pub(super) fn report_warnings(hub: &DebugHub, stderr: &mut dyn Write) {
    let mut console = Console::new(io::sink(), stderr);
    for (directory, detail) in hub.warnings() {
        report_unconfirmed(directory, detail, &mut console);
    }
}

/// How far the output of the current run was shown.
#[derive(Default)]
struct Shown {
    current: Option<(ExecutionGeneration, [usize; 2], [u64; 2])>,
}

const STREAMS: [Stream; 2] = [Stream::Stdout, Stream::Stderr];

impl Shown {
    fn follow(&mut self, generation: ExecutionGeneration) {
        self.current = Some((generation, [0; 2], [0; 2]));
    }

    /// Shows new output. `all` continues until nothing retained is left.
    fn pump(
        &mut self,
        session: &SessionHandle,
        console: &mut Console<impl Write, impl Write>,
        all: bool,
    ) {
        let Some((generation, offsets, dropped)) = &mut self.current else {
            return;
        };
        loop {
            let mut progress = false;
            for (index, stream) in STREAMS.into_iter().enumerate() {
                if let Some(chunk) = session.output(*generation, stream, offsets[index], CHUNK) {
                    progress |= !chunk.bytes.is_empty();
                    console.output(*generation, stream, &chunk.bytes);
                    offsets[index] = chunk.next;
                    dropped[index] = chunk.dropped;
                }
            }
            if !(all && progress) {
                return;
            }
        }
    }

    /// Shows what the run being followed left unfinished: nothing of it follows any more.
    fn finish(&mut self, console: &mut Console<impl Write, impl Write>) {
        if let Some((generation, ..)) = self.current {
            console.flush(generation);
        }
    }

    fn close(
        &mut self,
        generation: ExecutionGeneration,
        console: &mut Console<impl Write, impl Write>,
    ) {
        console.flush(generation);
        let Some((_, _, dropped)) = self.current.take_if(|current| current.0 == generation) else {
            return;
        };
        for (stream, dropped) in STREAMS.into_iter().zip(dropped) {
            if dropped > 0 {
                console.message(&format!(
                    "run {generation}: {dropped} more bytes of {} were read but not kept",
                    match stream {
                        Stream::Stdout => "stdout",
                        Stream::Stderr => "stderr",
                    }
                ));
            }
        }
    }
}

/// Writes messages and labelled output. A terminal that cannot be written to does not end
/// the session: only the owner decides that.
struct Console<O, E> {
    stdout: O,
    stderr: E,
    /// The stream whose last line has no line end yet.
    open: Option<(ExecutionGeneration, Stream)>,
    /// What waits for the next bytes of a run, for each stream: the start of a character whose
    /// other bytes have not arrived, or a CR that may start the CR LF that ends a line on Windows.
    partial: [Option<(ExecutionGeneration, Vec<u8>)>; 2],
}

impl<O: Write, E: Write> Console<O, E> {
    fn new(stdout: O, stderr: E) -> Self {
        Self {
            stdout,
            stderr,
            open: None,
            partial: Default::default(),
        }
    }

    fn writer(&mut self, stream: Stream) -> &mut dyn Write {
        match stream {
            Stream::Stdout => &mut self.stdout,
            Stream::Stderr => &mut self.stderr,
        }
    }

    fn end_line(&mut self) {
        if let Some((_, stream)) = self.open.take() {
            let writer = self.writer(stream);
            let _ = writer.write_all(b"\n");
            let _ = writer.flush();
        }
    }

    fn message(&mut self, text: &str) {
        self.end_line();
        let mut lines = String::new();
        for line in text.lines() {
            lines.push_str("atc: ");
            escape(line, &mut lines);
            lines.push('\n');
        }
        let _ = self.stderr.write_all(lines.as_bytes());
    }

    /// Shows output of one stream. Lines start with the run and the stream they came from. A line
    /// may end with LF or with CR LF.
    fn output(&mut self, generation: ExecutionGeneration, stream: Stream, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut pending = match self.partial[stream as usize].take() {
            Some((held, pending)) if held == generation => pending,
            // What a run left never continues in another one.
            Some((held, pending)) => {
                self.show(held, stream, &pending);
                Vec::new()
            }
            None => Vec::new(),
        };
        pending.extend_from_slice(bytes);
        let mut complete = pending.len() - incomplete_suffix(&pending);
        if pending[..complete].ends_with(b"\r") {
            complete -= 1;
        }
        let rest = pending.split_off(complete);
        if !rest.is_empty() {
            self.partial[stream as usize] = Some((generation, rest));
        }
        self.show(generation, stream, &pending);
    }

    /// Shows what `generation` left unfinished, once nothing of it follows.
    fn flush(&mut self, generation: ExecutionGeneration) {
        for stream in STREAMS {
            if let Some((held, pending)) =
                self.partial[stream as usize].take_if(|(held, _)| *held == generation)
            {
                self.show(held, stream, &pending);
            }
        }
    }

    fn show(&mut self, generation: ExecutionGeneration, stream: Stream, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        if text.is_empty() {
            return;
        }
        if self.open != Some((generation, stream)) {
            self.end_line();
        }
        let label = match stream {
            Stream::Stdout => format!("[{generation}:out] "),
            Stream::Stderr => format!("[{generation}:err] "),
        };
        let mut shown = String::with_capacity(text.len() + label.len());
        for line in text.split_inclusive('\n') {
            if self.open.is_none() {
                shown.push_str(&label);
            }
            let content = line
                .strip_suffix('\n')
                .map(|content| content.strip_suffix('\r').unwrap_or(content));
            escape(content.unwrap_or(line), &mut shown);
            self.open = match content {
                Some(_) => {
                    shown.push('\n');
                    None
                }
                None => Some((generation, stream)),
            };
        }
        let writer = self.writer(stream);
        let _ = writer.write_all(shown.as_bytes());
        let _ = writer.flush();
    }
}

/// The length of an unfinished UTF-8 character at the end of `bytes`.
fn incomplete_suffix(bytes: &[u8]) -> usize {
    let start = bytes.len().saturating_sub(3);
    (start..bytes.len())
        .find(|&index| {
            matches!(std::str::from_utf8(&bytes[index..]),
                Err(error) if error.valid_up_to() == 0 && error.error_len().is_none())
        })
        .map_or(0, |index| bytes.len() - index)
}

/// Control characters of the program do not reach the terminal.
fn escape(text: &str, shown: &mut String) {
    for character in text.chars() {
        if character.is_control() && character != '\t' {
            shown.extend(character.escape_default());
        } else {
            shown.push(character);
        }
    }
}

/// Counts Ctrl+C. The handler only sets atomics.
#[cfg(target_os = "macos")]
mod interrupts {
    use super::*;

    static COUNT: AtomicU32 = AtomicU32::new(0);

    pub(super) fn count() -> u32 {
        COUNT.load(Ordering::SeqCst)
    }

    pub(super) fn install() -> io::Result<()> {
        extern "C" fn on_signal(signal: libc::c_int) {
            // A request to terminate or a closed terminal does not come twice.
            let step = if signal == libc::SIGINT { 1 } else { 2 };
            let _ = COUNT.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                count.checked_add(step)
            });
        }

        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: the action is initialized before it is installed, and the handler
            // only uses lock-free atomics.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_signal as *const () as libc::sighandler_t;
                libc::sigemptyset(&mut action.sa_mask);
                action.sa_flags = libc::SA_RESTART;
                if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        Ok(())
    }

    /// Nothing waits for the end of the session on macOS.
    pub(super) fn done() {}
}

/// Counts Ctrl+C and Ctrl+Break, and ends the session when the console is closed.
#[cfg(windows)]
mod interrupts {
    use super::*;
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
        SetConsoleCtrlHandler,
    };

    /// How long a closed console keeps this process for the end of the session. Windows ends the
    /// process a few seconds after the console was closed (5 s by default), whatever the handler
    /// does, so this is shorter. What is not done by then is left to the hosts, which end their
    /// jobs once the lock of the owner is gone, and to a later atc.
    pub(super) const CLOSE_LIMIT: Duration = Duration::from_secs(4);

    static COUNT: AtomicU32 = AtomicU32::new(0);
    static DONE: AtomicBool = AtomicBool::new(false);

    pub(super) fn count() -> u32 {
        COUNT.load(Ordering::SeqCst)
    }

    /// The session has ended and was reported: a closed console waits no longer.
    pub(super) fn done() {
        DONE.store(true, Ordering::SeqCst);
    }

    pub(super) fn install() -> io::Result<()> {
        unsafe extern "system" fn on_event(event: u32) -> windows_sys::core::BOOL {
            match event {
                CTRL_C_EVENT | CTRL_BREAK_EVENT => {
                    let _ = COUNT.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                        count.checked_add(1)
                    });
                    1
                }
                // The system ends the process once this returns, or after its own limit.
                CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => {
                    close(&|| DONE.load(Ordering::SeqCst), CLOSE_LIMIT);
                    1
                }
                _ => 0,
            }
        }

        // SAFETY: the handler has the required system ABI, stays valid, and only uses atomics
        // and sleeps.
        if unsafe { SetConsoleCtrlHandler(Some(on_event), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The console is closed: the session is ended without the editor, as on a second Ctrl+C
    /// (never a third, which would leave at once), and this waits until it is done, but at most
    /// for `limit`.
    pub(super) fn close(is_done: &dyn Fn() -> bool, limit: Duration) {
        let _ = COUNT.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
            (count < 2).then_some(2)
        });
        let deadline = Instant::now() + limit;
        while !is_done() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Passes interrupts on from its own thread, so that they work while the terminal blocks
/// the thread that writes to it.
struct InterruptWatch {
    finished: Arc<AtomicBool>,
    /// The request was published, as far as [`follow`] has seen.
    published: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl InterruptWatch {
    fn start(session: &SessionHandle) -> io::Result<Self> {
        let end = session.end_handle();
        let finished = Arc::new(AtomicBool::new(false));
        let published = Arc::new(AtomicBool::new(false));
        let (is_finished, is_published) = (Arc::clone(&finished), Arc::clone(&published));
        let thread = std::thread::Builder::new()
            .name("debugger-interrupts".into())
            .spawn(move || {
                let mut seen = 0;
                while !is_finished.load(Ordering::SeqCst) {
                    let count = interrupts::count();
                    match react(&mut seen, count, is_published.load(Ordering::SeqCst)) {
                        Some(Reaction::End) => end.end(),
                        Some(Reaction::Force) => end.force(),
                        // The session ends without this process, but nobody waits for it.
                        Some(Reaction::Leave) => std::process::exit(130),
                        None => {}
                    }
                    std::thread::sleep(POLL);
                }
            })?;
        Ok(Self {
            finished,
            published,
            thread: Some(thread),
        })
    }

    /// From now on, a third interrupt leaves at once.
    fn published(&self) {
        self.published.store(true, Ordering::SeqCst);
    }
}

/// What the interrupts that came so far ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reaction {
    /// Ask the editor to end the session.
    End,
    /// End it without the editor. While the session is prepared, both cancel it.
    Force,
    /// Leave without waiting for the end of the session.
    Leave,
}

/// What to do now that `count` interrupts came, `seen` of which were acted on, and whether the
/// request is known to be published.
///
/// The first one ends the session and the second one forces the end. While the session is
/// prepared, every later one only cancels it as well, and the cancellation is waited for, as when
/// the preparation ran on the thread that waits: leaving then would skip the cancellation of the
/// build and the removal of the session (DBG2_2_REVIEW_R1.md K-1). Once the request is published,
/// the third one leaves at once, also when it came before that was known.
fn react(seen: &mut u32, count: u32, published: bool) -> Option<Reaction> {
    if count >= 3 && published {
        return Some(Reaction::Leave);
    }
    if count == std::mem::replace(seen, count) {
        return None;
    }
    Some(match count {
        1 => Reaction::End,
        _ => Reaction::Force,
    })
}

impl Drop for InterruptWatch {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: ExecutionGeneration = ExecutionGeneration(1);

    /// What a terminal shows when both streams go to it.
    fn shown(steps: impl FnOnce(&mut Console<Shared, Shared>)) -> String {
        let terminal = Shared::default();
        steps(&mut Console::new(terminal.clone(), terminal.clone()));
        let bytes = terminal.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    #[derive(Clone, Default)]
    struct Shared(Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn lines_are_labelled_and_streams_never_share_a_line() {
        let text = shown(|console| {
            console.output(RUN, Stream::Stdout, b"a\nb");
            console.output(RUN, Stream::Stdout, b"c");
            console.output(RUN, Stream::Stderr, b"error\n");
            console.output(RUN, Stream::Stdout, b"d\n");
            console.output(ExecutionGeneration(2), Stream::Stdout, b"e");
            console.message("one\ntwo");
        });
        assert_eq!(
            text,
            "[1:out] a\n[1:out] bc\n[1:err] error\n[1:out] d\n[2:out] e\natc: one\natc: two\n"
        );
    }

    /// Only a run whose exit code is known is said to have exited with one.
    #[test]
    fn the_end_of_a_run_is_told_with_its_exit_code_only_if_that_is_known() {
        for (end, text) in [
            (RunEnd::Exited(0), "run 1 exited with code 0"),
            (
                RunEnd::Exited(-1_073_741_819),
                "run 1 exited with code -1073741819",
            ),
            (
                RunEnd::Unknown,
                "run 1 ended, but atc could not confirm why",
            ),
            (RunEnd::Stopped, "run 1 was ended together with the session"),
        ] {
            assert_eq!(run_ended(RUN, end), text);
        }
    }

    #[test]
    fn an_unconfirmed_end_is_explained_without_a_reason_to_remove_files() {
        let told = |directory: Option<std::path::PathBuf>| {
            shown(|console| {
                let reclaim = Reclaim::Unconfirmed {
                    directory,
                    detail: "still running: process 5".into(),
                };
                let reason = debugger::EndReason::Finished;
                let kind = debugger::EndKind::Unidentified;
                let completion = Completion {
                    reason,
                    kind,
                    reclaim,
                };
                report(&completion, console);
            })
        };
        let text = told(Some("/state/sessions/a".into()));
        for part in [
            "ended in the editor",
            "could not confirm that every process of the session ended: still running: process 5",
            "were kept in /state/sessions/a",
            "No new debug session starts while its program may still run",
        ] {
            assert!(text.contains(part), "{text}");
        }
        // Windows does not remove such a session after a restart yet, so it does not advise one.
        if cfg!(windows) {
            assert!(!text.contains("estart"), "{text}");
        } else {
            assert!(text.contains("restart macOS"), "{text}");
        }
        let text = told(None);
        let system = if cfg!(windows) {
            "Windows (Restart, not Shut down)"
        } else {
            "macOS"
        };
        assert!(
            text.contains(&format!("Restart {system} before you start one")),
            "{text}"
        );
        assert!(!text.contains("kept"), "{text}");
    }

    /// K-1 of DBG2_2_REVIEW_R1.md: while the session is prepared, no number of interrupts leaves
    /// before the cancellation is done. Once the request is published, the third one leaves, also
    /// when it came before the publication was seen. Each step is (interrupts so far, published,
    /// what is done).
    #[test]
    fn interrupts_leave_at_once_only_after_the_request_is_published() {
        use Reaction::{End, Force, Leave};
        let cases: [&[(u32, bool, Option<Reaction>)]; 6] = [
            // Ctrl+C again and again while the program is built, then the cancellation ends it.
            &[
                (0, false, None),
                (1, false, Some(End)),
                (1, false, None),
                (2, false, Some(Force)),
                (3, false, Some(Force)),
                (3, false, None),
                (6, false, Some(Force)),
                (6, false, None),
            ],
            // A request to terminate counts two, and comes first.
            &[
                (2, false, Some(Force)),
                (3, false, Some(Force)),
                (5, false, Some(Force)),
            ],
            // As before DBG2-2 once the request is published: end, force, leave.
            &[
                (0, true, None),
                (1, true, Some(End)),
                (1, true, None),
                (2, true, Some(Force)),
                (3, true, Some(Leave)),
            ],
            // Interrupts that come all at once after the publication leave at once.
            &[(3, true, Some(Leave))],
            // Three came around the publication, before it was seen: once it is seen, atc leaves.
            &[
                (1, false, Some(End)),
                (3, false, Some(Force)),
                (3, false, None),
                (3, true, Some(Leave)),
            ],
            // A closed Windows console counts two at most, so it never leaves at once.
            &[(2, true, Some(Force)), (2, true, None)],
        ];
        for steps in cases {
            let mut seen = 0;
            for &(count, published, expected) in steps {
                assert_eq!(
                    react(&mut seen, count, published),
                    expected,
                    "{count} interrupt(s), published: {published}, in {steps:?}"
                );
            }
        }
    }

    /// A closed console ends the session without the editor, never leaves at once, and keeps the
    /// process only until the session is done, or at most for the limit.
    #[cfg(windows)]
    #[test]
    fn a_closed_console_ends_the_session_within_a_limit() {
        let started = Instant::now();
        interrupts::close(&|| true, Duration::from_secs(30));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(interrupts::count(), 2);
        let limit = Duration::from_millis(100);
        let started = Instant::now();
        interrupts::close(&|| false, limit);
        assert!(started.elapsed() >= limit);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(interrupts::count(), 2);
        assert!(interrupts::CLOSE_LIMIT < Duration::from_secs(5));
    }

    /// Programs on Windows end their lines with CR LF. That is a line end, also when the CR and
    /// the LF come in different reads; any other CR is shown, and what a run left unfinished is
    /// shown with that run, never at the start of the next one.
    #[test]
    fn a_line_may_end_with_cr_lf_and_what_a_run_left_stays_with_it() {
        let text = shown(|console| {
            console.output(RUN, Stream::Stdout, b"a\r\nb\r");
            console.output(RUN, Stream::Stdout, b"\nc\rd\r");
            console.output(RUN, Stream::Stderr, b"e\r\n");
            console.output(RUN, Stream::Stdout, b"\r\n");
            console.output(RUN, Stream::Stdout, b"f\r");
            console.output(ExecutionGeneration(2), Stream::Stdout, b"g\r\n");
            console.output(ExecutionGeneration(2), Stream::Stdout, b"h\xe3\x81");
            console.flush(ExecutionGeneration(2));
        });
        assert_eq!(
            text,
            "[1:out] a\n[1:out] b\n[1:out] c\\rd\n[1:err] e\n[1:out] \\r\n[1:out] f\\r\n\
             [2:out] g\n[2:out] h\u{fffd}"
        );
    }

    #[test]
    fn characters_split_between_reads_are_joined_and_controls_are_escaped() {
        let text = shown(|console| {
            let bytes = "あ🙂\n".as_bytes();
            for byte in bytes {
                console.output(RUN, Stream::Stdout, &[*byte]);
            }
            console.output(RUN, Stream::Stdout, b"\xff\x1b[2J\r\t|\n");
        });
        assert_eq!(text, "[1:out] あ🙂\n[1:out] \u{fffd}\\u{1b}[2J\\r\t|\n");
    }
}
