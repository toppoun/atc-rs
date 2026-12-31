"""Checks that the tools in this directory end, pause, and signal nothing that is not proven to be of
their run, without any real process (DBG3_C_PROCESS_SAFETY_DESIGN.md 6).

Usage: python3 -B tools/debugger-check/safety_check.py   (Windows: python -B tools\\debugger-check\\safety_check.py)

Before anything else, every operation on processes is taken away from this Python process for good
(`no_processes.take_away`), so nothing here can start, end, pause, or signal one, and no number of a
real process is ever read. The decisions (`ownership.py`) are checked on tables of made-up facts. The
gates (`winproc.py`, only on Windows; `macproc.py`), `Watcher`, `Place.close`, and the runners of
`vscode.py` and `check.py` run on made-up processes behind the calls of the system: what matters is
which operations get there, and that it is none when one process of several is not proven. The last
part reads the sources: every place that operates on a process is listed, and a new one fails here
until it is judged.
"""
import ast
import contextlib
import ctypes
import glob
import io
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import types
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import no_processes  # noqa: E402

no_processes.take_away()  # First of all, and never given back.

import check  # noqa: E402
import common  # noqa: E402
import macproc  # noqa: E402
import ownership  # noqa: E402
import vscode  # noqa: E402
from ownership import GONE, OWNED, REFUSED, NotOwned  # noqa: E402

if common.WINDOWS:
    import winproc

ME = os.getpid()
# Made-up numbers of processes of the run, and of the user: none can be this one, whose number is real.
MINE, MINE_TOO, SPARE, USERS, USERS_TOO = (number + (4 if number == ME else 0) for number in (100004, 100024, 100044,
                                                                                         100064, 100084))
RUN = (ME, 1000)


def setUpModule():
    global TEMPORARY
    TEMPORARY = tempfile.mkdtemp(prefix="asc-")
    tempfile.tempdir = TEMPORARY


def tearDownModule():
    tempfile.tempdir = None
    shutil.rmtree(TEMPORARY, ignore_errors=True)


class Decisions(unittest.TestCase):
    """`ownership.py`: facts in, a decision out."""

    def test_keys_that_are_refused_whatever_the_system_says(self):
        for key, run, allowed in (
                ((MINE, 1000), RUN, True),
                ((MINE, 1001), RUN, True),
                ((MINE, 999), RUN, False),  # It ran before this run: the user's programs.
                ((ME, 1000), RUN, False), ((ME, 2000), RUN, False),  # The run itself.
                ((0, 2000), RUN, False), ((1, 2000), RUN, False), ((-1, 2000), RUN, False), ((-MINE, 2000), RUN, False),
                ((None, 2000), RUN, False), ((str(MINE), 2000), RUN, False), ((float(MINE), 2000), RUN, False),
                ((True, 2000), RUN, False),
                ((MINE, None), RUN, False), ((MINE, 0), RUN, False), ((MINE, True), RUN, False),
                ((MINE, "2000"), RUN, False),
                ((MINE, 2000), None, False), ((MINE, 2000), (ME, None), False)):
            with self.subTest(key=key, run=run):
                self.assertEqual(ownership.refused_key(key, run) is None, allowed)

    def test_start_times_of_macos(self):
        run = (ME, "Tue Dec 23 13:17:43 2026")
        for start, allowed in (("Tue Dec 23 13:17:43 2026", True), ("Tue Dec 23 13:17:44 2026", True),
                               ("Thu Jan 1 00:00:00 2027", True), ("Tue Dec 23 13:17:42 2026", False),
                               ("Sat Dec 5 14:00:00 2026", False), ("", False), ("yesterday", False), (5, False)):
            with self.subTest(start=start):
                self.assertEqual(ownership.refused_key((MINE, start), run) is None, allowed)

    def test_windows(self):
        key, proven = (MINE, 2000), dict(start=2000, ended=False, member=True)
        for name, job, facts, expected in (
                ("proven", True, {}, OWNED),
                ("no job", False, {}, REFUSED), ("a job that is not known", None, {}, REFUSED),
                ("a job in place of the answer", 77, {}, REFUSED),
                ("outside of the job", True, {"member": False}, REFUSED),
                ("membership not told", True, {"member": None}, REFUSED),
                ("a value in place of the answer", True, {"member": 1}, REFUSED),
                ("no such process", True, {"error": 87, "start": None}, GONE),
                ("access denied", True, {"error": 5, "start": None}, REFUSED),
                ("another error", True, {"error": 6, "start": None}, REFUSED),
                ("no error code", True, {"error": 0, "start": None}, REFUSED),
                ("number used again", True, {"start": 2001}, GONE),
                ("number used again, by one in the job", True, {"start": 2001, "member": True}, GONE),
                ("older than what was seen", True, {"start": 1999}, REFUSED),
                ("start not told", True, {"start": None}, REFUSED),
                ("ended", True, {"ended": True}, GONE), ("ended, no membership", True, {"ended": True, "member": None}, GONE),
                ("end not told", True, {"ended": None}, REFUSED)):
            with self.subTest(name):
                verdict, reason = ownership.judge_windows(key, RUN, job, **{**proven, **facts})
                self.assertEqual(verdict, expected)
                self.assertEqual(reason is not None, expected == REFUSED)
        # Without a job, nothing that the system says of the process matters.
        for facts in ({}, {"error": 87}, {"ended": True}, {"start": 2001}):
            self.assertEqual(ownership.judge_windows(key, RUN, False, **{**proven, **facts})[0], REFUSED)
        # A member of the job that ran before the run is refused all the same.
        self.assertEqual(ownership.judge_windows((MINE, 999), RUN, True, **{**proven, "start": 999})[0], REFUSED)

    def test_macos(self):
        early, start, late = ("Tue Dec 23 13:17:4%d 2026" % second for second in (0, 5, 9))
        run, key = (ME, early), (MINE, start)
        table = {(1, early): (0, "launchd", False), (SPARE, early): (1, "shell", False), run: (SPARE, "tool", False),
                 key: (ME, "atc", False), (MINE_TOO, start): (MINE, "lldb-dap", False),
                 (USERS, start): (1, "the user's", False)}
        for name, asked, changes, held, expected in (
                ("a child that is held", key, {}, True, OWNED),
                ("a child that is not held", key, {}, None, REFUSED),
                ("a child that ended meanwhile", key, {}, False, GONE),
                ("a descendant of a child", (MINE_TOO, start), {}, None, REFUSED),
                ("a process of the user", (USERS, start), {}, None, REFUSED),
                ("held, with another parent", key, {key: (1, "atc", False)}, True, REFUSED),
                ("ended, not waited for", key, {key: (ME, "atc", True)}, True, GONE),
                ("not in the table", (USERS_TOO, start), {}, None, GONE),
                ("held, but not in the table", (USERS_TOO, start), {}, True, REFUSED),
                ("number used again", (MINE_TOO, early), {}, None, GONE),
                ("older than what was seen", (MINE_TOO, late), {}, None, REFUSED),
                ("an ancestor", (SPARE, early), {}, True, REFUSED),
                ("the run", run, {}, True, REFUSED)):
            with self.subTest(name):
                verdict, reason = ownership.judge_child(asked, run, {**table, **changes}, held)
                self.assertEqual(verdict, expected, reason)
        self.assertEqual(ownership.judge_child(key, None, {}, True)[0], REFUSED)  # `ps` failed.

    def test_ancestors(self):
        table = {(5, "s"): (4, "", False), (4, "s"): (3, "", False), (3, "s"): (4, "", False), (9, "s"): (5, "", False)}
        self.assertEqual(ownership.ancestors(table, 5), {4, 3})
        self.assertEqual(ownership.ancestors(table, 77), set())

    def test_a_refusal_tells_no_command_line_and_stays_short(self):
        error = NotOwned("ending it", [((number, 1), "why") for number in range(300)])
        self.assertLess(len(str(error)), 300)
        self.assertIn("and 295 more", str(error))
        self.assertFalse(isinstance(error, (common.CheckError, OSError)))


