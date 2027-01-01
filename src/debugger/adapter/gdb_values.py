"""The variables of the program, read at every stop for the screen of atc.

The launch hook starts this in GDB as the last thing before its mark (`start_values` in
`gdb_launch.py`). The check of the program and its end never depend on it: whatever fails here ends
at most the variables on the screen, and the program is debugged as without them.

atc makes two pipes for each run (`values_pipe.rs`). Through `view` it says which part of each array
it wants, and through `values` it hears of every stop and, as long as something is visible, of the
variables with these parts. One line of JSON is one message; `values.rs` has the form of both.

- What is here is about GDB: its types, its memory, which variables there are, the stops, and the
  pipes. How the types lie in the memory and what atc is told of them is in `values_core.py`, which
  the hook gives this one as `core`, and which says what it needs of `Layer` and `Kind`.
- The values are read by GDB's own thread only, from the memory of the program. No printer and no
  function of the program is called, so nothing of the program runs for it.
- Every reading has a limit for its time and for what it takes, so that a step and a Stop never wait
  for a large array. What does not fit is told apart from what cannot be read, and atc says what is
  read first.
- To go through the nodes of a large container can take longer than that. What is missing then comes
  in pieces (`Channel.piece`), each of which GDB does like any other thing that it has to do. **What
  was found out for that counts as long as nothing changes the memory**: every event that can do so
  drops it (`Channel.forget`).
- Each pipe has a thread of its own, which waits while atc does not read or write. GDB never does.
- Every reading gives an answer, also if it fails, with the number of the stop and of the view that
  it is for, so that atc never takes an old one for a new one. A piece only gives one if something
  new is there.
"""
import bisect
import collections
import os
import threading
import time

import gdb

# How long one reading may take. What is not read by then did not fit.
READ_SECONDS = 0.020
# How long the search for `main` may take. `MAX_DEPTH` ends it first unless the PC is very busy: a
# limit by time alone makes `main` come and go at the same depth.
WALK_SECONDS = 0.015
# How many calls lie between the stop and `main`, at most, for `main` to be found.
MAX_DEPTH = 128
# How long GDB goes from node to node at once, and how long it is left alone between two pieces.
PIECE_SECONDS = 0.004
GAP_SECONDS = 0.001
# atc gives up on what is missing if it hears nothing for 10 s. So often it is told that GDB is busy.
SIGN_SECONDS = 1.0

# ---------------------------------------------------------------------------------------------
# Types.

REFERENCES = (gdb.TYPE_CODE_REF, gdb.TYPE_CODE_RVALUE_REF)
SORTS = {
    gdb.TYPE_CODE_BOOL: "bool", gdb.TYPE_CODE_INT: "int", gdb.TYPE_CODE_FLT: "float",
    gdb.TYPE_CODE_STRUCT: "class", gdb.TYPE_CODE_ARRAY: "array", gdb.TYPE_CODE_PTR: "pointer",
}


class Kind:
    """A type of GDB in the form that `core` needs, which asks only for what it needs. GDB makes the
    list of the members anew whenever it is asked, so that is kept."""
    __slots__ = ("type", "sort", "listed", "made_from")

    def __init__(self, given):
        self.type = given.unqualified().strip_typedefs()
        self.sort = sort_of(self.type)
        self.listed = self.made_from = None

    def __eq__(self, other):
        """GDB compares the names, the places, and the types of all members, and so on in these."""
        return self.type == other.type

    @property
    def name(self):
        return self.type.name or ""

    @property
    def key(self):
        """Two lambdas of a function are called the same, and so are two classes in it. All of them
        have the parameters of the function in their names. To remember one would not help."""
        name = self.type.name or str(self.type)
        return None if ")" in name else name

    @property
    def size(self):
        return self.type.sizeof

    @property
    def align(self):
        return self.type.alignof

    @property
    def is_signed(self):
        return self.type.is_signed

    def argument(self, at):
        return Kind(self.type.template_argument(at))

    def number(self, at):
        return int(self.type.template_argument(at))

    def element(self):
        return Kind(self.type.target())

    def count(self):
        first, last = self.type.range()
        return last - first + 1

    def fields(self):
        if self.listed is None:
            self.listed = self.type.fields()
        return self.listed

    def member(self, name):
        for field in self.fields():
            if field.name == name and not field.is_base_class:
                place = place_of(field)
                return None if place is None or field.bitsize else (place, Kind(field.type))
        return None

    def bases(self):
        if self.made_from is None:
            places = [(place_of(field), field) for field in self.fields() if field.is_base_class]
            self.made_from = [
                (place, Kind(field.type)) for place, field in places if place is not None]
        return self.made_from

    def decoder(self):
        return lambda raw: float(gdb.Value(raw, self.type))


