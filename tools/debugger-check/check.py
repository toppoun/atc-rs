"""Runs the macOS debugger of atc end to end: the real command, adapter host, launch hook,
guard, and `lldb-dap`, with a stand-in for the editor (see `vscode.py` for VS Code itself).

Usage: python3 -B tools/debugger-check/check.py [--atc PATH] [--list] [--report FILE] [NAME ...]

Each check gets a new Contest and new state directories, has a time limit on every wait, and
fails if a process or a session file is left. The checks that would have to signal a process which
atc or its adapter host started, and not the run itself, are refused (`REFUSED`).
"""
import argparse
import json
import os
import shutil
import signal
import stat
import subprocess
import sys
import threading
import time
import traceback

try:
    import fcntl
except ImportError:  # Windows, where these checks do not run (README.md).
    fcntl = None

import macproc
from common import (REFUSAL, REPOSITORY, CheckError, Place, SessionObserver, Window, ask, developer_mode, expect,
                    marker, observation, publish, register, until)
from ownership import NotOwned

CHECKS = {}
LEAVE_A_ZOMBIE = []
# Checks that signal a process which another process of the run started: lldb-dap, debugserver, the
# guards, or what a program left. Nothing proves that such a process is of the run, so
# `macproc.signal_all` refuses, and they are never begun (README.md).
REFUSED = []
# Checks by hand with macOS's dialog (DBG3_DESIGN.md 7.2): run only when they are named.
BY_HAND = {}
# What the checks by hand observed, for `--report`.
OBSERVED = []


def check(function):
    CHECKS[function.__name__] = function
    return function


def by_hand(function):
    BY_HAND[function.__name__] = function
    return function


def leaves_a_zombie(function):
    """It halts or kills the debugger itself, so macOS keeps the ended program until it restarts."""
    LEAVE_A_ZOMBIE.append(function.__name__)
    return function


def signals_a_descendant(function):
    REFUSED.append(function.__name__)
    return function


def stopped_at(place, name="loop", **start):
    """A session whose first run is stopped at the breakpoint `name` of A.cpp."""
    register(place)
    cli = place.start(**start)
    window = Window(place, cli)
    source = os.path.join(place.contest, start.get("source") or start.get("problem", "A") + ".cpp")
    window.launch([(source, marker(source, name))])
    thread = window.wait_stop(1)
    expect(window.line(thread) == marker(source, name), "stopped at another line")
    return cli, window, source, thread


def resume(window, source, thread):
    window.request("setBreakpoints", {"source": {"path": source}, "breakpoints": []})
    window.request("continue", {"threadId": thread})


def expect_success(place, cli):
    expect(cli.finish() == 0, "atc reported a failure", cli.stderr())
    expect_reclaimed(place, cli)


def expect_reclaimed(place, cli, zombies=0):
    """atc and the process table agree about what is left."""
    place.expect_nothing_left(zombies=zombies)
    if zombies:
        expect("warning: %d ended process(es) stay in the process table" % zombies in cli.stderr(),
               "no warning", cli.stderr())
    else:
        expect("every process of the session has ended" in cli.stderr(), "not reclaimed", cli.stderr())


# ---------------------------------------------------------------- normal sessions

@check
def primary_source(place):
    """Input, steps, variables, output while stopped, end of input, exit code."""
    cli, window, source, thread = stopped_at(place)
    cli.wait_for("[1:out] A.cpp n=3")  # The program is stopped and stdout shows what it flushed.
    cli.wait_for("[1:err] start")
    values = window.locals(thread)
    vector = window.children(values["a"]["variablesReference"])
    expect([vector["[%d]" % i]["value"] for i in range(3)] == ["10", "20", "30"], "vector", vector)
    rows = window.children(values["dp"]["variablesReference"])
    expect(set(window.children(rows["[0]"]["variablesReference"])) >= {"[0]", "[1]", "[2]"}, "nested vector", rows)
    entries = window.children(values["count"]["variablesReference"])
    pair = window.children(entries["[0]"]["variablesReference"])
    expect((pair["first"]["value"], pair["second"]["value"]) == ('"one"', "1"), "map", pair)
    items = window.children(values["seen"]["variablesReference"])
    expect([items["[0]"]["value"], items["[1]"]["value"]] == ["5", "7"], "set", items)

    window.request("stepIn", {"threadId": thread})
    window.wait_stop(2)
    expect((window.top_frame(thread)["name"].split("(")[0], window.line(thread)) == ("add", marker(source, "callee")),
           "step in", window.top_frame(thread))
    window.request("stepOut", {"threadId": thread})
    window.wait_stop(3)
    window.request("next", {"threadId": thread})
    window.wait_stop(4)
    expect(window.line(thread) == marker(source, "after"), "step over", window.line(thread))
    expect(window.locals(thread)["sum"]["value"] == "10", "value after a step")

    resume(window, source, thread)
    expect_success(place, cli)
    expect("[1:out] sum=60 extra=3\n" in cli.stdout(), "stdout", cli.stdout())
    expect("[1:err] done\n" in cli.stderr() and "done" not in cli.stdout(), "stderr", cli.stderr())
    expect("exited with code 0" in cli.stderr(), "exit code", cli.stderr())
    expect("sum=" not in window.output() and "n=3" not in window.output(), "output went to the editor", window.output())
    expect(not any(m["type"] == "request" for m in window.messages), "the adapter asked for a terminal")
    built = [name for name in os.listdir(place.contest) if name not in ("A.cpp", "B.cpp", "C.cpp", ".atc", "tests")]
    expect(built == [], "files were left in the contest directory", built)


@check
def numbered_and_named_sources(place):
    """Each source is built and debugged as itself, with the chosen sample."""
    for name in ("A.2.cpp", "A.retry.cpp"):
        place.write_source(name)
        cli, window, source, thread = stopped_at(place, source=name, sample=2)
        resume(window, source, thread)
        expect(cli.finish() == 0, "failed", cli.stderr())  # Sample 2 sums to 3: the program returns 1.
        expect("[1:out] %s n=2\n" % name in cli.stdout(), "another source ran", cli.stdout())
        expect("sum=3 extra=0" in cli.stdout() and "exited with code 1" in cli.stderr(), "sample 2", cli.stdout())
        place.expect_nothing_left()


@check
def linked_contest_directory(place):
    """A contest directory reached through a link still stops at the real source path."""
    link = os.path.join(place.root, "link")
    os.symlink(place.contest, link)
    real, place.contest = place.contest, link
    register(place)
    cli = place.start()
    window = Window(place, cli)
    expect(window.request_file["source"] == os.path.join(real, "A.cpp"), "the real path", window.request_file)
    source = window.request_file["source"]
    window.launch([(source, marker(source, "loop"))])
    resume(window, source, window.wait_stop(1))
    expect_success(place, cli)


@check
def a_normal_test_can_run_meanwhile(place):
    """`atc test` uses its own files and limits while a debug session is stopped."""
    cli, window, source, thread = stopped_at(place)
    program = os.path.join(window.directory, "program", "main")
    before = os.stat(program)
    result = subprocess.run([place.atc, "test", "A", "-l", "cpp"], cwd=place.contest, env=place.environment(), timeout=60,
                            capture_output=True, text=True)
    expect("2" in result.stdout and result.returncode == 1, "the samples ran", result.stdout, result.stderr)
    after = os.stat(program)
    expect((before.st_ino, before.st_mtime_ns) == (after.st_ino, after.st_mtime_ns), "the debug binary changed")
    resume(window, source, thread)
    expect_success(place, cli)


# ---------------------------------------------------------------- restart

