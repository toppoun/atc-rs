"""How the types of C++ lie in the memory, and what atc gets of the variables (`values.rs`): the
part that is the same for every debugger.

Nothing here knows which debugger reads. It is given to the part of the debugger as a module
(`start_values` in `gdb_launch.py`), and gets everything from there in the form below, which
`gdb_values.py` has for GDB. No printer and no function of the program is called.

A layer, for one reading:

    seconds               how long the reading may take. What is not read by then did not fit
    read(address, size)   the bytes there. `Unreadable` if the program has no such memory: only the
                          row is lost that needs them. `TooMuch` if it is more than this debugger
                          reads at once. Whatever else it raises takes the variable away
    functions()           the functions that are shown, and whether `main` is too far away

A function has a `key`, a `name`, `is_main`, and its `variables`: (key, block, variable). A variable
has a `name` and a `form`, both before anything of it is looked for: its `Form`, `CHANGING` if only
the program knows it at every stop, or None if it cannot be told.

    locate(variable)      where its value is, and the form of that, which is never `CHANGING`. The
                          place does not count if the form is `other`

A type (`kind` everywhere here), without its qualifiers and other names:

    sort                  "int", "float", "bool", "char", "class", "array", "pointer", or "other". A
                          `char` and a `char8_t` are characters, all others of one byte are
                          integers, and `char16_t`, `char32_t`, and a union are other ones
    name                  as the headers of the library write it, or "" without one
    size, align           in bytes. `align` only of what lies in the nodes of a container
    is_signed             only of integers and characters
    key                   the name under which its form is remembered, or None if others are likely
                          to have it too
    ==                    only true if the members have the same names, places, and types, all the
                          way down. It has to be true for the same type too, however that was got.
                          If not, no wrong value is shown, and most forms are only made again. But
                          a vector (not of `bool`), a deque, and a `std::array` are not supported
                          then, nor is what holds one: what they point to or hold has to be == to
                          the argument of the template
    argument(at)          an argument of a template that is a type, and
    number(at)            one that is a number
    element(), count()    of an array: what lies in it, and how many of them. `element` also of a
                          pointer: what it points to
    member(name)          the place and the type of a member of its own, or None if there is none
                          that has whole bytes, and a place in every value. Only of a class
    bases()               the places and the types of the classes that it is made from, as far as
                          they have a place in every value. Only of a class
    decoder()             what makes a `float` of the bytes of a number that `struct` cannot read

What it cannot tell of a type raises a RuntimeError: that type is not supported then.

This has to run in Python 3.9, which the LLDB of Apple has (`values_core_tests.py`).
"""
import array
import collections
import json
import math
import struct
import time

# One reading has limits for everything together, however deep the values lie in each other, and one
# variable gets a part of what is left (`Reader.told`): the others have to be there as well.
#
# The most elements of arrays. Characters without anything between them do not count.
MAX_CELLS = 36000
# The most that a view gets of one array, whatever atc asks for.
MAX_ROWS = 1000
MAX_COLUMNS = 200
MAX_WIDTH = 1000
# The most characters of one element of an array.
MAX_CELL_TEXT = 24
# The most arrays that are looked through to count the rows of one with 3 dimensions or more. What
# takes longer than to count a vector counts as several of them: each piece of a deque has a place
# of its own, and every deque that lies above other containers is opened.
MAX_COUNTED = 450000
PIECE_WEIGHT = 60
OPEN_WEIGHT = 60
# The same for each deque that lies before the rows that are read, if they differ in length.
PASS_WEIGHT = 12
# The most reads of the memory. A large one counts as several of them.
MAX_READS = 11000
READ_UNIT = 16384
# The most rows whose lengths are looked at to find the longest one, and in how many places of the
# memory they may lie.
MAX_LENGTHS = 10000
MAX_LENGTH_PLACES = 500
# A container that says to have more bytes than this was not constructed.
MAX_BYTES = 1 << 32
# The most bytes that are read of values that are read as a whole: a pair can have an array of any
# length in it.
MAX_PIECE = 1 << 20
# The most bytes of a message, in both directions (`MAX_LINE` in `values.rs`).
MAX_LINE = 1024 * 1024
MAX_NAME = 200
# How many rows are looked at between two looks at the clock.
CLOCK_EVERY = 1024
# How long a reading itself goes from node to node (`Walk`). What is not found by then comes in
# pieces (`Known.go_on`).
WALK_SECONDS = 0.003
# So many nodes are near: whatever needs no more of them comes before what is far. Their elements are
# kept beside them, if none has more bytes than this.
SMALL = 1000
MAX_BESIDE = 128
# A container with so many elements is looked at as a whole before anything of it is shown. One with
# more of them, up to `SMALL`, is looked at as a whole right after that.
WHOLE = 200
# The most nodes of one variable, and how long GDB goes to far ones at one stop, in all.
MAX_NODES = 1000000
MAX_SECONDS = 5.0
# The same for near ones, for each view. They have to be there also when that time is over.
NEAR_SECONDS = 0.5
# How many bytes of walks are kept that the last answer did not need, and how many of them: to let
# one go takes time, and F10 waits for all of them. What it needs always stays, so every one ends.
MAX_KEPT = 32 << 20
MAX_WALKS = 4000
# So long after a message nobody tells of single rows.
PART_SECONDS = 0.05


class Broken(Exception):
    """The memory does not hold what the type says: nothing was constructed there yet, or it was
    destroyed already."""


class TooMuch(Exception):
    """The limit of the reading is reached."""


class Unreadable(Exception):
    """The program has no such memory."""


class Absent(TooMuch):
    """Nobody went so far in a container of nodes. `why` is `coming` if somebody will, or does when
    it is on the screen, and `limitExceeded` if not."""

    def __init__(self, why):
        super().__init__(why)
        self.why = why


# ---------------------------------------------------------------------------------------------
# Types.

# How a value is read: `form` is one of the names below, `size` its bytes in memory, `show` what atc
# is told that it is (`Kind` in `values.rs`), and `detail` depends on `form`.
#
#   number, float      the format of `struct`, or what reads the bytes where `struct` has none
#   wide               whether it is signed (128 bits)
#   bool, char, text   None
#   modint             the place of its value
#   pair               (place, form) of every member, also of a `tuple`. `look` is `late` if there
#                      is something in one that is cut at its left (`is_cut_before`)
#   vector, deque      the form of its elements
#   array              the same: an array of C, or a `std::array`
#   bits               None (`vector<bool>`)
#   bitset             None
#   tree, hash         the form of its elements: a set, or a map, which has an `entry` in each node.
#                      If the values of a map are arrays, `detail` is the form of a value, and every
#                      element is a row with its key before it
#   entry              like a `pair`, and written as `key: value`
#   other              None: not supported
#
# The rest is only for arrays. A stack, a queue, and a priority_queue have the form of the
# container in them: what differs is only the order of the screen (`is_backward`) and what it says
# (`is_heap`).
#
#   count              how many elements an `array` or a `bitset` has: the type tells that
#   is_backward        the last element comes first
#   is_heap            the elements are a heap
#   look               what atc gets: `row`, `line`, `table`, or `board` (`Shown` in `values.rs`)
#   levels             every dimension above the rows that atc gets: the form of that array, and the
#                      lengths of the `array`s that lie in each of its elements
#   row                the form of such a row
#   marks              what atc is told besides the value (`Marks` in `values.rs`)
#   nodes              how the nodes of a `tree` or a `hash` lie
#   key                the place and the form of the key in an element that is a row
Form = collections.namedtuple(
    "Form", "form size show detail count is_backward is_heap look levels row marks nodes key",
    defaults=(0, False, False, None, (), None, "", None, None))

# `start` is where the part of the container begins that leads to the nodes, and `count_at` where it
# says how many they are. An element with `size` bytes lies at `value_at` in its node, and what the
# `detail` of the form stands for lies at `at` in that. `code` is where a node of a `hash` has the
# number that tells its place in the table, how many bytes that has, and whether it has a sign. It is
# None if only the program knows that number.
Nodes = collections.namedtuple("Nodes", "start count_at value_at size code at")

INTEGERS = {
    (1, True): "b", (1, False): "B", (2, True): "h", (2, False): "H",
    (4, True): "i", (4, False): "I", (8, True): "q", (8, False): "Q",
}
FLOATS = {4: "f", 8: "d"}

WALKED = ("tree", "hash")
ARRAYS = ("vector", "bits", "array", "deque", "bitset") + WALKED
# The elements are where the array itself is, and its type tells how many there are.
INLINE = ("array", "bitset")
# For these, where they are tells more than their bytes: the nodes of a tree lead back to it.
PLACED = INLINE + WALKED

forms = {}


def form_of(kind):
    """The form of a type. **No name stands for a type**: files that were compiled apart can have
    others with the same one. So the type itself is remembered with its form, and one that is not
    the same goes through all checks again. The length of an array can be another one at every
    stop."""
    if kind.sort == "array":
        return make_array_form(kind)
    key = None if hides_types(kind.name) else kind.key
    known = forms.get(key)
    if known is not None and known[0] == kind:
        return known[1]
    form = make_form(kind)
    if key is not None:
        forms[key] = kind, form
    return form


def make_form(kind):
    sort, size = kind.sort, kind.size
    if sort == "bool" and size == 1:
        return Form("bool", 1, "bool", None)
    if sort == "char":
        return Form("char", 1, "character", None)
    if sort == "int":
        if size == 16:
            return Form("wide", 16, "number", kind.is_signed)
        if (size, kind.is_signed) in INTEGERS:
            return Form("number", size, "number", INTEGERS[size, kind.is_signed])
    if sort == "float":
        return Form("float", size, "number", FLOATS.get(size) or kind.decoder())
    if sort == "class":
        try:
            made = make_modint_form(kind) if kind.name.startswith(MODINTS) \
                else make_library_form(kind)
        except (KeyError, RuntimeError):  # Not the class that the name says.
            made = None
        if made is not None:
            return shaped(made) if made.form in ARRAYS else made
    return Form("other", size, "", None)


def make_array_form(kind):
    """An array of C. The program can tell its length only when it is made, as in `int a[n]`, and
    until then that is anything."""
    element = form_of(kind.element())
    if element.form == "other":
        return Form("other", kind.size, "", None)
    count = kind.count()
    if count < 0 or count * element.size > MAX_BYTES:
        raise Broken
    return shaped(Form("array", count * element.size, element.show, element, count))


def member(kind, name):
    """The place and the form of a member."""
    found = kind.member(name)
    if found is None:
        raise KeyError(name)
    place, inner = found
    return place, form_of(inner)


