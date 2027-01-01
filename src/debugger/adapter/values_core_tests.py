"""Tests of `values_core.py` without a debugger: the types and the memory are made here by hand.

    python -B src/debugger/adapter/values_core_tests.py

CI runs them in Python 3.9, the oldest one in which `values_core.py` has to work. What the real
compiler makes is checked with GDB (`owner_windows_gdb_values_tests.rs`).
"""
import ast
import copy
import json
import math
import os
import random
import re
import struct
import types
import unittest

FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "values_core.py")
with open(FILE, encoding="utf-8") as _file:
    TEXT = _file.read()
CODE = compile(TEXT, "atc-values-core", "exec")


def load():
    """The shared part, as the launch hook makes it from its text. `mistakes` has what was raised that
    no reading expects: on the screen that is one more value that cannot be read."""
    core = types.ModuleType("atc_values_core")
    exec(CODE, core.__dict__)
    core.mistakes = []
    told = core.Reader.told

    def watched(*arguments):
        try:
            return told(*arguments)
        except (core.TooMuch, core.Unreadable, core.Broken):
            raise
        except Exception as error:
            core.mistakes.append(error)
            raise

    core.Reader.told = watched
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
        self.made_from = more.get("bases", ())

    def shape(self):
        """Everything that a debugger compares."""
        return (self.sort, self.name, self.size, self.is_signed, self.length,
                self.inner and self.inner.shape(),
                [(name, place, kind.shape()) for name, (place, kind) in self.members.items()],
                [(place, kind.shape()) for place, kind in self.made_from])

    def __eq__(self, other):
        return self is other or self.shape() == other.shape()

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

    def bases(self):
        if self.sort != "class":
            raise TypeError("no class has been asked for its bases")
        return self.made_from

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
SIZE = integer("unsigned long long", 8, False)
MAP = Type("class", "std::map<int, int>", 48, lambda memory, value: bytes(48))
ENUM = Type("other", "Color", 4, lambda memory, value: bytes(4))


def pointer(element):
    return Type("pointer", "", 8, lambda memory, value: struct.pack("<Q", value), element=element)


def struct_of(name, size, members=None, bases=()):
    """A class of the library that no variable has."""
    return Type("class", name, size, members=members or {}, bases=bases)


ALLOCATOR = struct_of("std::allocator<T>", 1)


def with_impl(size, members):
    """What the containers of libstdc++ are made from: the members are in a class that is a base of
    `_M_impl`, behind the one of the allocator."""
    data = struct_of("Impl_data", size, members)
    impl = struct_of("Impl", size, bases=((0, ALLOCATOR), (0, data)))
    return ((0, struct_of("Base", size, {"_M_impl": (0, impl)})),)


def joined(memory, element, values):
    return b"".join([element.make(memory, value) for value in values])


def make_text(memory, value):
    raw = value if isinstance(value, bytes) else value.encode("utf-8")
    return struct.pack("<2Q16x", memory.put(raw + b"\0"), len(raw))


STRING_NAME = "std::__cxx11::basic_string<char, std::char_traits<char>, std::allocator<char> >"


def text_members(character=CHAR, length=SIZE):
    hider = struct_of("Alloc_hider", 8, {"_M_p": (0, pointer(character))}, ((0, ALLOCATOR),))
    return {"_M_dataplus": (0, hider), "_M_string_length": (8, length)}


STRING = Type("class", STRING_NAME, 32, make_text, members=text_members())


def of(template, *arguments):
    names = [it.name if isinstance(it, Type) else str(it) for it in arguments]
    return "%s<%s >" % (template, ", ".join(names))


def vector_bases(element, limit=None):
    place = pointer(element)
    return with_impl(24, {"_M_start": (0, place), "_M_finish": (8, place),
                          "_M_end_of_storage": (16, limit or place)})


def bits_bases(word=SIZE, offset=UNSIGNED):
    base = struct_of("Bit_iterator_base", 16, {"_M_p": (0, pointer(word)),
                                               "_M_offset": (8, offset)})
    place = struct_of("Bit_iterator", 16, bases=((0, base),))
    return with_impl(40, {"_M_start": (0, place), "_M_finish": (16, place),
                          "_M_end_of_storage": (32, pointer(word))})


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
                arguments=(element,),
                bases=bits_bases() if element is BOOL else vector_bases(element))


def deque_bases(element, last=None, node=None):
    place = pointer(element)
    end = {"_M_cur": (0, place), "_M_first": (8, place), "_M_last": (16, last or place),
           "_M_node": (24, node or pointer(place))}
    end = struct_of("Deque_iterator", 32, end)
    return with_impl(80, {"_M_map": (0, pointer(place)), "_M_map_size": (8, SIZE),
                          "_M_start": (16, end), "_M_finish": (48, end)})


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

    return Type("class", of("std::deque", element), 80, make, arguments=(element,),
                bases=deque_bases(element))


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


