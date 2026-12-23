"""Checks install.py end to end in isolated directories (macOS).

Usage: python3 -B tools/debugger-check/install_check.py [--keep] [NAME ...]

install.py runs as a user runs it, from a copy of this checkout (a new git repository, so that a
build, the extension, or the checkout can be made to fail in it), with its own build directory,
state directory of the debugger, directory of atc-dev, and VS Code profile (`--extensions-dir`,
`--user-data-dir`). Failures are made from outside: in the copy, with commands that stand in for
cargo or VS Code on PATH or with `--code`, and with files, links, and locks in the directories.
Where no file can make one fail, a run goes through `FAILING_REPLACE`, which starts install.py with
`os.replace` failing as a file in use makes it fail on Windows. install.py has no path for checks.
The user's atc, VS Code, settings, shell, and state are not used; the run compares them before and
after (`the_users_environment_is_unchanged`).

The first run builds the copy in release (a few minutes).
"""
import argparse
import contextlib
import fcntl
import hashlib
import json
import os
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import traceback

from common import REPOSITORY, CheckError, Place, expect, register, until

CHECKS = {}
CARGO = shutil.which("cargo")
CODE = shutil.which("code") or "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code"
NOTES = []


# Runs install.py (its path is the first argument) with `os.replace` failing for atc-dev, and for
# installing.json from its second time on: the replacement fails, and so does putting back the
# installing.json that the run found.
FAILING_REPLACE = """\
import os
import runpy
import sys

script = sys.argv.pop(1)
sys.path.insert(0, os.path.dirname(script))
replace, marks = os.replace, []


def failing(source, target, *rest, **named):
    name = os.path.basename(target)
    if name == "installing.json":
        marks.append(target)
    if name == "atc-dev" or (name == "installing.json" and len(marks) > 1):
        raise PermissionError(13, "a failure of the check", target)
    return replace(source, target, *rest, **named)


os.replace = failing
runpy.run_path(script, run_name="__main__")
"""


def check(function):
    CHECKS[function.__name__] = function
    return function


def sha256(path):
    with open(path, "rb") as file:
        return hashlib.sha256(file.read()).hexdigest()


class Copy:
    """A copy of this checkout as a git repository of its own, built in a directory of the run."""

    def __init__(self, root):
        self.root = root
        self.path = os.path.join(root, "copy")
        self.target = os.path.join(root, "target")
        listed = subprocess.run(["git", "-C", REPOSITORY, "ls-files", "-z", "-co", "--exclude-standard"],
                                capture_output=True, check=True).stdout.decode("utf-8").split("\0")
        for name in filter(None, listed):
            source = os.path.join(REPOSITORY, name)
            if os.path.isfile(source) and "__pycache__" not in name:
                os.makedirs(os.path.dirname(os.path.join(self.path, name)), exist_ok=True)
                shutil.copy2(source, os.path.join(self.path, name))
        self.git("init", "-q")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "copy")
        self.commit = self.git("rev-parse", "HEAD").strip()

    def git(self, *arguments):
        environment = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
                       "GIT_AUTHOR_NAME": "check", "GIT_AUTHOR_EMAIL": "check@example.invalid",
                       "GIT_COMMITTER_NAME": "check", "GIT_COMMITTER_EMAIL": "check@example.invalid"}
        return subprocess.run(["git", "-C", self.path, *arguments], capture_output=True, text=True, check=True,
                              env=environment).stdout

    @contextlib.contextmanager
    def changed(self, name, change):
        """`name` changed by `change(text)` for the time of the block."""
        path = os.path.join(self.path, name)
        with open(path, encoding="utf-8") as file:
            text = file.read()
        with open(path, "w", encoding="utf-8") as file:
            file.write(change(text))
        try:
            yield
        finally:
            with open(path, "w", encoding="utf-8") as file:
                file.write(text)


