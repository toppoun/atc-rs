//! What the end of the terminal does to a session, whatever happens at the same time, with a list of
//! the test's own (`closing::Sessions`). The hosts are played by the tests, and there is no GDB. That
//! Windows tells it to a real atc, and what the screen does then, is tested with real terminals in
//! `commands::watch_tui`.

use super::*;
use crate::debugger::closing::Sessions;
use crate::debugger::owner::{Preparation, Unprepared, spawn_in};
use crate::debugger::types::{Phase, PrepareStep, StartRequest};
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
};

/// The editor is given so much time to carry out a Stop that a test which waits for it fails.
fn patient() -> Limits {
    Limits {
        stop: 4 * WAIT,
        disconnect: 4 * WAIT,
        ..limits()
    }
}

/// Starts a session on `sessions` that only prepares.
fn prepare_on(
    sessions: &'static Sessions,
    prepare: impl FnOnce(&StartRequest, &Preparation<'_>) -> Result<Prepared, Unprepared>
    + Send
    + 'static,
) -> io::Result<SessionHandle> {
    let request = tests_support::request();
    spawn_in(|end| sessions.enter(end), request, None, patient(), prepare)
}

fn cancelled() -> Unprepared {
    Unprepared::nothing(DebuggerError::Cancelled)
}

fn wait_for_the_cancellation(preparation: &Preparation<'_>) {
    until("the cancellation", || {
        preparation.is_cancelled().then_some(())
    });
}

/// Closes the terminal, and does `meanwhile` once no session can start any more. Returns whether the
/// sessions were over in time.
#[track_caller]
fn close_and(sessions: &'static Sessions, meanwhile: impl FnOnce()) -> bool {
    let closing = std::thread::spawn(|| sessions.close(WAIT));
    until("the list to be closed", || {
        sessions.is_closed().then_some(())
    });
    meanwhile();
    closing.join().unwrap()
}

#[track_caller]
fn assert_refuses(sessions: &'static Sessions) {
    let count = sessions.count();
    let refused = prepare_on(sessions, |_, _| panic!("a session started"));
    let error = refused.err().expect("a session started").to_string();
    assert_eq!(error, "the terminal of atc was closed");
    assert_eq!(sessions.count(), count);
}

/// Every event until the end, which comes once.
fn rest(handle: &SessionHandle) -> Vec<Event> {
    let mut events = Vec::new();
    until("the end", || {
        events.extend(handle.next_event(Duration::from_millis(10)));
        matches!(events.last(), Some(Event::Completed(_))).then_some(())
    });
    assert_eq!(handle.next_event(10 * POLL), None);
    events
}

fn count(events: &[Event], of: impl Fn(&Event) -> bool) -> usize {
    events.iter().filter(|event| of(event)).count()
}

#[track_caller]
fn assert_ended_once(events: &[Event]) {
    let forced = count(events, |event| matches!(event, Event::Forcing));
    assert!(forced <= 1, "{events:?}");
    let reclaimed = count(events, |event| matches!(event, Event::Reclaiming { .. }));
    assert_eq!(reclaimed, 1, "{events:?}");
    let Some(Event::Completed(completion)) = events.last() else {
        panic!("{events:?}");
    };
    assert_eq!(completion.reclaim, Reclaim::Reclaimed, "{events:?}");
}

impl Fixture {
    fn on(sessions: &'static Sessions) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("state");
        let enter = |end| sessions.enter(end);
        Self::entered(enter, temp, base, patient(), standard())
    }

    fn until_owner_lock_is_free(&self) {
        until("the lock of the owner to be released", || {
            self.owner_lock_is_free().then_some(())
        });
    }
}

impl Host {
    /// Once the lock of the owner is free, the host ends its adapter, as the real one does.
    fn end_without_owner(self, fixture: &Fixture) {
        fixture.until_owner_lock_is_free();
        let cause = StopCause::OwnerGone;
        self.end(fixture, AdapterEnd::Stopped { cause });
    }
}

/// Orders 1 and 2 of the plan: without a session there is nothing to wait for, and no session starts
/// from then on, also while an earlier one is still being cleaned up.
#[test]
fn no_session_starts_once_the_terminal_was_closed() {
    let sessions = Sessions::leaked();
    let started = Instant::now();
    assert!(sessions.close(WAIT));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_refuses(sessions);

    let sessions = Sessions::leaked();
    let (go_on, cleaning) = mpsc::channel::<()>();
    let earlier = prepare_on(sessions, move |_, preparation| {
        wait_for_the_cancellation(preparation);
        cleaning.recv_timeout(WAIT).unwrap();
        Err(cancelled())
    })
    .unwrap();
    assert!(close_and(sessions, || {
        assert_refuses(sessions);
        assert_eq!(sessions.count(), 1);
        go_on.send(()).unwrap();
    }));
    assert_eq!(sessions.count(), 0);
    assert_refuses(sessions);
    assert_eq!(rest(&earlier).len(), 2);
}

/// Order 3: a session that starts while the terminal closes is refused, or it is on the list and
/// ends. None runs without being on it.
///
/// The terminal closes a bit later after a refusal and a bit earlier after a start. So the two stay
/// close to each other and both outcomes happen, however fast the machine is. How often is only
/// printed, since nothing promises it.
#[test]
fn a_start_at_the_same_time_is_refused_or_ended() {
    const ROUNDS: usize = 300;
    const STEP: Duration = Duration::from_micros(5);

    let mut refused = 0;
    let mut later = Duration::ZERO;
    for _ in 0..ROUNDS {
        let sessions = Sessions::leaked();
        let both = Barrier::new(2);
        let ended = Arc::new(AtomicUsize::new(0));
        let ends = Arc::clone(&ended);
        let (in_time, handle) = std::thread::scope(|scope| {
            let closing = scope.spawn(|| {
                both.wait();
                // Too short to sleep.
                let start = Instant::now();
                while start.elapsed() < later {
                    std::hint::spin_loop();
                }
                sessions.close(WAIT)
            });
            both.wait();
            let handle = prepare_on(sessions, move |_, preparation| {
                wait_for_the_cancellation(preparation);
                ends.fetch_add(1, Ordering::SeqCst);
                Err(cancelled())
            });
            (closing.join().unwrap(), handle)
        });
        assert!(in_time);
        assert_eq!(sessions.count(), 0);
        // With the end of the terminal, not only with the handle.
        assert_eq!(ended.load(Ordering::SeqCst), usize::from(handle.is_ok()));
        if handle.is_err() {
            refused += 1;
            later += STEP;
        } else {
            later = later.saturating_sub(STEP);
        }
        assert_refuses(sessions);
    }
    let started = ROUNDS - refused;
    eprintln!("{refused} starts were refused, {started} sessions started and were ended");
}

/// The same without relying on luck: a session is on the list when its thread begins, and stays
/// there until it is cleaned up.
#[test]
fn a_session_is_listed_from_before_its_first_step_until_after_its_last_one() {
    let _quiet = quiet();
    let sessions = Sessions::leaked();
    let (to_test, at_test) = mpsc::channel();
    let handle = prepare_on(sessions, move |_, _| {
        to_test.send(sessions.count()).unwrap();
        Err(cancelled())
    })
    .unwrap();
    assert_eq!(at_test.recv_timeout(WAIT), Ok(1));
    rest(&handle);
    until("the end of the thread", || {
        (sessions.count() == 0).then_some(())
    });

    for _ in 0..5 {
        let fixture = Fixture::on(sessions);
        fixture.claim();
        let mut host = fixture.host(1);
        let program = fixture.run(&mut host, 1);
        fixture.handle.end_handle().force();
        fixture.until_owner_lock_is_free();
        assert_eq!(sessions.count(), 1);
        host.vanish();
        until("the end of the session", || {
            (sessions.count() == 0).then_some(())
        });
        // Not a moment later.
        assert!(program.has_ended());
        fixture.assert_everything_is_removed();
        assert_ended_once(&rest(&fixture.handle));
    }
}

/// Orders 4 and 10: wherever the preparation is, it is cancelled, and what it made is removed. What
/// it can no longer cancel, because the request is published, the owner ends at once.
#[test]
fn a_closed_terminal_cancels_the_preparation_wherever_it_is() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum At {
        TheStore,
        AnEarlierSession,
        TheBuild,
        TheLastLook,
        ThePublication,
    }
    let _quiet = quiet();
    for at in [
        At::TheStore,
        At::AnEarlierSession,
        At::TheBuild,
        At::TheLastLook,
        At::ThePublication,
    ] {
        let sessions = Sessions::leaked();
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("state");
        let contest = temp.path().join("contest");
        let held = (at == At::TheStore).then(|| {
            FileLock::wait(&store(&base).root.file(Store::LOCK), WAIT, &|| false).unwrap()
        });
        // One whose atc still cleans up.
        let earlier = (at == At::AnEarlierSession).then(|| {
            let (_, _, mut locks) = create(&store(&base), &standard()).unwrap();
            locks.owner = None;
            locks
        });
        let (to_test, at_test) = mpsc::channel();
        let (go_on, at_session) = mpsc::channel::<()>();
        let state = base.clone();
        let handle = prepare_on(sessions, move |_, preparation| {
            let is_cancelled = || preparation.is_cancelled();
            let store = store(&state);
            let mut notes = Vec::new();
            let mut notify = |note: &str| {
                notes.push(note.to_owned());
                to_test.send(()).unwrap();
            };
            if at == At::TheStore {
                notify("the lock is held");
            }
            let limit = 4 * WAIT;
            let (id, directory, locks) =
                begin(&store, &standard(), limit, &is_cancelled, &mut notify)
                    .map_err(Unprepared::nothing)?;
            let unpublished = |directory, locks| {
                let error = DebuggerError::Cancelled;
                crate::debugger::owner::unpublished(error, &store, directory, locks)
            };
            to_test.send(()).unwrap();
            if at == At::TheBuild {
                // As the compiler is ended.
                wait_for_the_cancellation(preparation);
                return Err(unpublished(directory, locks));
            }
            if at == At::TheLastLook {
                at_session.recv_timeout(WAIT).unwrap();
            }
            if is_cancelled() {
                return Err(unpublished(directory, locks));
            }
            if at == At::ThePublication {
                to_test.send(()).unwrap();
                at_session.recv_timeout(WAIT).unwrap();
            }
            prepare_files(&store, &id, &directory, &contest);
            Ok(Prepared {
                launch: Launch {
                    adapter: AdapterKind::Gdb,
                    files: HeldFiles::open(&directory).unwrap(),
                },
                windows: State::new(&directory).unwrap(),
                store,
                id,
                directory,
                locks,
                case: tests_support::case(),
            })
        })
        .unwrap();
        let steps = if at == At::ThePublication { 2 } else { 1 };
        for _ in 0..steps {
            at_test.recv_timeout(WAIT).unwrap();
        }
        assert!(
            close_and(sessions, || {
                assert_refuses(sessions);
                let _ = go_on.send(());
            }),
            "{at:?}"
        );
        assert_refuses(sessions);
        let events = rest(&handle);
        if at == At::ThePublication {
            assert!(events.contains(&Event::Published), "{events:?}");
            assert_ended_once(&events);
        } else {
            let expected = Completion {
                reason: EndReason::NotPrepared(DebuggerError::Cancelled),
                kind: EndKind::EndedByCaller,
                reclaim: Reclaim::NotStarted { files: None },
            };
            assert_eq!(events.last(), Some(&Event::Completed(expected)), "{at:?}");
            assert!(!events.contains(&Event::Published), "{events:?}");
        }
        drop(held);
        let left = usize::from(earlier.is_some());
        let store = store(&base);
        assert_eq!(store.sessions.names().unwrap().len(), left, "{at:?}");
        assert!(store.partial.names().unwrap().is_empty(), "{at:?}");
        assert!(store.requests.names().unwrap().is_empty(), "{at:?}");
    }
}

