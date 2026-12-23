"""Takes away everything through which the tools in this directory can start, end, pause, continue, or
signal a process, or see the processes of the system, for checks that need none of it.

`take_away()` puts a stand-in in the place of each: nothing is done, the call is kept in `calls`, and
Reached is raised. It is no CheckError, OSError, or even Exception, so that nothing that a check
expects hides it. The process table is empty, so that no number of a real process gets anywhere
either. A copy of the sources in another directory would protect only files: what it does to
processes, it does to those of the user (DBG3_C_PROCESS_INCIDENT.md).

This is no permission for a mutation test of what decides which process is ended: AGENTS.md rules
those out in the user's environment, with stand-ins too.
"""
import os
import signal
import subprocess
from unittest import mock

import common

if common.WINDOWS:
    import _winapi

    import winproc
else:
    import macproc


class Reached(BaseException):
    """Something got as far as an operation on a real process."""


calls = []


def _stand_in(name):
    def reached(*arguments, **named):
        calls.append((name, arguments))
        raise Reached(name)
    return reached


def _places():
    """(object, name) of every operation. Those that this system does not have are left out."""
    places = [(os, name) for name in ("kill", "killpg", "system", "startfile", "abort", "fork", "forkpty", "posix_spawn",
                                      "posix_spawnp", "execv", "execve", "spawnv", "spawnve")]
    places += [(signal, name) for name in ("raise_signal", "pthread_kill")]
    places += [(subprocess, "Popen")]  # `subprocess.run` uses it too.
    if common.WINDOWS:
        places += [(_winapi, name) for name in ("TerminateProcess", "CreateProcess", "OpenProcess")]
        places += [(winproc, name) for name in ("_open", "_terminate", "_suspend", "_resume", "_create_job", "_set_job",
                                                "_assign", "_in_job", "_read_memory", "_duplicate", "_snapshot")]
    return [(where, name) for where, name in places if hasattr(where, name)]


def take_away():
    """Puts the stand-ins in place. Returns what gives the real ones back, for a file that also has
    checks with real processes; a file without them never calls it."""
    patches = [mock.patch.object(where, name, _stand_in(name)) for where, name in _places()]
    patches.append(mock.patch.object(winproc if common.WINDOWS else macproc, "table", dict))
    for patch in patches:
        patch.start()

    def give_back():
        for patch in reversed(patches):
            patch.stop()
    return give_back
