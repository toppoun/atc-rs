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
# The most elements of arrays that one reading gives. The characters of boards do not count.
MAX_CELLS = 32000
# The most that a view gets of one array, whatever atc asks for.
MAX_ROWS = 1000
MAX_COLUMNS = 200
MAX_WIDTH = 1000
# The most characters of one element of an array.
MAX_CELL_TEXT = 24
# The most arrays that are looked through to count the rows of one with 3 dimensions or more.
MAX_COUNTED = 400000
# The most rows whose lengths are looked at to find the longest one, and in how many places of the
# memory they may lie.
MAX_LENGTHS = 10000
MAX_LENGTH_PLACES = 500
# A container that says to have more bytes than this was not constructed.
MAX_BYTES = 1 << 32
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
#   pair               (place, form) of both members
#   vector             the form of its elements
#   bits               None (`vector<bool>`)
#   other              None: not supported
Form = collections.namedtuple("Form", "form size show detail")

INTEGERS = {
    (1, True): "b", (1, False): "B", (2, True): "h", (2, False): "H",
    (4, True): "i", (4, False): "I", (8, True): "q", (8, False): "Q",
}
FLOATS = {4: "f", 8: "d"}
MODINTS = ("atcoder::static_modint<", "atcoder::dynamic_modint<")

forms = {}


def form_of(kind):
    kind = kind.unqualified().strip_typedefs()
    name = kind.name or str(kind)
    form = forms.get(name)
    if form is None:
        form = forms[name] = make_form(kind, kind.name or "")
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
            return made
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
        return Form("pair", size, "pair", members)
    if name.startswith(MODINTS):
        place, form = member(kind, "_v")
        return Form("modint", size, "number", place) if form == INT32 else None
    return None


INT32 = Form("number", 4, "number", "I")


def member(kind, name):
    """The place and the form of a member."""
    for field in kind.fields():
        if field.name == name:
            return field.bitpos // 8, form_of(field.type)
    raise KeyError(name)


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
    return text if len(text) <= most else text[:most - 1] + "\u2026"


DRAWN = bytes(byte if 0x20 <= byte < 0x7f else 0xb7 for byte in range(256))


def drawn(raw):
    """A part of a board: one character for each byte. Whatever could move the others is a dot."""
    return raw.translate(DRAWN).decode("latin-1")


# ---------------------------------------------------------------------------------------------
# Memory.