@check
def restart_gives_the_same_input_to_the_same_binary(place):
    """Restart while stopped, twice: nothing is built again and the outputs stay apart."""
    cli, window, source, thread = stopped_at(place)
    program = os.path.join(window.directory, "program", "main")
    identity = lambda: (os.stat(program).st_ino, os.stat(program).st_mtime_ns)
    first = identity()
    # Neither the source nor the sample on disk matters any more.
    place.write(os.path.join(place.contest, "tests", "A", "sample-1.in"), "1\n99\n")
    place.write(source, "#error changed\n")
    line = window.breakpoints[next(iter(window.breakpoints))]["line"]
    for run in (2, 3):
        old = window.locals(thread)["n"]["value"]
        window.request("next", {"threadId": thread})
        window.wait_stop(2 * run - 2)
        answer = window.restart()
        expect(answer["success"], "restart failed", answer)
        thread = window.wait_stop(2 * run - 1)
        expect((window.line(thread), window.locals(thread)["sum"]["value"]) == (line, "0"), "not a new run")
        expect(window.locals(thread)["n"]["value"] == old == "3", "another input")
        cli.wait_for("[%d:out] A.cpp n=3" % run)
    expect(identity() == first, "the program was built again")
    expect("sum=" not in cli.stdout(), "an ended run finished", cli.stdout())
    resume(window, source, thread)
    expect_success(place, cli)
    lines = cli.stdout().splitlines()
    expect(lines == ["[1:out] A.cpp n=3", "[2:out] A.cpp n=3", "[3:out] A.cpp n=3", "[3:out] sum=60 extra=3"], "runs", lines)


@check
def restart_while_running(place):
    """The old run is writing without an end when it is restarted."""
    register(place)
    cli = place.start("C")
    window = Window(place, cli)
    window.launch()
    until("output of run 1", lambda: len(cli.out) > 100000)
    expect(window.restart()["success"], "restart failed")
    cli.wait_for("[2:out] ")
    switch = cli.stdout().index("[2:out]")
    cli.signal()
    expect_success(place, cli)
    expect("[1:out]" not in cli.stdout()[switch:], "output of the old run after the new one")
    expect("run 1: " in cli.stderr() and "bytes of stdout were read but not kept" in cli.stderr()
           or cli.stdout().count("[1:out]") > 1000, "output of run 1", cli.stderr())


@check
def restart_ends_the_descendants_of_the_old_run(place):
    cli, window, source, thread = stopped_at(place, "spawned", problem="B")
    old = until("three programs", lambda: len(place.watcher.alive("program/main")) == 3 and place.watcher.alive("program/main"))
    expect(window.restart()["success"], "restart failed")
    window.wait_stop(2)
    until("the old run to end", lambda: not set(old) & set(place.watcher.alive("program/main")), 10)
    until("the new programs", lambda: len(place.watcher.alive("program/main")) == 3)
    cli.signal()
    expect_success(place, cli)


# ---------------------------------------------------------------- ends

@check
def interrupt_while_stopped(place):
    cli, window, source, thread = stopped_at(place, "spawned", problem="B")
    cli.signal()
    expect_success(place, cli)
    expect("without the editor" not in cli.stderr(), "the editor did not end it", cli.stderr())


@check
def stop_in_the_editor(place):
    cli, window, source, thread = stopped_at(place, "spawned", problem="B")
    window.disconnect()
    expect_success(place, cli)
    expect("ended in the editor" in cli.stderr(), "reason", cli.stderr())


@check
def a_program_that_ignores_signals_and_floods(place):
    register(place)
    cli = place.start("C")
    window = Window(place, cli)
    window.launch()
    cli.wait_for("run 1 started")
    time.sleep(2)  # More than the limit goes through in this time.
    cli.signal()
    expect_success(place, cli)
    kept = sum(len(line) - len("[1:out] ") + 1 for line in cli.stdout().splitlines())
    expect(abs(kept - 8 * 1024 * 1024) < 200, "kept bytes", kept)
    expect("more bytes of stdout were read but not kept" in cli.stderr(), "no note about the limit", cli.stderr())


@check
def a_blocked_terminal_does_not_block_the_program(place):
    """Nobody reads atc's output, but the program ends normally and in time."""
    register(place)
    cli = place.start("C", sample=2, read=False)
    window = Window(place, cli)
    window.launch()
    until("the end of the program", lambda: window.events("exited"), 30)
    expect(cli.process.poll() is None, "atc ended")
    cli.read()
    expect_success(place, cli)
    expect("[1:err] flood done" in cli.stderr() and "bytes of stdout" in cli.stderr(), "output", cli.stderr())


def forced(place, act, reason, code=0, zombies=0):
    """Ends a stopped session with descendants by `act` and expects everything to be gone."""
    cli, window, source, thread = stopped_at(place, "spawned", problem="B")
    until("three programs", lambda: len(place.watcher.alive("program/main")) == 3)
    started = time.monotonic()
    act(cli, window)
    expect(cli.finish(30) == code, "exit code", cli.stderr())
    expect_reclaimed(place, cli, zombies)
    expect(reason in cli.stderr(), "reason", cli.stderr())
    expect("exited with code" not in cli.stderr(), "a forced end looks like an exit code", cli.stderr())
    return time.monotonic() - started


def halt(place, pattern):
    macproc.signal_exact(place.watcher.key(pattern), signal.SIGSTOP)


@check
@leaves_a_zombie
@signals_a_descendant
def an_adapter_that_does_not_answer(place):
    def act(cli, window):
        halt(place, "lldb-dap$")
        cli.signal()
    seconds = forced(place, act, "without the editor", zombies=1)
    expect(4 < seconds < 15, "time", seconds)


@check
@leaves_a_zombie
@signals_a_descendant
def stop_in_the_editor_without_an_answer(place):
    """The editor's Stop alone is enough, although the adapter ignores it."""
    def act(cli, window):
        halt(place, "lldb-dap$")
        window.disconnect()
    seconds = forced(place, act, "ended in the editor", zombies=1)
    expect(9 < seconds < 20, "time", seconds)


@check
def an_adapter_that_stays_after_the_editor_disconnected(place):
    """The same without a zombie: the editor says that it disconnects, but nothing reaches the
    adapter. atc gives up its lock after 10 s, and that is no failure."""
    def act(cli, window):
        window.obeys_stop = False
        window.notice("disconnecting")
    seconds = forced(place, act, "the debug session ended in the editor")
    expect(9 < seconds < 20, "time", seconds)


@check
@leaves_a_zombie
@signals_a_descendant
def a_debug_server_that_does_not_answer(place):
    def act(cli, window):
        halt(place, "debugserver")
        cli.signal()
    forced(place, act, "ended from atc", zombies=1)


@check
def a_second_interrupt_does_not_wait(place):
    """The editor does not react to the first one."""
    def act(cli, window):
        window.obeys_stop = False
        cli.signal()
        cli.wait_for("ending the debug session")
        cli.signal()
    seconds = forced(place, act, "without the editor")
    expect(seconds < 4, "time", seconds)


@check
def termination_of_atc_by_signal(place):
    forced(place, lambda cli, window: cli.signal(signal.SIGTERM), "ended from atc")


@check
@leaves_a_zombie
@signals_a_descendant
def the_adapter_is_killed(place):
    """The editor says the same as after a Stop, but it is a failure, and reported apart from
    what is left. Leaves a zombie: nothing else shows the warning about one."""
    def act(cli, window):
        macproc.signal_exact(place.watcher.key("lldb-dap$"), signal.SIGKILL)
    forced(place, act, "the debug adapter failed: it ended unexpectedly (signal 9)", code=1, zombies=1)


@check
@signals_a_descendant
def one_half_of_the_guard_is_killed(place):
    """The other half ends the program and its descendants and says why."""
    def act(cli, window):
        guards = sorted(place.watcher.alive("group-guard"))
        expect(len(guards) == 2, "guards", guards)
        macproc.signal_exact(guards[0], signal.SIGKILL)
    forced(place, act, "the guard of the program disappeared", code=1)


