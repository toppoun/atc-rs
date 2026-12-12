"""DBG1-WA (Windows): publication, locks and removal of a session directory. No debugger and no editor.

Usage: python -I -B wa_store.py <work_root> [<scenario> ...]
  publish      partial/ -> sessions/ with the lock files in it: locked before or after the move; what a
               crash between two steps leaves
  probe        looking at a lock does not disturb its holder; a lock after its holder was killed
  open_files   which open handles stop the move and the removal (sharing for deletion or not, directory
               handles, a working directory, a running program)
  writers      removal while the editor still writes notices: how often one attempt fails, and how long it
               takes with repeated attempts
  publish_read how often a file cannot be opened, or not be published, while the other side is at it;
               with the sharing of Python's open() and with that of Rust and Node (also for deletion)
  access       a state directory with its own protected access list: what directories and files in it get
  later        a removal that gives up leaves a complete session, and a later one removes it
"""
import ctypes
import ctypes.wintypes as wt
import os
import shutil
import subprocess
import sys
import threading
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import w3_env as env  # noqa: E402
import wa_win as win  # noqa: E402
from wa_end import prepare  # noqa: E402

RETRY, LIMIT = 0.02, 2.0  # proposed for the product: shorter than the 5 s that others wait for store.lock


def create(root, where="partial"):
    path = os.path.join(root, where, uuid.uuid4().hex)
    for name in ("status", "adapters", "gen", "program"):
        os.makedirs(os.path.join(path, name))
    for name in ("owner.lock", "files.lock"):
        open(os.path.join(path, name), "x").close()
    win.publish(os.path.join(path, "session.json"), {"protocol": 2})
    return path


def other(root, path, where):
    return os.path.join(root, where, os.path.basename(path))


def kind(error):
    return "ok" if not error else "error %d" % error


def publish(root, poc):
    out = {}
    path = create(root)
    locks = [win.Lock(os.path.join(path, name), create=False) for name in ("owner.lock", "files.lock")]
    out["locked, then moved to sessions/"] = kind(win.move(path, other(root, path, "sessions")))
    for lock in locks:
        lock.close()

    path = create(root)
    target = other(root, path, "sessions")
    moved = win.move(path, target)
    states = {"moved, not locked yet": {n: win.is_locked(os.path.join(target, n)) for n in ("owner.lock", "files.lock")}}
    locks = [win.Lock(os.path.join(target, name), create=False) for name in ("owner.lock", "files.lock")]
    states["locked"] = {n: win.is_locked(os.path.join(target, n)) for n in ("owner.lock", "files.lock")}
    out["moved to sessions/, then locked"] = {"move": kind(moved), **states, "move while locked": kind(win.move(target, other(root, path, "partial")))}
    for lock in locks:
        lock.close()
    out["move after the locks were closed"] = kind(win.move(target, other(root, path, "partial")))
    shutil.rmtree(other(root, path, "partial"))
    return out


def probe(root, poc):
    path = os.path.join(root, "probe.lock")
    holder = subprocess.Popen([win.PYTHON, "-I", "-B", "-u", "-c",
                               "import sys; sys.path.insert(0, %r); import wa_win, time; l = wa_win.Lock(%r); print(1, flush=True); time.sleep(60)" % (env.HERE, path)],
                              stdout=subprocess.PIPE)
    holder.stdout.readline()
    held = win.Process(holder.pid, terminate=True)
    threads = [threading.Thread(target=lambda: results.append(all(win.is_locked(path) for _ in range(2000)))) for _ in range(4)]
    results = []
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    out = {"8000 looks from 4 threads all said locked": all(results)}
    delays = []
    started = win.now()
    held.kill()
    win.wait_for(lambda: not win.is_locked(path), 5, 0)
    delays.append(round((win.now() - started) * 1000, 2))
    out["ms from the kill to the released lock"] = delays[0]
    # Two processes that only look must not see each other.
    wrong = []
    looks = [threading.Thread(target=lambda: wrong.append(sum(win.is_locked(path) for _ in range(2000)))) for _ in range(4)]
    for t in looks:
        t.start()
    for t in looks:
        t.join()
    out["looks at a free lock that said locked"] = sum(wrong)
    taken = 0
    stop = threading.Event()
    looker = threading.Thread(target=lambda: [win.is_locked(path) for _ in iter(stop.is_set, True)])
    looker.start()
    for _ in range(500):
        try:
            win.Lock(path, create=False).close()
            taken += 1
        except OSError:
            pass
    stop.set()
    looker.join()
    out["500 attempts to take it while another thread looks: succeeded"] = taken
    return out


