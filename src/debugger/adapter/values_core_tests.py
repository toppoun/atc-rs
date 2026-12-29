"""Tests of `values_core.py` without a debugger: the types and the memory are made here by hand.

    python -B src/debugger/adapter/values_core_tests.py

CI runs them in Python 3.9, the oldest one in which `values_core.py` has to work. What the real
compiler makes is checked with GDB (`owner_windows_gdb_values_tests.rs`).
"""
import ast
import json
import math
import os
import struct
import types
import unittest

FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "values_core.py")
with open(FILE, encoding="utf-8") as _file:
    TEXT = _file.read()


def load():
    """The shared part, as the launch hook makes it from its text."""
    core = types.ModuleType("atc_values_core")
    exec(compile(TEXT, "atc-values-core", "exec"), core.__dict__)
    return core


# ---------------------------------------------------------------------------------------------
# Types. Each one also makes the bytes of a value (`make`), as the program would.


class Type:
    """A type in the form that a debugger gives (`kind` in `values_core.py`)."""

    def __init__(self, sort, name="", size=0, make=None, **more):
        self.sort, self.name, self.size, self.make = sort, name, size, make
        self.key = more.get("key", name or None)
        self.align = more.get("align", 8 if sort == "class" else size)
        self.is_signed = more.get("is_signed")
        self.arguments = more.get("arguments", ())
        self.members = more.get("members", {})
        self.inner = more.get("element")
        self.length = more.get("count")
        self.decode = more.get("decode")
        # Only the program knows how many elements there are.
        self.is_changing = more.get("is_changing", False)

    def argument(self, at):
        if at >= len(self.arguments) or not isinstance(self.arguments[at], Type):
            raise RuntimeError("no such argument")
        return self.arguments[at]

    def number(self, at):
        if at >= len(self.arguments) or isinstance(self.arguments[at], Type):
            raise RuntimeError("no such argument")
        return self.arguments[at]

    def element(self):
        return self.inner

    def count(self):
        return self.length

    def member(self, name):
        if self.sort != "class":
            raise TypeError("no class has been asked for its members")
        return self.members.get(name)

    def decoder(self):
        return self.decode


def integer(name, size, is_signed=True):
    return Type("int", name, size, is_signed=is_signed, make=lambda memory, value:
                value.to_bytes(size, "little", signed=is_signed))


INT, LONG, WIDE = integer("int", 4), integer("long long", 8), integer("__int128", 16)
SHORT, UNSIGNED = integer("short", 2), integer("unsigned int", 4, False)
SIGNED_CHAR = integer("signed char", 1)
BOOL = Type("bool", "bool", 1, lambda memory, value: bytes([value]))
CHAR = Type("char", "char", 1, lambda memory, value: value.encode("latin-1"))
FLOAT = Type("float", "float", 4, lambda memory, value: struct.pack("<f", value))
DOUBLE = Type("float", "double", 8, lambda memory, value: struct.pack("<d", value))
# `struct` has no format for it, so the debugger reads it.
LONG_DOUBLE = Type("float", "long double", 16, lambda memory, value: struct.pack("<d8x", value),
                   decode=lambda raw: struct.unpack("<d8x", raw)[0])
POINTER = Type("pointer", "", 8, lambda memory, value: struct.pack("<Q", value))
MAP = Type("class", "std::map<int, int>", 48, lambda memory, value: bytes(48))
ENUM = Type("other", "Color", 4, lambda memory, value: bytes(4))


def joined(memory, element, values):
    return b"".join([element.make(memory, value) for value in values])


def make_text(memory, value):
    raw = value if isinstance(value, bytes) else value.encode("utf-8")
    return struct.pack("<2Q16x", memory.put(raw + b"\0"), len(raw))


STRING = Type("class", "std::__cxx11::basic_string<char, std::char_traits<char>, "
              "std::allocator<char> >", 32, make_text)


def of(template, *arguments):
    names = [it.name if isinstance(it, Type) else str(it) for it in arguments]
    return "%s<%s >" % (template, ", ".join(names))


