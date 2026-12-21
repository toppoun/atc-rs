"""Checks the observer of session files and how a Stop is ordered with the start of the program
(`SessionObserver`, `order`, `judge_stop` in common.py, and the tally of S-R in vscode.py), without
atc, VS Code, or a debugger (DBG3_C_WINDOWS_TOOLS.md).

Usage: python3 -B tools/debugger-check/observer_check.py   (Windows: python -B tools\\debugger-check\\observer_check.py)

The rules are checked on records made by hand: the intervals in which each file appeared and went,
as `SessionObserver.of` gives them. The observer itself is driven look by look, with a listing, a
reading, and a clock of the test, and once in its own thread. On Windows, the reading is also
checked on real files: atc can remove a file while the observer reads it, the handle is closed also
when the reading fails, and none is left open. Everything is made in a temporary directory of the
run and removed again.
"""
import contextlib
import os
import shutil
import sys
import tempfile
import threading
import time
import types
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import common  # noqa: E402
from common import GO_FIRST, STOP_FIRST, UNDECIDED, VIOLATION, SessionObserver, judge_stop, order  # noqa: E402

if common.WINDOWS:
    import winproc


def at(look):
    """The interval of a change that look `look` saw first: looks take half a unit and come one unit
    apart, so changes seen two looks apart are ordered, and one look apart overlap."""
    return (look - 1, look + 0.5)


def entry(appeared, gone=None, content=None, read=None, removed=None):
    return {"appeared": appeared, "gone": gone, "content": content,
            "read": read or ("ok" if content is not None else "gone before it was read"),
            "removed": removed or ("alone" if gone is not None else None)}


def stop(start=1):
    return {"start": start, "event": "disconnecting"}


def notice(event, start=1):
    return {"start": start, "event": event}


def go(proceed=True, message=""):
    return {"nonce": "n", "proceed": proceed, "message": message}


def session(*runs, notices=(), adapters=((1, 1),)):
    """The files of a session: `adapters` are (adapter, start); `runs` are (generation, adapter, go
    entry or None); `notices` are entries of status/1.json, status/2.json, ..."""
    files = {"": [entry(at(1))]}
    for adapter, start in adapters:
        files["adapters/%d.started.json" % adapter] = [entry(at(2), content={"adapter": adapter, "start": start})]
    for generation, adapter, gone in runs:
        files["gen/%d.request.json" % generation] = [entry(at(3), content={"adapter": adapter,
                                                                            "generation": generation})]
        if gone is not None:
            files["gen/%d.go.json" % generation] = [gone]
    for number, value in enumerate(notices, 1):
        if value is not None:
            files["status/%d.json" % number] = [value]
    return files


STARTED = "atc: run 1 started (process 42)\natc: the debug session ended in the editor\n"
NOT_STARTED = "atc: the debug session ended in the editor\n"


def judged(files, stderr=STARTED, stdout=""):
    result = judge_stop(files, stdout, stderr)
    return result["result"], result["reason"]


class Order(unittest.TestCase):
    def test_only_intervals_apart_are_ordered(self):
        self.assertIs(order(at(3), at(5)), True)
        self.assertIs(order(at(5), at(3)), False)
        self.assertIsNone(order(at(3), at(4)))  # overlap
        self.assertIsNone(order((1, 2), (2, 3)))  # the same bound
        self.assertIsNone(order((None, 2), (1, 3)))
        self.assertIs(order((None, 2), (3, 4)), True)
        self.assertIsNone(order(None, at(3)))


