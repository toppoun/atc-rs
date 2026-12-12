//! `atc debugger`: a provisional front end of the debugger. It resolves what to debug, shows
//! what happens, and turns Ctrl+C into requests to end the session.

use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use crate::cli::{DebuggerCommand, DebuggerStartArgs, GroupGuardArgs};
use crate::config::Config;
use crate::debugger::{
    self, Completion, DebugTarget, DebuggerError, EditorStart, Event, ExecutionGeneration, Reclaim,
    SYSTEM, SessionHandle, StartRequest, Stream,
};
use crate::error::AppError;
use crate::language::Language;
use crate::source_name::{parse_source_name, primary_source_name};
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
        DebuggerCommand::GroupGuard(args) => group_guard(args),
        DebuggerCommand::Check { session } => {
            let session = identifier(&session, "session")?;
            println!("{}", debugger::check_request(&session));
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
    let session = debugger::start(&request, &|| interrupts::count() > 0, &mut |note| {
        console.message(note)
    })?;
    let _watch = InterruptWatch::start(&session)?;
    let completion = follow(&session, &mut console);
    Ok(report(&completion, &mut console))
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

/// Shows events and output until the session is over.
fn follow(session: &SessionHandle, console: &mut Console<impl Write, impl Write>) -> Completion {
    let mut shown = Shown::default();
    loop {
        let event = session.next_event(POLL);
        // Output that came before the event belongs before its message.
        let is_last = matches!(event, Some(Event::Expired { .. } | Event::Completed(_)));
        shown.pump(session, console, is_last);
        match event {
            None => {}
            Some(Event::Published) => {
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
            }) => console.message(&format!("run {generation} exited with code {exit_code}")),
            Some(Event::Stopped { generation }) => {
                console.message(&format!(
                    "run {generation} was ended together with the session"
                ));
            }
            Some(Event::Stopping) => console.message("ending the debug session"),
            Some(Event::Forcing) => console.message("ending the debugger without the editor"),
            Some(Event::Completed(completion)) => return completion,
        }
    }
}

/// Shows why the session ended and what is left of it. Each of them alone can make the
/// command fail.
fn report(completion: &Completion, console: &mut Console<impl Write, impl Write>) -> ExitCode {
    console.message(&completion.reason.to_string());
    let reclaimed = match &completion.reclaim {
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
            console.message(&format!(
                "could not confirm that every process of the session ended: {detail}"
            ));
            console.message(&match directory {
                Some(directory) => format!(
                    "Its files were kept in {}\n\
                     No new debug session starts while its program may still run. {}",
                    directory.display(),
                    SYSTEM.how_to_recover()
                ),
                None => SYSTEM.how_to_be_safe(),
            });
            false
        }
    };
    if reclaimed && !completion.reason.is_failure() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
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

    fn close(
        &mut self,
        generation: ExecutionGeneration,
        console: &mut Console<impl Write, impl Write>,
    ) {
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
    /// The start of a character whose other bytes have not arrived, for each stream.
    partial: [Vec<u8>; 2],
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

    /// Shows output of one stream. Lines start with the run and the stream they came from.
    fn output(&mut self, generation: ExecutionGeneration, stream: Stream, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let partial = &mut self.partial[stream as usize];
        partial.extend_from_slice(bytes);
        let complete = partial.len() - incomplete_suffix(partial);
        let bytes = partial.drain(..complete).collect::<Vec<_>>();
        let text = String::from_utf8_lossy(&bytes);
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
            let content = line.strip_suffix('\n');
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
}

/// Passes interrupts on from its own thread, so that they work while the terminal blocks
/// the thread that writes to it.
struct InterruptWatch {
    finished: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl InterruptWatch {
    fn start(session: &SessionHandle) -> io::Result<Self> {
        let end = session.end_handle();
        let finished = Arc::new(AtomicBool::new(false));
        let is_finished = Arc::clone(&finished);
        let thread = std::thread::Builder::new()
            .name("debugger-interrupts".into())
            .spawn(move || {
                let mut seen = 0;
                while !is_finished.load(Ordering::SeqCst) {
                    let count = interrupts::count();
                    if count != seen {
                        match count {
                            1 => end.end(),
                            2 => end.force(),
                            // The session ends without this process, but nobody waits for it.
                            _ => std::process::exit(130),
                        }
                        seen = count;
                    }
                    std::thread::sleep(POLL);
                }
            })?;
        Ok(Self {
            finished,
            thread: Some(thread),
        })
    }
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

    #[test]
    fn an_unconfirmed_end_is_explained_without_a_reason_to_remove_files() {
        let told = |directory: Option<std::path::PathBuf>| {
            shown(|console| {
                let reclaim = Reclaim::Unconfirmed {
                    directory,
                    detail: "still running: process 5".into(),
                };
                let reason = debugger::EndReason::Finished;
                report(&Completion { reason, reclaim }, console);
            })
        };
        let text = told(Some("/state/sessions/a".into()));
        for part in [
            "ended in the editor",
            "could not confirm that every process of the session ended: still running: process 5",
            "were kept in /state/sessions/a",
            "No new debug session starts while its program may still run",
            "restart macOS",
        ] {
            assert!(text.contains(part), "{text}");
        }
        let text = told(None);
        assert!(
            text.contains("Restart macOS before you start one"),
            "{text}"
        );
        assert!(!text.contains("kept"), "{text}");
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
