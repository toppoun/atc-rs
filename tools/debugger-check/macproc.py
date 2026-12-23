"""Processes on macOS for the debugger checks: the process table, and signals by number.

This is the only place that signals a process by its number. macOS has no job that a process is born
into, so only one thing proves that a process is of this run: it is a child that the run started with
`Popen` and has not waited for (`hold`). Until then the system gives its number to no other process,
and `waitpid` says whether it is such a child. Everything else is refused (`ownership.judge_child`,
NotOwned), also what these children started: the debugger, its server, the guards, and the program.
The parent of a process, its start time, and a file that names it are no proof, whatever `Watcher`
says. How they could be proven is open (DBG3_C_PROCESS_SAFETY_DESIGN.md 6.3).

Nothing is signalled when this module is imported.
"""
import os
import signal
import subprocess

import ownership
from ownership import NotOwned

# The children of this run, by number: `subprocess.Popen` objects.
_held = {}


def table():
    """{(pid, start time): (parent, command, whether it has ended)} of the process table."""
    return parsed(subprocess.run(["/bin/ps", "-axww", "-o", "pid=,ppid=,stat=,lstart=,command="],
                                 capture_output=True, text=True, errors="replace", env={"LC_ALL": "C"}).stdout)


def parsed(output):
    found = {}
    for line in output.splitlines():
        fields = line.split(None, 8)
        if len(fields) == 9:
            found[int(fields[0]), " ".join(fields[3:8])] = (int(fields[1]), fields[8], fields[2].startswith("Z"))
    return found


def hold(process):
    """Keeps a child (`subprocess.Popen`) that this run has just started, as the proof that it is one."""
    _held[process.pid] = process


def continue_held():
    """Continues the children of this run that a check halted, so that they can end in order and end
    what they started, which the run itself may not. Nothing happens to one that is not halted."""
    for process in list(_held.values()):
        process.send_signal(signal.SIGCONT)


def signal_all(keys, number):
    """Signals every process of `keys` (number, start time), or none: NotOwned is raised before the
    first signal when one of them is not proven to be a child of this run. One that has ended is left
    out. Returns those that could not be signalled."""
    keys = list(dict.fromkeys(keys))
    if not keys:
        return []
    # Not waited for before the table is read, so that until then the number was the child's.
    children = {key: _held[key[0]] for key in keys if key[0] in _held and _held[key[0]].returncode is None}
    found = table()
    run = next((key for key in found if key[0] == os.getpid()), None)
    owned, refusals = [], []
    for key in keys:
        held = children[key].poll() is None if key in children else None
        verdict, reason = ownership.judge_child(key, run, found, held)
        if verdict == ownership.OWNED:
            owned.append(key)
        elif verdict == ownership.REFUSED:
            refusals.append((key, reason))
    if refusals:
        raise NotOwned("signal %d" % number, refusals)
    failed = []
    for key in owned:
        try:
            # Through the child itself, which asks the system once more whether it has ended: its
            # number cannot be another process's between the proof and the signal.
            children[key].send_signal(number)
        except OSError:
            failed.append(key)
    return failed


def signal_exact(key, number):
    """Signals the process `key` of this run. False when it has ended or could not be signalled,
    NotOwned when it is not proven to be of this run."""
    failed = signal_all([key], number)
    child = _held.get(key[0])
    return not failed and child is not None and child.returncode is None
