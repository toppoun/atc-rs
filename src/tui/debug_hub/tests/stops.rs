//! What the user stopped in the editor: the view is free at once, and what is left goes on.

use super::runs::Runs;
use super::*;

const FIRST: ExecutionGeneration = ExecutionGeneration(1);
const SECOND: ExecutionGeneration = ExecutionGeneration(2);

impl Bench {
    /// The program of A runs.
    fn started() -> Self {
        let mut bench = Self::running();
        bench.last().publish("1");
        for event in [
            Event::Claimed,
            Event::Launching { generation: FIRST },
            Event::Started {
                generation: FIRST,
                pid: 1,
            },
        ] {
            bench.last().add(event);
        }
        bench.poll();
        assert_eq!(bench.state(), "running A.cpp#1");
        bench
    }

    /// The user stopped it in the editor.
    fn stopped() -> Self {
        let mut bench = Self::started();
        bench.last().add(Event::StoppedInEditor);
        bench.poll();
        assert_eq!(bench.state(), "stopped A.cpp#1");
        bench
    }

    fn asked(&self, index: usize) -> (usize, usize) {
        let session = self.world.session(index);
        (session.ends.get(), session.forces.get())
    }
}

/// Whatever is found out afterwards leaves no result, and the hold ends with the session.
#[test]
fn a_stop_in_the_editor_frees_the_view_before_the_session_is_over() {
    for kind in [
        EndKind::StoppedInEditor,
        EndKind::Finished,
        EndKind::RuntimeError { exit_code: 3 },
        EndKind::Unidentified,
    ] {
        let mut bench = Bench::stopped();
        assert!(bench.hub.target().is_none());
        assert_eq!(
            (bench.hub.ending()).map(|target| target.source().file_name()),
            Some("A.cpp")
        );
        // Nothing depends on its source any more.
        bench.finds("A", Found::Changed);
        bench.saved("A");
        bench.settle();
        assert_eq!(bench.state(), "stopped A.cpp#1");
        for event in [
            Event::StoppedInEditor,
            Event::Stopped { generation: FIRST },
            Event::Expired { generation: FIRST },
        ] {
            bench.last().add(event);
        }
        bench.last().reclaim();
        bench.poll();
        assert_eq!(bench.state(), "stopped A.cpp#1");
        assert_eq!(bench.held(), Some("abc123/A.cpp".into()));
        assert_eq!(bench.asked(0), (0, 0), "it ends by itself");
        bench.last().complete(kind);
        bench.poll();
        assert_eq!(bench.state(), "nothing");
        assert_eq!(bench.held(), None);
    }

    // What may be left of it is told like for every other end.
    let mut bench = Bench::stopped();
    let reclaim = unconfirmed(Some("left"));
    (bench.last()).complete_with(EndKind::StoppedInEditor, reclaim);
    bench.poll();
    assert_eq!(bench.state(), "nothing");
    assert!(bench.hub.has_warnings());
}

