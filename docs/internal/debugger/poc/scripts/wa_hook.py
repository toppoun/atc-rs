# DBG1-WA: the launch hook of GDB. Load with `gdb -x wa_hook.py -i=dap`. Not product code.
#
# It plays the part that the launch hook of lldb-dap plays on macOS, with GDB's public Python API only:
#   gen/<n>.launched  as soon as the process exists (its number; the owner opens it and checks its job)
#   gen/<n>.go        the owner's answer, after both output pipes are connected
# The answer is awaited in an internal breakpoint on main whose stop() returns False when the program may
# run. GDB then goes on without reporting a stop, so the editor never sees the check, and a breakpoint of
# the user at the same address still stops. Without a permission stop() returns True: the program stays
# where it is until the owner ends the job.
#
# Constructors of globals have run by then. ATC_WA_GATE=mainCRTStartup moves the check before them.
import json
import os
import time

import gdb

_HERE = os.path.dirname(os.path.abspath(__file__))
gdb.execute("source %s" % os.path.join(_HERE, "w3_safe_printers.py").replace("\\", "/"))

_gen = os.environ["ATC_WA_GEN"]  # <session>/gen/<n>
_nonce = os.environ["ATC_WA_NONCE"]
_where = os.environ.get("ATC_WA_GATE", "main")
_GO_SECONDS = 10


def _publish(kind, **value):
    temporary = "%s.%s.%d.tmp" % (_gen, kind, os.getpid())
    with open(temporary, "x", encoding="utf-8") as file:
        json.dump({"nonce": _nonce, "t": time.monotonic(), **value}, file)
    os.rename(temporary, "%s.%s.json" % (_gen, kind))  # fails on Windows if the name exists


def _created(event):
    gdb.events.new_thread.disconnect(_created)
    _publish("launched", pid=gdb.selected_inferior().pid)


def _early_stop(event):
    """Only for the record: the program stopped before the check, for example in a constructor."""
    if not _gate.passed and not os.path.exists(_gen + ".early.json"):
        _publish("early", event=type(event).__name__, reason=str(getattr(event, "details", {}).get("reason")))


class _Gate(gdb.Breakpoint):
    passed = False

    def stop(self):
        if self.passed:
            return False
        started = time.monotonic()
        while time.monotonic() - started < _GO_SECONDS:
            try:
                with open(_gen + ".go.json", encoding="utf-8") as file:
                    answer = json.load(file)
            except (OSError, ValueError):
                time.sleep(0.005)
                continue
            if answer.get("nonce") == _nonce and answer.get("proceed"):
                self.passed = True
                _publish("passed", waited=round(time.monotonic() - started, 4), where=_where)
                return False
            break
        _publish("failed", message="the owner did not permit the program to run")
        return True


def _install():
    for name in [name for name in os.environ if name.startswith("ATC_WA_")]:
        gdb.execute("unset environment %s" % name)  # the program does not get the hook's variables
    if os.environ.get("ATC_WA_BREAK_HOOK"):
        raise RuntimeError("asked to fail")
    gdb.events.new_thread.connect(_created)
    gdb.events.stop.connect(_early_stop)
    # Pending until the DAP server loads the program. (Doing this in events.executable_changed did not
    # work: no event came, the check was missing, and the program ran without a permission.)
    return _Gate(function=_where, qualified=True, internal=True)


# GDB goes on with the next file or command after an error in a script, and would then run the program
# without the check. So an error here has to end GDB.
try:
    _gate = _install()
except BaseException as error:  # noqa: BLE001
    _publish("failed", message="the launch hook could not be installed: %s" % error)
    os._exit(9)
