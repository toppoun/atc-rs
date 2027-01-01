"""Runs `atc debugger start` against a real VS Code with the extension of this repository.

Usage: python3 -B tools/debugger-check/vscode.py [--atc PATH] [--code PATH] [--images DIRECTORY] [NAME ...]

Every check starts its own VS Code with a new profile, extension directory, home directory, and
state directories, and ends it again. The home directory keeps it away from two things of the user
that VS Code writes whatever its profile is: `~/.vscode/argv.json` and `~/.vscode-shared`. Each
window must have written both in its own home directory, or the whole run stops (`NotSeparate`).
README.md lists what is separate, what cannot be, and that macOS is not confirmed.
`--images` keeps pictures of that window.

macOS and Windows have their own checks (`CHECKS`, `WINDOWS_CHECKS`), and their own checks that run
only when they are named (`ON_REQUEST`, `WINDOWS_ON_REQUEST`). On Windows the run first joins a job
of its own that ends everything it started when it ends (`winproc.py`). On macOS the checks that
would have to signal a process that VS Code or atc started are refused (`REFUSED`).
"""
import argparse
import contextlib
import glob
import json
import ntpath
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import traceback

from common import (EXTENSION, GO_FIRST, HERE, REFUSAL, REPOSITORY, STOP_FIRST, UNDECIDED, VIOLATION, WINDOWS,
                    CheckError, Inconclusive, Place, SessionObserver, ask, developer_mode, event_of, expect, marker,
                    observation, order, until)
from ownership import NotOwned
from vsix import vsix

if WINDOWS:
    import conpty
    import winproc
else:
    import macproc

if WINDOWS:
    CODE = os.path.join(os.environ.get("LOCALAPPDATA", ""), "Programs", "Microsoft VS Code", "Code.exe")
    # atc by its two names, as cargo builds it and as install.py installs it: what a run left is looked
    # for by name, whichever atc started it. A process that a check ends or looks into is told by the
    # whole path instead (`host_of`, `owner_of`).
    ATC = r'(?<![\w.-])atc(?:-dev)?\.exe"?\s+debugger'
    DEBUGGING = r'gdb\.exe|program\\main\.exe|' + ATC
else:
    CODE = "/Applications/Visual Studio Code.app/Contents/MacOS/Code"
    DEBUGGING = "lldb-dap$|debugserver|program/main|atc debugger"
CHECKS = {}
WINDOWS_CHECKS = {}
LEAVE_A_ZOMBIE = []
# Checks of macOS that signal a process which another process of the run started. Nothing there proves
# that such a process is of the run, so `macproc.signal_all` refuses, and they are never begun.
REFUSED = []
# Run only when they are named: S-R, and the checks by hand with macOS's dialog (DBG3_DESIGN.md 7.3),
# and on Windows S-R with GDB (DBG3_DESIGN.md 7.5).
ON_REQUEST = {}
WINDOWS_ON_REQUEST = {}
# Measurements and observations of the run, written with `--report`.
REPORT = {}


def check(function):
    CHECKS[function.__name__] = function
    return function


def windows_check(function):
    WINDOWS_CHECKS[function.__name__] = function
    return function


def on_request(function):
    ON_REQUEST[function.__name__] = function
    return function


def windows_on_request(function):
    WINDOWS_ON_REQUEST[function.__name__] = function
    return function


def command_line_of(code):
    """The script of VS Code's command line next to its executable, which `code` runs with
    ELECTRON_RUN_AS_NODE: on Windows in a directory named after the build, on macOS in the bundle."""
    if WINDOWS:
        found = glob.glob(os.path.join(os.path.dirname(code), "*", "resources", "app", "out", "cli.js"))
    else:
        found = glob.glob(os.path.join(os.path.dirname(os.path.dirname(code)), "Resources", "app", "out", "cli.js"))
    expect(len(found) == 1, "the command line of VS Code was not found next to", code, found)
    return found[0]


def same_file(left, right):
    return os.path.normcase(os.path.normpath(left)) == os.path.normcase(os.path.normpath(right))


def leaves_a_zombie(function):
    """It halts the debugger itself, so macOS keeps the ended program until it restarts."""
    LEAVE_A_ZOMBIE.append(function.__name__)
    return function


def signals_a_descendant(function):
    REFUSED.append(function.__name__)
    return function


class NotSeparate(CheckError):
    """A window did not use its own home directory, so it may have written to the user's. The run stops:
    every further window would do the same."""


def with_home(environment, home):
    """`environment` for a VS Code whose home directory is `home`. VS Code's own variables go: some of
    them (VSCODE_PORTABLE, VSCODE_EXTENSIONS) name directories that come before the home directory."""
    kept = {name: value for name, value in environment.items() if not name.upper().startswith("VSCODE_")}
    if WINDOWS:
        drive, path = ntpath.splitdrive(home)
        return {**kept, "USERPROFILE": home, "HOMEDRIVE": drive, "HOMEPATH": path}
    return {**kept, "HOME": home}


class Editor:
    """One isolated VS Code window that shows `folder`."""

    # Seconds that a window which answers gets to write to its home directory (`expect_own_home`).
    HOME_LIMIT = 10

    def __init__(self, place, options, folder=None, atc=None, registered=True, installed=None, **environment):
        self.place = place
        installed = options.installed if installed is None else installed
        self.folder = folder or place.workspace
        self.images = options.images
        # The path of a socket in "u" has a length limit. Each window of a place has its own.
        base = os.path.join(place.root, "e") if not os.path.exists(os.path.join(place.root, "e")) else \
            tempfile.mkdtemp(prefix="e", dir=place.root)
        self.steps = os.path.join(base, "steps")
        os.makedirs(self.steps)
        # Also for what VS Code starts: atc, the debugger, and the program.
        self.home = os.path.join(base, "home")
        os.makedirs(self.home)
        editors = os.path.join(place.state, "editors")
        before = set(os.listdir(editors)) if os.path.isdir(editors) else set()
        place.write(os.path.join(base, "u", "User", "settings.json"), json.dumps({
            "atc.executablePath": atc or place.atc, "telemetry.telemetryLevel": "off", "update.mode": "none",
            "extensions.autoCheckUpdates": False, "extensions.ignoreRecommendations": True,
            "workbench.startupEditor": "none", "window.restoreWindows": "none", "chat.disableAIFeatures": True,
            "security.workspace.trust.enabled": False}))
        with socket.socket() as free:
            free.bind(("127.0.0.1", 0))
            self.port = free.getsockname()[1]
        profile = ["--user-data-dir", os.path.join(base, "u"), "--extensions-dir", os.path.join(base, "extensions")]
        extensions = ["--extensionDevelopmentPath", EXTENSION, "--extensionDevelopmentPath", os.path.join(HERE, "driver")]
        if installed:
            # Installed in the profile of this window, as a user has them, rather than in development.
            extensions = []
            cli = command_line_of(options.code)
            for name, directory in (("atc", EXTENSION), ("driver", os.path.join(HERE, "driver"))):
                package = os.path.join(base, name + ".vsix")
                vsix(directory, package)
                result = subprocess.run([options.code, cli, *profile, "--install-extension", package],
                                        env=with_home(place.environment(ELECTRON_RUN_AS_NODE="1"), self.home),
                                        capture_output=True, text=True, timeout=120)
                expect(result.returncode == 0, "the extension was not installed", result.stdout, result.stderr)
        with open(os.path.join(base, "log"), "wb") as log:
            self.process = place.watcher.launch(
                [options.code, *profile, *extensions, "--new-window", "--skip-welcome",
                 "--skip-release-notes", "--remote-debugging-port=%d" % self.port, self.folder],
                env=with_home(place.environment(ATC_CHECK_DRIVER=self.steps, **environment), self.home),
                stdout=log, stderr=subprocess.STDOUT)
        place.closers.append(self.quit)
        self.next = 0
        self.lock = threading.Lock()
        try:
            self.step("ping", limit=90)
        except CheckError as error:
            # VS Code makes this file before anything else, so without it this one did not start or has
            # another home directory. With it, only this check fails.
            if not os.path.exists(self.argv()):
                raise NotSeparate("VS Code did not start, or does not use the home directory of its window (no "
                                  "argv.json there): %s" % error) from error
            raise
        self.expect_own_home()
        self.registration = None
        if registered:
            self.registration = os.path.join(editors, until(
                "the registration", lambda: os.path.isdir(editors) and sorted(set(os.listdir(editors)) - before))[0])

    def argv(self):
        return os.path.join(self.home, ".vscode", "argv.json")

    def expect_own_home(self):
        """The window wrote in its own home directory what it would write in the user's otherwise. This
        sees it only afterwards: it keeps a run from doing it again and again, not from doing it once,
        when an update of VS Code decides otherwise about these places."""
        def missing():
            # The file is made without this setting. VS Code adds it (or changes it, which is what happened
            # to the user's file) once a window is open, so that it is there shows where that goes.
            text = text_of(self.argv()) or ""
            return [name for name, there in (
                ("enable-crash-reporter in .vscode/argv.json", re.search(r'^\s*"enable-crash-reporter"\s*:', text, re.M)),
                (".vscode-shared", os.path.isdir(os.path.join(self.home, ".vscode-shared")))) if not there]

        left = []

        def written():
            # What the last look saw decides. The files are not read again once both were there: another
            # program can keep one from being read for a moment, and that would stop a good run.
            left[:] = missing()
            return not left

        with contextlib.suppress(CheckError):
            until("VS Code to write to the home directory of its window", written, self.HOME_LIMIT, 0.1)
        if left:
            raise NotSeparate("VS Code does not use the home directory of its window (not there: %s)" % ", ".join(left))

    def registered(self):
        with open(self.registration, encoding="utf-8") as file:
            return json.load(file)

    def step(self, name, /, limit=30, **details):
        with self.lock:
            self.next += 1
            path = os.path.join(self.steps, "%d.json" % self.next)
            return self._step(path, name, limit, details)

    def _step(self, path, name, limit, details):
        with open(path + ".tmp", "w", encoding="utf-8") as file:
            json.dump({"step": name, **details}, file)
        os.rename(path + ".tmp", path)
        answer = path.replace(".json", ".answer.json")
        until("the editor to do %r" % name, lambda: os.path.exists(answer), limit)
        # A file that was just renamed into place can be refused for a moment on Windows (seen once
        # in DBG1-WF, as another program looked at it): read it again, briefly.
        deadline = time.monotonic() + 2
        while True:
            try:
                with open(answer, encoding="utf-8") as file:
                    value = json.load(file)
                break
            except PermissionError:
                if time.monotonic() > deadline:
                    raise
                time.sleep(0.05)
        expect("error" not in value, "the editor failed", name, value)
        return value["value"]

    def stop_count(self):
        return len(self.step("state")["stops"])

    def wait_stop(self, count):
        until("stop %d" % count, lambda: self.stop_count() >= count, 60, 0.1)
        time.sleep(0.7)  # The window shows the new position.

    def press(self, command):
        self.step("command", name="workbench.action.debug." + command)

    def look(self, expression="-", image=None, clicks=()):
        path = os.path.join(self.images, image) if self.images and image else "-"
        arguments = [part for selector, text in clicks for part in ("--click", selector, text)]
        result = subprocess.run(["node", os.path.join(HERE, "cdp.js"), str(self.port), path, expression, *arguments],
                                capture_output=True, text=True, timeout=60)
        expect(result.returncode == 0, "the window cannot be looked at", result.stderr)
        return json.loads(result.stdout) if expression != "-" else None

    def rows(self, selector):
        return self.look("[...document.querySelectorAll(%s)].map((row) => row.textContent.trim())" % json.dumps(selector))

    def quit(self):
        if self.process.poll() is None and WINDOWS:
            with contextlib.suppress(CheckError):
                self.step("command", name="workbench.action.quit", limit=10)
        elif self.process.poll() is None:
            self.process.send_signal(signal.SIGTERM)
        if self.process.poll() is None:
            try:
                self.process.wait(15)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(5)


def debugging(place, options, problem="A", name="loop", folder=None, editor=None, **start):
    """A window whose first run is stopped at the breakpoint `name`."""
    editor = editor or Editor(place, options, folder)
    real = os.path.join(place.contest, problem + ".cpp")
    shown = real if folder is None else os.path.join(folder, "abc001", problem + ".cpp")
    line = marker(real, name)
    stops = editor.stop_count()
    editor.step("breakpoint", file=shown, line=line)
    cli = place.start(problem, **start)
    editor.wait_stop(stops + 1)
    state = editor.step("state")
    expect(same_file(state["file"], shown) and state["line"] == line, "the window shows another position", state)
    return editor, cli


def ended(place, editor, zombies=0):
    until("the debug session to end in the window", lambda: editor.step("state")["session"] is None, 20)
    place.expect_nothing_left(pattern=DEBUGGING, zombies=zombies)