def member_of(kind, name):
    """The place and the type of a member, which may be one of a class that this one is made from.
    None without it."""
    if kind.sort != "class":
        return None
    found = kind.member(name)
    if found is not None:
        return found
    for place, base in kind.bases():
        found = member_of(base, name)
        if found is not None:
            return place + found[0], found[1]
    return None


def fits(kind, wanted):
    """Whether a type has these members. `wanted` has the place of each one, and what its type has
    to be: a function that tells it, or the members in it, in the same form."""
    for name, (place, inner) in wanted.items():
        found = member_of(kind, name)
        if found is None or found[0] != place:
            return False
        if not (fits(found[1], inner) if isinstance(inner, dict) else inner(found[1])):
            return False
    return True


def shaped(form):
    """`form` with everything that follows from the dimensions of the array."""
    def has_arrays(form):
        return form.detail is not None and form.detail.form in ARRAYS

    levels, row = [], form
    if form.detail is not None and form.detail.form == "text" and form.form not in WALKED:
        levels, row = [(form, ())], form.detail
    while row.form in ARRAYS and has_arrays(row):
        outer, row, lengths = row, row.detail, []
        while row.form == "array" and has_arrays(row):
            lengths.append(row.count)
            row = row.detail
        levels.append((outer, tuple(lengths)))
    if levels:
        has_characters = row.form in ("text", "bitset") or row.detail is not None \
            and row.detail.form == "char" and row.form not in WALKED
        look = "board" if has_characters else "table"
    elif row.form == "bitset" or row.form == "array" and row.detail.form == "char":
        look = "line"
    else:
        look = "row"
    marks = {
        "heap": row.is_heap or any(outer.is_heap for outer, _ in levels),
        "bits": row.form == "bitset",
        "stackedRows": any(outer.is_backward for outer, _ in levels),
        "stackedColumns": row.is_backward,
        "keys": form.key is not None,
    }
    marks = {name: True for name, is_there in marks.items() if is_there}
    return form._replace(look=look, levels=tuple(levels), row=row,
                         marks=',"marks":' + dumps(marks) if marks else "")


# One line, and only ASCII. What makes it is made once, as that takes longer than most values.
dumps = json.JSONEncoder(separators=(",", ":")).encode


# ---------------------------------------------------------------------------------------------
# Text, in the form of `assets/debug.hpp`.

ESCAPES = {"\n": "\\n", "\r": "\\r", "\t": "\\t", "\\": "\\\\"}


def escaped(character, quote):
    if character == quote:
        return "\\" + quote
    if character in ESCAPES:
        return ESCAPES[character]
    if character.isprintable():
        return character
    code = ord(character)
    return "\\x%02x" % code if code < 256 else "\\u{%x}" % code


def quoted(raw, quote):
    text = raw.decode("utf-8", "replace")
    # Mostly there is nothing to escape, and one look at all of it takes much less time.
    if not text.isprintable() or quote in text or "\\" in text:
        text = "".join(escaped(character, quote) for character in text)
    return quote + text + quote


def cut(text, most):
    return text if len(text) <= most else text[:most - 1] + MORE


MORE = "\u2026"
DRAWN = bytes(byte if 0x20 <= byte < 0x7f else 0xb7 for byte in range(256))


def drawn(raw):
    """A part of a board: one character for each byte. Whatever could move the others is a dot."""
    return raw.translate(DRAWN).decode("latin-1")


# ---------------------------------------------------------------------------------------------
# The elements of an array, whatever holds them: how many there are (`length`), and any part of
# them (`raw`, `places`). **Everything counts in the order of the screen**, from the left or from
# the top, so nobody else has to know in which order they lie in the memory. `take` gives the bytes
# at a place.


class Run:
    """Elements that lie one behind the other."""
    __slots__ = ("take", "start", "length", "size")
    pieces = 0  # How many places of the memory are looked at for all of them, if not one.

    def __init__(self, take, start, length, size):
        self.take, self.start, self.length, self.size = take, start, length, size

    def raw(self, first, count):
        """The bytes of `count` elements from `first` on."""
        return self.take(self.start + first * self.size, count * self.size)

    def places(self, first, count):
        """Where each of them is."""
        return [self.start + at * self.size for at in range(first, first + count)]

    def all(self):
        """The bytes of all elements, in any order."""
        return self.raw(0, self.length)


# In the place of the rows of a key that has none (`mark_keys`).
NOTHING = Run(None, 0, 0, 1)


class Pieces:
    """The elements of a deque. `each` of them lie one behind the other, and a table has the place
    of every such piece. Those of the first and of the last one are known without it. `skipped`
    elements of the first piece are not there any more."""
    __slots__ = ("take", "table", "first", "last", "pieces", "skipped", "length", "size", "each")

    def __init__(self, take, table, ends, pieces, skipped, length, size, each):
        self.take, self.table, self.pieces, self.skipped = take, table, pieces, skipped
        self.first, self.last = ends
        self.length, self.size, self.each = length, size, each

    def spans(self, first, count):
        """Where `count` elements from `first` on lie, and how many at each place."""
        if not count:
            return []
        piece, skip = divmod(self.skipped + first, self.each)
        end = (self.skipped + first + count - 1) // self.each + 1
        if piece == 0 and end == 1:
            starts = [self.first]
        elif piece == end - 1 == self.pieces - 1:
            starts = [self.last]
        else:
            starts = array.array("Q", self.take(self.table + 8 * piece, 8 * (end - piece)))
            if piece == 0 and starts[0] != self.first \
                    or end == self.pieces and starts[-1] != self.last:
                raise Broken
        spans = []
        for start in starts:
            here = min(count, self.each - skip)
            spans.append((start + skip * self.size, here))
            count -= here
            skip = 0
        return spans

    def raw(self, first, count):
        size = self.size
        return b"".join([
            self.take(start, here * size) for start, here in self.spans(first, count)])

    def places(self, first, count):
        size = self.size
        return [start + at * size for start, here in self.spans(first, count)
                for at in range(here)]

    def all(self):
        return self.raw(0, self.length)


class Backward:
    """The same elements, the last one first."""
    __slots__ = ("take", "inner", "length", "size", "pieces")

    def __init__(self, inner):
        self.inner, self.take, self.pieces = inner, inner.take, inner.pieces
        self.length, self.size = inner.length, inner.size

    def raw(self, first, count):
        if not count:
            return b""
        held, size = self.inner.raw(self.length - first - count, count), self.size
        return b"".join([held[at:at + size] for at in range((count - 1) * size, -1, -size)])

    def places(self, first, count):
        return self.inner.places(self.length - first - count, count)[::-1] if count else []

    def all(self):
        return self.inner.all()


class Flat:
    """What lies in the elements of `outer`: `each` in every one of them, one behind the other."""
    __slots__ = ("take", "outer", "each", "length", "size", "pieces")

    def __init__(self, take, outer, each, size):
        self.take, self.outer, self.each, self.size = take, outer, each, size
        self.length = outer.length * each
        self.pieces = outer.length

    def spans(self, first, count):
        if not count:
            return []
        at, skip = divmod(first, self.each)
        end = (first + count - 1) // self.each + 1
        spans = []
        for start in self.outer.places(at, end - at):
            here = min(count, self.each - skip)
            spans.append((start + skip * self.size, here))
            count -= here
            skip = 0
        return spans

    def all(self):
        return self.outer.all()  # Nothing else is in them, and there are fewer places to look at.

    raw, places = Pieces.raw, Pieces.places


class Steps:
    """The elements of a container of nodes. Whoever needs some of them goes there first
    (`Reader.reach`), which can fail for now."""
    __slots__ = ("take", "reader", "walk", "form", "length", "size")
    pieces = 0

    def __init__(self, reader, walk, form):
        self.take, self.reader, self.walk, self.form = reader.bytes_at, reader, walk, form
        self.length, self.size = walk.total, form.detail.size

    def is_beside(self):
        """Whether all of them are known without another look at the memory."""
        return len(self.walk.beside) == self.length * self.form.nodes.size

    def bytes_in(self, first, count, at, size):
        """The bytes of what lies at `at` in each of these elements."""
        if not count:
            return b""
        walk, nodes = self.walk, self.form.nodes
        self.reader.reach(walk, first + count)
        start, end = first * nodes.size, (first + count) * nodes.size
        if end <= len(walk.beside):
            return b"".join([walk.beside[here:here + size]
                             for here in range(start + at, end + at, nodes.size)])
        at += nodes.value_at
        return b"".join([self.take(node + at, size) for node in walk.nodes[first:first + count]])

    def raw(self, first, count):
        return self.bytes_in(first, count, self.form.nodes.at, self.size)

    def places(self, first, count):
        if not count:
            return []
        self.reader.reach(self.walk, first + count)
        at = self.form.nodes.value_at + self.form.nodes.at
        return [node + at for node in self.walk.nodes[first:first + count]]

    def all(self):
        return self.raw(0, self.length)

    def name(self, index):
        """What stands before the row that this element is."""
        if self.form.key is None:
            return index
        place, form = self.form.key
        raw = self.bytes_in(index, 1, place, form.size)
        place += self.walk.nodes[index] + self.form.nodes.value_at
        return self.reader.text(raw, form, MAX_CELL_TEXT, place)