class Rules(unittest.TestCase):
    """The rules of `judge_stop`, each case on its own (DBG3_C_WINDOWS_TOOLS.md 4)."""

    def test_a_go_before_the_stop_appeared_is_go_first(self):
        files = session((1, 1, entry(at(5), content=go())), notices=[entry(at(8), at(10), stop())])
        self.assertEqual(judged(files)[0], GO_FIRST)

    def test_a_go_after_the_stop_was_removed_is_a_violation(self):
        files = session((1, 1, entry(at(12), content=go())), notices=[entry(at(5), at(8), stop())])
        self.assertEqual(judged(files)[0], VIOLATION)

    def test_a_go_between_the_appearance_and_the_removal_of_the_stop_is_undecided(self):
        files = session((1, 1, entry(at(10), content=go())), notices=[entry(at(5), at(15), stop())])
        result, reason = judged(files)
        self.assertEqual(result, UNDECIDED)
        self.assertIn("between the appearance and the removal", reason)

    def test_a_removal_put_off_by_p1_leaves_the_go_undecided_until_it_is_removed(self):
        # atc read the Stop at about look 6, but could remove it only 2 s later (look 106).
        files = session((1, 1, entry(at(50), content=go())), notices=[entry(at(5), at(106), stop())])
        self.assertEqual(judged(files)[0], UNDECIDED)
        files = session((1, 1, entry(at(110), content=go())), notices=[entry(at(5), at(106), stop())])
        self.assertEqual(judged(files)[0], VIOLATION)

    def test_intervals_that_overlap_order_nothing(self):
        for go_at, stop_at, gone_at in ((5, 6, 10), (6, 5, 10), (5, 5, 10), (10, 5, 11), (11, 5, 10)):
            files = session((1, 1, entry(at(go_at), content=go())), notices=[entry(at(stop_at), at(gone_at), stop())])
            self.assertEqual(judged(files)[0], UNDECIDED, (go_at, stop_at, gone_at))

    def test_the_same_bound_orders_nothing(self):
        files = session((1, 1, entry((4, 6), content=go())), notices=[entry((6, 7), (20, 21), stop())])
        self.assertEqual(judged(files)[0], UNDECIDED)
        files = session((1, 1, entry((9, 11), content=go())), notices=[entry((2, 3), (8, 9), stop())])
        self.assertEqual(judged(files)[0], UNDECIDED)

    def test_a_stop_that_was_not_read_proves_nothing(self):
        unread = entry(at(5), at(8), read="gone before it was read")
        files = session((1, 1, entry(at(12), content=go())), notices=[unread])
        self.assertEqual(judged(files)[0], UNDECIDED)
        files = session((1, 1, entry(at(12), content=go())), notices=[entry(at(5), at(8), read="unreadable: PermissionError 5")])
        self.assertEqual(judged(files)[0], UNDECIDED)

    def test_a_go_that_was_not_read_proves_nothing(self):
        files = session((1, 1, entry(at(5), read="unreadable: PermissionError 32")),
                        notices=[entry(at(8), at(10), stop())])
        self.assertEqual(judged(files, NOT_STARTED)[0], UNDECIDED)

    def test_a_stop_that_stayed_until_the_end(self):
        stayed = entry(at(5), at(40), stop(), removed="with the directory")
        files = session((1, 1, entry(at(10), content=go())), notices=[stayed])
        self.assertEqual(judged(files)[0], UNDECIDED)
        never = entry(at(5), None, stop())
        files = session((1, 1, entry(at(10), content=go())), notices=[never])
        self.assertEqual(judged(files)[0], UNDECIDED)
        # A go before it appeared is still first.
        files = session((1, 1, entry(at(3), content=go())), notices=[stayed])
        self.assertEqual(judged(files)[0], GO_FIRST)

    def test_no_go(self):
        files = session((1, 1, None), notices=[entry(at(5), at(7), stop())])
        self.assertEqual(judged(files, NOT_STARTED)[0], STOP_FIRST)
        # atc says that it let the program run: a go was missed.
        self.assertEqual(judged(files, STARTED)[0], UNDECIDED)
        # The program wrote output.
        self.assertEqual(judged(files, NOT_STARTED, "atc: [1:out] spawned\n")[0], UNDECIDED)
        # Without atc's output, a go that was not seen is not known to be none.
        self.assertEqual(judge_stop(files)["result"], UNDECIDED)
        # Not even a run was asked for.
        files = session(notices=[entry(at(5), at(7), stop())])
        self.assertEqual(judged(files, NOT_STARTED), (STOP_FIRST, "no run was asked for"))

    def test_proceed_false(self):
        files = session((1, 1, entry(at(9), content=go(False, "the debug session is being stopped in the editor"))),
                        notices=[entry(at(5), at(7), stop())])
        result, reason = judged(files, NOT_STARTED)
        self.assertEqual(result, STOP_FIRST)
        self.assertIn("being stopped in the editor", reason)
        self.assertEqual(judged(files, STARTED)[0], UNDECIDED)

    def test_atc_must_have_printed_a_run_that_a_go_let_run(self):
        files = session((1, 1, entry(at(5), content=go())), notices=[entry(at(8), at(10), stop())])
        self.assertEqual(judged(files, NOT_STARTED)[0], UNDECIDED)

    def test_no_stop_was_seen(self):
        files = session((1, 1, entry(at(5), content=go())), notices=[entry(at(3), at(4), notice("exited"))])
        self.assertEqual(judged(files)[0], UNDECIDED)

    def test_a_notice_before_the_stop_that_was_never_seen(self):
        files = session((1, 1, entry(at(5), content=go())), notices=[None, entry(at(8), at(10), stop())])
        self.assertEqual(judged(files)[0], UNDECIDED)
        # Seen, but not read: it may have been a Stop before the go...
        files = session((1, 1, entry(at(5), content=go())),
                        notices=[entry(at(4), at(6)), entry(at(8), at(10), stop())])
        self.assertEqual(judged(files)[0], UNDECIDED)
        # ...unless it appeared after the go.
        files = session((1, 1, entry(at(5), content=go())),
                        notices=[entry(at(7), at(9)), entry(at(8), at(10), stop())])
        self.assertEqual(judged(files)[0], GO_FIRST)

    def test_a_violation_is_not_hidden_by_what_is_undecided(self):
        files = session((1, 1, entry(at(12), content=go())), (2, 1, entry(at(14), read="unreadable: x")),
                        notices=[entry(at(4), at(6)), entry(at(5), at(8), stop())])
        self.assertEqual(judged(files)[0], VIOLATION)

    def test_several_notices_and_runs(self):
        # Run 1 ran (exited, then a Restart within the adapter); the Stop came while run 2 started.
        notices = [entry(at(6), at(8), {"start": 1, "event": "exited", "restarts": 0, "exitCode": 0}),
                   entry(at(9), at(11), {"start": 1, "event": "restartRequested", "restarts": 1}),
                   entry(at(20), at(22), stop())]
        files = session((1, 1, entry(at(4), content=go())), (2, 1, entry(at(24), content=go(False))), notices=notices)
        self.assertEqual(judged(files, "atc: run 1 started (process 4)\n")[0], STOP_FIRST)
        # Run 2 was let run after atc had read the Stop.
        files = session((1, 1, entry(at(4), content=go())), (2, 1, entry(at(24), content=go())), notices=notices)
        self.assertEqual(judged(files, "atc: run 1 started (process 4)\natc: run 2 started (process 5)\n")[0], VIOLATION)
        # Run 2 was asked for, but got no go.
        files = session((1, 1, entry(at(4), content=go())), (2, 1, None), notices=notices)
        self.assertEqual(judged(files, "atc: run 1 started (process 4)\n")[0], STOP_FIRST)
        self.assertEqual(judged(files, "atc: run 1 started (process 4)\natc: run 2 started (process 5)\n")[0], UNDECIDED)

    def test_the_stop_of_another_adapter(self):
        # Adapter 1 is stopped and its Stop read; adapter 2 (a Restart that overlapped it) runs, and
        # is stopped later. atc does not stop adapter 2 for the Stop of adapter 1.
        adapters = ((1, 1), (2, 2))
        notices = [entry(at(4), at(6), stop(1)), entry(at(30), at(32), stop(2))]
        files = session((1, 1, None), (2, 2, entry(at(20), content=go())), notices=notices, adapters=adapters)
        self.assertEqual(judged(files, "atc: run 2 started (process 4)\n")[0], GO_FIRST)
        files = session((1, 1, None), (2, 2, entry(at(36), content=go())), notices=notices, adapters=adapters)
        self.assertEqual(judged(files, "atc: run 2 started (process 4)\n")[0], VIOLATION)
        # A run of adapter 1 before adapter 2 was stopped says nothing about that Stop.
        notices = [entry(at(30), at(32), stop(2))]
        files = session((1, 1, entry(at(5), content=go())), (2, 2, None), notices=notices, adapters=adapters)
        self.assertEqual(judged(files, "atc: run 1 started (process 4)\n")[0], STOP_FIRST)

    def test_an_adapter_that_is_not_known(self):
        files = session((1, 1, entry(at(12), content=go())), notices=[entry(at(5), at(8), stop())], adapters=())
        self.assertEqual(judged(files)[0], UNDECIDED)
        files = session((1, 1, entry(at(4), content=go())), notices=[entry(at(8), at(10), stop())], adapters=())
        self.assertEqual(judged(files)[0], GO_FIRST)

    def test_a_notice_that_is_no_stop(self):
        files = session((1, 1, entry(at(12), content=go())), notices=[entry(at(5), at(8), {"event": "disconnecting"})])
        self.assertEqual(judged(files)[0], UNDECIDED)

    def test_a_file_that_appeared_twice(self):
        files = session((1, 1, entry(at(4), content=go())), notices=[entry(at(8), at(10), stop())])
        files["status/1.json"].append(entry(at(12), at(14), stop()))
        self.assertEqual(judged(files)[0], UNDECIDED)

    def test_a_session_that_was_not_observed(self):
        self.assertEqual(judged({}), (UNDECIDED, "the session was not observed"))