class Case:
    """The directories of one check: state, atc-dev, and the VS Code profile."""

    def __init__(self, copy, name, state=None):
        self.copy = copy
        self.root = os.path.join(copy.root, name)
        self.base = state or os.path.join(self.root, "state")
        self.state = os.path.join(self.base, "atc", "debugger")
        self.directory = os.path.join(self.root, "d", "atc-dev")
        self.atc = os.path.join(self.directory, "atc-dev")
        self.extensions = os.path.join(self.root, "v", "ext")
        self.data = os.path.join(self.root, "v", "data")
        self.bin = os.path.join(self.root, "bin")
        os.makedirs(self.bin)

    def run(self, *arguments, profile=True, path=None, background=False, through=None):
        """install.py, or `through` (a Python script) given its path."""
        script = os.path.join(self.copy.path, "tools", "debugger-check", "install.py")
        command = [sys.executable, "-B", *([through] if through else []), script, "--directory", self.directory,
                   *arguments]
        if profile:
            command += ["--extensions-dir", self.extensions, "--user-data-dir", self.data]
        environment = {**os.environ, "XDG_STATE_HOME": self.base, "CARGO_TARGET_DIR": self.copy.target}
        if path:
            environment["PATH"] = path + os.pathsep + os.environ["PATH"]
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   text=True, env=environment, cwd=self.copy.path)
        if background:
            return process
        out, err = process.communicate(timeout=900)
        return process.returncode, out, err

    def succeeds(self, *arguments, **options):
        code, out, err = self.run(*arguments, **options)
        expect(code == 0, "install.py failed", arguments, out[-3000:], err[-3000:])
        return out

    def refused(self, expected, *arguments, **options):
        code, out, err = self.run(*arguments, **options)
        expect(code == 1 and expected in err, "not refused as expected", expected, arguments, out[-2000:], err[-3000:])
        return out, err

    def fake(self, name, script):
        """A command on PATH, or for `--code`."""
        path = os.path.join(self.bin, name)
        with open(path, "w", encoding="utf-8") as file:
            file.write("#!/bin/sh\n" + script)
        os.chmod(path, 0o700)
        return path

    def cargo_that(self, action):
        """cargo, after `action` (shell) has been done, as if during the build."""
        self.fake("cargo", "%s\nexec %s \"$@\"\n" % (action, CARGO))
        return self.bin

    def extensions_listed(self):
        result = subprocess.run([CODE, "--list-extensions", "--show-versions", "--extensions-dir", self.extensions,
                                 "--user-data-dir", self.data], capture_output=True, text=True, timeout=120)
        expect(result.returncode == 0, "VS Code cannot list", result.stderr)
        return sorted(line for line in result.stdout.split() if line.lower().startswith("toppoun.atc-debugger@"))

    def snapshot(self):
        """What install.py may change: its directory, file by file, and the extension in VS Code."""
        files = {}
        if os.path.lexists(self.directory):
            for name in sorted(os.listdir(self.directory)):
                path = os.path.join(self.directory, name)
                info = os.lstat(path)
                files[name] = (info.st_ino, info.st_size, info.st_mtime_ns,
                               sha256(path) if stat.S_ISREG(info.st_mode) else None)
        return {"files": files, "extension": self.extensions_listed()}

    def record(self):
        with open(os.path.join(self.directory, "installed.json"), encoding="utf-8") as file:
            return json.load(file)

    def marker(self):
        """installing.json as bytes, or None."""
        with contextlib.suppress(FileNotFoundError):
            with open(os.path.join(self.directory, "installing.json"), "rb") as file:
                return file.read()
        return None

    def unchanged_by(self, expected, *arguments, **options):
        """install.py refuses with `expected` and changes nothing."""
        before = self.snapshot()
        out, err = self.refused(expected, *arguments, **options)
        expect(self.snapshot() == before, "a refused run changed something", arguments, before, self.snapshot())
        return out, err

    def status(self):
        code, out, err = self.run("--status", profile=False)
        return code, out + err


# How --uninstall refuses while atc-dev is gone but its extension is not.
WITHOUT_ATC = "is not there, so install.py cannot ask atc whether a debug session runs"