@check
@leaves_a_zombie
@signals_a_descendant
def the_debug_server_is_killed(place):
    """The adapter ends in order afterwards, but it lost the program."""
    def act(cli, window):
        macproc.signal_exact(place.watcher.key("debugserver"), signal.SIGKILL)
    forced(place, act, "the debug adapter failed: it lost the connection to the program", code=1, zombies=1)


@check
def the_adapter_host_is_killed(place):
    """Only the guard is left to end the program; atc checks the records itself."""
    def act(cli, window):
        macproc.signal_exact(place.watcher.key("adapter-host"), signal.SIGKILL)
        # The stand-in holds the pipes of the adapter, as VS Code does; it closes them too.
        window.adapter.stdin.close()
    forced(place, act, "the debug adapter host disappeared", code=1)


def expect_ordinary_commands_to_work(place):
    """They do not care about the state of the debugger."""
    result = subprocess.run([place.atc, "test", "A", "-l", "cpp"], cwd=place.contest, env=place.environment(), timeout=60,
                            capture_output=True, text=True)
    expect("AC" in result.stdout or "WA" in result.stdout, "atc test", result.stdout, result.stderr)


@check
@signals_a_descendant
def no_session_starts_while_descendants_of_an_earlier_one_run(place):
    """Both halves of the guard are killed, and the program ends and leaves its child and
    grandchild. Nobody can end them safely, so they stay, but they are not forgotten."""
    cli, window, source, thread = stopped_at(place, "spawned", problem="B", sample=3)
    until("three programs", lambda: len(place.watcher.alive("program/main")) == 3)
    guards = list(place.watcher.alive("group-guard"))
    expect(len(guards) == 2, "guards", guards)
    for number in (signal.SIGSTOP, signal.SIGKILL):
        macproc.signal_all(guards, number)
    resume(window, source, thread)
    expect(cli.finish() == 1 and "could not confirm" in cli.stderr(), "message", cli.stderr())
    expect("No new debug session starts while its program may still run" in cli.stderr(), "advice", cli.stderr())
    left = sorted(pid for pid, _ in place.watcher.alive())
    expect(len(left) == 2 and len(place.watcher.alive("program/main")) == 2, "left", place.watcher.alive())

    second = place.start()
    second.wait_for("waiting for an earlier debug session to end")
    expect(second.finish() == 1, "a second session was started", second.stderr())
    expect("an earlier debug session has not ended yet" in second.stderr(), "reason", second.stderr())
    expect(all(str(pid) in second.stderr() for pid in left) and "restart macOS" in second.stderr(), "advice", second.stderr())
    expect(sorted(pid for pid, _ in place.watcher.alive()) == left, "they were ended", place.watcher.alive())
    expect(place.sessions() == [window.session], "the files were touched", place.sessions())
    expect_ordinary_commands_to_work(place)

    second = place.start()
    second.wait_for("waiting for an earlier debug session to end")
    place.watcher.kill_all_but(second.process.pid)
    Window(place, second, instance="check-2")
    expect(window.session not in place.sessions(), "the old session was not removed", place.sessions())
    second.signal()
    expect(second.finish() == 0, "failed", second.stderr())
    place.expect_nothing_left()


@check
def a_session_waits_until_the_former_owner_needs_its_files_no_more(place):
    """atc has given up its lock and everything has ended, but atc is slow to notice. Nobody
    takes its files away meanwhile."""
    cli, window, source, thread = stopped_at(place, "spawned", problem="B")
    window.obeys_stop = False
    host = place.watcher.key("adapter-host")
    macproc.signal_exact(host, signal.SIGSTOP)
    cli.signal(signal.SIGTERM)
    cli.wait_for("ending the debugger without the editor")
    cli.signal(signal.SIGSTOP)
    macproc.signal_exact(host, signal.SIGCONT)
    until("the end of everything but atc", lambda: len(place.watcher.alive()) == 1, 20)
    second = place.start()
    second.wait_for("waiting for an earlier debug session to end")
    time.sleep(0.5)
    expect(place.sessions() == [window.session], "the files were touched", place.sessions())
    started = time.monotonic()
    cli.signal(signal.SIGCONT)
    expect(cli.finish() == 0 and time.monotonic() - started < 5, "the former owner", time.monotonic() - started, cli.stderr())
    expect("every process of the session has ended" in cli.stderr(), "not reclaimed", cli.stderr())
    Window(place, second, instance="check-2")
    second.signal()
    expect(second.finish() == 0, "failed", second.stderr())
    place.expect_nothing_left()


@check
def files_that_disappear_prove_nothing(place):
    """Somebody removes the directory of the session while its host is halted. Nothing can be
    confirmed any more, and the next session is told so."""
    cli, window, source, thread = stopped_at(place, "spawned", problem="B")
    host = place.watcher.key("adapter-host")
    macproc.signal_exact(host, signal.SIGSTOP)
    shutil.rmtree(window.directory)
    expect(cli.finish(60) == 1, "atc claims success", cli.stderr())
    expect(place.watcher.alive("lldb-dap$"), "the adapter ended; this shows nothing")
    expect("could not confirm" in cli.stderr() and "disappeared" in cli.stderr(), "message", cli.stderr())
    for halted in (True, False):
        second = place.start()
        expect(second.finish() == 1, "a second session was started", second.stderr())
        expect("not confirmed to have ended" in second.stderr() and "restart macOS" in second.stderr(), "reason", second.stderr())
        if halted:
            macproc.signal_exact(host, signal.SIGCONT)  # It still ends everything.
            place.expect_nothing_left(files=False)
    expect(place.sessions() == [window.session], "sessions", place.sessions())


@check
def a_session_waits_for_the_end_of_the_one_before(place):
    """atc is killed while its host is halted. The guards still end the descendants (the traced
    program itself stays halted until the debugger lets it go), but the next session is refused
    until the host has finished."""
    cli, window, source, thread = stopped_at(place, "spawned", problem="B")
    host = place.watcher.key("adapter-host")
    macproc.signal_exact(host, signal.SIGSTOP)
    cli.signal(signal.SIGKILL)
    cli.finish()
    until("the descendants to end", lambda: len(place.watcher.alive("program/main")) == 1, 10)
    cli = place.start()
    cli.wait_for("waiting for an earlier debug session to end")
    expect(cli.finish() == 1, "a second session was started", cli.stderr())
    expect("an earlier debug session has not ended yet: its debug adapter host" in cli.stderr(), "reason", cli.stderr())
    expect(place.sessions() == [window.session], "the files were touched", place.sessions())
    expect_ordinary_commands_to_work(place)
    cli = place.start()
    cli.wait_for("waiting for an earlier debug session to end")
    macproc.signal_exact(host, signal.SIGCONT)
    window = Window(place, cli, instance="check-2")
    expect(len(place.sessions()) == 1, "the old session was not removed", place.sessions())
    cli.signal()
    expect(cli.finish() == 0, "failed", cli.stderr())
    place.expect_nothing_left()


@check
def atc_is_killed_while_it_builds(place):
    """The compiler goes on. Its directory is kept for as long, and the next session works."""
    register(place)
    started, finish = (os.path.join(place.root, name) for name in ("started", "finish"))
    compiler = os.path.join(place.root, "slow compiler")
    place.write(compiler, '#!/bin/sh\n: > "%s"\nwhile [ ! -e "%s" ]; do : > "$TMPDIR/x.o" || exit 1; sleep 0.05; done\n'
                % (started, finish))
    os.chmod(compiler, 0o700)
    place.configure(compiler=compiler)
    cli = place.start()
    until("the compiler", lambda: os.path.exists(started))
    old = place.sessions()
    cli.signal(signal.SIGKILL)
    cli.finish()
    place.configure()
    cli = place.start()
    window = Window(place, cli)
    expect("an earlier debug session was kept (its build still runs)" in cli.stderr(), "note", cli.stderr())
    cli.signal()
    cli.finish()
    expect(place.sessions() == old, "the directory of the running build", place.sessions(), old)
    expect(os.path.exists(os.path.join(place.state, "sessions", old[0], "tmp", "x.o")), "its files were removed")
    place.write(finish, "")
    place.expect_nothing_left(files=False)
    cli = place.start()
    Window(place, cli, instance="check-2")
    expect("earlier" not in cli.stderr(), "note", cli.stderr())
    cli.signal()
    cli.finish()
    place.expect_nothing_left()