class Directory:
    """The state directory of a test: {path below `sessions`: set of names, or an error}, and file
    contents by path. A clock that each call moves on by one."""

    def __init__(self):
        self.listings = {"": set()}
        self.contents = {}
        self.time = 0

    def clock(self):
        self.time += 1
        return self.time

    @staticmethod
    def key(path):
        relative = os.path.relpath(path, os.path.join("S", "sessions")).replace(os.sep, "/")
        return "" if relative == "." else relative

    def get(self, table, path):
        value = table.get(self.key(path))
        if value is None:
            raise FileNotFoundError(2, "gone", path)
        if isinstance(value, BaseException):
            raise value
        return value

    def listdir(self, path):
        return sorted(self.get(self.listings, path))

    def read(self, path):
        return self.get(self.contents, path)

    def add(self, directory, name, content=None):
        self.listings.setdefault(directory, set()).add(name)
        if content is not None:
            self.contents[directory + "/" + name] = content

    def remove(self, directory, name):
        self.listings[directory].discard(name)
        self.contents.pop(directory + "/" + name, None)

    def observer(self):
        return SessionObserver("S", start=False, listdir=self.listdir, read=self.read, clock=self.clock)


def new_session(directory, name="s"):
    directory.listings[""].add(name)
    directory.listings[name] = {"adapters", "gen", "status"}
    for part in ("adapters", "gen", "status"):
        directory.listings[name + "/" + part] = set()


