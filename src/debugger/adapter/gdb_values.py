"""The variables of the program, read at every stop for the screen of atc.

The launch hook starts this in GDB as the last thing before its mark (`start_values` in
`gdb_launch.py`). The check of the program and its end never depend on it: whatever fails here ends
at most the variables on the screen, and the program is debugged as without them.

atc makes two pipes for each run (`values_pipe.rs`). Through `view` it says which part of each array
it wants, and through `values` it hears of every stop and, as long as something is visible, of the
variables with these parts. One line of JSON is one message; `values.rs` has the form of both.

- The values are read by GDB's own thread only, from the memory of the program. No printer and no
  function of the program is called, so nothing of the program runs for it, and the containers of
  libstdc++ are known by the places of their members (GCC, 64 bits).
- Every reading has a limit for its time and for what it takes, so that a step and a Stop never wait
  for a large array. What does not fit is told apart from what cannot be read, and atc says what is
  read first.
- Each pipe has a thread of its own, which waits while atc does not read or write. GDB never does.
- Every reading gives one answer, also if it fails, with the number of the stop and of the view that
  it is for, so that atc never takes an old one for a new one.
"""
import array
import bisect
import collections
import json
import math
import os
import struct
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
# The most elements of arrays that one reading gives. Characters without anything between them do
# not count.
MAX_CELLS = 32000
# The most that a view gets of one array, whatever atc asks for.
MAX_ROWS = 1000
MAX_COLUMNS = 200
MAX_WIDTH = 1000
# The most characters of one element of an array.
MAX_CELL_TEXT = 24
# The most arrays that are looked through to count the rows of one with 3 dimensions or more. What
# takes longer than to count a vector counts as several of them: each piece of a deque has a place
# of its own, and every deque that lies above other containers is opened.
MAX_COUNTED = 400000
PIECE_WEIGHT = 60
OPEN_WEIGHT = 60
# The same for each deque that lies before the rows that are read, if they differ in length.
PASS_WEIGHT = 12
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


class Broken(Exception):
    """The memory does not hold what the type says: nothing was constructed there yet, or it was
    destroyed already."""


class TooMuch(Exception):
    """The limit of the reading is reached."""


# ---------------------------------------------------------------------------------------------
# Types.

# How a value is read: `form` is one of the names below, `size` its bytes in memory, `show` what atc
# is told that it is (`Kind` in `values.rs`), and `detail` depends on `form`.
#
#   number, float      the format of `struct`, or the type for GDB where `struct` has none
#   wide               whether it is signed (128 bits)
#   bool, char, text   None
#   modint             the place of its value
#   pair               (place, form) of both members. `look` is `late` if there is something in it
#                      that is cut at its left (`is_cut_before`)
#   vector, deque      the form of its elements
#   array              the same: an array of C, or a `std::array`
#   bits               None (`vector<bool>`)
#   bitset             None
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
Form = collections.namedtuple(
    "Form", "form size show detail count is_backward is_heap look levels row marks",
    defaults=(0, False, False, None, (), None, ""))

INTEGERS = {
    (1, True): "b", (1, False): "B", (2, True): "h", (2, False): "H",
    (4, True): "i", (4, False): "I", (8, True): "q", (8, False): "Q",
}
FLOATS = {4: "f", 8: "d"}
MODINTS = ("atcoder::static_modint<", "atcoder::dynamic_modint<")
ADAPTERS = ("std::queue<", "std::stack<", "std::priority_queue<")

REFERENCES = (gdb.TYPE_CODE_REF, gdb.TYPE_CODE_RVALUE_REF)
ARRAYS = ("vector", "bits", "array", "deque", "bitset")
# The elements are where the array itself is, and its type tells how many there are.
INLINE = ("array", "bitset")

forms = {}


def form_of(kind):
    """The form of a type. Only a name that no other type of the program can have stands for it: two
    lambdas of a function are called the same, and so are two classes in it. The length of an array
    can be another one at every stop."""
    kind = kind.unqualified().strip_typedefs()
    if kind.code == gdb.TYPE_CODE_ARRAY:
        return make_array_form(kind)
    name = kind.name or str(kind)
    form = forms.get(name)
    if form is None:
        form = make_form(kind, kind.name or "")
        if ")" not in name:
            forms[name] = form
    return form