def another_build(text):
    """src/commands/debugger.rs of a build with another SHA-256."""
    said = '"waiting for VS Code (Ctrl+C ends the debug session)"'
    expect(text.count(said) == 1, "the text to change for another build was not found")
    return text.replace(said, '"waiting for VS Code (Ctrl+C ends the debug session) [another build]"')


def expect_complete(case):
    code, text = case.status()
    expect(code == 0 and text.rstrip().endswith("complete"), "not complete", text)
    record = case.record()
    expect(record["atc"]["sha256"] == sha256(case.atc), "the record names another atc-dev", record)
    expect(case.extensions_listed() == ["toppoun.atc-debugger@" + record["extension"]["version"]], "extension",
           case.extensions_listed())
    expect(not os.path.exists(os.path.join(case.directory, "installing.json")), "the marker stays")
    return record


# ---------------------------------------------------------------- checks

@check
def install_update_status_and_uninstall(copy):
    case = Case(copy, "basic")
    code, text = case.status()
    expect(code == 0 and "not installed" in text, "status before", text)
    out = case.succeeds()
    expect("made just now by `atc debugger state`" in out, "the state directory", out)
    expect('"atc.executablePath": %s' % json.dumps(case.atc) in out, "the setting", out)
    record = expect_complete(case)
    expect(record["commit"] == copy.commit and record["dirty"] is False, "commit", record)
    expect(record["atc"]["protocol"] == 2 and record["extension"]["protocol"] == 2, "protocol", record)
    expect(record["stateDirectory"] == {"path": case.state, "madeByAtcNow": True}, "state", record)
    expect(sorted(os.listdir(case.directory)) == ["atc-dev", "install.lock", "installed.json"], "files",
           os.listdir(case.directory))
    expect(stat.S_IMODE(os.stat(case.directory).st_mode) == 0o700, "mode of the directory")
    version = subprocess.run([case.atc, "--version"], capture_output=True, text=True).stdout
    expect(version.startswith("atc "), "atc-dev does not run", version)

    # The same version again: a new file in place of the old one, and the extension once.
    inode = os.stat(case.atc).st_ino
    out = case.succeeds()
    expect("it was there before" in out, "the state directory", out)
    expect(os.stat(case.atc).st_ino != inode, "atc-dev was written in place")
    second = expect_complete(case)
    expect(second["installedAt"] >= record["installedAt"] and second["stateDirectory"]["madeByAtcNow"] is False,
           "record", second)
    NOTES.append("extension directories after the same version again: %s"
                 % sorted(name for name in os.listdir(case.extensions) if name.startswith("toppoun")))

    # Removed with the profile of the record, and installed again.
    out = case.succeeds("--uninstall", profile=False)
    expect(not os.path.lexists(case.directory), "the directory stays", out)
    expect(case.extensions_listed() == [], "the extension stays", case.extensions_listed())
    expect(os.path.isdir(case.state), "the state directory was removed")
    expect("atc.executablePath" in out and case.state in out, "what stays", out)
    case.succeeds()
    expect_complete(case)
    case.succeeds("--uninstall", profile=False)
    code, text = case.status()
    expect(code == 0 and "not installed" in text, "status after", text)