def part(length, first, most):
    """Which elements of `length` atc gets that asked for `most` from `first` on: the last ones if
    there are not that many behind it. `start_of` in `values.rs` counts in the same way."""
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
            text = dumps(self.variable(address, form, key))
            if len(text) > self.room:
                raise TooMuch
        except TooMuch:
            self.cells = cells
            raise
        self.room -= len(text)
        return text

    def variable(self, address, form, key):
        """The value at `address` as atc gets it (`Shown` in `values.rs`)."""
        raw = self.bytes_at(address, form.size)
        if form.form in ARRAYS:
            if key in self.view.folded:
                return {"folded": self.lengths(raw, form)}
            asked = self.view.parts.get(key, self.view.part)
            if form.form == "vector" and form.detail.form == "text":
                return self.lines(raw, form, asked)
            if form.form == "vector" and form.detail.form in ARRAYS:
                return self.table(raw, form, asked)
            return self.row(raw, form, asked)
        self.spend()
        return {"one": {"kind": form.show, "text": self.text(raw, form, self.view.text)}}

    def lengths(self, raw, form):
        """How many elements an array has, and how many each of them has if it is one itself. That
        is None if they differ, if it cannot be told, and if they are arrays of arrays. Nothing else
        of the array is looked at."""
        self.spend()
        start, length = self.head(raw, form)
        inner = form.detail
        if form.form == "bits" or inner.form not in ARRAYS + ("text",) or length == 0:
            return [length]
        if inner.form == "vector" and inner.detail.form in ARRAYS or length > MAX_LENGTHS:
            return [length, None]
        try:
            found = self.lengths_at(start, length, inner)
        except gdb.MemoryError:
            found = None
        return [length, found.pop() if found and len(found) == 1 else None]

    def lengths_at(self, start, count, form):
        """How many elements the `count` rows have that lie one behind the other from `start` on,
        each number once. None if the memory of one of them holds no row."""
        words = array.array("Q", self.bytes_at(start, count * form.size))
        if form.form == "text":
            found = set(words[1::4])
            return found if max(found) <= MAX_BYTES else None
        if form.form == "bits":
            ends = zip(map(int.__sub__, words[2::5], words[0::5]), words[3::5])
            ends = {(size, last & 0xffffffff) for size, last in ends}
            if any(not 0 <= size <= MAX_BYTES or last > 63 for size, last in ends):
                return None
            return {size * 8 + last for size, last in ends}
        size = form.detail.size
        found = set(map(int.__sub__, words[1::3], words[0::3]))
        if any(not 0 <= length <= MAX_BYTES or length % size for length in found):
            return None
        return {length // size for length in found}

    def longest(self, places, form):
        """How many elements the longest of all rows of an array has. `places` are those where rows
        lie, each with their number, or None for too many. None if it cannot be told."""
        if places is None or sum(count for _, count in places) > MAX_LENGTHS:
            return None
        self.spend()
        longest = 0
        try:
            for start, count in places:
                if count:
                    found = self.lengths_at(start, count, form)
                    if found is None:
                        return None
                    longest = max(longest, *found)
        except gdb.MemoryError:
            return None
        return longest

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
            return "(%s)" % ", ".join(
                self.whole_text(raw[place:place + inner.size], inner, most)
                for place, inner in detail)
        if name == "text":
            start, length = self.text_head(raw)
            # No character has more than 4 bytes, so there is enough to be cut.
            return quoted(self.bytes_at(start, min(length, 4 * most)), '"')
        # A container in a pair. An element has 3 characters with its comma, or more.
        self.spend()
        start, length = self.head(raw, form)
        cells = self.cells_at(start, form, 0, min(length, most // 3 + 1), most)
        return "{%s}" % ", ".join(cells)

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

    def cells_at(self, start, form, first, count, most=MAX_CELL_TEXT):
        """The texts of `count` elements of a vector whose elements begin at `start`."""
        if form.form == "bits":
            base = first // 8
            held = self.bytes_at(start + base, (first + count + 7) // 8 - base if count else 0)
            return [str(held[at // 8 - base] >> at % 8 & 1) for at in range(first, first + count)]
        element = form.detail
        size = element.size
        held = self.bytes_at(start + first * size, count * size)
        if element.form == "number":
            return [str(number) for number in struct.unpack("<%d%s" % (count, element.detail), held)]
        return [self.text(held[at * size:(at + 1) * size], element, most) for at in range(count)]

    def row(self, raw, form, asked):
        """An array with one dimension."""
        start, length = self.head(raw, form)
        first, count = part(length, asked.column, self.view.columns)
        self.spend(cells=count)
        cells = self.cells_at(start, form, first, count)
        return {"row": {"kind": form.show, "length": length, "first": first, "cells": cells}}

    def lines(self, raw, form, asked):
        """A `vector<string>`: a board with one string in each row."""
        start, total = self.head(raw, form)
        first, count = part(total, asked.row, asked.rows)
        size = form.detail.size
        held = self.bytes_at(start + first * size, count * size)
        heads = [((first + at,), held[at * size:(at + 1) * size]) for at in range(count)]
        longest = self.longest([(start, total)], form.detail)
        rows = self.board_rows(heads, self.text_head, asked.column, longest)
        return {"board": {"total": total, "whole": True, "first": first, **rows}}

    def table(self, raw, form, asked):
        """An array with 2 dimensions or more: its innermost rows, one below the other."""
        total, whole, first, inner, heads, places = self.rows(raw, form, asked.row, asked.rows)
        longest = self.longest(places, inner)
        shape = {"total": total, "whole": whole, "first": first}
        if inner.form == "vector" and inner.detail.form == "char":
            rows = self.board_rows(
                heads, lambda raw: self.head(raw, inner), asked.column, longest)
            return {"board": {**shape, **rows}}
        rows = self.table_rows(heads, inner, asked.column, longest)
        return {"table": {"kind": inner.show, "array": {**shape, **rows}}}

    def found_rows(self, heads, head_of, column, most, longest):
        """Where the rows are, and which elements of all of them are read. Rows keep their places
        when they are moved, so a short one may have none in that part. It ends with the longest row
        of the whole array if that is known (`longest`), so that it is the same from every row on."""
        found = []
        for indices, raw in heads:
            try:
                found.append((indices,) + head_of(raw))
            except Broken:
                found.append((indices, 0, None))
        if longest is None:
            longest = max((length for _, _, length in found if length is not None), default=0)
        column, columns = part(longest, column, most)
        return {"longest": longest, "column": column, "columns": columns}, found

    def table_rows(self, heads, form, column, longest):
        most = self.view.columns
        read, found = self.found_rows(
            heads, lambda raw: self.head(raw, form), column, most, longest)
        column = read["column"]

        self.spend(cells=sum(
            max(0, min(most, length - column)) for *_, length in found if length is not None))

        def cells(start, count):
            return self.cells_at(start, form, column, count)

        return {**read, "rows": self.contents(found, column, most, cells)}

    def board_rows(self, heads, head_of, column, longest):
        most = self.view.board
        read, found = self.found_rows(heads, head_of, column, most, longest)
        column = read["column"]

        # Every character takes a byte of the message at least. What has too many of them is not
        # read, so that the time is there for the others.
        if self.room < sum(
                max(0, min(most, length - column)) for *_, length in found if length is not None):
            raise TooMuch

        def cells(start, count):
            return drawn(self.bytes_at(start + column, count))

        return {**read, "rows": self.contents(found, column, most, cells)}

    def contents(self, found, column, most, cells):
        """The rows with the part that is read. One that cannot be read leaves the others."""
        rows = []
        for indices, start, length in found:
            content = None
            if length is not None:
                self.spend()
                try:
                    count = max(0, min(most, length - column))
                    content = {"length": length, "cells": cells(start, count)}
                except (Broken, gdb.MemoryError):
                    pass
            rows.append({"at": indices, "content": content})
        return rows

    def rows(self, raw, form, first, most):
        """The innermost rows of an array with 2 dimensions or more: how many there are, whether
        that is all of them, the first one that is read, the form of a row, for each one that is
        read its indices and the vector itself, and the places at which all of them lie."""
        inner = form.detail
        between = 0  # How many dimensions lie between the outermost one and the rows.
        while inner.form == "vector" and inner.detail.form in ARRAYS:
            inner = inner.detail
            between += 1
        start, length = self.head(raw, form)
        if between == 0:
            first, count = part(length, first, most)
            heads = self.heads_at((), start, first, count, inner.size)
            return length, True, first, inner, heads, [(start, length)]
        level = [((), start, length)]  # The arrays of one dimension.
        form = form.detail
        for _ in range(between - 1):
            level = [(indices + (index,), start, length)
                     for indices, outer, count in level
                     for index, (start, length) in enumerate(self.all_heads(outer, count, form))]
            form = form.detail
        return self.chosen_rows(level, inner, first, most)

    def heads_at(self, indices, start, first, count, size):
        held = self.bytes_at(start + first * size, count * size)
        return [(indices + (first + at,), held[at * size:(at + 1) * size]) for at in range(count)]

    def all_heads(self, start, count, form):
        self.spend(counted=count)
        held = self.bytes_at(start, count * form.size)
        return [self.head(held[at * form.size:(at + 1) * form.size], form) for at in range(count)]

    def chosen_rows(self, level, inner, first, most):
        """The rows from `first` on. Only those are told apart: there can be 100,000 arrays above
        them, so the others are only counted."""
        counted = []
        whole = True
        for indices, start, count in level:
            try:
                self.spend(counted=count)
            except TooMuch:
                if not counted:
                    raise
                whole = False
                break
            held = array.array("Q", self.bytes_at(start, 24 * count))
            begins, ends = held[0::3], held[1::3]
            size = sum(ends) - sum(begins)
            if size < 0 or size % inner.size or size > count * MAX_BYTES:
                raise Broken
            counted.append((indices, count, begins, ends, size // inner.size))
        total = sum(rows for *_, rows in counted)
        first, most = part(total, first, most)
        found = []
        before = 0  # The rows of the arrays that were passed.
        for indices, count, begins, ends, rows in counted:
            if rows and before + rows > first and len(found) < most:
                at, here = self.near(begins, ends, rows, inner.size, first - before)
                here += before
                looked = 0
                while at < count and len(found) < most:
                    size = ends[at] - begins[at]
                    if size < 0 or size % inner.size:
                        raise Broken
                    length = size // inner.size
                    if here + length > first:
                        skipped = max(0, first - here)
                        taken = min(length - skipped, most - len(found))
                        found += self.heads_at(
                            indices + (at,), begins[at], skipped, taken, inner.size)
                    here += length
                    at += 1
                    looked += 1
                    if looked % CLOCK_EVERY == 0:
                        self.spend()
            before += rows
        places = None
        if sum(count for _, count, *_ in counted) <= MAX_LENGTH_PLACES:
            places = [(begin, (end - begin) // inner.size) for _, _, begins, ends, _ in counted
                      for begin, end in zip(begins, ends)]
        return total, whole, first, inner, found, places

    @staticmethod
    def near(begins, ends, rows, size, wanted):
        """An array at or before the row `wanted`, and how many rows lie before it. Mostly all of
        them have as many rows, and then this is the right one; otherwise the first one."""
        count = len(begins)
        each = rows // count
        if wanted > 0 and rows == each * count and ends[0] - begins[0] == each * size:
            at = min(count - 1, wanted // each)
            here = (sum(ends[:at]) - sum(begins[:at])) // size
            if here <= wanted:
                return at, here
        return 0, 0


# ---------------------------------------------------------------------------------------------
# Which variables are there.

REFERENCES = (gdb.TYPE_CODE_REF, gdb.TYPE_CODE_RVALUE_REF)
ARRAYS = ("vector", "bits")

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


class Model:
    """What does not change of a function: behind which code its variables are declared.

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
        """The variables of `block`, each with the last place of its declaration and the one behind
        it."""
        # A block can begin in the middle of a line, as the second loop of `for (..) for (..) {`.
        first = max(bisect.bisect_left(self.places, (block.start + 1,)) - 1, 0)
        places = [place for place in self.places[first:] if place[0] < block.end]
        return [
            (symbol,) + ((0, 0) if symbol.is_argument else declaration_of(symbol.line, places))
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
            for symbol, last, behind in self.blocks[key]:
                # In a small function of the library that the compiler put into the caller, GDB may
                # tell the next line of the caller already.
                if behind <= address or last < address and line != symbol.line:
                    found[symbol.name] = (key, symbol)
        return sorted(found.values(), key=lambda known: (
            not known[1].is_argument, known[0][0], known[1].line))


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
    """A function on the screen with its variables: (key, block, symbol). The key tells a variable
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
            ("%s|%d|%s" % (self.key, depth, symbol.name), "%x-%x" % (start, end), symbol)
            for (depth, start, end), symbol
            in model_of(function).declared(self.frame, address, line)]

    def shown(self, key, symbol, reader):
        """The value for the message."""
        try:
            value = symbol.value(self.frame)
            if value.type.strip_typedefs().code in REFERENCES:
                value = value.referenced_value()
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
                dumps(key), dumps(block), dumps(cut(symbol.name, MAX_NAME)),
                shown.get(key, LIMIT_EXCEEDED))
            for key, block, symbol in self.variables]
        return '{"key":%s,"name":%s,"main":%s,"folded":%s,"variables":[%s]}' % (
            dumps(self.key), dumps(cut(self.name, MAX_NAME)), dumps(self.is_main),
            dumps(len(self.variables) if is_folded else None), ",".join(variables))


def is_array(symbol):
    try:
        kind = symbol.type.strip_typedefs()
        return form_of(kind.target() if kind.code in REFERENCES else kind).form in ARRAYS
    except Exception:  # noqa: BLE001 - whoever reads it finds out why
        return False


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

    order = [(function, key, symbol) for function in functions if function.key not in view.folded
             for key, _, symbol in function.variables]
    # What atc wants first is read whatever comes before it. Otherwise nobody could ever see an
    # array behind others that reach the limit. A value that is no array takes no time, and `i` has
    # to be there however many arrays there are.
    rank = {key: at for at, key in enumerate(view.order)}
    order.sort(key=lambda known: (is_array(known[2]), rank.get(known[1], len(rank))))
    # The model of a function is made once, so its time does not count.
    reader = Reader(view, time.perf_counter() + READ_SECONDS, MAX_LINE - len(message({})))
    return message({key: function.shown(key, symbol, reader) for function, key, symbol in order})


# ---------------------------------------------------------------------------------------------
# The pipes.


# Which part of an array atc wants: so many rows from `row` on, and each from `column` on.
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
            key: Part(max(0, int(row)), size(rows, MAX_ROWS), max(0, int(column)))
            for key, (row, rows, column) in told["parts"].items()}
        self.part = Part(0, size(told["rows"], MAX_ROWS), 0)  # Of every other array.
        self.columns = size(told["columns"], MAX_COLUMNS)
        self.board = size(told["board"], MAX_WIDTH)
        self.text = size(told["text"], MAX_WIDTH)


def dumps(message):
    """One line, and only ASCII."""
    return json.dumps(message, separators=(",", ":"))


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
