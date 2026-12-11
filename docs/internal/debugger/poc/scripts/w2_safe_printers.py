# DBG0-W2: wrap the registered pretty printers so that an exception inside one printer
# becomes an "<error: ...>" value instead of failing the whole DAP `variables` request.
#
# Load with `gdb -x w2_safe_printers.py -i=dap`. It only changes the in-memory printer
# lists of this GDB process; it does not modify GDB or libstdc++ files.
import gdb


def _error_text(error):
    return "<error: %s>" % (str(error) or type(error).__name__)


def _wrap_printer(inner):
    attrs = {}

    def to_string(self):
        try:
            return self._inner.to_string() if hasattr(self._inner, "to_string") else None
        except Exception as error:  # noqa: BLE001 - every printer failure becomes a value
            return _error_text(error)

    attrs["to_string"] = to_string

    if hasattr(inner, "display_hint"):

        def display_hint(self):
            try:
                return self._inner.display_hint()
            except Exception:  # noqa: BLE001
                return None

        attrs["display_hint"] = display_hint

    if hasattr(inner, "children"):

        def children(self):
            try:
                for item in self._inner.children():
                    yield item
            except Exception as error:  # noqa: BLE001
                yield ("<error>", _error_text(error))

        attrs["children"] = children

    if hasattr(inner, "num_children"):

        def num_children(self):
            try:
                return self._inner.num_children()
            except Exception:  # noqa: BLE001
                return None

        attrs["num_children"] = num_children

    if hasattr(inner, "child"):

        def child(self, index):
            try:
                return self._inner.child(index)
            except Exception as error:  # noqa: BLE001
                return ("<error>", _error_text(error))

        attrs["child"] = child

    base = gdb.ValuePrinter if isinstance(inner, gdb.ValuePrinter) else object
    cls = type("Safe" + type(inner).__name__, (base,), attrs)
    wrapped = cls.__new__(cls)
    wrapped._inner = inner
    return wrapped


class SafeLookup(object):
    """Callable lookup that forwards name/enabled and wraps the printer it returns."""

    def __init__(self, inner):
        object.__setattr__(self, "_inner", inner)

    def __call__(self, value):
        try:
            printer = self._inner(value)
        except Exception:  # noqa: BLE001 - a failing lookup means "no printer"
            return None
        return None if printer is None else _wrap_printer(printer)

    def __getattr__(self, name):
        return getattr(object.__getattribute__(self, "_inner"), name)

    def __setattr__(self, name, value):
        setattr(object.__getattribute__(self, "_inner"), name, value)


def _wrap_list(printers):
    for index, lookup in enumerate(printers):
        if not isinstance(lookup, SafeLookup):
            printers[index] = SafeLookup(lookup)


def _wrap_all(event=None):
    _wrap_list(gdb.pretty_printers)
    for progspace in gdb.progspaces():
        _wrap_list(progspace.pretty_printers)
    for objfile in gdb.objfiles():
        _wrap_list(objfile.pretty_printers)


_wrap_all()
gdb.events.new_objfile.connect(_wrap_all)