@check
def atc_is_killed(place):
    """The host and the guard end everything; the next start removes the files."""
    cli, window, source, thread = stopped_at(place, "spawned", problem="B")
    until("three programs", lambda: len(place.watcher.alive("program/main")) == 3)
    cli.signal(signal.SIGKILL)
    cli.finish()
    place.expect_nothing_left(files=False)
    old = place.sessions()
    expect(len(old) == 1, "session files", old)
    result = json.load(open(os.path.join(window.directory, "adapters", "1.result.json")))
    expect(result["left"]["reclaimed"] and result["left"]["zombies"] == [], "result", result)
    expect(result["end"] == {"how": "stopped", "cause": "ownerGone"}, "result", result)
    # A window that still sees the old session may not use it.
    expect(window.check()["status"] == "rejected", "an ended session is offered")
    cli, window, source, thread = stopped_at(place)
    expect(old[0] not in place.sessions(), "the old session was not removed")
    resume(window, source, thread)
    expect_success(place, cli)


@check
def a_host_that_hangs_is_reported_as_unconfirmed(place):
    """Files stay, atc fails, and once the host continues the next start cleans up."""
    cli, window, source, thread = stopped_at(place, "spawned", problem="B")
    host = place.watcher.key("adapter-host")
    macproc.signal_exact(host, signal.SIGSTOP)
    cli.signal(signal.SIGTERM)
    expect(cli.finish(60) == 1, "atc claims success", cli.stderr())
    expect("could not confirm" in cli.stderr() and "host has not finished" in cli.stderr(), "message", cli.stderr())
    expect("ended from atc" in cli.stderr(), "the reason changed with what is left", cli.stderr())
    expect(place.sessions() == [window.session], "the files were removed")
    macproc.signal_exact(host, signal.SIGCONT)
    place.expect_nothing_left(files=False)
    cli, window, source, thread = stopped_at(place)
    expect(len(place.sessions()) == 1, "the old session was not removed", place.sessions())
    resume(window, source, thread)
    expect_success(place, cli)


@check
@signals_a_descendant
def a_descendant_that_leaves_the_group_is_a_known_limit(place):
    """Documented in DBG1_SPEC.md 9.3: `setsid` escapes, and nothing reports it."""
    register(place)
    cli = place.start("B", sample=2)
    window = Window(place, cli)
    source = os.path.join(place.contest, "B.cpp")
    window.launch([(source, marker(source, "spawned"))])
    window.wait_stop(1)
    until("three programs", lambda: len(place.watcher.alive("program/main")) == 3)
    time.sleep(0.5)
    cli.signal()
    expect(cli.finish() == 0, "failed", cli.stderr())
    time.sleep(1)
    left = place.watcher.alive()
    expect(len(left) == 2, "the limit changed; update the specification", left)
    place.watcher.kill_all()
    place.expect_nothing_left()


# ---------------------------------------------------------------- errors before a start

def refused(place, expected, *arguments, limit=60, **start):
    cli = place.start(*arguments, **start)
    expect(cli.finish(limit) == 1, "atc did not fail", cli.stderr())
    expect(expected in cli.stderr(), "message", expected, cli.stderr())
    place.expect_nothing_left()
    return cli


@check
def wrong_targets(place):
    register(place)
    refused(place, "problem not found", "Z")
    refused(place, "source file not found", source="A.other.cpp")
    refused(place, "has no sample 3 (samples: 1 to 2)", sample=3)
    place.write(os.path.join(place.contest, "A.py"), "print(1)\n")
    refused(place, "only C++", source="A.py")
    place.write(os.path.join(place.contest, "A_gen.py"), "print(1)\n")
    refused(place, "not the file name of a source", source="A_gen.py")
    for name in ("../abc001/A.cpp", os.path.join(place.contest, "A.cpp"), "B.cpp"):
        refused(place, "not a source of problem A" if name == "B.cpp" else "not the file name of a source", source=name)


@check
def missing_tools(place):
    """No developer tools: an explanation and no build."""
    register(place)
    place.configure(compiler="/nonexistent/compiler")  # Fails the check if it is reached.
    refused(place, "`lldb-dap` was not found", DEVELOPER_DIR="/nonexistent")


def expect_a_command_that_opens_the_contest(place, cli):
    """The command that atc shows opens the contest as the shell reads it, though its path has a
    space and Japanese (DBG3_DESIGN.md G-3)."""
    lines = [line.strip() for line in cli.stderr().splitlines() if line.strip().startswith("code --new-window ")]
    expect(len(lines) == 1 and "Restricted Mode" in cli.stderr(), "no command", cli.stderr())
    result = subprocess.run(["/bin/sh", "-c", 'code() { printf "%s\\n" "$@"; }; ' + lines[0]], capture_output=True,
                            text=True, timeout=10)
    expect(result.stdout == "--new-window\n%s\n" % place.contest, "the command", lines[0], result.stdout)


@check
def editors_that_cannot_take_a_session(place):
    home = os.path.join(place.root, "home")
    for directory in ("state", "state/atc"):
        os.makedirs(os.path.join(place.root, directory), exist_ok=True)
    cli = place.start(HOME=home)
    expect(cli.finish() == 1 and "extension for VS Code was not found" in cli.stderr(), "not installed", cli.stderr())
    expect("python3 -B tools/debugger-check/install.py" in cli.stderr() and "atc.executablePath" in cli.stderr(),
           "no instructions", cli.stderr())
    os.makedirs(os.path.join(home, ".vscode", "extensions", "toppoun.atc-debugger-0.0.1"))
    expect_a_command_that_opens_the_contest(place, refused(place, "no VS Code window is running it", HOME=home))
    register(place, folders=[os.path.join(place.root, "elsewhere")])
    expect_a_command_that_opens_the_contest(place, refused(place, "shows this contest"))
    register(place, protocol=1)
    cli = refused(place, "does not match this atc (protocol 1, expected 2)")
    expect("tools/debugger-check/install.py" in cli.stderr() and "Reload Window" in cli.stderr(), "guidance",
           cli.stderr())
    register(place, pid=99999999)
    refused(place, "no VS Code window is running it", HOME=home)


@check
def compile_errors(place):
    register(place)
    place.write(os.path.join(place.contest, "A.cpp"), "int main() { return missing; }\n")
    refused(place, "missing")


@check
def a_cancelled_build(place):
    """Ctrl+C while the compiler and its child run."""
    register(place)
    compiler = os.path.join(place.root, "slow-compiler")
    place.write(compiler, "#!/bin/sh\n/bin/sleep 60 &\necho started > '%s/started'\nwait\n" % place.root)
    os.chmod(compiler, 0o700)
    place.configure(compiler=compiler)
    cli = place.start()
    until("the compiler", lambda: os.path.exists(os.path.join(place.root, "started")))
    place.watcher.look()
    cli.signal()
    expect(cli.finish(15) == 1 and "cancelled before the debugger started" in cli.stderr(), "message", cli.stderr())
    place.expect_nothing_left()


