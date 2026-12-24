"""Checks the observer of session files and how a Stop is ordered with the start of the program
(`SessionObserver`, `order`, `judge_stop` in common.py, and the tally and the flow of S-R in
vscode.py), without atc, VS Code, or a debugger (DBG3_C_WINDOWS_TOOLS.md 7.1, 11, and 12).

Usage: python3 -B tools/debugger-check/observer_check.py   (Windows: python -B tools\\debugger-check\\observer_check.py)

The rules are checked on records made by hand: the intervals in which each file appeared and went,
as `SessionObserver.of` gives them. The observer itself is driven look by look, with a listing, a
reading, and a clock of the test, and once in its own thread. S-R runs through `vscode.main` on
real places, with stand-ins for VS Code, atc, and the observer, as `keep_check.py` does: how it
ends, what the report holds, and which places stay, also when a failure or Ctrl+C ends a round
before atc's end was read. In the same way, the windows of vscode.py: that VS Code gets a home
directory of its own, and that the run stops when a window did not use it (DBG3_DESIGN.md 18.1).
Meanwhile every operation on processes is taken away (`no_processes.py`). On Windows, the reading is also
checked on real files: atc can remove a file while the observer reads it, the handle is closed also
when the reading fails, and none is left open. Also on Windows, and only with `--processes`, real
processes with the command lines of atc (cmd.exe that waits, no atc) check which of them vscode.py
takes for the atc of its run, as `atc.exe` and as `atc-dev.exe`, and that it ends no other
(DBG3_C_WINDOWS_RESULTS.md 3): this ends processes that it started itself. Never give `--processes`
to changed sources that were not reviewed (AGENTS.md). Everything is made in a temporary directory of
the run and removed again.
"""
import contextlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import common  # noqa: E402
import no_processes  # noqa: E402
from common import GO_FIRST, STOP_FIRST, UNDECIDED, VIOLATION, SessionObserver, judge_stop, order  # noqa: E402
from ownership import NotOwned  # noqa: E402

if common.WINDOWS:
    import winproc

# Whether the checks that start and end real processes run too.
PROCESSES = "--processes" in sys.argv
# A name that vscode.py takes for `--atc`. Nothing is there: these checks run no atc.
ATC = "atc.exe" if common.WINDOWS else "atc"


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

    # R-1 of DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md: every run in atc's output is checked, not only the
    # last one that was observed.

    def test_a_run_that_was_never_observed_but_shows_in_atcs_output(self):
        # The review's record: run 1 was denied, and atc let a run 2 run that the observer never saw.
        files = session((1, 1, entry(at(9), content=go(False))), notices=[entry(at(5), at(7), stop())])
        self.assertEqual(judged(files, NOT_STARTED)[0], STOP_FIRST)
        self.assertEqual(judged(files, NOT_STARTED + "atc: run 2 started (process 5)\n", "[2:out] hello\n")[0], UNDECIDED)
        self.assertEqual(judged(files, NOT_STARTED + "atc: run 2 started (process 5)\n")[0], UNDECIDED)
        self.assertEqual(judged(files, NOT_STARTED, "[2:out] hello\n")[0], UNDECIDED)
        self.assertEqual(judged(files, NOT_STARTED + "[2:err] hello\n")[0], UNDECIDED)
        # Not even a run was observed.
        files = session(notices=[entry(at(5), at(7), stop())])
        self.assertEqual(judged(files, NOT_STARTED, "[1:out] hello\n")[0], UNDECIDED)

    def test_go_first_also_needs_every_run_in_atcs_output(self):
        files = session((1, 1, entry(at(5), content=go())), notices=[entry(at(8), at(10), stop())])
        self.assertEqual(judged(files)[0], GO_FIRST)
        self.assertEqual(judged(files, STARTED + "atc: run 2 started (process 6)\n")[0], UNDECIDED)
        self.assertEqual(judged(files, STARTED, "[3:out] x\n")[0], UNDECIDED)
        # Without atc's output, only a violation is final.
        self.assertEqual(judge_stop(files)["result"], UNDECIDED)

    def test_the_output_of_an_earlier_run_does_not_decide_the_stop(self):
        # Run 1 ran before the Stop and wrote output; the Stop came while run 2 started (a Restart
        # within the adapter, as LLDB does).
        notices = [entry(at(6), at(8), {"start": 1, "event": "restartRequested", "restarts": 1}),
                   entry(at(20), at(22), stop())]
        files = session((1, 1, entry(at(4), content=go())), (2, 1, entry(at(24), content=go(False))), notices=notices)
        earlier = "atc: run 1 started (process 4)\n[1:err] start\n"
        self.assertEqual(judged(files, earlier, "[1:out] spawned\n")[0], STOP_FIRST)
        # atc printed the denied run 2 as started, or its program wrote output: the files disagree.
        self.assertEqual(judged(files, earlier + "atc: run 2 started (process 5)\n", "[1:out] spawned\n")[0], UNDECIDED)
        self.assertEqual(judged(files, earlier, "[1:out] spawned\n[2:out] spawned\n")[0], UNDECIDED)
        # A run 3 that was never seen.
        self.assertEqual(judged(files, earlier + "[3:err] x\n", "[1:out] spawned\n")[0], UNDECIDED)

    def test_the_output_of_a_run_of_an_earlier_adapter(self):
        # GDB: a Restart starts adapter 2, which is stopped while its run 2 starts.
        adapters = ((1, 1), (2, 2))
        notices = [entry(at(6), at(8), {"start": 1, "event": "restartRequested", "restarts": 0}),
                   entry(at(20), at(22), stop(2))]
        files = session((1, 1, entry(at(4), content=go())), (2, 2, entry(at(24), content=go(False))),
                        notices=notices, adapters=adapters)
        self.assertEqual(judged(files, "atc: run 1 started (process 4)\n", "[1:out] spawned\n")[0], STOP_FIRST)
        self.assertEqual(judged(files, "atc: run 1 started (process 4)\natc: run 2 started (process 5)\n")[0], UNDECIDED)

    def test_a_violation_is_not_hidden_by_atcs_output(self):
        files = session((1, 1, entry(at(12), content=go())), notices=[entry(at(5), at(8), stop())])
        self.assertEqual(judged(files, STARTED + "atc: run 3 started (process 7)\n", "[3:out] x\n")[0], VIOLATION)
        self.assertEqual(judged(files, NOT_STARTED)[0], VIOLATION)
        self.assertEqual(judge_stop(files)["result"], VIOLATION)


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

    def setUp(self):
        self.addCleanup(no_processes.take_away())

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
                vscode.winproc.join_job = lambda: None  # The test process joins no job, and may end nothing.
            sys.argv = ["vscode.py", "--atc", os.path.join(tempfile.gettempdir(), ATC), "undecided_for_a_test"]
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