def vector(element):
    def make(memory, values):
        if element is BOOL:
            number = sum(bit << at for at, bit in enumerate(values))
            start = memory.put(number.to_bytes(len(values) // 64 * 8 + 8, "little"))
            word, last = divmod(len(values), 64)
            return struct.pack("<QI4xQI4xQ", start, 0, start + 8 * word, last, start + 8 * word + 8)
        raw = joined(memory, element, values)
        start = memory.put(raw) if raw else 0
        return struct.pack("<3Q", start, start + len(raw), start + len(raw))

    return Type("class", of("std::vector", element), 40 if element is BOOL else 24, make,
                arguments=(element,))


def deque(element):
    size = element.size
    each = 512 // size if size < 512 else 1

    def make(memory, values, skipped=2):
        """`skipped` elements were taken from the front."""
        skipped %= each
        raw = bytes(skipped * size) + joined(memory, element, values)
        pieces = len(raw) // (each * size) + 1
        raw += bytes(pieces * each * size - len(raw))
        starts = [memory.put(raw[at * each * size:(at + 1) * each * size]) for at in range(pieces)]
        # The table has room before and behind.
        table = memory.put(struct.pack("<%dQ" % (pieces + 4), 1, 1, *starts, 1, 1))
        last, behind = divmod(skipped + len(values), each)

        def at(piece, place):
            start = starts[piece]
            return (start + place * size, start, start + each * size, table + 8 * (piece + 2))

        return struct.pack("<10Q", table, pieces + 4, *at(0, skipped), *at(last, behind))

    return Type("class", of("std::deque", element), 80, make, arguments=(element,))


def adapter(template, container):
    return Type("class", of(template, container.arguments[0], container), container.size,
                container.make, arguments=(container.arguments[0], container),
                members={"c": (0, container)})


def aligned(place, kind):
    return -(-place // kind.align) * kind.align


def pair(first, second):
    align = max(first.align, second.align)
    place = aligned(first.size, second)
    size = -(-(place + second.size) // align) * align

    def make(memory, values):
        raw = first.make(memory, values[0]).ljust(place, b"\0")
        return (raw + second.make(memory, values[1])).ljust(size, b"\0")

    return Type("class", of("std::pair", first, second), size, make, align=align,
                arguments=(first, second), members={"first": (0, first), "second": (place, second)})


def array(element, count, **more):
    """An array of C."""
    return Type("array", "", element.size * count, align=element.align, element=element,
                count=count, make=lambda memory, values: joined(memory, element, values), **more)


def std_array(element, count):
    return Type("class", of("std::array", element, count), element.size * count or 1,
                array(element, count).make, align=element.align, arguments=(element, count))


def bitset(count):
    size = (count + 63) // 64 * 8 or 1
    return Type("class", of("std::bitset", count), size, arguments=(count,),
                make=lambda memory, text: int(text or "0", 2).to_bytes(size, "little"))


def modint(template="static_modint"):
    return Type("class", of("atcoder::" + template, 7), 4, UNSIGNED.make, align=4,
                members={"_v": (0, UNSIGNED)})


# ---------------------------------------------------------------------------------------------
# A program that stands.


class Memory:
    """What the program has. There is nothing between the parts, so whoever reads past the end of
    one is found."""

    def __init__(self, core):
        self.core = core
        self.parts = []
        self.reads = []

    def put(self, raw):
        start = 0x10000 if not self.parts else (sum(self.parts[-1][:2]) + 0x1000) // 64 * 64
        self.parts.append((start, len(raw), raw))
        return start

    def read(self, address, size):
        self.reads.append((address, size))
        if address + size > 1 << 64:
            raise OverflowError("no program has such a place")
        for start, length, raw in self.parts:
            if start <= address and address + size <= start + length:
                return raw[address - start:address - start + size]
        raise self.core.Unreadable


class Clock:
    """Stands in for the module `time`: it goes on a little with every look at it."""

    def __init__(self):
        self.now = 100.0

    def perf_counter(self):
        self.now += 1e-6
        return self.now


class Variable:
    def __init__(self, name, form, kind, address):
        self.name, self.form, self.kind, self.address = name, form, kind, address


class Function:
    def __init__(self, program, name, is_main):
        self.program, self.name, self.is_main = program, name, is_main
        self.key = name + "()+0"
        self.variables = []

    def add(self, name, kind, value=None, raw=None, block="0-10"):
        """A variable with this value, or with these bytes. Its form is found as `type_of` in
        `gdb_values.py` does that."""
        core, memory = self.program.core, self.program.memory
        address = memory.put(kind.make(memory, value) if raw is None else raw)
        try:
            form = core.CHANGING if kind.is_changing else core.form_of(kind)
        except Exception:  # noqa: BLE001
            form = None
        variable = Variable(name, form, kind, address)
        self.variables.append(("%s|0|%s" % (self.key, name), block, variable))
        return variable

    def locate(self, variable):
        if isinstance(variable.address, Exception):
            raise variable.address
        if variable.form == self.program.core.CHANGING:
            return variable.address, self.program.core.form_of(variable.kind)
        return variable.address, variable.form


class Program:
    """A program that stands in `main`, and the layer through which it is read."""
    seconds = 1.0

    def __init__(self, core=None):
        self.core = core or load()
        self.core.time = self.clock = Clock()
        self.memory = Memory(self.core)
        self.read = self.memory.read
        self.main = Function(self, "main", True)
        self.shown = [self.main]
        self.is_cut = False
        self.walk = 0  # How long it takes to find the functions.

    def functions(self):
        self.clock.now += self.walk
        return self.shown, self.is_cut

    def add(self, name, kind, value=None, **more):
        return self.main.add(name, kind, value, **more)

    def key(self, name):
        return next(key for key, _, variable in self.main.variables if variable.name == name)

    def answer(self, **view):
        """The whole message for a view."""
        asked = {"view": 1, "visible": True, "order": [], "folded": [], "parts": {}, "rows": 12,
                 "columns": 40, "board": 60, "text": 60}
        asked.update(view)
        line = self.core.collect(self, self.core.View(json.dumps(asked)), {"stop": 3, "view": 1})
        assert line.endswith("\n") and line.isascii() and line.count("\n") == 1
        message = json.loads(line)["values"]
        assert message["of"] == {"stop": 3, "view": 1}
        return message["values"]

    def values(self, **view):
        """Every variable of `main` as a text (`text`)."""
        main = self.answer(**view)["functions"][-1]
        return {it["name"]: text(it["value"], it.get("marks", ())) for it in main["variables"]}

    def part(self, name, row, rows, column=None):
        return {"parts": {self.key(name): [row, rows, column]}}


def text(value, marks=()):
    """A value on one line, with what is not in it: `{1, 2}@3 of 7` is a part of 7 elements."""
    if isinstance(value, str):
        return value
    (name, it), = value.items()
    if name == "one":
        told = it["text"]
    elif name == "folded":
        told = "folded %s" % it
    elif name == "line":
        told = "'%s'@%d of %d" % (it["text"], it["first"], it["length"])
    elif name == "row":
        told = "{%s}" % ", ".join(it["cells"])
        if len(it["cells"]) != it["length"]:
            told += "@%d of %d" % (it["first"], it["length"])
    else:
        rows, separator = (it, "") if name == "board" else (it["array"], " ")
        told = " / ".join("%s|%s" % (
            ".".join(map(str, row["at"])),
            "?" if row["content"] is None
            else "%d:%s" % (row["content"]["length"], separator.join(row["content"]["cells"])))
            for row in rows["rows"])
        more = "" if rows["whole"] else "+"
        told = "[%d%s@%d,%d %s]" % (rows["total"], more, rows["first"], rows["column"], told)
        told = "#" + told if name == "board" else told
    return " ".join([told, *marks])


# ---------------------------------------------------------------------------------------------


class Types(unittest.TestCase):
    maxDiff = None

    def check(self, *cases, **view):
        """`cases` are (type, value, what is shown)."""
        program = Program()
        for at, (kind, value, _) in enumerate(cases):
            program.add("v%d" % at, kind, value)
        shown = program.values(**view)
        self.assertEqual(
            [(kind.name, shown["v%d" % at]) for at, (kind, _, _) in enumerate(cases)],
            [(kind.name, expected) for kind, _, expected in cases])

    def test_single_values(self):
        self.check(
            (SHORT, -3, "-3"), (UNSIGNED, 4000000000, "4000000000"),
            (LONG, -1 << 63, str(-1 << 63)), (WIDE, 1 << 100, str(1 << 100)),
            (SIGNED_CHAR, 65, "65"),
            (DOUBLE, 0.1, "0.1"), (DOUBLE, 1e18, "1e+18"), (DOUBLE, math.nan, "nan"),
            (FLOAT, 2.5, "2.5"), (LONG_DOUBLE, 1 / 3, "0.333333"),
            (BOOL, 1, "true"), (BOOL, 0, "false"), (BOOL, 7, "7"),
            (CHAR, "x", "'x'"), (CHAR, "'", r"'\''"), (CHAR, "\x1b", r"'\x1b'"),
            (STRING, "a\"b\\\n\x1b[31mあ", r'"a\"b\\\n\x1b[31mあ"'),
            (STRING, "y" * 500, '"' + "y" * 58 + "\u2026"),
            (modint(), 5, "5"), (modint("dynamic_modint"), 6, "6"),
            (pair(INT, STRING), (1, "z"), '(1, "z")'),
            (pair(INT, pair(LONG, CHAR)), (1, (2, "c")), "(1, (2, 'c'))"))

    def test_what_is_not_supported(self):
        for kind in (MAP, ENUM, POINTER, vector(MAP), deque(POINTER), array(ENUM, 2),
                     pair(INT, MAP), std_array(MAP, 0), vector(vector(ENUM)),
                     adapter("std::queue", vector(MAP)),
                     Type("class", "Edge", 16), Type("class", "std::vector<int>", 24),
                     Type("class", "std::pair<int, int>", 8), Type("bool", "Wide", 4),
                     # The library with checks has other ones, and so has the one before C++11.
                     Type("class", "std::__debug::vector<int>", 56, arguments=(INT,)),
                     Type("class", "std::basic_string<char>", 8, arguments=(CHAR,)),
                     # Another size than that of the class with this name.
                     Type("class", "std::vector<int, own>", 32, arguments=(INT,)),
                     Type("class", "std::deque<int, own>", 88, arguments=(INT,)),
                     Type("class", "std::bitset<9>", 24, arguments=(9,)),
                     Type("class", "std::array<int, 3>", 16, arguments=(INT, 3)),
                     Type("class", "std::vector<bool, own>", 48, arguments=(BOOL,))):
            with self.subTest(kind.name):
                program = Program()
                program.add("v", kind, raw=bytes(64))
                program.add("i", INT, 7)
                self.assertEqual(program.values(), {"v": "unsupported", "i": "7"})

    def test_arrays(self):
        self.check(
            (vector(INT), [1, 2, 3], "{1, 2, 3}"), (vector(INT), [], "{}"),
            (vector(DOUBLE), [1e9, -0.5], "{1e+09, -0.5}"),
            (vector(CHAR), ["a", "\n"], r"{'a', '\n'}"),
            (vector(pair(INT, INT)), [(1, 2), (3, 4)], "{(1, 2), (3, 4)}"),
            (vector(LONG_DOUBLE), [0.5, 2], "{0.5, 2}"),
            (vector(BOOL), [0, 1] * 35, "{0, 1%s}@0 of 70" % (", 0, 1" * 19)),
            (vector(BOOL), [1], "{1}"),
            (vector(modint()), [1, 2], "{1, 2}"),
            (array(INT, 3), [1, 2, 3], "{1, 2, 3}"), (array(INT, 0), [], "{}"),
            (array(BOOL, 2), [1, 0], "{1, 0}"),
            (array(CHAR, 5), "ab\0\n~", "'ab··~'@0 of 5"),
            (std_array(INT, 2), [3, 4], "{3, 4}"), (std_array(CHAR, 2), "xy", "'xy'@0 of 2"),
            (deque(INT), [3, 4, 5], "{3, 4, 5}"), (deque(INT), [], "{}"),
            (deque(CHAR), "([", "{'(', '['}"),
            (bitset(8), "00101101", "'00101101'@0 of 8 bits"),
            (bitset(70), "1" + "0" * 68 + "1", "'%s1'@10 of 70 bits" % ("0" * 59)),
            (bitset(0), "", "''@0 of 0 bits"))

    def test_adapters_have_the_order_of_the_screen(self):
        self.check(
            (adapter("std::queue", deque(INT)), [3, 4, 5], "{3, 4, 5}"),
            (adapter("std::stack", deque(INT)), [3, 4, 5], "{5, 4, 3} stackedColumns"),
            (adapter("std::stack", vector(INT)), [1, 2], "{2, 1} stackedColumns"),
            (adapter("std::stack", vector(BOOL)), [1, 0, 0], "{0, 0, 1} stackedColumns"),
            (adapter("std::priority_queue", vector(INT)), [9, 8, 5], "{9, 8, 5} heap"),
            (vector(adapter("std::stack", deque(INT))), [[], [3, 4]],
             "[2@0,0 0|0: / 1|2:4 3] stackedColumns"),
            (adapter("std::stack", deque(vector(INT))), [[1], [2, 3]],
             "[2@0,0 0|2:2 3 / 1|1:1] stackedRows"),
            (vector(adapter("std::priority_queue", vector(INT))), [[4, 3]],
             "[1@0,0 0|2:4 3] heap"))

    def test_arrays_of_arrays(self):
        cube = [[[1, 2], [3, 4]], [[5, 6], [7, 8]]]
        whole = "[4@0,0 0.0|2:1 2 / 0.1|2:3 4 / 1.0|2:5 6 / 1.1|2:7 8]"
        line = vector(INT)
        self.check(
            (vector(line), [[1, 2, 3], [], [4]], "[3@0,0 0|3:1 2 3 / 1|0: / 2|1:4]"),
            (vector(line), [], "[0@0,0 ]"),
            (vector(vector(STRING)), [["ab", "c"]], '[1@0,0 0|2:"ab" "c"]'),
            (vector(STRING), ["..#", "", b"\t#\xe3"], "#[3@0,0 0|3:..# / 1|0: / 2|3:·#·]"),
            (vector(vector(CHAR)), ["...", ".\0."], "#[2@0,0 0|3:... / 1|3:.·.]"),
            (vector(bitset(4)), ["0001", "1000"], "#[2@0,0 0|4:0001 / 1|4:1000] bits"),
            (vector(vector(line)), cube, whole),
            (deque(deque(deque(INT))), cube, whole),
            (array(array(array(INT, 2), 2), 2), cube, whole),
            (vector(array(line, 2)), cube, whole),
            (array(vector(std_array(INT, 2)), 2), cube, whole),
            (vector(vector(line)), [[], [[1], []], [[]], [[2]]],
             "[4@0,0 1.0|1:1 / 1.1|0: / 2.0|0: / 3.0|1:2]"),
            (vector(vector(vector(line))), [[[[1]]], [], [[], [[2, 3]]]],
             "[2@0,0 0.0.0|1:1 / 2.1.0|2:2 3]"),
            (array(deque(line), 2), [[[1]], []], "[1@0,0 0.0|1:1]"))

    def test_containers_in_a_pair(self):
        self.check(
            (pair(INT, vector(INT)), (1, [2, 3]), "(1, {2, 3})"),
            (pair(INT, bitset(5)), (1, "00101"), "(1, 00101)"),
            (pair(INT, bitset(100)), (1, "1" * 100), "(1, \u2026%s)" % ("1" * 54)),
            (pair(INT, adapter("std::priority_queue", vector(INT))), (1, [9, 8]),
             "(1, heap {9, 8})"),
            (pair(INT, adapter("std::stack", deque(INT))), (1, [3, 4]), "(1, {4, 3})"),
            (pair(INT, array(CHAR, 4)), (1, "ab\0\0"), "(1, ab··)"),
            (vector(pair(INT, vector(INT))), [(1, [2]), (3, [])], "{(1, {2}), (3, {})}"))

    def test_large_deques(self):
        """The elements lie in many pieces, and every part of them is found."""
        for element, size in ((INT, 1000), (pair(LONG, LONG), 100), (array(LONG, 70), 9)):
            values = [at if element is INT else (at, -at) if element.sort == "class" else [at] * 70
                      for at in range(size)]
            program = Program()
            program.add("d", deque(element), values)
            program.add("v", vector(element), values)
            for first in (0, 1, 13, 126, 127, size // 2, size - 3, size + 5):
                is_table = element.sort == "array"
                row, column = (first, 0) if is_table else (0, first)
                shown = [program.values(columns=7, **program.part(name, row, 7, column))[name]
                         for name in "dv"]
                self.assertEqual(*shown)
                first = min(first, size - 7)
                self.assertIn("[%d@%d,0 " % (size, first) if is_table
                              else "@%d of %d" % (first, size), shown[0])


class Views(unittest.TestCase):
    maxDiff = None

    def test_the_part_that_is_asked_for_and_the_ends(self):
        program = Program()
        program.add("a", vector(INT), list(range(100)))
        program.add("g", vector(vector(INT)), [[row * 100 + at for at in range(50)]
                                               for row in range(30)])
        for first, expected in ((0, "{0, 1, 2}@0 of 100"), (50, "{50, 51, 52}@50 of 100"),
                                (97, "{97, 98, 99}@97 of 100"), (99, "{97, 98, 99}@97 of 100"),
                                (10 ** 12, "{97, 98, 99}@97 of 100")):
            shown = program.values(columns=3, **program.part("a", 0, 1, first))
            self.assertEqual(shown["a"], expected)
        for (row, column), expected in (
                ((0, 0), "[30@0,0 0|50:0 1 / 1|50:100 101]"),
                ((28, 48), "[30@28,48 28|50:2848 2849 / 29|50:2948 2949]"),
                ((10 ** 9, 10 ** 9), "[30@28,48 28|50:2848 2849 / 29|50:2948 2949]")):
            shown = program.values(columns=2, **program.part("g", row, 2, column))
            self.assertEqual(shown["g"], expected)

    def test_a_bitset_begins_at_its_last_bit(self):
        program = Program()
        program.add("b", bitset(100), "1" * 50 + "0" * 50)
        program.add("s", vector(bitset(100)), ["1" * 50 + "0" * 50])
        shown = program.values(board=60)
        self.assertEqual(shown["b"], "'%s%s'@40 of 100 bits" % ("1" * 10, "0" * 50))
        self.assertTrue(shown["s"].startswith("#[1@0,40 0|100:" + "1" * 10 + "0"))
        shown = program.values(board=60, **program.part("b", 0, 1, 0))
        self.assertEqual(shown["b"], "'%s%s'@0 of 100 bits" % ("1" * 50, "0" * 10))

    def test_rows_of_any_length_move_together(self):
        """All of them move until the end of the longest one, from every row on."""
        program = Program()
        rows = [[1] * 3, [], [2] * 20, [3] * 8]
        program.add("g", vector(vector(INT)), rows)
        program.add("s", vector(STRING), ["a" * len(row) for row in rows])
        for first in range(4):
            shown = program.answer(columns=5, board=5, parts={
                program.key("g"): [first, 1, 100], program.key("s"): [first, 1, 100]})
            g, s = [it["value"] for it in shown["functions"][0]["variables"]]
            for found in (g["table"]["array"], s["board"]):
                self.assertEqual((found["longest"], found["column"], found["columns"]), (20, 15, 5))
                self.assertEqual(found["rows"][0]["content"]["length"], len(rows[first]))
        shown = program.values(columns=5, **program.part("g", 0, 4, 6))
        self.assertEqual(shown["g"], "[4@0,6 0|3: / 1|0: / 2|20:2 2 2 2 2 / 3|8:3 3]")

    def test_folded_arrays_tell_their_size_without_their_elements(self):
        program = Program()
        for name, kind, value in (
                ("a", vector(INT), [1, 2, 3]), ("g", vector(vector(INT)), [[1, 2], [3, 4]]),
                ("u", vector(vector(INT)), [[1], [3, 4]]), ("s", vector(STRING), ["ab", "cd"]),
                ("d", vector(deque(INT)), [[1, 2, 3], [4, 5, 6]]),
                ("b", vector(vector(BOOL)), [[1] * 70, [0] * 70]),
                ("c", vector(vector(vector(INT))), [[[1]]]), ("m", array(array(INT, 3), 2),
                                                              [[1, 2, 3], [4, 5, 6]]),
                ("i", INT, 7), ("p", pair(INT, vector(INT)), (1, [2]))):
            program.add(name, kind, value)
        keys = [key for key, _, _ in program.main.variables]
        elements = [address for address, size, _ in program.memory.parts if size == 8]
        program.memory.reads.clear()
        self.assertEqual(program.values(folded=keys), {
            "a": "folded [3]", "g": "folded [2, 2]", "u": "folded [2, None]",
            "s": "folded [2, 2]", "d": "folded [2, 3]", "b": "folded [2, 70]",
            "c": "folded [1, None]", "m": "folded [2, 3]", "i": "7", "p": "(1, {2})"})
        self.assertFalse(set(elements) & {address for address, _ in program.memory.reads})
        # A function that is folded only tells how many variables it has.
        program.memory.reads.clear()
        main, = program.answer(folded=[program.main.key])["functions"]
        self.assertEqual((main["folded"], main["variables"]), (len(keys), []))
        self.assertEqual(program.memory.reads, [])

    def test_what_stopped_comes_before_main(self):
        program = Program()
        inner = Function(program, "solve", False)
        inner.add("x", INT, 1)
        program.add("y", INT, 2)
        program.shown, program.is_cut = [inner, program.main], True
        answer = program.answer()
        self.assertIs(answer["tooDeep"], True)
        self.assertEqual([(it["name"], it["main"], [(at["name"], at["block"], at["key"])
                                                   for at in it["variables"]])
                          for it in answer["functions"]],
                         [("solve", False, [("x", "0-10", "solve()+0|0|x")]),
                          ("main", True, [("y", "0-10", "main()+0|0|y")])])
        program.shown = []
        self.assertEqual(program.answer(), {"tooDeep": True, "functions": []})


class Limits(unittest.TestCase):
    maxDiff = None

    def test_what_is_too_large_leaves_the_others_and_comes_back(self):
        program = Program()
        program.add("large", vector(vector(INT)), [[row] * 200 for row in range(400)])
        program.add("small", vector(INT), [1, 2])
        program.add("i", INT, 7)
        # 400 rows with 200 elements are 80,000.
        shown = program.values(columns=200, **program.part("large", 0, 400))
        self.assertEqual(shown, {"large": "limitExceeded", "small": "{1, 2}", "i": "7"})
        # The same rows with fewer columns, the first ones, and the last ones.
        self.assertTrue(program.values(columns=80, **program.part("large", 0, 400))["large"]
                        .startswith("[400@0,0 0|200:0 0"))
        shown = program.values(columns=2, **program.part("large", 398, 2, 500))
        self.assertEqual(shown["large"], "[400@398,198 398|200:398 398 / 399|200:399 399]")
        self.assertEqual(program.values(columns=2)["large"][:20], "[400@0,0 0|200:0 0 /")

    def test_what_is_asked_for_first_is_read_first(self):
        program = Program()
        for name in "abc":
            program.add(name, vector(vector(INT)), [[1] * 200] * 100)
        program.add("i", INT, 7)
        order = [program.key(name) for name in "cab"]
        shown = program.values(rows=100, columns=200, order=order)
        self.assertEqual([name for name in "abc" if shown[name] == "limitExceeded"], ["a", "b"])
        self.assertEqual(shown["i"], "7")
        shown = program.values(rows=100, columns=200, order=[program.key("b")])
        self.assertEqual([name for name in "abc" if shown[name] == "limitExceeded"], ["a", "c"])

    def test_arrays_that_are_only_counted_have_a_limit_too(self):
        cubes = vector(vector(vector(INT)))
        program = Program()
        start = program.memory.put(bytes(24 * 400001))
        program.add("many", cubes, raw=struct.pack("<3Q", *[start + 24 * 400001 * at
                                                            for at in (0, 1, 1)]))
        program.add("fits", cubes, raw=struct.pack("<3Q", *[start + 24 * 1000 * at
                                                            for at in (0, 1, 1)]))
        self.assertEqual(program.values(), {"many": "limitExceeded", "fits": "[0@0,0 ]"})

    def test_a_message_has_room_for_the_others(self):
        program = Program()
        program.add("board", vector(STRING), ["#" * 1000] * 1000)
        program.add("small", vector(STRING), ["ab"])
        shown = program.values(board=1000, **program.part("board", 0, 1000))
        self.assertEqual(shown, {"board": "limitExceeded", "small": "#[1@0,0 0|2:ab]"})
        shown = program.values(board=500, **program.part("board", 0, 1000))
        self.assertTrue(shown["board"].startswith("#[1000@0,0 0|1000:###"))

    def test_a_pair_that_is_too_large_is_not_read(self):
        program = Program()
        program.add("p", pair(INT, array(INT, 1 << 19)), (1, [0] * (1 << 19)))
        program.memory.reads.clear()
        self.assertEqual(program.values(), {"p": "limitExceeded"})
        self.assertEqual(program.memory.reads, [])

    def test_the_debugger_may_read_less_at_once(self):
        program = Program()
        program.add("a", vector(INT), list(range(100)))
        program.add("b", vector(INT), [1])

        def read(address, size):
            if size > 100:
                raise program.core.TooMuch
            return program.memory.read(address, size)

        program.read = read
        self.assertEqual(program.values(), {"a": "limitExceeded", "b": "{1}"})
        self.assertEqual(program.values(columns=3)["a"], "{0, 1, 2}@0 of 100")

    def test_the_time_begins_once_the_variables_are_known(self):
        program = Program()
        program.add("a", vector(INT), [1, 2])
        program.walk = 10 * program.seconds
        self.assertEqual(program.values(), {"a": "{1, 2}"})

    def test_no_time_is_a_limit_that_ends_with_the_next_reading(self):
        program = Program()
        program.add("a", vector(INT), [1, 2])
        program.add("i", INT, 7)
        program.add("m", MAP)
        program.seconds = 0
        limited = {"a": "limitExceeded", "i": "limitExceeded", "m": "unsupported"}
        self.assertEqual(program.values(), limited)
        del program.seconds
        self.assertEqual(program.values(), {"a": "{1, 2}", "i": "7", "m": "unsupported"})


class Memories(unittest.TestCase):
    """Memory in which nothing was made yet, or where something else is now."""
    maxDiff = None

    def check(self, kind, expected, *words):
        """A `kind` with these words is shown as `expected`. A small number is a place in memory
        that is there, and one that is no place is a text here."""
        program = Program()
        near = program.memory.put(bytes(4096))
        raw = struct.pack("<%dQ" % len(words), *[
            near + word if isinstance(word, int) and 0 < word < 4096 else int(word)
            for word in words])
        program.add("v", kind, raw=raw.ljust(kind.size, b"\0"))
        program.add("i", INT, 7)
        with self.subTest(kind.name, words=words):
            self.assertEqual(program.values(), {"v": expected, "i": "7"})
            self.assertEqual(program.values(folded=[program.key("v")])["i"], "7")

    def test_what_holds_no_container(self):
        far = 1 << 50
        self.check(vector(INT), "{0, 0}", 8, 16, 32)
        for words in ((16, 8, 32), (8, 32, 16), (8, 14, 16), (8, 16, 18), (0, 8, 8), (10, 14, 14),
                      (far, far + (1 << 33), far + (1 << 33)), (far, far + 8, far + 8)):
            self.check(vector(INT), "unreadable", *words)
        self.check(vector(BOOL), "{0, 0, 0}", 64, 0, 64, "3")
        for words in ((64, 0, 32, 0), (64, "1", 64, "3"), (64, 0, 64, "64"), (64, 0, 66, 0),
                      (far, 0, far + (1 << 33), 0), (far, 0, far, "3")):
            self.check(vector(BOOL), "unreadable", *words)
        self.check(STRING, r'"\x00\x00"', 8, "2")
        for words in ((8, 1 << 33), (far, "5"), (4090, "10")):
            self.check(STRING, "unreadable", *words)
        # A place in its piece, the piece, and where that stands in the table.
        first, last = (512, 512, 1024, 16), (516, 512, 1024, 16)
        self.check(deque(INT), "{0}", 8, "3", *first, *last)
        for words in ((0, 0, *first, *last), (8, "3", 508, *first[1:], *last),
                      (8, "3", *first, 516, 512, 1020, 16), (8, "3", *first, 1024, *last[1:]),
                      (8, "3", *first, 514, *last[1:]), (8, "3", *first, *last[:3], 64),
                      (8, "3", *first, *last[:3], 20), (24, "3", *first, *last),
                      (8, "3", 520, *first[1:], 516, *last[1:]), (8, 1 << 33, *first, *last)):
            self.check(deque(INT), "unreadable", *words)

    def test_a_deque_that_was_moved_is_empty(self):
        program = Program()
        program.add("d", deque(INT), raw=bytes(80))
        self.assertEqual(program.values(), {"d": "{}"})

    def test_a_row_that_cannot_be_read_leaves_the_others(self):
        program = Program()
        good, table = vector(INT).make(program.memory, [1, 2]), vector(vector(INT))
        for name, bad in (("order", struct.pack("<3Q", 16, 8, 24)),
                          ("nowhere", struct.pack("<3Q", 1 << 50, (1 << 50) + 4, (1 << 50) + 4))):
            start = program.memory.put(good + bad + good)
            program.add(name, table, raw=struct.pack("<3Q", start, start + 72, start + 72))
        rows = "[3@0,0 0|2:1 2 / 1|? / 2|2:1 2]"
        self.assertEqual(program.values(), {"order": rows, "nowhere": rows})
        keys = [program.key("order"), program.key("nowhere")]
        self.assertEqual(program.values(folded=keys),
                         {"order": "folded [3, None]", "nowhere": "folded [3, None]"})

    def test_whatever_else_the_debugger_raises_takes_the_variable(self):
        """As a place behind the last one that there can be, which GDB does not even look at."""
        program = Program()
        texts = STRING.make(program.memory, "x" * 100) + struct.pack("<2Q16x", (1 << 64) - 5, 100)
        start = program.memory.put(texts)
        program.add("v", vector(STRING), raw=struct.pack("<3Q", start, start + 64, start + 64))
        program.add("i", INT, 7)
        self.assertEqual(program.values(), {"v": "unreadable", "i": "7"})
        shown = program.values(**program.part("v", 0, 1))
        self.assertTrue(shown["v"].startswith("#[2@0,0 0|100:xxx"))


class Variables(unittest.TestCase):
    maxDiff = None

    def test_a_type_that_raises_takes_only_its_variable(self):
        class Raising(Type):
            def argument(self, at):
                raise self.arguments[0]

        # What the debugger cannot tell of a type is not supported. A mistake is told apart.
        for error, expected in ((RuntimeError("no such type"), "unsupported"),
                                (AttributeError("bitpos"), "unreadable"),
                                (TypeError("no fields"), "unreadable")):
            program = Program()
            program.add("a", vector(INT), [1])
            program.add("v", Raising("class", "std::vector<own>", 24, arguments=(error,)),
                        raw=bytes(24))
            program.add("i", INT, 7)
            self.assertEqual(program.values(), {"a": "{1}", "v": expected, "i": "7"})

    def test_a_value_that_raises_takes_only_its_variable(self):
        program = Program()
        for name, kind, value in (("a", vector(INT), [1]), ("i", INT, 7), ("s", STRING, "x")):
            program.add(name, kind, value)
        program.main.variables[1][2].address = ValueError("in a register")
        self.assertEqual(program.values(), {"a": "{1}", "i": "unreadable", "s": '"x"'})

    def test_an_array_whose_length_changes_is_looked_at_every_time(self):
        for kind in (INT, vector(INT)):
            program = Program()
            values = [[at] for at in range(5)] if kind is not INT else list(range(5))
            variable = program.add("a", array(kind, 5, is_changing=True), values)
            for count in (5, 2, 0, 3):
                variable.kind = array(kind, count, is_changing=True)
                shown = program.values()["a"]
                self.assertEqual(
                    shown, "{%s}" % ", ".join(map(str, range(count))) if kind is INT
                    else "[%d@0,0 %s]" % (count, " / ".join("%d|1:%d" % (at, at)
                                                            for at in range(count))))
            variable.kind = array(kind, -1, is_changing=True)
            self.assertEqual(program.values()["a"], "unreadable")
        program = Program()
        program.add("m", array(MAP, 5, is_changing=True), raw=bytes(240))
        self.assertEqual(program.values(), {"m": "unsupported"})

    def test_long_names_are_cut(self):
        program = Program()
        program.add("x" * 300, INT, 7)
        self.assertEqual(program.values(), {"x" * 199 + "\u2026": "7"})


class Source(unittest.TestCase):
    def test_no_debugger_is_in_it(self):
        """It names none and imports nothing but these."""
        names, imported = set(), set()
        for node in ast.walk(ast.parse(TEXT)):
            if isinstance(node, ast.Import):
                imported |= {it.name for it in node.names}
            self.assertNotIsInstance(node, ast.ImportFrom)
            if isinstance(node, ast.Name):
                names.add(node.id)
        self.assertEqual(imported, {"array", "collections", "json", "math", "struct", "time"})
        self.assertFalse(names & {"gdb", "lldb", "__import__", "importlib", "exec", "eval"})


if __name__ == "__main__":
    unittest.main()
