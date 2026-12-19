"""Installs the debugger of this checkout for personal use, updates it, or removes it again.

    python3 -B tools/debugger-check/install.py               install, or update to this checkout
    python3 -B tools/debugger-check/install.py --status      show what is installed
    python3 -B tools/debugger-check/install.py --uninstall   remove what this script installed

On Windows run `python -B tools\\debugger-check\\install.py`. Run it in the root of a copy of the
atc-rs repository; macOS and Windows only, standard library only.

It builds atc (release, `cargo build --release --locked`) and puts it as `atc-dev` in a directory of
its own (macOS: ~/.local/share/atc-dev, Windows: %LOCALAPPDATA%\\atc-dev), and installs the VS Code
extension of the same checkout in VS Code with VS Code's `code` command. The stable `atc`, PATH, the
shell, and the settings of VS Code are not changed: it says what to set. `installed.json` records
what was installed once both were; `installing.json` marks an install that has not ended.

It refuses, and changes nothing, while a debug session is in the state directory of the debugger
(also one whose end atc could not confirm), while that directory cannot be read, while a program
named atc-dev runs, while another run of install.py works on the same directory, and when its
directory or a file in it is a link, holds files that it did not make, or holds an atc-dev that its
records do not name. `--uninstall` also refuses while atc-dev is gone but its extension is still in
VS Code: put atc-dev back with install.py first. The same checks are made again right before
anything is changed. They cannot rule out a debug session or an atc-dev that starts after that last
check: quit atc-dev and VS Code before an update, and start no debugging until it has ended.
install.py ends no program.

DBG3_DESIGN.md (chapters 3, 4, 11, 12, 14, and 15) describes the conditions.
"""
import argparse
import csv
import datetime
import glob
import hashlib
import json
import os
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile

from vsix import vsix

WINDOWS = os.name == "nt"
HERE = os.path.dirname(os.path.abspath(__file__))
REPOSITORY = os.path.normpath(os.path.join(HERE, "..", ".."))
EXTENSION = os.path.join(REPOSITORY, "extensions", "vscode")
EXTENSION_ID = "toppoun.atc-debugger"
NAME = "atc-dev.exe" if WINDOWS else "atc-dev"
RECORD = "installed.json"
MARKER = "installing.json"
LOCK = "install.lock"
STAGING = NAME + ".new"
# Everything that install.py makes in its directory. Nothing else may be there.
MANAGED = (NAME, STAGING, RECORD, RECORD + ".tmp", MARKER, MARKER + ".tmp", LOCK)
# Made by Finder when the directory is shown. Never touched.
IGNORED = (".DS_Store",)
TOOL = "atc-rs tools/debugger-check/install.py"
FORMAT = 1
NOFOLLOW = getattr(os, "O_NOFOLLOW", 0)
BINARY = getattr(os, "O_BINARY", 0)
# What shows a debug session in the state directory of the debugger (`src/debugger/store.rs`).
SESSION_PARTS = ("sessions", "requests", "partial") + (() if WINDOWS else ("live",))
# What this run has changed, for a run that stops on the way.
CHANGED = []


class Refused(Exception):
    """Ends the run with a message."""


def say(text=""):
    print(text, flush=True)


def now():
    return datetime.datetime.now(datetime.timezone.utc).astimezone().isoformat(timespec="seconds")


def shown(path, *arguments):
    """A command line that the usual shell takes as it is: zsh or bash on macOS, PowerShell on
    Windows."""
    if WINDOWS:
        quoted = [part if re.fullmatch(r"[\w.:\\/-]+", part) else "'%s'" % part.replace("'", "''")
                  for part in (path, *arguments)]
        return ("& " if quoted[0] != path else "") + " ".join(quoted)
    return " ".join(shlex.quote(part) for part in (path, *arguments))


def default_directory():
    if WINDOWS:
        base = os.environ.get("LOCALAPPDATA", "")
        if not os.path.isabs(base):
            raise Refused("%LOCALAPPDATA% is not set to a full path; give --directory")
        return os.path.join(base, "atc-dev")
    return os.path.join(os.path.expanduser("~"), ".local", "share", "atc-dev")


# ---------------------------------------------------------------- the directory of atc-dev

def is_link(info):
    """A symbolic link, or on Windows any reparse point (a junction as well)."""
    return stat.S_ISLNK(info.st_mode) or bool(getattr(info, "st_file_attributes", 0)
                                               & stat.FILE_ATTRIBUTE_REPARSE_POINT)