class StopRightAfterTheLaunch(unittest.TestCase):
    """R-3 of DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md and R2-M1 of DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md: S-R's
    own flow (`stop_right_after_the_launch`, `stop_round`, `judge_round`, and `main` with `--report`)
    on real places (`Place.close`), with stand-ins for VS Code, atc, and the observer (as
    `keep_check.py` does). Each round is given as what the observer judged, what atc said, and what
    fails or ends the run; nothing is observed or run."""

    NAME = "gdb_stop_right_after_the_launch" if common.WINDOWS else "stop_right_after_the_launch"
    NORMAL = [STOP_FIRST, GO_FIRST, STOP_FIRST, GO_FIRST]

    def setUp(self):
        self.addCleanup(no_processes.take_away())
        self.temporary = tempfile.mkdtemp(prefix="asr-")
        # Of the last run, and of all runs (to remove them at the end).
        self.places, self.created = [], []
        self.rounds_file_fails = False

    def tearDown(self):
        for place in self.created:
            shutil.rmtree(place.root, ignore_errors=True)
        shutil.rmtree(self.temporary, ignore_errors=True)

    def run_check(self, rounds, report_fails=False):
        """Runs S-R through `vscode.main` with 2 delays of 2 rounds. `rounds`: a result of the
        observer, or a dict of it ("stop") with what else happens in that round. Returns (exit code or
        "Ctrl+C", console, report or None when it could not be written, rounds whose atc was started)."""
        import vscode
        test, specs, started = self, [round if isinstance(round, dict) else {"stop": round} for round in rounds], []
        report = os.path.join(self.temporary, "report.json")
        if report_fails:
            os.makedirs(report)  # Where the report should go: it cannot be written.

        def coming():
            """What happens in the round whose atc starts next."""
            return specs[len(started)] if len(started) < len(specs) else {}

        class Cli:
            def __init__(self, spec):
                self.spec = spec
                told = spec.get("told", "unconfirmed" if spec.get("unconfirmed") else "reclaimed")
                lines = ["atc: building the program for debugging"]
                if spec.get("published", True):
                    lines.append("atc: waiting for VS Code (Ctrl+C ends the debug session)")
                if spec["stop"] in (GO_FIRST, VIOLATION):
                    lines.append("atc: run 1 started (process 42)")
                lines.append("atc: the debug session ended in the editor" if spec.get("code", 0) == 0
                             else "atc: the program could not be started: it failed")
                lines += {"reclaimed": ["atc: every process of the session has ended and its files were removed"],
                          "with a warning": ["atc: nothing of the session runs any more", "atc: warning: its files "
                                             "could not be removed; a later session removes them: denied"],
                          "unconfirmed": ["atc: could not confirm that every process of the session ended: "
                                          "still running"],
                          "nothing": []}[told]
                self.text = "\n".join(lines) + "\n"
                self.process = types.SimpleNamespace(returncode=spec.get("code", 0))

            def finish(self, limit=None):
                if self.spec.get("fail") == "atc does not end":
                    raise common.CheckError("atc did not end")
                if self.spec.get("fail") == "Ctrl+C while atc runs":
                    # On Windows it comes only once atc has ended, after all that atc said (R2-M1).
                    raise KeyboardInterrupt
                if self.spec.get("fail") == "the output cannot be read":
                    raise OSError("the output of atc could not be read")
                return self.process.returncode

            def stderr(self):
                return self.text

            def stdout(self):
                return ""

        class Place(common.Place):
            def __init__(self, *arguments, **named):
                super().__init__(*arguments, **named)
                test.places.append(self)
                test.created.append(self)

            def start(self, problem="A", *arguments, **named):
                self.spec = coming()
                started.append(problem)
                fail = self.spec.get("fail")
                if fail == "atc cannot be started":
                    raise FileNotFoundError(2, "No such file or directory", self.atc)
                if fail == "atc fails once it was made":
                    # `Cli` gives the process to the watcher first of all (a number that no process has).
                    with self.watcher.lock:
                        self.watcher.roots.add(-1)
                    raise OSError("the output of atc could not be read")
                if fail == "Ctrl+C at the start":
                    raise KeyboardInterrupt
                if self.spec.get("session left"):
                    os.makedirs(os.path.join(self.state, "sessions", "s"))
                return Cli(self.spec)

            def write(self, path, text):
                if test.rounds_file_fails and os.path.basename(path) == "S-R rounds.json":
                    raise PermissionError(13, "Permission denied", path)
                super().write(path, text)

            def expect_nothing_left(self, files=True, pattern="", zombies=0):
                if self.spec.get("left"):
                    raise common.CheckError("every process of the run to end (left: ['main.exe'])")

        class Editor:
            def __init__(self, place, options):
                self.place = place

            def step(self, name, **details):
                spec = getattr(self.place, "spec", {})
                if name == "stopAfter" and coming().get("fail") == "the window fails before atc starts":
                    raise common.CheckError("the window did not answer")
                if name == "log" and spec.get("observed") and spec.get("fail") == "Ctrl+C after the observation":
                    raise KeyboardInterrupt
                if name == "state":
                    return {"session": None}
                return [{"at": 0, "kind": "tracker", "atcSession": "s"}] if name == "log" else None

        class Observer:
            def __init__(self, state):
                pass

            def mark(self):
                return frozenset()

            def close(self):
                pass

        def observation(observer, place, cli, began, pattern="", since=None):
            spec = place.spec
            if spec.get("fail") == "Ctrl+C after atc ended":
                raise KeyboardInterrupt
            if spec.get("fail") == "the observation fails":
                raise OSError("the state directory could not be listed")
            spec["observed"] = True
            return {"code": cli.process.returncode, "seconds": 1.0, "stdout": cli.stdout(), "stderr": cli.stderr(),
                    "session": "s", "sessions": ["s"], "files": {"gen/1.launched.json": []},
                    "stop": (spec["stop"], "as given"),
                    "stop basis": {"runs": {1: {"proceed": spec["stop"] in (GO_FIRST, VIOLATION)}}},
                    "running": [], "zombies": [], "programs": []}

        stand_ins = {"Place": Place, "Editor": Editor, "SessionObserver": Observer, "observation": observation,
                     "developer_mode": lambda: True, "REPORT": {}}
        saved = {name: getattr(vscode, name) for name in stand_ins}
        join, argv, out = common.WINDOWS and vscode.winproc.join_job, sys.argv, io.StringIO()
        try:
            for name, value in stand_ins.items():
                setattr(vscode, name, value)
            if common.WINDOWS:
                vscode.winproc.join_job = lambda: None  # The test process joins no job, and may end nothing.
            sys.argv = ["vscode.py", "--atc", os.path.join(self.temporary, ATC), "--report", report,
                        "--delays", "0,25", "--rounds", "2", self.NAME]
            with contextlib.redirect_stdout(out):
                try:
                    code = vscode.main()
                except KeyboardInterrupt:
                    code = "Ctrl+C"
        finally:
            for name, value in saved.items():
                setattr(vscode, name, value)
            sys.argv = argv
            if common.WINDOWS:
                vscode.winproc.join_job = join
        if report_fails:
            return code, out.getvalue(), None, started
        with open(report, encoding="utf-8") as file:
            return code, out.getvalue(), json.load(file), started

    def place(self):
        self.assertEqual(len(self.places), 1)
        return self.places[0]

    def expect_kept(self, text, until_the_restart=True, investigation=False, rounds=None):
        """The place stays, told as it is kept, with the records of `rounds` rounds in it."""
        root = self.place().root
        self.assertTrue(os.path.isdir(root), text)
        self.assertEqual("kept until the system restarts: " + root in text, until_the_restart, text)
        line = "for the investigation of a violation: " + root
        self.assertEqual(line in text, investigation, text)
        if investigation:
            # An end that is not confirmed comes first (N-4 of DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md).
            self.assertEqual("also kept " + line in text, until_the_restart, text)
        if rounds is not None:
            with open(os.path.join(root, "S-R rounds.json"), encoding="utf-8") as file:
                self.assertEqual(len(json.load(file)), rounds)

    def expect_consistent(self, code, text, report, outcome):
        """The exit code, the lines, and the report tell the same."""
        rounds, [summary] = report["S-R"][0], report["S-R summary"]
        counts = {result: [round["stop"][0] for round in rounds].count(result)
                  for result in (STOP_FIRST, GO_FIRST, VIOLATION, UNDECIDED)}
        self.assertEqual(summary["results"], counts)
        self.assertEqual(summary["rounds"], len(rounds))
        self.assertIn("  S-R: %d rounds: %s" % (len(rounds), ", ".join("%s %d" % item for item in counts.items())), text)
        self.assertEqual(len(re.findall(r"^  S-R d=", text, re.M)), len(rounds))
        line = {"passed": "  ok", "inconclusive": "  INCONCLUSIVE (判定不能)", "failed": "  FAILED: "}[outcome]
        self.assertIn(line, text)
        self.assertEqual(code, 0 if outcome == "passed" else 1)
        self.assertIn({"passed": "1 of 1 checks passed\n", "inconclusive": "0 of 1 checks passed, 1 inconclusive",
                       "failed": "0 of 1 checks passed\n"}[outcome], text)

    def expect_gone(self, text=None):
        self.assertFalse(os.path.exists(self.place().root))
        if text is not None:
            self.assertNotRegex(text, r"(kept until the system restarts|kept for [^\n]*): ")

    def test_rounds_that_all_end_as_expected_pass(self):
        import vscode
        code, text, report, started = self.run_check(self.NORMAL)
        self.assertEqual(len(started), 4)
        self.expect_consistent(code, text, report, "passed")
        self.assertEqual({(round["reclaim"], round["unconfirmed"]) for round in report["S-R"][0]},
                         {(vscode.CONFIRMED, False)})
        # Kept while each round ran, let go once its end was confirmed: nothing is left.
        self.expect_gone(text)

    def test_a_round_that_is_undecided_is_inconclusive(self):
        code, text, report, started = self.run_check([STOP_FIRST, UNDECIDED, GO_FIRST, STOP_FIRST])
        self.expect_consistent(code, text, report, "inconclusive")
        self.assertEqual(len(started), 4)
        self.expect_gone(text)

    def test_a_violation_fails_at_once_and_keeps_the_place_and_the_rounds(self):
        code, text, report, started = self.run_check([STOP_FIRST, VIOLATION, GO_FIRST, STOP_FIRST])
        self.assertEqual((code, len(started)), (1, 2))
        self.assertIn("  FAILED: ", text)
        self.assertNotIn("S-R summary", report)
        rounds = report["S-R"][0]
        self.assertEqual([round["stop"][0] for round in rounds], [STOP_FIRST, VIOLATION])
        self.assertEqual(rounds[1]["stopped the run"], ["a go with proceed: true after the Stop was read: as given"])
        # atc confirmed the end, and nothing was left: kept for the violation alone, not until a restart.
        self.expect_kept(text, until_the_restart=False, investigation=True, rounds=2)

    def test_an_end_that_atc_could_not_confirm_fails_and_keeps_the_place(self):
        import vscode
        code, text, report, started = self.run_check([STOP_FIRST, {"stop": STOP_FIRST, "unconfirmed": True}, GO_FIRST])
        self.assertEqual((code, len(started)), (1, 2))
        self.assertIn("atc could not confirm the end of the session", text)
        round = report["S-R"][0][1]
        self.assertEqual((round["reclaim"], round["unconfirmed"]), (vscode.COULD_NOT_CONFIRM, True))
        self.expect_kept(text, rounds=2)

    def test_a_violation_and_an_unconfirmed_end_together(self):
        import vscode
        code, text, report, started = self.run_check([{"stop": VIOLATION, "unconfirmed": True}, STOP_FIRST])
        self.assertEqual((code, len(started)), (1, 1))
        [round] = report["S-R"][0]
        self.assertEqual(round["stop"][0], VIOLATION)
        self.assertTrue(round["unconfirmed"])
        self.assertEqual(round["stopped the run"], [vscode.COULD_NOT_CONFIRM,
                                                    "a go with proceed: true after the Stop was read: as given"])
        self.assertIn("atc could not confirm the end of the session; a go with proceed: true after the Stop", text)
        # Until the system restarts first, and for the investigation as well (N-4).
        self.expect_kept(text, until_the_restart=True, investigation=True, rounds=1)

    def test_a_failure_is_not_hidden_by_a_round_that_is_undecided(self):
        code, text, report, started = self.run_check([{"stop": STOP_FIRST, "code": 1}, UNDECIDED, GO_FIRST, STOP_FIRST])
        self.assertEqual(len(started), 4)
        self.expect_consistent(code, text, report, "failed")
        self.assertEqual(report["S-R summary"][0]["with problems"], 1)
        self.expect_gone(text)

    def test_something_left_stops_at_once(self):
        code, text, report, started = self.run_check([STOP_FIRST, {"stop": GO_FIRST, "left": True}, STOP_FIRST])
        self.assertEqual((code, len(started)), (1, 2))
        self.assertIn("every process of the run to end", text)
        self.assertIn("every process of the run to end", report["S-R"][0][1]["stopped the run"][0])
        # atc said that nothing runs, but the run saw something: not confirmed, kept until a restart.
        self.expect_kept(text, rounds=2)

    def expect_interrupted(self, round):
        """A round that something ended before atc's end was seen: nothing is made up for it."""
        import vscode
        self.assertEqual((round["reclaim"], round["unconfirmed"]), (vscode.NOT_KNOWN, True))
        for made_up in ("stop", "code", "problems", "stopped the run"):
            self.assertNotIn(made_up, round)

    def test_the_rounds_before_a_failure_or_ctrl_c_stay_in_the_report(self):
        # A timeout of `finish` or Ctrl+C in the third of four rounds (R2-M1 of the review R2): the
        # place stays until the system restarts, with all three rounds, and no fourth round starts.
        for fail, expected in (("atc does not end", 1), ("Ctrl+C while atc runs", "Ctrl+C")):
            with self.subTest(fail=fail):
                self.places.clear()
                code, text, report, started = self.run_check([STOP_FIRST, GO_FIRST, {"stop": STOP_FIRST, "fail": fail},
                                                              GO_FIRST])
                self.assertEqual((code, len(started)), (expected, 3))
                rounds = report["S-R"][0]
                self.assertEqual([round.get("stop", ("none",))[0] for round in rounds], [STOP_FIRST, GO_FIRST, "none"])
                self.expect_interrupted(rounds[2])
                self.assertNotIn("S-R summary", report)
                self.assertEqual("checks passed" in text, expected == 1)
                if expected == 1:
                    self.assertIn("FAILED: ", text)
                    self.assertIn("atc did not end", text)
                self.expect_kept(text, rounds=3)

    def test_ctrl_c_after_an_unconfirmed_end_or_a_violation_was_seen(self):
        import vscode
        for spec, reclaim, investigation in (
                ({"stop": STOP_FIRST, "unconfirmed": True, "fail": "Ctrl+C after atc ended"}, vscode.COULD_NOT_CONFIRM,
                 False),
                # atc confirmed the end, but the run had not yet seen that nothing was left.
                ({"stop": VIOLATION, "fail": "Ctrl+C after the observation"}, vscode.CONFIRMED, True)):
            with self.subTest(spec=spec):
                self.places.clear()
                code, text, report, started = self.run_check([spec, STOP_FIRST])
                self.assertEqual((code, len(started)), ("Ctrl+C", 1))
                self.expect_kept(text, until_the_restart=True, investigation=investigation, rounds=1)
                [round] = report["S-R"][0]
                self.assertEqual((round["reclaim"], round["unconfirmed"], round.get("stop", (STOP_FIRST,))[0]),
                                 (reclaim, bool(spec.get("unconfirmed")), spec["stop"]))

    def test_ctrl_c_from_finish_keeps_the_place_whatever_atc_said(self):
        # R2-M1: on Windows, Ctrl+C during a round comes out of `finish` once atc has ended, before
        # the run has read what atc said: could not confirm, nothing yet, or even that all ended.
        for told in ("unconfirmed", "nothing", "reclaimed"):
            with self.subTest(told=told):
                self.places.clear()
                code, text, report, started = self.run_check(
                    [STOP_FIRST, {"stop": STOP_FIRST, "told": told, "fail": "Ctrl+C while atc runs"}, GO_FIRST])
                self.assertEqual((code, len(started)), ("Ctrl+C", 2))
                self.assertNotIn("checks passed", text)
                rounds = report["S-R"][0]
                self.assertEqual(len(rounds), 2)
                self.expect_interrupted(rounds[1])
                # What atc had said is kept as it was, apart from what the round knows.
                self.assertEqual("could not confirm" in rounds[1]["output so far"]["stderr"], told == "unconfirmed")
                self.expect_kept(text, rounds=2)

    def test_failures_at_and_right_after_the_start(self):
        import vscode
        for fail, expected, atc_started, kept in (
                # Nothing of the round was started: the place goes as usual.
                ("the window fails before atc starts", 1, 1, False),
                ("atc cannot be started", 1, 2, False),
                # atc may run: kept until the system restarts.
                ("atc fails once it was made", 1, 2, True),
                ("Ctrl+C at the start", "Ctrl+C", 2, True),
                ("the output cannot be read", 1, 2, True)):
            with self.subTest(fail=fail):
                self.places.clear()
                code, text, report, started = self.run_check([STOP_FIRST, {"stop": STOP_FIRST, "fail": fail}, GO_FIRST])
                self.assertEqual((code, len(started)), (expected, atc_started))
                rounds = report["S-R"][0]
                self.assertEqual(len(rounds), 2)
                if kept:
                    self.expect_interrupted(rounds[1])
                    self.expect_kept(text, rounds=2)
                else:
                    self.assertEqual((rounds[1]["reclaim"], rounds[1]["unconfirmed"]), (vscode.ATC_NOT_STARTED, False))
                    self.expect_gone(text)
                self.assertEqual("FAILED: " in text, expected == 1)

    def test_an_exception_before_the_end_is_confirmed(self):
        import vscode
        # atc said that every process ended, but the run had not yet seen that nothing was left.
        for fail, expected in (("the observation fails", 1), ("Ctrl+C after atc ended", "Ctrl+C")):
            with self.subTest(fail=fail):
                self.places.clear()
                code, text, report, started = self.run_check([STOP_FIRST, {"stop": GO_FIRST, "fail": fail}, STOP_FIRST])
                self.assertEqual((code, len(started)), (expected, 2))
                round = report["S-R"][0][1]
                self.assertEqual((round["reclaim"], round["unconfirmed"], "stop" in round), (vscode.CONFIRMED, False, False))
                self.expect_kept(text, rounds=2)

    def test_what_atc_said_at_its_end(self):
        import vscode
        for spec, reclaim, stops in (
                # Nothing of the session runs any more, but not all was reclaimed: the place goes, the
                # round fails, and the rounds go on.
                ({"stop": STOP_FIRST, "told": "with a warning"}, vscode.CONFIRMED, False),
                # No word of the end: no "could not confirm" is no proof.
                ({"stop": STOP_FIRST, "told": "nothing"}, vscode.NOT_TOLD, True),
                # Ended before it published the session, and nothing of one is left: nothing to keep.
                ({"stop": STOP_FIRST, "told": "nothing", "published": False, "code": 1}, vscode.NOTHING_STARTED, False),
                # But a session is left: kept.
                ({"stop": STOP_FIRST, "told": "nothing", "published": False, "code": 1, "session left": True},
                 vscode.NOT_TOLD, True)):
            with self.subTest(spec=spec):
                self.places.clear()
                code, text, report, started = self.run_check([spec, GO_FIRST, STOP_FIRST, GO_FIRST])
                self.assertEqual((code, len(started)), (1, 1 if stops else 4))
                round = report["S-R"][0][0]
                self.assertEqual((round["reclaim"], round["unconfirmed"]), (reclaim, stops))
                if stops:
                    self.assertEqual(round["stopped the run"], [reclaim])
                    self.expect_kept(text, rounds=1)
                else:
                    self.expect_consistent(code, text, report, "failed")
                    self.assertIn("atc did not say that everything was reclaimed", round["problems"])
                    self.expect_gone(text)

    def test_the_report_cannot_be_written(self):
        for rounds, expected in (([STOP_FIRST, {"stop": STOP_FIRST, "unconfirmed": True}, GO_FIRST], 1),
                                 ([STOP_FIRST, {"stop": STOP_FIRST, "fail": "Ctrl+C while atc runs"}, GO_FIRST], "Ctrl+C"),
                                 (self.NORMAL, 1)):
            with self.subTest(rounds=rounds):
                self.places.clear()
                shutil.rmtree(os.path.join(self.temporary, "report.json"), ignore_errors=True)
                code, text, _, started = self.run_check(rounds, report_fails=True)
                # Told, and neither the failure, Ctrl+C, nor the place is lost for it.
                self.assertIn("warning: the report could not be written to " + os.path.join(self.temporary, "report.json"),
                              text)
                self.assertEqual(code, expected)
                if rounds is self.NORMAL:
                    self.assertIn("  ok (the report could not be written)", text)
                    self.assertIn("1 of 1 checks passed", text)
                    self.assertIn("the report could not be written: ", text)
                    self.expect_gone(text)
                    continue
                self.assertEqual(len(started), 2)
                if expected == 1:
                    self.assertIn("FAILED: ", text)
                    self.assertIn("atc could not confirm the end of the session", text)
                self.expect_kept(text, rounds=2)

    def test_the_rounds_file_cannot_be_written(self):
        self.rounds_file_fails = True
        for rounds, expected in (([STOP_FIRST, {"stop": STOP_FIRST, "unconfirmed": True}, GO_FIRST], 1),
                                 ([STOP_FIRST, {"stop": STOP_FIRST, "fail": "Ctrl+C while atc runs"}, GO_FIRST], "Ctrl+C")):
            with self.subTest(expected=expected):
                self.places.clear()
                code, text, report, started = self.run_check(rounds)
                root = self.place().root
                # Told with its reason, and nothing else is lost for it.
                self.assertIn("warning: the rounds could not be written to %s: " % os.path.join(root, "S-R rounds.json"),
                              text)
                self.assertIn("Permission denied", text)
                self.assertEqual((code, len(started)), (expected, 2))
                if expected == 1:
                    self.assertIn("atc could not confirm the end of the session", text)
                self.assertTrue(os.path.isdir(root))
                self.assertIn("kept until the system restarts: " + root, text)
                self.assertFalse(os.path.exists(os.path.join(root, "S-R rounds.json")))
                self.assertEqual(len(report["S-R"][0]), 2)