@check
def sessions_stop_an_update_and_a_removal(copy):
    """A running atc-dev, a session of another atc, a session whose end was not confirmed, and a state
    directory that cannot be read or is a link."""
    place = Place(os.path.join(copy.target, "release", "atc"))
    try:
        case = Case(copy, "sessions", state=os.path.join(place.root, "state"))
        case.succeeds()
        register(place)
        # A session of atc-dev: it runs.
        place.atc = case.atc
        cli = place.start()
        cli.wait_for("waiting for VS Code")
        case.unchanged_by("atc-dev runs (process %d)" % cli.process.pid)
        case.unchanged_by("atc-dev runs", "--uninstall")
        cli.signal()
        cli.finish()
        place.expect_nothing_left()
        # A session of another atc, which the process check does not see.
        place.atc = os.path.join(copy.target, "release", "atc")
        cli = place.start()
        cli.wait_for("waiting for VS Code")
        _, err = case.unchanged_by("shows a debug session (sessions:")
        expect("before the build" in err, "when", err)
        case.unchanged_by("shows a debug session", "--uninstall")
        cli.signal()
        cli.finish()
        place.expect_nothing_left()
        case.succeeds()
        # Files of a session whose end was not confirmed: they stay as they are.
        session = "0123456789abcdef0123456789abcdef"
        live = os.path.join(case.state, "live", session + ".json")
        os.mkdir(os.path.join(case.state, "sessions", session), 0o700)
        place.write(live, "{}")
        _, err = case.unchanged_by("shows a debug session (sessions: %s; live: %s.json)" % (session, session))
        expect("until the system restarts" in err and "does not remove it" in err, "guidance", err)
        case.unchanged_by("shows a debug session", "--uninstall")
        expect(os.path.isfile(live) and os.path.isdir(os.path.join(case.state, "sessions", session)), "removed")
        os.unlink(live)
        os.rmdir(os.path.join(case.state, "sessions", session))
        # A state directory that cannot be read.
        sessions = os.path.join(case.state, "sessions")
        os.chmod(sessions, 0)
        try:
            case.unchanged_by("cannot")
        finally:
            os.chmod(sessions, 0o700)
        # A link in place of the state directory: atc refuses it.
        moved = case.state + ".moved"
        os.rename(case.state, moved)
        os.symlink(moved, case.state)
        try:
            case.unchanged_by("the state directory of the debugger cannot be used")
        finally:
            os.unlink(case.state)
            os.rename(moved, case.state)
        case.succeeds()
        case.succeeds("--uninstall")
    finally:
        place.close()
    expect(not place.unended, "processes of the check were not ended", place.unended)


@check
def changes_during_the_build_are_seen_before_anything_is_changed(copy):
    case = Case(copy, "during")
    case.succeeds()
    session = os.path.join(case.state, "sessions", "fedcba9876543210fedcba9876543210")
    path = case.cargo_that("mkdir -m 700 '%s'" % session)
    _, err = case.unchanged_by("shows a debug session", path=path)
    expect("right before the change" in err, "when", err)
    os.rmdir(session)
    added = os.path.join(copy.path, "added during the build")
    path = case.cargo_that("touch '%s'" % added)
    case.unchanged_by("the checkout changed while install.py built it", path=path)
    os.unlink(added)
    # Before the first install as well.
    os.unlink(os.path.join(case.bin, "cargo"))
    case.succeeds("--uninstall")
    path = case.cargo_that("mkdir -p -m 700 '%s'" % session)
    _, err = case.refused("shows a debug session", path=path)
    expect(not os.path.exists(case.atc) and case.extensions_listed() == [], "installed")
    os.rmdir(session)
    case.succeeds("--uninstall")