@check
def debug_in_the_window(place, options):
    """Breakpoint, current line, steps, variables, output, no terminal, normal end."""
    editor, cli = debugging(place, options)
    cli.wait_for("[1:out] A.cpp n=3")
    editor.step("command", name="workbench.view.debug")
    time.sleep(1)
    # Make room, expand the containers from below, and read the rows that the window shows.
    variable = ".debug-variables .monaco-list-row"
    editor.look(clicks=[(".pane-header", name) for name in ("Breakpoints", "Call Stack", "Watch")] + [(variable, "Locals")])
    editor.look(image="stopped.png", clicks=[(variable, name) for name in ("seen", "count", "dp", "a", "[0]")])
    rows = editor.rows(variable)
    for expected in ("n =3", "a =size=3", "[0] =10", "dp =size=4", "count =size=2", "seen =size=2"):
        expect(expected in rows, "variables", expected, rows)
    line = editor.look("document.querySelectorAll('.debug-top-stack-frame-line').length")
    expect(line > 0, "the current line is not marked")
    source = os.path.join(place.contest, "A.cpp")
    for command, name in (("stepInto", "callee"), ("stepOut", "loop"), ("stepOver", "after")):
        count = editor.stop_count()
        editor.press(command)
        editor.wait_stop(count + 1)
        expect(editor.step("state")["line"] == marker(source, name), command, editor.step("state"))
    expect(editor.step("state")["terminals"] == 0, "a terminal was opened")
    expect(editor.look("document.querySelectorAll('.terminal-wrapper').length") == 0, "a terminal is visible")
    editor.step("clear")
    editor.press("continue")
    expect(cli.finish() == 0, "failed", cli.stderr())
    expect(cli.stdout() == "[1:out] A.cpp n=3\n[1:out] sum=60 extra=3\n", "stdout", cli.stdout())
    expect("[1:err] start\n" in cli.stderr() and "[1:err] done\n" in cli.stderr(), "stderr", cli.stderr())
    expect("exited with code 0" in cli.stderr(), "exit code", cli.stderr())
    ended(place, editor)
    expect(not os.path.exists(os.path.join(place.workspace, ".vscode")), "files were left in the workspace")
    expect(editor.look("document.querySelectorAll('.notification-toast').length") == 0, "a notification is shown")


@check
def a_folder_opened_through_a_link(place, options):
    """The window names the source by another path than the debug information."""
    link = os.path.join(place.root, "link")
    os.symlink(place.workspace, link)
    editor, cli = debugging(place, options, folder=link)
    editor.step("clear")
    editor.press("continue")
    expect(cli.finish() == 0, "failed", cli.stderr())
    ended(place, editor)


@check
def restart_in_the_window(place, options):
    editor, cli = debugging(place, options)
    for run in (2, 3):
        editor.press("stepOver")
        editor.wait_stop(2 * run - 2)
        editor.press("restart")
        editor.wait_stop(2 * run - 1)
        cli.wait_for("[%d:out] A.cpp n=3" % run)
        expect(editor.step("state")["line"] == marker(os.path.join(place.contest, "A.cpp"), "loop"), "line")
    editor.step("clear")
    editor.press("continue")
    expect(cli.finish() == 0, "failed", cli.stderr())
    expect(cli.stdout().splitlines() == ["[1:out] A.cpp n=3", "[2:out] A.cpp n=3", "[3:out] A.cpp n=3",
                                         "[3:out] sum=60 extra=3"], "runs", cli.stdout())
    ended(place, editor)


@check
def stop_in_the_window(place, options):
    editor, cli = debugging(place, options, "B", "spawned")
    editor.press("stop")
    expect_success_with_editor(place, cli)
    expect("ended in the editor" in cli.stderr(), "reason", cli.stderr())
    ended(place, editor)


def expect_success_with_editor(place, cli, zombies=0):
    expect(cli.finish() == 0, "atc reported a failure", cli.stderr())
    text = "stay in the process table" if zombies else "every process of the session has ended"
    expect(text in cli.stderr(), "not reclaimed", cli.stderr())
    place.expect_nothing_left(pattern=DEBUGGING, zombies=zombies)


@check
def interrupt_ends_the_session_in_the_window(place, options):
    editor, cli = debugging(place, options, "B", "spawned")
    cli.signal()
    expect_success_with_editor(place, cli)
    expect("without the editor" not in cli.stderr(), "the extension did not stop it", cli.stderr())
    ended(place, editor)
    # The same window takes the next session.
    count = editor.stop_count()
    editor.step("breakpoint", file=os.path.join(place.contest, "A.cpp"), line=marker(os.path.join(place.contest, "A.cpp"), "end"))
    cli = place.start()
    editor.wait_stop(count + 1)
    editor.press("continue")
    expect_success_with_editor(place, cli)


@check
@leaves_a_zombie
@signals_a_descendant
def stop_in_the_window_without_an_answer(place, options):
    """The adapter ignores Stop. atc ends it, and the window gets out of the session."""
    editor, cli = debugging(place, options, "B", "spawned")
    macproc.signal_exact(place.watcher.key("lldb-dap$"), signal.SIGSTOP)
    editor.press("stop")
    expect_success_with_editor(place, cli, zombies=1)
    ended(place, editor, zombies=1)


@check
def atc_is_killed(place, options):
    editor, cli = debugging(place, options, "B", "spawned")
    cli.signal(signal.SIGKILL)
    cli.finish()
    until("the debug session to end in the window", lambda: editor.step("state")["session"] is None, 20)
    place.expect_nothing_left(files=False, pattern=DEBUGGING)


@check
@signals_a_descendant
def the_extension_host_is_killed(place, options):
    editor, cli = debugging(place, options, "B", "spawned")
    macproc.signal_exact(place.watcher.recorded(editor.registered()["pid"]), signal.SIGKILL)
    expect_success_with_editor(place, cli)
    expect("the editor was closed while the program was debugged" in cli.stderr(), "reason", cli.stderr())


@check
def the_window_is_closed(place, options):
    editor, cli = debugging(place, options, "B", "spawned")
    editor.process.send_signal(signal.SIGTERM)
    expect_success_with_editor(place, cli)


@check
def vscode_is_killed(place, options):
    editor, cli = debugging(place, options, "B", "spawned")
    editor.process.kill()
    expect_success_with_editor(place, cli)
    expect("the editor was closed while the program was debugged" in cli.stderr(), "reason", cli.stderr())


def expect_failure(place, cli, message):
    """The program never ran. atc fails with the reason, and nothing is left."""
    expect(cli.finish() == 1 and message in cli.stderr(), "message", message, cli.stderr())
    expect("started (process" not in cli.stderr() and "exited with code" not in cli.stderr() and cli.stdout() == "",
           "the program ran", cli.stderr())
    expect("every process of the session has ended" in cli.stderr(), "not reclaimed", cli.stderr())
    place.expect_nothing_left(pattern=DEBUGGING)


@check
def an_adapter_that_the_window_cannot_start(place, options):
    """Only VS Code has no developer tools. Its notices and the result of the host race."""
    Editor(place, options, DEVELOPER_DIR="/nonexistent")
    for _ in range(3):
        expect_failure(place, place.start(), "the debug adapter was not started: `lldb-dap` was not found")
        time.sleep(1)


@check
@signals_a_descendant
def failures_while_the_window_starts_the_program(place, options):
    """The guard fails after both streams are connected, and the adapter dies at the start."""
    copy = os.path.join(place.root, "atc-copy")

    def replace(write):
        write(copy + ".new")
        os.chmod(copy + ".new", 0o700)
        os.replace(copy + ".new", copy)

    def adapter_file(name):
        pattern = os.path.join(place.state, "sessions", "*", "adapters", name)
        return until(name, lambda: glob.glob(pattern), interval=0.001)[0]

    replace(lambda path: shutil.copy2(place.atc, path))
    Editor(place, options, atc=copy)
    for _ in range(2):
        cli = place.start()
        adapter_file("1.hook.py")
        replace(lambda path: place.write(path, "#!/bin/sh\nsleep 0.5\nexit 1\n"))
        expect_failure(place, cli, "could not be started: the process guard did not start")
        replace(lambda path: shutil.copy2(place.atc, path))
        time.sleep(1)
    for _ in range(2):
        cli = place.start()
        with open(adapter_file("1.process.json"), encoding="utf-8") as file:
            macproc.signal_exact(place.watcher.recorded(json.load(file)["process"]["pid"]), signal.SIGKILL)
        expect_failure(place, cli, "the debug adapter failed: it ended unexpectedly (signal 9)")
        time.sleep(1)


@check
@signals_a_descendant
def a_source_that_is_saved_before_the_window_answers(place, options):
    editor = Editor(place, options)
    host = place.watcher.recorded(editor.registered()["pid"])
    macproc.signal_exact(host, signal.SIGSTOP)
    cli = place.start()
    cli.wait_for("waiting for VS Code")
    source = os.path.join(place.contest, "A.cpp")
    with open(source, encoding="utf-8") as file:
        text = file.read()
    place.write(source, "// saved later\n" + text)
    macproc.signal_exact(host, signal.SIGCONT)
    expect_failure(place, cli, "A.cpp was changed after it was built")


@check
def refusals_reach_the_terminal(place, options):
    """Unsaved changes, an `atc` that VS Code cannot find, and a configuration without atc."""
    editor = Editor(place, options, atc="/nonexistent/atc")
    cli = place.start()
    expect(cli.finish() == 1 and "atc.executablePath" in cli.stderr(), "missing atc", cli.stderr())
    editor.step("open", file=os.path.join(place.contest, "A.cpp"))
    editor.step("edit", text="// changed\n")
    cli = place.start()
    expect(cli.finish() == 1 and "A.cpp has unsaved changes" in cli.stderr(), "unsaved changes", cli.stderr())
    editor.step("command", name="workbench.action.files.revert")
    expect(not editor.step("start", configuration={"type": "atc", "request": "launch", "name": "x", "program": "/bin/ls"}),
           "a configuration that atc did not request was started")
    place.expect_nothing_left(pattern=DEBUGGING)


# ---------------------------------------------------------------- Stop while the program is started
#
# DBG3_DESIGN.md 7.3 and 7.5. The session files are watched from outside (`SessionObserver`), and a
# round whose order cannot be told from them is 判定不能, never a success or a failure
# (DBG3_C_WINDOWS_TOOLS.md 4).

# The program of a session, as `Watcher` and `programs_of` see it.
PROGRAM = r"program\\main\.exe" if WINDOWS else r"program/main"
# Why a place with a violation stays (`Place.held`).
INVESTIGATION = "the investigation of a violation"
# What a round of S-R knows of the end of its session (`reclaim` in its record). Only atc's own
# words confirm it (INVARIANTS.md 12, "回収の結果"); before atc has ended, nothing does (R2-M1 of
# DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md).
ATC_NOT_STARTED = "atc was not started"
NOT_KNOWN = "not known: the round ended before atc did"
CONFIRMED = "atc said that nothing of the session runs any more"
NOTHING_STARTED = "atc ended before it published the session, and nothing of a session is left"
COULD_NOT_CONFIRM = "atc could not confirm the end of the session"
NOT_TOLD = "atc ended without saying that nothing of the session runs any more"


def stop_order(log):
    """Whether VS Code sent `terminate` or `disconnect` before it had the answer to `launch`."""
    def first(kind, commands):
        return next((entry["at"] for entry in log if entry["kind"] == kind and entry.get("command") in commands
                     and entry.get("restart") is not True), None)

    stop, answer = first("request", ("terminate", "disconnect")), first("response", ("launch",))
    return None if stop is None else answer is None or stop < answer


def editor_order(log, wall):
    """What VS Code did in one round, in milliseconds of its own clock from `wall` (`time.time()`):
    the driver's Stop, `terminate` and `disconnect` and their answers, the answer to `launch`, and
    the ends of the adapter and of the debug session. Its clock is not the observer's, so none of
    this orders anything in the session files."""
    def at(test):
        found = next((entry for entry in log if test(entry)), None)
        return None if found is None else found["at"] - round(wall * 1000)

    def request(command):
        return lambda entry: (entry["kind"] == "request" and entry.get("command") == command
                              and entry.get("restart") is not True)

    def response(command):
        return lambda entry: entry["kind"] == "response" and entry.get("command") == command

    launch = next((entry for entry in log if response("launch")(entry)), None)
    pressed, ended = at(lambda entry: entry["kind"] == "stopPressed"), at(lambda entry: entry["kind"] == "terminated")
    return {"launch sent": at(request("launch")), "Stop pressed": pressed,
            # F-C1 (DBG3_C_WINDOWS_TOOLS.md 11.8): how long the end took, and whether the adapter said
            # that the program ended (DAP `terminated`).
            "Stop to the end of the debug session (ms)": ended - pressed if None not in (pressed, ended) else None,
            "adapter sent terminated": at(lambda entry: entry["kind"] == "event" and entry.get("event") == "terminated"),
            "terminate sent": at(request("terminate")), "disconnect sent": at(request("disconnect")),
            "launch answered": at(response("launch")), "launch succeeded": launch.get("success") if launch else None,
            "terminate answered": at(response("terminate")), "disconnect answered": at(response("disconnect")),
            "adapter exited": at(lambda entry: entry["kind"] == "exit"),
            "debug session ended": ended,
            "Stop before the answer to launch": stop_order(log),
            "atc sessions": sorted({entry["atcSession"] for entry in log if entry.get("atcSession")})}