def place_of(field):
    """None of a static member, and of a virtual base, which only the value tells."""
    place = getattr(field, "bitpos", None)
    return None if place is None else place // 8


def sort_of(kind):
    code = kind.code
    if code == gdb.TYPE_CODE_CHAR or code == gdb.TYPE_CODE_INT and kind.name == "char":
        return "char" if kind.sizeof == 1 else "other"
    return SORTS.get(code, "other")


# ---------------------------------------------------------------------------------------------
# Which variables are there.

models = {}


def blocks_of(block, body):
    """The blocks from the function with the block `body` down to `block`, each with its place in
    the function. None if `block` is not in it.

    GDB finds them: the code of a block may lie in several places, so what lies between its start
    and its end is not all in it. The compiler puts small functions of the standard library into the
    caller, also without optimization. Their blocks do not count."""
    chain = []
    while block is not None:
        if block.function is None:
            chain.append(block)
        elif block.start == body.start and block.end == body.end:
            chain.append(block)
            break
        else:
            chain = []
        block = block.superblock
    else:
        return []
    return [((depth, found.start - body.start, found.end - body.start), found)
            for depth, found in enumerate(reversed(chain))]


# A variable of a block. `last` and `behind` are the last place of its declaration and the one
# behind it. `form` is that of the value, or of what a reference stands for (`core`).
Known = collections.namedtuple(
    "Known", "symbol name line is_argument last behind is_reference form")


class Model:
    """What does not change of a function: behind which code its variables are declared, and what
    they are. **All of that belongs to one variable in one block.** The key that atc gets is no name
    for it: two blocks one behind the other can have variables with the same key and other types.

    What comes before a declaration is hidden: the memory often still has what the call before left
    there. When a variable is destroyed is not looked for, as only the order of the instructions
    tells it, so what it held can be seen until its block ends."""

    def __init__(self, function, start):
        body = gdb.block_for_pc(start)
        while body.function is None or body.function.linkage_name != function.linkage_name:
            body = body.superblock
        self.body = body
        self.places = sorted({
            (entry.pc, entry.line) for entry in function.symtab.linetable()
            if body.start <= entry.pc < body.end and entry.line})
        self.blocks = {}

    def variables(self, block):
        """The variables of `block`."""
        # A block can begin in the middle of a line, as the second loop of `for (..) for (..) {`.
        first = max(bisect.bisect_left(self.places, (block.start + 1,)) - 1, 0)
        places = [place for place in self.places[first:] if place[0] < block.end]
        return [
            Known(symbol, symbol.name, symbol.line, symbol.is_argument,
                  *((0, 0) if symbol.is_argument else declaration_of(symbol.line, places)),
                  *type_of(symbol))
            for symbol in block
            if (symbol.is_variable or symbol.is_argument) and symbol.name
            and not symbol.name.startswith("__")
            # GDB 14 and 15 do not tell what the compiler made.
            and not getattr(symbol, "is_artificial", symbol.name == "this")]

    def declared(self, frame, address, line):
        """The variables that are there at `address`: arguments first, then from the outermost block
        inwards. An inner one hides an outer one of the same name."""
        found = {}
        for key, block in blocks_of(frame.block(), self.body):
            if key not in self.blocks:
                self.blocks[key] = self.variables(block)
            for known in self.blocks[key]:
                # In a small function of the library that the compiler put into the caller, GDB may
                # tell the next line of the caller already.
                if known.behind <= address or known.last < address and line != known.line:
                    found[known.name] = (key, known)
        return sorted(found.values(), key=lambda it: (
            not it[1].is_argument, it[0][0], it[1].line))