def tuple_bases(elements, places, at=0):
    """What lies around the elements from `at` on: each of them is in a base of its own, and those
    behind it are in another one."""
    if at == len(elements):
        return ()
    element = elements[at]
    head = Type("class", "std::_Head_base<%d>" % at, element.size, align=element.align,
                arguments=(at, element), members={"_M_head_impl": (0, element)})
    rest = tuple_bases(elements, places, at + 1)
    behind = Type("class", "std::_Tuple_impl<%d>" % (at + 1), places[at], bases=rest)
    return (*(((0, behind),) if rest else ()), (places[at], head))


def tuple_of(*elements):
    """The last element lies first, as libstdc++ has it."""
    places, end = [], 0
    for element in reversed(elements):
        places.insert(0, aligned(end, element))
        end = places[0] + element.size
    align = max([element.align for element in elements], default=1)
    size = -(-end // align) * align or 1

    def make(memory, values):
        raw = bytearray(size)
        for element, place, value in zip(elements, places, values):
            raw[place:place + element.size] = element.make(memory, value)
        return bytes(raw)

    impl = Type("class", "std::_Tuple_impl<0>", size, bases=tuple_bases(elements, places))
    return Type("class", of("std::tuple", *elements), size, make, align=align, arguments=elements,
                bases=((0, impl),))


def array(element, count, **more):
    """An array of C."""
    return Type("array", "", element.size * count, align=element.align, element=element,
                count=count, make=lambda memory, values: joined(memory, element, values), **more)


def std_array(element, count):
    return Type("class", of("std::array", element, count), element.size * count or 1,
                array(element, count).make, align=element.align, arguments=(element, count),
                members={"_M_elems": (0, array(element, count))} if count else {})


def bitset_bases(count, size, word=SIZE):
    words = size // word.size
    held = {"_M_w": (0, array(word, words) if words > 1 else word)} if count else {}
    return ((0, struct_of("Base_bitset", size, held)),)


def bitset(count, word=SIZE):
    size = -(-count // (word.size * 8)) * word.size or 1
    return Type("class", of("std::bitset", count), size, arguments=(count,),
                bases=bitset_bases(count, size, word),
                make=lambda memory, text: int(text or "0", 2).to_bytes(size, "little"))


def modint(template="static_modint"):
    return Type("class", of("atcoder::" + template, 7), 4, UNSIGNED.make, align=4,
                members={"_v": (0, UNSIGNED)})


def resized(kind, size):
    """A class with the same members, and something behind them."""
    kind = copy.copy(kind)
    kind.name, kind.key, kind.size = kind.name + " own", kind.name + " own", size
    return kind


def told(kind):
    return "pointer to " + told(kind.inner) if kind.sort == "pointer" else kind.name


def others(kind):
    """What could stand in the place of a type and has its size, each with what is other."""
    if kind.sort == "pointer":
        yield "is a number", SIZE
        for _, other in ((None, FLOAT),) if kind.inner.sort != "pointer" else others(kind.inner):
            if other.sort != "class":
                yield "points to " + told(other), pointer(other)
    elif kind.sort == "array":
        yield "holds float", array(FLOAT, kind.size // 4)
        for count in (kind.length - 1, kind.length + 1):
            yield "has %d" % count, array(kind.inner, count)
    elif kind.sort == "int":
        yield "is a fraction", FLOAT if kind.size == 4 else DOUBLE
        yield "has another size", SHORT
    else:
        yield "is a number", SIZE
    yield "is a class", struct_of("Own", kind.size)


def changed(kind, path=""):
    """A class with one change in a member of it, or in one of a member or of a base, for every such
    change."""
    def with_parts(**parts):
        found = copy.copy(kind)
        vars(found).update(parts)
        return found

    for name, (place, inner) in kind.members.items():
        def with_member(member, name=name):
            rest = {at: it for at, it in kind.members.items() if at != name}
            return with_parts(members={**rest, member[0]: member[1]})

        yield path + name + " has another name", with_member((name + "x", (place, inner)))
        yield path + name + " lies elsewhere", with_member((name, (place + 8, inner)))
        for what, other in others(inner):
            yield path + name + " " + what, with_member((name, (place, other)))
        if inner.sort == "class":
            for what, other in changed(inner, path + name + "."):
                yield what, with_member((name, (place, other)))
    for at, (place, base) in enumerate(kind.made_from):
        def with_base(place, base, at=at):
            return with_parts(made_from=(
                *kind.made_from[:at], (place, base), *kind.made_from[at + 1:]))

        if base is not ALLOCATOR:
            yield path + base.name + " lies elsewhere", with_base(place + 8, base)
        for what, other in changed(base, path):
            yield what, with_base(place, other)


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
        except Exception as error:  # noqa: BLE001
            core.mistakes.append(error)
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
    """A program that stands in `main`, and the layer through which it is read. Whatever is raised
    fails the test, also while a type is looked at, apart from what is `expected`."""
    seconds = 1.0
    expected = ()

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

    def add(self, name, kind, value=None, raw=None, **more):
        return self.main.add(name, kind, value, raw, **more)

    def key(self, name):
        return next(key for key, _, variable in self.main.variables if variable.name == name)

    def answer(self, **view):
        """The whole message for a view."""
        asked = {"view": 1, "visible": True, "order": [], "folded": [], "parts": {}, "rows": 12,
                 "columns": 40, "board": 60, "text": 60}
        asked.update(view)
        line = self.core.collect(self, self.core.View(json.dumps(asked)), {"stop": 3, "view": 1})
        mistakes = [it for it in self.core.mistakes if not isinstance(it, self.expected)]
        assert not mistakes, mistakes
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
            (pair(INT, pair(LONG, CHAR)), (1, (2, "c")), "(1, (2, 'c'))"),
            (tuple_of(INT, STRING, CHAR), (1, "z", "c"), """(1, "z", 'c')"""),
            (tuple_of(CHAR, LONG, BOOL, SHORT), ("a", 2, 1, 3), "('a', 2, true, 3)"),
            (tuple_of(LONG), (5,), "(5)"), (tuple_of(), (), "()"),
            (tuple_of(INT, tuple_of(INT, pair(CHAR, INT))), (1, (2, ("c", 3))),
             "(1, (2, ('c', 3)))"))

    def test_what_is_not_supported(self):
        for kind in (MAP, ENUM, pointer(INT), vector(MAP), deque(pointer(INT)), array(ENUM, 2),
                     pair(INT, MAP), tuple_of(INT, MAP), tuple_of(pointer(INT)), std_array(MAP, 0), vector(vector(ENUM)),
                     adapter("std::queue", vector(MAP)),
                     Type("class", "Edge", 16), Type("class", "std::vector<int>", 24),
                     Type("class", "std::pair<int, int>", 8), Type("bool", "Wide", 4),
                     # The library with checks has other ones, and so has the one before C++11.
                     Type("class", "std::__debug::vector<int>", 56, arguments=(INT,)),
                     Type("class", "std::basic_string<char>", 8, arguments=(CHAR,)),
                     # Another size than that of the class with this name.
                     resized(vector(INT), 32), resized(vector(BOOL), 48), resized(STRING, 40),
                     resized(deque(INT), 88), resized(bitset(9), 24),
                     resized(std_array(INT, 3), 16)):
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
            (std_array(INT, 0), [], "{}"),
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

    def test_tuples_in_containers_and_containers_in_tuples(self):
        three = tuple_of(INT, INT, INT)
        far = "1" * 100
        self.check(
            (vector(three), [(1, 2, 3), (4, 5, 6)], "{(1, 2, 3), (4, 5, 6)}"),
            (vector(vector(tuple_of(INT, CHAR))), [[(1, "a")], []], "[2@0,0 0|1:(1, 'a') / 1|0:]"),
            (deque(three), [(1, 2, 3)], "{(1, 2, 3)}"), (array(three, 1), [(1, 2, 3)], "{(1, 2, 3)}"),
            (adapter("std::priority_queue", vector(three)), [(4, 5, 6), (1, 2, 3)],
             "{(4, 5, 6), (1, 2, 3)} heap"),
            (tuple_of(INT, vector(INT), deque(INT)), (1, [2, 3], []), "(1, {2, 3}, {})"),
            (tuple_of(vector(three), STRING), ([(1, 2, 3)], "x"), '({(1, 2, 3)}, "x")'),
            # What is cut at its left gets the room that the others leave, wherever it stands.
            (tuple_of(INT, bitset(100), STRING), (1, far, "ab"), '(1, \u2026%s, "ab")' % ("1" * 48)),
            (tuple_of(bitset(100), bitset(100), INT), (far, far, 7),
             "(\u2026%s, \u2026%s, 7)" % ("1" * 25, "1" * 26)))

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


class Members(unittest.TestCase):
    """Two files that were compiled apart can have classes of the same name and size with something
    else in them. What was read of such a one would look like a value."""
    maxDiff = None
    # A type, a value of it, how that is shown, and which members no reading looks at.
    READ = (
        (vector(INT), [1, 2], "{1, 2}", ()),
        (vector(BOOL), [1, 0], "{1, 0}", ("_M_end_of_storage",)),
        (STRING, "ab", '"ab"', ()),
        (deque(INT), [1, 2], "{1, 2}", ()),
        (bitset(9), "0" * 8 + "1", "'000000001'@0 of 9 bits", ()),
        (bitset(9, UNSIGNED), "0" * 8 + "1", "'000000001'@0 of 9 bits", ()),
        (bitset(70), "0" * 69 + "1", "'%s1'@10 of 70 bits" % ("0" * 59), ()),
        (bitset(70, UNSIGNED), "0" * 69 + "1", "'%s1'@10 of 70 bits" % ("0" * 59), ()),
        (std_array(INT, 2), [1, 2], "{1, 2}", ()),
        (pair(INT, INT), (1, 2), "(1, 2)", ()),
        (tuple_of(INT, INT), (1, 2), "(1, 2)", ()),
        (tuple_of(INT, vector(INT), INT), (1, [2], 3), "(1, {2}, 3)", ()),
        (adapter("std::queue", deque(INT)), [1, 2], "{1, 2}", ()),
        (modint(), 5, "5", ()),
    )

    def test_every_member_that_is_read_is_checked(self):
        for kind, value, shown, unread in self.READ:
            tried = 0
            for what, other in changed(kind):
                self.assertEqual((other.name, other.size), (kind.name, kind.size))
                # What the member itself says of these is used: where it is, and what a pair has.
                if kind.name.startswith("std::pair") and "has another name" not in what \
                        or kind.name.startswith("atcoder") and "lies elsewhere" in what:
                    continue
                tried += 1
                is_read = what.split(" ")[0].split(".")[-1] not in unread
                expected = {"this": shown, "other": "unsupported" if is_read else shown}
                for order in (("this", "other"), ("other", "this")):
                    with self.subTest(kind.name, what=what, order=order):
                        program = Program()
                        raw = kind.make(program.memory, value).ljust(96, b"\0")
                        for at, name in enumerate(order):  # The first one alone, and then both.
                            program.add(name, kind if name == "this" else other, raw=raw)
                            self.assertEqual(program.values(),
                                             {name: expected[name] for name in order[:at + 1]})
            self.assertGreater(tried, 1, kind.name)

    def test_the_changes_are_those_that_matter(self):
        """So that the test above does not lose one of them without a word."""
        seen = {what for what, _ in changed(vector(INT))}
        for expected in ("_M_impl is a number", "_M_impl._M_start has another name",
                         "_M_impl._M_finish lies elsewhere", "_M_impl._M_end_of_storage is a class",
                         "_M_impl._M_start points to float"):
            self.assertIn(expected, seen)
        seen = {what for what, _ in changed(deque(INT))}
        for expected in ("_M_impl._M_map points to pointer to float",
                         "_M_impl._M_map_size has another size",
                         "_M_impl._M_finish._M_node lies elsewhere"):
            self.assertIn(expected, seen)
        seen = {what for what, _ in changed(std_array(INT, 2))}
        self.assertLessEqual({"_M_elems holds float", "_M_elems has 1", "_M_elems has 3"}, seen)

    def test_bits_lie_in_words_without_a_sign(self):
        small = integer("unsigned short", 2, False)
        for kind, bases in ((vector(BOOL), bits_bases(LONG)), (vector(BOOL), bits_bases(small)),
                            (bitset(70), bitset_bases(70, 16, LONG)),
                            (bitset(70), bitset_bases(70, 16, small))):
            other = copy.copy(kind)
            other.made_from = bases
            value = [1] if kind.size == 40 else "1"
            program = Program()
            program.add("v", other, raw=kind.make(program.memory, value))
            self.assertEqual(program.values(), {"v": "unsupported"})

    def test_a_single_word_of_bits_is_as_large_as_the_bitset(self):
        """All bytes of the bitset are read as its bits. Those behind a smaller one are not."""
        kind = bitset(9)
        other = copy.copy(kind)
        other.made_from = ((0, struct_of("Base_bitset", 8, {"_M_w": (0, UNSIGNED)})),)
        self.assertEqual((kind.size, UNSIGNED.size), (8, 4))
        for it, shown in ((kind, "'000000001'@0 of 9 bits"), (other, "unsupported")):
            program = Program()
            program.add("b", it, "000000001")
            self.assertEqual(program.values(), {"b": shown})

    def test_every_element_of_a_tuple_is_found_once(self):
        """By the number that its base has, and as many as the type says."""
        kinds = INT, INT, INT
        good = tuple_of(*kinds)
        (_, impl), = good.made_from
        places = [8, 4, 0]

        def numbered(*numbers):
            bases = tuple((place, Type("class", "std::_Head_base<%d>" % at, 4, arguments=(number, INT),
                                       members={"_M_head_impl": (0, INT)}))
                          for at, (number, place) in enumerate(zip(numbers, places)))
            kind = copy.copy(good)
            kind.made_from = ((0, Type("class", impl.name, impl.size, bases=bases)),)
            return kind

        for numbers, shown in (((0, 1, 2), "(1, 2, 3)"), ((0, 1), "unsupported"),
                               ((0, 1, 1), "unsupported"), ((0, 2, 1), "unsupported"),
                               ((1, 2, 3), "unsupported"), ((), "unsupported")):
            program = Program()
            program.add("t", numbered(*numbers), raw=good.make(program.memory, (1, 2, 3)))
            self.assertEqual(program.values(), {"t": shown}, numbers)

    def test_members_of_the_same_name_deep_inside(self):
        """What lies around them is the same."""
        fake = copy.copy(vector(INT))
        fake.made_from = vector_bases(FLOAT)
        for around, value, shown in (
                (lambda inner: pair(INT, inner), (1, [2]), "(1, {2})"),
                (vector, [[2]], "[1@0,0 0|1:2]"), (deque, [[2]], "[1@0,0 0|1:2]"),
                (lambda inner: array(inner, 1), [[2]], "[1@0,0 0|1:2]"),
                (lambda inner: vector(pair(INT, inner)), [(1, [2])], "{(1, {2})}")):
            good, bad = around(vector(INT)), around(fake)
            self.assertEqual((good.name, good.size), (bad.name, bad.size))
            for order in ("good bad good", "bad good bad", "good", "bad"):
                with self.subTest(good.name, order=order):
                    program = Program()
                    for at, which in enumerate(order.split()):
                        program.add("v%d" % at, good if which == "good" else bad, value)
                    self.assertEqual(
                        list(program.values().values()),
                        [shown if which == "good" else "unsupported" for which in order.split()])

    def test_a_class_without_a_place_for_a_member_is_none_of_the_library(self):
        """As a virtual base, whose place only the value tells."""
        kind = copy.copy(vector(INT))
        kind.made_from = ()
        program = Program()
        program.add("v", kind, raw=bytes(24))
        self.assertEqual(program.values(), {"v": "unsupported"})

    def test_a_type_is_looked_at_once(self):
        """Another variable of it, and another object for the same type, need no look at its
        members."""
        asked = []

        class Counted(Type):
            def bases(self):
                asked.append(self.name)
                return super().bases()

        first, second = vector(INT), vector(INT)
        first.__class__ = second.__class__ = Counted
        program = Program()
        program.add("a", first, [1])
        looks = len(asked)
        self.assertGreater(looks, 0)
        program.add("b", first, [2])
        program.add("c", second, [3])
        self.assertEqual(len(asked), looks)
        self.assertEqual(program.values(), {"a": "{1}", "b": "{2}", "c": "{3}"})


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

    def test_a_large_variable_leaves_something_for_the_others(self):
        """Elements, arrays that are only counted, and reads: whether it fits or not, those behind it
        have what a usual array needs."""
        cubes, words = vector(vector(vector(INT))), vector(vector(STRING))
        grid = vector(vector(INT)), [[1] * 200] * 160
        names = words, [["x" * 20] * 60] * 100
        usual = {"grid": (grid[0], [[at] * 20 for at in range(50)]),
                 "cube": (cubes, [[[at]] for at in range(50)]),
                 "words": (words, [["y" * 20] * 20] * 5)}
        for name, large in (
                ("elements", [grid] * 4), ("reads", [names] * 4),
                # One with so many rows, and then one that takes nearly all that was left once.
                ("counted", [(cubes, 380000), (cubes, 19990), (cubes, 380000)])):
            with self.subTest(name):
                program = Program()
                for at, (kind, value) in enumerate(large):
                    raw = None
                    if isinstance(value, int):
                        row = in_vector(program, 1, (INT, INT.make(program.memory, 1)))
                        kind, raw = in_vector(program, value, in_vector(program, 1, row))
                    program.add("large%d" % at, kind, value, raw)
                for it, (kind, value) in usual.items():
                    program.add(it, kind, value)
                shown = program.values(rows=200, columns=200)
                self.assertEqual(shown["large%d" % (len(large) - 1)], "limitExceeded")
                self.assertFalse([it for it in usual if shown[it] == "limitExceeded"])
                self.assertLessEqual(len(program.memory.reads), program.core.MAX_READS)

    def test_the_time_is_looked_at_before_every_read(self):
        """However slow one of them is, the program never waits for more than the next one."""
        program = Program()
        program.add("i", INT, 7)
        program.add("v", vector(pair(INT, STRING)), [(1, "x" * 20)] * 150)
        program.add("p", pair(INT, vector(STRING)), (1, ["y" * 20] * 150))
        program.seconds = 0.02

        def read(address, size):
            program.clock.now += 0.001
            return program.memory.read(address, size)

        program.read = read
        program.memory.reads.clear()
        self.assertEqual(program.values(columns=200, text=1000),
                         {"i": "7", "v": "limitExceeded", "p": "limitExceeded"})
        self.assertLessEqual(len(program.memory.reads), 21)

    def test_a_pair_with_an_array_is_read_among_the_arrays(self):
        """Small values come first, then what atc asks for, in its order, and then the others. Only
        the place on the screen stays."""
        program = Program()
        numbers = vector(INT)
        for name, kind, value in (
                ("p", pair(INT, numbers), (1, [2])), ("a", numbers, [3]),
                ("q", pair(INT, pair(numbers, INT)), (1, ([4], 5))), ("b", numbers, [6]),
                ("i", INT, 7), ("s", tuple_of(INT, STRING), (8, "x")),
                ("t", tuple_of(INT, numbers, INT), (9, [8], 7))):
            program.add(name, kind, value)
        places = {variable.address: variable.name for _, _, variable in program.main.variables}

        def order(*asked):
            program.memory.reads.clear()
            shown = program.values(order=[program.key(name) for name in asked])
            self.assertEqual(list(shown), list("paqbist"))
            self.assertEqual(shown, {"p": "(1, {2})", "a": "{3}", "q": "(1, ({4}, 5))", "b": "{6}",
                                     "i": "7", "s": '(8, "x")', "t": "(9, {8}, 7)"})
            return "".join(places.get(address, "") for address, _ in program.memory.reads)

        self.assertEqual(order(), "ispaqbt")
        self.assertEqual(order("b", "t", "q"), "isbtqpa")
        self.assertEqual(order("q", "s", "a"), "siqapbt")

    def test_what_is_selected_and_visible_is_there_between_large_ones(self):
        """Also if these are pairs with containers."""
        program = Program()
        large = vector(vector(INT)), [[1] * 200] * 200
        for name in "abc":
            program.add(name, *large)
            program.add(name * 2, pair(INT, large[0]), (1, large[1]))
        program.add("selected", vector(vector(INT)), [[2] * 200] * 100)
        program.add("visible", pair(INT, vector(INT)), (3, [4] * 500))
        program.add("i", INT, 7)
        for name in "def":
            program.add(name, *large)
            program.add(name * 2, pair(INT, large[0]), (1, large[1]))
        order = [program.key("selected"), program.key("visible")]
        shown = program.values(rows=200, columns=200, text=1000, board=1000, order=order)
        self.assertTrue(shown["selected"].startswith("[100@0,0 0|200:2 2"), shown["selected"][:60])
        self.assertTrue(shown["visible"].startswith("(3, {4, 4"), shown["visible"][:60])
        self.assertEqual((shown["i"], shown["a"], shown["f"]), ("7", *["limitExceeded"] * 2))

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


def view_of(width):
    """What atc asks for when the variables have so many columns (`ViewSize::of_area`)."""
    return {"rows": 10, "columns": min(width // 3 + 1, 200), "board": width, "text": width}


def in_pair(program, first, second):
    """A `pair` of two that are given by their types and bytes."""
    (one, raw), (other, more) = first, second
    kind = pair(one, other)
    place = kind.members["second"][0]
    return kind, (raw.ljust(place, b"\0") + more).ljust(kind.size, b"\0")


def in_vector(program, count, element):
    """A `vector` with the same element again and again."""
    kind, raw = element
    start = program.memory.put(raw * count)
    end = start + len(raw) * count
    return vector(kind), struct.pack("<3Q", start, end, end)


def nested(program, depth, count=40, beside=None):
    """A `vector` in a `vector` and so on, each in a pair with `beside` if that is given. There are only
    a few bytes, however deep it is."""
    value = INT, INT.make(program.memory, 5)
    for _ in range(depth):
        value = in_vector(program, count, value)
        value = value if beside is None else in_pair(program, beside, value)
    return value


class Nesting(unittest.TestCase):
    """Values that lie in each other on one line: what has no room there is not read."""
    maxDiff = None
    WIDTHS = (80, 120, 200, 1000)

    def heavy(self, program):
        """Each of them took all the time of a reading once, and `i` was not read any more."""
        number = INT, INT.make(program.memory, 1)
        word = STRING, STRING.make(program.memory, "ab")
        words = in_vector(program, 90, (STRING, STRING.make(program.memory, "abcdefgh")))
        return {
            "p": (in_pair(program, number, nested(program, 2)), "(1, {{5, 5, "),
            "q": (in_pair(program, word, words), '("ab", {"abcdefgh", "abc'),
            "r": (in_pair(program, nested(program, 3), number), "({{{5, 5, "),
            "s": (in_pair(program, word, in_vector(program, 70, in_pair(program, word, words))),
                  '("ab", {("ab", {"abcdefgh", '),
        }

    def test_small_values_are_there_behind_deep_ones(self):
        """In the function in which it stopped and in `main`, for every width."""
        program = Program()
        solve = Function(program, "solve", False)
        program.shown = [solve, program.main]
        starts = {}
        for function in program.shown:
            for name, ((kind, raw), start) in self.heavy(program).items():
                function.add(name, kind, raw=raw)
                starts[name] = start
            function.add("i", INT, 7)
            function.add("j", INT, 8)
        for width in self.WIDTHS:
            program.memory.reads.clear()
            functions = program.answer(**view_of(width))["functions"]
            self.assertLess(len(program.memory.reads), 500, width)
            self.assertEqual([it["name"] for it in functions], ["solve", "main"])
            for function in functions:
                shown = {it["name"]: text(it["value"]) for it in function["variables"]}
                self.assertEqual((shown.pop("i"), shown.pop("j")), ("7", "8"), width)
                self.assertEqual(shown.keys(), starts.keys())
                for name, found in shown.items():
                    self.assertTrue(found.startswith(starts[name]), (width, name, found[:60]))
                    self.assertEqual((len(found), found[-1]), (width, "\u2026"))

    def test_one_more_level_does_not_multiply_the_reads(self):
        """What is read for it is the way down to the elements that have room."""
        for is_mixed in (False, True):
            for width in self.WIDTHS:
                counts = []
                for depth in range(1, 9):
                    program = Program()
                    word = STRING, STRING.make(program.memory, "ab")
                    kind, raw = nested(program, depth, beside=word if is_mixed else None)
                    number = INT, INT.make(program.memory, 1)
                    kind, raw = in_pair(program, number, (kind, raw))
                    program.add("p", kind, raw=raw)
                    program.memory.reads.clear()
                    shown = program.values(**view_of(width))["p"]
                    start = '("ab", {' if is_mixed else "{"
                    self.assertTrue(shown.startswith("(1, " + start * depth + "5, 5"), shown[:99])
                    counts.append(len(program.memory.reads))
                # The second level has as many of the first one as there is room for. From there on
                # every level is one more thing on the way down.
                self.assertLess(counts[1], 30, (width, counts))
                for before, count in zip(counts[1:], counts[2:]):
                    self.assertLessEqual(count, before + 3, (width, counts))

    def test_no_more_of_a_long_text_is_read_than_there_is_room(self):
        long = "abc" * 1000000
        one = pair(INT, STRING)
        cases = (
            (STRING, long, '"abcabc'), (one, (1, long), '(1, "abcabc'),
            (pair(STRING, STRING), (long, long), '("abcabc'),
            (pair(INT, vector(STRING)), (1, [long] * 3), '(1, {"abcabc'),
            (pair(INT, pair(INT, one)), (1, (2, (3, long))), '(1, (2, (3, "abcabc'),
            (vector(one), [(1, long)] * 3, '{(1, "abcabc'),
            (tuple_of(INT, STRING, STRING), (1, long, long), '(1, "abcabc'),
            (tuple_of(INT, vector(tuple_of(STRING, INT))), (1, [(long, 2)] * 3), '(1, {("abcabc'))
        for width in self.WIDTHS:
            for kind, value, start in cases:
                program = Program()
                program.add("v", kind, value)
                program.memory.reads.clear()
                shown = program.values(**view_of(width))["v"]
                self.assertTrue(shown.startswith(start), (kind.name, shown[:60]))
                size = sum(size for _, size in program.memory.reads)
                # No character has more than 4 bytes.
                self.assertLessEqual(size, 4 * width + 200, (kind.name, width))

    def test_a_text_with_wide_characters_fills_its_room(self):
        program = Program()
        program.add("s", STRING, "\U0001d54f" * 1000)
        program.add("p", pair(INT, STRING), (1, "\u3042" * 1000))
        for width in self.WIDTHS:
            shown = program.values(**view_of(width))
            self.assertEqual(shown["s"], '"' + "\U0001d54f" * (width - 2) + "\u2026")
            self.assertEqual(shown["p"], '(1, "' + "\u3042" * (width - 6) + "\u2026")

    def test_whatever_is_left_out_has_a_sign(self):
        """Values of any types, and as much of each as has room: that is the beginning of the whole
        text, or has a sign for what is missing."""
        draw = Draw(1)
        program = Program()
        cuts = 0
        for _ in range(1500):
            kind = pair(draw.kind(draw.below(4)), draw.kind(draw.below(4)))
            value = draw.value(kind)
            whole = written(program.core, kind, value)
            program.main.variables.clear()
            program.add("v", kind, value)
            most = draw.one_of(2, 3, 5, 10, 24, 60, 200, 1000)
            shown = program.values(text=most)["v"]
            self.assertLessEqual(len(shown), most)
            self.assertTrue(is_start(shown, whole, len(shown) == most),
                            (kind.name, most, shown, whole[:500]))
            cuts += "\u2026" in shown
        self.assertTrue(500 < cuts < 1400, cuts)

    def test_what_needs_no_escape_is_written_as_it_is(self):
        """The short way for texts without such characters gives what the long one does."""
        draw, core = Draw(2), load()
        for _ in range(3000):
            raw = "".join(draw.one_of(*"ab \u3042\"'\\\n\x7f\u200b\u00ad")
                          for _ in range(draw.below(6))).encode() + draw.one_of(b"", b"", b"\xe3")
            for quote in "'\"":
                inner = "".join(core.escaped(it, quote) for it in raw.decode("utf-8", "replace"))
                self.assertEqual(core.quoted(raw, quote), quote + inner + quote)


class Draw:
    """Types and values that are the same in every run."""

    def __init__(self, seed):
        self.random = random.Random(seed)

    def below(self, end):
        return self.random.randrange(end)

    def one_of(self, *choices):
        return self.random.choice(choices)

    def kind(self, depth):
        if depth == 0 or self.below(7) == 0:
            return self.one_of(INT, LONG, BOOL, CHAR, STRING, DOUBLE, modint(),
                               bitset(self.one_of(1, 7, 70, 300)))
        inner = self.kind(depth - 1)
        make = self.one_of(
            vector, vector, deque, lambda it: std_array(it, self.one_of(1, 3)),
            lambda it: pair(it, self.kind(depth - 1)), lambda it: pair(self.kind(depth - 1), it),
            lambda it: tuple_of(self.kind(depth - 1), it, self.kind(0)), tuple_of,
            lambda it: adapter("std::stack", deque(it)), lambda it: adapter("std::queue", deque(it)),
            lambda it: adapter("std::priority_queue", vector(it)))
        # An array of characters has no quotes, and is drawn with a dot for each of some others.
        return vector(inner) if inner is CHAR else make(inner)

    def value(self, kind):
        if kind.sort == "bool":
            return self.below(2)
        if kind.sort == "int":
            return self.below(10 ** self.one_of(1, 2, 6)) * self.one_of(1, -1)
        if kind.sort == "char":
            return self.one_of(*"ab\n'")
        if kind.sort == "float":
            return self.below(1000) / 7
        if kind is STRING:
            return "".join(self.one_of(*"ab\u3042\"\n") for _ in range(self.one_of(0, 2, 9, 30, 400)))
        if kind.name.startswith(("std::pair", "std::tuple")):
            return tuple(self.value(it) for it in kind.arguments)
        if kind.name.startswith("std::bitset"):
            return "".join(self.one_of(*"01") for _ in range(kind.arguments[0]))
        if kind.name.startswith("atcoder"):
            return self.below(7)
        count = kind.arguments[1] if kind.name.startswith("std::array") else \
            self.one_of(0, 1, 2, 3, 12)
        return [self.value(kind.arguments[0]) for _ in range(count)]


def written(core, kind, value):
    """All of a value, as it stands on one line if there is room."""
    if kind.sort == "bool":
        return "true" if value else "false"
    if kind.sort == "char":
        return core.quoted(value.encode(), "'")
    if kind.sort == "float":
        return "%g" % value
    if kind is STRING:
        return core.quoted(value.encode(), '"')
    if kind.name.startswith(("std::pair", "std::tuple")):
        return "(%s)" % ", ".join(
            written(core, it, one) for it, one in zip(kind.arguments, value))
    if kind.sort == "int" or not isinstance(value, list):  # Also a bitset and a modint.
        return str(value)
    element = kind.arguments[0]
    value = value[::-1] if kind.name.startswith("std::stack") else value
    return "%s{%s}" % ("heap " if kind.name.startswith("std::priority_queue") else "", ", ".join(
        str(it) if element is BOOL else written(core, element, it) for it in value))


def is_start(shown, whole, is_full):
    """Whether `shown` is `whole`, or the beginning of it with a sign at its end, where a sign with bits
    behind it stands for the bits before them. What comes behind an element that was cut is not
    compared: nobody can tell there where it begins."""
    place = 0
    is_cut = is_full and shown.endswith("\u2026")
    parts = re.split("(\u2026[01]*)", shown[:-1] if is_cut else shown)
    for at, part in enumerate(parts):
        if part == "\u2026":
            return True
        if part.startswith("\u2026"):
            bits = re.match("[01]*", whole[place:]).group()
            # The text, or that of the element with them, can also end in the middle of them.
            is_last = is_cut or "\u2026" in parts[at + 1:]
            if not (bits.endswith(part[1:]) or is_last and part[1:] in bits):
                return False
            place += len(bits)
        elif whole.startswith(part, place):
            place += len(part)
        else:
            return False
    return is_cut or place == len(whole)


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
        program.expected = OverflowError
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
            program.expected = type(error)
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

    def test_a_variable_of_another_block_has_a_type_of_its_own(self):
        """`if (..) { deque<int> a; } else { stack<int> a; }`: both have the same key."""
        kinds = ((deque(INT), [1, 2], "{1, 2}"), (vector(LONG), [3], "{3}"), (INT, 7, "7"),
                 (adapter("std::stack", deque(INT)), [1, 2], "{2, 1} stackedColumns"),
                 (MAP, 0, "unsupported"), (array(INT, 2), [5, 6], "{5, 6}"))
        alone = []
        for kind, value, shown in kinds:
            program = Program()
            program.add("a", kind, value)
            alone.append(program.values()["a"])
            self.assertEqual(alone[-1], shown)
        for order in (kinds, kinds[::-1]):
            program = Program()
            for at, (kind, value, _) in enumerate(order):
                program.main.variables.clear()
                program.add("a", kind, value, block="%d-%d" % (at, at + 1))
                key, block, _ = program.main.variables[0]
                self.assertEqual((key, block), ("main()+0|0|a", "%d-%d" % (at, at + 1)))
                expected = alone[at] if order is kinds else alone[::-1][at]
                self.assertEqual(program.values(), {"a": expected})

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