def protect(place, result):
    """Keeps the place of a round while its end is not confirmed (until the system restarts,
    INVARIANTS.md 12), from before atc starts, and once it shows a violation (for a person to look
    at), before anything can fail or Ctrl+C can end the run. The records of the rounds go with it
    (`keep_rounds`). Only `judge_round` and a round that surely started nothing let it go again."""
    if result.get("unconfirmed"):
        place.keep = True
    if (result.get("stop") or (None,))[0] == VIOLATION and INVESTIGATION not in place.held:
        place.held.append(INVESTIGATION)


def keep_rounds(place, rounds):
    """Writes the rounds into a place that stays (`Place.close` calls it before it decides). A failure
    is told and changes nothing else: the place stays, and the run ends as it would have (N-3 of
    DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md)."""
    if place.keep or place.held:
        path = os.path.join(place.root, "S-R rounds.json")
        try:
            place.write(path, json.dumps(rounds, indent=1, ensure_ascii=False, default=repr))
        except (OSError, TypeError, ValueError) as error:
            print("warning: the rounds could not be written to %s: %s" % (path, error), flush=True)


def nothing_of_a_session(place):
    """No session, removal, request, or record of one in the state directory, and no process of the
    run that debugs (`DEBUGGING`)."""
    for name in ("sessions", "partial", "requests", "live"):
        path = os.path.join(place.state, name)
        if os.path.lexists(path) and (os.path.islink(path) or not os.path.isdir(path) or os.listdir(path)):
            return False
    return not place.watcher.alive(DEBUGGING)


def reclaim_of(place, cli):
    """What atc, once it has ended, said of the end of the round's session. Only its own lines confirm
    it: every process of the session has ended (reclaimed) or nothing of it runs any more (reclaimed
    with a warning). That "could not confirm" is missing confirms nothing. NOTHING_STARTED needs
    atc never to have published the session (no "waiting for VS Code": `Reclaim::NotStarted`, no
    editor, adapter, or program of it was started), and nothing of a session left."""
    err = cli.stderr()
    if "could not confirm" in err:
        return COULD_NOT_CONFIRM
    if re.search(r"^atc: (every process of the session has ended|nothing of the session runs any more)", err, re.M):
        return CONFIRMED
    if not re.search(r"^atc: waiting for VS Code", err, re.M) and nothing_of_a_session(place):
        return NOTHING_STARTED
    return NOT_TOLD


def stop_round(place, editor, observer, delay, number, rounds, kept):
    """One round of S-R: a session of problem B that the driver stops `delay` ms after VS Code sent
    `launch`. Everything that was seen, without judging it (`judge_round`). The round is in `rounds`
    from its start, filled in as it is seen, so that it stays recorded whatever ends the run.

    From just before atc starts, the place is kept until the system restarts: until atc has said how
    the session ended, nothing proves that nothing of it runs, also when Ctrl+C, a timeout, or a
    failure ends the run first (R2-M1 of DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md; on Windows, Ctrl+C reaches
    the run only once atc has ended). `judge_round` lets it go back to `kept` once the end is
    confirmed; a round that surely started nothing does so at once."""
    result = {"delay": delay, "round": number, "reclaim": ATC_NOT_STARTED, "unconfirmed": False}
    rounds.append(result)
    editor.step("log")
    editor.step("stopAfter", command="launch", delay=delay)
    mark = observer.mark()
    with place.watcher.lock:
        before, roots = set(place.watcher.seen), set(place.watcher.roots)
    result.update({"reclaim": NOT_KNOWN, "unconfirmed": True})
    protect(place, result)
    began, wall = time.monotonic(), time.time()
    try:
        cli = place.start("B")
    except OSError:
        with place.watcher.lock:
            created = place.watcher.roots != roots
        if not created:
            # The process could not be made (`Cli` gives it to the watcher first of all): no atc ran.
            result.update({"reclaim": ATC_NOT_STARTED, "unconfirmed": False})
            place.keep = kept
        raise
    try:
        cli.finish(90)
    except BaseException:
        # Ctrl+C, or an atc that does not end: what atc said until then, and nothing more.
        with contextlib.suppress(Exception):
            result["output so far"] = {"stdout": cli.stdout(), "stderr": cli.stderr()}
        raise
    result.update({"code": cli.process.returncode, "stdout": cli.stdout(), "stderr": cli.stderr(),
                   "reclaim": reclaim_of(place, cli)})
    result["unconfirmed"] = result["reclaim"] not in (CONFIRMED, NOTHING_STARTED)
    if result["reclaim"] == NOTHING_STARTED:
        place.keep = kept
    left = None
    with contextlib.suppress(CheckError):
        until("the debug session to end in the window", lambda: editor.step("state")["session"] is None, 20)
        left = round(time.monotonic() - began, 1)
    result.update(observation(observer, place, cli, began, DEBUGGING, since=mark))
    protect(place, result)
    log = editor.step("log")
    place.watcher.look()
    with place.watcher.lock:
        processes = sorted(command for key, command in place.watcher.seen.items()
                           if key not in before and re.search(PROGRAM, command))
    files, err, out = result["files"], cli.stderr(), cli.stdout()
    permitted = [run for run, value in result["stop basis"]["runs"].items() if value["proceed"] is True]
    result.update({
        "ended in the editor": "ended in the editor" in err,
        "reclaimed": "every process of the session has ended" in err,
        "warnings": [line for line in err.splitlines() if "warning" in line],
        "program": {
            # The launch hook recorded the program that GDB or LLDB created (stopped at its start).
            "created": "gen/1.launched.json" in files,
            "processes seen": processes,
            "let run (go)": permitted,
            "started (atc)": re.findall(r"run (\d+) started", err),
            "wrote output": "[1:out]" in out or "[1:err]" in err,
            "end (atc)": [line for line in err.splitlines() if re.match(r"atc: run \d+ (exited|was ended)", line)
                          or re.match(r"run \d+ (exited|was ended)", line)],
        },
        "window left the session after (s)": left,
        "editor": editor_order(log, wall),
        "editor log": [(entry["at"] - round(wall * 1000), *kind) for entry, kind in zip(log, kinds(log))
                       if kind[1] not in ("output", "thread", "module", "loadedSource")],
    })
    result["same session as the editor"] = result["session"] in result["editor"]["atc sessions"]
    return result


def judge_round(place, result, problems, kept):
    """Stops the run at once for a `go` with `proceed: true` after a Stop that atc had read, an end
    that atc could not confirm or did not tell, or anything of the session left (DBG3_DESIGN.md
    7.1). The place is kept first, and every reason is told when several come together (R-2 of
    DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md). Only when atc confirmed the end and nothing of the session is
    seen left does the place go back to `kept`, as S-G and S-H let theirs go (R2-M1 of ..._R2.md); a
    violation still holds it (`Place.held`). Whatever else differs from a Stop that ends in the editor
    with 0 is kept in `problems`, and the next round goes on: nothing of this one is left by then."""
    protect(place, result)
    stopped = []
    if result["unconfirmed"]:
        stopped.append(result["reclaim"])
    else:
        try:
            place.expect_nothing_left(pattern=DEBUGGING)
            place.keep = kept
        except CheckError as error:
            stopped.append(str(error))
    if result["stop"][0] == VIOLATION:
        stopped.append("a go with proceed: true after the Stop was read: " + result["stop"][1])
    if stopped:
        result["stopped the run"] = stopped
        raise CheckError("; ".join(stopped) + "\n" + result["stderr"])
    expect(result["window left the session after (s)"] is not None, "the window did not leave the debug session")
    found = []
    if result["code"] != 0 or not result["ended in the editor"]:
        found.append("ended with %s: %s" % (result["code"], result["stderr"].strip().splitlines()[-2:]))
    if not result["reclaimed"]:
        found.append("atc did not say that everything was reclaimed")
    if not result["same session as the editor"]:
        found.append("the session that was observed is not the one that VS Code debugged")
    if found:
        result["problems"] = found
        problems.append({"delay": result["delay"], "round": result["round"], "problems": found})


def tally(rounds):
    """How many rounds of S-R ended each way. 判定不能 is counted apart, never as passed."""
    results = {STOP_FIRST: 0, GO_FIRST: 0, VIOLATION: 0, UNDECIDED: 0}
    for result in rounds:
        results[result["stop"][0]] = results.get(result["stop"][0], 0) + 1
    return {"rounds": len(rounds), "results": results,
            "as expected": sum(1 for result in rounds if result["stop"][0] in (STOP_FIRST, GO_FIRST)
                               and not result.get("problems")),
            "with problems": sum(1 for result in rounds if result.get("problems")),
            "program let run": sum(1 for result in rounds if result["program"]["let run (go)"]),
            "program created": sum(1 for result in rounds if result["program"]["created"]),
            "Stop before the answer to launch": sum(1 for result in rounds
                                                    if result["editor"]["Stop before the answer to launch"])}


def outcome(summary):
    """"failed" for a violation or a round with problems, "inconclusive" when any round is 判定不能
    (or none ran), else "passed"."""
    if summary["results"].get(VIOLATION) or summary["with problems"]:
        return "failed"
    if not summary["rounds"] or summary["as expected"] != summary["rounds"]:
        return "inconclusive"
    return "passed"


@on_request
def stop_right_after_the_launch(place, options):
    """S-R: Stop `d` ms after VS Code sends `launch`, `--rounds` times for each of `--delays`. Each
    round must end in the editor with 0 and nothing left, and is told apart: Stop first (the program
    was never let run), go first (a normal Stop of a program that was let run before atc could know
    of the Stop), violation (let run after atc had read the Stop: the run stops at once), or 判定不能.
    A round is recorded (`--report`) from its start, with what was seen and why it was judged so.
    The check fails for a violation or a round that ended otherwise, and is INCONCLUSIVE when any
    round is 判定不能. The place stays, with the rounds in "S-R rounds.json": until the system
    restarts while the end of a round is not confirmed (also when Ctrl+C or a failure ends the run
    first), and for a violation."""
    if not WINDOWS:
        expect(developer_mode(), "S-R needs Developer mode (DevToolsSecurity -status)")
    rounds, problems = [], []
    note("S-R", rounds)
    place.closers.append(lambda: keep_rounds(place, rounds))
    # What the place was before the rounds: each lets it go back to this once its end is confirmed.
    kept = place.keep
    editor = Editor(place, options)
    observer = SessionObserver(place.state)
    place.closers.append(observer.close)
    for delay in map(int, options.delays.split(",")):
        for number in range(1, options.rounds + 1):
            result = stop_round(place, editor, observer, delay, number, rounds, kept)
            program = result["program"]
            print("  S-R d=%3d ms #%d: %s (%s); the program %s; Stop before the answer to launch: %s"
                  % (delay, number, *result["stop"], "was let run" if program["let run (go)"] else
                     "was created, not let run" if program["created"] else "was not created",
                     result["editor"]["Stop before the answer to launch"]), flush=True)
            judge_round(place, result, problems, kept)
    summary = tally(rounds)
    note("S-R summary", summary)
    print("  S-R: %d rounds: %s" % (summary["rounds"], ", ".join("%s %d" % item for item in summary["results"].items())),
          flush=True)
    verdict = outcome(summary)
    # Also what `judge_round` should have stopped already: a round that failed never passes.
    expect(verdict != "failed", "rounds with a violation or that did not end in the editor as expected",
           problems or summary["results"])
    if verdict == "inconclusive":
        raise Inconclusive("%d of %d rounds are 判定不能" % (summary["rounds"] - summary["as expected"], summary["rounds"]))


@windows_on_request
def gdb_stop_right_after_the_launch(place, options):
    """S-R with GDB on Windows (DBG3_DESIGN.md 7.5), as `stop_right_after_the_launch`."""
    stop_right_after_the_launch(place, options)


def expect_ended_in_the_editor(place, editor, cli, result):
    expect(result["code"] == 0 and "ended in the editor" in cli.stderr(), "result", result["code"], cli.stderr())
    expect("every process of the session has ended" in cli.stderr(), "not reclaimed", cli.stderr())
    expect(result["stop"][0] != "violation", "a go with proceed: true after the Stop was read", result["stop"])
    if result["stop"][0] == "stop first":
        expect("started (process" not in cli.stderr() and "[1:out]" not in cli.stdout(), "the program ran",
               cli.stderr())
    ended(place, editor)


def until_the_dialog(place, cli):
    """atc has answered the launch hook, which asks LLDB to create the program, and the person sees
    macOS's dialog."""
    until("atc's answer to the launch", lambda: glob.glob(os.path.join(place.state, "sessions", "*", "gen",
                                                                       "1.ready.json")) or cli.process.poll() is not None, 60)
    expect(cli.process.poll() is None, "atc ended", cli.stderr())
    answer, _ = ask("macOS asks for a password to let the debugger take control. Do not answer it yet. Is the "
                    "dialog shown?")
    expect(answer != "no", "no dialog: stopped here (DBG3_DESIGN.md 7.1)")