class Home:
    """The directory of atc-dev and its records. Each change is made only after the directory has
    been seen again to be the same one: a real directory of this user, not a link or a junction,
    which holds nothing but what install.py makes."""

    def __init__(self, path):
        self.path = path
        self.identity = None

    def join(self, name):
        return os.path.join(self.path, name)

    def look(self):
        """Whether it exists. Refuses one that install.py must not use."""
        try:
            info = os.lstat(self.path)
        except FileNotFoundError:
            return False
        self._check(info)
        unknown = sorted(set(os.listdir(self.path)) - set(MANAGED) - set(IGNORED))
        if unknown:
            raise Refused("%s holds files that install.py did not make (%s); it uses only a directory of its "
                          "own. Move them away, or give another --directory." % (self.path, ", ".join(unknown)))
        self.identity = info.st_dev, info.st_ino
        return True

    def _check(self, info):
        if is_link(info) or not stat.S_ISDIR(info.st_mode):
            raise Refused("%s is a link, a junction, or not a directory; install.py does not use it" % self.path)
        if not WINDOWS:
            if info.st_uid != os.getuid():
                raise Refused("%s belongs to another user; install.py does not use it" % self.path)
            if info.st_mode & 0o022:
                raise Refused("other users can write to %s (mode %o); install.py does not use it"
                              % (self.path, stat.S_IMODE(info.st_mode)))

    def create(self):
        parent = os.path.dirname(self.path)
        missing = []
        while not os.path.lexists(parent) and os.path.dirname(parent) != parent:
            missing.append(parent)
            parent = os.path.dirname(parent)
        os.makedirs(os.path.dirname(self.path), exist_ok=True)
        CHANGED.extend("made the directory %s" % path for path in reversed(missing))
        os.mkdir(self.path, 0o700)
        CHANGED.append("made the directory %s" % self.path)
        self.look()

    def verify(self):
        """Right before each change: still the same directory."""
        try:
            info = os.lstat(self.path)
        except OSError as error:
            raise Refused("%s cannot be looked at any more: %s" % (self.path, error)) from None
        self._check(info)
        if (info.st_dev, info.st_ino) != self.identity:
            raise Refused("%s was replaced while install.py ran" % self.path)

    def entry(self, name):
        """The status of a file of install.py, or None. Refuses a link or anything but a file."""
        try:
            info = os.lstat(self.join(name))
        except FileNotFoundError:
            return None
        if is_link(info) or not stat.S_ISREG(info.st_mode):
            raise Refused("%s is a link or not a regular file; install.py does not touch it" % self.join(name))
        return info

    def open(self, name):
        self.entry(name)
        descriptor = os.open(self.join(name), os.O_RDONLY | NOFOLLOW | BINARY)
        if not stat.S_ISREG(os.fstat(descriptor).st_mode):
            os.close(descriptor)
            raise Refused("%s is not a regular file" % self.join(name))
        return os.fdopen(descriptor, "rb")

    def create_file(self, name, mode):
        """A new file in place of a leftover of an earlier run."""
        self.remove(name)
        self.verify()
        descriptor = os.open(self.join(name), os.O_WRONLY | os.O_CREAT | os.O_EXCL | NOFOLLOW | BINARY, mode)
        return os.fdopen(descriptor, "wb")

    def replace(self, temporary, name):
        self.verify()
        self.entry(name)
        os.replace(self.join(temporary), self.join(name))

    def remove(self, name):
        """Removes a file of install.py. Whether there was one."""
        if self.entry(name) is None:
            return False
        self.verify()
        os.unlink(self.join(name))
        return True

    def read(self, name):
        """A record of install.py, or None."""
        if self.entry(name) is None:
            return None
        with self.open(name) as file:
            try:
                value = json.loads(file.read().decode("utf-8"))
            except ValueError as error:
                raise Refused("%s cannot be read (%s). install.py does not write it so: look at it, and move it "
                              "away to start again." % (self.join(name), error)) from None
        if not isinstance(value, dict) or value.get("tool") != TOOL or value.get("format") != FORMAT:
            raise Refused("%s was not written by this install.py; move it away to start again" % self.join(name))
        return value

    def write(self, name, value):
        with self.create_file(name + ".tmp", 0o600) as file:
            file.write(json.dumps(value, indent=1, ensure_ascii=False).encode("utf-8") + b"\n")
            file.flush()
            os.fsync(file.fileno())
        self.replace(name + ".tmp", name)

    def lock(self):
        """Holds the lock of install.py for this directory until the run ends, or refuses at once."""
        self.verify()
        self.entry(LOCK)
        descriptor = os.open(self.join(LOCK), os.O_RDWR | os.O_CREAT | NOFOLLOW | BINARY, 0o600)
        if not lock(descriptor):
            os.close(descriptor)
            raise Refused("another install.py works on %s; run it again when that has ended" % self.path)
        return descriptor

    def busy(self):
        """Whether another run holds the lock now. Makes nothing."""
        try:
            self.entry(LOCK)
            descriptor = os.open(self.join(LOCK), os.O_RDWR | NOFOLLOW | BINARY)
        except (OSError, Refused):
            return False
        try:
            return not lock(descriptor)
        finally:
            os.close(descriptor)