class FakeWindows:
    """Made-up processes behind the calls of the system that `winproc.py` makes. `operations` are the
    ones that reached a process."""

    def __init__(self, **processes):
        # {number: start, member of the job of the run, ended, error of OpenProcess}
        self.processes = {}
        self.handles, self.operations, self.jobs, self.asked = {}, [], set(), []
        self.next = 500
        self.run_start = RUN[1]
        self.during = None

    def add(self, pid, start=2000, parent=ME, **facts):
        self.processes[pid] = {"start": start, "member": True, "ended": False, "error": None, "parent": parent,
                               "refuses": False, **facts}
        return pid, start

    def table(self):
        return {(pid, facts["start"]): (facts["parent"], "command of %d" % pid, False)
                for pid, facts in list(self.processes.items()) if not facts["ended"]}

    def _new(self):
        self.next += 4
        return self.next

    def open(self, access, inherit, pid):
        facts = self.processes.get(pid)
        error = 87 if facts is None else facts["error"]
        if error is not None:
            ctypes.set_last_error(error)
            return None
        handle = self._new()
        self.handles[handle] = pid
        return handle

    def close(self, handle):
        self.jobs.discard(handle)
        self.handles.pop(handle, None)
        return 1

    def times(self, handle, created, *others):
        start = self.run_start if handle == -1 else self.processes[self.handles[handle]]["start"]
        if start is None:
            return 0
        created._obj.low, created._obj.high = start & 0xFFFFFFFF, start >> 32
        return 1

    def wait(self, handle, milliseconds):
        return {True: 0, False: 0x102, None: 0xFFFFFFFF}[self.processes[self.handles[handle]]["ended"]]

    def in_job(self, handle, job, member):
        self.asked.append(job)
        # Without a job, the system answers for any job: true for about everything on a desktop.
        found = True if job is None else self.processes[self.handles[handle]]["member"] if job in self.jobs else None
        member._obj.value = bool(found)
        return 0 if found is None else 1

    def operation(self, name, result):
        def operate(handle, *arguments):
            pid = self.handles[handle]  # KeyError: the handle was closed before it was used.
            if self.during:
                self.during(name, pid)
            if self.processes[pid]["refuses"]:
                return 1 - result
            self.operations.append((name, pid))
            if name == "terminate":
                self.processes[pid]["ended"] = True
            return result
        return operate

    def make_job(self, *arguments):
        job = self._new()
        self.jobs.add(job)
        return job

    def patches(self):
        stand_ins = {"_open": self.open, "_close": self.close, "_times": self.times, "_wait": self.wait,
                     "_in_job": self.in_job, "_current": lambda: -1, "_create_job": self.make_job,
                     "_set_job": lambda *arguments: 1, "_assign": lambda *arguments: 1,
                     "_terminate": self.operation("terminate", 1), "_suspend": self.operation("suspend", 0),
                     "_resume": self.operation("resume", 0), "table": self.table, "JOB": None, "_made": set()}
        return [mock.patch.object(winproc, name, value) for name, value in stand_ins.items()]