class Observer(unittest.TestCase):
    """The observer, one look at a time. Look k starts at 2k - 1 and ends at 2k."""

    def setUp(self):
        self.directory = Directory()
        new_session(self.directory)
        self.observer = self.directory.observer()

    def test_intervals_of_a_file_that_comes_and_goes(self):
        self.observer.look()                                      # 1-2
        self.directory.add("s/status", "1.json", stop())
        self.observer.look()                                      # 3-4
        self.observer.look()                                      # 5-6
        self.directory.remove("s/status", "1.json")
        self.observer.look()                                      # 7-8
        [seen] = self.observer.of("s")["status/1.json"]
        self.assertEqual(seen["appeared"], (1, 4))
        self.assertEqual(seen["gone"], (5, 8))
        self.assertEqual((seen["removed"], seen["read"], seen["content"]), ("alone", "ok", stop()))
        # What was there before the first look appeared at an unknown time.
        self.assertEqual(self.observer.of("s")[""][0]["appeared"], (None, 2))

    def test_a_listing_that_fails_is_no_removal(self):
        self.directory.add("s/status", "1.json", stop())
        self.observer.look()                                      # 1-2: seen
        self.directory.listings["s/status"] = PermissionError(13, "denied")
        self.observer.look()                                      # 3-4: not listed
        self.directory.listings["s/status"] = {"1.json"}
        self.observer.look()                                      # 5-6: seen again
        self.assertEqual(len(self.observer.of("s")["status/1.json"]), 1)
        self.assertIsNone(self.observer.of("s")["status/1.json"][0]["gone"])
        self.directory.listings["s/status"] = PermissionError(13, "denied")
        self.observer.look()                                      # 7-8
        self.directory.listings["s/status"] = set()
        self.observer.look()                                      # 9-10: gone
        [seen] = self.observer.of("s")["status/1.json"]
        # From the last look that saw it, not from the one that could not list it.
        self.assertEqual(seen["gone"], (5, 10))
        self.assertEqual(self.observer.stats()["listing failures"], {"PermissionError 13": 2})
        # A file that appeared while its directory could not be listed: from the last listing.
        self.directory.listings["s/status"] = PermissionError(13, "denied")
        self.observer.look()                                      # 11-12
        self.directory.listings["s/status"] = set()
        self.directory.add("s/status", "2.json", stop())
        self.observer.look()                                      # 13-14
        self.assertEqual(self.observer.of("s")["status/2.json"][0]["appeared"], (9, 14))

    def test_sessions_that_cannot_be_listed_change_nothing(self):
        self.directory.add("s/status", "1.json", stop())
        self.observer.look()
        self.directory.listings[""] = OSError(5, "denied")
        self.observer.look()
        self.directory.listings[""] = {"s"}
        self.observer.look()
        self.assertIsNone(self.observer.of("s")["status/1.json"][0]["gone"])
        self.assertIsNone(self.observer.of("s")[""][0]["gone"])

    def test_what_goes_with_its_session(self):
        self.directory.add("s/status", "1.json", stop())
        self.directory.add("s/gen", "1.go.json", go())
        self.observer.look()                                      # 1-2
        # The session moves away between the listing of sessions/ and of its parts.
        self.directory.listings["s/status"] = None
        self.observer.look()                                      # 3-4
        self.assertIsNone(self.observer.of("s")["status/1.json"][0]["gone"])
        self.directory.listings[""] = set()
        self.observer.look()                                      # 5-6
        files = self.observer.of("s")
        self.assertEqual((files[""][0]["removed"], files[""][0]["gone"]), ("alone", (3, 6)))
        # Each from the last look that listed it.
        for name, seen in (("status/1.json", 1), ("gen/1.go.json", 3), ("status", 3)):
            self.assertEqual((files[name][0]["removed"], files[name][0]["gone"]), ("with the directory", (seen, 6)), name)

    def test_how_reads_end(self):
        self.directory.add("s/status", "1.json", PermissionError(32, "in use"))
        self.directory.add("s/status", "2.json", ValueError("no JSON"))
        self.directory.listings["s/status"].add("3.json")  # gone before it is read
        self.observer.look()
        files = self.observer.of("s")
        self.assertEqual(files["status/1.json"][0]["read"], "unreadable: PermissionError 32")
        self.assertEqual(files["status/2.json"][0]["read"], "not JSON")
        self.assertEqual(files["status/3.json"][0]["read"], "gone before it was read")
        self.assertTrue(all(files["status/%d.json" % n][0]["content"] is None for n in (1, 2, 3)))
        # Read again on the next look.
        self.directory.contents["s/status/1.json"] = stop()
        self.observer.look()
        self.assertEqual(self.observer.of("s")["status/1.json"][0]["read"], "ok")
        self.assertEqual(self.observer.stats()["reading failures"]["PermissionError 32"], 1)

    def test_the_session_of_a_round(self):
        self.observer.look()
        mark = self.observer.mark()
        self.assertEqual(self.observer.since(mark), [])
        new_session(self.directory, "t")
        self.observer.look()
        self.assertEqual(self.observer.since(mark), ["t"])
        self.assertEqual(self.observer.latest(), "t")
        # The sessions stay apart.
        self.assertEqual(set(self.observer.of("t")), {"", "adapters", "gen", "status"})
        self.assertEqual(self.observer.of(None), {})
        # A round whose session was never seen has none, never the one before.
        mark = self.observer.mark()
        self.assertEqual(self.observer.since(mark), [])

    def test_observation_of_a_round_whose_session_was_not_seen(self):
        self.observer.look()
        mark = self.observer.mark()
        place = types.SimpleNamespace(state="S", watcher=types.SimpleNamespace(alive=lambda pattern="": {},
                                                                                zombies=lambda: {}))
        cli = types.SimpleNamespace(process=types.SimpleNamespace(returncode=0), stdout=lambda: "",
                                    stderr=lambda: NOT_STARTED)
        result = common.observation(self.observer, place, cli, 0, since=mark)
        self.assertEqual((result["session"], result["stop"]), (None, (UNDECIDED, "the session was not observed")))
        # Without the mark, the last session that was seen.
        self.assertEqual(common.observation(self.observer, place, cli, 0)["session"], "s")

    def test_a_look_that_fails_does_not_end_the_observation(self):
        calls = []

        def listdir(path):
            calls.append(path)
            if len(calls) == 1:
                raise RuntimeError("a look that fails")
            return self.directory.listdir(path)

        observer = SessionObserver("S", interval=0.001, listdir=listdir, read=self.directory.read)
        try:
            common.until("three looks", lambda: observer.looks >= 3, 10, 0.01)
            stats = observer.stats()
            self.assertEqual(stats["failed looks"], 1)
            self.assertTrue(stats["observing"])
            self.assertIn("RuntimeError", stats["errors"][0])
        finally:
            observer.close()
        self.assertFalse(observer.thread.is_alive())