@check
def failures_leave_the_install_as_it_was(copy):
    case = Case(copy, "failures")
    case.succeeds()
    case.unchanged_by("VS Code's `code` command was not found", "--code", os.path.join(case.root, "no", "code"))
    with copy.changed("extensions/vscode/package.json", lambda text: "{"):
        case.unchanged_by("the extension could not be packed")
    with copy.changed("src/main.rs", lambda text: text + '\ncompile_error!("a failure of the check");\n'):
        case.unchanged_by("the build failed")
    with copy.changed("extensions/vscode/lib/protocol.js", lambda text: text.replace("const PROTOCOL = 2;",
                                                                                     "const PROTOCOL = 3;")):
        case.unchanged_by("this checkout's atc uses protocol 2 and its extension 3")
    staging = os.path.join(case.directory, "atc-dev.new")
    os.mkdir(staging)
    case.unchanged_by("atc-dev was not replaced")
    os.rmdir(staging)
    # Only the extension fails: the install has not ended, and the earlier record is not taken for it.
    old = case.record()
    fake = case.fake("code", 'case "$1" in\n--version) echo 1.142.0; echo fake; echo arm64;;\n'
                             '--list-extensions) ;;\n*) echo "a failure of the check" >&2; exit 1;;\nesac\n')
    inode = os.stat(case.atc).st_ino
    _, err = case.refused("atc-dev was replaced, but the extension was not installed", "--code", fake)
    expect("a failure of the check" in err and "replaced atc-dev" in err, "what changed", err)
    expect(os.stat(case.atc).st_ino != inode and case.record() == old, "replacement or record", case.record())
    code, text = case.status()
    expect(code == 1 and "an install has not ended (installing the extension" in text and "NOT COMPLETE" in text,
           "status", text)
    case.succeeds()
    expect_complete(case)
    # The record cannot be written after both were installed.
    temporary = os.path.join(case.directory, "installed.json.tmp")
    os.mkdir(temporary)
    _, err = case.refused("installed.json.tmp is a link or not a regular file")
    expect("installed the extension" in err, "what changed", err)
    code, text = case.status()
    expect(code == 1 and "NOT COMPLETE" in text, "status", text)
    os.rmdir(temporary)
    case.succeeds()
    expect_complete(case)
    case.succeeds("--uninstall")
    # A first install whose build fails leaves the directory and its lock, which --uninstall removes.
    with copy.changed("src/main.rs", lambda text: text + '\ncompile_error!("a failure of the check");\n'):
        _, err = case.refused("the build failed")
    expect("made the directory %s" % case.directory in err, "what changed", err)
    expect(os.listdir(case.directory) == ["install.lock"], "files", os.listdir(case.directory))
    code, text = case.status()
    expect(code == 0 and "nothing installed" in text, "status", text)
    case.succeeds("--uninstall")
    expect(not os.path.lexists(case.directory), "the directory stays")


@check
def an_update_after_one_that_did_not_end(copy):
    """A failed replacement puts installing.json back as the run found it: the atc-dev that an
    earlier run which did not end put there stays known, and running again finishes the install
    (DBG3_B_REVIEW_R1.md X-1)."""
    case = Case(copy, "unended")
    staging = os.path.join(case.directory, "atc-dev.new")
    # A first install whose replacement fails leaves no mark.
    os.makedirs(staging)
    _, err = case.refused("atc-dev was not replaced")
    expect("What this run changed" not in err and sorted(os.listdir(case.directory)) == ["atc-dev.new", "install.lock"],
           "a first install left something", err, os.listdir(case.directory))
    os.rmdir(staging)
    case.succeeds()
    first = expect_complete(case)["atc"]["sha256"]
    fails = case.fake("code", 'case "$1" in\n--version) echo 1.142.0; echo fake; echo arm64;;\n'
                              '--list-extensions) ;;\n*) echo "a failure of the check" >&2; exit 1;;\nesac\n')
    with copy.changed("src/commands/debugger.rs", another_build):
        # Another build, whose extension is not installed: only installing.json names that atc-dev.
        case.refused("atc-dev was replaced, but the extension was not installed", "--code", fails)
        second, found = sha256(case.atc), case.marker()
        expect(second != first and case.record()["atc"]["sha256"] == first, "another build", second, first)
        expect(found and sorted(json.loads(found)["atcSha256"]) == sorted((first, second)), "the mark", found)
        # The next update cannot replace atc-dev.
        os.mkdir(staging)
        before = case.snapshot()
        _, err = case.refused("atc-dev was not replaced")
        after = case.snapshot()
        expect(case.marker() == found, "installing.json was not put back as it was", found, case.marker())
        del before["files"]["installing.json"], after["files"]["installing.json"]
        expect(after == before and "What this run changed" not in err, "the run changed something", before, after, err)
        code, text = case.status()
        expect(code == 1 and "NOT COMPLETE" in text and "an install has not ended (installing the extension" in text
               and "atc-dev is not the one in installed.json" in text, "status", text)
        expect("is not the file that install.py put there" not in text and "atc-dev is missing" not in text,
               "status says what is not so", text)
        os.rmdir(staging)
        case.succeeds()
        expect(expect_complete(case)["atc"]["sha256"] == second, "the install is not of the build", case.record())
    # Again with the build of the checkout, whose extension is not installed; then its replacement
    # fails, and so does putting installing.json back. The mark of the failed run stays: it names
    # the atc-dev that is there as well.
    case.refused("atc-dev was replaced, but the extension was not installed", "--code", fails)
    third = sha256(case.atc)
    expect(third != second and case.record()["atc"]["sha256"] == second, "the build of the checkout", third)
    inode = os.stat(case.atc).st_ino
    through = os.path.join(case.bin, "failing_replace.py")
    with open(through, "w", encoding="utf-8") as file:
        file.write(FAILING_REPLACE)
    _, err = case.refused("atc-dev was not replaced", through=through)
    expect("left the mark of this run" in err and "What this run changed" in err, "what changed", err)
    left = case.marker()
    expect(left, "installing.json is gone", err)
    left = json.loads(left)
    expect(left["stage"] == "replacing atc-dev" and third in left["atcSha256"], "the mark of the failed run", left)
    expect(os.stat(case.atc).st_ino == inode and sha256(case.atc) == third and case.record()["atc"]["sha256"] == second,
           "atc-dev or installed.json changed", case.record())
    code, text = case.status()
    expect(code == 1 and "NOT COMPLETE" in text and "an install has not ended (replacing atc-dev" in text, "status",
           text)
    expect("is not the file that install.py put there" not in text and "atc-dev is missing" not in text,
           "status says what is not so", text)
    case.succeeds()
    expect(expect_complete(case)["atc"]["sha256"] == third, "the install is not of the build", case.record())
    expect(sorted(os.listdir(case.directory)) == ["atc-dev", "install.lock", "installed.json"], "files",
           os.listdir(case.directory))
    case.succeeds("--uninstall")
    expect(not os.path.lexists(case.directory), "the directory stays")