class Faked(unittest.TestCase):
    """Everything that got to a real operation, although it was taken away, fails the test."""

    def setUp(self):
        no_processes.calls.clear()
        self.patch(common.Watcher, "SETTLE", 0.3)

    def tearDown(self):
        self.assertEqual(no_processes.calls, [])

    def patch(self, where, name, value, **options):
        patch = mock.patch.object(where, name, value, **options)
        patch.start()
        self.addCleanup(patch.stop)

    def use_windows(self):
        self.system = FakeWindows()
        for patch in self.system.patches():
            patch.start()
            self.addCleanup(patch.stop)
        return self.system

    def use_macos(self):
        """The paths of macOS, on either system, with a made-up table and children."""
        self.system = FakeMac()
        self.patch(common, "WINDOWS", False)
        self.patch(vscode, "WINDOWS", False)
        self.patch(common, "macproc", macproc, create=True)
        self.patch(vscode, "macproc", macproc, create=True)
        self.patch(macproc, "table", self.system.table)
        self.patch(macproc, "_held", {})
        for name, number in (("SIGKILL", 9), ("SIGSTOP", 17), ("SIGCONT", 19)):
            if not hasattr(signal, name):
                self.patch(signal, name, number, create=True)
        return self.system

    def run_main(self, main, arguments):
        """(exit code or "Ctrl+C", what was printed)."""
        out = io.StringIO()
        with mock.patch.object(sys, "argv", ["tool", *arguments]), contextlib.redirect_stdout(out):
            try:
                code = main()
            except KeyboardInterrupt:
                code = "Ctrl+C"
        return code, out.getvalue()