/// Orders 5 to 8, 11, and 18: whatever the session does when the terminal closes, it is ended once,
/// without waiting for an editor that does not answer, and what comes later changes nothing.
#[test]
fn a_closed_terminal_ends_a_session_once_whatever_it_does() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Doing {
        WaitingForAnEditor,
        WaitingForAHost,
        Running,
        /// The program ended, and the debugger did not.
        Exited,
        /// `q` or Esc: the editor was asked.
        Ending,
        /// A second `q`.
        Forced,
        /// A Stop in the editor.
        Stopping,
        /// By itself, or because the adapter failed.
        Finishing,
        /// VS Code or the host is gone.
        Lost,
    }
    let _quiet = quiet();
    for doing in [
        Doing::WaitingForAnEditor,
        Doing::WaitingForAHost,
        Doing::Running,
        Doing::Exited,
        Doing::Ending,
        Doing::Forced,
        Doing::Stopping,
        Doing::Finishing,
        Doing::Lost,
    ] {
        for asked_later in [false, true] {
            let sessions = Sessions::leaked();
            let mut fixture = Fixture::on(sessions);
            if doing != Doing::WaitingForAnEditor {
                fixture.claim();
            }
            let end = fixture.handle.end_handle();
            let mut run = None;
            if !matches!(doing, Doing::WaitingForAnEditor | Doing::WaitingForAHost) {
                let mut host = fixture.host(1);
                let program = fixture.run(&mut host, 1);
                run = Some((Some(host), program));
            }
            let zero = EditorEvent::Exited {
                restarts: 0,
                exit_code: 0,
            };
            match doing {
                Doing::Exited => fixture.certain_notice(1, zero),
                Doing::Ending => {
                    end.end();
                    until("the request to stop", || {
                        fixture.files().root.contains(STOP).unwrap().then_some(())
                    });
                }
                Doing::Forced => {
                    end.force();
                    fixture.until_owner_lock_is_free();
                }
                Doing::Stopping => fixture.certain_notice(1, EditorEvent::Disconnecting),
                Doing::Finishing => {
                    fixture.certain_notice(1, zero);
                    let host = run.as_mut().unwrap().0.take().unwrap();
                    host.end(&fixture, AdapterEnd::Exited { code: 0 });
                }
                Doing::Lost => run.as_mut().unwrap().0.take().unwrap().vanish(),
                _ => {}
            }
            assert!(
                close_and(sessions, || {
                    assert_refuses(sessions);
                    if asked_later {
                        end.end();
                        end.force();
                    }
                    if let Some(host) = run.as_mut().and_then(|(host, _)| host.take()) {
                        host.end_without_owner(&fixture);
                    }
                }),
                "{doing:?}"
            );
            if asked_later {
                end.end();
                end.force();
            }
            // Before the handle takes anything.
            fixture.assert_everything_is_removed();
            assert!(run.is_none_or(|(_, program)| program.has_ended()));
            assert_ended_once(&rest(&fixture.handle));
            assert_eq!(sessions.count(), 0);
            assert_refuses(sessions);
        }
    }
}