def open_files(root, poc):
    out = {}

    def check(name, hold, release=lambda h: win.k32.CloseHandle(h)):
        path = create(root, "sessions")
        status = os.path.join(path, "status", "1.json")
        with open(status, "w") as f:
            f.write("{}")
        handle = hold(path, status)
        target = other(root, path, "partial")
        moved = win.move(path, target)
        removed = "-"
        if moved == 0:
            shutil.rmtree(target, onexc=lambda *a: None)
            removed = "gone" if not os.path.exists(target) else "left"
        release(handle)
        again = "-"
        if moved:
            again = kind(win.wait_for(lambda: not win.move(path, target), 2) is None)
        shutil.rmtree(target, ignore_errors=True)
        out[name] = {"move": kind(moved), "removal": removed, "move after it was closed": again}

    check("nothing open", lambda p, s: None, lambda h: None)
    check("a file, shared for everything", lambda p, s: win.open_handle(s, 0x80000000, 7))
    check("a file, not shared for deletion", lambda p, s: win.open_handle(s, 0x80000000, 3))
    check("a handle to the session directory", lambda p, s: win.open_handle(p, 0x80000000, 7, flags=0x02000000))
    check("a handle to a directory in it", lambda p, s: win.open_handle(os.path.dirname(s), 0x80000000, 7, flags=0x02000000))

    def run(directory, program=None):
        p = subprocess.Popen([program or os.path.join(poc, "wa_main.exe"), "loop"], cwd=directory, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(0.1)
        return p

    def end(p):
        p.kill()
        p.wait()

    check("the working directory of a process", lambda p, s: run(p), end)

    def program(p, s):
        path = os.path.join(p, "program", "main.exe")
        shutil.copyfile(os.path.join(poc, "wa_main.exe"), path)
        return run(poc, path)

    check("a program in it runs", program, end)
    return out


def discard(root, path, limit=LIMIT):
    """What the product is to do. Returns (removed, attempts of the move, seconds)."""
    target, started, attempts = other(root, path, "partial"), win.now(), 0
    while True:
        attempts += 1
        error = win.move(path, target)
        if not error or error == 2:
            break
        if win.now() - started > limit:
            return False, attempts, win.now() - started
        time.sleep(RETRY)
    while True:
        shutil.rmtree(target, ignore_errors=True)
        if not os.path.exists(target):
            return True, attempts, win.now() - started
        if win.now() - started > limit:
            return False, attempts, win.now() - started
        time.sleep(RETRY)


def writers(root, poc):
    """The writer publishes notices as extensions/vscode/lib/protocol.js does: temporary file, link, unlink."""
    out = {}
    for label, pause in (("without a pause", 0), ("every 1 ms", 0.001), ("every 10 ms", 0.01)):
        first, attempts, seconds, kept, writes = 0, [], [], 0, 0
        for _ in range(40):
            path = create(root, "sessions")
            status, stop, count = os.path.join(path, "status"), threading.Event(), [0]

            def write():
                while not stop.is_set():
                    temporary = os.path.join(status, ".%s.tmp" % uuid.uuid4().hex)
                    try:
                        with open(temporary, "x") as f:
                            f.write("{}")
                        os.link(temporary, os.path.join(status, "%d.json" % count[0]))
                        os.remove(temporary)
                    except OSError:
                        if not os.path.exists(status):
                            return
                    count[0] += 1
                    time.sleep(pause)

            thread = threading.Thread(target=write)
            thread.start()
            win.wait_for(lambda: count[0] > 3, 5, 0)
            removed, tries, took = discard(root, path)
            stop.set()
            thread.join()
            writes += count[0]
            first += tries == 1
            attempts.append(tries)
            seconds.append(took)
            kept += not removed
            if not removed:
                complete = all(os.path.exists(os.path.join(path, n)) for n in ("session.json", "adapters", "gen", "program"))
                assert complete or not os.path.exists(path), "a session is there in part"
                discard(root, path)
        out["a notice " + label] = {"first attempt succeeded, of 40": first, "attempts, most": max(attempts), "ms, most": round(max(seconds) * 1000),
                                    "not removed within the limit": kept, "notices written": writes}
    return out


def publish_read(root, poc):
    out = {}
    for label, share in (("read and write (Python)", 3), ("read, write and delete (Rust, Node)", 7)):
        opened, errors, refused = [0], {}, {}
        names, stop = [], threading.Event()

        def look():
            n = 0
            while not stop.is_set():
                try:
                    win.k32.CloseHandle(win.open_handle(os.path.join(root, "%d-%d.json" % (share, n)), 0x80000000, share))
                    opened[0] += 1
                    n += 1
                except OSError as error:
                    if error.winerror != 2:
                        errors[error.winerror] = errors.get(error.winerror, 0) + 1

        readers = [threading.Thread(target=look) for _ in range(2)]
        for reader in readers:
            reader.start()
        for n in range(4000):
            for _ in range(200):
                try:
                    win.publish(os.path.join(root, "%d-%d.json" % (share, n)), {"n": n})
                    break
                except OSError as error:
                    refused[error.winerror] = refused.get(error.winerror, 0) + 1
            names.append(n)
        win.wait_for(lambda: opened[0] >= 2 * len(names), 10)
        stop.set()
        for reader in readers:
            reader.join()
        out["shared for " + label] = {"published": len(names), "opened": opened[0], "errors while opening, by code": errors, "errors while publishing": refused}
    return out


def access(root, poc):
    """The directories that Windows keeps for applications can give access to others, and everything that is
    made in them inherits that. A protected list at the top of the debugger's own directory does not."""
    sid = win.current_user_sid()
    sddl = "D:P(A;OICI;FA;;;%s)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)" % sid

    def read_sddl(path):
        sd, text = ctypes.c_void_p(), wt.LPWSTR()
        win.adv.GetNamedSecurityInfoW.argtypes = [wt.LPCWSTR, ctypes.c_int, wt.DWORD] + [ctypes.c_void_p] * 5
        if win.adv.GetNamedSecurityInfoW(path, 1, 4, None, None, None, None, ctypes.byref(sd)):
            return "unreadable"
        win.adv.ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, 1, 4, ctypes.byref(text), None)
        return text.value.replace(sid, "<user>")

    sd = ctypes.c_void_p()
    win.adv.ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, ctypes.byref(sd), None)
    sa = win.SECURITY_ATTRIBUTES(ctypes.sizeof(win.SECURITY_ATTRIBUTES), sd, False)
    top = os.path.join(root, "debugger")
    if not win.k32.CreateDirectoryW(top, ctypes.byref(sa)):
        raise win.failed("CreateDirectory")
    for name in ("partial", "sessions"):
        os.mkdir(os.path.join(top, name))
    path = create(top)
    moved = win.move(path, other(top, path, "sessions"))
    return {"%LOCALAPPDATA%": read_sddl(os.environ["LOCALAPPDATA"]), "the directory": read_sddl(top), "a directory made in it": read_sddl(os.path.join(top, "sessions")),
            "a file in a session that was moved there": [kind(moved), read_sddl(os.path.join(other(top, path, "sessions"), "session.json"))]}


