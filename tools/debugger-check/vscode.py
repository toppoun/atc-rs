"""Runs `atc debugger start` against a real VS Code with the extension of this repository.

Usage: python3 -B tools/debugger-check/vscode.py [--atc PATH] [--code PATH] [--images DIRECTORY] [NAME ...]

Every check starts its own VS Code with a new profile, extension directory, and state
directories, and ends it again. The user's VS Code, settings, and extensions are not used.
`--images` keeps pictures of that window.
"""
import argparse
import glob
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import time
import traceback

from common import EXTENSION, HERE, REPOSITORY, CheckError, Place, expect, marker, until

CODE = "/Applications/Visual Studio Code.app/Contents/MacOS/Code"
DEBUGGING = "lldb-dap$|debugserver|program/main|atc debugger"
CHECKS = {}
LEAVE_A_ZOMBIE = []


def check(function):
    CHECKS[function.__name__] = function
    return function


def leaves_a_zombie(function):
    """It halts the debugger itself, so macOS keeps the ended program until it restarts."""
    LEAVE_A_ZOMBIE.append(function.__name__)
    return function


class Editor:
    """One isolated VS Code window that shows `folder`."""

    def __init__(self, place, options, folder=None, atc=None, **environment):
        self.place = place
        self.folder = folder or place.workspace
        self.images = options.images
        base = os.path.join(place.root, "e")  # The path of a socket in "u" has a length limit.
        self.steps = os.path.join(base, "steps")
        os.makedirs(self.steps)
        place.write(os.path.join(base, "u", "User", "settings.json"), json.dumps({
            "atc.executablePath": atc or place.atc, "telemetry.telemetryLevel": "off", "update.mode": "none",
            "extensions.autoCheckUpdates": False, "extensions.ignoreRecommendations": True,
            "workbench.startupEditor": "none", "window.restoreWindows": "none", "chat.disableAIFeatures": True,
            "security.workspace.trust.enabled": False}))
        with socket.socket() as free:
            free.bind(("127.0.0.1", 0))
            self.port = free.getsockname()[1]
        with open(os.path.join(base, "log"), "wb") as log:
            self.process = subprocess.Popen(
                [options.code, "--user-data-dir", os.path.join(base, "u"),
                 "--extensions-dir", os.path.join(base, "extensions"), "--extensionDevelopmentPath", EXTENSION,
                 "--extensionDevelopmentPath", os.path.join(HERE, "driver"), "--new-window", "--skip-welcome",
                 "--skip-release-notes", "--remote-debugging-port=%d" % self.port, self.folder],
                env=place.environment(ATC_CHECK_DRIVER=self.steps, **environment), stdout=log, stderr=subprocess.STDOUT)
        place.watcher.add(self.process.pid)
        place.closers.append(self.quit)
        self.next = 0
        self.step("ping", limit=90)
        editors = os.path.join(place.state, "editors")
        self.registration = os.path.join(editors, until("the registration", lambda: os.listdir(editors))[0])

    def step(self, name, /, limit=30, **details):
        self.next += 1
        path = os.path.join(self.steps, "%d.json" % self.next)
        with open(path + ".tmp", "w", encoding="utf-8") as file:
            json.dump({"step": name, **details}, file)
        os.rename(path + ".tmp", path)
        answer = path.replace(".json", ".answer.json")
        until("the editor to do %r" % name, lambda: os.path.exists(answer), limit)
        with open(answer, encoding="utf-8") as file:
            value = json.load(file)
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
        if self.process.poll() is None:
            self.process.send_signal(signal.SIGTERM)
            try:
                self.process.wait(15)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(5)


def debugging(place, options, problem="A", name="loop", folder=None, **start):
    """A window whose first run is stopped at the breakpoint `name`."""
    editor = Editor(place, options, folder)
    real = os.path.join(place.contest, problem + ".cpp")
    shown = real if folder is None else os.path.join(folder, "abc001", problem + ".cpp")
    line = marker(real, name)
    editor.step("breakpoint", file=shown, line=line)
    cli = place.start(problem, **start)
    editor.wait_stop(1)
    state = editor.step("state")
    expect((state["file"], state["line"]) == (shown, line), "the window shows another position", state)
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
def stop_in_the_window_without_an_answer(place, options):
    """The adapter ignores Stop. atc ends it, and the window gets out of the session."""
    editor, cli = debugging(place, options, "B", "spawned")
    os.kill(place.watcher.pid("lldb-dap$"), signal.SIGSTOP)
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
def the_extension_host_is_killed(place, options):
    editor, cli = debugging(place, options, "B", "spawned")
    with open(editor.registration, encoding="utf-8") as file:
        os.kill(json.load(file)["pid"], signal.SIGKILL)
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
            os.kill(json.load(file)["process"]["pid"], signal.SIGKILL)
        expect_failure(place, cli, "the debug adapter failed: it ended unexpectedly (signal 9)")
        time.sleep(1)


@check
def a_source_that_is_saved_before_the_window_answers(place, options):
    editor = Editor(place, options)
    with open(editor.registration, encoding="utf-8") as file:
        host = json.load(file)["pid"]
    os.kill(host, signal.SIGSTOP)
    cli = place.start()
    cli.wait_for("waiting for VS Code")
    source = os.path.join(place.contest, "A.cpp")
    with open(source, encoding="utf-8") as file:
        text = file.read()
    place.write(source, "// saved later\n" + text)
    os.kill(host, signal.SIGCONT)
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


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--atc", default=os.path.join(REPOSITORY, "target", "debug", "atc"))
    parser.add_argument("--code", default=CODE)
    parser.add_argument("--images")
    parser.add_argument("--all", action="store_true", help="also run the checks that each leave a zombie until macOS restarts")
    parser.add_argument("names", nargs="*", metavar="NAME")
    options = parser.parse_args()
    failures = []
    names = options.names or [name for name in CHECKS if options.all or name not in LEAVE_A_ZOMBIE]
    for name in names:
        place = Place(options.atc)
        started = time.monotonic()
        try:
            CHECKS[name](place, options)
            result = "ok"
        except (CheckError, OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
            failures.append(name)
            result = "FAILED: " + "".join(traceback.format_exception(error, limit=-4))
        finally:
            place.close()
        print("%-45s %5.1fs  %s" % (name, time.monotonic() - started, result), flush=True)
    print("%d of %d checks passed" % (len(names) - len(failures), len(names)))
    skipped = [] if options.names else [name for name in CHECKS if name not in names]
    if skipped:
        print("not run (use --all): " + ", ".join(skipped))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
