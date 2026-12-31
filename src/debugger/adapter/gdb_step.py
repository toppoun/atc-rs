"""F10 on a loop that is written on one line, in GDB on Windows.

GDB stops the program at every instruction until it leaves the line, so F10 takes as long as the loop
has rounds: `for (...) cin >> a[i];` with 1,000 of them took 2 seconds. For such a line, and for no
other, this looks up in the code of the program where the line is left, puts a breakpoint there that
nobody sees (a *mark*), and lets the program run to it. DBG1_WINDOWS_SPEC.md 22 says when, what it
needs of GDB, and where the program stops somewhere else than with GDB's own steps.

The launch hook starts this (`start_steps` in `gdb_launch.py`), and nothing depends on it: whatever is
missing or fails before the program runs, F10 steps as GDB does. The rules:

- Only what the program says about itself counts, never the text of the source, which may have
  changed since.
- In doubt GDB steps itself (`Unclear`).
- Once the program ran, it is not stepped again, whatever failed: it would go on twice.
- A mark stops the program only for the F10 that it was made for, in the same call of the function.
  From the end of that F10 on it stops nothing, also if GDB cannot remove it.
- The breakpoints of the user are never touched.

Everything here runs in GDB's own thread. While the program runs, GDB takes other requests of the
editor from within the F10 that it still works on.
"""
import importlib

import gdb

# How many instructions of a line are looked at. That takes about 10 ms; a usual line has some
# hundreds at most.
MOST_CODE = 2000
WATCHES = (
    gdb.BP_WATCHPOINT, gdb.BP_HARDWARE_WATCHPOINT, gdb.BP_READ_WATCHPOINT,
    gdb.BP_ACCESS_WATCHPOINT)

# What GDB had where `start` puts in the functions of this file.
own_step = own_stop_event = own_breakpoint_event = None
# Until `start` has put in all of them, each does only what GDB's own one does.
is_on = False
# The F10 whose marks are set, if any.
current = None
# The numbers of all marks that were made, and whether one is being made, which has none yet.
numbers = set()
is_making = False
# The lines (`line_of`) that another call of their function left while a mark was there. GDB steps
# there itself from then on: a recursion stops at the marks for every call.
recursive = set()
# Marks that GDB did not remove. After the first one no more are made in this GDB.
kept = []
has_kept = False


class Unclear(Exception):
    """GDB steps this line itself."""


def tell(text):
    """GDB keeps what is written while it works on a request, so this goes to the editor itself."""
    try:
        own_stop_event("output", {"category": "stderr", "output": "atc: %s\n" % text})
    except Exception:  # noqa: BLE001 - nothing depends on it
        pass


# ---------------------------------------------------------------------------------------------
# Where a line is left.


def calling(frame):
    """The frame of the function that really was called: the compiler puts small functions of the
    standard library into their caller, also without optimization."""
    while frame.type() == gdb.INLINE_FRAME:
        frame = frame.older()
    return frame


def line_of(frame):
    """A line of the program: the function, by its address, and the number."""
    return int(frame.function().value().address), gdb.find_pc_line(gdb.newest_frame().pc()).line


def place_of(address, function):
    """The file and line of `function` to which the code at `address` belongs, whether the line starts
    there, and the piece of code that GDB knows for the line. For the code of a function that the
    compiler put into this one, the line is that of the call."""
    block, inner = gdb.block_for_pc(address), None
    while block is not None and block.function != function:
        if block.function is not None:
            inner = block
        block = block.superblock
    if block is None:
        raise Unclear("the code leads out of the function")
    piece = gdb.find_pc_line(address)
    if inner is not None:
        call = inner.function  # Its line and file are those of the call.
        return (call.symtab.fullname(), call.line), inner.start == address, piece
    if piece.symtab is None or not piece.line:
        raise Unclear("the code belongs to no line")
    return (piece.symtab.fullname(), piece.line), piece.pc == address, piece


def jump_of(instruction, entry):
    """Where an instruction leads besides the one behind it, and whether it leads there always.
    `entry` is the address of the function."""
    words = instruction["asm"].partition("<")[0].split()
    for at, word in enumerate(words):  # There may be a prefix before it.
        if word.startswith("ret"):
            raise Unclear("the line ends the function")
        if not word.startswith(("j", "loop", "call")):
            continue
        target = words[at + 1] if at + 1 < len(words) else ""
        target = int(target, 16) if target.startswith("0x") else None
        if word.startswith("call"):
            if target == entry:
                raise Unclear("the line calls its own function")
            break
        if target is None:
            raise Unclear("where a jump leads is not in the code")
        return target, word.startswith("jmp")
    return None, False