def stop_while_macos_asks(place, options, name, action):
    """The first session of S-G and S-H. Its place stays kept: the caller lets it go only once all
    that it checks has passed, also a later session in the same place."""
    expect(not developer_mode(), "Developer mode is enabled, so macOS shows no dialog: %s needs it disabled "
           "(DBG3_DESIGN.md 7.2)" % name)
    editor = Editor(place, options)
    observer = SessionObserver(place.state)
    place.closers.append(observer.close)
    # Kept until every end in the place is seen confirmed (INVARIANTS.md 12).
    place.keep = True
    began = time.monotonic()
    cli = place.start("B")
    until_the_dialog(place, cli)
    editor.press("stop")
    # VS Code ends an adapter host that does not answer `disconnect` after about 2 seconds.
    time.sleep(3)
    ask(action)
    cli.finish(90)
    result = observation(observer, place, cli, began, DEBUGGING)
    files = observer.of(result["session"])
    stops = [entry["gone"] for name, entries in files.items() if name.startswith("status/") for entry in entries
             if event_of(entry) == "disconnecting" and entry["gone"] and entry.get("removed") == "alone"]
    launched = [entry["appeared"] for entry in files.get("gen/1.launched.json", [])]
    result["disconnecting read before launched"] = order(stops[0], launched[0]) if stops and launched else None
    note(name, result)
    print(json.dumps({key: result[key] for key in ("code", "seconds", "stop", "disconnecting read before launched",
                                                     "running", "zombies")}, ensure_ascii=False), flush=True)
    expect_ended_in_the_editor(place, editor, cli, result)
    expect(result["stop"][0] == "stop first", "the program was let run", result["stop"])
    expect(not result["programs"], "a program of the session is left", result["programs"])
    return editor


@on_request
def stop_while_macos_asks_then_answer(place, options):
    """S-G (by hand, Developer mode disabled): Stop in VS Code while macOS asks, then the password."""
    editor = stop_while_macos_asks(place, options, "S-G", "Now answer the dialog with your password.")
    # The answer is kept for a while, so the next start asks nothing and runs.
    cli = place.start("A")
    expect(cli.finish(90) == 0 and "exited with code 0" in cli.stderr(), "the next start", cli.stderr())
    ended(place, editor)
    place.keep = False


@on_request
def stop_while_macos_asks_then_cancel(place, options):
    """S-H (by hand, Developer mode disabled): Stop in VS Code while macOS asks, then Cancel."""
    stop_while_macos_asks(place, options, "S-H", "Now cancel the dialog.")
    place.keep = False


# ---------------------------------------------------------------- Windows (GDB)
#
# The same window, extension, atc, adapter host, and GDB as a user has them, with the Windows
# ends of DBG1_WINDOWS_SPEC.md 2, 4, and 5. Until atc chooses GDB for everyone, these need an atc
# built to choose it (DBG1_WINDOWS_SPEC.md 18).

def runs_of(place, command):
    """A pattern for the processes that run `command` with the atc that the run was given, as VS Code
    or a check starts it (its path is quoted when it holds a space) and as cmd.exe does (always
    quoted here, and two spaces after it). The whole path counts, so neither another atc of the same
    name nor a stand-in for atc (`stdio_probe`) is taken for it."""
    path = re.escape(place.atc)
    return r'^(?i:"%s"|%s)\s+debugger %s(?:\s|$)' % (path, path, command)


def host_of(place):
    return runs_of(place, "adapter-host")


def owner_of(place):
    return runs_of(place, "start")


@contextlib.contextmanager
def suspended(place, key):
    """Pauses the process `key` of the run for the block. When it cannot be continued, that is told and
    the place stays, but what ended the block (a failure, or Ctrl+C) stays what ends the check."""
    expect(winproc.suspend(key), "the process could not be paused", key)
    try:
        yield
    except BaseException:
        try:
            winproc.resume(key)
        except Exception as error:  # noqa: BLE001 - told here, whatever it is
            place.hold(REFUSAL)
            print("warning: a paused process of the run was not continued: %s" % error, flush=True)
        raise
    expect(winproc.resume(key), "the process could not be continued", key)


def note(name, value):
    """Keeps an observation for `--report`."""
    REPORT.setdefault(name, []).append(value)


def dap(editor, command, body):
    """A request of the window's active debug session to its adapter, as the debug views make them."""
    return editor.step("request", command=command, body=body)


def frame_of(editor):
    thread = editor.step("state")["stops"][-1]
    return dap(editor, "stackTrace", {"threadId": thread, "startFrame": 0, "levels": 1})["stackFrames"][0]


def children(editor, variable):
    answer = dap(editor, "variables", {"variablesReference": variable["variablesReference"]})
    return {child["name"]: child for child in answer["variables"]}


def locals_of(editor):
    scopes = dap(editor, "scopes", {"frameId": frame_of(editor)["id"]})["scopes"]
    return children(editor, scopes[0])


def values_of(editor, variable):
    return [child["value"] for child in children(editor, variable).values()]


def session_directory(place):
    sessions = until("one session", lambda: place.sessions() if len(place.sessions()) == 1 else None)
    return os.path.join(place.state, "sessions", sessions[0])


def restarts_in(log):
    """For each Restart in a log of the driver: when VS Code asked, when the old adapter's host
    ended, when VS Code ended that debug session, and when it started the next adapter."""
    found, pending = [], None
    for entry in log:
        kind = entry["kind"]
        if kind == "request" and entry.get("command") in ("terminate", "disconnect") and entry.get("restart") is True:
            pending = pending or {"asked": entry["at"]}
        elif pending and kind in ("exit", "terminated", "error"):
            pending.setdefault(kind, entry["at"])
            if kind == "error":
                pending.setdefault("message", entry.get("message"))
        elif pending and kind == "willStart":
            pending["next"] = entry["at"]
            found.append(pending)
            pending = None
    return found


def expect_restart_order(log):
    restarts = restarts_in(log)
    for restart in restarts:
        expect("exit" in restart and restart["exit"] <= restart["next"], "the next adapter started first", restart)
    note("restart order", [{name: at - restart["asked"] if isinstance(at, int) else at for name, at in restart.items()}
                           for restart in restarts])
    return restarts


def busy(count):
    """Keeps `count` processors busy until the processes are ended (they are in the job of the run).
    The interpreter itself, not the launcher of a virtual environment, which would leave it running."""
    python = getattr(sys, "_base_executable", None) or sys.executable
    return [subprocess.Popen([python, "-c", "while True: pass"]) for _ in range(count)]


def finished(place, editor, cli, code=0, limit=60):
    """atc ended with `code`, reclaimed everything, and the window left the session."""
    expect(cli.finish(limit) == code, "exit code", code, cli.stderr())
    expect("every process of the session has ended" in cli.stderr(), "not reclaimed", cli.stderr())
    ended(place, editor)


def in_terminal(place, editor, problem, sample=1):
    """Runs `atc debugger start` in the integrated terminal of the window, with its output in files."""
    out, err = (os.path.join(place.root, "terminal-%d.%s" % (editor.next, name)) for name in ("out", "err"))
    script = os.path.join(place.root, "start-%d.cmd" % editor.next)
    place.write(script, '@"%s" debugger start %s --sample %d > "%s" 2> "%s"\r\n' % (place.atc, problem, sample, out, err))
    shell = os.path.join(os.environ["SystemRoot"], "System32", "cmd.exe")
    return editor.step("terminal", shellPath=shell, shellArgs=["/d", "/c", script], cwd=place.contest), out, err


def text_of(path):
    with contextlib.suppress(OSError), open(path, encoding="utf-8", errors="replace") as file:
        return file.read()
    return None


def kinds(log):
    return [(entry["kind"], entry.get("command") or entry.get("event"), entry.get("code")) for entry in log]


@windows_check
def gdb_debug_in_the_window(place, options):
    """Breakpoints set before the start and changed while stopped, the current line, steps, local
    variables with STL containers, the sample, both outputs, the exit code, and nothing left."""
    editor, cli = debugging(place, options)
    source = os.path.join(place.contest, "A.cpp")
    log = editor.step("log")
    note("setBreakpoints before configurationDone", {
        "order": [(entry["kind"], entry.get("command")) for entry in log
                  if entry.get("command") in ("setBreakpoints", "configurationDone", "launch")],
        "answers": [entry["body"] for entry in log if entry["kind"] == "response" and entry["command"] == "setBreakpoints"],
        "changes": [entry["body"] for entry in log if entry["kind"] == "event" and entry["event"] == "breakpoint"]})
    cli.wait_for("[1:out] A.cpp n=3")
    cli.wait_for("[1:err] start")
    frame = frame_of(editor)
    expect(same_file(frame["source"]["path"], source), "the frame names another source", frame)
    values = locals_of(editor)
    expect(values["n"]["value"] == "3", "n", values["n"])
    expect(values_of(editor, values["a"]) == ["10", "20", "30"], "vector", values_of(editor, values["a"]))
    rows = children(editor, values["dp"])
    expect(len(rows) == 4 and all(len(children(editor, row)) == 3 for row in rows.values()), "nested vector", rows)
    # GDB's adapter shows a map as its keys and values in turn.
    expect(values_of(editor, values["count"]) == ['"one"', "1", '"two"', "2"], "map", values_of(editor, values["count"]))
    expect(values_of(editor, values["seen"]) == ["5", "7"], "set", values_of(editor, values["seen"]))
    note("variables", {name: values[name]["value"] for name in ("n", "a", "dp", "count", "seen")})
    editor.step("command", name="workbench.view.debug")
    time.sleep(1)
    # The launch hook's own breakpoint at `main` is not shown (DBG1_WINDOWS_SPEC.md 5.1).
    marks = editor.rows(".debug-breakpoints .monaco-list-row")
    note("rows of the breakpoints view", marks)
    # The rest are the exception filters that GDB's adapter offers.
    lines = [row for row in marks if ".cpp" in row]
    expect(len(lines) == 1 and lines[0].startswith("A.cpp") and lines[0].endswith(str(marker(source, "loop"))),
           "breakpoints", marks)
    # Make room, open the local variables, and expand two containers from below.
    variable = ".debug-variables .monaco-list-row"
    editor.look(clicks=[(".pane-header", name) for name in ("Breakpoints", "Call Stack", "Watch")])
    if not any(row.startswith("n") for row in editor.rows(variable)):
        editor.look(clicks=[(variable, "Locals")])
    editor.look(image="gdb-stopped.png", clicks=[(variable, "seen"), (variable, "count"), (variable, "a")])
    shown = editor.rows(variable)
    note("rows of the variables view", shown)
    expect(any(row.startswith("n") and row.endswith("3") for row in shown), "the window shows no n", shown)
    expect(editor.look("document.querySelectorAll('.debug-top-stack-frame-line').length") > 0, "no current line")
    # GDB steps into the functions of libstdc++ too (`a[i]` comes before `add`): out of them again.
    entered = []
    for _ in range(4):
        count = editor.stop_count()
        editor.press("stepInto")
        editor.wait_stop(count + 1)
        state = editor.step("state")
        if same_file(state["file"], source):
            break
        entered.append(os.path.basename(state["file"]))
        count = editor.stop_count()
        editor.press("stepOut")
        editor.wait_stop(count + 1)
    note("Step Into entered first", entered)
    expect(editor.step("state")["line"] == marker(source, "callee"), "stepInto", editor.step("state"))
    for command, name in (("stepOut", "loop"), ("stepOver", "after")):
        count = editor.stop_count()
        editor.press(command)
        editor.wait_stop(count + 1)
        expect(editor.step("state")["line"] == marker(source, name), command, editor.step("state"))
    expect(locals_of(editor)["sum"]["value"] == "10", "a value after the steps")
    # The breakpoint in the loop goes and one at the end comes, while the program is stopped.
    editor.step("clear")
    editor.step("breakpoint", file=source, line=marker(source, "end"))
    count = editor.stop_count()
    editor.press("continue")
    editor.wait_stop(count + 1)
    expect(editor.step("state")["line"] == marker(source, "end"), "the changed breakpoints", editor.step("state"))
    expect(locals_of(editor)["sum"]["value"] == "60", "sum at the end")
    expect(editor.step("state")["terminals"] == 0, "a terminal was opened")
    editor.step("clear")
    editor.press("continue")
    finished(place, editor, cli)
    expect(cli.stdout() == "[1:out] A.cpp n=3\n[1:out] sum=60 extra=3\n", "stdout", cli.stdout())
    expect("[1:err] start\n" in cli.stderr() and "[1:err] done\n" in cli.stderr(), "stderr", cli.stderr())
    expect("run 1 exited with code 0" in cli.stderr(), "exit code", cli.stderr())
    expect(not os.path.exists(os.path.join(place.workspace, ".vscode")), "files were left in the workspace")
    expect(editor.look("document.querySelectorAll('.notification-toast').length") == 0, "a notification is shown")


