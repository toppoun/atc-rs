//! The end of the terminal while atc debugs, with a real terminal and the real screen of atc in
//! another process (`test_console`). The debugger is the real one as far as it hears of the end; its
//! session is a stand-in that takes its time to clean up (`debugger::start_working`). What the end
//! does to a real session is tested in `debugger::owner`.

use super::*;
use crate::debugger::{self, Event, SourceContent, StartRequest};
use crate::test_console::{self, ENDED_BY_WINDOWS, Window, until};
use crate::tui::debug_hub::stand_in;
use crate::tui::debug_hub::{DebugService, DebugSession, Debugger};
use serde::{Deserialize, Serialize};
use std::sync::mpsc::Receiver;
use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, FreeConsole, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler,
};

const CONTEST: &str = "abc481";
/// How long a session takes to clean up. Long enough to see who waits for it.
const CLEANUP: Duration = Duration::from_millis(1500);
/// What atc may take when nothing is waited for. Windows needs a moment to end a process.
const SOON: Duration = Duration::from_millis(1000);
/// The exit code when atc ended by itself, and not Windows.
const RETURNED: u32 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum View {
    /// None: the thread of the screen waits for something else, as for the end of normal tests.
    Blocked,
    Home,
    Contest,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Debugging {
    Nothing,
    /// It was debugged, and that is over.
    Over,
    /// The session needs [`CLEANUP`] to end.
    Slow,
    /// The session never ends.
    Endless,
    /// A slow one is debugged, and another one waits for its end. Something else takes for ever, so
    /// that atc is still there then.
    Reserved,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Scene {
    view: View,
    debugging: Debugging,
    /// Windows takes the handler of the debugger.
    hears: bool,
}

/// The debugger with a session that a test can see end.
struct SlowDebugger {
    debugger: Debugger,
    debugging: Debugging,
    directory: PathBuf,
}

impl DebugService for SlowDebugger {
    fn start(&self, request: StartRequest) -> io::Result<Box<dyn DebugSession>> {
        // The real debugger refuses Python before it looks at any file, so its session is over at
        // once. It is all that makes this process hear of the end of its terminal.
        let real = self.debugger.start(request.clone())?;
        until("the end of the real session", || {
            matches!(real.next_event(), Some(Event::Completed(_))).then_some(())
        });
        let debugging = self.debugging;
        if debugging == Debugging::Reserved {
            let endless = debugger::start_working(request.clone(), |_| {
                std::thread::sleep(Duration::from_secs(60));
            })?;
            // Or this would wait for its end.
            std::mem::forget(endless);
        }
        let cleaned = self.directory.join("cleaned");
        let session = debugger::start_working(request, move |cancelled| {
            if debugging == Debugging::Over {
                return;
            }
            until_cancelled(cancelled);
            if debugging == Debugging::Endless {
                std::thread::sleep(Duration::from_secs(60));
            }
            std::thread::sleep(CLEANUP);
            std::fs::write(cleaned, "").unwrap();
        })?;
        Ok(Box::new(session))
    }

    fn read_source(&self, source: PathBuf) -> Receiver<SourceContent> {
        self.debugger.read_source(source)
    }

    fn has_values(&self) -> bool {
        false
    }
}

fn until_cancelled(cancelled: &AtomicBool) {
    while !cancelled.load(std::sync::atomic::Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// atc in the terminal. It never returns: the end of the process is what the tests look at.
#[test]
#[ignore = "launched in a terminal of its own by the tests of its end"]
fn atc_in_a_terminal() {
    let directory = test_console::directory();
    for variable in ["APPDATA", "LOCALAPPDATA"] {
        // SAFETY: nothing else runs in this process yet. Nothing of the user is read or written.
        unsafe { std::env::set_var(variable, &directory) };
    }
    let scene = std::fs::read(directory.join("scene")).unwrap();
    let scene = serde_json::from_slice::<Scene>(&scene).unwrap();
    let root = directory.join("workspace");
    let contest = root.join(CONTEST);
    std::fs::create_dir(&root).unwrap();
    write_empty_workspace(&root);
    save_healthy_contest(&contest, CONTEST);
    let context = AppContext::from_launch_root(&root).unwrap();
    let mut debugger = Debugger::default();
    if !scene.hears {
        debugger.end_with_the_terminal = || Err(io::Error::other("expected by a test"));
    }
    let hub = DebugHub::with_service(Box::new(SlowDebugger {
        debugger,
        debugging: scene.debugging,
        directory: directory.clone(),
    }));
    let mut runtime = WorkspaceRuntime::from_location(context, RootLocation::WorkspaceHome);
    runtime.runs.debug = Rc::new(RefCell::new(hub));
    if scene.view == View::Contest {
        let entry = PreparedContestEntry {
            input: PreparedWatchInput::load(&contest, Some(CONTEST)).unwrap(),
            environment: ContestEnvironment::new(Config::default()),
        };
        let context = runtime.app_context.clone();
        let session = start_home_entry(entry, &context, &mut runtime.runs).unwrap();
        runtime.location = RootLocation::Contest(session);
    }
    let debug = Rc::clone(&runtime.runs.debug);
    // Not that of the view: what is debugged does not have to be what is shown.
    let generation = RunGeneration::new("abc400");
    let generations = debug.borrow().generations();
    generations.registered(generation.scope());
    let start = |source: &str| {
        let target = stand_in::target(generation.scope(), "A", source, 1);
        debug.borrow_mut().start(target).unwrap();
        debug.borrow_mut().poll(Instant::now());
    };
    match scene.debugging {
        Debugging::Nothing => {}
        Debugging::Over => {
            start("A.py");
            until("the end of the session", || {
                debug.borrow_mut().poll(Instant::now());
                (!debug.borrow().is_active()).then_some(())
            });
        }
        Debugging::Slow | Debugging::Endless => start("A.py"),
        Debugging::Reserved => {
            start("A.py");
            start("A.2.py");
            assert_eq!(
                debug.borrow().describe(),
                "ending abc400/A.py#1 then abc400/A.2.py#1"
            );
        }
    }
    listen(&directory);
    std::fs::write(directory.join("ready"), "").unwrap();
    if scene.view == View::Blocked {
        if scene.debugging == Debugging::Reserved {
            until("the end of the wait of the next target", || {
                debug.borrow_mut().poll(Instant::now());
                (!debug.borrow().is_active()).then_some(())
            });
            std::fs::write(directory.join("then"), debug.borrow().describe()).unwrap();
            std::thread::sleep(Duration::from_secs(60));
        }
        std::thread::sleep(Duration::from_secs(60));
    }
    let mut preferences = crate::tui::FrontendPreferences::default();
    let start = crate::tui::TerminaSession::start;
    // ratatui tells stderr when it cannot show the cursor again, and that panics without a console.
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_root_application(&mut runtime, &mut preferences, start, &mut io::stderr())
    }));
    let cleaned = directory.join("cleaned").exists();
    let ended = format!("cleaned: {cleaned}, {ended:?}");
    std::fs::write(directory.join("returned"), ended).unwrap();
    std::process::exit(RETURNED as i32);
}

/// Does what the files say that the test makes.
fn listen(directory: &Path) {
    let asked = |name: &str| directory.join(name);
    let (detach, c, on_break) = (asked("detach"), asked("ctrl-c"), asked("ctrl-break"));
    std::thread::spawn(move || {
        loop {
            // SAFETY: plain system calls. The console has no other process that the test did not
            // start itself.
            unsafe {
                if detach.exists() {
                    // As when the console is gone without telling anything.
                    FreeConsole();
                    return;
                }
                for (asked, event) in [(&c, CTRL_C_EVENT), (&on_break, CTRL_BREAK_EVENT)] {
                    if asked.exists() {
                        // A test program may have been started so that it ignores Ctrl+C.
                        SetConsoleCtrlHandler(None, 0);
                        assert_ne!(GenerateConsoleCtrlEvent(event, 0), 0);
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}

struct Atc {
    scene: Scene,
    window: Window,
    directory: tempfile::TempDir,
}

/// How atc ended.
#[derive(Debug)]
struct End {
    /// From the end of the terminal, or from what else the test did.
    after: Duration,
    code: u32,
    /// The session was cleaned up before.
    cleaned: bool,
    /// What the screen returned, if it did.
    returned: Option<String>,
    /// What became of the target that waited.
    then: Option<String>,
}

impl Atc {
    fn start(view: View, debugging: Debugging, hears: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let scene = Scene {
            view,
            debugging,
            hears,
        };
        let text = serde_json::to_vec(&scene).unwrap();
        std::fs::write(directory.path().join("scene"), text).unwrap();
        let window = Window::open(module_path!(), "atc_in_a_terminal", directory.path());
        let atc = Self {
            scene,
            window,
            directory,
        };
        atc.until("atc", || atc.directory.path().join("ready").exists());
        let shown = match view {
            View::Blocked => "",
            View::Home => "Settings",
            View::Contest => CONTEST,
        };
        atc.until("the screen", || atc.window.screen().contains(shown));
        atc
    }

    #[track_caller]
    fn until(&self, what: &str, mut is_so: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !is_so() {
            let ended = self.window.exit_code(Duration::from_millis(5));
            let given_up = Instant::now() >= deadline || ended.is_some();
            let scene = &self.scene;
            let screen = || self.window.screen();
            assert!(!given_up, "{what}: {scene:?} {ended:?}: {}", screen());
        }
    }

    /// `q`, until atc waits for the end of the debugging.
    fn quit(&mut self) {
        self.window.type_in("q");
        self.until("the wait", || self.window.screen().contains("Waiting"));
    }

    fn tell(&self, what: &str) {
        std::fs::write(self.directory.path().join(what), "").unwrap();
    }

    fn close(mut self) -> End {
        let start = Instant::now();
        self.window.close();
        self.end(start)
    }

    fn end_after(self, what: &str) -> End {
        let start = Instant::now();
        self.tell(what);
        self.end(start)
    }

    fn end(self, start: Instant) -> End {
        let code = self.window.exit_code(Duration::from_secs(20));
        let after = start.elapsed();
        let read = |name: &str| std::fs::read_to_string(self.directory.path().join(name)).ok();
        let end = End {
            after,
            code: code.unwrap_or_else(|| panic!("atc did not end: {:?}", self.scene)),
            cleaned: read("cleaned").is_some(),
            returned: read("returned"),
            then: read("then"),
        };
        eprintln!("{:?}: {end:?}", self.scene);
        end
    }
}

/// Every one takes seconds in which nothing happens, so they run at the same time.
fn at_once(tests: &[&(dyn Fn() + Sync)]) {
    std::thread::scope(|scope| {
        let running = tests.iter().map(|test| scope.spawn(test));
        for test in running.collect::<Vec<_>>() {
            if let Err(panic) = test.join() {
                std::panic::resume_unwind(panic);
            }
        }
    });
}

/// The whole time that atc may take, with what Windows needs to end it.
const LIMIT: Duration = Duration::from_millis(4500);

/// Without a session, atc ends as if nobody heard of the end: at once, and ended by Windows.
#[test]
fn a_closed_terminal_ends_atc_at_once_without_debugging() {
    let ends_at_once = |view, debugging, hears| {
        let end = Atc::start(view, debugging, hears).close();
        assert!(end.after < SOON, "{end:?}");
        assert_eq!((end.code, end.cleaned), (ENDED_BY_WINDOWS, false));
    };
    at_once(&[
        &|| ends_at_once(View::Blocked, Debugging::Nothing, true),
        &|| ends_at_once(View::Blocked, Debugging::Over, true),
        &|| ends_at_once(View::Home, Debugging::Over, true),
        // The handler was refused: as before this handler existed.
        &|| ends_at_once(View::Blocked, Debugging::Slow, false),
    ]);
}

/// atc is there until the session is cleaned up, whatever its screen does meanwhile, and no longer
/// than Windows lets it.
#[test]
fn a_closed_terminal_ends_atc_only_after_the_debugging() {
    let ends_after_it = |view, quits: bool| {
        let mut atc = Atc::start(view, Debugging::Slow, true);
        if quits {
            // From here on the session ends, so less is left of it.
            atc.quit();
        }
        let end = atc.close();
        assert!(end.cleaned, "{end:?}");
        assert!(quits || end.after >= CLEANUP, "{end:?}");
        assert!(end.after < CLEANUP + SOON, "{end:?}");
    };
    let is_left = |view| {
        let end = Atc::start(view, Debugging::Endless, true).close();
        assert!(!end.cleaned && end.returned.is_none(), "{end:?}");
        assert!((CLEANUP..LIMIT).contains(&end.after), "{end:?}");
        assert_eq!(end.code, ENDED_BY_WINDOWS);
    };
    at_once(&[
        &|| ends_after_it(View::Blocked, false),
        &|| ends_after_it(View::Home, false),
        &|| ends_after_it(View::Contest, false),
        &|| ends_after_it(View::Home, true),
        &|| ends_after_it(View::Contest, true),
        &|| is_left(View::Blocked),
        &|| is_left(View::Home),
    ]);
}

/// The screen can fail before atc hears of the end, or without its hearing of it at all. It then
/// ends the session itself, and atc returns only after that.
#[test]
fn a_screen_that_fails_first_waits_for_the_debugging() {
    let waits = |view, quits: bool| {
        let mut atc = Atc::start(view, Debugging::Slow, true);
        if quits {
            atc.quit();
        }
        let end = atc.end_after("detach");
        let returned = end.returned.as_deref().unwrap_or_default();
        assert!(returned.starts_with("cleaned: true, "), "{end:?}");
        assert!(quits || end.after >= CLEANUP, "{end:?}");
        assert_eq!(end.code, RETURNED);
    };
    at_once(&[
        &|| waits(View::Home, false),
        &|| waits(View::Contest, false),
        &|| waits(View::Home, true),
        &|| waits(View::Contest, true),
    ]);
}

/// What waits for the end of the session does not start after the end of the terminal.
#[test]
fn a_closed_terminal_starts_nothing_that_waited() {
    let end = Atc::start(View::Blocked, Debugging::Reserved, true).close();
    assert!(end.cleaned, "{end:?}");
    assert_eq!(
        end.then.as_deref(),
        Some("result abc400/A.2.py#1: the terminal of atc was closed")
    );
}

/// `Ctrl+C` and `Ctrl+Break` end atc as before, at once and without the session, whether the
/// debugger hears of the end of the terminal or not.
#[test]
fn ctrl_c_and_ctrl_break_end_atc_as_before() {
    let ends = |what: &str, hears| {
        let end = Atc::start(View::Blocked, Debugging::Slow, hears).end_after(what);
        assert!(end.after < SOON, "{end:?}");
        assert_eq!((end.code, end.cleaned), (ENDED_BY_WINDOWS, false));
    };
    at_once(&[
        &|| ends("ctrl-c", true),
        &|| ends("ctrl-c", false),
        &|| ends("ctrl-break", true),
        &|| ends("ctrl-break", false),
    ]);
}