def ways_out(frame):
    """The addresses at which the program leaves the line where it is, all of them. None if the line
    does not lead back to itself."""
    function, architecture = frame.function(), frame.architecture()
    entry = int(function.value().address)
    start = gdb.newest_frame().pc()
    here = place_of(start, function)[0]
    left = MOST_CODE
    # `jumps` has for each piece of the line where its jumps are and where they lead.
    outs, jumps, todo = set(), {}, [start]
    while todo:
        address = todo.pop()
        line, is_start, piece = place_of(address, function)
        if line != here:
            if not is_start:
                raise Unclear("the line leads into the middle of another one")
            outs.add(address)
            continue
        if piece.pc in jumps:
            continue
        found = jumps[piece.pc] = []
        goes_on = True
        for instruction in architecture.disassemble(piece.pc, piece.last):
            left -= 1
            if left < 0:
                raise Unclear("the line has too much code")
            target, is_always = jump_of(instruction, entry)
            goes_on = not is_always
            if target is not None:
                found.append((instruction["addr"], target))
        if goes_on:
            found.append((piece.last, piece.last + 1))
        todo += [target for _, target in found]
    return sorted(outs) if leads_back(jumps) else None


def leads_back(jumps):
    """Whether the line leads back to itself without leaving it. The head of a loop with a body of
    its own does not."""
    leads = {piece: set() for piece in jumps}
    for piece, found in jumps.items():
        for address, target in found:
            other = gdb.find_pc_line(target).pc
            if other != piece:
                if other in leads:
                    leads[piece].add(other)
            elif target <= address:
                return True
    # Each piece goes once nothing that is left leads to it. Those of a circle never do.
    into = dict.fromkeys(leads, 0)
    for others in leads.values():
        for other in others:
            into[other] += 1
    free = [piece for piece, count in into.items() if not count]
    gone = 0
    while free:
        gone += 1
        for other in leads[free.pop()]:
            into[other] -= 1
            if not into[other]:
                free.append(other)
    return gone < len(leads)


# ---------------------------------------------------------------------------------------------
# The marks.


class Mark(gdb.Breakpoint):
    """An internal breakpoint where the line of `run` is left. GDB goes on silently where `stop`
    returns False."""
    run = None

    def __init__(self, run, address):
        global is_making
        self.run = run
        is_making = True
        try:
            super().__init__("*%#x" % address, internal=True)
        finally:
            is_making = False
        run.marks.append(self)  # Whatever fails from here on, it is removed.
        numbers.add(self.number)
        self.silent = True
        self.thread = run.thread

    def stop(self):
        run = self.run
        if run is None or run is not current:
            return False
        try:
            if calling(gdb.newest_frame()) == run.frame:
                return True
            recursive.add(run.line)
            return False
        except Exception:  # noqa: BLE001 - which call it is cannot be told, and stopping is safe
            return True


class Run:
    """One F10 with its marks."""

    def __init__(self, frame):
        self.frame, self.line = frame, line_of(frame)
        self.thread = gdb.selected_thread().global_num
        self.marks = []
        self.has_begun = False  # The program ran since the marks are set.

    def end(self):
        """Before anything here can fail, the marks stop nothing any more."""
        global current, has_kept
        if current is self:
            current = None
        kept.extend([mark for mark in self.marks if not is_removed(mark)])
        self.marks = []
        if kept and not has_kept:
            has_kept = True
            tell("GDB kept a breakpoint of F10. It stops nothing, but the program may run slower. "
                 "Start debugging again.")


def is_removed(mark):
    """Removes a mark, or switches it off if GDB does not remove it."""
    try:
        if mark.is_valid():
            mark.delete()
        return True
    except Exception:  # noqa: BLE001 - it is tried again at the next stop
        try:
            mark.enabled = False
        except Exception:  # noqa: BLE001
            pass
        return False


def prepare():
    """The marks for an F10 from where the program is. Raises if GDB is to step itself, and then none
    of them is there."""
    frame = gdb.newest_frame()
    if frame.type() == gdb.INLINE_FRAME:
        raise Unclear("the program is in a function that the compiler put into the line")
    if frame.type() != gdb.NORMAL_FRAME or frame.function() is None:
        raise Unclear("the function is not known")
    if line_of(frame) in recursive:
        raise Unclear("other calls of the function leave the line too")
    outs = ways_out(frame)
    if not outs:
        raise Unclear("the line is no loop, or one without an end")
    if any(known.enabled and known.type in WATCHES for known in gdb.breakpoints()):
        raise Unclear("the user waits for a variable to change")
    if gdb.parameter("scheduler-locking") == "on":
        raise Unclear("only one thread is to run")
    run = Run(frame)
    try:
        for address in outs:
            Mark(run, address)
    except BaseException:
        run.end()
        raise
    return run