def a_build_that_runs_until_it_is_cancelled(place):
    """Starts a session whose compiler runs until the runner ends it, and then holds the store lock, as
    another atc may: once atc has cancelled the build, it waits for that lock to remove the session (at
    most 5 seconds). So atc still prepares the session for as long as the check holds the lock. Returns
    the command and what lets the lock go."""
    started = os.path.join(place.root, "started")
    if os.path.exists(started):
        os.unlink(started)
    compiler = os.path.join(place.root, "slow-compiler")
    place.write(compiler, "#!/bin/sh\necho started > '%s'\nexec /bin/sleep 60\n" % started)
    os.chmod(compiler, 0o700)
    place.configure(compiler=compiler)
    cli = place.start()
    until("the compiler", lambda: os.path.exists(started))
    place.watcher.look()
    lock = open(os.path.join(place.state, "store.lock"), "a")
    place.closers.append(lock.close)
    fcntl.flock(lock, fcntl.LOCK_EX)
    return cli, lock.close


@check
def interrupts_while_it_builds_wait_for_the_cancellation(place):
    """K-1 of DBG2_2_REVIEW_R1.md: while the session is prepared, atc never leaves at once. However many
    interrupts come, it cancels the build, waits until the session is removed, and fails as a
    cancellation. Ctrl+C counts one and a request to terminate or a closed terminal two, and signals that
    differ are never merged, so each of these makes three or more, whatever their order. The last one
    comes together with the others, or once the build was cancelled and the session is being removed."""
    register(place)
    for first, then in (([signal.SIGINT, signal.SIGTERM], []),
                        ([signal.SIGTERM, signal.SIGINT], []),
                        ([signal.SIGINT, signal.SIGINT, signal.SIGINT, signal.SIGHUP], []),
                        ([signal.SIGINT], [signal.SIGTERM])):
        cli, release = a_build_that_runs_until_it_is_cancelled(place)
        for number in first:
            cli.signal(number)
        until("the build to be cancelled", lambda: not place.watcher.alive("sleep 60"), 10)
        for number in then:
            cli.signal(number)
        time.sleep(1)  # Far longer than atc takes to act on an interrupt.
        expect(cli.process.poll() is None, "atc left before the session was removed", first, then, cli.stderr())
        release()
        expect(cli.finish(15) == 1, "exit code", first, then, cli.stderr())
        expect("cancelled before the debugger started" in cli.stderr(), "message", cli.stderr())
        expect("could not be removed" not in cli.stderr(), "the session was not removed", cli.stderr())
        place.expect_nothing_left()


@check
def a_cancellation_that_cannot_remove_the_session_says_so(place):
    """K-1: the same when the session cannot be removed in time. atc says so, as before, and fails as a
    cancellation. Nothing of the session was started, so the next start removes it."""
    register(place)
    cli, release = a_build_that_runs_until_it_is_cancelled(place)
    cli.signal()
    cli.signal(signal.SIGTERM)
    expect(cli.finish(15) == 1, "exit code", cli.stderr())
    for text in ("the files of the session could not be removed", "cancelled before the debugger started"):
        expect(text in cli.stderr(), "message", text, cli.stderr())
    release()
    expect(len(place.sessions()) == 1, "the session", place.sessions())
    place.expect_nothing_left(files=False)
    place.configure()
    cli = place.start()
    Window(place, cli)
    cli.signal()
    cli.finish()
    place.expect_nothing_left()


@check
def a_third_interrupt_leaves_at_once_once_the_request_is_published(place):
    """K-1: once the request is published, the third interrupt leaves without waiting for the end, as
    before DBG2-2. Ctrl+C and a request to terminate make three in either order. As when atc is killed,
    the host and the guard end everything, and the next start removes the files."""
    cli, window, source, thread = stopped_at(place)
    window.obeys_stop = False
    cli.signal()
    cli.signal(signal.SIGTERM)
    started = time.monotonic()
    expect(cli.finish(10) == 130, "exit code", cli.stderr())
    expect(time.monotonic() - started < 2, "time", time.monotonic() - started)
    expect("every process of the session" not in cli.stderr(), "it waited for the end", cli.stderr())
    place.expect_nothing_left(files=False)
    old = place.sessions()
    expect(len(old) == 1, "session files", old)
    expect(window.check()["status"] == "rejected", "an ended session is offered")
    cli, window, source, thread = stopped_at(place)
    expect(old[0] not in place.sessions(), "the old session was not removed")
    resume(window, source, thread)
    expect_success(place, cli)


@check
def a_second_session(place):
    cli, window, source, thread = stopped_at(place)
    second = place.start()
    expect(second.finish() == 1 and "another debug session is running" in second.stderr(), "message", second.stderr())
    resume(window, source, thread)
    expect_success(place, cli)


# ---------------------------------------------------------------- failures while starting

@check
def a_window_that_does_not_answer(place):
    register(place)
    cli = place.start()
    window = Window(place, cli)
    expect(cli.finish(30) == 1 and "did not answer the debug request" in cli.stderr(), "message", cli.stderr())
    place.expect_nothing_left()


@check
def a_window_that_claims_and_hangs(place):
    register(place)
    cli = place.start()
    Window(place, cli).claim()
    expect(cli.finish(45) == 1 and "did not start the debug adapter" in cli.stderr(), "message", cli.stderr())
    place.expect_nothing_left()


def paused_at_the_request(place):
    """atc is halted, and the launch hook has asked for run 1 and waits."""
    register(place)
    cli = place.start()
    window = Window(place, cli)
    window.claim()
    cli.wait_for("VS Code is starting")
    window.start_host()
    until("the host", lambda: os.path.exists(os.path.join(window.directory, "adapters", "1.started.json")))
    time.sleep(0.3)  # atc has seen the adapter.
    cli.signal(signal.SIGSTOP)
    window.request("initialize", {"adapterID": "atc", "linesStartAt1": True, "columnsStartAt1": True})
    window.send("launch", window.configuration())
    request = os.path.join(window.directory, "gen", "1.request.json")
    until("the request of the hook", lambda: os.path.exists(request))
    return cli, window


def expect_never_started(place, cli, window, message):
    expect(cli.finish() == 1 and message in cli.stderr(), "message", message, cli.stderr())
    expect("started (process" not in cli.stderr() and cli.stdout() == "", "the program ran", cli.stdout())
    place.expect_nothing_left()


def before_the_launch(place, problem="A", atc=None, **environment):
    """The adapter waits for the launch request. `atc`: the copy that the hook starts guards with."""
    register(place)
    cli = place.start(problem)
    window = Window(place, cli)
    window.claim()
    window.start_host(atc, **environment)
    until("the hook", lambda: os.path.exists(os.path.join(window.directory, "adapters", "1.hook.py")))
    window.request("initialize", {"adapterID": "atc", "linesStartAt1": True, "columnsStartAt1": True})
    return cli, window


@check
def a_guard_that_does_not_start(place):
    """At once, and after both streams are connected. Nothing is allowed to run."""
    for script in ("#!/bin/sh\nexit 1\n", "#!/bin/sh\nsleep 0.7\nexit 1\n"):
        copy = os.path.join(place.root, "atc-copy")
        shutil.copy2(place.atc, copy)
        cli, window = before_the_launch(place, atc=copy)
        place.write(copy + ".new", script)
        os.chmod(copy + ".new", 0o700)
        os.replace(copy + ".new", copy)
        window.send("launch", window.configuration())
        expect_never_started(place, cli, window, "could not be started: the process guard did not start")
        expect("exited with code" not in cli.stderr(), "an exit code of a program that never ran", cli.stderr())


@check
@signals_a_descendant
def an_adapter_that_ends_before_it_starts_anything(place):
    cli, window = before_the_launch(place)
    macproc.signal_exact(place.watcher.key("lldb-dap$"), signal.SIGKILL)
    expect_never_started(place, cli, window, "the debug adapter failed: it ended unexpectedly (signal 9)")


