"""Checks when S-G and S-H of vscode.py let their place go, and how vscode.py's runner ends on
Ctrl+C, without macOS's dialog, VS Code, or a debug session (DBG3_B_REVIEW_R1.md X-2,
DBG3_DESIGN.md 14 and 15).

Usage: python3 -B tools/debugger-check/keep_check.py

Each scenario runs S-G (`stop_while_macos_asks_then_answer`) and S-H
(`stop_while_macos_asks_then_cancel`), one or several in a row, through vscode.py's own runner
(`main`), with a real `Place` for each check in a temporary directory of this run. What needs the
dialog, the window, or a session is stood in for: Developer mode, the dialog and the person
(`developer_mode`, `until_the_dialog`, `ask`), the window (`Editor`), `atc debugger start`
(`Place.start`), and what was observed (`SessionObserver`, `observation`, `ended`). A scenario lets
one step of one check fail, or none.

A place in which an end was not seen confirmed must stay, named as kept until the system restarts;
a place whose sessions were all seen to end must be gone. A failure is reported and the run goes on
to the next check; Ctrl+C (KeyboardInterrupt) at a question leaves the runner as KeyboardInterrupt,
with no line for that check, no next check, and no summary. The places hold no session: once looked
at, the run removes those that stayed, and then its temporary directory. No process is started, and
every operation on processes is taken away first (`no_processes.py`).
"""
import contextlib
import io
import os
import re
import shutil
import sys
import tempfile
import time
import traceback
import types

import no_processes
import vscode
from common import CheckError, Place, expect

ENDED = "the session ended in the editor\nevery process of the session has ended\n"
NOT_CONFIRMED = "the session ended in the editor\nthe end of every process could not be confirmed\n"
ANSWER = "stop_while_macos_asks_then_answer"
CANCEL = "stop_while_macos_asks_then_cancel"
CTRL_C = "Ctrl+C at a question"


class Scenario:
    """What each stood-in step does: `fail` names the step that fails, if any, in the check that
    runs `at`-th (from 1)."""

    def __init__(self, fail=None, at=1):
        self.fail = fail
        self.at = at
        self.check = 0
        self.starts = 0
        self.ends = 0

    def begin(self):
        self.check += 1
        self.starts = self.ends = 0

    def failing(self, name):
        return self.fail == name and self.check == self.at

    def step(self, name, error=CheckError):
        if self.failing(name):
            raise error("a failure of the check: " + name)


SCENARIO = Scenario()
PLACES = []


class StoodInCli:
    def __init__(self, code, stderr):
        self.process = types.SimpleNamespace(returncode=code, poll=lambda: code)
        self.code, self.text = code, stderr

    def finish(self, limit):
        return self.code

    def stderr(self):
        return self.text

    def stdout(self):
        return ""


class StoodInPlace(Place):
    def __init__(self, atc, *arguments, **named):
        super().__init__(atc, *arguments, **named)
        SCENARIO.begin()
        PLACES.append(self)

    def start(self, problem="A", *arguments, **named):
        SCENARIO.starts += 1
        if SCENARIO.starts == 1:
            # The first session, stopped while macOS asks.
            return StoodInCli(0, NOT_CONFIRMED if SCENARIO.failing("first not confirmed") else ENDED)
        # S-G's next start, which asks nothing and runs.
        if SCENARIO.failing("next not confirmed"):
            return StoodInCli(1, "exited with code 0\n" + NOT_CONFIRMED)
        return StoodInCli(0, "exited with code 0\n")


class StoodInEditor:
    def __init__(self, place, options):
        pass

    def press(self, name):
        SCENARIO.step("stop")


class StoodInObserver:
    def __init__(self, state):
        pass

    def of(self, session):
        return {}

    def close(self):
        pass


def until_the_dialog(place, cli):
    SCENARIO.step("dialog")


def ask(question):
    SCENARIO.step(CTRL_C, KeyboardInterrupt)
    return "", time.monotonic()


def observation(observer, place, cli, began, pattern=""):
    return {"code": cli.process.returncode, "seconds": 0.0, "session": "1", "running": [], "zombies": [],
            "stop": ("stop first", "no go"), "programs": ["program/main"] if SCENARIO.failing("program left") else []}


def ended(place, editor, zombies=0):
    SCENARIO.ends += 1
    SCENARIO.step("first ended" if SCENARIO.ends == 1 else "next ended")