@windows_check
def gdb_samples_exit_codes_and_crashes(place, options):
    """Sample 2 with a nonzero exit code, abort(), and a write through a null pointer, one after
    another in the same window."""
    editor = Editor(place, options)
    cli = place.start("A", sample=2)
    finished(place, editor, cli)
    expect(cli.stdout() == "[1:out] A.cpp n=2\n[1:out] sum=3 extra=0\n", "sample 2", cli.stdout())
    expect("run 1 exited with code 1" in cli.stderr(), "exit code 1", cli.stderr())
    # abort(): the window stops at the signal, and the program ends with 0xC0000409 afterwards.
    count = editor.stop_count()
    cli = place.start("D", sample=1)
    editor.wait_stop(count + 1)
    stops = [entry["body"] for entry in editor.step("log") if entry.get("event") == "stopped"]
    editor.press("continue")
    finished(place, editor, cli)
    expect(re.search(r"run 1 exited with code (-1073740791|3221226505)", cli.stderr()), "abort", cli.stderr())
    note("abort", {"stopped": stops, "stderr": cli.stderr()})
    # A write through a null pointer stops again after Continue; Stop ends it, with no exit code.
    count = editor.stop_count()
    cli = place.start("D", sample=2)
    editor.wait_stop(count + 1)
    editor.press("continue")
    editor.wait_stop(count + 2)
    stops = [entry["body"] for entry in editor.step("log") if entry.get("event") == "stopped"]
    editor.press("stop")
    finished(place, editor, cli)
    expect("ended in the editor" in cli.stderr() and "exited with code" not in cli.stderr(), "null", cli.stderr())
    note("access violation", {"stopped": stops, "stderr": cli.stderr()})


@windows_check
def gdb_restart_in_the_window(place, options):
    """Restart while stopped and while running, twice each: the same input and program, the
    outputs apart, and the old adapter's host ends before VS Code starts the next one."""
    editor, cli = debugging(place, options)
    source = os.path.join(place.contest, "A.cpp")
    program = os.path.join(session_directory(place), "program", "main.exe")

    def identity():
        status = os.stat(program)
        return status.st_ino, status.st_mtime_ns, status.st_size

    first = identity()
    # The sample on disk does not matter any more: the session has its own input.
    place.write(os.path.join(place.contest, "tests", "A", "sample-1.in"), "1\n99\n")
    editor.step("log")
    for run in (2, 3):
        count = editor.stop_count()
        editor.press("stepOver")
        editor.wait_stop(count + 1)
        editor.press("restart")
        editor.wait_stop(count + 2)
        cli.wait_for("[%d:out] A.cpp n=3" % run)
        expect(editor.step("state")["line"] == marker(source, "loop"), "not a new run", editor.step("state"))
        expect(locals_of(editor)["n"]["value"] == "3", "another input")
    expect(identity() == first, "the program was built again")
    expect_restart_order(editor.step("log"))
    editor.step("clear")
    editor.press("continue")
    finished(place, editor, cli)
    lines = cli.stdout().splitlines()
    expect(lines == ["[1:out] A.cpp n=3", "[2:out] A.cpp n=3", "[3:out] A.cpp n=3", "[3:out] sum=60 extra=3"], "runs", lines)
    expect("run 3 exited with code 0" in cli.stderr() and "run 1 exited" not in cli.stderr()
           and "run 2 exited" not in cli.stderr(), "exit codes of restarted runs", cli.stderr())
    # While the program writes without an end.
    cli = place.start("C")
    until("output of run 1", lambda: len(cli.out) > 100000)
    for run in (2, 3):
        pressed = time.monotonic()
        editor.press("restart")
        cli.wait_for("[%d:out] " % run)
        note("restart while running", {"run": run, "to its output (ms)": round((cli.when("[%d:out] " % run) - pressed) * 1000)})
    editor.press("stop")
    finished(place, editor, cli)
    out = cli.stdout()
    expect("[1:out]" not in out[out.index("[2:out]"):] and "[2:out]" not in out[out.index("[3:out]"):],
           "output of an old run after a new one")
    expect_restart_order(editor.step("log"))


@windows_check
def gdb_restart_pressed_again_and_again(place, options):
    """Restart pressed two and three times in a row, while the program is stopped and while it runs.
    VS Code overlaps the Restarts: the second one closes the adapter that the first one started,
    which atc takes as part of the Restart (F-4 of DBG1-WF), and the next run starts. VS Code itself
    may end the debug session a moment later, when the first Restart fails (DBG1_WF_WINDOWS_RESULTS.md
    6.4): that is an end in the editor, never a failure, and nothing is left."""
    source = os.path.join(place.contest, "A.cpp")
    editor = None
    for running in (False, True):
        for presses in (2, 3):
            if running:
                editor.step("clear")
                cli = place.start("C")
                until("output", lambda: len(cli.out) > 100000)
            else:
                editor, cli = debugging(place, options, editor=editor)
            before = len(re.findall(r"run \d+ started", cli.stderr()))
            editor.step("log")
            pressed = time.monotonic()
            for _ in range(presses):
                editor.press("restart")
            until("a new run", lambda: len(re.findall(r"run \d+ started", cli.stderr())) > before
                  or cli.process.poll() is not None, 60)
            time.sleep(4)
            went_on = cli.process.poll() is None
            if went_on:
                editor.step("clear")
                editor.press("stop" if running else "continue")
            code = cli.finish(60)
            expect("every process of the session has ended" in cli.stderr(), "not reclaimed", cli.stderr())
            # VS Code ends the session itself when its first Restart fails: in the editor once a run
            # is going, else before a program ran. Never a crash, a lost host, or an unknown end.
            reason = cli.stderr().splitlines()[-2]
            expect((code, reason) in ((0, "atc: the debug session ended in the editor"),
                                      (1, "atc: the program could not be started: the debug session ended before "
                                          "the program ran")), "reason", code, cli.stderr())
            ended(place, editor)
            log = editor.step("log")
            note("Restart pressed again and again", {
                "while": "running" if running else "stopped", "presses": presses,
                "runs": re.findall(r"run (\d+) started", cli.stderr()), "went on for 4 s": went_on,
                "ended by VS Code after (s)": None if went_on else round(time.monotonic() - pressed, 1),
                "code": code, "reason": reason, "editor": kinds(log)})


@windows_check
def gdb_restart_without_an_answer(place, options):
    """GDB does not answer at all (its threads are suspended) when Restart is pressed: atc ends the
    session within its limit as a failure, and everything is reclaimed. Whether the window gets out
    of the session is recorded: VS Code waits for the answer of the Restart without an end."""
    editor, cli = debugging(place, options, "B", "spawned")
    editor.step("log")
    expect(winproc.suspend(place.watcher.key(r"gdb\.exe")), "GDB could not be suspended")
    pressed = time.monotonic()
    editor.press("restart")
    expect(cli.finish(60) == 1, "atc did not fail", cli.stderr())
    expect("every process of the session has ended" in cli.stderr(), "not reclaimed", cli.stderr())
    seconds = round(time.monotonic() - pressed, 1)
    left = None
    with contextlib.suppress(CheckError):
        until("the debug session to end in the window", lambda: editor.step("state")["session"] is None, 30)
        left = round(time.monotonic() - pressed, 1)
    note("Restart without an answer", {"atc ended after (s)": seconds, "the window left the session after (s)": left,
                                       "stderr": cli.stderr(), "editor": kinds(editor.step("log"))})
    expect("the restart of the program was not confirmed" in cli.stderr(), "reason", cli.stderr())
    # VS Code keeps a debug session whose Restart got no answer (a limitation of VS Code, recorded).
    place.expect_nothing_left(pattern=DEBUGGING)


@windows_check
def gdb_stop_in_the_gap_of_a_restart(place, options):
    """Stop in VS Code, and atc's interrupt, after VS Code ended the old adapter of a Restart and
    before it starts the next one."""
    editor, cli = debugging(place, options)
    count = editor.stop_count()
    editor.step("gap", action="stop")
    editor.press("restart")
    until("a new run or the end", lambda: editor.stop_count() > count or cli.process.poll() is not None, 30, 0.1)
    went_on = cli.process.poll() is None
    if went_on:
        editor.press("stop")
    finished(place, editor, cli)
    note("Stop in the gap of a Restart", {"the next run started": went_on, "stderr": cli.stderr(),
                                          "editor": kinds(editor.step("log"))})
    # atc's interrupt in the gap
    editor, cli = debugging(place, options, editor=editor)
    gap = os.path.join(editor.steps, "gap")
    editor.step("gap", action="mark")
    editor.press("restart")
    until("the gap", lambda: os.path.exists(gap), 30, 0.005)
    cli.signal()
    finished(place, editor, cli)
    os.unlink(gap)
    expect("[2:out]" not in cli.stdout(), "a run started after atc ended the session", cli.stdout())
    note("interrupt in the gap of a Restart", {"stderr": cli.stderr(), "editor": kinds(editor.step("log"))})


@windows_check
def gdb_stop_interrupt_and_the_programs_children(place, options):
    """Stop in the window and Ctrl+Break in atc, each with a child and a grandchild of the program,
    a parent that ends before its children, and a child that asks to leave the job."""
    programs = r"program\\main\.exe"
    editor, cli = debugging(place, options, "B", "spawned")
    until("three programs", lambda: len(place.watcher.alive(programs)) == 3)
    editor.press("stop")
    finished(place, editor, cli)
    expect("ended in the editor" in cli.stderr(), "reason", cli.stderr())
    editor, cli = debugging(place, options, "B", "spawned", editor=editor)
    until("three programs", lambda: len(place.watcher.alive(programs)) == 3)
    cli.signal()
    finished(place, editor, cli)
    expect("without the editor" not in cli.stderr(), "the extension did not stop it", cli.stderr())
    editor.step("clear")
    cli = place.start("B", sample=3)  # The parent ends, its children stay until the job ends.
    finished(place, editor, cli)
    expect("run 1 exited with code 0" in cli.stderr(), "exit", cli.stderr())
    cli = place.start("B", sample=2)  # The child asks to leave the job.
    cli.wait_for("[1:err] the job refused to let it leave")
    until("three programs", lambda: len(place.watcher.alive(programs)) == 3)
    cli.signal()
    finished(place, editor, cli)


@windows_check
def gdb_stop_without_an_answer(place, options):
    """GDB does not answer (all its threads are suspended) when Stop is pressed: atc ends it without
    the editor, and the window gets out of the session."""
    editor, cli = debugging(place, options, "B", "spawned")
    editor.step("log")
    expect(winproc.suspend(place.watcher.key(r"gdb\.exe")), "GDB could not be suspended")
    pressed = time.monotonic()
    editor.press("stop")
    finished(place, editor, cli)
    note("Stop without an answer", {"seconds": round(time.monotonic() - pressed, 1), "stderr": cli.stderr(),
                                    "editor": kinds(editor.step("log"))})


@windows_check
def gdb_ends_that_nobody_asked_for(place, options):
    """GDB crashes and the adapter host is killed: failures, never a Stop, and nothing is left,
    although VS Code still sends `disconnect` afterwards."""
    editor, cli = debugging(place, options, "B", "spawned")
    editor.step("log")
    winproc.terminate(place.watcher.key(r"gdb\.exe"), 0xC0000005)
    finished(place, editor, cli, code=1)
    expect("the debug adapter failed: it ended unexpectedly (exit code -1073741819)" in cli.stderr(), "crash", cli.stderr())
    expect("ended in the editor" not in cli.stderr(), "a crash taken for a Stop", cli.stderr())
    note("GDB crashed", {"stderr": cli.stderr(), "editor": kinds(editor.step("log"))})
    editor, cli = debugging(place, options, "B", "spawned", editor=editor)
    editor.step("log")
    winproc.terminate(place.watcher.key(host_of(place)))
    finished(place, editor, cli, code=1)
    expect("the debug adapter host disappeared" in cli.stderr(), "host", cli.stderr())
    note("host killed", {"stderr": cli.stderr(), "editor": kinds(editor.step("log"))})


@windows_check
def gdb_the_owner_is_killed(place, options):
    """atc itself is killed: its host ends GDB and the program, the window gets out of the session,
    and the next atc removes the files."""
    editor, cli = debugging(place, options, "B", "spawned")
    old = place.sessions()
    cli.process.kill()
    cli.finish()
    until("the debug session to end in the window", lambda: editor.step("state")["session"] is None, 20)
    place.expect_nothing_left(files=False, pattern=DEBUGGING)
    note("owner killed", {"sessions left": place.sessions()})
    editor.step("clear")
    editor, cli = debugging(place, options, editor=editor)
    expect(not set(old) & set(place.sessions()), "the next atc did not remove the old session", place.sessions())
    editor.step("clear")
    editor.press("continue")
    finished(place, editor, cli)