/// Orders 12 and 13: a Restart in the editor goes on nowhere, neither one that is under way nor one
/// that is asked for later, and neither does a later Stop.
#[test]
fn a_closed_terminal_stops_every_restart() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum When {
        /// The host before is still there.
        Ending,
        /// The next one is not there yet.
        Between,
        /// The next one waits for the end of the one before.
        Waiting,
        /// The next run goes on.
        Replaced,
        /// Asked for only once the terminal was closed.
        Later,
        /// The same for a Stop.
        StoppedLater,
    }
    let _quiet = quiet();
    for when in [
        When::Ending,
        When::Between,
        When::Waiting,
        When::Replaced,
        When::Later,
        When::StoppedLater,
    ] {
        let sessions = Sessions::leaked();
        let mut fixture = Fixture::on(sessions);
        fixture.claim();
        let mut first = fixture.host(1);
        let program = fixture.run(&mut first, 1);
        let restart = EditorEvent::RestartRequested { restarts: 0 };
        let (mut first, mut second, mut next) = (Some(first), None, None);
        if !matches!(when, When::Later | When::StoppedLater) {
            fixture.certain_notice(1, restart.clone());
        }
        if matches!(when, When::Between | When::Replaced) {
            let first = first.take().unwrap();
            first.end(&fixture, AdapterEnd::Exited { code: 0 });
        }
        if matches!(when, When::Waiting | When::Replaced) {
            let mut host = fixture.host(2);
            if when == When::Waiting {
                fixture.request(&host, 2);
                std::thread::sleep(5 * POLL);
            } else {
                next = Some(fixture.run(&mut host, 2));
            }
            second = Some(host);
        }
        assert!(
            close_and(sessions, || {
                assert_refuses(sessions);
                if when == When::Later {
                    // The host before keeps the files there meanwhile.
                    fixture.notice(1, restart.clone());
                    let host = fixture.host(2);
                    fixture.request(&host, 2);
                    second = Some(host);
                }
                if when == When::StoppedLater {
                    fixture.notice(1, EditorEvent::Disconnecting);
                }
                fixture.until_owner_lock_is_free();
                if let Some(first) = first.take() {
                    first.end_without_owner(&fixture);
                }
                if let Some(second) = second.take() {
                    if when != When::Replaced {
                        let files = fixture.files().generations;
                        let answer = files.read::<Ready>(&numbered(2, "ready")).unwrap();
                        let answer = answer.map(|ready| ready.answer);
                        assert!(
                            !matches!(answer, Some(ReadyAnswer::Launch { .. })),
                            "{when:?}: {answer:?}"
                        );
                    }
                    second.end_without_owner(&fixture);
                }
            }),
            "{when:?}"
        );
        fixture.assert_everything_is_removed();
        assert!(program.has_ended());
        assert!(next.is_none_or(|next| next.has_ended()));
        let events = rest(&fixture.handle);
        assert_ended_once(&events);
        let launches = count(&events, |event| matches!(event, Event::Launching { .. }));
        assert_eq!(
            launches,
            if when == When::Replaced { 2 } else { 1 },
            "{when:?}"
        );
        // A host that comes only now finds nothing to start.
        let late = start_host(&fixture.base, &fixture.work, &fixture.id);
        let answer = late.expect_error("host ended: ");
        assert!(answer.starts_with("error"), "{answer}");
        fixture.assert_everything_is_removed();
    }
}