@check
def a_removal_without_atc_dev(copy):
    """--uninstall refuses, and changes nothing, while atc-dev is gone but the extension that
    install.py installed is still in VS Code, and says how to put atc-dev back. Records and a lock
    alone are removed as before (DBG3_DESIGN.md 15.1)."""
    case = Case(copy, "without")
    profile = ("--extensions-dir", case.extensions, "--user-data-dir", case.data)

    def removed():
        out = case.succeeds("--uninstall")
        expect(not os.path.lexists(case.directory) and case.extensions_listed() == [], "left",
               os.listdir(case.directory) if os.path.lexists(case.directory) else None, case.extensions_listed())
        return out

    # installed.json, and the extension.
    case.succeeds()
    expect_complete(case)
    os.unlink(case.atc)
    _, err = case.unchanged_by(WITHOUT_ATC, "--uninstall")
    script = os.path.join(case.copy.path, "tools", "debugger-check", "install.py")
    again = " ".join(("python3", "-B", script, "--directory", case.directory, *profile))
    expect(again + "\n" in err and again + " --uninstall\n" in err, "how to go on", err)
    case.succeeds()
    expect_complete(case)
    removed()
    # installing.json only (a first install whose record could not be written), and the extension.
    os.makedirs(os.path.join(case.directory, "installed.json.tmp"))
    case.refused("installed.json.tmp is a link or not a regular file")
    os.rmdir(os.path.join(case.directory, "installed.json.tmp"))
    expect(sorted(os.listdir(case.directory)) == ["atc-dev", "install.lock", "installing.json"]
           and case.extensions_listed() != [], "the first install", os.listdir(case.directory))
    os.unlink(case.atc)
    case.unchanged_by(WITHOUT_ATC, "--uninstall")
    case.succeeds()
    expect_complete(case)
    removed()
    # Records alone, with neither atc-dev nor the extension: removed. installed.json first.
    case.succeeds()
    result = subprocess.run([CODE, "--uninstall-extension", "toppoun.atc-debugger", *profile], capture_output=True,
                            text=True, timeout=120)
    expect(result.returncode == 0 and case.extensions_listed() == [], "the extension stays", result.stderr)
    os.unlink(case.atc)
    expect("no atc-dev and no extension of it are installed" in removed(), "what --uninstall said")
    # installing.json, of a first install whose extension was not installed.
    fails = case.fake("code", 'case "$1" in\n--version) echo 1.142.0; echo fake; echo arm64;;\n'
                              '--list-extensions) ;;\n*) echo "a failure of the check" >&2; exit 1;;\nesac\n')
    case.refused("atc-dev was replaced, but the extension was not installed", "--code", fails)
    os.unlink(case.atc)
    expect(sorted(os.listdir(case.directory)) == ["install.lock", "installing.json"], "files",
           os.listdir(case.directory))
    removed()
    # A first install that stopped early leaves the directory and its lock.
    broken = case.fake("broken-code", "exit 1\n")
    _, err = case.refused("does not work", "--code", broken)
    expect("made the directory %s" % case.directory in err and os.listdir(case.directory) == ["install.lock"],
           "the first install", err)
    removed()


