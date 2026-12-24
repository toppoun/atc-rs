//! atc ends, and waits until nothing that was debugged is left. Another `q` forces the end.

use std::cell::RefCell;
use std::io;
use std::thread;
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

use super::debug_hub::DebugHub;
use super::debug_view;
use super::home::HomeTerminal;
use super::terminal::{KeyCode, KeyEventKind, TerminalEvent};

/// A `q` forces the end only this long after the one before it. A held key is reported as one that is
/// pressed again and again, and this is longer than nearly all delays before that starts (known limit
/// in section 5 of INVARIANTS.md).
const FORCE_GAP: Duration = Duration::from_millis(1200);

/// Most sessions are over before this. Until then the screen stays as it is.
const SHOWN_AFTER: Duration = Duration::from_millis(300);

const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// What the wait depends on.
#[derive(Debug, Clone, Copy)]
struct ExitWait {
    since: Instant,
    /// The first one is what ends atc, so it counts as pressed when the wait began.
    last_quit: Instant,
    forced: bool,
}

impl ExitWait {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            last_quit: now,
            forced: false,
        }
    }

    /// `q` was pressed, or is reported as held down (`repeats`). Returns whether the end has to be
    /// forced for it. One that was ignored counts for the next one.
    fn quit(&mut self, repeats: bool, now: Instant) -> bool {
        let last = std::mem::replace(&mut self.last_quit, now);
        !repeats && now.saturating_duration_since(last) >= FORCE_GAP && self.force()
    }

    /// Returns whether it was not forced yet.
    fn force(&mut self) -> bool {
        !std::mem::replace(&mut self.forced, true)
    }

    fn is_shown(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) >= SHOWN_AFTER
    }
}

/// Waits until the session is over whose end was asked for with [`DebugHub::request_exit`]. Nothing
/// that goes wrong with the terminal ends the wait: a program that goes on must not outlive atc.
pub(crate) fn wait_for_the_end(
    hub: &RefCell<DebugHub>,
    terminal: &mut impl HomeTerminal,
    mut clock: impl FnMut() -> Instant,
) {
    let mut wait = ExitWait::new(clock());
    let mut readable = true;
    let mut drawn = None;
    while hub.borrow().is_active() {
        let force = if readable {
            match next_input(terminal) {
                Ok(Some(TerminalEvent::Resize(_))) => {
                    terminal.note_home_resize();
                    drawn = None;
                    false
                }
                Ok(Some(TerminalEvent::Key(key)))
                    if key.code == KeyCode::Char('q') && key.kind != KeyEventKind::Release =>
                {
                    wait.quit(key.kind == KeyEventKind::Repeat, clock())
                }
                Ok(_) => false,
                // Nobody can ask for it any more.
                Err(_) => {
                    readable = false;
                    wait.force()
                }
            }
        } else {
            thread::sleep(POLL_INTERVAL);
            false
        };
        if force {
            hub.borrow_mut().force_end();
        }
        let now = clock();
        hub.borrow_mut().poll(now);
        let name = hub.borrow().ending().map(debug_view::short_name);
        let screen = (name, wait.forced);
        if let (Some(name), forced) = &screen
            && wait.is_shown(now)
            && drawn.as_ref() != Some(&screen)
        {
            // Without it the user still sees the view that was left.
            let _ = terminal
                .draw_home(&mut |frame| render(frame, name, *forced))
                .and_then(|()| terminal.finish_home_redraw());
            drawn = Some(screen);
        }
    }
}

fn next_input(terminal: &mut impl HomeTerminal) -> io::Result<Option<TerminalEvent>> {
    Ok(if terminal.poll_home(POLL_INTERVAL)? {
        Some(terminal.read_home()?)
    } else {
        None
    })
}