def stand_in():
    vscode.Place = StoodInPlace
    vscode.Editor = StoodInEditor
    vscode.SessionObserver = StoodInObserver
    vscode.developer_mode = lambda: False
    vscode.until_the_dialog = until_the_dialog
    vscode.ask = ask
    vscode.observation = observation
    vscode.ended = ended
    vscode.time = types.SimpleNamespace(monotonic=time.monotonic, sleep=lambda seconds: None)


# (checks in the order of the run, step that fails or None, which check fails (from 1))
SCENARIOS = [
    ([CANCEL], None, 1),
    ([CANCEL], "dialog", 1),
    ([CANCEL], "stop", 1),
    ([CANCEL], CTRL_C, 1),
    ([CANCEL], "first not confirmed", 1),
    ([CANCEL], "first ended", 1),
    ([CANCEL], "program left", 1),
    ([ANSWER], None, 1),
    ([ANSWER], "dialog", 1),
    ([ANSWER], "first not confirmed", 1),
    ([ANSWER], "program left", 1),
    ([ANSWER], "next not confirmed", 1),
    ([ANSWER], "next ended", 1),
    # Several checks in one run: a failure is reported and the run goes on; Ctrl+C ends it.
    ([ANSWER, CANCEL, ANSWER], None, 1),
    ([ANSWER, CANCEL, ANSWER], "first not confirmed", 2),
    ([CANCEL, ANSWER, CANCEL], CTRL_C, 1),
    ([ANSWER, CANCEL, ANSWER], CTRL_C, 2),
]


def run(names, fail, at, atc):
    global SCENARIO
    SCENARIO = Scenario(fail, at)
    PLACES.clear()
    out = io.StringIO()
    sys.argv = ["vscode.py", "--atc", atc, *names]
    interrupted = fail == CTRL_C
    try:
        with contextlib.redirect_stdout(out):
            try:
                code = vscode.main()
            except KeyboardInterrupt:
                # Only Ctrl+C itself: anything else that the runner raises fails the scenario.
                code = "interrupted"
        text = out.getvalue()
        ran = names[:at] if interrupted else names
        expect(len(PLACES) == len(ran), "checks that started", len(PLACES), ran, text)
        if interrupted:
            expect(code == "interrupted", "Ctrl+C did not end the run as Ctrl+C", code, text)
            expect("checks passed" not in text, "a summary after Ctrl+C", text)
        else:
            expect(code == (0 if fail is None else 1), "the result", code, text)
            expect("%d of %d checks passed" % (len(names) - (fail is not None), len(names)) in text, "the summary",
                   text)
        for number, place in enumerate(PLACES, 1):
            stays = fail is not None and number == at
            expect(os.path.isdir(place.root) == stays, "the place of check %d %s" % (
                number, "stays" if os.path.isdir(place.root) else "is gone"), text)
            expect(("kept until the system restarts: " + place.root in text) == stays, "what the run said", text)
        # One line for each check that ended, none for one that Ctrl+C ended.
        lines = [line for line in text.splitlines() if re.match(r"stop_while_macos_asks_then_\w+ +\d+\.\ds  ", line)]
        expect([line.split()[0] for line in lines] == ran[:len(ran) - interrupted], "the lines", lines, text)
        for number, line in enumerate(lines, 1):
            if fail is not None and number == at:
                expect("FAILED: " in line and "(files were left in %s)" % PLACES[number - 1].root in text,
                       "the failure", line, text)
            else:
                expect(line.endswith("  ok"), "the success", line)
    finally:
        for place in PLACES:
            shutil.rmtree(place.root, ignore_errors=True)


def main():
    no_processes.take_away()
    stand_in()
    temporary = tempfile.mkdtemp(prefix="akc-")
    tempfile.tempdir = temporary
    atc = os.path.join(temporary, "atc")
    failures = 0
    try:
        for names, fail, at in SCENARIOS:
            label = "%s: %s" % (" + ".join(name.rsplit("_", 1)[1] for name in names),
                                "nothing fails" if fail is None else "%s in check %d" % (fail, at))
            try:
                run(names, fail, at, atc)
                result = "ok"
            except Exception as error:  # A failure of the scenario, also one that the runner raised.
                failures += 1
                result = "FAILED: " + "".join(traceback.format_exception(error, limit=-2))
            print("%-60s %s" % (label, result), flush=True)
        left = os.listdir(temporary)
        expect(left == [], "left in the temporary directory", left)
    finally:
        tempfile.tempdir = None
        shutil.rmtree(temporary, ignore_errors=True)
    print("%d of %d scenarios passed" % (len(SCENARIOS) - failures, len(SCENARIOS)))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