@windows_check
def gdb_the_owner_and_the_host_are_killed_together(place, options):
    """atc and its adapter host are killed at once. Nothing may run afterwards. A later atc decides
    about the files from what is left, and may find the end unconfirmed."""
    editor, cli = debugging(place, options, "B", "spawned")
    owner, host = place.watcher.key(owner_of(place)), place.watcher.key(host_of(place))
    expect(winproc.terminate_all([owner, host]) == [], "they were not ended")
    cli.finish()
    until("the debug session to end in the window", lambda: editor.step("state")["session"] is None, 20)
    place.expect_nothing_left(files=False, pattern=DEBUGGING)
    old = place.sessions()
    editor.step("clear")
    count = editor.stop_count()
    source = os.path.join(place.contest, "A.cpp")
    editor.step("breakpoint", file=source, line=marker(source, "loop"))
    cli = place.start()
    until("the next session to stop or end", lambda: editor.stop_count() > count or cli.process.poll() is not None, 60, 0.1)
    if cli.process.poll() is None:
        editor.step("clear")
        editor.press("continue")
        cli.finish()
    note("owner and host killed", {"sessions before": old, "next atc": cli.stderr(), "sessions after": place.sessions()})


@windows_check
def gdb_the_extension_host_is_killed(place, options):
    """The extension host of an ordinary window (the extension is installed, not in development)
    ends abnormally while a program is stopped. VS Code starts it again, and the window takes the
    next session."""
    editor, cli = debugging(place, options, "B", "spawned", editor=Editor(place, options, installed=True))
    first = editor.registered()["pid"]
    winproc.terminate(place.watcher.recorded(first))
    expect(cli.finish() == 0, "atc reported a failure", cli.stderr())
    expect("the editor was closed while the program was debugged" in cli.stderr(), "reason", cli.stderr())
    expect("every process of the session has ended" in cli.stderr(), "not reclaimed", cli.stderr())
    place.expect_nothing_left(pattern=DEBUGGING)
    editors = os.path.join(place.state, "editors")
    again = until("the extension host to register again",
                  lambda: [name for name in os.listdir(editors) if not name.startswith("%d-" % first)], 90)
    editor.registration = os.path.join(editors, again[0])
    editor.step("ping", limit=60)
    editor.step("clear")
    editor, cli = debugging(place, options, editor=editor)
    editor.step("clear")
    editor.press("continue")
    finished(place, editor, cli)
    note("extension host killed", {"first": first, "again": editor.registered()["pid"]})


@windows_check
def gdb_vscode_is_killed(place, options):
    editor, cli = debugging(place, options, "B", "spawned")
    editor.process.kill()
    expect(cli.finish() == 0, "atc reported a failure", cli.stderr())
    expect("the editor was closed while the program was debugged" in cli.stderr(), "reason", cli.stderr())
    expect("every process of the session has ended" in cli.stderr(), "not reclaimed", cli.stderr())
    place.expect_nothing_left(pattern=DEBUGGING)


@windows_check
def gdb_the_window_is_closed(place, options):
    editor, cli = debugging(place, options, "B", "spawned")
    editor.step("command", name="workbench.action.closeWindow")
    expect(cli.finish() == 0, "atc reported a failure", cli.stderr())
    expect("every process of the session has ended" in cli.stderr(), "not reclaimed", cli.stderr())
    place.expect_nothing_left(pattern=DEBUGGING)
    note("window closed", cli.stderr())


@windows_check
def gdb_the_terminal_of_atc_is_closed(place, options):
    """atc runs in the integrated terminal of the window, and the terminal is closed while the
    program is stopped: atc ends the session without the editor before Windows ends it."""
    editor = Editor(place, options)
    source = os.path.join(place.contest, "B.cpp")
    editor.step("breakpoint", file=source, line=marker(source, "spawned"))
    index, out, err = in_terminal(place, editor, "B")
    editor.wait_stop(1)
    owner = place.watcher.key(owner_of(place))
    closed = time.monotonic()
    editor.step("closeTerminal", index=index)
    until("atc to end", lambda: owner not in place.watcher.alive(), 20)
    gone = time.monotonic() - closed
    until("the debug session to end in the window", lambda: editor.step("state")["session"] is None, 20)
    place.expect_nothing_left(files=False, pattern=DEBUGGING)
    note("terminal closed", {"atc ended after (s)": round(gone, 2), "stderr": text_of(err), "sessions": place.sessions()})
    editor.step("clear")
    editor, cli = debugging(place, options, editor=editor)
    editor.step("clear")
    editor.press("continue")
    finished(place, editor, cli)


@windows_check
def gdb_the_window_with_atc_in_its_terminal_is_closed(place, options):
    """The window that runs atc in its terminal is closed: atc and the adapter host go at about the
    same time. Nothing may run afterwards, and a later atc decides about the files."""
    editor = Editor(place, options)
    source = os.path.join(place.contest, "B.cpp")
    editor.step("breakpoint", file=source, line=marker(source, "spawned"))
    _, out, err = in_terminal(place, editor, "B")
    editor.wait_stop(1)
    editor.step("command", name="workbench.action.closeWindow")
    editor.process.wait(30)
    place.expect_nothing_left(files=False, pattern=DEBUGGING)
    old = place.sessions()
    later = Editor(place, options)
    source = os.path.join(place.contest, "A.cpp")
    later.step("breakpoint", file=source, line=marker(source, "loop"))
    cli = place.start()
    until("the next session to stop or end", lambda: later.stop_count() > 0 or cli.process.poll() is not None, 60, 0.1)
    if cli.process.poll() is None:
        later.step("clear")
        later.press("continue")
        cli.finish()
    note("window with atc in its terminal closed",
         {"stderr in the terminal": text_of(err), "sessions": old, "next atc": cli.stderr(), "after": place.sessions()})


# ---- The Watch in a terminal that is closed while it debugs.

# What atc may take from the end of its terminal to its own end. Windows ends it after about 5 s.
CLOSE_LIMIT = 4.0
# What Windows ends a program with whose console was closed.
CONSOLE_CLOSED = 0xC000013A
# What the Watch and its debugging run: the debugger, and the normal tests and the Stress Test of `WatchRound`.
WATCHING = DEBUGGING + r"|[\\/]E\.exe|A_gen\.py"
WATCH_STATES = ("preparing", "running", "stopped", "quit", "escape", "reserved", "stop", "restart", "tests", "stress",
                "hung")


class ConsoleOfTheWatch:
    """The Watch in a console window of the run itself, as a terminal of its own has it."""

    def __init__(self, place, editor):
        self.console = conpty.Console([place.atc, "watch"], place.contest, place.environment())
        place.watcher.add(self.console.pid)
        self.type = self.console.type

    def close(self, owner, codes=(CONSOLE_CLOSED,)):
        """Returns the seconds until atc had ended, and its exit code, which must be one of `codes`."""
        ended = self.console.close()
        expect(ended is not None, "atc did not end")
        expect(ended[1] in codes, "exit code", ended[1])
        return ended


class TerminalOfTheWatch:
    """The Watch in the integrated terminal of the window, started from a shell as a user starts it."""

    def __init__(self, place, editor, shell="powershell", close="workbench.action.terminal.kill"):
        self.place, self.editor, self.command = place, editor, close
        if shell == "bash":
            # An interactive one, which then starts the Watch by what is typed.
            index = editor.step("terminal", shellPath=git_bash(), shellArgs=["--login", "-i"], cwd=place.contest)
            time.sleep(4)
            editor.step("send", index=index, text='"%s" watch\r' % place.atc.replace("\\", "/"))
        else:
            path = os.path.join(os.environ["SystemRoot"], "System32", "WindowsPowerShell", "v1.0", "powershell.exe")
            index = editor.step("terminal", shellPath=path, cwd=place.contest,
                                shellArgs=["-NoLogo", "-NoProfile", "-Command", '& "%s" watch' % place.atc])
        self.type = lambda text: editor.step("send", index=index, text=text)
        self.show = lambda: editor.step("command", name="workbench.action.terminal.focus")

    def close(self, owner, codes=()):
        """With VS Code's own command. The window may be gone before it can answer. The exit code is not
        known here: atc is a child of the shell."""
        self.show()
        time.sleep(0.3)
        closed = time.monotonic()
        with contextlib.suppress(CheckError):
            self.editor.step("command", name=self.command, limit=1)
        until("atc to end", lambda: owner not in self.place.watcher.alive(), 20)
        return time.monotonic() - closed, None


def git_bash():
    return os.path.join(os.environ.get("ProgramFiles", ""), "Git", "bin", "bash.exe")


def save_again(place, problem):
    with open(os.path.join(place.contest, problem + ".cpp"), "a", encoding="utf-8", newline="") as file:
        file.write("\n")


def watch_until(place, editor, terminal, state):
    """The Watch in `terminal` debugs, and is in `state` now. Returns the process of the Watch."""
    path = r"[\\/]".join(re.escape(part) for part in re.split(r"[\\/]", place.atc))
    owner = place.watcher.key(r'^"?(?i:%s)"?\s+watch\s*$' % path, 30)
    problem = "E" if state == "running" else "A"
    # The Watch shows a problem once it sees it saved. Its normal tests are over before the debugging.
    tests = r"g\+\+|cc1plus|[\\/]%s\.exe" % problem
    for _ in range(5):
        time.sleep(2)
        save_again(place, problem)
        with contextlib.suppress(CheckError):
            until("the normal tests", lambda: place.watcher.alive(tests), 4)
            break
    until("the end of the normal tests", lambda: not place.watcher.alive(tests), 60)
    time.sleep(1.5)
    editor.step("clear")
    source = os.path.join(place.contest, "A.cpp")
    editor.step("breakpoint", file=source, line=marker(source, "loop"))
    stops = editor.stop_count()
    # Only a sample can be debugged. Until one is chosen, the first key only opens the problem.
    for key in ("D", "\x1b[B", "D"):
        terminal.type(key)
        with contextlib.suppress(CheckError):
            until("a session", place.sessions, 4 if key == "D" else 0.3)
            break
    else:
        raise CheckError("the Watch did not start to debug")
    if state == "preparing":
        expect(not place.watcher.alive(r"gdb\.exe"), "it was not preparing any more")
        return owner
    if state == "running":
        until("the program", lambda: place.watcher.alive(r"program\\main\.exe"), 60)
        time.sleep(1)
        expect(editor.stop_count() == stops, "the program stopped")
        return owner
    editor.wait_stop(stops + 1)
    if state in ("quit", "escape", "reserved"):
        terminal.type({"quit": "q", "escape": "\x1b", "reserved": "D"}[state])
    elif state in ("stop", "restart"):
        editor.press(state)
    elif state == "tests":
        save_again(place, "E")
        until("a normal test", lambda: place.watcher.alive(r"[\\/]E\.exe"), 30)
    elif state == "stress":
        terminal.type("S")
        until("the Stress Test", lambda: place.watcher.alive(r"A_gen\.py"), 30)
    elif state == "hung":
        expect(winproc.suspend(place.watcher.key(r"gdb\.exe")), "GDB could not be suspended")
    return owner


def watch_place(place):
    """A Stress Test that is still at its first case when the terminal is closed."""
    place.write(os.path.join(place.contest, "A_gen.py"), "import time\ntime.sleep(8)\nprint(1, 1)\n")
    place.write(os.path.join(place.contest, "A_brute.py"), "print(0)\n")


def close_the_watch(place, editor, terminal, state, name):
    owner = watch_until(place, editor, terminal, state)
    if state in ("quit", "escape", "reserved"):
        time.sleep(0.1)  # Until atc has read the key. Both then happen at about the same time.
    # After `q` atc also ends by itself once it has cleaned up, and that may come first.
    seconds, code = terminal.close(owner, (CONSOLE_CLOSED, 0) if state == "quit" else (CONSOLE_CLOSED,))
    seconds = round(seconds, 2)
    note("the Watch was closed", {"how": name, "state": state, "atc ended after (s)": seconds, "exit code": code,
                                  "files right after": place.sessions(), "iconv": shutil.which("iconv")})
    expect(seconds <= CLOSE_LIMIT, "atc took too long", state, seconds)


def expect_the_next_one(place, options, editor=None):
    """Nothing of an earlier session keeps the next one from starting."""
    if editor:
        editor.step("clear")
    editor, cli = debugging(place, options, editor=editor)
    editor.step("clear")
    editor.press("continue")
    finished(place, editor, cli)


def close_in_every_state(place, options, start, name, states=WATCH_STATES):
    """Each round is also the proof that the next debugging starts after the one before."""
    watch_place(place)
    editor = Editor(place, options)
    for state in states:
        try:
            close_the_watch(place, editor, start(place, editor), state, name)
            until("the debug session to end in the window", lambda: editor.step("state")["session"] is None, 20)
            place.expect_nothing_left(pattern=WATCHING)
        except CheckError as error:
            raise CheckError("%s, %s: %s" % (name, state, error)) from error
    expect_the_next_one(place, options, editor)


@windows_check
def gdb_the_console_of_the_watch_is_closed(place, options):
    """The Watch debugs in a console window of its own, which is closed in every state."""
    close_in_every_state(place, options, ConsoleOfTheWatch, "console")


@windows_check
def gdb_the_terminal_of_the_watch_is_closed(place, options):
    """The same in the integrated terminal of the window, which is closed as with its trash can."""
    close_in_every_state(place, options, TerminalOfTheWatch, "terminal")