fn render(frame: &mut Frame<'_>, name: &str, forced: bool) {
    let lines = if forced {
        vec![
            Line::raw(" Ending debugging now. atc exits when nothing is left running."),
            Line::raw(format!(" {name}   Stopping (forced)")),
        ]
    } else {
        vec![
            Line::raw(" Waiting for debugging to end before atc exits..."),
            Line::raw(format!(" {name}   Stopping")),
            Line::default(),
            Line::raw(" q  Force the end"),
        ]
    };
    let text = Paragraph::new(lines).wrap(Wrap { trim: false });
    frame.render_widget(text, frame.area());
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use super::*;
    use crate::debugger::{EndKind, Event};
    use crate::tui::debug_hub::stand_in::{self, StandIn, StandInSession};
    use crate::tui::message::RunGeneration;
    use crate::tui::terminal::{TerminalSize, test_key_press};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// What the terminal answers when the wait asks for an input.
    enum Input {
        Nothing,
        Key(char),
        Repeat,
        Resize,
        Gone,
    }

    /// Every input comes at its time, in milliseconds after the wait began. Then the session is over.
    struct Script {
        start: Instant,
        now: Rc<Cell<Instant>>,
        session: Rc<StandInSession>,
        inputs: VecDeque<(u64, Input)>,
        event: Option<TerminalEvent>,
        /// Before each input: the forced ends so far and the drawings so far.
        seen: Vec<(usize, usize)>,
        frames: Vec<String>,
        size: (u16, u16),
        cannot_draw: bool,
    }

    impl HomeTerminal for Script {
        fn draw_home(&mut self, render: &mut dyn FnMut(&mut Frame<'_>)) -> io::Result<()> {
            let (width, height) = self.size;
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| render(frame)).unwrap();
            let buffer = terminal.backend().buffer();
            let lines = (0..height).map(|y| {
                let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
                line.trim_end().to_owned() + "\n"
            });
            self.frames.push(lines.collect());
            if self.cannot_draw {
                return Err(io::Error::other("no screen"));
            }
            Ok(())
        }

        fn finish_home_redraw(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn note_home_resize(&mut self) {
            self.size = (24, 8);
        }

        fn poll_home(&mut self, _: Duration) -> io::Result<bool> {
            let Some((at, input)) = self.inputs.pop_front() else {
                self.session.complete(EndKind::EndedByCaller);
                return Ok(false);
            };
            self.now.set(self.start + Duration::from_millis(at));
            self.seen
                .push((self.session.forces.get(), self.frames.len()));
            self.event = match input {
                Input::Nothing => None,
                Input::Key(key) => Some(test_key_press(key)),
                Input::Repeat => {
                    let mut event = test_key_press('q');
                    if let TerminalEvent::Key(key) = &mut event {
                        key.kind = KeyEventKind::Repeat;
                    }
                    Some(event)
                }
                Input::Resize => Some(TerminalEvent::Resize(TerminalSize {
                    columns: 24,
                    rows: 8,
                })),
                Input::Gone => {
                    // More than one poll takes. Nothing else is read any more.
                    for _ in 0..100 {
                        self.session.add(Event::Note(String::new()));
                    }
                    self.session.complete(EndKind::EndedByCaller);
                    return Err(io::Error::other("the terminal is gone"));
                }
            };
            Ok(self.event.is_some())
        }

        fn read_home(&mut self) -> io::Result<TerminalEvent> {
            Ok(self.event.take().unwrap())
        }
    }

    /// Runs the wait for the end of `D #2`, and returns the script after it.
    #[track_caller]
    fn wait(inputs: impl IntoIterator<Item = (u64, Input)>, cannot_draw: bool) -> Script {
        let (world, mut hub) = StandIn::new();
        let generation = RunGeneration::new("abc400");
        hub.generations().registered(generation.scope());
        let start = Instant::now();
        let target = stand_in::target(generation.scope(), "D", "D.cpp", 2);
        hub.start(target).unwrap();
        hub.poll(start);
        hub.request_exit();
        let session = world.last();
        let now = Rc::new(Cell::new(start));
        let mut script = Script {
            start,
            now: Rc::clone(&now),
            session: Rc::clone(&session),
            inputs: inputs.into_iter().collect(),
            event: None,
            seen: Vec::new(),
            frames: Vec::new(),
            size: (66, 5),
            cannot_draw,
        };
        let hub = RefCell::new(hub);
        wait_for_the_end(&hub, &mut script, || now.get());
        assert!(!hub.borrow().is_active());
        assert!(script.inputs.is_empty());
        assert_eq!(session.ends.get(), 1);
        assert_eq!(session.pending(), 0);
        world.finish();
        script
    }

    /// The forced ends that were asked for before each input, and in the end.
    #[track_caller]
    fn forces(inputs: impl IntoIterator<Item = (u64, Input)>) -> Vec<usize> {
        let script = wait(inputs, false);
        (script.seen.iter().map(|(forces, _)| *forces))
            .chain([script.session.forces.get()])
            .collect()
    }

    #[test]
    fn only_a_quit_long_enough_after_the_one_before_forces_the_end_once() {
        use Input::{Key, Repeat};
        // The one that ended the view was the first.
        assert_eq!(forces([(1199, Key('q'))]), [0, 0]);
        assert_eq!(forces([(1200, Key('q'))]), [0, 1]);
        // An ignored one counts, and other keys change nothing.
        assert_eq!(
            forces([
                (100, Key('q')),
                (1250, Key('q')),
                (1300, Key('j')),
                (2449, Key('q')),
                (3649, Key('q')),
                (4900, Key('q')),
            ]),
            [0, 0, 0, 0, 0, 1, 1]
        );
        // Held down, however it is reported and however long: the repetition starts after 1.1 s.
        let held = |repeat: bool| {
            (0..200).map(move |count| {
                let input = if repeat { Repeat } else { Key('q') };
                (1100 + 33 * count, input)
            })
        };
        for repeat in [true, false] {
            assert!(forces(held(repeat)).iter().all(|forces| *forces == 0));
        }
        assert_eq!(forces([(5000, Repeat), (6100, Key('q'))]), [0, 0, 0]);
        // The known limit: if it starts only after 1.2 s, holding the key forces the end.
        assert_eq!(forces([(1300, Key('q')), (1333, Key('q'))]), [0, 1, 1]);
    }

    #[test]
    fn a_short_wait_shows_nothing_and_a_long_one_what_it_waits_for() {
        use Input::{Key, Nothing, Resize};
        assert!(
            wait([(0, Nothing), (299, Nothing)], false)
                .frames
                .is_empty()
        );

        let script = wait(
            [
                (0, Nothing),
                (300, Nothing),
                (400, Nothing),
                (500, Key('q')),
                (1700, Key('q')),
                (1800, Nothing),
            ],
            false,
        );
        // Drawn once for each state.
        let drawn: Vec<_> = script.seen.iter().map(|(_, frames)| *frames).collect();
        assert_eq!(drawn, [0, 0, 1, 1, 1, 2]);
        assert_eq!(
            script.frames,
            [
                " Waiting for debugging to end before atc exits...\n D #2   Stopping\n\n \
                 q  Force the end\n\n",
                " Ending debugging now. atc exits when nothing is left running.\n D #2   Stopping \
                 (forced)\n\n\n\n",
            ]
        );

        // The size changed. On a narrow terminal nothing is cut.
        let script = wait([(10, Resize), (400, Nothing), (500, Resize)], false);
        assert_eq!(script.frames.len(), 2);
        for part in [
            "Waiting for",
            "exits...",
            "D #2   Stopping",
            "q  Force the end",
        ] {
            assert!(script.frames[1].contains(part), "{}", script.frames[1]);
        }
    }

    #[test]
    fn no_failure_of_the_terminal_ends_the_wait() {
        use Input::{Gone, Key, Nothing};
        // It cannot be drawn. The key still works, and it is not tried again and again.
        let script = wait([(300, Nothing), (320, Nothing), (1300, Key('q'))], true);
        assert_eq!(script.session.forces.get(), 1);
        assert_eq!(script.frames.len(), 2);
        // It cannot be read: the end is forced at once, unless it is already.
        for inputs in [vec![(5, Gone)], vec![(1300, Key('q')), (1310, Gone)]] {
            assert_eq!(wait(inputs, false).session.forces.get(), 1);
        }
    }
}
