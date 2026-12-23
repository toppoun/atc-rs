"""Which processes the debugger checks may end, pause, continue, signal, or look into: the decision
alone, from facts that the caller gathered. Nothing here reads or touches a process, so every rule can
be checked with made-up facts (`safety_check.py`).

Only the system's own word proves that a process is of the run:

- Windows: it is a member of the job that this run made (`winproc.join_job`). Members are born into
  it, and none can leave or be added by mistake.
- macOS: it is a child that this run started and still holds, so that it was not waited for yet. The
  system keeps its number for as long.

A number, a start time, a name, a command line, a file that names it, a parent, and what `Watcher`
remembers choose a process, or narrow the choice. None of them proves anything. Whatever cannot be
proven is refused (DBG3_C_PROCESS_SAFETY_DESIGN.md 6).
"""
import time

OWNED, GONE, REFUSED = "owned", "gone", "refused"
# OpenProcess: no process has that number.
NO_SUCH_PROCESS = 87


class NotOwned(Exception):
    """An operation was refused, and nothing was done, because a process is not proven to be of this
    run. Neither a CheckError nor an OSError, so that nothing that expects one of them hides it.
    `refusals`: [((number, start time), reason)]. Command lines are never told: the process may be the
    user's."""

    def __init__(self, what, refusals):
        self.refusals = list(refusals)
        told = "; ".join("process %s: %s" % (key[0], reason) for key, reason in self.refusals[:5])
        more = " (and %d more)" % (len(self.refusals) - 5) if len(self.refusals) > 5 else ""
        super().__init__("%s was refused, and nothing was done: %s%s" % (what, told, more))


def moment(start):
    """A start time as something that can be compared: the number that Windows gives (FILETIME), or
    what `ps -o lstart` prints (whole seconds, local time). None for anything else."""
    if type(start) is int and start > 0:
        return (start,)
    if type(start) is str:
        try:
            return tuple(time.strptime(start, "%a %b %d %H:%M:%S %Y")[:6])
        except ValueError:
            return None
    return None


def refused_key(key, run):
    """Why the process `key` (number, start time) may not be touched whatever the system says of it,
    or None. `run`: the same of this run itself, or None when it is not known."""
    pid, start = key
    # To os.kill, 0 is the caller's group, -1 everything that the user may signal, and other negative
    # numbers a group. 1 is launchd.
    if type(pid) is not int or pid <= 1:
        return "that is not the number of a process that a run can have started"
    if run is None or moment(run[1]) is None:
        return "it is not known when this run itself started"
    if pid == run[0]:
        return "it is this run itself"
    if moment(start) is None or type(start) is not type(run[1]):
        return "its start time is not known"
    if moment(start) < moment(run[1]):
        return "it started before this run"
    return None


def refused_before_opening(key, run, job):
    """Windows: why the process is not even opened, or None. `job`: whether this run has a job that it
    made itself."""
    return refused_key(key, run) or (
        None if job is True else "this run has no job of its own, so nothing proves that the process is of the run")


def judge_windows(key, run, job, error=None, start=None, ended=None, member=None):
    """(OWNED | GONE | REFUSED, why it is refused) for a process that was opened, or not (`error`, the
    system's error code). `start`, `ended`, and `member` (of the job of this run) are what the system
    says through the open handle, None for what it did not say."""
    reason = refused_before_opening(key, run, job)
    if reason:
        return REFUSED, reason
    if error is not None:
        if error == NO_SUCH_PROCESS:
            return GONE, None
        return REFUSED, "it could not be opened (error %s)" % error
    if type(start) is not int:
        return REFUSED, "its start time could not be read"
    if start > key[1]:
        return GONE, None  # The number was given to a later process, which is not touched.
    if start < key[1]:
        return REFUSED, "the process with that number is older than the one that was seen"
    if ended is True:
        return GONE, None
    if ended is not False:
        return REFUSED, "it could not be told whether it still runs"
    if member is not True:
        return REFUSED, ("it is not in the job of this run" if member is False
                         else "it could not be told whether it is in the job of this run")
    return OWNED, None


def ancestors(table, pid):
    """The numbers of the parent of `pid`, its parent, and so on, as far as `table` shows them."""
    parents = {number: parent for (number, _), (parent, _, _) in table.items()}
    found = set()
    while pid in parents and parents[pid] not in found:
        pid = parents[pid]
        found.add(pid)
    return found


def judge_child(key, run, table, held):
    """(OWNED | GONE | REFUSED, why it is refused) on macOS. `table`: the process table read just now
    ({(number, start time): (parent, command, whether it has ended)}); `run`: this run's own entry in
    it, or None; `held`: True for a child of this run that still runs and that it has not waited for,
    as the system says (`waitpid`), False for one that was so when the table was read and has ended
    since, None for any other process."""
    reason = refused_key(key, run)
    if reason:
        return REFUSED, reason
    pid, start = key
    if pid in ancestors(table, run[0]):
        return REFUSED, "this run descends from it"
    if key not in table:
        others = [moment(other) for number, other in table if number == pid]
        if held is True:
            return REFUSED, "the process table does not show it as the child that this run holds"
        if any(other is None or other < moment(start) for other in others):
            return REFUSED, "the process with that number is older than the one that was seen"
        return GONE, None  # Nothing has the number, or a later process, which is not touched.
    parent, _, ended = table[key]
    if ended or held is False:
        return GONE, None
    if held is not True:
        return REFUSED, "it is not a child that this run started and still holds, and macOS proves nothing else"
    if parent != run[0]:
        return REFUSED, "its parent is not this run"
    return OWNED, None