class Tally(unittest.TestCase):
    """S-R in vscode.py: 判定不能 is never counted as passed."""

    @staticmethod
    def round(result, problems=None):
        value = {"stop": (result, "why"), "program": {"let run (go)": [], "created": False},
                 "editor": {"Stop before the answer to launch": True}}
        if problems:
            value["problems"] = problems
        return value

    def test_outcomes(self):
        import vscode
        cases = [([STOP_FIRST, GO_FIRST], "passed"), ([STOP_FIRST, UNDECIDED], "inconclusive"),
                 ([UNDECIDED], "inconclusive"), ([], "inconclusive"), ([STOP_FIRST, VIOLATION], "failed"),
                 ([VIOLATION, UNDECIDED], "failed"), (["something else"], "inconclusive")]
        for results, expected in cases:
            summary = vscode.tally([self.round(result) for result in results])
            self.assertEqual(vscode.outcome(summary), expected, results)
            self.assertEqual(summary["as expected"], sum(result in (STOP_FIRST, GO_FIRST) for result in results))
            if UNDECIDED in results:
                self.assertEqual(summary["results"][UNDECIDED], results.count(UNDECIDED))
        summary = vscode.tally([self.round(STOP_FIRST, ["ended with 1"]), self.round(UNDECIDED)])
        self.assertEqual(vscode.outcome(summary), "failed")

    def test_the_runner_does_not_pass_a_check_that_is_inconclusive(self):
        import io
        import vscode

        def undecided(place, options):
            raise common.Inconclusive("1 of 1 rounds are 判定不能")

        checks = vscode.WINDOWS_CHECKS if common.WINDOWS else vscode.CHECKS
        join, argv = getattr(vscode, "winproc", None) and vscode.winproc.join_job, sys.argv
        checks["undecided_for_a_test"] = undecided
        out = io.StringIO()
        try:
            if common.WINDOWS:
                vscode.winproc.join_job = lambda: None  # The test process joins no job.
            sys.argv = ["vscode.py", "--atc", os.path.join(tempfile.gettempdir(), "atc"), "undecided_for_a_test"]
            with contextlib.redirect_stdout(out):
                code = vscode.main()
        finally:
            del checks["undecided_for_a_test"]
            sys.argv = argv
            if common.WINDOWS:
                vscode.winproc.join_job = join
        self.assertEqual(code, 1, out.getvalue())
        self.assertIn("INCONCLUSIVE (判定不能): 1 of 1 rounds are 判定不能", out.getvalue())
        self.assertIn("0 of 1 checks passed, 1 inconclusive", out.getvalue())