def lock(descriptor):
    """Takes the lock of the file without waiting. It goes when the descriptor is closed, also when
    the process ends."""
    try:
        if WINDOWS:
            import msvcrt
            msvcrt.locking(descriptor, msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        return False
    return True


def digest_of(file):
    digest = hashlib.sha256()
    for chunk in iter(lambda: file.read(1 << 20), b""):
        digest.update(chunk)
    return digest.hexdigest()


def known_atc(record, marker):
    """The SHA-256 values that atc-dev may have: of the last complete install, and of each atc-dev
    that a run which did not end had or was putting there."""
    try:
        known = {record["atc"]["sha256"]} if record else set()
        known.update(marker["atcSha256"] if marker else ())
    except (KeyError, TypeError):
        raise Refused("a record of install.py is incomplete; move it away to start again") from None
    return known


def installed_atc(home, record, marker):
    """(status, SHA-256) of atc-dev, or None. Refuses an atc-dev that the records do not name."""
    info = home.entry(NAME)
    if info is None:
        return None
    with home.open(NAME) as file:
        digest = digest_of(file)
    if digest not in known_atc(record, marker):
        raise Refused("%s is not the file that install.py put there: no record names its SHA-256 (%s). It is "
                      "left as it is. Move it away if it is not needed, and run install.py again."
                      % (home.join(NAME), digest))
    return info, digest


# ---------------------------------------------------------------- what must not run

def running_atc_dev():
    """The numbers of the running processes whose program file is named atc-dev (any copy)."""
    if WINDOWS:
        command = ["tasklist", "/FO", "CSV", "/NH", "/FI", "IMAGENAME eq " + NAME]
    else:
        command = ["/bin/ps", "-axww", "-o", "pid=,stat=,ucomm="]
    try:
        result = subprocess.run(command, capture_output=True, text=True, errors="replace", timeout=60,
                                env=None if WINDOWS else {"LC_ALL": "C"})
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Refused("the running programs cannot be listed: %s" % error) from None
    if result.returncode != 0:
        raise Refused("the running programs cannot be listed: %s" % result.stderr.strip())
    if WINDOWS:
        return [int(row[1]) for row in csv.reader(result.stdout.splitlines())
                if len(row) > 1 and row[0].lower() == NAME and row[1].isdigit()]
    found = []
    for line in result.stdout.splitlines():
        fields = line.split(None, 2)
        # macOS names a process after its program file, whatever its first argument says. ps pads
        # the name with spaces.
        if len(fields) == 3 and fields[2].rstrip() == NAME and not fields[1].startswith("Z"):
            found.append(int(fields[0]))
    return found


def refuse_running():
    found = running_atc_dev()
    if found:
        raise Refused("atc-dev runs (process %s). Quit it first (end its debug session, the TUI, or VS Code, "
                      "which runs it for the extension); install.py does not end it."
                      % ", ".join(map(str, sorted(found))))


def ask_state(atc):
    """The state directory of the debugger as `atc` names it, and its protocol. Like every command of
    the debugger, `atc debugger state` makes what is missing of the directory."""
    directory = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32") if WINDOWS \
        else os.path.expanduser("~")
    try:
        result = subprocess.run([atc, "debugger", "state"], capture_output=True, text=True, errors="replace",
                                timeout=60, cwd=directory)
        answer = json.loads(result.stdout)
    except (OSError, subprocess.TimeoutExpired, ValueError) as error:
        raise Refused("`%s debugger state` did not answer (%s)" % (atc, error)) from None
    if not isinstance(answer, dict) or answer.get("status") != "ready":
        raise Refused("the state directory of the debugger cannot be used: %s"
                      % (answer.get("message") if isinstance(answer, dict) else answer))
    return answer["directory"], answer["protocol"]


def expected_state():
    """Where the state directory is by the rule of `src/paths.rs`, only to tell whether
    `atc debugger state` has just made it."""
    if WINDOWS:
        base = os.environ.get("LOCALAPPDATA")
    else:
        base = os.environ.get("XDG_STATE_HOME") or os.path.join(os.path.expanduser("~"), ".local", "state")
    return os.path.join(base, "atc", "debugger") if base else None


def check_sessions(atc, when):
    """Refuses while the state directory of the debugger shows a debug session or cannot be read.
    Returns the directory and the protocol of `atc`, and whether `atc` made the directory now
    (None: cannot be told)."""
    expected = expected_state()
    existed = os.path.lexists(expected) if expected else None
    directory, protocol = ask_state(atc)
    same = expected is not None and os.path.normcase(os.path.normpath(expected)) == \
        os.path.normcase(os.path.normpath(directory))
    made = (not existed) if same else None
    found = {}
    for part in SESSION_PARTS:
        try:
            names = sorted(os.listdir(os.path.join(directory, part)))
        except OSError as error:
            raise Refused("the state directory of the debugger cannot be read (%s): %s" % (part, error)) from None
        if names:
            found[part] = names
    if found:
        raise Refused(
            "the state directory of the debugger %s shows a debug session (%s) %s. install.py changes nothing "
            "while one is there. End it (Stop in VS Code, or Ctrl+C where `atc-dev debugger start` runs) and run "
            "install.py again. If atc said that it could not confirm that every process of a session ended, the "
            "session stays until the system restarts: on macOS the next `atc-dev debugger start` after a restart "
            "removes it, on Windows follow what atc said. install.py does not remove it."
            % (directory, "; ".join("%s: %s" % (part, ", ".join(names[:5]) + (" ..." if len(names) > 5 else ""))
                                     for part, names in found.items()), when))
    return directory, protocol, made


def state_note(directory, made):
    if made:
        return "%s (made just now by `atc debugger state`, as every command of the debugger makes it; " \
               "install.py itself writes nothing there)" % directory
    if made is None:
        return "%s (whether it was there before cannot be told: atc names another place than %s)" \
               % (directory, expected_state())
    return "%s (it was there before; install.py only read it)" % directory


# ---------------------------------------------------------------- the checkout and VS Code

def checkout():
    def git(*arguments):
        try:
            result = subprocess.run(["git", "-C", REPOSITORY, *arguments], capture_output=True, text=True,
                                    errors="replace", timeout=60)
        except OSError as error:
            raise Refused("git cannot be run: %s" % error) from None
        if result.returncode != 0:
            raise Refused("`git %s` failed in %s: %s" % (arguments[0], REPOSITORY, result.stderr.strip()))
        return result.stdout

    changes = git("status", "--porcelain=v1", "--untracked-files=normal").splitlines()
    return {"commit": git("rev-parse", "HEAD").strip(), "dirty": bool(changes), "changes": changes}


def describe(state):
    return "%s%s" % (state["commit"][:12], " with %d uncommitted change(s)" % len(state["changes"])
                     if state["dirty"] else "")


class Code:
    """VS Code's command line. `profile` holds --extensions-dir and --user-data-dir, which only
    checks in an isolated VS Code give."""

    def __init__(self, given, profile):
        self.profile = [part for option, value in profile.items() if value for part in (option, value)]
        self.environment = {name: value for name, value in os.environ.items()
                            if name not in ("VSCODE_DEV", "VSCODE_IPC_HOOK_CLI", "ELECTRON_RUN_AS_NODE")}
        self.command = self._find(given)
        result = self.run("--version", timeout=120)
        if result.returncode != 0 or not result.stdout.strip():
            raise Refused("VS Code's command `%s` does not work: %s" % (self.command[0], result.stderr.strip()))
        self.version = result.stdout.split()[0]

    def _find(self, given):
        if WINDOWS:
            # Code.cmd starts Code.exe as Node.js with this script. Starting them directly keeps the
            # paths away from cmd.exe.
            places = [given] if given else [shutil.which("code"), os.path.join(
                os.environ.get("LOCALAPPDATA", ""), "Programs", "Microsoft VS Code", "bin", "code.cmd")]
            for place in filter(None, places):
                application = os.path.dirname(place) if place.lower().endswith(".exe") else \
                    os.path.dirname(os.path.dirname(place))
                program = os.path.join(application, "Code.exe")
                scripts = sorted(set(
                    glob.glob(os.path.join(application, "*", "resources", "app", "out", "cli.js"))
                    + glob.glob(os.path.join(application, "resources", "app", "out", "cli.js"))))
                if os.path.isfile(program) and len(scripts) == 1:
                    self.environment["ELECTRON_RUN_AS_NODE"] = "1"
                    return [program, scripts[0]]
            raise Refused("VS Code's command line was not found (looked at %s). Install VS Code, or give --code "
                          "with the path of code.cmd. Nothing was changed." % ", ".join(filter(None, places)))
        bundle = "Visual Studio Code.app/Contents/Resources/app/bin/code"
        places = [given] if given else [shutil.which("code"), "/Applications/" + bundle,
                                        os.path.join(os.path.expanduser("~"), "Applications", bundle)]
        for place in filter(None, places):
            if os.path.isfile(place) and os.access(place, os.X_OK):
                return [place]
        raise Refused("VS Code's `code` command was not found (looked at %s). Install VS Code, or give --code. "
                      "Nothing was changed." % ", ".join(filter(None, places)))

    def profile_value(self, option):
        return self.profile[self.profile.index(option) + 1] if option in self.profile else None

    def run(self, *arguments, timeout=300):
        try:
            return subprocess.run([*self.command, *arguments, *self.profile], capture_output=True, text=True,
                                  errors="replace", env=self.environment, timeout=timeout,
                                  stdin=subprocess.DEVNULL)
        except (OSError, subprocess.TimeoutExpired) as error:
            raise Refused("VS Code's command failed: %s" % error) from None

    def installed(self):
        """The versions of the extension in VS Code."""
        result = self.run("--list-extensions", "--show-versions", timeout=120)
        if result.returncode != 0:
            raise Refused("VS Code cannot list its extensions: %s" % (result.stderr.strip() or result.stdout.strip()))
        return [line.split("@", 1)[1] for line in result.stdout.split()
                if line.lower().startswith(EXTENSION_ID + "@")]

    def install(self, package, version):
        # --force installs the same version again, which an update of this checkout keeps.
        result = self.run("--install-extension", package, "--force")
        if result.returncode != 0 or self.installed() != [version]:
            raise Refused("VS Code did not install the extension: %s"
                          % (result.stderr.strip() or result.stdout.strip() or "it is not listed"))

    def uninstall(self):
        result = self.run("--uninstall-extension", EXTENSION_ID)
        if result.returncode != 0 or self.installed():
            raise Refused("VS Code did not remove the extension: %s"
                          % (result.stderr.strip() or result.stdout.strip() or "it is still listed"))


def profile_of(options, *records):
    """The options of an isolated VS Code: those given, or those of the earlier install."""
    earlier = next((record["vscode"] for record in records if record and record.get("vscode")), None)
    profile = {}
    for option, key, given in (("--extensions-dir", "extensionsDir", options.extensions_dir),
                               ("--user-data-dir", "userDataDir", options.user_data_dir)):
        if earlier is not None and earlier.get(key) != (os.path.abspath(given) if given else earlier.get(key)):
            raise Refused("the earlier install used %s %s; give the same, or remove it with --uninstall first"
                          % (option, earlier.get(key)))
        profile[option] = os.path.abspath(given) if given else (earlier or {}).get(key)
    return profile


# ---------------------------------------------------------------- the extension and atc

def package(directory):
    """The VSIX of the extension of this checkout, with its version and protocol."""
    try:
        return _package(directory)
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise Refused("the extension could not be packed (%s: %s). Nothing was changed."
                      % (type(error).__name__, error)) from None


def _package(directory):
    with open(os.path.join(EXTENSION, "package.json"), encoding="utf-8") as file:
        manifest = json.load(file)
    if "%s.%s" % (manifest["publisher"], manifest["name"]) != EXTENSION_ID:
        raise Refused("extensions/vscode is not %s" % EXTENSION_ID)
    with open(os.path.join(EXTENSION, "lib", "protocol.js"), encoding="utf-8") as file:
        protocols = re.findall(r"^const PROTOCOL = (\d+);$", file.read(), re.M)
    if len(protocols) != 1:
        raise Refused("the protocol of the extension was not found in extensions/vscode/lib/protocol.js")
    path = os.path.join(directory, "atc-debugger-%s.vsix" % manifest["version"])
    vsix(EXTENSION, path)
    with open(path, "rb") as file:
        digest = digest_of(file)
    return {"version": manifest["version"], "protocol": int(protocols[0]), "path": path, "sha256": digest}


def build():
    """Builds atc as CI does for a release. Returns the path of the program."""
    command = ["cargo", "build", "--release", "--locked", "--bin", "atc", "--message-format=json-render-diagnostics"]
    say("building: " + " ".join(command))
    try:
        process = subprocess.Popen(command, cwd=REPOSITORY, stdout=subprocess.PIPE, text=True, errors="replace")
    except OSError as error:
        raise Refused("cargo cannot be run: %s. Nothing was changed." % error) from None
    program = None
    for line in process.stdout:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get("reason") == "compiler-artifact" and message.get("executable") \
                and message.get("target", {}).get("name") == "atc":
            program = message["executable"]
    code = process.wait()
    if code != 0 or not program:
        raise Refused("the build failed (cargo ended with %d). Nothing was changed." % code)
    return program


def version_of(atc):
    try:
        result = subprocess.run([atc, "--version"], capture_output=True, text=True, errors="replace", timeout=60)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Refused("%s does not start: %s" % (atc, error)) from None
    if result.returncode != 0:
        raise Refused("%s does not start: %s" % (atc, result.stderr.strip()))
    return result.stdout.strip()


def put_back(home, marker):
    """After a failed replacement, installing.json as the run found it: written again, or removed if
    there was none. The mark of an earlier run that did not end may be the only record of the
    atc-dev that is there. Whether that worked: if not, the mark of this run stays, which names that
    atc-dev as well."""
    try:
        home.remove(STAGING)
    except (OSError, Refused):
        pass
    try:
        if marker:
            home.write(MARKER, marker)
        else:
            home.remove(MARKER)
    except (OSError, Refused):
        return False
    return True


def put_atc(home, source, digest):
    """Puts the program in place of atc-dev at once: as a new file, never by writing into the old one,
    which a running process may still use."""
    copied = hashlib.sha256()
    with home.create_file(STAGING, 0o700) as target, open(source, "rb") as origin:
        for chunk in iter(lambda: origin.read(1 << 20), b""):
            copied.update(chunk)
            target.write(chunk)
        target.flush()
        os.fsync(target.fileno())
    if copied.hexdigest() != digest:
        raise Refused("the build changed while it was copied")
    home.replace(STAGING, NAME)


# ---------------------------------------------------------------- the operations

def caution():
    say("Before an update or a removal, quit atc-dev and VS Code, and start no debugging until install.py has "
        "ended. install.py ends no program: it refuses while it sees one.")


def install(options):
    home = Home(options.directory)
    before = checkout()
    say("checkout: %s (%s)" % (REPOSITORY, describe(before)))
    say("directory of atc-dev: " + home.path)
    caution()
    if not home.look():
        home.create()
    descriptor = home.lock()
    work = tempfile.mkdtemp(prefix="atc-dev-")
    try:
        record, marker = home.read(RECORD), home.read(MARKER)
        if marker:
            say("an earlier install did not end (%s, %s); this run replaces it" % (marker.get("stage"),
                                                                                   marker.get("startedAt")))
        earlier = installed_atc(home, record, marker)
        refuse_running()
        if earlier:
            check_sessions(home.join(NAME), "before the build")
        else:
            say("no atc-dev is installed yet: the state of the debugger is checked after the build")
        code = Code(options.code, profile_of(options, record, marker))
        say("VS Code %s: %s" % (code.version, " ".join(code.command)))
        extension = package(work)
        say("extension %s %s (protocol %d) packed" % (EXTENSION_ID, extension["version"], extension["protocol"]))
        program = build()
        with open(program, "rb") as file:
            digest = digest_of(file)
        version = version_of(program)

        # Right before the change, after the long steps.
        home.verify()
        if checkout() != before:
            raise Refused("the checkout changed while install.py built it. Nothing was changed: run it again "
                          "once the checkout stays as it is.")
        now_installed = installed_atc(home, record, marker)
        if (now_installed and now_installed[1]) != (earlier and earlier[1]):
            raise Refused("%s changed while install.py built. Nothing was changed." % home.join(NAME))
        refuse_running()
        state, protocol, made = check_sessions(program, "right before the change")
        say("state directory of the debugger: " + state_note(state, made))
        if protocol != extension["protocol"]:
            raise Refused("this checkout's atc uses protocol %s and its extension %s. Nothing was changed."
                          % (protocol, extension["protocol"]))

        home.write(MARKER, {"tool": TOOL, "format": FORMAT, "startedAt": now(), "stage": "replacing atc-dev",
                            "commit": before["commit"], "dirty": before["dirty"],
                            "atcSha256": sorted({digest} | ({earlier[1]} if earlier else set())),
                            "vscode": {"extensionsDir": code.profile_value("--extensions-dir"),
                                       "userDataDir": code.profile_value("--user-data-dir")}})
        CHANGED.append("marked the install as not ended (%s)" % home.join(MARKER))
        try:
            put_atc(home, program, digest)
        except (OSError, Refused) as error:
            # os.replace either replaced atc-dev or did nothing: it is still the one that the records
            # read at the start name.
            if put_back(home, marker):
                CHANGED.pop()
            else:
                CHANGED[-1] = ("left the mark of this run (%s) in place of the one that it found; it names the "
                               "atc-dev that is there as well" % home.join(MARKER))
            raise Refused("atc-dev was not replaced (%s). The installed one, if any, is unchanged%s."
                          % (error, ", and may still be in use: quit it first" if WINDOWS else "")) from None
        CHANGED.append("replaced atc-dev (%s)" % home.join(NAME))
        installed_version = version_of(home.join(NAME))
        with home.open(NAME) as file:
            if digest_of(file) != digest:
                raise Refused("%s is not what was put there" % home.join(NAME))
        home.write(MARKER, {**home.read(MARKER), "stage": "installing the extension"})
        try:
            code.install(extension["path"], extension["version"])
        except Refused as error:
            raise Refused("atc-dev was replaced, but the extension was not installed: %s. The install has not "
                          "ended (`install.py --status` says so): run install.py again." % error) from None
        CHANGED.append("installed the extension %s %s in VS Code" % (EXTENSION_ID, extension["version"]))
        home.write(RECORD, {
            "tool": TOOL, "format": FORMAT, "installedAt": now(), "repository": REPOSITORY,
            "commit": before["commit"], "dirty": before["dirty"], "changes": before["changes"][:100],
            "atc": {"path": home.join(NAME), "sha256": digest, "version": installed_version, "protocol": protocol},
            "extension": {"id": EXTENSION_ID, "version": extension["version"], "protocol": extension["protocol"],
                          "vsixSha256": extension["sha256"]},
            "vscode": {"version": code.version, "extensionsDir": code.profile_value("--extensions-dir"),
                       "userDataDir": code.profile_value("--user-data-dir")},
            "stateDirectory": {"path": state, "madeByAtcNow": made},
        })
        home.remove(MARKER)
        CHANGED.clear()
    finally:
        shutil.rmtree(work, ignore_errors=True)
        os.close(descriptor)
    executable = home.join(NAME)
    say()
    say("Installed from %s:" % describe(before))
    say("  %s  %s" % (executable, installed_version))
    say("  the VS Code extension %s %s (protocol %d)" % (EXTENSION_ID, extension["version"], extension["protocol"]))
    say()
    say("Next:")
    say("  1. Once: in the VS Code user settings (Preferences: Open User Settings (JSON)), set")
    say("       \"atc.executablePath\": %s" % json.dumps(executable, ensure_ascii=False))
    say("     install.py does not change the settings.")
    say("  2. After each install: reload every open VS Code window (Developer: Reload Window), or quit VS Code.")
    say("  3. In a Contest directory, open the Contest (or its Workspace) in VS Code and run")
    say("       " + shown(executable, "debugger", "start", "A", "--sample", "1"))
    say("     The stable `atc` stays as it is. PATH and the shell are not changed: add an alias if you like.")
    return 0


def status(options):
    home = Home(options.directory)
    say("directory of atc-dev: " + home.path)
    try:
        if not home.look():
            say("not installed")
            return 0
        record, marker = home.read(RECORD), home.read(MARKER)
    except Refused as error:
        say("cannot be used: %s" % error)
        return 1
    problems = []
    if home.busy():
        problems.append("an install.py works on it now")
    if record:
        say("installed %s from %s, commit %s%s" % (record["installedAt"], record["repository"], record["commit"],
                                                  " with uncommitted changes" if record["dirty"] else ""))
        say("  atc-dev     %s (%s)" % (record["atc"]["version"], record["atc"]["sha256"]))
        say("  extension   %s %s (protocol %s)" % (record["extension"]["id"], record["extension"]["version"],
                                                    record["extension"]["protocol"]))
    if marker:
        problems.append("an install has not ended (%s, started %s); installed.json does not describe what is "
                        "there. Run install.py again" % (marker.get("stage"), marker.get("startedAt")))
    # An atc-dev that is there but not taken for the one of install.py is not missing.
    refused = False
    try:
        atc = installed_atc(home, record, marker)
    except Refused as error:
        problems.append(str(error))
        atc, refused = None, True
    if atc is None and record and not refused:
        problems.append("atc-dev is missing")
    elif atc and record and atc[1] != record["atc"]["sha256"]:
        problems.append("atc-dev is not the one in installed.json")
    if not record and not marker and atc is None and not refused:
        say("nothing installed (only the directory and its lock)")
        return 0
    try:
        code = Code(options.code, profile_of(options, record, marker))
        versions = code.installed()
        say("VS Code %s has the extension: %s" % (code.version, ", ".join(versions) or "no"))
        if record and versions != [record["extension"]["version"]]:
            problems.append("VS Code has not the extension of installed.json")
    except Refused as error:
        problems.append(str(error))
    if record:
        try:
            current = checkout()
            same = current["commit"] == record["commit"]
            say("this checkout: %s (%s)" % (describe(current), "the installed commit" if same else "another commit"))
        except Refused as error:
            say("this checkout: unknown (%s)" % error)
    for problem in problems:
        say("problem: " + problem)
    say("complete" if not problems else "NOT COMPLETE")
    return 1 if problems else 0


def refusal_without_atc(home, code):
    """Why --uninstall stops when atc-dev is gone but its extension is not, and how to go on."""
    command = ["python" if WINDOWS else "python3", "-B", os.path.abspath(__file__), "--directory", home.path,
               *code.profile]
    where = ("the VS Code of " + shown(*code.profile)) if code.profile else "VS Code's usual extensions directory"
    return ("%s is not there, so install.py cannot ask atc whether a debug session runs, and the extension %s that "
            "install.py installed is still in %s. Nothing was changed. Put atc-dev back, and then remove both "
            "together:\n  %s\n  %s\nIf atc-dev cannot be built again: quit VS Code, remove the extension %s from %s "
            "yourself, and run --uninstall again." % (
                home.join(NAME), EXTENSION_ID, where, shown(*command), shown(*command, "--uninstall"), EXTENSION_ID,
                "that same profile" if code.profile else "that same VS Code"))


def uninstall(options):
    home = Home(options.directory)
    say("directory of atc-dev: " + home.path)
    if not home.look():
        say("nothing is installed there. (install.py removes the extension only together with its own install; "
            "one that was installed otherwise: code --uninstall-extension %s)" % EXTENSION_ID)
        return 0
    caution()
    descriptor = home.lock()
    state = None
    try:
        record, marker = home.read(RECORD), home.read(MARKER)
        earlier = installed_atc(home, record, marker)
        code = Code(options.code, profile_of(options, record, marker)) if record or marker else None
        versions = code.installed() if code else []
        if earlier is None and versions:
            # Without atc-dev nothing can tell whether a debug session uses the extension: refused, as an
            # unreadable state is (DBG3_DESIGN.md 11.2). Records and a lock alone are removed below.
            raise Refused(refusal_without_atc(home, code))
        # Right before the change.
        refuse_running()
        if earlier:
            state, _, made = check_sessions(home.join(NAME), "")
            say("state directory of the debugger: " + state_note(state, made))
        else:
            say("no atc-dev and no extension of it are installed: the state of the debugger was not checked")
        if versions:
            code.uninstall()
            CHANGED.append("removed the extension %s from VS Code" % EXTENSION_ID)
        for name in (NAME, STAGING, MARKER + ".tmp", RECORD + ".tmp", MARKER, RECORD):
            if home.remove(name):
                CHANGED.append("removed " + home.join(name))
    finally:
        os.close(descriptor)
    # Another run may take the lock in between; then the directory stays.
    try:
        home.remove(LOCK)
        CHANGED.append("removed " + home.join(LOCK))
        home.verify()
        os.rmdir(home.path)
        CHANGED.append("removed the directory " + home.path)
    except (OSError, Refused) as error:
        say("the directory stays: %s" % error)
    for change in CHANGED:
        say(change)
    CHANGED.clear()
    say()
    say("Left as they are:")
    say("  - \"atc.executablePath\" in the VS Code user settings: remove it yourself.")
    if state:
        say("  - the state directory of the debugger, %s. Remove it yourself only when no debug session is in it "
            "(after a restart of the system, if atc could not confirm the end of one)." % state)
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--status", action="store_true", help="show what is installed; changes nothing")
    action.add_argument("--uninstall", action="store_true", help="remove what install.py installed")
    parser.add_argument("--directory", help="the directory of atc-dev (default: %(default)s)")
    parser.add_argument("--code", help="VS Code's `code` command (default: the one on PATH, or the one of the "
                        "VS Code application)")
    parser.add_argument("--extensions-dir", help="passed to `code`, for checks in an isolated VS Code. "
                        "atc looks for the extension only in VS Code's default directory")
    parser.add_argument("--user-data-dir", help="passed to `code`, for checks in an isolated VS Code")
    options = parser.parse_args()
    if sys.platform not in ("darwin", "win32"):
        print("install.py: the debugger runs on macOS and Windows only", file=sys.stderr)
        return 2
    try:
        options.directory = os.path.abspath(options.directory or default_directory())
        operation = status if options.status else uninstall if options.uninstall else install
        return operation(options)
    except (Refused, OSError) as error:
        print("install.py: %s" % error, file=sys.stderr)
    except KeyboardInterrupt:
        print("install.py: interrupted", file=sys.stderr)
    if CHANGED:
        print("What this run changed before it stopped:", file=sys.stderr)
        for change in CHANGED:
            print("  - " + change, file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