class Bits:
    """Single bits, eight in a byte."""
    __slots__ = ("take", "start", "length", "is_backward")

    def __init__(self, take, start, length, is_backward):
        self.take, self.start, self.length = take, start, length
        self.is_backward = is_backward

    def digits(self, first, count):
        """A `0` or a `1` for each of `count` bits from `first` on."""
        if not count:
            return ""
        if self.is_backward:
            first = self.length - first - count
        base = first // 8
        held = self.take(self.start + base, (first + count + 7) // 8 - base)
        number = int.from_bytes(held, "little") >> first % 8 & (1 << count) - 1
        # A number has its last bit first.
        text = format(number, "0%db" % count)
        return text if self.is_backward else text[::-1]


def flat(elements, lengths, form):
    """What lies in the `array`s that are the elements. They have these `lengths`, each one lies in
    the one before, and there is something of `form` in the last one."""
    if not lengths:
        return elements
    each = math.prod(lengths)
    if isinstance(elements, Run):
        return Run(elements.take, elements.start, elements.length * each, form.size)
    return Flat(elements.take, elements, each, form.size)


def is_near(elements):
    """Whether all of them can be looked at without going from node to node."""
    if isinstance(elements, Flat):
        elements = elements.outer
    return not isinstance(elements, Steps) or elements.is_beside()


def split(index, lengths):
    """The index in every dimension of what is at `index` there."""
    if not lengths:
        return (index,)
    indices = []
    for length in reversed(lengths):
        index, at = divmod(index, length)
        indices.append(at)
    return (index, *reversed(indices))


# ---------------------------------------------------------------------------------------------
# The way through the nodes of a container.


class Walk:
    """The nodes of one container, in the order in which the program has them: **only where they
    are**, and the bytes of the first elements (`beside`). Somebody goes on with it until there are
    as many as are needed, which can take many pieces.

    It counts for one state of the memory, and whoever holds it drops it with that (`Known`). `total`
    is how many nodes the container says to have. `end` is None while there are more, `done` if all
    were found and fit together, and `unreadable` if something does not."""
    __slots__ = ("nodes", "beside", "total", "end", "form", "is_unsure", "turn")

    def __init__(self, read, address, form):
        self.nodes, self.beside, self.total = array.array("Q"), bytearray(), 0
        self.end, self.form, self.turn = None, form, 0
        # There was no time for all of it, so nothing of it is shown before that (`Known.doubt`).
        self.is_unsure = False
        try:
            self.begin(read, address + form.nodes.start)
        except (Broken, Unreadable):
            self.fail()
        if not self.total and self.end is None:
            self.end = "done"

    def weight(self):
        """About how many bytes it takes."""
        return 800 + 8 * len(self.nodes) + len(self.beside)

    def fail(self):
        """Nothing of it counts any more, and nobody looks at it again."""
        self.end = "unreadable"
        self.nodes, self.beside = array.array("Q"), bytearray()

    def needed(self, until):
        """How many nodes have to be known before the first `until` elements are shown."""
        return self.total if self.total <= WHOLE or self.is_unsure else until

    def go(self, read, until, deadline):
        """Goes on until there are `until` nodes, or as far as the time allows."""
        until = min(until, self.total)
        try:
            while self.end is None and len(self.nodes) < until:
                self.step(read, min(until - len(self.nodes), 32))
                if len(self.nodes) == self.total:
                    self.close()
                    self.end = "done"
                elif time.perf_counter() > deadline:
                    break
        except Exception:  # noqa: BLE001 - whoever waits for it gets an end
            self.fail()

    def bytes_of(self, least):
        """How many bytes of a node are read: also the element if that is kept."""
        nodes = self.form.nodes
        is_kept = len(self.nodes) < SMALL and nodes.size <= MAX_BESIDE
        return max(least, nodes.value_at + nodes.size) if is_kept else least

    def add(self, node, raw):
        nodes = self.form.nodes
        if len(self.nodes) < SMALL and nodes.size <= MAX_BESIDE:
            self.beside += raw[nodes.value_at:nodes.value_at + nodes.size]
        self.nodes.append(node)


class Tree(Walk):
    """A red-black tree, from the left to the right. Each node leads back to the one above it, and the
    container tells the first and the last one: what was never constructed hardly fits to that."""
    __slots__ = ("stack", "deepest", "header", "root", "first", "last")

    def begin(self, read, header):
        self.stack, self.header = [], header
        self.root, self.first, self.last, total = struct.unpack("<4Q", read(header + 8, 32))
        if total > MAX_BYTES or (total == 0) != (self.root == 0) \
                or not total and (self.first != header or self.last != header):
            raise Broken
        self.total = total
        self.deepest = 2 * (total + 1).bit_length() + 1  # No such tree is deeper.

    def down(self, read, node, above):
        """To the first node below this one. Those on the way come after it."""
        stack, size = self.stack, self.bytes_of(32)
        while node:
            raw = read(node, size)
            color, back, left, right = struct.unpack_from("<4Q", raw)
            if back != above or color & 0xffffffff > 1 or left and left == right \
                    or node % 8 or len(stack) > self.deepest:
                raise Broken
            stack.append((node, right, raw))
            above, node = node, left

    def step(self, read, count):
        if not self.nodes:
            self.down(read, self.root, self.header)
            if self.stack[-1][0] != self.first:
                raise Broken
        for _ in range(count):
            if not self.stack:
                raise Broken
            node, right, raw = self.stack.pop()
            self.add(node, raw)
            self.down(read, right, node)

    def close(self):
        if self.stack or self.nodes[-1] != self.last:
            raise Broken


NO_BUCKETS = bytes(1024)  # A part of a table that leads to nothing, as most of a far too large one.


class Table(Walk):
    """A hash table. One list leads through all nodes, those of one bucket stand together, and the
    bucket leads to the node before its first one. **Nothing but that tells a wrong way from the right
    one**, as no node leads back. So for every node it is checked that it is where its number says. If
    nobody knows the number, nothing is shown before the end is found and the count is right. A few
    nodes could fit by chance, so of a small one all buckets are looked at as well."""
    __slots__ = ("buckets", "bucket_count", "bucket", "before", "following", "mark", "gone", "until",
                 "head", "looked_at", "led_to")

    def begin(self, read, start):
        self.buckets, self.bucket_count, self.following, total = \
            struct.unpack("<4Q", read(start, 32))
        if total > MAX_BYTES or not 0 < self.bucket_count <= MAX_BYTES \
                or (total == 0) != (self.following == 0):
            raise Broken
        self.total = total
        self.bucket, self.before = None, start + 16
        self.head, self.looked_at, self.led_to = start + 16, 0, set()

    def fail(self):
        super().fail()
        self.led_to = set()

    def weight(self):
        return super().weight() + 100 * len(self.led_to)

    def needed(self, until):
        return self.total if self.form.nodes.code is None else super().needed(until)

    def step(self, read, count):
        code = self.form.nodes.code
        end = 8 if code is None else code[0] + code[1]
        size = self.bytes_of(end if end <= 2 * MAX_BESIDE else 8)  # The number can lie far behind.
        for _ in range(count):
            node = self.following
            if not node or node % 8:
                raise Broken
            raw = read(node, size)
            if code is not None:
                place, width, is_signed = code
                held = raw[place:end] if end <= size else read(node + place, width)
                self.check(read, node, int.from_bytes(held, "little", signed=is_signed))
            elif len(self.nodes) + 1 == self.total <= SMALL and not self.are_checked(read):
                return  # The last node, and with it all of them, comes after all buckets.
            self.add(node, raw)
            self.before = node
            self.following, = struct.unpack_from("<Q", raw)

    def check(self, read, node, number):
        """Whether `node`, which has this number, belongs there. In a bucket, where the numbers tell
        nothing more, one of its nodes is marked, and later and later ones: a way back comes by it."""
        bucket = (number & (1 << 64) - 1) % self.bucket_count
        if bucket != self.bucket:
            before, = struct.unpack("<Q", read(self.buckets + 8 * bucket, 8))
            if before != self.before:
                raise Broken
            self.bucket, self.mark, self.gone, self.until = bucket, node, 0, 1
        elif node == self.mark:
            raise Broken
        else:
            self.gone += 1
            if self.gone == self.until:
                self.mark, self.gone, self.until = node, 0, 2 * self.until

    def are_checked(self, read):
        """Looks at some more of the buckets, and says whether those were the last ones. One leads to the
        start, and the others to nothing, or to a node before another one: all of these are known."""
        count = min(self.bucket_count - self.looked_at, 8192)  # There can be far more than nodes.
        raw = read(self.buckets + 8 * self.looked_at, 8 * count)
        for at in range(0, len(raw), len(NO_BUCKETS)):
            part = raw[at:at + len(NO_BUCKETS)]
            if part != NO_BUCKETS:
                self.led_to.update(array.array("Q", part))
        self.looked_at += count
        if len(self.led_to) > self.total + 1:
            raise Broken
        if self.looked_at < self.bucket_count:
            return False
        if self.head not in self.led_to or not self.led_to <= {0, self.head, *self.nodes}:
            raise Broken
        self.led_to = set()
        return True

    def close(self):
        if self.following:
            raise Broken


WALKS = {"tree": Tree, "hash": Table}


# ---------------------------------------------------------------------------------------------
# The containers of libstdc++ (GCC, 64 bits): how they are told, and how they lie in the memory.
# Everything that only this library has is here.

ADAPTERS = ("std::queue<", "std::stack<", "std::priority_queue<")
TREES = ("std::set<", "std::multiset<", "std::map<", "std::multimap<")
TABLES = ("std::unordered_set<", "std::unordered_multiset<", "std::unordered_map<",
          "std::unordered_multimap<")


def hides_types(name):
    """Whether a type with this name can be another one although all its members are the same, and the
    members of those: what lies in the nodes of a tree or of a hash table is none of them."""
    return any(nodes in name for nodes in TREES + TABLES)


# **Whatever the reading takes for granted of a type is checked here** (`fits`): the bytes of any
# other one would give values that look right. So whoever reads one more thing adds it. What no type
# tells is that a piece of a deque has 512 bytes (`in_piece`), and how an element lies in a node and
# its number behind it (`walked_form`, `code_of`).


def pointer(is_right):
    """A pointer to such a type."""
    return lambda kind: kind.sort == "pointer" and kind.size == 8 and is_right(kind.element())


def is_word(kind):
    """What holds single bits."""
    return kind.sort == "int" and not kind.is_signed and kind.size in (4, 8)


# `text_head`.
TEXT = {
    "_M_dataplus": (0, {"_M_p": (0, pointer(lambda kind: kind.sort == "char"))}),
    "_M_string_length": (8, lambda kind: kind.sort == "int" and kind.size == 8),
}
# `head`, `lengths_in`.
BIT_PLACE = {
    "_M_p": (0, pointer(is_word)),
    "_M_offset": (8, lambda kind: kind.sort == "int" and kind.size == 4),
}
BITS = {"_M_impl": (0, {"_M_start": (0, BIT_PLACE), "_M_finish": (16, BIT_PLACE)})}


def vector_of(element):
    """`head`, `lengths_in`, `Vectors`."""
    place = pointer(lambda kind: kind == element)
    return {"_M_impl": (0, {
        "_M_start": (0, place), "_M_finish": (8, place), "_M_end_of_storage": (16, place)})}


def deque_of(element):
    """`opened_deque`, `lengths_in`, `Deques`, `Pieces`."""
    place = pointer(lambda kind: kind == element)
    end = {"_M_cur": (0, place), "_M_first": (8, place), "_M_last": (16, place),
           "_M_node": (24, pointer(place))}
    return {"_M_impl": (0, {
        "_M_map": (0, pointer(place)),
        "_M_map_size": (8, lambda kind: kind.sort == "int" and kind.size == 8),
        "_M_start": (16, end), "_M_finish": (48, end)})}


def array_of(element, count):
    """`Run`. One without elements has nothing in it."""
    return {"_M_elems": (0, lambda kind: kind.sort == "array" and kind.count() == count
                         and kind.element() == element)} if count else {}


def words_of(size, count):
    """`Bits`. One without bits has nothing in it."""
    def is_right(kind):
        if kind.sort == "array":
            return is_word(kind.element()) and kind.count() * kind.element().size == size
        return is_word(kind) and kind.size == size
    return {"_M_w": (0, is_right)} if count else {}


def is_size(kind):
    return kind.sort == "int" and kind.size == 8 and not kind.is_signed


# `Tree`.
LINK = pointer(lambda kind: kind.sort == "class" and kind.name == "std::_Rb_tree_node_base")
COLOR = (0, lambda kind: kind.sort == "other" and kind.size == 4)
TREE = {"_M_header": (0, {"_M_color": COLOR, "_M_parent": (8, LINK), "_M_left": (16, LINK),
                          "_M_right": (24, LINK)}),
        "_M_node_count": (32, is_size)}
# `Table`.
NEXT = pointer(lambda kind: kind.sort == "class" and kind.name == "std::__detail::_Hash_node_base")
TABLE = {"_M_buckets": (0, pointer(NEXT)), "_M_bucket_count": (8, is_size),
         "_M_before_begin": (16, {"_M_nxt": (0, NEXT)}), "_M_element_count": (24, is_size)}


def make_library_form(kind):
    name, size = kind.name, kind.size
    if name.startswith("std::vector<"):
        inner = kind.argument(0)
        element = form_of(inner)
        # A vector<bool> has a packed form of its own.
        if element.form == "bool":
            return Form("bits", size, "bool", None) if size == 40 and fits(kind, BITS) else None
        if element.form == "other" or size != 24 or not fits(kind, vector_of(inner)):
            return None
        return Form("vector", size, element.show, element)
    if name.startswith("std::__cxx11::basic_string<char,") and size == 32 and fits(kind, TEXT):
        return Form("text", size, "text", None)
    if name.startswith("std::pair<"):
        return record(size, [member(kind, "first"), member(kind, "second")])
    if name.startswith("std::tuple<"):
        return make_tuple_form(kind)
    if name.startswith("std::array<"):
        inner, count = kind.argument(0), kind.number(1)
        element = form_of(inner)
        # One without elements has a byte all the same.
        if element.form == "other" or count and size != count * element.size \
                or not fits(kind, array_of(inner, count)):
            return None
        return Form("array", size, element.show, element, count)
    if name.startswith("std::deque<"):
        inner = kind.argument(0)
        element = form_of(inner)
        if element.form == "other" or size != 80 or not fits(kind, deque_of(inner)):
            return None
        return Form("deque", size, element.show, element)
    if name.startswith("std::bitset<"):
        count = kind.number(0)
        # Its words have 32 or 64 bits.
        if count and not 0 <= size * 8 - count < 64 or not fits(kind, words_of(size, count)):
            return None
        return Form("bitset", size, "bool", None, count)
    if name.startswith(ADAPTERS):
        place, held = member(kind, "c")
        if place != 0 or held.form not in ("vector", "deque", "bits"):
            return None
        return held._replace(size=size, is_backward=name.startswith("std::stack<"),
                             is_heap=name.startswith("std::priority_queue<"))
    if name.startswith(TREES):
        return make_tree_form(kind)
    if name.startswith(TABLES):
        return make_table_form(kind)
    return None


def record(size, members, form="pair"):
    if any(inner.form == "other" for _, inner in members):
        return None
    look = "late" if any(is_cut_before(inner) for _, inner in members) else None
    return Form(form, size, "pair", members, look=look)


def make_tree_form(kind):
    """What compares the elements lies before the rest, and can have any size."""
    place, tree = needed(kind, "_M_t")
    at, impl = needed(tree, "_M_impl")
    start, _ = needed(impl, "_M_header")
    if not fits(impl, {name: (start + part, inner) for name, (part, inner) in TREE.items()}):
        return None
    start += place + at
    return walked_form(kind, "tree", tree.argument(1), 32, start, start + 32)


def make_table_form(kind):
    """As above, for what makes the numbers."""
    place, table = needed(kind, "_M_h")
    start, _ = needed(table, "_M_buckets")
    # Another way from a number to its bucket is another class.
    if not fits(table, {name: (start + part, inner) for name, (part, inner) in TABLE.items()}) \
            or table.argument(6).name != "std::__detail::_Mod_range_hashing":
        return None
    start += place
    return walked_form(kind, "hash", table.argument(1), 8, start, start + 24, code_of(table))


def code_of(table):
    """`Nodes.code`, with a place that counts from the element. The library keeps the number behind
    the element if it can take long to make. Otherwise it is only known if the element is a number, or
    has one as its key, of which `std::hash` makes that number itself."""
    key, inner, hashed = table.argument(0), table.argument(1), table.argument(5)
    if table.argument(9).number(0):
        return -(-inner.size // 8) * 8, 8, False
    if key.sort in ("int", "char", "bool") and key.size <= 8 \
            and hashed.name.startswith("std::hash<") and hashed.argument(0) == key:
        return 0, key.size, key.sort != "bool" and key.is_signed
    return None


def needed(kind, name):
    found = member_of(kind, name)
    if found is None:
        raise KeyError(name)
    return found


def walked_form(kind, form, inner, behind, start, count_at, code=None):
    """`Walk`. Each element of the type `inner` lies `behind` so many bytes in its node."""
    element, key, at = form_of(inner), None, 0
    if element.form == "other":
        return None
    if kind.name.split("<", 1)[0].endswith("map"):
        key, (place, value) = element.detail
        if value.form in ARRAYS:
            element, at = value, place
        else:
            element, key = record(inner.size, element.detail, "entry"), None
    value_at = -(-behind // inner.align) * inner.align
    if code is not None:
        code = (value_at + code[0], *code[1:])
    nodes = Nodes(start, count_at, value_at, inner.size, code, at)
    return Form(form, kind.size, element.show, element, nodes=nodes, key=key)


def heads_of(kind, at=0):
    """The elements of a `tuple`, each as its number, its place, and its type. Every one of them is
    the only member of a base, which has the number as its first argument."""
    for place, base in kind.bases():
        held = base.member("_M_head_impl")
        if held is None:
            yield from heads_of(base, at + place)
        else:
            yield base.number(0), at + place + held[0], held[1]


def make_tuple_form(kind):
    heads = sorted(heads_of(kind), key=lambda it: it[0])
    members, behind = [], kind.size
    for at, (number, place, inner) in enumerate(heads):
        # The last one lies first, and no two of them in the same bytes.
        if number != at or place + inner.size > behind or not inner == kind.argument(at):
            return None
        members.append((place, form_of(inner)))
        behind = place
    try:
        kind.argument(len(heads))
    except RuntimeError:
        return record(kind.size, members)
    return None  # There is one more, and it was not found.


def text_head(raw):
    start, length = struct.unpack_from("<2Q", raw)
    if length > MAX_BYTES:
        raise Broken
    return start, length


def head(raw, form):
    """Where the elements of a vector are, and how many it has."""
    if form.form == "bits":
        start, offset, end, last = struct.unpack_from("<QI4xQI", raw)
        # The words have 32 or 64 bits.
        if not start <= end or end - start > MAX_BYTES or (end - start) % 4 or offset \
                or last > 63:
            raise Broken
        return start, (end - start) * 8 + last
    size = form.detail.size
    start, end, limit = struct.unpack_from("<3Q", raw)
    if not start <= end <= limit or limit - start > MAX_BYTES or (end - start) % size \
            or (limit - start) % size or (start == 0) != (limit == 0) \
            or start % 4 and size % 4 == 0:
        raise Broken
    return start, (end - start) // size


def lengths_in(elements, form):
    """How many elements the rows have that are these elements, each number once. None if the
    memory of one of them holds no row."""
    if form.form in INLINE:
        return {form.count}
    words, width = array.array("Q", elements.all()), form.size // 8
    if form.form in WALKED:
        found = set(words[form.nodes.count_at // 8::width])
        return found if max(found) <= MAX_BYTES else None
    if form.form == "text":
        found = set(words[1::width])
        return found if max(found) <= MAX_BYTES else None
    if form.form == "bits":
        ends = zip(map(int.__sub__, words[2::width], words[0::width]), words[3::width])
        ends = {(size, last & 0xffffffff) for size, last in ends}
        if any(not 0 <= size <= MAX_BYTES or last > 63 for size, last in ends):
            return None
        return {size * 8 + last for size, last in ends}
    size = form.detail.size
    if form.form == "vector":
        found = set(map(int.__sub__, words[1::width], words[0::width]))
    else:
        ends = zip(map(int.__sub__, words[9::width], words[5::width]),
                   map(int.__sub__, words[6::width], words[7::width]),
                   map(int.__sub__, words[2::width], words[3::width]))
        unit = in_piece(size) * size
        ends = set(ends)
        if any(pieces % 8 for pieces, *_ in ends):
            return None
        found = {pieces // 8 * unit + behind - before for pieces, behind, before in ends}
    if any(not 0 <= length <= MAX_BYTES or length % size for length in found):
        return None
    return {length // size for length in found}


class Walks:
    """Containers of nodes that are elements of one array, in the form of `Vectors`."""
    __slots__ = ("reader", "elements", "form", "count", "counts")
    weight = 0

    def __init__(self, reader, elements, count, form):
        self.reader, self.elements, self.form, self.count = reader, elements, form, count
        words = array.array("Q", elements.raw(0, count))
        self.counts = words[form.nodes.count_at // 8::form.size // 8]
        if count and max(self.counts) > MAX_BYTES:
            raise Broken

    def length(self):
        return sum(self.counts)

    def lengths(self, first, end):
        return list(self.counts[first:end])

    def near(self, total, wanted):
        return 0, 0

    def open(self, at):
        return self.reader.open(self.elements.places(at, 1)[0], self.form)


class Vectors:
    """Vectors that lie one behind the other, of which only the lengths are looked at. None of them
    is opened before `open`, as there can be 100,000."""
    __slots__ = ("take", "form", "words", "width", "count", "size", "begins", "ends")
    weight = 0  # Of each one that is passed (`PASS_WEIGHT`).

    def __init__(self, take, raw, form):
        words, width = array.array("Q", raw), form.size // 8
        self.take, self.form, self.words, self.width = take, form, words, width
        self.count, self.size = len(words) // width, form.detail.size
        self.begins, self.ends = words[0::width], words[1::width]

    def bytes_before(self, end):
        """How many bytes the elements have of all containers before the one at `end`."""
        return self.sum_of(self.ends, end) - self.sum_of(self.begins, end)

    def sum_of(self, words, end):
        """Of the first `end` words. Mostly that is all of them, and a copy takes as long as the
        sum."""
        return sum(words if end == self.count else words[:end])

    def bytes_in(self, at):
        return self.ends[at] - self.begins[at]

    def open(self, at):
        start = self.begins[at]
        elements = Run(self.take, start, (self.ends[at] - start) // self.size, self.size)
        return Backward(elements) if self.form.is_backward else elements

    def length_of(self, size, count):
        """How many elements that are, in `count` containers."""
        if size < 0 or size % self.size or size > count * MAX_BYTES:
            raise Broken
        return size // self.size

    def length(self):
        """How many elements all of them have together."""
        return self.length_of(self.bytes_before(self.count), self.count)

    def lengths(self, first, end):
        """How many elements each of these has, all at once: that takes much less time than one
        after the other."""
        found = self.sizes(first, end)
        for size in set(found):
            self.length_of(size, 1)
        return [size // self.size for size in found]

    def sizes(self, first, end):
        return list(map(int.__sub__, self.ends[first:end], self.begins[first:end]))

    def near(self, total, wanted):
        """A container at or before the element `wanted` of `total`, and how many elements lie
        before it. Mostly all of them have as many, and then this is the right one; otherwise the
        first one."""
        each = total // self.count
        if wanted > 0 and total == each * self.count and self.bytes_in(0) == each * self.size:
            at = min(self.count - 1, wanted // each)
            here = self.bytes_before(at) // self.size
            if here <= wanted:
                return at, here
        return 0, 0


class Deques(Vectors):
    """The same of deques. Every piece of one has as many bytes, and its table 8 for each piece."""
    __slots__ = ("parts", "unit")
    weight = PASS_WEIGHT

    def __init__(self, take, raw, form):
        super().__init__(take, raw, form)
        self.unit = unit = in_piece(self.size) * self.size
        self.parts = [(self.words[place::self.width], times) for place, times in (
            (9, unit), (5, -unit), (6, 8), (7, -8), (2, -8), (3, 8))]

    def bytes_before(self, end):
        return sum(times * self.sum_of(part, end) for part, times in self.parts) // 8

    def bytes_in(self, at):
        return sum(times * part[at] for part, times in self.parts) // 8

    def sizes(self, first, end):
        last, begin, behind, after, before, start = [
            words[first:end] for words, _ in self.parts]
        unit = self.unit
        return [(a - b) * unit // 8 + c - d - e + f
                for a, b, c, d, e, f in zip(last, begin, behind, after, before, start)]

    def open(self, at):
        words = self.words[at * self.width:(at + 1) * self.width]
        return opened_deque(self.take, words.tobytes(), self.form)


def in_piece(size):
    """How many elements lie in one piece of a deque."""
    return 512 // size if size < 512 else 1


def opened_deque(take, raw, form):
    """The place in the first piece and the one behind the last element are known with the piece
    that they are in, and where that stands in the table. All of this has to agree."""
    table, places, *first, first_at = struct.unpack_from("<6Q", raw)
    *last, last_at = struct.unpack_from("<4Q", raw, 48)
    size = form.detail.size
    each = in_piece(size)
    if not table and not any(raw[:80]):  # It was moved to another one.
        return Run(take, 0, 0, size)
    for at, start, end in (first, last):
        if not start <= at < end or end - start != each * size or (at - start) % size:
            raise Broken
    pieces = (last_at - first_at) // 8 + 1
    if places > MAX_BYTES or not table <= first_at <= last_at < table + 8 * places \
            or (first_at - table) % 8 or (last_at - table) % 8:
        raise Broken
    skipped = (first[0] - first[1]) // size
    length = (pieces - 1) * each + (last[0] - last[1]) // size - skipped
    if length < 0 or length * size > MAX_BYTES:
        raise Broken
    elements = Pieces(take, first_at, (first[1], last[1]), pieces, skipped, length, size, each)
    return Backward(elements) if form.is_backward else elements


# ---------------------------------------------------------------------------------------------
# The modint of ACL.

MODINTS = ("atcoder::static_modint<", "atcoder::dynamic_modint<")
INT32 = Form("number", 4, "number", "I")


def make_modint_form(kind):
    place, form = member(kind, "_v")
    return Form("modint", kind.size, "number", place) if form == INT32 else None


# ---------------------------------------------------------------------------------------------
# Memory.


def part(length, first, most, is_bitset=False):
    """Which elements of `length` atc gets that asked for `most` from `first` on: the last ones if
    there are not that many behind it. `start_of` in `values.rs` counts in the same way. None is
    where an array begins as long as nobody moved it: at the bit 0 of a bitset, which is the last
    one on the screen, and at the first element of everything else."""
    if first is None:
        first = length if is_bitset else 0
    first = min(first, max(0, length - most))
    return first, min(most, length - first)


class Reader:
    """One reading. `read` is that of the layer, `room` how many bytes of the message are left for the
    values, and `known` what is known of the nodes. Nobody goes from one to another after
    `walk_until`, nor to one that is further than `most` (`put_off` is the nearest of those)."""

    def __init__(self, read, known, deadline, walk_until, room):
        self.read, self.known, self.view = read, known, known.view
        self.deadline, self.walk_until = deadline, walk_until
        self.room = room
        self.cells = MAX_CELLS
        self.counted = MAX_COUNTED
        self.reads = MAX_READS
        self.most, self.put_off = MAX_NODES, None
        # The variable that is read, which of the rows that are read of it are on the screen, and
        # whether that is read now which is there.
        self.key, self.seen_rows, self.is_seen = None, range(0), False
        self.far = {}  # How many nodes it needs of each container where it goes far.

    def bytes_at(self, address, size):
        if not size:
            return b""
        self.reads -= 1 + size // READ_UNIT
        if self.reads < 0 or time.perf_counter() > self.deadline:
            raise TooMuch
        return self.read(address, size)

    def spend(self, cells=0, counted=0):
        """What does not fit takes nothing, so that something smaller after it still does."""
        if cells > self.cells or counted > self.counted or time.perf_counter() > self.deadline:
            raise TooMuch
        self.cells -= cells
        self.counted -= counted

    def reach(self, walk, until):
        """Goes as far as the first `until` elements need, or says why they are not there."""
        known, needed = self.known, walk.needed(until)
        known.uses.setdefault(self.key, set()).add(walk)
        has_room = needed <= SMALL or self.goes_far(walk, needed)
        if walk.end is None and len(walk.nodes) < needed:
            rank = self.rank(needed)
            if rank is None:
                raise Absent("coming")
            if not has_room or known.is_over(needed):
                walk.is_unsure |= walk.total <= SMALL
                raise Absent("limitExceeded")
            if needed > self.most:
                self.put_off = min(needed, self.put_off or needed)
            elif time.perf_counter() < self.walk_until:
                walk.go(self.read, needed, self.walk_until)
                if walk.end == "unreadable":
                    known.spoil(walk, self.key)
            if walk.end is None and len(walk.nodes) < needed:
                known.waiting.setdefault(self.key, []).append((walk, needed, rank))
                raise Absent("coming")
        if walk.end == "unreadable":
            raise Broken
        if walk.end is None and walk.total <= SMALL:
            # Nobody knows yet whether the rest fits to that, and it is not shown for long then.
            if known.is_over(walk.total):
                walk.is_unsure = True
                raise Absent("limitExceeded")
            known.checks[walk] = known.checks.get(walk, False) or self.is_seen

    def rank(self, needed):
        """When somebody goes there, the least one first (`Known.work`). None if nobody does before it
        is on the screen: atc asks again then."""
        if self.is_seen:
            return 0 if needed <= SMALL else 4
        if self.key in self.view.seen:  # Another row.
            return 2 if needed <= SMALL else 5
        return 6 if needed <= SMALL else None

    def goes_far(self, walk, needed):
        """Whether there are nodes left for that. What does not fit takes none."""
        others = sum([nodes for it, nodes in self.far.items() if it is not walk])
        if others + needed > MAX_NODES:
            return False
        self.far[walk] = max(needed, self.far.get(walk, 0))
        return True

    def told(self, address, form, key):
        """The value at `address` for the message. Every value is measured on its own, so that one
        with long texts leaves the others their place. **No variable gets all that is left**: one
        that reaches the limit would take it from all that come after it."""
        cells, counted, reads = self.cells, self.counted, self.reads
        given = cells * 8 // 9, counted * 8 // 9, reads // 2
        self.cells, self.counted, self.reads = given
        self.key, self.is_seen, self.far = key, key in self.view.seen, {}
        has_fitted = False
        try:
            text = self.variable(address, form, key)
            if len(text) > self.room:
                raise TooMuch
            has_fitted = True
        finally:
            # Nobody gets to see the elements of one that did not fit, so they are left for others.
            self.cells = cells - (given[0] - self.cells if has_fitted else 0)
            self.counted += counted - given[1]
            self.reads += reads - given[2]
        self.room -= len(text)
        return text

    def variable(self, address, form, key):
        """The value at `address` as atc gets it (`Shown` in `values.rs`), with its marks."""
        if form.form not in ARRAYS:
            raw = self.piece(address, form.size)
            self.spend()
            return dumps({"one": {
                "kind": form.show, "text": self.text(raw, form, self.view.text, address)}})
        # Of what lies in itself, only the part that is visible is read.
        held = address if form.form in PLACED else self.bytes_at(address, form.size)
        if key in self.view.folded:
            return dumps({"folded": self.lengths(held, form)})
        asked = self.view.parts.get(key, self.view.part)
        if form.levels:
            shown = self.table(held, form, asked)
        elif form.look == "line":
            shown = self.line(held, form, asked)
        else:
            shown = self.row(held, form, asked)
        return dumps(shown) + form.marks

    def piece(self, address, size):
        """The bytes of values that are read as a whole. A pair can have a large array in it."""
        if size > MAX_PIECE:
            raise TooMuch
        return self.bytes_at(address, size)

    # What an array has in it. `held` is what is known of the array: where it is (`PLACED`), and
    # otherwise its own bytes. In a pair, all of it was read, and `held` has the bytes of what lies in
    # itself as well.

    def open(self, held, form):
        """The elements of an array, or the characters of a string."""
        name = form.form
        if name in WALKED:
            walk = self.known.walk_at(self.bytes_at, held, form)
            if walk.end == "unreadable":
                raise Broken
            return Steps(self, walk, form)
        if name in INLINE:
            take, start = self.bytes_at, held
            if isinstance(held, bytes):
                take, start = lambda at, size: held[at:at + size], 0
            if name == "bitset":  # The screen has its last bit first.
                return Bits(take, start, form.count, True)
            return Run(take, start, form.count, form.detail.size)
        if name == "text":
            return Run(self.bytes_at, *text_head(held), 1)
        if name == "bits":
            return Bits(self.bytes_at, *head(held, form), form.is_backward)
        if name == "deque":
            return opened_deque(self.bytes_at, held, form)
        elements = Run(self.bytes_at, *head(held, form), form.detail.size)
        return Backward(elements) if form.is_backward else elements

    def heads(self, elements, form, first, count):
        """What `open` needs of `count` arrays that are elements themselves, from `first` on."""
        if form.form in PLACED:
            return elements.places(first, count)
        held, size = elements.raw(first, count), form.size
        return [held[at * size:(at + 1) * size] for at in range(count)]

    def lengths(self, held, form):
        """How many elements an array has, and how many each of them has if it is one itself. That
        is None if they differ, if it cannot be told, and if they are arrays of arrays. Nothing else
        of the array is looked at."""
        self.spend()
        elements = self.open(held, form)
        length, inner = elements.length, form.detail
        if not form.levels or length == 0:
            return [length]
        if inner.detail is not None and inner.detail.form in ARRAYS:
            return [length, None]
        if inner.form not in INLINE and length > MAX_LENGTHS or form.form in WALKED:
            return [length, None]
        try:
            found = lengths_in(elements, inner)
        except (Broken, Unreadable):
            found = None
        return [length, found.pop() if found and len(found) == 1 else None]

    def longest(self, places, form):
        """How many elements the longest of all rows of an array has. `places` gives all of them,
        those that belong together at once, or None for too many. None if it cannot be told."""
        places = places()
        if form.form in INLINE:
            return form.count if places is None or any(rows.length for rows in places) else 0
        if places is None or sum([rows.length for rows in places]) > MAX_LENGTHS \
                or not all(map(is_near, places)):
            return None
        self.spend()
        longest = 0
        try:
            for rows in places:
                if rows.length:
                    found = lengths_in(rows, form)
                    if found is None:
                        return None
                    longest = max(longest, *found)
        except (Broken, Unreadable):
            return None
        return longest

    # One value as a text.

    def text(self, raw, form, most, at=None):
        """One value, in at most `most` characters. `at` is where it is, if that tells more than its
        bytes (`needs_place`)."""
        return cut(self.whole_text(raw, form, most, None, at), most)

    def whole_text(self, raw, form, room, aim, at):
        """One value. **What has no `room` is not looked at**, however deep it lies: the text has more
        characters than that then, and only so many of them count. What is cut at its left
        (`is_cut_before`) gets `aim` characters, or else the whole room."""
        aim = room if aim is None else aim
        name, detail = form.form, form.detail
        if name == "number":
            return str(struct.unpack("<" + detail, raw)[0])
        if name == "wide":
            return str(int.from_bytes(raw, "little", signed=detail))
        if name == "float":
            is_known = isinstance(detail, str)
            return "%g" % (struct.unpack("<" + detail, raw)[0] if is_known else detail(raw))
        if name == "bool":  # Any other number was never written by the program.
            return {0: "false", 1: "true"}.get(raw[0], str(raw[0]))
        if name == "char":
            return quoted(raw, "'")
        if name == "modint":
            return str(struct.unpack_from("<I", raw, detail)[0])
        if name in ("pair", "entry"):
            return self.record_text(raw, form, room, aim, at)
        if name == "text":
            start, length = text_head(raw)
            # No character has more than 4 bytes, so there is enough to be cut.
            length = min(length, 4 * room)
            if at is not None and at <= start and start + length <= at + len(raw):
                return quoted(raw[start - at:start - at + length], '"')  # A short one is in itself.
            return quoted(self.bytes_at(start, length), '"')
        # A container in a pair.
        self.spend()
        if name in PLACED and needs_place(form):
            raw = at
        elements = self.open(raw, form)
        length = elements.length
        before = "heap {" if form.is_heap else "{"
        if length == 0:
            return before + "}"
        if name == "bitset":
            shown = length if length <= aim else max(1, aim - 1)
            return (MORE if shown < length else "") + elements.digits(length - shown, shown)
        if form.look == "line":
            return drawn(elements.raw(0, min(length, room + 1)))
        # An element has 3 characters with its comma, or more.
        count = min(length, room // 3 + 1)
        if name == "bits" or detail.form in ("number", "bool"):
            return before + ", ".join(self.cells_of(elements, form, 0, count)) + "}"
        most = None
        if is_cut_before(detail):
            # At least two of them are there, if there are two.
            most = max(2, (aim - 2) // min(count, 2) - 2)
        size, text = detail.size, before
        # Mostly the first ones fill the room.
        for first, end in ((0, min(count, 8)), (min(count, 8), count)):
            if first == end or len(text) > room:
                break
            held = elements.raw(first, end - first)
            places = self.places_of(elements, detail, first, end - first)
            for index, place in enumerate(places):
                if first + index:
                    text += ", "
                if form.key is not None:
                    text += elements.name(first + index) + ": "
                if len(text) > room:
                    break
                one = held[index * size:(index + 1) * size]
                text += self.whole_text(one, detail, room - len(text), None, place) \
                    if most is None else self.text(one, detail, most, place)
        return text + "}"

    def places_of(self, elements, form, first, count):
        """Where these elements are, for `text`."""
        return elements.places(first, count) if needs_place(form) else [None] * count

    def record_text(self, raw, form, room, aim, at):
        """The members of a pair, one behind the other. What is cut at its left gets the room that the
        others leave, so they come first."""
        members = form.detail
        before, between, after = ("", ": ", "") if form.form == "entry" else ("(", ", ", ")")

        def member(place, inner, room, aim):
            return self.whole_text(raw[place:place + inner.size], inner, room, aim,
                                   None if at is None else at + place)

        if form.look is None:  # None of them is cut at its left.
            text = before
            for index, (place, inner) in enumerate(members):
                if index:
                    text += between
                if len(text) > room:  # Nobody will see it, as below.
                    break
                text += member(place, inner, room - len(text), None)
            return text + after
        texts = [""] * len(members)
        late = [is_cut_before(inner) for _, inner in members]
        waiting = sum(late)
        around = len(before + after) + 2 * (len(members) - 1)
        for index in sorted(range(len(members)), key=late.__getitem__):
            left = room - len(before) - 2 * index - sum(map(len, texts[:index]))
            if left < 0:  # Nobody will see it. The text is too long already, so it is cut.
                continue
            wanted = None
            if late[index]:
                wanted = max(2, (aim - around - sum(map(len, texts))) // waiting)
                waiting -= 1
            texts[index] = member(*members[index], left, wanted)
        return before + between.join(texts) + after

    def cells_of(self, elements, form, first, count, most=MAX_CELL_TEXT):
        """The texts of `count` elements of an array with this form."""
        if form.form == "bits":
            return list(elements.digits(first, count))
        element = form.detail
        size = element.size
        if count * size > MAX_PIECE:
            raise TooMuch
        held = elements.raw(first, count)
        if element.form == "number":
            numbers = struct.unpack("<%d%s" % (count, element.detail), held)
            return [str(number) for number in numbers]
        if element.form == "bool":  # As in a vector<bool>.
            return [str(byte) for byte in held]
        places = self.places_of(elements, element, first, count)
        return [self.text(held[at * size:(at + 1) * size], element, most, place)
                for at, place in enumerate(places)]

    # What atc gets of an array.

    def row(self, held, form, asked):
        """An array with one dimension."""
        elements = self.open(held, form)
        length = elements.length
        first, count = part(length, asked.column, self.view.columns)
        self.spend(cells=count)
        told = {"kind": form.show, "length": length, "first": first, "cells": []}
        try:
            told["cells"] = self.cells_of(elements, form, first, count)
        except Absent as error:
            told["missing"] = error.why
        return {"row": told}

    def line(self, held, form, asked):
        """One whose elements are characters without anything between them."""
        elements = self.open(held, form)
        length = elements.length
        first, count = part(length, asked.column, self.view.board, form.form == "bitset")
        self.spend()
        text = characters_of(elements, form, first, count)
        return {"line": {"length": length, "first": first, "text": text}}

    def table(self, held, form, asked):
        """An array with 2 dimensions or more: its innermost rows, one below the other. One of
        strings has a string in each row."""
        total, whole, first, heads, places = self.rows(held, form, asked.row, asked.rows)
        row = form.row
        if self.is_seen:
            seen = self.view.seen[self.key]
            self.seen_rows = range(seen.start - first, seen.stop - first)
        else:
            self.seen_rows = range(0)
        found, lengths = [], []
        for indices, held in heads:
            elements = held
            if held is not NOTHING and not isinstance(held, Absent):
                try:
                    elements = self.open(held, row)
                except Broken:
                    elements = None
            found.append((indices, elements))
            if is_there(elements):
                lengths.append(elements.length)
        # Nobody has to look for the longest one again if all of them are here.
        longest = self.longest(places, row) if len(lengths) < total else None
        if longest is None:
            longest = max(lengths, default=0)
            is_missing = any(isinstance(row, Absent) for _, row in found)
            if is_missing and asked.column is not None and asked.column < MAX_BYTES:
                # It can be longer than the others, so the screen stays where it is. Whoever asks from
                # further on wants the end of an array that is not known yet.
                longest = max(longest, asked.column + (
                    self.view.board if form.look == "board" else self.view.columns))
        shape = {"total": total, "whole": whole, "first": first}
        if form.look == "board":
            return {"board": {**shape, **self.board_rows(found, row, asked.column, longest)}}
        rows = self.table_rows(found, row, asked.column, longest)
        return {"table": {"kind": row.show, "array": {**shape, **rows}}}

    # Rows keep their places when they are moved, so a short one may have no elements in the part
    # that is read. That ends with the longest row of the whole array, if it is known, so that it is
    # the same from every row on.

    def columns_of(self, form, column, most, longest):
        column, columns = part(longest, column, most, form.form == "bitset")
        return {"longest": longest, "column": column, "columns": columns}

    def table_rows(self, found, form, column, longest):
        most = self.view.columns
        read = self.columns_of(form, column, most, longest)
        column = read["column"]
        self.spend(cells=elements_from(found, column, most))
        return {**read, "rows": self.contents(found, form, column, most, self.cells_of, [])}

    def board_rows(self, found, form, column, longest):
        most = self.view.board
        read = self.columns_of(form, column, most, longest)
        column = read["column"]
        # Every character takes a byte of the message at least. What has too many of them is not
        # read, so that the time is there for the others.
        if self.room < elements_from(found, column, most):
            raise TooMuch
        return {**read, "rows": self.contents(found, form, column, most, characters_of, "")}

    def contents(self, found, form, column, most, cells, nothing):
        """The rows with the part that is read, those on the screen first. One that is not there
        leaves the others. `nothing` is what `cells` gives of a row without elements there."""
        rows = [None] * len(found)
        for at in sorted(range(len(found)), key=lambda at: at not in self.seen_rows):
            indices, row = found[at]
            rows[at] = told = {"at": indices, "content": None}
            if isinstance(row, Absent):
                told["missing"] = row.why
            elif row is not None:
                self.spend()
                self.is_seen = at in self.seen_rows
                count = max(0, min(most, row.length - column))
                try:
                    told["content"] = {
                        "length": row.length,
                        "cells": cells(row, form, column, count) if count else nothing}
                except Absent as error:
                    told["missing"] = error.why
                except (Broken, Unreadable):
                    pass
        return rows

    def rows(self, held, form, first, most):
        """The innermost rows of an array with 2 dimensions or more: how many there are, whether
        that is all of them, the first one that is read, for each one that is read its indices and
        what `open` needs, and all of them for `longest`.

        How many rows lie in an array of C is known without a look at it, so only the other ones are
        dimensions here, each with the `lengths` of those that lie in its elements."""
        (_, lengths), *deeper = form.levels
        row = form.row
        inner = [kind for kind, _ in deeper] + [row]
        outer = self.open(held, form)
        elements = flat(outer, lengths, inner[0])
        if not deeper:
            total = elements.length
            first, count = part(total, first, most)
            try:
                heads = self.heads(elements, row, first, count)
            except Absent as error:  # Nobody knows their keys either.
                nameless = (None,) * (1 + len(lengths))
                return total, True, first, [(nameless, error)] * count, lambda: None
            heads = [(named([(outer, split(at, lengths))]), held)
                     for at, held in enumerate(heads, first)]
            return total, True, first, heads, lambda: [elements]
        groups, whole, has_key = [Group([], outer, elements)], True, False
        for at, (kind, within) in enumerate(deeper[:-1]):
            has_key = has_key or form.levels[at][0].key is not None
            below = []
            for group in groups:
                if group.outer is None:
                    below.append(group)
                    continue
                children = self.children(group.elements, kind)
                below += [Group(group.path + [(group.outer, split(index, lengths))], child,
                                flat(child, within, inner[at + 1]))
                          for index, child in enumerate(children)]
                is_whole = len(children) == group.elements.length
                whole = whole and is_whole
                if has_key and not (children and is_whole):
                    below.append(Group(group.path, is_whole=is_whole))
            groups, lengths = below, within
        return self.chosen_rows(groups, lengths, form, first, most, whole)

    def countable(self, elements):
        """How many of these elements are looked at to count the rows in them. All of them, but of a
        large container of nodes only the near ones: nobody goes through all of it for that."""
        steps = elements.outer if isinstance(elements, Flat) else elements
        if not isinstance(steps, Steps) or steps.length <= SMALL:
            return elements.length
        return SMALL * (elements.length // steps.length)

    def children(self, elements, form):
        """Opens every one of the containers that are these elements."""
        count, size = self.countable(elements), form.size
        each = 1 if form.form == "vector" else OPEN_WEIGHT
        self.spend(counted=count * each + elements.pieces * PIECE_WEIGHT)
        if form.form in PLACED:
            return [self.open(place, form) for place in elements.places(0, count)]
        held = elements.raw(0, count)
        found = []
        for first in range(0, count, CLOCK_EVERY):
            self.spend()
            found += [self.open(held[at * size:(at + 1) * size], form)
                      for at in range(first, min(count, first + CLOCK_EVERY))]
        return found

    def chosen_rows(self, groups, lengths, form, first, most, whole):
        """The rows from `first` on, which lie in the containers that are the elements of `groups`.
        Only those are told apart: there can be 100,000 arrays above them, so the others are only
        counted.

        **No key of a map is left out**: one without any row gets one of its own."""
        (inner, within), row = form.levels[-1], form.row
        each = math.prod(within)  # So many rows are in each element of a container.
        sort = Vectors if inner.form == "vector" else Deques
        for at, group in enumerate(groups):
            if group.outer is None:
                continue
            elements = group.elements
            count = self.countable(elements)
            try:
                self.spend(counted=count * inner.size // 24 + elements.pieces * PIECE_WEIGHT)
            except TooMuch:
                if not at:
                    raise
                groups[at:] = [Group(group.path, is_whole=False)]
                whole = False
                break
            held = Walks(self, elements, count, inner) if inner.form in WALKED \
                else sort(self.bytes_at, elements.raw(0, count), inner)
            group.count_rows(held, each, math.prod(lengths), count == elements.length)
            whole = whole and group.is_whole
        mark_keys(groups)
        total = sum([group.rows for group in groups])
        first, most = part(total, first, most)
        found = []
        before = 0  # The rows of the arrays that were passed.
        for group in groups:
            held, rows = group.held, group.rows
            if not rows or before + rows <= first or len(found) >= most:
                before += rows
                continue
            if group.key is not None:
                found.append((group.key, held))
                before += rows
                continue
            at, here = held.near(rows // each, (first - before) // each) if group.sizes is None \
                else (0, 0)
            here = before + here * each
            some = 16  # Mostly the first ones are enough.
            while at < held.count and len(found) < most:
                end = min(held.count, at + some)
                self.spend(counted=(end - at) * held.weight)
                sizes = [length * each for length in held.lengths(at, end)] \
                    if group.sizes is None else group.sizes[at:end]
                if here + sum(sizes) <= first:
                    here += sum(sizes)
                    sizes = []
                for index, size in enumerate(sizes, at):
                    if size and here + size > first and len(found) < most:
                        place = split(index, lengths)
                        if index in group.bare:
                            found.append((group.path + [(group.outer, place[:1])], NOTHING))
                            here += size
                            continue
                        skipped = max(0, first - here)
                        taken = min(size - skipped, most - len(found))
                        child = held.open(index)
                        place = group.path + [(group.outer, place)]
                        try:
                            heads = self.heads(flat(child, within, row), row, skipped, taken)
                        except Absent as error:
                            found += [(place, error)] * taken
                        else:
                            found += [(place + [(child, split(index, within))], head)
                                      for index, head in enumerate(heads, skipped)]
                    here += size
                at, some = end, min(some * 4, CLOCK_EVERY)
            before += rows
        depth = sum([1 + len(lengths) for _, lengths in form.levels])
        found = [(name + (None,) * (depth - len(name)), head)
                 for name, head in ((named(path), head) for path, head in found)]

        def places():
            there = [group.held for group in groups if group.outer and not group.key]
            if sum([held.count for held in there]) > MAX_LENGTH_PLACES:
                return None
            try:
                return [flat(held.open(at), within, row)
                        for held in there for at in range(held.count)]
            except Broken:
                return None

        return total, whole, first, found, places


class Group:
    """One array whose elements are containers, in a table with 3 dimensions or more. `path` leads to
    it: every array above it, and the indices of what lies in that. Without `outer` nothing is here,
    or nothing that somebody counted (`is_whole`)."""
    __slots__ = ("path", "outer", "elements", "is_whole", "held", "rows", "sizes", "bare", "key")

    def __init__(self, path, outer=None, elements=None, is_whole=True):
        self.path, self.outer, self.elements, self.is_whole = path, outer, elements, is_whole
        self.held, self.rows = None, 0
        # How many rows each element has, if somebody had to look, and those that have only the row of
        # a key without any.
        self.sizes, self.bare = None, set()
        # The path to a key if all that is here is the row of that, which is `held` then.
        self.key = None

    def count_rows(self, held, each, several, is_whole):
        """`held` has the elements, with `each` rows for each element of those. `several` of them
        belong to one index of the array."""
        self.held, self.is_whole = held, is_whole
        self.rows = held.length() * each
        if has_keys(self.outer):
            self.sizes = sizes = [length * each for length in held.lengths(0, held.count)]
            for at in range(0, len(sizes), several):
                if not any(sizes[at:at + several]):
                    sizes[at] = 1
                    self.rows += 1
                    self.bare.add(at)


def has_keys(elements):
    return isinstance(elements, Steps) and elements.form.key is not None


def mark_keys(groups):
    """A row for every key on the way to these that has none, the innermost ones first. Whether it has
    none is only known if all of it was counted."""
    for depth in reversed(range(max([len(group.path) for group in groups], default=0))):
        at = 0
        while at < len(groups):
            path, end = groups[at].path, at + 1
            if len(path) <= depth or not has_keys(path[depth][0]):
                at = end
                continue
            outer, (index, *_) = path[depth]
            while end < len(groups) and len(groups[end].path) > depth \
                    and groups[end].path[depth][0] is outer \
                    and groups[end].path[depth][1][0] == index:
                end += 1
            here = groups[at:end]
            if not any([group.rows for group in here]):
                first, is_whole = here[0], all([group.is_whole for group in here])
                first.rows, first.key = 1, path[:depth] + [(outer, (index,))]
                first.held = NOTHING if is_whole else Absent("limitExceeded")
            at = end


def named(path):
    """What stands before a row: an index for each dimension, or the key of a map."""
    found = ()
    for outer, (first, *others) in path:
        found += (outer.name(first) if isinstance(outer, Steps) else first, *others)
    return found


def needs_place(form):
    """Whether where a value is tells more than its bytes: the nodes of a tree lead back to it, and a
    short string has its characters in itself."""
    if form.form in ("pair", "entry"):
        return any(needs_place(inner) for _, inner in form.detail)
    return form.form in WALKED + ("text",) \
        or form.form in INLINE and form.detail is not None and needs_place(form.detail)


def is_there(row):
    return row is not None and not isinstance(row, Absent)


def elements_from(found, column, most):
    """How many elements these rows have from `column` on, at most `most` of each."""
    return sum([max(0, min(most, row.length - column)) for _, row in found if is_there(row)])


def characters_of(elements, form, first, count):
    """The part of a row that has a character for each element."""
    if form.form == "bitset":
        return elements.digits(first, count)
    return drawn(elements.raw(first, count))


def is_cut_before(form):
    """What does not fit of it is left out at its left, where the high bits are."""
    if form.form in ARRAYS:
        return form.form == "bitset" or form.detail is not None and is_cut_before(form.detail)
    return form.form in ("pair", "entry") and form.look is not None


# ---------------------------------------------------------------------------------------------
# The message.

# The form of a variable that only the program knows, at every stop anew.
CHANGING = "changing"


def is_array(form):
    return form == CHANGING or form is not None and form.form in ARRAYS


def holds_array(form):
    """Whether it is an array or has one in it, so that nobody knows how long it takes."""
    return is_array(form) or form is not None and form.form == "pair" \
        and any(holds_array(inner) for _, inner in form.detail)


# As long as any other word that stands for a value.
LIMIT_EXCEEDED = '"limitExceeded"'


def shown(function, key, known, reader):
    """The value for the message, with its marks."""
    try:
        form = known.form
        if form is None:
            return '"unreadable"'
        address = None
        if form == CHANGING or form.form != "other":
            address, form = function.locate(known)
        if form.form == "other":
            return '"unsupported"'
        return reader.told(address, form, key)
    except Absent as error:
        if error.why != "coming":
            return LIMIT_EXCEEDED
        return '{"coming":"%s"}' % ("array" if is_array(form) else "one")
    except TooMuch:
        return LIMIT_EXCEEDED
    except Exception:  # noqa: BLE001 - the others are shown all the same
        return '"unreadable"'


def told(function, view, shown):
    """The function for the message, with the values in `shown`. One that is folded only tells
    how many variables it has."""
    is_folded = function.key in view.folded
    variables = [] if is_folded else [
        '{"key":%s,"block":%s,"name":%s,"value":%s}' % (
            dumps(key), dumps(block), dumps(cut(known.name, MAX_NAME)),
            shown.get(key, LIMIT_EXCEEDED))
        for key, block, known in function.variables]
    return '{"key":%s,"name":%s,"main":%s,"folded":%s,"variables":[%s]}' % (
        dumps(function.key), dumps(cut(function.name, MAX_NAME)), dumps(function.is_main),
        dumps(len(function.variables) if is_folded else None), ",".join(variables))


class Known:
    """What was found out about the nodes of the program, which is true **as long as nothing changes
    its memory**: whoever reads takes a new one after every stop and every change, so nothing of this
    is ever old. Also what the last answer did not have yet, which comes in pieces."""

    def __init__(self):
        self.walks = {}  # By the place and the layout of the container. Those used last are last.
        self.used = []  # Those that the last answer needed. Nobody goes on with others.
        self.kept = 0  # How many bytes all others take.
        self.answers = 0
        # Containers of which something was shown at this stop before it turned out to be wrong, and
        # those where there was no time to find that out. Nobody sees that again before the next
        # stop, or before all of it was looked at.
        self.wrong, self.unsure = set(), set()
        # How long GDB went to far nodes at this stop, and to near ones for this view.
        self.worked = self.worked_near = 0.0
        # The last answer, and for each of its variables the walks in it, what it waits for (a walk,
        # how many nodes, and its `Reader.rank`), and whether something of that came.
        self.functions = self.view = self.of = None
        self.texts, self.uses, self.waiting, self.got = {}, {}, {}, set()
        self.stale = set()  # Those with something that does not count any more.
        self.checks = {}  # Walks that are shown before their end is known: whether on the screen.
        self.told_at = 0.0

    def again(self):
        """For the same stop, after its memory was changed."""
        known = Known()
        known.worked = self.worked
        known.wrong, known.unsure = set(self.wrong), set(self.unsure)
        for at, walk in self.walks.items():
            known.mark(at, walk)
        return known

    def mark(self, at, walk):
        """Somebody may have seen something of it that he must not see again."""
        if walk.end == "unreadable":
            self.wrong.add(at)
        elif walk.is_unsure:
            self.unsure.add(at)

    def walk_at(self, read, address, form):
        at = (address, form.form, *form.nodes[:-1])
        walk = self.walks.get(at)
        if walk is None:
            walk = self.walks[at] = WALKS[form.form](read, address, form)
            walk.is_unsure = at in self.unsure
            if at in self.wrong:
                walk.fail()
        elif walk.turn != self.answers:
            self.kept -= walk.weight()
            self.walks[at] = self.walks.pop(at)
        if walk.turn != self.answers:
            walk.turn = self.answers
            self.used.append(walk)
        return walk

    def drop(self):
        """What the last answer did not need goes, the oldest first, as far as it is too much."""
        while self.kept > MAX_KEPT or len(self.walks) - len(self.used) > MAX_WALKS:
            at = next(iter(self.walks))
            walk = self.walks.pop(at)
            self.kept -= walk.weight()
            self.mark(at, walk)

    def is_over(self, needed):
        """Whether there is no time left to go so far."""
        if needed <= SMALL:
            return self.worked_near > NEAR_SECONDS
        return self.worked > MAX_SECONDS

    def spoil(self, walk, key=None):
        """It turned out to be wrong, so whoever shows something of it is read again. `key` is read
        already."""
        self.stale.update([it for it, walks in self.uses.items() if walk in walks and it != key])

    def doubt(self):
        """There is no time to find out whether these are right, so they are not shown any longer."""
        for walk in self.checks:
            walk.is_unsure = True
            self.spoil(walk)
        self.checks = {}

    def answer(self, layer, view, of):
        """The message with what atc asked for of the variables at this stop."""
        self.functions, self.view, self.of = layer.functions(), view, of
        self.texts, self.uses, self.waiting, self.got = {}, {}, {}, set()
        self.stale, self.checks = set(), {}
        self.worked_near = 0.0
        self.kept += sum([walk.weight() for walk in self.used])
        self.used = []
        self.answers += 1
        line = self.read(layer, time.perf_counter() + WALK_SECONDS)
        self.drop()
        return line

    def read(self, layer, walk_until):
        """The message. What has a text already is not read again."""
        (functions, is_cut), view = self.functions, self.view

        def message(values):
            texts = ",".join(told(function, view, values) for function in functions)
            return '{"values":{"of":%s,"values":{"tooDeep":%s,"functions":[%s]}}}\n' % (
                dumps(self.of), dumps(is_cut), texts)

        order = [(function, key, known) for function in functions if function.key not in view.folded
                 for key, _, known in function.variables if key not in self.texts]
        # What atc wants first is read whatever comes before it. Otherwise nobody could ever see an
        # array behind others that reach the limit. A small value takes no time, and `i` has to be
        # there however many arrays there are: also if they are in a pair. The order of the screen is
        # another one (`told`).
        rank = {key: at for at, key in enumerate(view.order)}
        order.sort(key=lambda it: (holds_array(it[2].form), rank.get(it[1], len(rank))))
        # What the functions have is looked for once, so its time does not count.
        reader = Reader(layer.read, self, time.perf_counter() + layer.seconds, walk_until,
                        MAX_LINE - len(message(self.texts)))
        # Everything that is near comes before what is far, so that the start of one container never
        # waits for the end of another one.
        left, taken = [(0, it) for it in order], {}
        for most in (MAX_COLUMNS, SMALL, MAX_NODES):
            later = []
            for needed, it in left:
                if needed > most:
                    later.append((needed, it))
                    continue
                function, key, known = it
                self.waiting.pop(key, None)
                self.uses.pop(key, None)
                # What was told of it is told anew.
                room, cells = taken.pop(key, (0, 0))
                reader.room += room
                reader.cells += cells
                before = reader.room, reader.cells
                reader.most, reader.put_off = most, None
                self.texts[key] = shown(function, key, known, reader)
                if reader.put_off is not None:
                    taken[key] = before[0] - reader.room, before[1] - reader.cells
                    later.append((reader.put_off, it))
            left = later
            if not left or time.perf_counter() >= walk_until:
                break
        line = message(self.texts)
        self.told_at = time.perf_counter()
        return line

    def is_waiting(self):
        """Whether `go_on` has something to do."""
        return bool(self.waiting or self.checks or self.stale)

    def go_on(self, layer, seconds):
        """A piece of what is missing. Returns a message if a variable has another value now, or will
        not get one."""
        start = time.perf_counter()
        if not self.ready():
            self.work(layer.read, start + seconds)
            if time.perf_counter() > start + seconds / 2:
                return None  # The message takes time as well.
        ready = self.ready()
        if not ready:
            return None
        for key in ready:
            del self.texts[key]
        self.got.difference_update(ready)
        self.stale.difference_update(ready)
        return self.read(layer, start + seconds)

    def work(self, read, until):
        """Goes on with the walks. What is on the screen comes first: what is not there yet, and then
        whether the rest of what is shown fits to it. Of the variables, one that needs less never
        waits for one that needs more."""
        self.checks = {walk: is_seen for walk, is_seen in self.checks.items() if walk.end is None}
        tasks = [(1 if is_seen else 3, 0, None, walk, walk.total)
                 for walk, is_seen in self.checks.items()]
        for key, them in self.waiting.items():
            them = [it for it in them if self.can_go(*it)]
            left = sum([needed - len(walk.nodes) for walk, needed, _ in them])
            tasks += [(rank, left, key, walk, needed) for walk, needed, rank in them]
        tasks.sort(key=lambda it: it[:2])
        for _, _, key, walk, needed in tasks:
            start = time.perf_counter()
            if start >= until:
                break
            if not self.can_go(walk, needed):
                continue
            walk.go(read, needed, until)
            worked = time.perf_counter() - start
            if needed <= SMALL:
                self.worked_near += worked
            else:
                self.worked += worked
            if walk.end == "unreadable":
                self.spoil(walk)
            if key is not None and not self.can_go(walk, needed):
                self.got.add(key)
        if self.is_over(SMALL):
            self.doubt()

    def can_go(self, walk, needed, _=None):
        return walk.end is None and len(walk.nodes) < needed and not self.is_over(needed)

    def ready(self):
        """The variables that are read again: nothing is waited for any more, or something does not
        count any more, or a row is there. Nobody tells of every single row."""
        ready = {key for key, them in self.waiting.items()
                 if not any(self.can_go(*it) for it in them)}
        ready |= self.stale
        if time.perf_counter() >= self.told_at + PART_SECONDS:
            ready |= self.got & self.waiting.keys()
        return ready


# ---------------------------------------------------------------------------------------------
# What atc asks for.

# Which part of an array atc wants: so many rows from `row` on, and each from `column` on. That is
# None as long as nobody moved it to the side (`part`).
Part = collections.namedtuple("Part", "row rows column")


class View:
    """What atc asks for at the moment (`ViewMessage` in `values.rs`)."""

    def __init__(self, line):
        told = json.loads(line)

        def size(number, most):
            return max(1, min(most, int(number)))

        self.number = int(told["view"])
        self.is_visible = told["visible"] is True
        self.order = told["order"]  # What is read first.
        # The variables on the screen, and which rows of them. Nobody goes far for any other one.
        self.seen = {key: range(int(row), int(row) + int(rows))
                     for key, (row, rows) in told.get("seen", {}).items()}
        self.folded = set(told["folded"])  # The functions and the arrays that only tell their size.
        self.parts = {
            key: Part(max(0, int(row)), size(rows, MAX_ROWS),
                      None if column is None else max(0, int(column)))
            for key, (row, rows, column) in told["parts"].items()}
        self.part = Part(0, size(told["rows"], MAX_ROWS), None)  # Of every other array.
        self.columns = size(told["columns"], MAX_COLUMNS)
        self.board = size(told["board"], MAX_WIDTH)
        self.text = size(told["text"], MAX_WIDTH)