@check
def reasons_of_the_host_and_the_editor_are_shown(place):
    """What only the editor's environment lacks, and a start that the editor refuses."""
    register(place)
    for number in range(3):  # The notices of the editor and the result of the host race.
        cli = place.start()
        window = Window(place, cli, instance="check-%d" % number)
        window.claim()
        window.start_host(DEVELOPER_DIR="/nonexistent")
        expect_never_started(place, cli, window, "the debug adapter was not started: `lldb-dap` was not found")
    cli = place.start()
    window = Window(place, cli, instance="check-3")
    window.claim()
    window.notice("startFailed", message="a task failed")
    expect_never_started(place, cli, window, "the debug adapter was not started: a task failed")


@check
def a_source_that_is_saved_after_the_build(place):
    """The extension asks `atc debugger check` before it claims, and the host looks again."""
    register(place)
    source = os.path.join(place.contest, "A.cpp")
    with open(source, encoding="utf-8") as file:
        text = file.read()
    cli = place.start()
    window = Window(place, cli)
    expect(window.check()["status"] == "ready", "not ready", window.check())
    place.write(source, "\n" + text)
    answer = window.check()
    expect(answer["status"] == "rejected" and "A.cpp was changed after it was built" in answer["message"], "check", answer)
    place.write(source, text)
    expect(window.check()["status"] == "ready", "the same content", window.check())
    window.claim()
    place.write(source, "\n" + text)
    window.start_host()
    expect_never_started(place, cli, window, "A.cpp was changed after it was built")


@check
def a_forced_end_at_every_step_of_a_launch(place):
    """The end is asked for while the hook is right before each of its steps."""
    steps = {
        "request": "    session.request_generation()\n",
        "create": "                create(lldb, debugger, grant)\n",
        "identify": "            identity = process_identity(pid)\n",
        "record": '            session.publish("launched", process=identity)\n',
        "guard": "        start_guard(session, identity)\n",
        "go": '        go = session.answer("go", GO_SECONDS)\n',
    }
    for name, line in steps.items():
        cli, window = before_the_launch(place, "B")
        reached = os.path.join(place.root, name)
        hook = os.path.join(window.directory, "adapters", "1.hook.py")
        with open(hook, encoding="utf-8") as file:
            text = file.read()
        expect(text.count(line) == 1, "the hook has changed", line)
        indent = line[:len(line) - len(line.lstrip())]
        os.unlink(hook)
        place.write(hook, text.replace(line, "%sopen(%r, 'w').close(); time.sleep(0.6)\n%s" % (indent, reached, line)))
        window.send("launch", window.configuration())
        until("the step " + name, lambda: os.path.exists(reached))
        cli.signal(signal.SIGTERM)
        if name in ("identify", "record"):
            # The program is not ended before the hook has recorded which process it is.
            record = os.path.join(window.directory, "gen", "1.launched.json")
            until("the record of the program", lambda: os.path.exists(record), 5, 0.002)
        expect(cli.finish() == 0, "not reclaimed", name, cli.stderr())
        expect("ended from atc" in cli.stderr() and "could not" not in cli.stderr(), "result", name, cli.stderr())
        expect("[1:out]" not in cli.stdout(), "the program ran", name, cli.stdout())
        expect_reclaimed(place, cli)


def slowed_creation(place, seconds):
    """The launch hook takes `seconds` to create the program, as LLDB does while macOS asks for a
    password. Returns once the creation has begun."""
    cli, window = before_the_launch(place)
    reached = os.path.join(place.root, "creating")
    hook = os.path.join(window.directory, "adapters", "1.hook.py")
    line = "                create(lldb, debugger, grant)\n"
    with open(hook, encoding="utf-8") as file:
        text = file.read()
    expect(text.count(line) == 1, "the hook has changed", line)
    indent = line[:len(line) - len(line.lstrip())]
    os.unlink(hook)
    place.write(hook, text.replace(line, "%sopen(%r, 'w').close(); time.sleep(%d)\n%s" % (indent, reached, seconds, line)))
    window.send("launch", window.configuration())
    until("the creation", lambda: os.path.exists(reached))
    return cli, window


def like_vs_code(window):
    """VS Code gives up on an adapter that does not answer `disconnect` after about 2 seconds and
    sends it SIGTERM (DBG1_MACOS_RESULTS.md chapters 4 and 8)."""
    time.sleep(2)
    window.adapter.send_signal(signal.SIGTERM)


def expect_a_new_session(place):
    """The next start is not refused."""
    cli = place.start()
    Window(place, cli)
    cli.signal()
    cli.finish()
    place.expect_nothing_left()


def expect_refused_until_a_restart(place):
    cli = place.start()
    expect(cli.finish() == 1 and "not confirmed to have ended" in cli.stderr(), "message", cli.stderr())


@check
def an_end_during_a_slow_creation_waits_for_it(place):
    """R3-1: the program is created 8 seconds after Ctrl+C, later than the 3 seconds the host waited
    before, but within the time for the launch. The host waits for it, it never runs, and nothing
    is left."""
    cli, window = slowed_creation(place, 8)
    started = time.monotonic()
    cli.signal()
    like_vs_code(window)
    expect(cli.finish(40) == 0, "exit code", cli.stderr())
    expect(time.monotonic() - started > 7, "it did not wait for the creation")
    expect("ended from atc" in cli.stderr(), "reason", cli.stderr())
    expect("started (process" not in cli.stderr() and "[1:out]" not in cli.stdout(), "the program ran", cli.stdout())
    expect_reclaimed(place, cli)
    expect_a_new_session(place)


@check
def the_editor_ends_the_adapter_during_a_slow_creation(place):
    """R3-1: VS Code's Stop alone, while the program is created. The program never runs, and the
    session ended in the editor: a Stop is no failure to start (I-3 of DBG2_1_REVIEW_R1.md)."""
    cli, window = slowed_creation(place, 8)
    window.disconnect()
    like_vs_code(window)
    expect(cli.finish(40) == 0, "exit code", cli.stderr())
    expect("started (process" not in cli.stderr() and "[1:out]" not in cli.stdout(), "the program ran", cli.stdout())
    expect("ended in the editor" in cli.stderr() and "could not start" not in cli.stderr(), "reason", cli.stderr())
    expect_reclaimed(place, cli)
    expect_a_new_session(place)


@check
def an_end_before_the_creation_creates_nothing(place):
    """I-2 of DBG2_1_REVIEW_R1.md: the host asks to end while the hook is about to create the
    program. The hook does not create it, and says so, so the host does not wait for it."""
    cli, window = before_the_launch(place)
    hook = os.path.join(window.directory, "adapters", "1.hook.py")
    with open(hook, encoding="utf-8") as file:
        text = file.read()
    reached = os.path.join(place.root, "checking")
    created = os.path.join(place.root, "created")
    before = '        check_file(grant["stdin"], stat.S_ISREG, "the input")\n'
    creation = "                create(lldb, debugger, grant)\n"
    expect(text.count(before) == 1 and text.count(creation) == 1, "the hook has changed")
    text = text.replace(before, "        open(%r, 'w').close(); time.sleep(3)\n%s" % (reached, before))
    text = text.replace(creation, "                open(%r, 'w').close()\n%s" % (created, creation))
    os.unlink(hook)
    place.write(hook, text)
    window.send("launch", window.configuration())
    until("the hook", lambda: os.path.exists(reached))
    started = time.monotonic()
    cli.signal(signal.SIGTERM)
    expect(cli.finish(20) == 0, "exit code", cli.stderr())
    expect(not os.path.exists(created), "the program was created")
    expect(time.monotonic() - started < 8, "the host waited for the launch")
    expect("ended from atc" in cli.stderr(), "reason", cli.stderr())
    expect("[1:out]" not in cli.stdout(), "the program ran", cli.stdout())
    expect_reclaimed(place, cli)


@check
def a_creation_that_does_not_end_in_time_stays_unconfirmed(place):
    """R3-1: the creation outlasts the time for the launch (60 seconds from atc's answer). Nothing
    shows then that no program runs."""
    cli, window = slowed_creation(place, 120)
    cli.signal()
    like_vs_code(window)
    expect(cli.finish(90) == 1, "exit code", cli.stderr())
    expect("not confirmed to have ended" in cli.stderr() or "while it was starting the program" in cli.stderr(),
           "result", cli.stderr())
    place.expect_nothing_left(files=False)
    expect_refused_until_a_restart(place)