@check
def links_and_files_of_others_are_left_alone(copy):
    case = Case(copy, "links")
    outside = os.path.join(case.root, "outside")
    os.makedirs(outside)
    keep = os.path.join(outside, "keep")
    with open(keep, "w", encoding="utf-8") as file:
        file.write("not of install.py\n")

    def outside_unchanged():
        expect(os.listdir(outside) == ["keep"] and open(keep, encoding="utf-8").read() == "not of install.py\n",
               "outside", os.listdir(outside))

    os.makedirs(os.path.dirname(case.directory))
    os.symlink(outside, case.directory)
    for arguments in ((), ("--uninstall",)):
        case.refused("is a link, a junction, or not a directory", *arguments)
    outside_unchanged()
    os.unlink(case.directory)
    os.mkdir(case.directory, 0o700)
    # As an earlier run leaves it: a run that is refused later makes its lock first.
    open(os.path.join(case.directory, "install.lock"), "w").close()
    os.symlink(keep, os.path.join(case.directory, "atc-dev"))
    for arguments in ((), ("--uninstall",)):
        case.unchanged_by("atc-dev is a link or not a regular file", *arguments)
    outside_unchanged()
    os.unlink(os.path.join(case.directory, "atc-dev"))
    shutil.copy2(keep, os.path.join(case.directory, "atc-dev"))
    for arguments in ((), ("--uninstall",)):
        case.unchanged_by("is not the file that install.py put there", *arguments)
    code, text = case.status()
    expect(code == 1 and "is not the file that install.py put there" in text and "NOT COMPLETE" in text
           and "nothing installed" not in text, "status", text)
    os.unlink(os.path.join(case.directory, "atc-dev"))
    place = os.path.join(case.directory, "notes.txt")
    shutil.copy2(keep, place)
    for arguments in ((), ("--uninstall",)):
        case.unchanged_by("holds files that install.py did not make (notes.txt)", *arguments)
    os.unlink(place)
    os.chmod(case.directory, 0o777)
    case.unchanged_by("other users can write to")
    os.chmod(case.directory, 0o700)
    with open(os.path.join(case.directory, "installed.json"), "w", encoding="utf-8") as file:
        file.write("{")
    case.unchanged_by("installed.json cannot be read")
    os.unlink(os.path.join(case.directory, "installed.json"))
    os.symlink(keep, os.path.join(case.directory, "installed.json"))
    case.unchanged_by("installed.json is a link or not a regular file")
    os.unlink(os.path.join(case.directory, "installed.json"))
    # An atc-dev that was changed after it was installed.
    case.succeeds()
    with open(case.atc, "ab") as file:
        file.write(b"changed")
    for arguments in ((), ("--uninstall",)):
        case.unchanged_by("is not the file that install.py put there", *arguments)
    code, text = case.status()
    expect(code == 1 and "is not the file that install.py put there" in text and "atc-dev is missing" not in text,
           "status", text)
    os.unlink(case.atc)
    code, text = case.status()
    expect(code == 1 and "atc-dev is missing" in text, "status", text)
    # The extension is still there: --uninstall waits for atc-dev to be back.
    case.unchanged_by(WITHOUT_ATC, "--uninstall")
    case.succeeds()
    case.succeeds("--uninstall")
    outside_unchanged()