/// The user can still restart it in the editor, so whatever needs the end asks for it, once.
#[test]
fn what_needs_the_end_of_a_stopped_session_asks_for_it_once() {
    type Need = (&'static str, fn(&mut Bench), &'static str, &'static str);
    let needs: [Need; 9] = [
        (
            "the same target",
            |bench| bench.start("A1"),
            "ending A.cpp#1 then A.cpp#1",
            "running A.cpp#1",
        ),
        (
            "another one",
            |bench| bench.start("B1"),
            "ending A.cpp#1 then B.cpp#1",
            "running B.cpp#1",
        ),
        (
            "anew",
            |bench| {
                let target = bench.target("A1");
                bench.hub.restart(target, bench.now).unwrap();
            },
            "ending A.cpp#1 then A.cpp#1",
            "running A.cpp#1",
        ),
        (
            "dismissed",
            |bench| bench.hub.dismiss(),
            "ending A.cpp#1",
            "nothing",
        ),
        (
            "Home",
            |bench| bench.hub.leave_all(),
            "ending A.cpp#1",
            "nothing",
        ),
        (
            "a Refresh",
            |bench| bench.hub.leave_contest(CONTEST),
            "ending A.cpp#1",
            "nothing",
        ),
        (
            "the end of atc",
            |bench| bench.hub.request_exit(),
            "ending A.cpp#1",
            "nothing",
        ),
        (
            "an ended generation",
            |bench| bench.hub.holds.retired(bench.contest.scope()),
            "ending A.cpp#1",
            "nothing",
        ),
        (
            "nothing of it",
            |bench| {
                bench.hub.leave_contest(OTHER);
                bench.hub.holds.retired(bench.other.scope());
            },
            "stopped A.cpp#1",
            "nothing",
        ),
    ];
    for (name, need, state, after) in needs {
        for reclaims in [false, true] {
            let mut bench = Bench::stopped();
            if reclaims {
                bench.last().reclaim();
                bench.poll();
            }
            let session = bench.last();
            for _ in 0..2 {
                need(&mut bench);
                bench.poll();
                bench.settle();
                assert_eq!(bench.state(), state, "{name}");
            }
            let asks = usize::from(state != "stopped A.cpp#1");
            assert_eq!(bench.asked(0), (asks, 0), "{name}");
            // It was restarted before that arrived. atc still wants the end.
            if !reclaims && asks == 1 {
                session.add(Event::Launching { generation: SECOND });
                bench.poll();
                assert_eq!(bench.state(), state, "{name}");
                for _ in 0..2 {
                    bench.hub.force_end();
                }
                assert_eq!(bench.asked(0), (1, 1), "{name}");
            }
            session.complete(EndKind::Finished);
            bench.poll();
            assert_eq!(bench.state(), after, "{name}");
        }
    }
}

#[test]
fn a_restart_in_the_editor_after_a_stop_is_debugged_again() {
    for kind in [EndKind::Finished, EndKind::StoppedInEditor] {
        let mut bench = Bench::stopped();
        bench.last().add(Event::Expired { generation: FIRST });
        bench.poll();
        assert_eq!(bench.state(), "stopped A.cpp#1");
        bench.last().add(Event::Launching { generation: SECOND });
        bench.poll();
        assert_eq!(bench.state(), "running A.cpp#1");
        let run = |hub: &DebugHub| hub.current().unwrap().followed.unwrap().run().unwrap();
        assert_eq!(run(&bench.hub).generation, SECOND);
        // It is what it was: compared with the source of its program, and ended when asked.
        bench.start("A1");
        bench.settle();
        assert_eq!(bench.state(), "running A.cpp#1");
        if kind == EndKind::StoppedInEditor {
            bench.last().add(Event::StoppedInEditor);
            bench.poll();
            assert_eq!(bench.state(), "stopped A.cpp#1");
        }
        assert_eq!(bench.asked(0), (0, 0));
        bench.last().complete(kind);
        bench.poll();
        let left = if kind == EndKind::Finished {
            "result A.cpp#1: Finished"
        } else {
            "nothing"
        };
        assert_eq!(bench.state(), left);
    }
}

/// The user asked for the same target again, and stopped it in the editor before that was decided.
#[test]
fn a_stop_during_a_second_request_makes_it_the_next_one() {
    for found in Found::ALL {
        let mut bench = Bench::started();
        bench.finds("A", found);
        bench.start("A1");
        assert_eq!(bench.state(), "running A.cpp#1");
        bench.last().add(Event::StoppedInEditor);
        bench.poll();
        assert_eq!(bench.state(), "ending A.cpp#1 then A.cpp#1");
        bench.settle();
        assert_eq!(bench.asked(0), (1, 0));
        bench.completed(0);
        bench.settle();
        assert_eq!(bench.world.started(), 2, "{found:?}");
    }

    // A look because of a save is no request.
    let mut bench = Bench::started();
    bench.saved("A");
    bench.poll();
    bench.last().add(Event::StoppedInEditor);
    bench.settle();
    assert_eq!(bench.state(), "stopped A.cpp#1");
}

#[test]
fn a_stop_in_the_editor_after_atc_wanted_the_end_changes_nothing() {
    for column in [Bench::ending as fn() -> Bench, || {
        let mut bench = Bench::started();
        bench.hub.holds.retired(bench.contest.scope());
        bench.poll();
        bench
    }] {
        let mut bench = column();
        let state = bench.state();
        let session = bench.world.session(0);
        session.add(Event::StoppedInEditor);
        bench.poll();
        assert_eq!(bench.state(), state);
        assert_eq!(bench.asked(0), (1, 0));
        bench.completed(0);
        let after = if state.contains("then") {
            "running B.cpp#1"
        } else {
            "result A.cpp#1: generation ended"
        };
        assert_eq!(bench.state(), after);
    }
}

/// The view is back before the session is over, but a test still waits for that, and runs once.
#[test]
fn a_test_after_a_stop_in_the_editor_runs_once_when_the_session_is_over() {
    for asked_twice in [false, true] {
        let mut bench = Runs::running();
        bench.world.last().publish("1");
        bench.world.last().add(Event::StoppedInEditor);
        bench.poll();
        bench.assert_state("stopped A.cpp#1");
        let mut request = bench.noticed("A");
        if asked_twice {
            request = bench.noticed("A");
        }
        bench.settle();
        bench.world.last().reclaim();
        bench.settle();
        bench.runs.assert_none_started();
        bench.complete(EndKind::StoppedInEditor);
        bench.assert_state("nothing");
        bench.runs_only(&request);
        bench.stop();
    }
}