def make_form(kind, name):
    code, size = kind.code, kind.sizeof
    if code == gdb.TYPE_CODE_BOOL and size == 1:
        return Form("bool", 1, "bool", None)
    if size == 1 and (code == gdb.TYPE_CODE_CHAR or code == gdb.TYPE_CODE_INT and name == "char"):
        return Form("char", 1, "character", None)
    if code == gdb.TYPE_CODE_INT:
        if size == 16:
            return Form("wide", 16, "number", kind.is_signed)
        if (size, kind.is_signed) in INTEGERS:
            return Form("number", size, "number", INTEGERS[size, kind.is_signed])
    if code == gdb.TYPE_CODE_FLT:
        return Form("float", size, "number", FLOATS.get(size, kind))
    if code == gdb.TYPE_CODE_STRUCT:
        try:
            made = make_class_form(kind, name)
        except (KeyError, RuntimeError, gdb.error):  # Not the class that the name says.
            made = None
        if made is not None:
            return shaped(made) if made.form in ARRAYS else made
    return Form("other", size, "", None)


def make_class_form(kind, name):
    size = kind.sizeof
    if name.startswith("std::vector<"):
        element = form_of(kind.template_argument(0))
        # A vector<bool> has a packed form of its own.
        if element.form == "bool":
            return Form("bits", size, "bool", None) if size == 40 else None
        if element.form == "other" or size != 24:
            return None
        return Form("vector", size, element.show, element)
    if name.startswith("std::__cxx11::basic_string<char,") and size == 32:
        return Form("text", size, "text", None)
    if name.startswith("std::pair<"):
        members = [member(kind, "first"), member(kind, "second")]
        if any(form.form == "other" for _, form in members):
            return None
        look = "late" if any(is_cut_before(form) for _, form in members) else None
        return Form("pair", size, "pair", members, look=look)
    if name.startswith("std::array<"):
        element, count = form_of(kind.template_argument(0)), int(kind.template_argument(1))
        # One without elements has a byte all the same.
        if element.form == "other" or count and size != count * element.size:
            return None
        return Form("array", size, element.show, element, count)
    if name.startswith("std::deque<"):
        element = form_of(kind.template_argument(0))
        if element.form == "other" or size != 80:
            return None
        return Form("deque", size, element.show, element)
    if name.startswith("std::bitset<"):
        count = int(kind.template_argument(0))
        # Its words have 32 or 64 bits.
        if count and not 0 <= size * 8 - count < 64:
            return None
        return Form("bitset", size, "bool", None, count)
    if name.startswith(ADAPTERS):
        place, held = member(kind, "c")
        if place != 0 or held.form not in ("vector", "deque", "bits"):
            return None
        return held._replace(size=size, is_backward=name.startswith("std::stack<"),
                             is_heap=name.startswith("std::priority_queue<"))
    if name.startswith(MODINTS):
        place, form = member(kind, "_v")
        return Form("modint", size, "number", place) if form == INT32 else None
    return None


def make_array_form(kind):
    """An array of C. The program can tell its length only when it is made, as in `int a[n]`, and
    until then that is anything."""
    element = form_of(kind.target())
    if element.form == "other":
        return Form("other", kind.sizeof, "", None)
    first, last = kind.range()
    count = last - first + 1
    if count < 0 or count * element.size > MAX_BYTES:
        raise Broken
    return shaped(Form("array", count * element.size, element.show, element, count))


INT32 = Form("number", 4, "number", "I")


def member(kind, name):
    """The place and the form of a member."""
    for field in kind.fields():
        if field.name == name:
            return field.bitpos // 8, form_of(field.type)
    raise KeyError(name)