/// Orders 14 and 16: a session that does not end is waited for until the one deadline, which a
/// second notice does not move. Nobody takes it for one that has ended.
#[test]
fn a_session_that_does_not_end_is_left_at_the_deadline_of_the_first_notice() {
    const LIMIT: Duration = Duration::from_millis(1500);
    const SECOND: Duration = Duration::from_millis(1000);
    const LATE: Duration = Duration::from_millis(400);

    let _quiet = quiet();
    let sessions = Sessions::leaked();
    let fixture = Fixture::on(sessions);
    fixture.claim();
    let mut host = fixture.host(1);
    let program = fixture.run(&mut host, 1);
    let start = Instant::now();
    let second = std::thread::spawn(move || {
        std::thread::sleep(SECOND);
        (sessions.close(LIMIT), start.elapsed())
    });
    let first = (sessions.close(LIMIT), start.elapsed());
    for (over, took) in [first, second.join().unwrap()] {
        assert!(!over);
        assert!((LIMIT..LIMIT + LATE).contains(&took), "{took:?}");
    }
    // One that comes after the deadline does not wait at all.
    let start = Instant::now();
    assert!(!sessions.close(LIMIT));
    assert!(start.elapsed() < LATE);

    // The host is still there, so nothing says that the session is over.
    let files = fixture.files();
    assert!(!files.root.contains("reclaimed.json").unwrap());
    drop(files);
    let later = |limit| begin(&fixture.store(), &standard(), limit, &|| false, &mut |_| {});
    let busy = later(Duration::ZERO).unwrap_err();
    assert!(matches!(busy, DebuggerError::Busy(_)), "{busy:?}");
    fixture.assert_kept();
    // The session itself goes on as after any forced end.
    host.end_without_owner(&fixture);
    assert_ended_once(&rest(&fixture.handle));
    assert!(program.has_ended());
    assert!(sessions.close(LIMIT));
    assert!(later(Duration::ZERO).is_ok());
}

