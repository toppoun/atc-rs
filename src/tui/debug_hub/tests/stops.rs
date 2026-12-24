//! What the user stopped in the editor: the view is free at once, and what is left goes on.

use super::*;

const FIRST: ExecutionGeneration = ExecutionGeneration(1);
const SECOND: ExecutionGeneration = ExecutionGeneration(2);

impl Bench {
    /// The program of A runs.
    fn started() -> Self {
        let mut bench = Self::running();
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
        bench.settle();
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

/// Whatever is found out afterwards leaves no result.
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
        assert_eq!(bench.asked(0), (0, 0), "it ends by itself");
        bench.last().complete(kind);
        bench.poll();
        assert_eq!(bench.state(), "nothing");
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
    let needs: [Need; 8] = [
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
            |bench| bench.hub.generations.retired(bench.contest.scope()),
            "ending A.cpp#1",
            "nothing",
        ),
        (
            "nothing of it",
            |bench| {
                bench.hub.leave_contest(OTHER);
                bench.hub.generations.retired(bench.other.scope());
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

/// It is what it was, and what was saved meanwhile is told, noticed or not.
#[test]
fn a_restart_in_the_editor_after_a_stop_is_debugged_again() {
    let kinds = [EndKind::Finished, EndKind::StoppedInEditor];
    for (kind, found) in kinds
        .into_iter()
        .flat_map(|kind| Found::ALL.map(|it| (kind, it)))
    {
        let mut bench = Bench::stopped();
        bench.last().add(Event::Expired { generation: FIRST });
        bench.poll();
        assert_eq!(bench.state(), "stopped A.cpp#1");
        bench.finds("A", found);
        if kind == EndKind::Finished {
            bench.saved("A");
        }
        bench.settle();
        assert_eq!(bench.state(), "stopped A.cpp#1");
        bench.last().add(Event::Launching { generation: SECOND });
        bench.poll();
        assert_eq!(bench.state(), "running A.cpp#1");
        let run = |hub: &DebugHub| hub.current().unwrap().followed.unwrap().run().unwrap();
        assert_eq!(run(&bench.hub).generation, SECOND);
        bench.settle();
        let state = format!("running A.cpp#1{}", found.mark());
        assert_eq!(bench.state(), state);
        bench.finds("A", Found::Same);
        bench.saved("A");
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

#[test]
fn a_stop_in_the_editor_after_atc_wanted_the_end_changes_nothing() {
    for column in [Bench::ending as fn() -> Bench, || {
        let mut bench = Bench::started();
        bench.hub.generations.retired(bench.contest.scope());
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