@unittest.skipUnless(common.WINDOWS, "Windows only: winproc.py")
class WindowsGate(Faked):
    def setUp(self):
        super().setUp()
        self.use_windows()

    def test_nothing_is_done_without_a_job_of_the_run(self):
        key = self.system.add(MINE)
        for job in (None, 4242):  # None made, or a job that this run did not make.
            self.system.jobs.add(4242)
            with mock.patch.object(winproc, "JOB", job):
                for operate in (winproc.terminate, winproc.suspend, winproc.resume, winproc.standard_handles,
                                lambda key: winproc.terminate_all([key])):
                    with self.assertRaisesRegex(NotOwned, "no job of its own"):
                        operate(key)
        self.assertEqual((self.system.operations, self.system.handles), ([], {}))
        # The system was never asked about "any job" either.
        self.assertEqual(self.system.asked, [])
        # Nothing to end needs no proof: a run that started nothing.
        self.assertEqual(winproc.terminate_all([]), [])

    def test_the_job_of_the_run_and_only_until_it_is_closed(self):
        key = self.system.add(MINE)
        winproc.join_job()
        self.assertTrue(winproc.suspend(key) and winproc.resume(key) and winproc.terminate(key))
        self.assertEqual(self.system.operations, [("suspend", MINE), ("resume", MINE), ("terminate", MINE)])
        self.assertEqual(self.system.handles, {})
        # It has ended: nothing more is done, and that is no refusal.
        self.assertFalse(winproc.suspend(key) or winproc.resume(key) or winproc.terminate(key))
        other = self.system.add(MINE_TOO)
        winproc.close_job(winproc.JOB)
        with self.assertRaises(NotOwned):
            winproc.terminate(other)
        self.assertEqual(len(self.system.operations), 3)

    def test_joining_that_fails_leaves_no_job(self):
        key = self.system.add(MINE)
        for name in ("_create_job", "_set_job", "_assign"):
            with self.subTest(name), mock.patch.object(winproc, name, lambda *arguments: 0):
                with self.assertRaises(OSError):
                    winproc.join_job()
                self.assertEqual((winproc.JOB, winproc._made), (None, set()))
                with self.assertRaises(NotOwned):
                    winproc.terminate(key)
        self.assertEqual(self.system.operations, [])

    def test_one_that_is_not_proven_stops_all(self):
        """Whatever is wrong with one of the processes, wherever it stands, and also when most are the
        run's: none is ended."""
        for name, facts in (("the user's", {"member": False}), ("not told", {"member": None}), ("denied", {"error": 5}),
                            ("before the run", {"start": 900}), ("no start time", {"start": None}),
                            ("no word of its end", {"ended": None})):
            for place in range(3):
                with self.subTest(name, place=place):
                    self.system.processes.clear()
                    keys = [self.system.add(MINE), self.system.add(MINE_TOO)]
                    _, start = self.system.add(USERS, **facts)
                    keys.insert(place, (USERS, start or 2000))
                    winproc.join_job()
                    with self.assertRaises(NotOwned) as refused:
                        winproc.terminate_all(keys)
                    self.assertEqual([key[0] for key, _ in refused.exception.refusals], [USERS])
                    self.assertEqual((self.system.operations, self.system.handles), ([], {}))
        # Those that have ended, or whose number another process has now, stop nothing and are not touched.
        self.system.processes.clear()
        keys = [self.system.add(MINE), self.system.add(MINE_TOO, ended=True), (SPARE, 2000), (USERS, 2000)]
        self.system.add(USERS, start=3000, member=False)
        self.assertEqual(winproc.terminate_all(keys + keys), [])
        self.assertEqual((self.system.operations, self.system.handles), ([("terminate", MINE)], {}))

    def test_all_are_proven_before_the_first_is_ended_with_the_same_handles(self):
        winproc.join_job()
        keys = [self.system.add(MINE), self.system.add(MINE_TOO)]
        seen = []
        self.system.during = lambda name, pid: seen.append(sorted(self.system.handles.values()))
        self.assertEqual(winproc.terminate_all(keys), [])
        self.assertEqual(seen, [sorted((MINE, MINE_TOO))] * 2)

    def test_ctrl_c_and_failures_on_the_way(self):
        winproc.join_job()
        keys = [self.system.add(MINE), self.system.add(MINE_TOO), self.system.add(SPARE)]

        def interrupt(name, pid):
            if pid == MINE_TOO:
                raise KeyboardInterrupt

        self.system.during = interrupt
        with self.assertRaises(KeyboardInterrupt):
            winproc.terminate_all(keys)
        self.assertEqual((self.system.operations, self.system.handles), ([("terminate", MINE)], {}))
        # While they are proven: nothing was ended.
        with mock.patch.object(winproc, "_wait", side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
            winproc.terminate_all(keys)
        self.assertEqual((len(self.system.operations), self.system.handles), (1, {}))
        # The system refuses to end one that is proven: the others are ended, and it is told.
        self.system.during = None
        self.system.processes[MINE_TOO]["refuses"] = True
        self.assertEqual(winproc.terminate_all(keys), [(MINE_TOO, 2000)])
        self.assertEqual(self.system.operations, [("terminate", MINE), ("terminate", SPARE)])


class FakeChild:
    """A made-up child of the run, as `subprocess.Popen` gives it."""

    def __init__(self, system, pid):
        self.system, self.pid, self.returncode = system, pid, None

    def poll(self):
        if self.returncode is None and self.system.processes[self.pid]["ended"]:
            self.returncode = -9
        return self.returncode

    def send_signal(self, number):
        if self.poll() is None:
            if self.system.during:
                self.system.during(number, self.pid)
            self.system.signals.append((number, self.pid))
            if number == 9:
                self.system.processes[self.pid]["ended"] = True


class FakeMac:
    START = "Tue Dec 23 13:17:45 2026"

    def __init__(self):
        self.processes, self.signals, self.during = {}, [], None
        self.add(ME, start="Tue Dec 23 13:17:43 2026", parent=1)

    def add(self, pid, start=START, parent=ME, held=False):
        self.processes[pid] = {"start": start, "parent": parent, "ended": False}
        if held:
            macproc.hold(FakeChild(self, pid))
        return pid, start

    def table(self):
        return {(pid, facts["start"]): (facts["parent"], "command of %d" % pid, facts["ended"])
                for pid, facts in list(self.processes.items())}


class MacGate(Faked):
    def setUp(self):
        super().setUp()
        self.use_macos()

    def test_only_a_child_that_is_held(self):
        child = self.system.add(MINE, held=True)
        self.assertTrue(macproc.signal_exact(child, 17) and macproc.signal_exact(child, 19))
        self.assertEqual(self.system.signals, [(17, MINE), (19, MINE)])
        for key in (self.system.add(MINE_TOO, parent=MINE), self.system.add(USERS, parent=1),  # descendant, user's
                    self.system.add(SPARE),  # says that this run is its parent, but the run holds no such child
                    (ME, "Tue Dec 23 13:17:43 2026"), (0, FakeMac.START), (-1, FakeMac.START), (1, FakeMac.START),
                    (-MINE, FakeMac.START), (str(MINE), FakeMac.START), (MINE, "Tue Dec 23 13:17:46 2026")):
            for number in (9, 17, 19):
                with self.subTest(key=key, number=number), self.assertRaises(NotOwned):
                    macproc.signal_exact(key, number)
        self.assertEqual(len(self.system.signals), 2)
        self.assertTrue(macproc.signal_exact(child, 9))
        self.assertFalse(macproc.signal_exact(child, 9))  # It has ended, which is no refusal.
        self.assertEqual(self.system.signals[2:], [(9, MINE)])

    def test_a_number_that_is_used_again_after_a_child_was_waited_for(self):
        old = self.system.add(MINE, held=True)
        self.system.processes[MINE]["ended"] = True
        macproc._held[MINE].poll()
        new = self.system.add(MINE, start="Tue Dec 23 13:18:00 2026", parent=1)
        self.assertFalse(macproc.signal_exact(old, 9))
        with self.assertRaises(NotOwned):
            macproc.signal_exact(new, 9)
        self.assertEqual(self.system.signals, [])

    def test_one_that_is_not_proven_stops_all(self):
        mine = [self.system.add(pid, held=True) for pid in (MINE, MINE_TOO)]
        foreign = self.system.add(USERS, parent=1)
        for keys in ([foreign, *mine], [mine[0], foreign, mine[1]], [*mine, foreign]):
            with self.assertRaises(NotOwned) as refused:
                macproc.signal_all(keys, 9)
            self.assertEqual([key for key, _ in refused.exception.refusals], [foreign])
        self.assertEqual(self.system.signals, [])
        self.assertEqual(macproc.signal_all(mine, 9), [])
        self.assertEqual(self.system.signals, [(9, MINE), (9, MINE_TOO)])

    def test_a_process_table_that_cannot_be_read(self):
        child = self.system.add(MINE, held=True)
        with mock.patch.object(macproc, "table", dict), self.assertRaises(NotOwned):
            macproc.signal_exact(child, 9)
        with mock.patch.object(macproc, "table", side_effect=OSError), self.assertRaises(OSError):
            macproc.signal_exact(child, 9)
        self.assertEqual(self.system.signals, [])
        self.assertEqual(macproc.signal_all([], 9), [])

    def test_a_signal_that_the_system_refuses(self):
        keys = [self.system.add(pid, held=True) for pid in (MINE, MINE_TOO)]

        def refuse(number, pid):
            if pid == MINE:
                raise PermissionError(1, "Operation not permitted")

        self.system.during = refuse
        self.assertEqual(macproc.signal_all(keys, 9), [keys[0]])
        self.assertEqual(self.system.signals, [(9, MINE_TOO)])
        self.assertFalse(macproc.signal_exact(keys[0], 9))

    def test_the_process_table(self):
        lines = ("  501     1 Ss   Tue Dec  8 09:00:00 2026     /sbin/one -a  b\n"
                 "  777   501 Z    Tue Dec 23 13:17:45 2026     (two)\nshort line\n")
        self.assertEqual(macproc.parsed(lines), {(501, "Tue Dec 8 09:00:00 2026"): (1, "/sbin/one -a  b", False),
                                                 (777, "Tue Dec 23 13:17:45 2026"): (501, "(two)", True)})


class Closing:
    """`Watcher.kill_all` and `Place.close`: what they do to processes, which places stay, and that a
    refusal never takes the place of what ends a check. Run for both systems (below)."""

    def done(self):
        """The processes that were ended, in order."""
        return [entry[1] for entry in (self.system.operations if self.windows else self.system.signals)
                if entry[0] in ("terminate", 9)]

    def place(self, *seen):
        """A real place whose watcher takes the processes `seen` for its own."""
        place = common.Place("atc")
        self.addCleanup(place.watcher.close)
        with place.watcher.lock:
            place.watcher.seen.update({key: "seen" for key in seen})
        return place

    def close(self, place):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            place.close()
        return out.getvalue()

    def mine(self, pid=MINE):
        return self.system.add(pid) if self.windows else self.system.add(pid, held=True)

    def foreign(self, pid=USERS):
        return self.system.add(pid, parent=1, **({"member": False} if self.windows else {}))

    def test_a_run_that_left_nothing_or_only_its_own(self):
        place = self.place()
        text = self.close(place)
        self.assertEqual((self.done(), text, place.unended, os.path.exists(place.root)), ([], "", None, False))
        place = self.place(self.mine(), self.mine(MINE_TOO))
        text = self.close(place)
        self.assertEqual(self.done(), [MINE, MINE_TOO])
        self.assertEqual((text, place.unended, os.path.exists(place.root)), ("", None, False))

    def test_a_watcher_that_takes_everything_for_its_own(self):
        """What the incident of 2026-12-23 came down to, as data: the watcher holds every process there
        is. With the job of the run or without one, nothing is ended."""
        for job in ("with a job", "without") if self.windows else ("",):
            with self.subTest(job):
                if job == "without":
                    winproc.close_job(winproc.JOB)
                    winproc.JOB = None
                self.system.add(ME, start=RUN[1] if self.windows else "Tue Dec 23 13:17:43 2026", parent=1)
                keys = [self.mine(), self.mine(MINE_TOO)]
                keys += [self.foreign(USERS + 4000 + 4 * number) for number in range(300)]
                # Those that ran before the run, as the user's programs mostly do.
                for key in keys[-100:]:
                    early = 5 if self.windows else "Tue Dec 1 08:00:00 2026"
                    self.system.processes[key[0]]["start"] = early
                place = self.place(*[(pid, facts["start"]) for pid, facts in self.system.processes.items()])
                text = self.close(place)
                self.assertEqual(self.done(), [])
                self.assertIn("was refused, and nothing was done", place.unended)
                self.assertIn("warning: processes that the run started may still run: ", text)
                self.assertIn("kept for the processes that were not ended: " + place.root, text)
                self.assertNotIn("command of", text)  # No command line of the user's.
                self.assertTrue(os.path.isdir(place.root))

    def test_one_foreign_process_among_the_own(self):
        place = self.place(self.mine(), self.foreign(), self.mine(MINE_TOO))
        place.keep = True  # The older protection stays as it is.
        text = self.close(place)
        self.assertEqual(self.done(), [])
        self.assertIn("process %d: " % USERS, place.unended)
        self.assertIn("kept until the system restarts: " + place.root, text)
        self.assertIn("also kept for the processes that were not ended: " + place.root, text)
        self.assertTrue(os.path.isdir(place.root))

    def test_one_that_is_not_proven_but_ends_by_itself(self):
        common.Watcher.SETTLE = 5
        own, foreign = self.mine(), self.foreign()
        place = self.place(own, foreign)
        looks = []
        alive = place.watcher.alive

        def later(*arguments):
            looks.append(1)
            if len(looks) == 2:
                self.system.processes[USERS]["ended"] = True
            return alive(*arguments)

        place.watcher.alive = later
        self.close(place)
        self.assertEqual(self.done(), [MINE])
        self.assertEqual((place.unended, os.path.exists(place.root)), (None, False))

    def test_spared_processes(self):
        own, spared = self.mine(), self.mine(MINE_TOO)
        place = self.place(own, spared)
        self.assertEqual(place.watcher.kill_all_but(MINE_TOO), [])
        self.assertEqual(self.done(), [MINE])

    def test_processes_that_cannot_be_ended_or_looked_at(self):
        own = self.mine()

        def refuse(what, pid):
            raise PermissionError(1, "no")

        if self.windows:
            self.system.processes[MINE]["refuses"] = True
        else:
            self.system.during = refuse
        place = self.place(own)
        self.close(place)
        self.assertIn("the system did not end process(es) %d" % MINE, place.unended)
        self.assertTrue(os.path.isdir(place.root))
        place = self.place()
        place.watcher.alive = mock.Mock(side_effect=OSError("the table cannot be read"))
        text = self.close(place)
        self.assertEqual(place.unended, "what of the run still runs is not known: OSError")
        self.assertIn(place.root, text)
        self.assertTrue(os.path.isdir(place.root))

    def test_closers_that_fail_and_ctrl_c_while_closing(self):
        place = self.place(self.mine())
        place.closers += [mock.Mock(side_effect=OSError), mock.Mock(side_effect=NotOwned("x", []))]
        self.close(place)
        self.assertEqual(self.done(), [MINE])
        self.assertFalse(os.path.exists(place.root))
        for where in ("closer", "ending"):
            place = self.place()
            if where == "closer":
                place.closers.append(mock.Mock(side_effect=KeyboardInterrupt))
            else:
                place.watcher.alive = mock.Mock(side_effect=KeyboardInterrupt)
            out = io.StringIO()
            with contextlib.redirect_stdout(out), self.assertRaises(KeyboardInterrupt):
                place.close()
            self.assertIn("the end of the run was interrupted", out.getvalue())
            self.assertTrue(os.path.isdir(place.root))
            self.assertFalse(place.watcher.thread.is_alive())

    def test_a_start_that_is_interrupted(self):
        for error, stays in ((FileNotFoundError, False), (KeyboardInterrupt, True)):
            place = self.place()
            with mock.patch.object(subprocess, "Popen", side_effect=error), self.assertRaises(error):
                place.start()
            self.close(place)
            self.assertEqual((place.watcher.launching, bool(place.unended), os.path.exists(place.root)),
                             (stays, stays, stays))
        # Made, but interrupted before the run remembered it.
        place = self.place()
        with mock.patch.object(subprocess, "Popen", lambda *arguments, **named: types.SimpleNamespace(pid=MINE)), \
                mock.patch.object(place.watcher, "add", side_effect=KeyboardInterrupt), \
                self.assertRaises(KeyboardInterrupt):
            place.start()
        self.assertIn("may have been started", self.close(place) + place.unended)
        self.assertTrue(os.path.exists(place.root))

    def test_a_place_that_cannot_be_made_has_started_nothing(self):
        with mock.patch.object(common.Place, "configure", side_effect=OSError), self.assertRaises(OSError):
            common.Place("atc")
        self.assertEqual(self.done(), [])

    def test_a_process_that_a_file_names(self):
        own, foreign = self.mine(), self.foreign()
        place = self.place(own)
        self.assertEqual(place.watcher.recorded(MINE), own)
        for pid in (USERS, str(MINE), float(MINE), None, True, -1, 0, {}, ME):
            with self.subTest(pid=pid), self.assertRaises(common.CheckError):
                place.watcher.recorded(pid)
        self.close(place)


@unittest.skipUnless(common.WINDOWS, "Windows only: winproc.py")
class ClosingOnWindows(Closing, Faked):
    windows = True

    def setUp(self):
        super().setUp()
        self.use_windows()
        winproc.join_job()


class ClosingOnMacos(Closing, Faked):
    windows = False

    def setUp(self):
        super().setUp()
        self.use_macos()

    def test_the_children_are_continued_first(self):
        """So that a halted adapter host can still end the debugger, which the run may not."""
        place = self.place(self.mine())
        place.closers.append(lambda: self.system.signals.append("the closers"))
        self.close(place)
        self.assertEqual(self.system.signals, [(19, MINE), "the closers", (9, MINE)])


class Runners:
    """`main` of vscode.py and check.py: a refusal fails the check, stops the run, and hides nothing.
    Run for vscode.py on both systems and for check.py (below)."""

    def run_checks(self, checks, *arguments):
        """Runs made-up checks. `checks`: {name: function of the place}."""
        self.places = []

        def with_place(function):
            def run(place, options=None):
                self.places.append(place)
                return function(place)
            return run

        checks = {name: with_place(function) for name, function in checks.items()}
        names = arguments or tuple(checks)
        if self.windows:
            self.patch(vscode, "WINDOWS_CHECKS", checks)
            return self.run_main(vscode.main, ["--atc", os.path.join(TEMPORARY, "atc.exe"), *names])
        self.patch(self.tool, "CHECKS", checks)
        return self.run_main(self.tool.main, ["--atc", "atc", *names])

    def leave(self, place, foreign=True):
        """The check leaves a process of the run, and the watcher also holds one of the user."""
        keys = [self.system.add(MINE) if self.windows else self.system.add(MINE, held=True)]
        if foreign:
            keys.append(self.system.add(USERS, parent=1, **({"member": False} if self.windows else {})))
        with place.watcher.lock:
            place.watcher.seen.update({key: "seen" for key in keys})

    def ended(self):
        return [entry for entry in (self.system.operations if self.windows else self.system.signals)
                if entry[0] in ("terminate", 9)]

    def test_checks_that_pass(self):
        code, text = self.run_checks({"one": lambda place: self.leave(place, foreign=False), "two": lambda place: None})
        self.assertEqual(code, 0, text)
        self.assertIn("2 of 2 checks passed", text)
        self.assertEqual([entry[1] for entry in self.ended()], [MINE])
        self.assertFalse(any(os.path.exists(place.root) for place in self.places))

    def test_a_check_whose_processes_are_not_ended_fails_and_stops_the_run(self):
        code, text = self.run_checks({"zero": lambda place: None, "one": self.leave, "two": lambda place: None})
        self.assertEqual((code, len(self.places), self.ended()), (1, 2, []), text)
        self.assertIn("1 of 3 checks passed", text)
        self.assertIn("stopped here, not run: two", text)
        self.assertRegex(text, r"one +\d+\.\ds  FAILED: ending it|one +\d+\.\ds  FAILED: signal 9")
        self.assertTrue(os.path.isdir(self.places[1].root))

    def test_what_ends_the_check_is_never_hidden(self):
        def fail(error):
            def run(place):
                self.leave(place)
                raise error
            return run

        code, text = self.run_checks({"one": fail(KeyboardInterrupt()), "two": lambda place: None})
        self.assertEqual((code, len(self.places), self.ended()), ("Ctrl+C", 1, []), text)
        self.assertNotIn("checks passed", text)
        self.assertIn("kept for the processes that were not ended: " + self.places[0].root, text)
        self.assertTrue(os.path.isdir(self.places[0].root))
        code, text = self.run_checks({"one": fail(common.CheckError("the reason of the check"))})
        self.assertEqual((code, self.ended()), (1, []))
        self.assertIn("the reason of the check", text)
        self.assertIn("was refused, and nothing was done", text)
        if self.tool is vscode:
            code, text = self.run_checks({"one": fail(common.Inconclusive("undecided"))})
            self.assertEqual(code, 1)
            self.assertIn("undecided", text)
            self.assertIn("0 of 1 checks passed\n", text)  # Failed, no longer inconclusive.

    def test_an_operation_that_is_refused_within_a_check(self):
        def refused(place):
            key = self.system.add(USERS, parent=1, **({"member": False} if self.windows else {}))
            if self.windows:
                winproc.terminate(key)
            else:
                macproc.signal_exact(key, 9)

        code, text = self.run_checks({"one": refused, "two": lambda place: None})
        # Nothing of the run is left, so the run goes on, but the place of the refusal stays.
        self.assertEqual((code, len(self.places), self.ended()), (1, 2, []), text)
        self.assertIn("NotOwned", text)
        self.assertIn("1 of 2 checks passed", text)
        self.assertIn("kept for an operation on a process that was refused: " + self.places[0].root, text)
        self.assertEqual([os.path.exists(place.root) for place in self.places], [True, False])


@unittest.skipUnless(common.WINDOWS, "Windows only: winproc.py")
class RunnerOfVscodeOnWindows(Runners, Faked):
    tool, windows = vscode, True

    def setUp(self):
        super().setUp()
        self.use_windows()

    def test_a_paused_process_and_what_ends_the_block(self):
        winproc.join_job()
        key = self.system.add(MINE)
        place = types.SimpleNamespace(held=[])
        place.hold = place.held.append
        with vscode.suspended(place, key):
            self.assertEqual(self.system.operations, [("suspend", MINE)])
        self.assertEqual(self.system.operations, [("suspend", MINE), ("resume", MINE)])
        for error in (KeyboardInterrupt, common.CheckError):
            self.system.processes[MINE].update(member=True)
            out = io.StringIO()
            with contextlib.redirect_stdout(out), self.assertRaises(error), vscode.suspended(place, key):
                self.system.processes[MINE].update(member=False)  # It cannot be proven any more.
                raise error
            self.assertIn("a paused process of the run was not continued", out.getvalue())
        self.assertEqual(place.held, [common.REFUSAL] * 2)
        self.assertEqual([name for name, _ in self.system.operations].count("resume"), 1)
        # Without anything else that ends the block, the refusal does.
        self.system.processes[MINE].update(member=True)
        with self.assertRaises(NotOwned), vscode.suspended(place, key):
            self.system.processes[MINE].update(member=False)


class RunnerOfVscodeOnMacos(Runners, Faked):
    tool, windows = vscode, False

    def setUp(self):
        super().setUp()
        self.use_macos()

    def test_checks_that_signal_a_descendant_are_never_begun(self):
        self.patch(self.tool, "REFUSED", ["one"])
        made_up = {"one": lambda place: None, "two": lambda place: None}
        code, text = self.run_checks(made_up, "one", "two")
        self.assertEqual((code, len(self.places)), (1, 1), text)
        self.assertIn("REFUSED", text)
        self.assertIn("1 of 2 checks passed", text)
        # By default and with --all, they are named as not run.
        code, text = self.run_checks(made_up, "--all")
        self.assertEqual((code, len(self.places)), (0, 1), text)
        self.assertRegex(text, r"not run \(refused[^\n]*: one")
        self.assertIn("1 of 1 checks passed", text)


class RunnerOfCheck(RunnerOfVscodeOnMacos):
    tool = check

    def setUp(self):
        super().setUp()
        self.patch(sys, "platform", "darwin")
        self.patch(shutil, "which", lambda name: name)


class Sources(unittest.TestCase):
    """Every place in the tools that operates on a process. One that is not listed fails: judge first
    whether it is a child that is held (`Popen`), or goes through `winproc.py` or `macproc.py`."""

    # What ends, pauses, continues, or signals.
    NAMES = {"kill", "killpg", "terminate", "terminate_all", "send_signal", "suspend", "resume", "signal_exact",
             "signal_all", "continue_held", "kill_all", "kill_all_but", "_terminate", "_suspend", "_resume",
             "raise_signal", "pthread_kill", "system", "startfile", "TerminateProcess", "hold"}
    LISTED = {
        # The gates.
        "winproc.py": {"terminate": {"_terminate"}, "terminate_all": {"_terminate"}, "suspend": {"_suspend"},
                       "resume": {"_resume"}},
        "macproc.py": {"continue_held": {"process.send_signal"}, "signal_all": {"children[key].send_signal"},
                       "signal_exact": {"signal_all"}},
        "common.py": {"launch": {"macproc.hold"}, "kill_all": {"self.kill_all_but"},
                      "kill_all_but": {"winproc.terminate_all", "macproc.signal_all"},
                      "end_processes": {"self.watcher.kill_all", "self.hold"}, "close": {"macproc.continue_held"},
                      "signal": {"self.process.send_signal"}},
        "vscode.py": {"quit": {"self.process.send_signal", "self.process.kill"},  # Children that are held.
                      "the_window_is_closed": {"editor.process.send_signal"},
                      "vscode_is_killed": {"editor.process.kill"}, "gdb_vscode_is_killed": {"editor.process.kill"},
                      "gdb_the_owner_is_killed": {"cli.process.kill"}, "gdb_measure_ends_and_restarts": {"worker.kill"},
                      "suspended": {"winproc.suspend", "winproc.resume", "place.hold"}, "main": {"place.hold"},
                      "gdb_restart_without_an_answer": {"winproc.suspend"},
                      "gdb_stop_without_an_answer": {"winproc.suspend"}, "watch_until": {"winproc.suspend"},
                      "gdb_ends_that_nobody_asked_for": {"winproc.terminate"},
                      "gdb_the_owner_and_the_host_are_killed_together": {"winproc.terminate_all"},
                      "gdb_the_extension_host_is_killed": {"winproc.terminate"},
                      "stop_in_the_window_without_an_answer": {"macproc.signal_exact"},
                      "the_extension_host_is_killed": {"macproc.signal_exact"},
                      "failures_while_the_window_starts_the_program": {"macproc.signal_exact"},
                      "a_source_that_is_saved_before_the_window_answers": {"macproc.signal_exact"}},
        "check.py": {"like_vs_code": {"window.adapter.send_signal"}, "main": {"place.hold"},
                     "halt": {"macproc.signal_exact"}, "act": {"macproc.signal_exact"},
                     "no_session_starts_while_descendants_of_an_earlier_one_run": {"macproc.signal_all",
                                                                                   "place.watcher.kill_all_but"},
                     "a_session_waits_until_the_former_owner_needs_its_files_no_more": {"macproc.signal_exact"},
                     "files_that_disappear_prove_nothing": {"macproc.signal_exact"},
                     "a_session_waits_for_the_end_of_the_one_before": {"macproc.signal_exact"},
                     "a_host_that_hangs_is_reported_as_unconfirmed": {"macproc.signal_exact"},
                     "a_descendant_that_leaves_the_group_is_a_known_limit": {"place.watcher.kill_all"},
                     "an_adapter_that_ends_before_it_starts_anything": {"macproc.signal_exact"},
                     "an_adapter_that_disappears_during_a_slow_creation": {"macproc.signal_exact"},
                     "a_stream_that_is_replaced_by_a_file": {"macproc.signal_exact"}},
    }
    TESTS = {"safety_check.py", "observer_check.py", "keep_check.py", "no_processes.py"}

    def test_every_operation_on_a_process_is_listed(self):
        directory = os.path.dirname(os.path.abspath(__file__))
        found = {}
        for path in glob.glob(os.path.join(directory, "*.py")):
            name = os.path.basename(path)
            if name in self.TESTS:
                continue
            with open(path, encoding="utf-8") as file:
                tree = ast.parse(file.read(), path)

            def visit(node, function):
                if isinstance(node, ast.FunctionDef):
                    function = node.name
                if isinstance(node, (ast.Attribute, ast.Name)):
                    last = node.attr if isinstance(node, ast.Attribute) else node.id
                    # A plain name counts for the gates themselves: `resume` in check.py is a DAP request.
                    if last in self.NAMES and isinstance(node.ctx, ast.Load) and (
                            isinstance(node, ast.Attribute) or name in ("winproc.py", "macproc.py")):
                        found.setdefault(name, {}).setdefault(function, set()).add(ast.unparse(node))
                for child in ast.iter_child_nodes(node):
                    visit(child, function)

            visit(tree, None)
            for constant in (node.value for node in ast.walk(tree) if isinstance(node, ast.Constant)):
                if isinstance(constant, str):
                    for word in ("taskkill", "Stop-Process", "/bin/kill", "pkill", "killall"):
                        self.assertNotIn(word, constant, name)
        self.assertEqual(found, self.LISTED)

    def test_the_checks_that_are_refused_are_those_that_signal_a_descendant(self):
        self.assertEqual(set(check.REFUSED), {
            "an_adapter_that_does_not_answer", "stop_in_the_editor_without_an_answer", "a_debug_server_that_does_not_answer",
            "the_adapter_is_killed", "one_half_of_the_guard_is_killed", "the_debug_server_is_killed",
            "no_session_starts_while_descendants_of_an_earlier_one_run",
            "a_descendant_that_leaves_the_group_is_a_known_limit", "an_adapter_that_ends_before_it_starts_anything",
            "an_adapter_that_disappears_during_a_slow_creation", "a_stream_that_is_replaced_by_a_file"})
        self.assertEqual(set(vscode.REFUSED), {
            "stop_in_the_window_without_an_answer", "the_extension_host_is_killed",
            "failures_while_the_window_starts_the_program", "a_source_that_is_saved_before_the_window_answers"})
        self.assertLessEqual(set(check.REFUSED), set(check.CHECKS))
        self.assertLessEqual(set(vscode.REFUSED), set(vscode.CHECKS))


if __name__ == "__main__":
    unittest.main(verbosity=2)