def type_of(symbol):
    """Whether a variable is a reference, and its form. Without the form, only this one is
    missing."""
    try:
        kind = symbol.type.strip_typedefs()
        is_reference = kind.code in REFERENCES
        if is_reference:
            kind = kind.target().strip_typedefs()
        return is_reference, core.CHANGING if kind.dynamic else core.form_of(Kind(kind))
    except Exception:  # noqa: BLE001 - it cannot be read
        return False, None


def declaration_of(line, places):
    """The last of `places` that belongs to the declaration on `line`, and the one behind it. Where
    that cannot be told, the variable counts as declared: better a value without a meaning than none
    of a variable that is there."""
    lines = [found for _, found in places]
    if line not in lines:  # `int x;` has no code.
        behind = next((address for address, found in places if found > line), 0)
        return behind, behind
    last = lines.index(line)
    while last + 1 < len(lines) and lines[last + 1] == line:
        last += 1
    # A loop on one line has nothing behind it.
    return (places[last][0], places[last + 1][0]) if last + 1 < len(lines) else (0, 0)


def model_of(function):
    # Not by its name: the functions of all lambdas with the same arguments have the same one.
    start = int(function.value().address)
    if start not in models:
        models[start] = Model(function, start)
    return models[start]


def name_of(function):
    """What tells a function from every other one, also in the next run, where the program can lie
    at another address. A name that the linker does not know can be there several times: that of a
    lambda, or of a function in a class that a function defines."""
    name = function.linkage_name or function.name
    if name.startswith("_Z"):
        return name
    main = gdb.lookup_global_symbol("main")
    return "%s%+d" % (name, int(function.value().address) - int(main.value().address))


# ---------------------------------------------------------------------------------------------
# The functions that are shown.


def find_frames():
    """The function in which the program stopped and `main`, each with whether it called another
    one, and whether `main` is too far away. Only functions of the solution itself count: in one of
    the library, the nearest of the solution is the one that stopped."""
    main = gdb.lookup_global_symbol("main")
    if main is None:
        return None, None, False
    source, start = main.symtab.fullname(), int(main.value().address)
    deadline = time.perf_counter() + WALK_SECONDS
    stopped = None
    has_called = False
    frame = gdb.newest_frame()
    for _ in range(MAX_DEPTH + 1):
        if frame is None:
            return stopped, None, False
        function = frame.function()
        table = frame.find_sal().symtab if function is not None else None
        if table is not None and table.fullname() == source:
            if function.name.startswith("main") and int(function.value().address) == start:
                return stopped, (frame, has_called), False
            if stopped is None:
                stopped = frame, has_called
        # A function in its caller is no call: the caller goes on at the same place.
        has_called = frame.type() != gdb.INLINE_FRAME
        frame = frame.older()
        if time.perf_counter() > deadline:
            break
    return stopped, None, frame is not None


class Function:
    """A function on the screen with its variables: (key, block, known). The key tells a variable
    from the others that are there at the same time, and stays the same when the code around it
    changes: its function, how many blocks lie around it, and its name. Two blocks one behind the
    other can have a variable with the same key, and there the block tells which one it is."""

    def __init__(self, found, is_main):
        self.frame, has_called = found
        function = self.frame.function()
        # A call returns to the place behind it, which may be on the next line already.
        address = self.frame.pc() - (1 if has_called else 0)
        line = self.frame.find_sal().line
        self.key, self.name, self.is_main = name_of(function), function.name, is_main
        self.variables = [
            ("%s|%d|%s" % (self.key, depth, known.name), "%x-%x" % (start, end), known)
            for (depth, start, end), known
            in model_of(function).declared(self.frame, address, line)]

    def locate(self, known):
        value, form = known.symbol.value(self.frame), known.form
        if known.is_reference:
            value = value.referenced_value()
        if form == core.CHANGING:
            form = core.form_of(Kind(value.type))
            if form.form == "other":  # Whether it has a place is not looked at.
                return None, form
        return int(value.address), form