class NotOfTheTest(BaseException):
    """A stand-in was about to write outside of the place of its test. Like `no_processes.Reached`, it is
    no Exception, so that nothing that a check expects hides it."""


def home_to_write(environment, root):
    """The home directory in `environment`, for a stand-in that writes there as VS Code does. It has to be a
    directory inside `root`, the place of the test, also once links are followed. Anything else is refused
    before anything is written: when vscode.py passes on the home directory of the user, the tests that
    have to find that must not write there themselves."""
    home = environment.get("USERPROFILE" if common.WINDOWS else "HOME") or ""
    inside, root = (os.path.normcase(os.path.realpath(path)) for path in (home, root))
    if not os.path.isabs(home) or not inside.startswith(root + os.sep) or not os.path.isdir(inside):
        raise NotOfTheTest("not a home directory inside %s: %r" % (root, home))
    return home


class OwnHome(unittest.TestCase):
    """A-1 (DBG3_DESIGN.md 18.1): VS Code gets a home directory of its own, and a window that did not use
    it stops the run. The real `Editor` and `main` on real places, with a stand-in for the process of VS
    Code, which writes to the home directory that it is given, and for its answers.

    Outside of the temporary directories of the tests, nothing here writes to the home directory of the
    user, also when vscode.py gives that one to VS Code. Two things see to that, each without the other:
    while vscode.py runs, the home directory of the user is an empty one of the test (`self.user`), and the
    stand-in refuses every home directory that is not inside its place (`home_to_write`)."""

    FIRST, NEXT = "a_window_for_a_test", "the_next_window_for_a_test"
    # What VS Code makes at its very start, and what it adds once a window is open.
    MADE = '// NOTE: Changing this file requires a restart of VS Code.\n{\n\t// "disable-hardware-acceleration": true\n}'
    CHANGED = '{\n\t// Allows to disable crash reporting.\n\t"enable-crash-reporter": false,\n\n\t"crash-reporter-id": "x"\n}'

    def setUp(self):
        import vscode
        self.vscode = vscode
        self.addCleanup(no_processes.take_away())
        self.temporary = tempfile.mkdtemp(prefix="aoh-")
        self.addCleanup(shutil.rmtree, self.temporary, ignore_errors=True)
        self.user = os.path.join(self.temporary, "user")
        os.makedirs(self.user)
        self.places, self.started, self.installed = [], [], []

    def patch(self, *arguments, **named):
        patch = mock.patch.object(*arguments, **named)
        patch.start()
        self.addCleanup(patch.stop)

    def test_the_environment_on_both_systems(self):
        user = {"Path": "p", "TEMP": "t", "VSCODE_PORTABLE": "x", "VSCODE_EXTENSIONS": "x", "vscode_dev": "1",
                "MY_VSCODE_": "kept"}
        kept = {"Path": "p", "TEMP": "t", "MY_VSCODE_": "kept"}
        for windows, home, before, after in (
                (True, r"C:\Temp\adc-1\e\home", {"USERPROFILE": r"D:\Users\u", "HOMEDRIVE": "D:", "HOMEPATH": r"\Users\u"},
                 {"USERPROFILE": r"C:\Temp\adc-1\e\home", "HOMEDRIVE": "C:", "HOMEPATH": r"\Temp\adc-1\e\home"}),
                (False, "/tmp/adc-1/e/home", {"HOME": "/Users/u"}, {"HOME": "/tmp/adc-1/e/home"})):
            with self.subTest(windows=windows), mock.patch.object(self.vscode, "WINDOWS", windows):
                given = {**user, **before}
                self.assertEqual(self.vscode.with_home(given, home), {**kept, **after})
                self.assertEqual(given, {**user, **before})

    def run_checks(self, made=True, changed=0.0, shared=True, answers=True, windows=1, arguments=(), given=None):
        """Runs two checks that open `windows` windows each through `vscode.main`. The stand-in for VS Code makes
        argv.json (`made`), changes it `changed` seconds later or never (None), makes .vscode-shared
        (`shared`), and answers or not. `given` is a home directory of the test that reaches it in the place
        of the one from vscode.py. Returns (exit code, console, report)."""
        test, vscode = self, self.vscode

        class Code:
            """The process of VS Code, as `Popen` gives it."""

            def __init__(self, root, arguments, env, **options):
                self.arguments, self.env, self.code = arguments, env, None
                home = home_to_write(env, root)
                if made:
                    os.makedirs(os.path.join(home, ".vscode"))
                    self.write(home, test.MADE)
                if shared:
                    os.makedirs(os.path.join(home, ".vscode-shared", "sharedStorage"))
                if changed is not None:
                    timer = threading.Timer(changed, self.write, (home, test.CHANGED))
                    timer.start()
                    test.addCleanup(timer.join)

            @staticmethod
            def write(home, text):
                with open(os.path.join(home, ".vscode", "argv.json"), "w", encoding="utf-8") as file:
                    file.write(text)

            def poll(self):
                return self.code

            def wait(self, limit=None):
                return self.code

            def send_signal(self, number):
                self.code = 0

        class Place(common.Place):
            def __init__(self, *arguments, **named):
                super().__init__(*arguments, **named)
                test.places.append(self)
                self.watcher.launch = self.launch

            def launch(self, arguments, env, **options):
                if given is not None:
                    env = {**env, "USERPROFILE" if common.WINDOWS else "HOME": given}
                test.started.append(Code(self.root, arguments, env, **options))
                return test.started[-1]

        def step(editor, path, name, limit, details):
            if name == "command":
                editor.process.code = 0  # The quit of the window.
            elif not answers:
                raise common.CheckError("timed out after 90s: the editor to do 'ping'")

        def install(arguments, env, **options):
            test.installed.append((arguments, env))
            return types.SimpleNamespace(returncode=0, stdout="", stderr="")

        def window(name):
            def check(place, options):
                vscode.note(name, "begun")
                for _ in range(windows):
                    vscode.Editor(place, options, registered=False)
            return check

        self.patch(vscode, "Place", Place)
        self.patch(vscode, "REPORT", {})
        self.patch(vscode, "vsix", lambda directory, package: None)
        self.patch(vscode, "command_line_of", lambda code: "cli.js")
        self.patch(vscode.Editor, "_step", step)
        self.patch(vscode.Editor, "HOME_LIMIT", 5 if made and changed is not None and shared else 0.3)
        self.patch(vscode, "subprocess", types.SimpleNamespace(
            run=install, PIPE=subprocess.PIPE, STDOUT=subprocess.STDOUT, SubprocessError=subprocess.SubprocessError))
        if common.WINDOWS:
            self.patch(vscode.winproc, "join_job", lambda: None)  # The test process joins no job.
        checks = vscode.WINDOWS_CHECKS if common.WINDOWS else vscode.CHECKS
        report, out = os.path.join(self.temporary, "report.json"), io.StringIO()
        drive, path = os.path.splitdrive(self.user)
        user = {"USERPROFILE": self.user, "HOMEDRIVE": drive, "HOMEPATH": path, "HOME": self.user}
        with mock.patch.dict(checks, {name: window(name) for name in (self.FIRST, self.NEXT)}), \
                mock.patch.dict(os.environ, {**user, "VSCODE_PORTABLE": self.temporary, "KEPT_FOR_A_TEST": "kept"}), \
                mock.patch.object(sys, "argv", ["vscode.py", "--atc", os.path.join(self.temporary, ATC), "--report",
                                                report, *arguments, self.FIRST, self.NEXT]), \
                contextlib.redirect_stdout(out):
            code = vscode.main()
        self.assertEqual(os.listdir(self.user), [], "something was written to the home directory of the user")
        with open(report, encoding="utf-8") as file:
            return code, out.getvalue(), json.load(file)

    def expect_stopped(self, code, text, report, reason):
        """The first check fails with `reason`, the next one never begins and is named, the place is
        removed, and the report stays."""
        self.assertEqual(code, 1, text)
        self.assertRegex(text, r"(?s)%s +\d+\.\ds  FAILED: .*NotSeparate: .*%s" % (self.FIRST, re.escape(reason)))
        self.assertIn("stopped here, not run: %s\n" % self.NEXT, text)
        self.assertIn("0 of 2 checks passed", text)
        self.assertEqual((len(self.places), len(self.started)), (1, 1))
        self.assertFalse(os.path.exists(self.places[0].root))
        self.assertEqual(report, {self.FIRST: ["begun"]})

    def test_every_start_of_vs_code_gets_the_home_directory_of_its_window(self):
        code, text, _ = self.run_checks(arguments=["--installed"])
        self.assertEqual(code, 0, text)
        self.assertIn("2 of 2 checks passed", text)
        name = "USERPROFILE" if common.WINDOWS else "HOME"
        homes = [code.env[name] for code in self.started]
        self.assertEqual(homes, [os.path.join(place.root, "e", "home") for place in self.places])
        # The extension and the driver are installed for each window, before it is opened.
        self.assertEqual([env[name] for _, env in self.installed], [homes[0]] * 2 + [homes[1]] * 2)
        self.assertTrue(all("--install-extension" in arguments for arguments, _ in self.installed))
        for env in [code.env for code in self.started] + [env for _, env in self.installed]:
            self.assertEqual([key for key in env if key.upper().startswith("VSCODE_")], [])
            self.assertEqual(env["KEPT_FOR_A_TEST"], "kept")

    def test_each_window_of_a_place_has_its_own_home_directory(self):
        code, text, _ = self.run_checks(windows=2)
        self.assertEqual(code, 0, text)
        homes = [code.env["USERPROFILE" if common.WINDOWS else "HOME"] for code in self.started]
        self.assertEqual((len(homes), len(set(homes))), (4, 4))

    def test_vs_code_gets_a_moment_to_write(self):
        code, text, _ = self.run_checks(changed=0.5)
        self.assertEqual(code, 0, text)
        self.assertIn("2 of 2 checks passed", text)

    def test_a_file_that_cannot_be_read_for_a_moment_stops_nothing(self):
        """Another program can keep argv.json from being read for a moment. Before both places were seen,
        that is one more look, and afterwards nothing is read any more."""
        read, looks = self.vscode.text_of, {}

        def text_of(path):
            text = read(path)
            if '"enable-crash-reporter"' not in (text or ""):
                return text
            looks[path] = looks.get(path, 0) + 1
            return text if looks[path] == 2 else None  # Only the second reading of the written file works.

        self.patch(self.vscode, "text_of", text_of)
        code, text, _ = self.run_checks()
        self.assertEqual(code, 0, text)
        self.assertIn("2 of 2 checks passed", text)
        self.assertEqual(list(looks.values()), [2, 2])

    def test_the_stand_in_writes_only_inside_its_place(self):
        name, root = "USERPROFILE" if common.WINDOWS else "HOME", os.path.join(self.temporary, "place")
        home, sibling = os.path.join(root, "e", "home"), root + "-of-another"
        for directory in (home, sibling):
            os.makedirs(directory)
        self.assertEqual(home_to_write({name: home}, root), home)
        link = os.path.join(root, "link")
        if common.WINDOWS:
            import _winapi
            _winapi.CreateJunction(self.user, link)
        else:
            os.symlink(self.user, link)
        for refused in (self.user, sibling, root, self.temporary, link, os.path.join(root, "..", "user"),
                        os.path.join(root, "missing"), "", "e", os.path.splitdrive(root)[0] + os.sep):
            with self.subTest(home=refused), self.assertRaises(NotOfTheTest):
                home_to_write({name: refused}, root)
        with self.assertRaises(NotOfTheTest):
            home_to_write({}, root)

    def test_the_home_directory_of_the_user_is_refused_before_anything_is_written(self):
        """What the tests here do when vscode.py passes on the home directory of the user: they fail, and
        write nothing there. vscode.py itself stays as it is, and `user` is a directory of the test."""
        with self.assertRaises(NotOfTheTest):
            self.run_checks(given=self.user)
        self.assertEqual(os.listdir(self.user), [])
        self.assertEqual((len(self.places), self.started), (1, []))
        self.assertFalse(os.path.exists(self.places[0].root))

    def test_a_window_that_writes_elsewhere_stops_the_run(self):
        self.expect_stopped(*self.run_checks(made=False, changed=None, shared=False),
                            "enable-crash-reporter in .vscode/argv.json, .vscode-shared")

    def test_each_of_the_two_places_is_needed(self):
        # Made at the start, but the change that reached the user's file did not come here.
        self.expect_stopped(*self.run_checks(changed=None), "(not there: enable-crash-reporter in .vscode/argv.json)")

    def test_the_shared_storage_is_needed(self):
        self.expect_stopped(*self.run_checks(shared=False), "(not there: .vscode-shared)")

    def test_no_answer_and_no_file_stops_the_run(self):
        code, text, report = self.run_checks(made=False, changed=None, shared=False, answers=False)
        self.expect_stopped(code, text, report, "no argv.json there): timed out after 90s: the editor to do 'ping'")

    def test_no_answer_alone_fails_only_its_check(self):
        code, text, report = self.run_checks(changed=None, shared=False, answers=False)
        self.assertEqual(code, 1, text)
        self.assertEqual(text.count("  FAILED: "), 2)
        self.assertNotIn("NotSeparate", text)
        self.assertNotIn("stopped here", text)
        self.assertEqual(len(self.started), 2)
        self.assertEqual(report, {self.FIRST: ["begun"], self.NEXT: ["begun"]})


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