/// Order 15: a session whose thread ends without cleaning up is not waited for, and says that nobody
/// knows what is left of it.
#[test]
fn a_session_whose_thread_panics_is_not_waited_for() {
    for closed_first in [false, true] {
        let sessions = Sessions::leaked();
        let handle = prepare_on(sessions, move |_, preparation| {
            if closed_first {
                wait_for_the_cancellation(preparation);
            }
            panic!("expected by a test");
        })
        .unwrap();
        if !closed_first {
            until("the end of the thread", || {
                (sessions.count() == 0).then_some(())
            });
        }
        assert!(sessions.close(WAIT));
        let events = rest(&handle);
        let Some(Event::Completed(completion)) = events.last() else {
            panic!("{events:?}");
        };
        assert!(
            matches!(completion.reclaim, Reclaim::Unconfirmed { .. }),
            "{completion:?}"
        );
    }
}

/// The wait for the lock of the list is part of the one deadline. Who does not get it does not say
/// that anything is over, and the next notice still ends what is there.
#[test]
fn a_lock_that_somebody_keeps_does_not_move_the_deadline() {
    const LIMIT: Duration = Duration::from_millis(1500);
    const LATE: Duration = Duration::from_millis(400);

    // `None`: the lock is kept until long after the deadline.
    for kept in [None, Some(Duration::from_millis(900))] {
        let sessions = Sessions::leaked();
        let (go_on, at_session) = mpsc::channel::<()>();
        let handle = prepare_on(sessions, move |_, _| {
            at_session.recv_timeout(2 * WAIT).unwrap();
            Err(cancelled())
        })
        .unwrap();
        let (locked, is_locked) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let held = sessions.held();
            locked.send(()).unwrap();
            let _ = released.recv_timeout(kept.unwrap_or(WAIT));
            drop(held);
        });
        is_locked.recv().unwrap();
        let start = Instant::now();
        assert!(!sessions.close(LIMIT));
        let took = start.elapsed();
        assert!((LIMIT..LIMIT + LATE).contains(&took), "{kept:?}: {took:?}");
        let _ = release.send(());
        holder.join().unwrap();
        // With the lock, the session was asked and no other one starts.
        assert_eq!(sessions.is_closed(), kept.is_some());
        let start = Instant::now();
        assert!(!sessions.close(LIMIT));
        assert!(start.elapsed() < LATE);
        assert_refuses(sessions);
        go_on.send(()).unwrap();
        until("the end of the thread", || {
            (sessions.count() == 0).then_some(())
        });
        assert!(sessions.close(LIMIT));
        rest(&handle);
    }
}

/// `Ctrl+C` and `Ctrl+Break` are left to whoever handled them before, at once and without a trace.
/// The other notices are passed on as well, after the sessions.
#[test]
fn only_the_end_of_the_terminal_ends_a_session_and_every_notice_is_passed_on() {
    for event in [CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT] {
        let sessions = Sessions::leaked();
        let handle = prepare_on(sessions, |_, preparation| {
            wait_for_the_cancellation(preparation);
            Err(cancelled())
        })
        .unwrap();
        // Also while somebody has the lock: they do not even look at the list.
        let held = sessions.held();
        for other in [CTRL_C_EVENT, CTRL_BREAK_EVENT, 77] {
            let start = Instant::now();
            assert_eq!(sessions.hear(other, WAIT), 0);
            assert!(start.elapsed() < Duration::from_secs(1));
        }
        drop(held);
        assert_eq!((sessions.count(), sessions.is_closed()), (1, false));
        std::thread::sleep(5 * POLL);
        assert_eq!(
            handle.snapshot().phase,
            Phase::Preparing(PrepareStep::Checking)
        );
        assert_eq!(sessions.hear(event, WAIT), 0);
        assert_eq!((sessions.count(), sessions.is_closed()), (0, true));
        rest(&handle);
    }
}