class Layer:
    """What `core` reads through, for one reading."""
    seconds = READ_SECONDS

    def __init__(self):
        self.memory = gdb.selected_inferior()

    def read(self, address, size):
        try:
            return bytes(self.memory.read_memory(address, size))
        except gdb.MemoryError:  # Only this: a place that no program can have is another mistake.
            raise core.Unreadable from None

    def functions(self):
        stopped, main, is_cut = find_frames()
        return [Function(found, is_main) for found, is_main in ((stopped, False), (main, True))
                if found is not None], is_cut


# ---------------------------------------------------------------------------------------------
# The pipes.


class Channel:
    def __init__(self, view, values, is_permitted):
        """`view` and `values` are the names of the pipes. Nothing is read before the program
        `is_permitted` to run."""
        self.is_permitted = is_permitted
        self.view = None  # The last one that atc sent.
        self.stop = 0  # Counts the stops.
        self.is_stopped = False
        self.is_calling = False  # The user lets GDB call a function of the program.
        self.is_posted = False  # A reading will come.
        self.thread = None  # The one that stopped.
        self.known = None  # Of `core`. Only GDB's own thread has it.
        # What is not sent yet: the newest state, the newest values of it, and a sign of life.
        self.changed = threading.Condition()
        self.state = None
        self.values = None
        self.sign = None
        self.told_at = 0.0
        self.is_over = False
        # When GDB goes on with what is missing in the last answer. None if nothing is.
        self.pacing = threading.Condition()
        self.due = None
        # The program does not inherit them.
        self.view_pipe = os.open(view, os.O_RDONLY | os.O_BINARY)
        try:
            self.values_pipe = os.open(values, os.O_WRONLY | os.O_BINARY)
        except BaseException:
            os.close(self.view_pipe)
            raise

    def start(self):
        self.known = core.Known()
        threads = [
            gdb.Thread(target=self.receive, name="atc-view", daemon=True),
            gdb.Thread(target=self.send, name="atc-values", daemon=True),
            gdb.Thread(target=self.pace, name="atc-pace", daemon=True)]
        gdb.events.stop.connect(self.on_stop)
        gdb.events.cont.connect(self.on_continue)
        gdb.events.exited.connect(self.on_exit)
        gdb.events.inferior_call.connect(self.on_call)
        gdb.events.memory_changed.connect(self.on_change)
        for thread in threads:
            thread.start()

    # The threads of the pipes.

    def receive(self):
        held = b""
        try:
            while True:
                more = os.read(self.view_pipe, 65536)
                if not more:
                    return
                *lines, held = (held + more).split(b"\n")
                if len(held) > core.MAX_LINE:
                    return
                if lines:
                    self.view = core.View(lines[-1])
                    self.post()
        except BaseException:  # noqa: BLE001 - atc has closed it, or wrote something else
            pass
        finally:
            self.end()
            os.close(self.view_pipe)

    def send(self):
        try:
            while True:
                with self.changed:
                    while not (self.is_over or self.state or self.values or self.sign):
                        self.changed.wait()
                    if self.is_over:
                        return
                    messages = self.state, self.values, self.sign
                    self.state = self.values = self.sign = None
                for message in messages:
                    line = (message or "").encode("ascii")
                    while line:
                        line = line[os.write(self.values_pipe, line):]
        except BaseException:  # noqa: BLE001 - as above
            pass
        finally:
            self.end()
            os.close(self.values_pipe)

    def end(self):
        """Nothing is read any more. atc notices the end of the pipe."""
        with self.changed:
            self.is_over = True
            self.view = None
            self.changed.notify_all()
        with self.pacing:
            self.pacing.notify_all()

    def pace(self):
        """Has GDB go on with what is missing, and do in between whatever else it has to do."""
        while True:
            with self.pacing:
                while self.due is None and not self.is_over:
                    # The user can call a function that takes any time, and nothing is read meanwhile.
                    self.pacing.wait(SIGN_SECONDS if self.is_calling else None)
                    if self.is_calling:
                        self.tell_sign()
                due = self.due
            if self.is_over:
                return
            time.sleep(max(0.0, due - time.perf_counter()))  # `wait` can be 15 ms late on Windows.
            with self.pacing:
                if self.due != due:
                    continue
                self.due = None
            gdb.post_event(self.piece)

    def tell_sign(self):
        """GDB is at work, so what is missing can still come. Any thread may tell that."""
        if self.is_stopped and time.perf_counter() >= self.told_at + SIGN_SECONDS:
            with self.changed:
                self.sign = core.dumps({"working": self.stop}) + "\n"
                self.told_at = time.perf_counter()
                self.changed.notify_all()

    # GDB's own thread. An event handler that raised would only make GDB print something.

    def tell(self, state=None, values=None):
        """For the thread that sends: a line, or a new state of the program. One that atc does not
        take yet stands for all before it."""
        with self.changed:
            if state is not None:
                self.state, self.values, self.sign = core.dumps(state) + "\n", None, None
            else:
                self.values = values
            self.told_at = time.perf_counter()
            self.changed.notify_all()

    def post(self):
        """Has GDB read when it has nothing else to do. Any thread may ask for that."""
        if not self.is_posted and not self.is_over:
            self.is_posted = True
            gdb.post_event(self.read)

    def forget(self, known=None):
        """The memory is another one from now on. `known` has what still counts at the same stop."""
        self.known = known or core.Known()
        with self.pacing:
            self.due = None

    def on_stop(self, _event):
        self.forget()
        self.stop += 1
        self.is_stopped = True
        self.is_calling = False
        self.thread = gdb.selected_thread()
        self.tell(state={"stopped": self.stop})
        self.post()

    def on_continue(self, _event):
        if self.is_stopped and not self.is_calling:
            self.forget()
            self.is_stopped = False
            self.tell(state={"running": self.stop})

    def on_exit(self, _event):
        self.forget()
        self.is_stopped = False
        self.tell(state={"exited": self.stop})

    def on_call(self, event):
        self.forget(self.known.again())
        self.is_calling = isinstance(event, gdb.InferiorCallPreEvent)
        with self.pacing:
            self.pacing.notify_all()
        if not self.is_calling:  # It may have changed any variable.
            self.post()

    def on_change(self, _event):
        self.forget(self.known.again())
        self.post()

    def read(self):
        self.is_posted = False
        view = self.view
        if view is None or not view.is_visible or not self.is_stopped or self.is_calling:
            return
        of = {"stop": self.stop, "view": view.number}
        self.tell(values=self.tried(lambda: self.known.answer(Layer(), view, of), of))
        self.plan()

    def plan(self):
        if self.known.is_waiting():
            with self.pacing:
                self.due = time.perf_counter() + GAP_SECONDS
                self.pacing.notify_all()

    def piece(self):
        """A part of what is missing in the last answer."""
        view, known = self.view, self.known
        # Otherwise another reading comes, or what was asked for is not wanted any more.
        if view is None or view is not known.view or not self.is_stopped or self.is_calling:
            return
        line = self.tried(lambda: known.go_on(Layer(), PIECE_SECONDS), known.of)
        if line is None:
            self.tell_sign()
        else:
            self.tell(values=line)
        self.plan()

    def tried(self, read, of):
        """What `read` gives: a message, or None if nothing is new."""
        try:
            line = self.in_thread(read)
            if line is None or len(line) <= core.MAX_LINE:
                return line
        except BaseException:  # noqa: BLE001 - atc waits for an answer
            pass
        self.forget(self.known.again())
        return core.dumps({"failed": of}) + "\n"

    def in_thread(self, read):
        """Reads from the thread that stopped. The editor may have made GDB look at another one, and
        gets back what it had."""
        if not self.is_permitted():
            raise RuntimeError("the program may not run yet")
        selected = gdb.selected_thread()
        if self.thread is None or selected is not None and selected.num == self.thread.num:
            return read()
        frame = gdb.selected_frame()
        try:
            self.thread.switch()
            return read()
        finally:
            selected.switch()
            frame.select()


def start(view, values, is_permitted):
    channel = Channel(view, values, is_permitted)
    try:
        channel.start()
    except BaseException:
        # This GDB lacks something. The end of the pipe tells atc.
        channel.end()
        os.close(channel.values_pipe)
        raise