@check
def one_run_at_a_time(copy):
    case = Case(copy, "lock")
    case.succeeds()
    descriptor = os.open(os.path.join(case.directory, "install.lock"), os.O_RDWR)
    fcntl.flock(descriptor, fcntl.LOCK_EX)
    try:
        for arguments in ((), ("--uninstall",)):
            case.unchanged_by("another install.py works on", *arguments)
        code, text = case.status()
        expect(code == 1 and "an install.py works on it now" in text, "status", text)
    finally:
        os.close(descriptor)
    # Two runs at once: the second is refused while the first builds.
    started = os.path.join(case.root, "building")
    path = case.cargo_that("touch '%s'; sleep 5" % started)
    first = case.run(path=path, background=True)
    until("the first run to build", lambda: os.path.exists(started) or first.poll() is not None, 120)
    case.refused("another install.py works on")
    case.refused("another install.py works on", "--uninstall")
    out, err = first.communicate(timeout=900)
    expect(first.returncode == 0, "the first run failed", out[-2000:], err[-2000:])
    expect_complete(case)
    case.succeeds("--uninstall")


# ---------------------------------------------------------------- the user's environment

def environment_of_the_user():
    """What install.py must never change, read only."""
    home = os.path.expanduser("~")
    seen = {}

    def file(path):
        if os.path.lexists(path):
            info = os.lstat(path)
            seen[path] = (info.st_mtime_ns, sha256(path) if stat.S_ISREG(info.st_mode) else os.readlink(path)
                          if stat.S_ISLNK(info.st_mode) else "directory")
        else:
            seen[path] = None

    def listing(path):
        seen[path + "/"] = sorted(os.listdir(path)) if os.path.isdir(path) else None

    for directory in os.environ["PATH"].split(os.pathsep):
        file(os.path.join(directory, "atc"))
    for name in (".zshrc", ".zprofile", ".zshenv", ".bashrc", ".bash_profile", ".profile"):
        file(os.path.join(home, name))
    file(os.path.join(home, "Library", "Application Support", "Code", "User", "settings.json"))
    listing(os.path.join(home, ".vscode", "extensions"))
    file(os.path.join(home, ".vscode", "extensions", "extensions.json"))
    for path in (os.path.join(home, ".local", "share", "atc-dev"), os.path.join(home, ".local", "state", "atc"),
                 os.path.join(home, ".config", "atc")):
        listing(path)
    seen["PATH"] = os.environ["PATH"]
    return seen


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--keep", action="store_true", help="keep the directory of the run")
    parser.add_argument("names", nargs="*", metavar="NAME")
    options = parser.parse_args()
    if sys.platform != "darwin" or not CARGO:
        print("these checks need macOS and cargo")
        return 2
    before = environment_of_the_user()
    root = os.path.realpath(tempfile.mkdtemp(prefix="aic-"))
    failures = []
    try:
        started = time.monotonic()
        copy = Copy(root)
        print("copy of the checkout: %s (%.1fs)" % (copy.path, time.monotonic() - started), flush=True)
        names = options.names or list(CHECKS)
        for name in names:
            started = time.monotonic()
            try:
                CHECKS[name](copy)
                result = "ok"
            except (CheckError, OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
                failures.append(name)
                result = "FAILED: " + "".join(traceback.format_exception(error, limit=-4))
            print("%-65s %6.1fs  %s" % (name, time.monotonic() - started, result), flush=True)
    finally:
        if options.keep:
            print("kept: " + root)
        else:
            shutil.rmtree(root, ignore_errors=True)
    after = environment_of_the_user()
    changed = sorted(key for key in before if before[key] != after.get(key))
    print("%-65s %6s  %s" % ("the_users_environment_is_unchanged", "", "ok" if not changed else "FAILED: %s" % changed))
    if changed:
        failures.append("the_users_environment_is_unchanged")
    for note in NOTES:
        print("note: " + note)
    print("%d of %d checks passed" % (len(names) + 1 - len(failures), len(names) + 1))
    return 1 if failures else 0


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    sys.exit(main())