def shaped(form):
    """`form` with everything that follows from the dimensions of the array."""
    def has_arrays(form):
        return form.detail is not None and form.detail.form in ARRAYS

    levels, row = [], form
    if form.detail is not None and form.detail.form == "text":
        levels, row = [(form, ())], form.detail
    while row.form in ARRAYS and has_arrays(row):
        outer, row, lengths = row, row.detail, []
        while row.form == "array" and has_arrays(row):
            lengths.append(row.count)
            row = row.detail
        levels.append((outer, tuple(lengths)))
    if levels:
        has_characters = row.form in ("text", "bitset") or row.detail is not None \
            and row.detail.form == "char"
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
    text = "".join(escaped(character, quote) for character in raw.decode("utf-8", "replace"))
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


def flat(elements, lengths, form):
    """What lies in the `array`s that are the elements. They have these `lengths`, each one lies in
    the one before, and there is something of `form` in the last one."""
    if not lengths:
        return elements
    each = math.prod(lengths)
    if isinstance(elements, Run):
        return Run(elements.take, elements.start, elements.length * each, form.size)
    return Flat(elements.take, elements, each, form.size)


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
    """One reading. `view` is what atc asked for, and `room` how many bytes of the message are left
    for the values."""

    def __init__(self, view, deadline, room):
        self.view = view
        self.deadline = deadline
        self.room = room
        self.cells = MAX_CELLS
        self.counted = MAX_COUNTED
        self.memory = gdb.selected_inferior()

    def bytes_at(self, address, size):
        return bytes(self.memory.read_memory(address, size)) if size else b""

    def spend(self, cells=0, counted=0):
        """What does not fit takes nothing, so that something smaller after it still does."""
        if cells > self.cells or counted > self.counted or time.perf_counter() > self.deadline:
            raise TooMuch
        self.cells -= cells
        self.counted -= counted

    def told(self, address, form, key):
        """The value at `address` for the message. Every value is measured on its own, so that one
        with long texts leaves the others their place."""
        cells = self.cells
        try:
            text = self.variable(address, form, key)
            if len(text) > self.room:
                raise TooMuch
        except TooMuch:
            self.cells = cells
            raise
        self.room -= len(text)
        return text

    def variable(self, address, form, key):
        """The value at `address` as atc gets it (`Shown` in `values.rs`), with its marks."""
        if form.form not in ARRAYS:
            raw = self.piece(address, form.size)
            self.spend()
            return dumps({"one": {"kind": form.show, "text": self.text(raw, form, self.view.text)}})
        # Of what lies in itself, only the part that is visible is read.
        held = address if form.form in INLINE else self.bytes_at(address, form.size)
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

    # What an array has in it. `held` is what is known of the array: where it is if it has its
    # elements in itself (`INLINE`), and otherwise its own bytes. In a pair, all of it was read, and
    # `held` has the bytes of both.

    def open(self, held, form):
        """The elements of an array, or the characters of a string."""
        name = form.form
        if name in INLINE:
            take, start = self.bytes_at, held
            if isinstance(held, bytes):
                take, start = lambda at, size: held[at:at + size], 0
            if name == "bitset":  # The screen has its last bit first.
                return Bits(take, start, form.count, True)
            return Run(take, start, form.count, form.detail.size)
        if name == "text":
            return Run(self.bytes_at, *self.text_head(held), 1)
        if name == "bits":
            return Bits(self.bytes_at, *self.head(held, form), form.is_backward)
        if name == "deque":
            return opened_deque(self.bytes_at, held, form)
        elements = Run(self.bytes_at, *self.head(held, form), form.detail.size)
        return Backward(elements) if form.is_backward else elements

    def text_head(self, raw):
        start, length = struct.unpack_from("<2Q", raw)
        if length > MAX_BYTES:
            raise Broken
        return start, length

    def head(self, raw, form):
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

    def heads(self, elements, form, first, count):
        """What `open` needs of `count` arrays that are elements themselves, from `first` on."""
        if form.form in INLINE:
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
        if inner is None or inner.form not in ARRAYS + ("text",) or length == 0:
            return [length]
        if inner.detail is not None and inner.detail.form in ARRAYS:
            return [length, None]
        if inner.form not in INLINE and length > MAX_LENGTHS:
            return [length, None]
        try:
            found = self.lengths_in(elements, inner)
        except (Broken, gdb.MemoryError):
            found = None
        return [length, found.pop() if found and len(found) == 1 else None]

    def lengths_in(self, elements, form):
        """How many elements the rows have that are these elements, each number once. None if the
        memory of one of them holds no row."""
        if form.form in INLINE:
            return {form.count}
        words, width = array.array("Q", elements.all()), form.size // 8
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

    def longest(self, places, form):
        """How many elements the longest of all rows of an array has. `places` gives all of them,
        those that belong together at once, or None for too many. None if it cannot be told."""
        places = places()
        if form.form in INLINE:
            return form.count if places is None or any(rows.length for rows in places) else 0
        if places is None or sum([rows.length for rows in places]) > MAX_LENGTHS:
            return None
        self.spend()
        longest = 0
        try:
            for rows in places:
                if rows.length:
                    found = self.lengths_in(rows, form)
                    if found is None:
                        return None
                    longest = max(longest, *found)
        except (Broken, gdb.MemoryError):
            return None
        return longest

    # One value as a text.

    def text(self, raw, form, most):
        """One value, in at most `most` characters."""
        return cut(self.whole_text(raw, form, most), most)

    def whole_text(self, raw, form, most):
        name, detail = form.form, form.detail
        if name == "number":
            return str(struct.unpack("<" + detail, raw)[0])
        if name == "wide":
            return str(int.from_bytes(raw, "little", signed=detail))
        if name == "float":
            is_known = isinstance(detail, str)
            return "%g" % (struct.unpack("<" + detail, raw)[0] if is_known
                           else float(gdb.Value(raw, detail)))
        if name == "bool":  # Any other number was never written by the program.
            return {0: "false", 1: "true"}.get(raw[0], str(raw[0]))
        if name == "char":
            return quoted(raw, "'")
        if name == "modint":
            return str(struct.unpack_from("<I", raw, detail)[0])
        if name == "pair":
            if form.look is not None:
                return self.pair_text(raw, detail, most)
            return "(%s)" % ", ".join(
                self.whole_text(raw[place:place + inner.size], inner, most)
                for place, inner in detail)
        if name == "text":
            start, length = self.text_head(raw)
            # No character has more than 4 bytes, so there is enough to be cut.
            return quoted(self.bytes_at(start, min(length, 4 * most)), '"')
        # A container in a pair.
        self.spend()
        elements = self.open(raw, form)
        length = elements.length
        if length == 0:
            return "heap {}" if form.is_heap else "{}"
        if name == "bitset":
            shown = length if length <= most else max(1, most - 1)
            return (MORE if shown < length else "") + elements.digits(length - shown, shown)
        if form.look == "line":
            return drawn(elements.raw(0, min(length, most + 1)))
        # An element has 3 characters with its comma, or more.
        count = min(length, most // 3 + 1)
        room = most
        if detail is not None and is_cut_before(detail):
            # At least two of them are there, if there are two.
            room = max(2, (most - 2) // min(count, 2) - 2)
        cells = self.cells_of(elements, form, 0, count, room)
        return ("heap {%s}" if form.is_heap else "{%s}") % ", ".join(cells)

    def pair_text(self, raw, members, most):
        """What is cut at its left gets the room that the other one leaves."""
        texts = [None, None]
        late = [is_cut_before(form) for _, form in members]
        for at in sorted((0, 1), key=late.__getitem__):
            place, form = members[at]
            room = most
            if late[at]:
                others = sum(len(text) for text in texts if text is not None)
                room = max(2, (most - 4 - others) // texts.count(None))
            texts[at] = self.whole_text(raw[place:place + form.size], form, room)
        return "(%s)" % ", ".join(texts)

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
        return [self.text(held[at * size:(at + 1) * size], element, most) for at in range(count)]

    # What atc gets of an array.

    def row(self, held, form, asked):
        """An array with one dimension."""
        elements = self.open(held, form)
        length = elements.length
        first, count = part(length, asked.column, self.view.columns)
        self.spend(cells=count)
        cells = self.cells_of(elements, form, first, count)
        return {"row": {"kind": form.show, "length": length, "first": first, "cells": cells}}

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
        found, lengths = [], []
        for indices, held in heads:
            try:
                elements = self.open(held, row)
                lengths.append(elements.length)
            except Broken:
                elements = None
            found.append((indices, elements))
        # Nobody has to look for the longest one again if all of them are here.
        longest = self.longest(places, row) if len(lengths) < total else None
        if longest is None:
            longest = max(lengths, default=0)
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
        return {**read, "rows": self.contents(found, form, column, most, self.cells_of)}

    def board_rows(self, found, form, column, longest):
        most = self.view.board
        read = self.columns_of(form, column, most, longest)
        column = read["column"]
        # Every character takes a byte of the message at least. What has too many of them is not
        # read, so that the time is there for the others.
        if self.room < elements_from(found, column, most):
            raise TooMuch
        return {**read, "rows": self.contents(found, form, column, most, characters_of)}

    def contents(self, found, form, column, most, cells):
        """The rows with the part that is read. One that cannot be read leaves the others."""
        rows = []
        for indices, row in found:
            content = None
            if row is not None:
                self.spend()
                try:
                    count = max(0, min(most, row.length - column))
                    content = {"length": row.length, "cells": cells(row, form, column, count)}
                except (Broken, gdb.MemoryError):
                    pass
            rows.append({"at": indices, "content": content})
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
        elements = flat(self.open(held, form), lengths, inner[0])
        if not deeper:
            total = elements.length
            first, count = part(total, first, most)
            heads = self.heads(elements, row, first, count)
            heads = [(split(at, lengths), held) for at, held in enumerate(heads, first)]
            return total, True, first, heads, lambda: [elements]
        level = [((), elements)]  # The arrays of one dimension.
        for at, (kind, within) in enumerate(deeper[:-1]):
            level = [(indices + split(index, lengths), flat(child, within, inner[at + 1]))
                     for indices, elements in level
                     for index, child in enumerate(self.children(elements, kind))]
            lengths = within
        return self.chosen_rows(level, lengths, *deeper[-1], row, first, most)

    def children(self, elements, form):
        """Opens every one of the containers that are these elements."""
        count, size = elements.length, form.size
        each = 1 if form.form == "vector" else OPEN_WEIGHT
        self.spend(counted=count * each + elements.pieces * PIECE_WEIGHT)
        held = elements.raw(0, count)
        found = []
        for first in range(0, count, CLOCK_EVERY):
            self.spend()
            found += [self.open(held[at * size:(at + 1) * size], form)
                      for at in range(first, min(count, first + CLOCK_EVERY))]
        return found

    def chosen_rows(self, level, lengths, form, within, row, first, most):
        """The rows from `first` on, of containers with this `form` that are the elements of
        `level`. Only those are told apart: there can be 100,000 arrays above them, so the others
        are only counted."""
        each = math.prod(within)  # So many rows are in each element of a container.
        sort = Vectors if form.form == "vector" else Deques
        counted = []
        whole = True
        for indices, elements in level:
            count = elements.length
            try:
                self.spend(counted=count * form.size // 24 + elements.pieces * PIECE_WEIGHT)
            except TooMuch:
                if not counted:
                    raise
                whole = False
                break
            held = sort(self.bytes_at, elements.raw(0, count), form)
            counted.append((indices, held, held.length() * each))
        total = sum([rows for *_, rows in counted])
        first, most = part(total, first, most)
        found = []
        before = 0  # The rows of the arrays that were passed.
        for indices, held, rows in counted:
            if rows and before + rows > first and len(found) < most:
                at, here = held.near(rows // each, (first - before) // each)
                here = before + here * each
                some = 16  # Mostly the first ones are enough.
                while at < held.count and len(found) < most:
                    end = min(held.count, at + some)
                    self.spend(counted=(end - at) * held.weight)
                    sizes = [length * each for length in held.lengths(at, end)]
                    if here + sum(sizes) <= first:
                        here += sum(sizes)
                        sizes = []
                    for outer, size in enumerate(sizes, at):
                        if size and here + size > first and len(found) < most:
                            skipped = max(0, first - here)
                            taken = min(size - skipped, most - len(found))
                            inside = flat(held.open(outer), within, row)
                            place = indices + split(outer, lengths)
                            heads = self.heads(inside, row, skipped, taken)
                            found += [(place + split(index, within), head)
                                      for index, head in enumerate(heads, skipped)]
                        here += size
                    at, some = end, min(some * 4, CLOCK_EVERY)
            before += rows

        def places():
            if sum([held.count for _, held, _ in counted]) > MAX_LENGTH_PLACES:
                return None
            try:
                return [flat(held.open(at), within, row)
                        for _, held, _ in counted for at in range(held.count)]
            except Broken:
                return None

        return total, whole, first, found, places


def elements_from(found, column, most):
    """How many elements these rows have from `column` on, at most `most` of each."""
    return sum([max(0, min(most, row.length - column)) for _, row in found if row is not None])


def characters_of(elements, form, first, count):
    """The part of a row that has a character for each element."""
    if form.form == "bitset":
        return elements.digits(first, count)
    return drawn(elements.raw(first, count))


def is_cut_before(form):
    """What does not fit of it is left out at its left, where the high bits are."""
    if form.form in ARRAYS:
        return form.form == "bitset" or form.detail is not None and is_cut_before(form.detail)
    return form.form == "pair" and form.look is not None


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
# behind it. `form` is that of the value, or of what a reference stands for: `CHANGING` if only the
# program knows it, and None if it cannot be told.
Known = collections.namedtuple(
    "Known", "symbol name line is_argument last behind is_reference form")
CHANGING = "changing"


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
        return is_reference, CHANGING if kind.dynamic else form_of(kind)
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

    def shown(self, key, known, reader):
        """The value for the message, with its marks."""
        try:
            form = known.form
            if form is None:
                return '"unreadable"'
            value = None
            if form == CHANGING or form.form != "other":
                value = known.symbol.value(self.frame)
                if known.is_reference:
                    value = value.referenced_value()
                if form == CHANGING:
                    form = form_of(value.type)
            if form.form == "other":
                return '"unsupported"'
            return reader.told(int(value.address), form, key)
        except TooMuch:
            return LIMIT_EXCEEDED
        except Exception:  # noqa: BLE001 - the others are shown all the same
            return '"unreadable"'

    def told(self, view, shown):
        """The function for the message, with the values in `shown`. One that is folded only tells
        how many variables it has."""
        is_folded = self.key in view.folded
        variables = [] if is_folded else [
            '{"key":%s,"block":%s,"name":%s,"value":%s}' % (
                dumps(key), dumps(block), dumps(cut(known.name, MAX_NAME)),
                shown.get(key, LIMIT_EXCEEDED))
            for key, block, known in self.variables]
        return '{"key":%s,"name":%s,"main":%s,"folded":%s,"variables":[%s]}' % (
            dumps(self.key), dumps(cut(self.name, MAX_NAME)), dumps(self.is_main),
            dumps(len(self.variables) if is_folded else None), ",".join(variables))


def is_array(form):
    return form == CHANGING or form is not None and form.form in ARRAYS


# As long as any other word that stands for a value.
LIMIT_EXCEEDED = '"limitExceeded"'


def collect(view, of):
    """The message with what atc asked for of the variables at this stop."""
    stopped, main, is_cut = find_frames()
    functions = [Function(found, is_main) for found, is_main in ((stopped, False), (main, True))
                 if found is not None]

    def message(shown):
        told = ",".join(function.told(view, shown) for function in functions)
        return '{"values":{"of":%s,"values":{"tooDeep":%s,"functions":[%s]}}}\n' % (
            dumps(of), dumps(is_cut), told)

    order = [(function, key, known) for function in functions if function.key not in view.folded
             for key, _, known in function.variables]
    # What atc wants first is read whatever comes before it. Otherwise nobody could ever see an
    # array behind others that reach the limit. A value that is no array takes no time, and `i` has
    # to be there however many arrays there are.
    rank = {key: at for at, key in enumerate(view.order)}
    order.sort(key=lambda it: (is_array(it[2].form), rank.get(it[1], len(rank))))
    # The model of a function is made once, so its time does not count.
    reader = Reader(view, time.perf_counter() + READ_SECONDS, MAX_LINE - len(message({})))
    return message({key: function.shown(key, known, reader) for function, key, known in order})


# ---------------------------------------------------------------------------------------------
# The pipes.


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
        self.folded = set(told["folded"])  # The functions and the arrays that only tell their size.
        self.parts = {
            key: Part(max(0, int(row)), size(rows, MAX_ROWS),
                      None if column is None else max(0, int(column)))
            for key, (row, rows, column) in told["parts"].items()}
        self.part = Part(0, size(told["rows"], MAX_ROWS), None)  # Of every other array.
        self.columns = size(told["columns"], MAX_COLUMNS)
        self.board = size(told["board"], MAX_WIDTH)
        self.text = size(told["text"], MAX_WIDTH)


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
        # What is not sent yet: the newest state and the newest values of it.
        self.changed = threading.Condition()
        self.state = None
        self.values = None
        self.is_over = False
        # The program does not inherit them.
        self.view_pipe = os.open(view, os.O_RDONLY | os.O_BINARY)
        try:
            self.values_pipe = os.open(values, os.O_WRONLY | os.O_BINARY)
        except BaseException:
            os.close(self.view_pipe)
            raise

    def start(self):
        threads = [
            gdb.Thread(target=self.receive, name="atc-view", daemon=True),
            gdb.Thread(target=self.send, name="atc-values", daemon=True)]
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
                if len(held) > MAX_LINE:
                    return
                if lines:
                    self.view = View(lines[-1])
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
                    while not (self.is_over or self.state or self.values):
                        self.changed.wait()
                    if self.is_over:
                        return
                    messages = self.state, self.values
                    self.state = self.values = None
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

    # GDB's own thread. An event handler that raised would only make GDB print something.

    def tell(self, state=None, values=None):
        """For the thread that sends: a line, or a new state of the program. One that atc does not
        take yet stands for all before it."""
        with self.changed:
            if state is not None:
                self.state, self.values = dumps(state) + "\n", None
            else:
                self.values = values
            self.changed.notify_all()

    def post(self):
        """Has GDB read when it has nothing else to do. Any thread may ask for that."""
        if not self.is_posted and not self.is_over:
            self.is_posted = True
            gdb.post_event(self.read)

    def on_stop(self, _event):
        self.stop += 1
        self.is_stopped = True
        self.is_calling = False
        self.thread = gdb.selected_thread()
        self.tell(state={"stopped": self.stop})
        self.post()

    def on_continue(self, _event):
        if self.is_stopped and not self.is_calling:
            self.is_stopped = False
            self.tell(state={"running": self.stop})

    def on_exit(self, _event):
        self.is_stopped = False
        self.tell(state={"exited": self.stop})

    def on_call(self, event):
        self.is_calling = isinstance(event, gdb.InferiorCallPreEvent)
        if not self.is_calling:  # It may have changed any variable.
            self.post()

    def on_change(self, _event):
        self.post()

    def read(self):
        self.is_posted = False
        view = self.view
        if view is None or not view.is_visible or not self.is_stopped or self.is_calling:
            return
        of = {"stop": self.stop, "view": view.number}
        try:
            line = self.read_in_thread(view, of)
        except BaseException:  # noqa: BLE001 - atc waits for an answer
            line = None
        if line is None or len(line) > MAX_LINE:
            line = dumps({"failed": of}) + "\n"
        self.tell(values=line)

    def read_in_thread(self, view, of):
        """Reads from the thread that stopped. The editor may have made GDB look at another one, and
        gets back what it had."""
        if not self.is_permitted():
            raise RuntimeError("the program may not run yet")
        selected = gdb.selected_thread()
        if self.thread is None or selected is not None and selected.num == self.thread.num:
            return collect(view, of)
        frame = gdb.selected_frame()
        try:
            self.thread.switch()
            return collect(view, of)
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