# ---------------------------------------------------------------------------------------------
# What takes the place of functions of GDB's debug adapter.


def step(command, *rest, **more):
    """`exec_and_expect_stop` of `gdb.dap.next`: goes on with a command of GDB until the next stop."""
    global current
    # During an F10, GDB answers another one itself: that the program runs.
    if not is_on or has_kept or command != "next" or current is not None:
        return own_step(command, *rest, **more)
    try:
        run = prepare()
    except Exception:  # noqa: BLE001 - whatever it is, GDB steps itself
        return own_step(command, *rest, **more)
    current, failure = run, None
    try:
        own_step("continue", *rest, **more)
    except BaseException as error:  # noqa: BLE001 - see below
        failure = error
    if current is not run:  # The program stopped or ended.
        return None
    # GDB failed, and it does not always say so (17.2). Whether the program ran, only `on_continue`
    # tells: GDB calls it right before it lets the program go.
    if not run.has_begun:
        run.end()
        if isinstance(failure, KeyboardInterrupt):
            raise failure
        return own_step(command, *rest, **more)
    if gdb.selected_thread().is_running():
        return None  # The marks are there until it stops.
    run.end()
    tell("F10 did not get to the next line%s" % (": %s" % failure if failure else ""))
    try:
        # Runs nothing, and tells the editor and atc where the program is.
        gdb.execute("stepi 0", to_string=True)
    except gdb.error as error:
        tell("GDB cannot tell where the program is (%s). Start debugging again." % error)
    return None


def tell_stop(name, body=None, *rest, **more):
    """`send_event` of `gdb.dap.events`."""
    try:
        if is_on and name == "stopped":
            body = without_marks(body)
    except Exception:  # noqa: BLE001 - the stop is told in any case
        pass
    return own_stop_event(name, body, *rest, **more)


def without_marks(body):
    """What the editor is told of a stop. GDB names all breakpoints at that place, also those that did
    not want to stop."""
    hit = body.get("hitBreakpointIds", ())
    if not numbers.intersection(hit):
        return body
    others = [number for number in hit if number not in numbers]
    body = dict(body, hitBreakpointIds=others)
    if not others:
        del body["hitBreakpointIds"]
    if current is not None and (not others or body["reason"] == "stopped"):
        body["reason"] = "step"
    return body


def tell_breakpoint(name, body=None, *rest, **more):
    """`send_event` of `gdb.dap.breakpoint`. VS Code adds each breakpoint that it hears of to those of
    the user, so it does not hear of the marks."""
    try:
        if is_on and name == "breakpoint":
            number = body["breakpoint"].get("id", 0)
            if number < 0 and (is_making or number in numbers):
                return None
    except Exception:  # noqa: BLE001 - it is no mark
        pass
    return own_breakpoint_event(name, body, *rest, **more)


def on_continue(_event):
    if current is not None:
        current.has_begun = True


def on_stop(_event):
    """The program stopped, for whatever reason, or ended."""
    if current is not None:
        current.end()
    elif kept:
        kept[:] = [mark for mark in kept if not is_removed(mark)]


PLACES = (
    ("gdb.dap.next", "exec_and_expect_stop", step),
    ("gdb.dap.events", "send_event", tell_stop),
    ("gdb.dap.breakpoint", "send_event", tell_breakpoint),
)


def start():
    """Puts in all of the functions above or none. Raises if one cannot be put in, and also if the
    others cannot be taken out again then, `is_on` stays False: they do what GDB's own ones do."""
    global is_on, own_step, own_stop_event, own_breakpoint_event
    modules = [importlib.import_module(module) for module, _, _ in PLACES]
    before = [getattr(module, name) for module, (_, name, _) in zip(modules, PLACES)]
    own_step, own_stop_event, own_breakpoint_event = before
    # GDB's debug adapter listens since it was imported, so it tells of a stop before `on_stop`.
    heard = (
        (gdb.events.cont, on_continue), (gdb.events.stop, on_stop), (gdb.events.exited, on_stop))
    try:
        for event, hear in heard:
            event.connect(hear)
        for module, (_, name, new) in zip(modules, PLACES):
            setattr(module, name, new)
        for module, (_, name, new) in zip(modules, PLACES):
            if getattr(module, name) is not new:
                raise RuntimeError("%s.%s stays as it was" % (module.__name__, name))
    except BaseException:
        for module, (_, name, _), old in zip(modules, PLACES, before):
            try:
                setattr(module, name, old)
            except BaseException:  # noqa: BLE001 - see above
                pass
        for event, hear in heard:
            try:
                event.disconnect(hear)
            except BaseException:  # noqa: BLE001 - it was not connected
                pass
        raise
    is_on = True