@unittest.skipUnless(common.WINDOWS, "Windows only")
class AtcProcesses(unittest.TestCase):
    """On Windows: vscode.py finds the owner and the adapter host of its run, and what is left of it,
    for an `atc.exe` (cargo) and an `atc-dev.exe` (install.py), and ends nothing else. The processes
    are real: cmd.exe, which waits on its input, with the command line under test. Windows takes the
    program and the command line of a new process apart, so no atc is run. They are put in a job of
    the test, which takes the place of the job of a run."""

    HOST = "debugger adapter-host --session 0123 --instance 1-a --start 1"
    OWNER = "debugger start B --sample 1"

    def setUp(self):
        import vscode
        self.vscode = vscode
        self.processes, self.watcher = [], None
        if PROCESSES:
            self.watcher = common.Watcher()
            self.saved, winproc.JOB = winproc.JOB, winproc.make_job(ends_members=False)

    def tearDown(self):
        if PROCESSES:
            job, winproc.JOB = winproc.JOB, self.saved
            winproc.close_job(job)
            self.watcher.close()
        for process in self.processes:
            process.stdin.close()  # cmd.exe ends at the end of its input.
            process.wait(10)

    def place(self, *names):
        """The place of a run that was given this atc, as far as the patterns need it."""
        return types.SimpleNamespace(atc=os.path.join("C:\\", "checks", *names), watcher=self.watcher)

    def start(self, line, watched=True, member=True):
        """A process with the command line `line`; (number, start time). `member`: of the job."""
        process = subprocess.Popen(line, executable=os.path.join(os.environ["SystemRoot"], "System32", "cmd.exe"),
                                   stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                   creationflags=subprocess.CREATE_NO_WINDOW)
        self.processes.append(process)
        if member:
            self.assertTrue(winproc._assign(winproc.JOB, int(process._handle)))
        if watched:
            self.watcher.add(process.pid)
        return process.pid, winproc.start_of(process.pid)

    def runs(self, key):
        return next(process for process in self.processes if process.pid == key[0]).poll() is None

    @staticmethod
    def lines(path, command):
        """How a check or VS Code, and how cmd.exe in the integrated terminal, start atc."""
        return ('"%s" %s' % (path, command) if " " in path else "%s %s" % (path, command), '"%s"  %s' % (path, command))

    @unittest.skipUnless(PROCESSES, "starts and ends real processes: only with --processes")
    def test_both_names_are_found_however_they_were_started(self):
        for names in (("atc.exe",), ("atc-dev.exe",), ("with space", "atc.exe"), ("with space", "atc-dev.exe"),
                      ("a+b (1)", "atc-dev.exe")):
            place = self.place(*names)
            for number in range(2):
                with self.subTest(atc=place.atc, terminal=bool(number)):
                    owner = self.start(self.lines(place.atc, self.OWNER)[number])
                    host = self.start(self.lines(place.atc, self.HOST)[number])
                    self.assertEqual(self.watcher.key(self.vscode.owner_of(place), 2), owner)
                    self.assertEqual(self.watcher.key(self.vscode.host_of(place), 2), host)
                    # Either of them would be seen if it were left, and is gone once it has ended.
                    self.assertEqual(set(self.watcher.alive(self.vscode.DEBUGGING)), {owner, host})
                    for key in (owner, host):
                        self.assertTrue(winproc.terminate(key))
                    common.until("the processes to end", lambda: not self.watcher.alive(self.vscode.DEBUGGING), 5)

    def test_nothing_else_is_taken_for_the_atc_of_the_run(self):
        for name in ("atc.exe", "atc-dev.exe"):
            place = self.place("run", name)
            other = "atc-dev.exe" if name == "atc.exe" else "atc.exe"
            for line in (r"C:\checks\elsewhere\%s %s" % (name, self.HOST),  # the same name, another file
                         r"C:\checks\run\%s %s" % (other, self.HOST),  # the other name
                         r"%s %s" % (name, self.HOST),  # which file is not told
                         r"C:\checks\run\stdio_probe.exe %s" % self.HOST,  # a stand-in for atc
                         r"C:\checks\run\my-%s %s" % (name, self.HOST),
                         r"%s.old %s" % (place.atc, self.HOST),
                         r"%s debugger adapter-hosts" % place.atc,
                         r"%s debugger state" % place.atc,
                         r"%s test B" % place.atc,
                         r"python.exe watch.py %s %s" % (place.atc, self.HOST),  # it only names atc
                         r'cmd.exe /d /q "echo %s %s"' % (place.atc, self.HOST)):
                for pattern in (self.vscode.host_of(place), self.vscode.owner_of(place)):
                    self.assertIsNone(re.search(pattern, line), line)
        # Names that only look like atc's are nothing of a debug session, in what is left either.
        for line in (r"C:\x\my-atc.exe debugger start A", r"C:\x\atc-developer.exe debugger start A",
                     r"C:\x\atc-dev.exe test A", r"C:\x\matc-dev.exe debugger start A"):
            self.assertIsNone(re.search(self.vscode.DEBUGGING, line), line)
        # What is left of the run is seen under both names, also an atc that the run was not given.
        for line in (r"atc.exe debugger state", r'"C:\a b\atc-dev.exe"  debugger start A', r"C:\x\atc-dev.exe debugger check"):
            self.assertIsNotNone(re.search(self.vscode.DEBUGGING, line), line)

    @unittest.skipUnless(PROCESSES, "starts and ends real processes: only with --processes")
    def test_only_the_process_of_the_run_is_ended(self):
        """What a check ends: the adapter host of the atc that the run was given, which the run
        started, in the job of the run, with the start time that was seen."""
        place = self.place("run", "atc-dev.exe")
        line = "%s %s" % (place.atc, self.HOST)
        host = self.start(line)
        # The same command line, but not started by the run: another run, or the user's own.
        foreign = self.start(line, watched=False, member=False)
        owner = self.start("%s %s" % (place.atc, self.OWNER), member=False)
        elsewhere = self.start(r"C:\checks\elsewhere\atc-dev.exe %s" % self.HOST, member=False)
        others = (foreign, owner, elsewhere)
        self.assertEqual(self.watcher.key(self.vscode.host_of(place), 2), host)
        self.assertNotIn(foreign, self.watcher.alive())
        # Not even its number and start time are enough outside of the job, also when it is one of
        # several, nor a number with another start time, nor anything without the job.
        for keys in ([foreign], [host, foreign], [(host[0], host[1] + 1)]):
            with self.assertRaises(NotOwned):
                winproc.terminate_all(keys)
        self.assertFalse(winproc.terminate((host[0], host[1] - 1)))
        job, winproc.JOB = winproc.JOB, None
        try:
            with self.assertRaises(NotOwned):
                winproc.terminate(host)
        finally:
            winproc.JOB = job
        self.assertTrue(self.runs(host) and all(map(self.runs, others)))
        self.assertTrue(winproc.terminate(self.watcher.key(self.vscode.host_of(place), 2)))
        common.until("the host to end", lambda: not self.runs(host), 5)
        self.assertTrue(all(map(self.runs, others)))

    @unittest.skipUnless(PROCESSES, "starts and ends real processes: only with --processes")
    def test_two_that_match_are_never_chosen_from(self):
        place = self.place("atc-dev.exe")
        keys = [self.start("%s %s" % (place.atc, self.HOST)) for _ in range(2)]
        with self.assertRaisesRegex(common.CheckError, "expected one process"):
            self.watcher.key(self.vscode.host_of(place), 2)
        self.assertTrue(all(map(self.runs, keys)))

    def test_an_atc_of_another_name_is_refused(self):
        """What is left of a run is looked for by name: a run with a name that would not be seen does
        not start."""
        join, argv = winproc.join_job, sys.argv
        called = []
        try:
            winproc.join_job = lambda: called.append("the run went on")
            for name in ("atc", "my-atc.exe", "atc-dev2.exe", "stdio_probe.exe"):
                sys.argv = ["vscode.py", "--atc", os.path.join(tempfile.gettempdir(), name), "no_such_check"]
                with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit) as ended:
                    self.vscode.main()
                self.assertEqual(ended.exception.code, 2)
                self.assertIn("--atc must name an atc.exe or an atc-dev.exe", err.getvalue())
        finally:
            winproc.join_job, sys.argv = join, argv
        self.assertEqual(called, [])


if __name__ == "__main__":
    unittest.main(argv=[argument for argument in sys.argv if argument != "--processes"], verbosity=2)