@windows_check
def gdb_the_terminal_of_the_watch_in_git_bash_is_closed(place, options):
    """Git Bash is another shell in between, and always has an `iconv.exe` on its PATH."""
    if not os.path.exists(git_bash()):
        raise Inconclusive("Git Bash is not installed")
    close_in_every_state(place, options, lambda *where: TerminalOfTheWatch(*where, shell="bash"), "Git Bash",
                         ("stopped", "running", "reserved"))


@windows_check
def gdb_the_window_with_the_watch_in_its_terminal_is_closed(place, options):
    """The window that has the Watch in its terminal is closed: atc, the adapter host, and VS Code's
    side of the debugging go at about the same time."""
    watch_place(place)
    for state, shell in (("stopped", "powershell"), ("running", "powershell"), ("tests", "powershell"),
                         ("stopped", "bash")):
        if shell == "bash" and not os.path.exists(git_bash()):
            continue
        editor = Editor(place, options)
        terminal = TerminalOfTheWatch(place, editor, shell, "workbench.action.closeWindow")
        close_the_watch(place, editor, terminal, state, "window, " + shell)
        editor.process.wait(30)
        place.expect_nothing_left(pattern=WATCHING)
    expect_the_next_one(place, options)


@windows_check
def gdb_the_watch_is_closed_while_nobody_answers(place, options):
    """The adapter host and the window's side of the debugging both hang, so nobody ends the program: atc
    ends in time all the same, and neither it nor the next one takes the session for one that has ended
    (INVARIANTS.md 5, known limit 2)."""
    editor = Editor(place, options)
    terminal = ConsoleOfTheWatch(place, editor)
    owner = watch_until(place, editor, terminal, "stopped")
    session = session_directory(place)
    window = place.watcher.recorded(editor.step("pid"))
    with suspended(place, window), suspended(place, place.watcher.key(host_of(place))):
        seconds = round(terminal.close(owner)[0], 2)
        expect(3 < seconds <= CLOSE_LIMIT, "atc did not end at its limit", seconds)
        expect(place.watcher.alive(r"program\\main\.exe"), "the program ended; this shows nothing")
        expect(not os.path.exists(os.path.join(session, "reclaimed.json")), "atc took it for ended")
        cli = place.start()
        expect(cli.finish(60) != 0 and "started (process" not in cli.stderr(), "the next one started", cli.stderr())
        expect(os.path.isdir(session), "the next atc removed the session")
    place.expect_nothing_left(files=False, pattern=WATCHING)
    note("the Watch was closed", {"how": "console", "state": "nobody answers", "atc ended after (s)": seconds,
                                  "files right after": place.sessions(), "iconv": shutil.which("iconv"),
                                  "next atc": cli.stderr()})
    if not shutil.which("iconv"):
        # With it, the host cannot prove the end, and the next one is refused until the files are removed.
        until("the debug session to end in the window", lambda: editor.step("state")["session"] is None, 20)
        expect_the_next_one(place, options, editor)


class Pictures:
    """Every picture of the variables in the Watch, as (when, {name: value}), from the screen of its
    console. Half a picture is none: only what two looks in a row show counts."""

    LOOK = 0.005

    def __init__(self, screen):
        self.screen, self.seen, self.ended = screen, [], threading.Event()
        threading.Thread(target=self.look, daemon=True).start()

    def look(self):
        before = None
        while not self.ended.wait(self.LOOK):
            rows = self.screen.rows()
            if rows == before:
                shown = {name: value for row in rows for name, value in
                         re.findall(r"(?:^|│)[ ▼] (\w+) =(.*?)│", row) + re.findall(r" {4}(i) = (-?\d+)", row)}
                shown = {name: value.strip() for name, value in shown.items()}
                if not self.seen or self.seen[-1][1] != shown:
                    self.seen.append((time.monotonic(), shown))
            before = rows

    def now(self):
        return self.seen[-1][1] if self.seen else {}

    def place_of(self, name):
        """(column, row) of the value, which the mouse can take hold of."""
        return next((row.index(" %s =" % name) + 6, number) for number, row in enumerate(self.screen.rows())
                    if re.search(r"│[ ▼] %s =" % name, row))


@windows_check
def gdb_large_containers_in_the_watch(place, options):
    """The Watch shows containers with 200000 nodes each: their start at once, and their end a moment
    later. After a step the new `i` is there before the ends are, which are never old ones. A Stop while
    they are looked for ends it all."""
    place.write_source("A.cpp", "nodes.cpp")
    editor = Editor(place, options)
    terminal = ConsoleOfTheWatch(place, editor)
    pictures = Pictures(terminal.console.screen)
    owner = watch_until(place, editor, terminal, "stopped")
    starts = {"s": "{0, 1, 2, ", "m": "{0: 0, 1: 1, ", "u": "{199999: 199999, "}
    until("the starts", lambda: all(pictures.now().get(name, "").startswith(start) for name, start in starts.items()), 10)
    expect(pictures.now().get("i") == "1", "i", pictures.now())

    def mouse(kind, column, row, end="M"):
        terminal.type("\x1b[<%d;%d;%d%s" % (kind, column + 1, row + 1, end))
        time.sleep(0.05)

    def ends(i):
        return {"s": ", %d}" % (1000000 + i), "m": "199999: %d}" % i, "u": ": %d}" % i}

    def are_there(i):
        return pictures.now().get("i") == str(i) and all(pictures.now()[name].endswith(end) for name, end in ends(i).items())

    times = {"to the end (ms)": [], "a new i after F10 (ms)": [], "all ends after F10 (ms)": []}
    for name in starts:
        column, row = pictures.place_of(name)
        mouse(35, column, row)
        mouse(0, column, row)
        mouse(32, column + 20, row)
        mouse(32, conpty.SIZE[0] - 1, row)
        began = time.monotonic()
        mouse(0, conpty.SIZE[0] - 1, row, "m")
        until("the end of " + name, lambda: pictures.now().get(name, "").endswith(ends(1)[name]), 10)
        times["to the end (ms)"].append(round((pictures.seen[-1][0] - began) * 1000))
    expect(any("Loading…" in shown.get("s", "") for _, shown in pictures.seen), "no Loading… was shown", pictures.seen)
    mouse(35, 0, 0)

    since = len(pictures.seen)
    for i in range(2, 6):
        # Two steps: from the line that changes everything, and back to it.
        began = time.monotonic()
        editor.press("stepOver")
        until("i = %d" % i, lambda: pictures.now().get("i") == str(i), 10, 0.005)
        times["a new i after F10 (ms)"].append(round((next(at for at, shown in pictures.seen if shown.get("i") == str(i))
                                                      - began) * 1000))
        until("the ends of turn %d" % i, lambda: are_there(i), 10, 0.005)
        times["all ends after F10 (ms)"].append(round((pictures.seen[-1][0] - began) * 1000))
        count = editor.stop_count()
        editor.press("stepOver")
        until("the stop", lambda: editor.stop_count() > count, 10)
        until("the ends again", lambda: are_there(i), 10)
    # Nobody waits for the ends this time.
    for _ in range(10):
        count = editor.stop_count()
        editor.press("stepOver")
        until("the stop", lambda: editor.stop_count() > count, 10, 0.005)
    until("the ends of the last turn", lambda: are_there(10), 10)
    early = 0
    for _, shown in pictures.seen[since:]:
        if "i" not in shown:  # Running...
            continue
        right = ends(int(shown["i"]))
        there = {name: shown.get(name, "") for name in right}
        expect(all(value in ("", "Loading…") or value.endswith(right[name]) for name, value in there.items()),
               "a value of another stop", shown)
        early += not all(there.values()) or "Loading…" in there.values()
    expect(early > 0, "no new i came before the ends", pictures.seen[since:])

    debugger = list(place.watcher.alive(r"gdb\.exe").values())
    editor.press("stepOver")
    until("the ends to be looked for", lambda: pictures.now().get("i") == "11" and not are_there(11), 10, 0.005)
    began = time.monotonic()
    editor.press("stop")
    until("the debug session to end in the window", lambda: editor.step("state")["session"] is None, 20)
    place.expect_nothing_left(pattern=DEBUGGING)
    note("large containers", {**times, "pictures": len(pictures.seen), "with a new i before the ends": early, "GDB": debugger,
                              "nothing left after Stop (ms)": round((time.monotonic() - began) * 1000)})
    pictures.ended.set()
    terminal.close(owner)
    place.expect_nothing_left(pattern=WATCHING)


@windows_check
def gdb_refusals_reach_the_terminal(place, options):
    """An atc that VS Code cannot find, unsaved changes, and a configuration that atc did not ask for."""
    editor = Editor(place, options, atc=os.path.join(place.root, "missing", "atc.exe"), registered=False)
    # atc looks for the extension in the default profile, which is not this window's: a home of its
    # own has it there, as for a user who installed it.
    home = os.path.join(place.root, "home")
    os.makedirs(os.path.join(home, ".vscode", "extensions", "toppoun.atc-debugger-0.0.2"))
    cli = place.start(USERPROFILE=home)
    expect(cli.finish() == 1 and "atc.executablePath" in cli.stderr(), "missing atc", cli.stderr())
    shown = until("the warning of the window", lambda: [text for text in editor.look(
        "[...document.querySelectorAll('.notification-list-item')].map((item) => item.textContent)")
        if "atc.executablePath" in text], 15, 0.5)
    note("missing atc", {"atc": cli.stderr(), "window": shown})
    editor.quit()
    editor = Editor(place, options)
    editor.step("open", file=os.path.join(place.contest, "A.cpp"))
    editor.step("edit", text="// changed\n")
    cli = place.start()
    expect(cli.finish() == 1 and "A.cpp has unsaved changes" in cli.stderr(), "unsaved changes", cli.stderr())
    editor.step("command", name="workbench.action.files.revert")
    program = os.path.join(os.environ["SystemRoot"], "System32", "whoami.exe")
    expect(not editor.step("start", configuration={"type": "atc", "request": "launch", "name": "x", "program": program}),
           "a configuration that atc did not request was started")
    place.expect_nothing_left(pattern=DEBUGGING)


@windows_check
def gdb_a_folder_opened_through_a_junction(place, options):
    """GDB has no source map, so a window that shows the contest through a junction refuses it."""
    import _winapi
    link = os.path.join(place.root, "link")
    _winapi.CreateJunction(place.workspace, link)
    Editor(place, options, folder=link)
    cli = place.start()
    expect(cli.finish() == 1 and "itself in VS Code" in cli.stderr()
           and place.contest.lower() in cli.stderr().lower(), "junction", cli.stderr())
    place.expect_nothing_left(pattern=DEBUGGING)
    note("junction", cli.stderr())


@windows_check
def gdb_only_a_window_that_shows_the_contest_takes_it(place, options):
    """A window of another folder never takes the session; of two that show it, one does."""
    other = os.path.join(place.root, "other")
    os.makedirs(other)
    unrelated = Editor(place, options, folder=other)
    started = time.monotonic()
    cli = place.start()
    expect(cli.finish() == 1, "a window of another folder took it", cli.stderr())
    note("no window shows the contest", {"seconds": round(time.monotonic() - started, 1), "stderr": cli.stderr()})
    outer, inner = Editor(place, options), Editor(place, options, folder=place.contest)
    source = os.path.join(place.contest, "A.cpp")
    for editor in (unrelated, outer, inner):
        editor.step("breakpoint", file=source, line=marker(source, "loop"))
    cli = place.start()
    until("a window to stop", lambda: outer.stop_count() + inner.stop_count() > 0, 60, 0.1)
    with open(os.path.join(session_directory(place), "claim.json"), encoding="utf-8") as file:
        claimed = json.load(file)["instance"]
    taking = [editor for editor in (unrelated, outer, inner) if editor.registered()["instance"] == claimed]
    expect(len(taking) == 1 and taking[0] is not unrelated, "who took it", claimed)
    others = [editor for editor in (unrelated, outer, inner) if editor is not taking[0]]
    expect(all(editor.step("state")["session"] is None for editor in others), "another window has a session")
    note("two windows show the contest", "the outer window" if taking[0] is outer else "the inner window")
    taking[0].step("clear")
    taking[0].press("continue")
    finished(place, taking[0], cli)


@windows_check
def gdb_a_source_that_is_saved_before_the_window_answers(place, options):
    editor = Editor(place, options)
    with suspended(place, place.watcher.recorded(editor.registered()["pid"])):
        cli = place.start()
        cli.wait_for("waiting for VS Code")
        source = os.path.join(place.contest, "A.cpp")
        with open(source, encoding="utf-8") as file:
            text = file.read()
        place.write(source, "// saved later\n" + text)
    expect_failure(place, cli, "A.cpp was changed after it was built")


@windows_check
def gdb_an_output_that_another_process_opened_first(place, options):
    """Another process connects to the output of the program before GDB does: the program is kept
    from `main`, and everything is reclaimed."""
    Editor(place, options)
    cli = place.start()
    requests = os.path.join(place.state, "requests")
    session = until("the request", lambda: [name[:-5] for name in os.listdir(requests)
                                             if name.endswith(".json") and name[0] != "."])[0]
    pipe = r"\\.\pipe\atc-debugger-%s-out" % session

    def take():
        with contextlib.suppress(OSError):
            return os.open(pipe, os.O_WRONLY | os.O_BINARY)
        return None

    held = until("the pipe", take, 60, 0.001)
    try:
        expect_failure(place, cli, "could not be connected")
    finally:
        os.close(held)
    note("output opened first", cli.stderr())