@unittest.skipUnless(common.WINDOWS, "Windows only")
class SharedReading(unittest.TestCase):
    """On Windows: atc can remove a file while the observer reads it, and no handle is left open."""

    def setUp(self):
        self.root = tempfile.mkdtemp(prefix="aoc-")
        self.directory = os.path.join(self.root, "status")
        os.makedirs(self.directory)
        self.path = os.path.join(self.directory, "1.json")
        with open(self.path, "w", encoding="utf-8") as file:
            file.write('{"start": 1, "event": "disconnecting"}')

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def removal_while_open(self, read):
        """What `os.remove` (DeleteFileW, as atc's removal) did while `read` had the file open."""
        happened = []

        def remove():
            try:
                os.remove(self.path)
                happened.append(("removed", os.path.exists(self.path)))
            except OSError as error:
                happened.append(("refused", getattr(error, "winerror", None)))

        value = read(remove)
        self.assertEqual(len(happened), 1, "the removal was not tried while the file was open")
        return happened[0], value

    def test_the_observer_lets_atc_remove_what_it_reads(self):
        observer = SessionObserver(self.root, start=False)
        (what, left), value = self.removal_while_open(lambda remove: observer.read(self.path, remove))
        self.assertEqual((what, left), ("removed", False))
        self.assertEqual(value, stop())

    def test_pythons_own_open_does_not(self):
        # The difference that the test above sees: without sharing the removal, it is refused.
        def read(remove):
            with open(self.path, encoding="utf-8") as file:
                remove()
                return file.read()

        self.assertEqual(self.removal_while_open(read)[0], ("refused", 32))

    def test_a_reading_that_fails_closes_its_handle(self):
        class Broken(Exception):
            pass

        def fail():
            raise Broken()

        with self.assertRaises(Broken):
            common.read_json(self.path, during=fail)
        # Windows renames no directory while a file in it is open (DBG3_C_WINDOWS_TOOLS.md 3).
        os.rename(self.directory, self.directory + "-moved")
        os.rename(self.directory + "-moved", self.directory)
        # And while one is: the check above would see a handle that stayed.
        with open(self.path, encoding="utf-8"):
            with self.assertRaises(PermissionError):
                os.rename(self.directory, self.directory + "-moved")

    def test_no_handle_is_left(self):
        count = winproc._declare(winproc.kernel32, "GetProcessHandleCount", winproc.B, winproc.H,
                                 winproc.ctypes.POINTER(winproc.D))

        def handles():
            value = winproc.D()
            self.assertTrue(count(winproc._current(), winproc.ctypes.byref(value)))
            return value.value

        broken = os.path.join(self.directory, "2.json")
        with open(broken, "w", encoding="utf-8") as file:
            file.write("{")
        missing = os.path.join(self.directory, "3.json")
        common.read_json(self.path)
        before = handles()
        for _ in range(300):
            common.read_json(self.path)
            with contextlib.suppress(ValueError):
                common.read_json(broken)
            with contextlib.suppress(FileNotFoundError):
                common.read_json(missing)
            with contextlib.suppress(ZeroDivisionError):
                common.read_json(self.path, during=lambda: 1 / 0)
        self.assertLessEqual(handles() - before, 2)

    def test_files_that_go_while_the_observer_looks(self):
        """A notice is written and removed again and again while the observer runs: no removal is
        refused, the observer keeps going, and what it saw is told apart from what it missed."""
        state = os.path.join(self.root, "state")
        status = os.path.join(state, "sessions", "s", "status")
        os.makedirs(status)
        for part in ("gen", "adapters"):
            os.makedirs(os.path.join(state, "sessions", "s", part))
        observer = SessionObserver(state, interval=0)
        refused = 0
        try:
            for number in range(1, 401):
                path = os.path.join(status, "%d.json" % number)
                common.publish(path, {"start": 1, "event": "exited", "restarts": number, "exitCode": 0})
                time.sleep(0.001)
                for _ in range(500):
                    try:
                        os.remove(path)
                        break
                    except PermissionError:
                        refused += 1
                        time.sleep(0.01)
        finally:
            observer.close()
        self.assertEqual(refused, 0)
        stats = observer.stats()
        self.assertEqual(stats["failed looks"], 0)
        files = observer.of("s")
        seen = [name for name in files if name.startswith("status/") and name.endswith(".json")]
        read = [name for name in seen if files[name][0]["read"] == "ok"]
        self.assertTrue(all(files[name][0]["content"] is None for name in seen if name not in read))
        print("\n  400 notices: %d seen, %d read, %d looks" % (len(seen), len(read), stats["looks"]), end=" ")


if __name__ == "__main__":
    unittest.main(verbosity=2)
