# DBG0-W3: w2_safe_printers.py plus one fix. Load with `gdb -x w3_safe_printers.py -i=dap`.
#
# GCC 16.1's printer for std::unordered_map returns the number of elements from num_children(), but
# its children() yields a key and a value for each element. GDB DAP asks for num_children() children,
# so the second half of the map is missing without any error. For printers with the "map" hint this
# hides num_children(); GDB then counts the children itself.
import os

import gdb

gdb.execute("source %s" % os.path.join(os.path.dirname(os.path.abspath(__file__)), "w2_safe_printers.py").replace("\\", "/"))
_w2_wrap_printer = _wrap_printer  # noqa: F821 - defined by the sourced script (same namespace)


def _wrap_printer(inner):  # noqa: F811 - SafeLookup looks this name up on every call
    wrapped = _w2_wrap_printer(inner)
    try:
        is_map = hasattr(inner, "num_children") and inner.display_hint() == "map"
    except Exception:  # noqa: BLE001
        is_map = False
    if is_map:
        type(wrapped).num_children = lambda self: None
    return wrapped