@windows_check
def gdb_handles_of_the_host(place, options):
    """N-5: the standard handles that VS Code gives the adapter host, as a stand-in for atc that runs
    the real one records them (`sources/stdio_probe.cpp`), what the host and GDB have later, and how
    the end of a Stop reaches them."""
    probe = os.path.join(place.root, "stdio_probe.exe")
    subprocess.run(["g++", "-O1", "-municode", "-static", "-o", probe, os.path.join(HERE, "sources", "stdio_probe.cpp")],
                   check=True, timeout=120)
    log = os.path.join(place.root, "probe.log")
    editor = Editor(place, options, atc=probe, ATC_WF_PROBE_ATC=place.atc, ATC_WF_PROBE_LOG=log)
    editor, cli = debugging(place, options, editor=editor)
    given = [json.loads(line) for line in (text_of(log) or "").splitlines()]
    expect(len(given) == 1, "what VS Code gave the host was not recorded", given)
    # After the start, the host has handed its streams to GDB, and GDB's adapter keeps the protocol
    # on handles of its own.
    handles = {"given by VS Code": given[0], "host later": winproc.standard_handles(place.watcher.key(host_of(place))),
               "gdb later": winproc.standard_handles(place.watcher.key(r"gdb\.exe"))}
    editor.step("log")
    editor.step("clear")
    editor.press("stop")
    finished(place, editor, cli)
    log = editor.step("log")
    first = log[0]["at"] if log else 0
    note("N-5", {**handles, "Stop": [(entry["at"] - first, *kind, entry.get("message")) for entry, kind in zip(log, kinds(log))]})
    expect(not given[0].get("stdin=stdout"), "VS Code gave the host one handle for input and output", given[0])


@windows_check
def gdb_measure_ends_and_restarts(place, options):
    """S-8 with VS Code: how often and how fast the end of a session is proved, normally, with
    children, for a Stop while running, and for Restarts while running, one after another and two at
    once, without and with every processor busy. A scenario that fails is recorded with what atc
    said, and the next one goes on; the check fails at the end if any did."""
    trace = options.report + ".trace.log" if options.report else os.path.join(place.root, "trace.log")
    # GDB's own DAP log, with a build that has it (README.md).
    editor = Editor(place, options, **({"ATC_WF_DAPLOG": options.daplog} if options.daplog else {}))
    results, failures = [], []

    def measure(condition, cli, since):
        code = cli.finish(120)
        done = cli.when("every process of the session has ended") or cli.when("could not confirm")
        results.append({"condition": condition, "code": code,
                        "reclaimed": "every process of the session has ended" in cli.stderr(),
                        "unconfirmed": "could not confirm" in cli.stderr(),
                        "ms": round((done - since) * 1000) if done and since else None})
        ended(place, editor)

    def start(clis, *arguments, **keywords):
        clis.append(place.start(*arguments, ATC_WF_TRACE=trace, **keywords))
        return clis[-1]

    def normal(clis, suffix):
        cli = start(clis, "A")
        cli.wait_for("exited with code", 60)
        measure("normal" + suffix, cli, cli.when("exited with code"))

    def children_(clis, suffix):
        cli = start(clis, "B", sample=3)
        cli.wait_for("exited with code", 60)
        measure("children" + suffix, cli, cli.when("exited with code"))

    def stop_while_running(clis, suffix):
        cli = start(clis, "C")
        until("output", lambda: len(cli.out) > 100000)
        pressed = time.monotonic()
        editor.press("stop")
        measure("Stop while running" + suffix, cli, pressed)

    def restarts(clis, suffix, problem="C", condition="Restart while running"):
        cli = start(clis, problem)
        if problem == "C":
            until("output", lambda: len(cli.out) > 100000)
        else:
            cli.wait_for("[1:out] ")
        editor.step("log")
        for run in (2, 3):
            pressed, wall = time.monotonic(), time.time()
            editor.press("restart")
            cli.wait_for("run %d started" % run, 60)
            results.append({"condition": condition + suffix, "run": run, "pressed": round(wall * 1000),
                            "ms": round((cli.when("run %d started" % run) - pressed) * 1000)})
        # Two Restarts at once: the second comes before the run of the first is permitted.
        editor.press("restart")
        editor.press("restart")
        until("a run after both", lambda: re.search(r"run [45] started", cli.stderr()) or cli.process.poll() is not None, 60)
        time.sleep(1)
        pressed = time.monotonic()
        editor.press("stop")
        measure("Stop after Restarts" + suffix, cli, pressed)
        note("restart order", restarts_in(editor.step("log")))

    def restarts_quiet(clis, suffix):
        """The same with a program that runs without output (`sources/spin.cpp`)."""
        restarts(clis, suffix, "E", "Restart of a quiet program")

    loads = {"both": (False, True), "on": (True,), "off": (False,)}[options.load]
    for load in loads:
        workers = busy(os.cpu_count() or 4) if load else []
        suffix = " under load" if load else ""
        try:
            for _ in range(options.rounds):
                for scenario in (normal, children_, stop_while_running, restarts, restarts_quiet):
                    if options.scenarios and scenario.__name__.rstrip("_") not in options.scenarios.split(","):
                        continue
                    clis, began, log = [], time.time(), []
                    try:
                        scenario(clis, suffix)
                    except CheckError as error:
                        cli = clis[-1] if clis else None
                        if cli and cli.process.poll() is None:
                            cli.signal()
                        with contextlib.suppress(CheckError):
                            cli and cli.finish(60)
                        with contextlib.suppress(CheckError):
                            log = editor.step("log")
                        failures.append({"scenario": scenario.__name__ + suffix, "began": round(began * 1000),
                                         "error": str(error)[:1500], "stderr": cli.stderr() if cli else None,
                                         "editor": [(entry["at"], *kind, entry.get("restart"), entry.get("message"))
                                                    for entry, kind in zip(log, kinds(log))
                                                    if kind[1] not in ("output", "thread", "module", "breakpoint")]})
                        # VS Code keeps a debug session whose Restart got no answer: Stop ends it.
                        with contextlib.suppress(CheckError):
                            if editor.step("state")["session"] is not None:
                                editor.press("stop")
                            ended(place, editor)
        finally:
            for worker in workers:
                worker.kill()
    lines = (text_of(trace) or "").splitlines()
    settled = [line for line in lines if " settled " in line]
    finishes = [line for line in lines if " finish adapter=" in line]
    note("S-8", {
        "results": results,
        "failures": failures,
        "reclaimed": sum(1 for result in results if result.get("reclaimed")),
        "unconfirmed": sum(1 for result in results if result.get("unconfirmed")),
        "owner proofs": sum(1 for line in finishes if "job=proved" in line),
        "adapters at the end": len(finishes),
        "host records reclaimed": sum(1 for line in finishes if "host_result=reclaimed=true" in line),
        "host records missing": sum(1 for line in finishes if "host_result=none" in line),
        "replacements": len(settled),
        "replacements refused": sum(1 for line in settled if "Never" in line),
        "left of the 5 s at the replacement (ms)": sorted(int(line.rsplit("left_ms=", 1)[1]) for line in settled),
        "Q-2": [line for line in lines if " q2 " in line],
    })
    expect(not failures and all(result.get("reclaimed") for result in results if "code" in result),
           "a scenario failed or an end was not proved", failures)


def write_report(path):
    """Writes `REPORT` to `path`. A failure is told at once and returned, but never takes the place of
    what ends a check (its failure, or Ctrl+C) (R2-M1 of DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md)."""
    try:
        with open(path, "w", encoding="utf-8") as file:
            json.dump(REPORT, file, indent=1, ensure_ascii=False)
    except (OSError, TypeError, ValueError) as error:
        print("warning: the report could not be written to %s: %s" % (path, error), flush=True)
        return str(error)
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--atc", default=os.path.join(REPOSITORY, "target", "debug", "atc.exe" if WINDOWS else "atc"))
    parser.add_argument("--code", default=CODE)
    parser.add_argument("--images")
    parser.add_argument("--all", action="store_true", help="also run the checks that each leave a zombie until macOS restarts")
    parser.add_argument("--rounds", type=int, default=3, help="rounds of each condition that is measured")
    parser.add_argument("--load", choices=("both", "on", "off"), default="both",
                        help="measure without and with every processor busy, or only one of them")
    parser.add_argument("--daplog", help="a directory for GDB's DAP log, with a build that writes it")
    parser.add_argument("--scenarios", help="measure only these, separated by commas: normal, children, "
                        "stop_while_running, restarts, restarts_quiet")
    parser.add_argument("--report", help="a file for the measurements and observations, as JSON")
    parser.add_argument("--installed", action="store_true", help="install the extension in each window's "
                        "profile from a VSIX, as a user has it, instead of loading it for development")
    parser.add_argument("--delays", default="0,10,25,50,100,200,400",
                        help="stop_right_after_the_launch and gdb_stop_right_after_the_launch (S-R): "
                        "milliseconds from `launch` to Stop, separated by commas")
    parser.add_argument("names", nargs="*", metavar="NAME")
    options = parser.parse_args()
    if WINDOWS and not re.search(ATC, '"%s" debugger' % os.path.realpath(options.atc)):
        # Under another name, an adapter host that was left would not be seen (`DEBUGGING`).
        parser.error("--atc must name an atc.exe or an atc-dev.exe: " + options.atc)
    if WINDOWS:
        # Before anything is started, so that nothing of the run can be outside of the job.
        winproc.join_job()
    checks = WINDOWS_CHECKS if WINDOWS else CHECKS
    on_request = WINDOWS_ON_REQUEST if WINDOWS else ON_REQUEST
    passed, failures, inconclusive, unwritten = 0, [], [], []
    names = options.names or [name for name in checks if (options.all or name not in LEAVE_A_ZOMBIE)
                              and name not in REFUSED]
    checks = {**checks, **on_request}
    for number, name in enumerate(names, 1):
        if name in REFUSED and not WINDOWS:
            failures.append(name)
            print("%-45s         REFUSED: it signals a process that is not proven to be of the run" % name, flush=True)
            continue
        place = Place(options.atc)
        started = time.monotonic()
        # Set before the check, so that `finally` can add to it when Ctrl+C (KeyboardInterrupt)
        # passes through: that ends the run, without the line below and without the next check.
        result, good, separate = "interrupted", False, True
        try:
            checks[name](place, options)
            result, good = "ok", True
        except Inconclusive as error:
            # Nothing wrong was seen, but not all could be told: not passed.
            inconclusive.append(name)
            result = "INCONCLUSIVE (判定不能): " + str(error)
        except (CheckError, OSError, ValueError, KeyError, IndexError, TypeError, AttributeError,
                StopIteration, subprocess.SubprocessError) as error:
            failures.append(name)
            separate = not isinstance(error, NotSeparate)
            result = "FAILED: " + "".join(traceback.format_exception(error, limit=-4))
        except NotOwned as error:
            # Nothing was done. What the run takes for its own is not: a person has to look at it.
            place.hold(REFUSAL)
            failures.append(name)
            result = "FAILED: " + "".join(traceback.format_exception(error, limit=-4))
        finally:
            place.close()
            if place.unended:
                result = "FAILED: %s; the check itself: %s" % (place.unended, result)
            if os.path.exists(place.root):
                result += " (files were left in %s)" % place.root
            # Also when Ctrl+C ends the run: what was observed until then is kept.
            if options.report and write_report(options.report) is not None:
                unwritten.append(name)
                result += " (the report could not be written)"
        print("%-45s %5.1fs  %s" % (name, time.monotonic() - started, result), flush=True)
        if place.unended or not separate:
            # Processes of this check may still run, and more of them would only be harder to tell apart.
            # On Windows the job ends them when this run ends, which is now. Or VS Code may have written
            # to the user's home directory, and every further window would again.
            failures += [name] if name not in failures else []
            inconclusive = [other for other in inconclusive if other != name]
            if names[number:]:
                print("stopped here, not run: " + ", ".join(names[number:]))
            break
        passed += good
    print("%d of %d checks passed" % (passed, len(names))
          + (", %d inconclusive (判定不能)" % len(inconclusive) if inconclusive else ""))
    if unwritten:
        print("the report could not be written: " + options.report)
    refused = [] if options.names or WINDOWS else REFUSED
    skipped = [] if options.names else [name for name in checks if name not in names and name not in on_request
                                        and name not in refused]
    if refused:
        print("not run (refused, they signal processes that are not proven to be of the run): " + ", ".join(refused))
    if skipped:
        print("not run (use --all): " + ", ".join(skipped))
    if not options.names and on_request:
        print("not run (name them): " + ", ".join(on_request))
    return 1 if failures or inconclusive or unwritten else 0


if __name__ == "__main__":
    sys.exit(main())