@check
@signals_a_descendant
def an_adapter_that_disappears_during_a_slow_creation(place):
    """R3-1: lldb-dap is killed while the host waits for the creation. That is not waited for."""
    cli, window = slowed_creation(place, 60)
    cli.signal()
    like_vs_code(window)
    time.sleep(2)
    macproc.signal_exact(place.watcher.key("lldb-dap$"), signal.SIGKILL)
    expect(cli.finish(40) == 1, "exit code", cli.stderr())
    expect("while it was starting the program" in cli.stderr(), "result", cli.stderr())
    place.expect_nothing_left(files=False)
    expect_refused_until_a_restart(place)


@check
def a_busy_state_directory(place):
    """Another process holds the lock of the state directory. Ctrl+C works meanwhile."""
    register(place)
    lock = os.open(os.path.join(place.state, "store.lock"), os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(lock, fcntl.LOCK_EX)
    cli = place.start()
    time.sleep(1)
    expect(cli.process.poll() is None, "atc did not wait", cli.stderr())
    cli.signal()
    expect(cli.finish(2) == 1 and "cancelled" in cli.stderr(), "message", cli.stderr())
    cli = place.start()
    expect(cli.finish(10) == 1 and "the debugger is busy" in cli.stderr(), "message", cli.stderr())
    os.close(lock)
    place.expect_nothing_left()


@check
@signals_a_descendant
def a_stream_that_is_replaced_by_a_file(place):
    """LLDB would write to the file, or create it. The hook refuses before it starts."""
    cli, window = paused_at_the_request(place)
    adapter = place.watcher.key("lldb-dap$")
    macproc.signal_exact(adapter, signal.SIGSTOP)
    cli.signal(signal.SIGCONT)
    until("the answer", lambda: os.path.exists(os.path.join(window.directory, "gen", "1.ready.json")))
    stream = os.path.join(window.directory, "io", "1.err")
    expect(stat.S_ISFIFO(os.lstat(stream).st_mode), "not a FIFO")
    os.unlink(stream)
    os.close(os.open(stream, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600))
    macproc.signal_exact(adapter, signal.SIGCONT)
    expect_never_started(place, cli, window, "the error stream was replaced")


@check
def atc_hangs_while_the_program_starts(place):
    """The hook gives up after 10 seconds, and nothing has run."""
    cli, window = paused_at_the_request(place)
    failed = os.path.join(window.directory, "gen", "1.failed.json")
    until("the hook to give up", lambda: os.path.exists(failed), 20)
    expect(json.load(open(failed))["launched"] is False, "a program was created")
    cli.signal(signal.SIGCONT)
    expect_never_started(place, cli, window, "could not be started")


@check
def an_old_success_is_not_used(place):
    """Files of an earlier start with the same numbers make the start fail, not succeed."""
    register(place)
    cli = place.start()
    window = Window(place, cli)
    old = "0" * 32
    process = {"pid": os.getpid(), "startSeconds": 1, "startMicroseconds": 1}
    publish(os.path.join(window.directory, "gen", "1.launched.json"), {"nonce": old, "process": process})
    publish(os.path.join(window.directory, "gen", "1.go.json"), {"nonce": old, "proceed": True, "message": ""})
    window.claim()
    window.start_host()
    window.request("initialize", {"adapterID": "atc", "linesStartAt1": True, "columnsStartAt1": True})
    window.send("launch", window.configuration())
    expect_never_started(place, cli, window, "could not be started")


@check
def an_interrupt_during_a_restart(place):
    """Run 2 was requested but not answered when atc is told to end."""
    cli, window, source, thread = stopped_at(place)
    cli.signal(signal.SIGSTOP)
    window.restart(wait=False)
    until("the request", lambda: os.path.exists(os.path.join(window.directory, "gen", "2.request.json")))
    cli.signal(signal.SIGINT)
    cli.signal(signal.SIGCONT)
    expect(cli.finish() == 0, "failed", cli.stderr())
    place.expect_nothing_left()
    expect("[2:out]" not in cli.stdout() and "sum=" not in cli.stdout(), "a run went on", cli.stdout())


@check
def a_build_without_debug_information(place):
    """`-s` is left out of the debug build; a response file that hides it is found."""
    place.configure(flags=["-std=c++17", "-O2", "-s"])
    cli, window, source, thread = stopped_at(place)
    expect("left out of the debug build because they prevent breakpoints: -s" in cli.stderr(), "note", cli.stderr())
    resume(window, source, thread)
    expect_success(place, cli)
    place.write(os.path.join(place.contest, "flags.txt"), "-Wl,-S\n")
    place.configure(flags=["-std=c++17", "@flags.txt"])
    refused(place, "debug information")


# ---------------------------------------------------------------- R3-1 with macOS's dialog, by hand
#
# DBG3_DESIGN.md 7.2. Developer mode is disabled, so LLDB's creation of the program waits for the
# password, as the person answers or cancels it when asked. The session files are watched from
# outside, and everything that was seen is kept for `--report`.

def at_the_dialog(place, name):
    """A session whose launch hook has asked LLDB to create the program B, while macOS asks."""
    expect(not developer_mode(), "Developer mode is enabled, so macOS shows no dialog: %s needs it disabled "
           "(DBG3_DESIGN.md 7.2)" % name)
    observer = SessionObserver(place.state)
    place.closers.append(observer.close)
    # Kept until the check has seen the end confirmed: a session whose end is not confirmed is only
    # removed after the system restarts (INVARIANTS.md 12).
    place.keep = True
    cli, window = before_the_launch(place, "B")
    began = time.monotonic()
    window.send("launch", window.configuration())
    until("atc's answer to the launch", lambda: os.path.exists(os.path.join(window.directory, "gen", "1.ready.json"))
          or cli.process.poll() is not None, 60)
    expect(cli.process.poll() is None, "atc ended", cli.stderr())
    answer, _ = ask("macOS asks for a password to let the debugger take control. Do not answer it yet. Is the "
                    "dialog shown?")
    expect(answer != "no", "no dialog: stopped here (DBG3_DESIGN.md 7.1)")
    return cli, window, observer, began


WAITED = "the debugger was still starting the program"


def observed(place, name, cli, observer, began, **details):
    # atc says that it waits for the creation only when it ends while the time for the launch is
    # not over (`late_host_limit` in owner.rs), so this is recorded, not required.
    result = {"check": name, **observation(observer, place, cli, began), "said that it waits": WAITED in cli.stderr(),
              **details}
    OBSERVED.append(result)
    print(json.dumps({key: result[key] for key in ("check", "code", "seconds", "stop", "running", "zombies")},
                     ensure_ascii=False), flush=True)
    return result


def expect_not_run(cli):
    expect("started (process" not in cli.stderr() and "[1:out]" not in cli.stdout(), "the program ran", cli.stderr())


def end_from_atc(cli, window):
    """Ctrl+C, and VS Code's end of an adapter host that does not answer `disconnect`."""
    cli.signal()
    threading.Thread(target=like_vs_code, args=(window,), daemon=True).start()


def unconfirmed(place, name, cli, observer, began):
    """The creation did not end in time: atc says so, and refuses the next start until a restart."""
    expect(cli.finish(150) == 1, "exit code", cli.stderr())
    expect("did not create the program in time" in cli.stderr() or "while it was starting the program"
           in cli.stderr(), "result", cli.stderr())
    shown, _ = ask("Is macOS's dialog still shown? Answer \"no\" if it is not. If it is, do not answer it yet.")
    result = observed(place, name, cli, observer, began, dialogAfterwards=shown != "no")
    expect_refused_until_a_restart(place)
    if shown != "no":
        ask("Cancel the dialog now (an answer would keep the password for a while).")
        time.sleep(2)
        OBSERVED.append({"check": name + " after the dialog", "running": sorted(place.watcher.alive().values()),
                         "zombies": sorted(place.watcher.zombies().values())})
    if result["running"]:
        print("warning: processes of the run still run after atc said it could not confirm the end: %s"
              % result["running"], flush=True)


@by_hand
def r_b_the_dialog_is_cancelled(place):
    """R-B: the password is not given. The start fails, and nothing is left."""
    cli, window, observer, began = at_the_dialog(place, "R-B")
    ask("Cancel the dialog now.")
    expect(cli.finish(90) == 1, "exit code", cli.stderr())
    result = observed(place, "R-B", cli, observer, began)
    expect(not result["programs"], "a program of the session is left", result["programs"])
    expect("could not be started" in cli.stderr(), "result", cli.stderr())
    expect_not_run(cli)
    expect_reclaimed(place, cli)
    expect_a_new_session(place)
    place.keep = False


@by_hand
def r_e_an_end_then_the_dialog_is_cancelled(place):
    """R-E: Ctrl+C while macOS asks, then Cancel. atc waits for the creation and ends."""
    cli, window, observer, began = at_the_dialog(place, "R-E")
    end_from_atc(cli, window)
    ask("Cancel the dialog now.")
    expect(cli.finish(90) == 0, "exit code", cli.stderr())
    result = observed(place, "R-E", cli, observer, began)
    expect(not result["programs"], "a program of the session is left", result["programs"])
    expect("ended from atc" in cli.stderr(), "result", cli.stderr())
    expect_not_run(cli)
    expect_reclaimed(place, cli)
    expect_a_new_session(place)
    place.keep = False


@by_hand
def r_c_the_dialog_is_not_answered(place):
    """R-C: nobody answers, and atc does not end it. The time for the launch ends; the end of the
    session cannot be confirmed, and its files stay until the system restarts."""
    cli, window, observer, began = at_the_dialog(place, "R-C")
    print("Do not answer the dialog. atc gives up about 60 seconds after its answer to the launch.", flush=True)
    unconfirmed(place, "R-C", cli, observer, began)


@by_hand
def r_f_an_end_and_the_dialog_is_not_answered(place):
    """R-F: Ctrl+C while macOS asks, and nobody answers."""
    cli, window, observer, began = at_the_dialog(place, "R-F")
    end_from_atc(cli, window)
    print("Do not answer the dialog. atc waits until the time for the launch has ended.", flush=True)
    unconfirmed(place, "R-F", cli, observer, began)


@by_hand
def r_d_an_end_then_the_password(place):
    """R-D: Ctrl+C while macOS asks, then the password in time. LLDB ends the program as soon as it
    is created: no go lets it run."""
    cli, window, observer, began = at_the_dialog(place, "R-D")
    end_from_atc(cli, window)
    ask("Answer the dialog with your password now.")
    expect(cli.finish(90) == 0, "exit code", cli.stderr())
    result = observed(place, "R-D", cli, observer, began)
    expect("ended from atc" in cli.stderr(), "result", cli.stderr())
    expect_not_run(cli)
    expect(result["stop"] is None or result["stop"][0] != "go first" and result["stop"][0] != "violation",
           "the program was let run", result["stop"])
    expect_reclaimed(place, cli)
    expect_a_new_session(place)
    place.keep = False


@by_hand
def r_j_atc_is_left_then_the_password(place):
    """R-J: a third Ctrl+C ends atc at once, and the password comes later. The adapter host records
    its result, and the next start reads it and is not refused.

    Hazard (F-1 of DBG3_DESIGN.md 12.6): if LLDB starts the program only after atc has ended, its
    posix_spawn waits in the kernel for a reader of the program's output pipes, which nobody opens.
    `ps` and the adapter host's kill then wait as well, for every user of the Mac, until lldb-dap is
    killed. The check asks before it begins."""
    answer, _ = ask("R-J can leave `ps` and the adapter host hanging until lldb-dap is killed (F-1 of "
                    "DBG3_DESIGN.md 12.6), and this run may not kill it (README.md): you would have to. Run it?")
    expect(answer != "no", "not run")
    cli, window, observer, began = at_the_dialog(place, "R-J")
    end_from_atc(cli, window)
    for _ in range(2):
        time.sleep(0.5)
        cli.signal()
    expect(cli.finish(20) == 130, "exit code", cli.stderr())
    ask("Answer the dialog with your password now.")
    until("the debugger to end", lambda: not place.watcher.alive("lldb-dap$|debugserver|program/main"), 90)
    observed(place, "R-J", cli, observer, began)
    expect_a_new_session(place)
    place.keep = False


# ----------------------------------------------------------------

def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--atc", default=os.path.join(REPOSITORY, "target", "debug", "atc"))
    parser.add_argument("--list", action="store_true")
    parser.add_argument("--all", action="store_true", help="also run the checks that each leave a zombie until macOS restarts")
    parser.add_argument("--report", help="a file for what the checks by hand observed, as JSON")
    parser.add_argument("names", nargs="*", metavar="NAME")
    arguments = parser.parse_args()
    if arguments.list:
        print("\n".join(name + ("  (leaves a zombie)" if name in LEAVE_A_ZOMBIE else "")
                        + ("  (refused: it signals a process that is not proven to be of the run)" if name in REFUSED else "")
                        for name in CHECKS))
        print("\n".join(name + "  (by hand, with macOS's dialog; only when named)" for name in BY_HAND))
        return 0
    names = arguments.names or [name for name in CHECKS if (arguments.all or name not in LEAVE_A_ZOMBIE)
                                and name not in REFUSED]
    if sys.platform != "darwin" or not shutil.which("node"):
        print("these checks need macOS and Node.js")
        return 2
    failures = []
    passed = zombies = 0
    for number, name in enumerate(names, 1):
        if name in REFUSED:
            failures.append(name)
            print("%-60s         REFUSED: it signals a process that is not proven to be of the run" % name, flush=True)
            continue
        place = Place(arguments.atc)
        started = time.monotonic()
        result, good = "interrupted", False
        try:
            {**CHECKS, **BY_HAND}[name](place)
            result, good = "ok", True
        except (CheckError, OSError, ValueError, KeyError, EOFError, subprocess.SubprocessError) as error:
            failures.append(name)
            result = "FAILED: " + "".join(traceback.format_exception(error, limit=-4))
        except NotOwned as error:
            # Nothing was done. What the run takes for its own is not: a person has to look at it.
            place.hold(REFUSAL)
            failures.append(name)
            result = "FAILED: " + "".join(traceback.format_exception(error, limit=-4))
        finally:
            place.close()
            zombies += len(place.watcher.zombies())
        if place.unended:
            result = "FAILED: %s; the check itself: %s" % (place.unended, result)
        print("%-60s %5.1fs  %s" % (name, time.monotonic() - started, result), flush=True)
        if arguments.report and OBSERVED:
            with open(arguments.report, "w", encoding="utf-8") as file:
                json.dump(OBSERVED, file, indent=1, ensure_ascii=False)
        if place.unended:
            # Processes of this check may still run, and more of them would only be harder to tell apart.
            failures += [name] if name not in failures else []
            if names[number:]:
                print("stopped here, not run: " + ", ".join(names[number:]))
            break
        passed += good
    print("%d of %d checks passed; %d zombie(s) of these checks stay until macOS restarts" % (passed, len(names), zombies))
    skipped = [] if arguments.names else [name for name in CHECKS if name not in names and name not in REFUSED]
    if not arguments.names:
        print("not run (refused, they signal processes that are not proven to be of the run): " + ", ".join(REFUSED))
    if skipped:
        print("not run (use --all): " + ", ".join(skipped))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