def later(root, poc):
    path = create(root, "sessions")
    handle = win.open_handle(os.path.join(path, "session.json"), 0x80000000, 3)
    removed, attempts, seconds = discard(root, path, 0.3)
    out = {"while a file is open": {"removed": removed, "attempts": attempts, "s": round(seconds, 2),
                                    "still complete in sessions/": all(os.path.exists(os.path.join(path, n)) for n in ("session.json", "owner.lock", "files.lock", "status", "adapters", "gen", "program")),
                                    "in partial/": os.path.exists(other(root, path, "partial")), "owner.lock held": win.is_locked(os.path.join(path, "owner.lock"))}}
    win.k32.CloseHandle(handle)
    out["after it was closed"] = {"removed": discard(root, path)[0], "anything left": os.path.exists(path) or os.path.exists(other(root, path, "partial"))}
    # The second step alone fails: the session has left sessions/, and the rest is in partial/.
    path = create(root, "sessions")
    target = other(root, path, "partial")
    win.move(path, target)
    handle = win.open_handle(os.path.join(target, "session.json"), 0x80000000, 3)
    shutil.rmtree(target, ignore_errors=True)
    out["removal in partial/ while a file is open"] = {"left": sorted(os.listdir(target))}
    win.k32.CloseHandle(handle)
    shutil.rmtree(target)
    out["the next one removes the rest"] = not os.path.exists(target)
    return out


SCENARIOS = {"publish": publish, "probe": probe, "open_files": open_files, "writers": writers, "publish_read": publish_read, "access": access, "later": later}


def main():
    env.utf8_stdout()
    guard = env.guard_self()  # noqa: F841
    os.environ["PATH"] = env.child_env()["PATH"]
    poc, _ = prepare(env.outside_repo(sys.argv[1]))
    for name in sys.argv[2:] or SCENARIOS:
        root = os.path.join(poc, "store-" + uuid.uuid4().hex[:6])
        for directory in ("partial", "sessions"):
            os.makedirs(os.path.join(root, directory))
        try:
            result = SCENARIOS[name](root, poc)
        except Exception:  # noqa: BLE001
            import traceback
            result = {"error": traceback.format_exc()[-900:]}
        win.show(name, result)
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    main()
