"""DBG0-M (macOS): thin adapter host (the macOS counterpart of w2_adapter_host.py). Not a DAP proxy.

Usage: python3 -I -B m_adapter_host.py --owner-lock <path> [--adapter-lock <path>] -- <adapter> [args...]

The editor starts this host as the debug adapter executable. The host starts the adapter in a new
process group with the inherited stdin/stdout (it never reads DAP), holds the generation's adapter
lock while the adapter lives, and ends the adapter's process group when
- the adapter exits (to reap what it left in its group),
- the owner (atc-rs) is gone: a blocking flock on owner.lock succeeds only after the owner's
  exclusive lock was released, which the kernel does when the owner process dies,
- the host receives SIGTERM, SIGHUP or SIGINT.
macOS has no Job Object: a process that leaves the process group (setsid, setpgid) is not reached,
and nothing runs if the host itself is killed with SIGKILL (measured in DBG0-M, see the results).
"""
import argparse
import fcntl
import os
import signal
import subprocess
import sys
import threading


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--owner-lock", required=True)
    ap.add_argument("--adapter-lock")
    ap.add_argument("adapter", nargs=argparse.REMAINDER)
    a = ap.parse_args()
    cmd = a.adapter[1:] if a.adapter[:1] == ["--"] else a.adapter
    if a.adapter_lock:
        lock_fd = os.open(a.adapter_lock, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        fcntl.flock(lock_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)  # held until this process ends
    owner_fd = os.open(a.owner_lock, os.O_RDONLY | os.O_NOFOLLOW)
    try:
        fcntl.flock(owner_fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        sys.stderr.write("adapter host: the owner is not running\n")
        return 3
    except BlockingIOError:
        pass  # the owner holds its exclusive lock: alive
    child = subprocess.Popen(cmd, preexec_fn=os.setpgrp)  # adapter leads a new group; stdio inherited
    done = threading.Event()

    def end_group(reason):
        if done.is_set():
            return
        done.set()
        sys.stderr.write("adapter host: ending group %d (%s)\n" % (child.pid, reason))
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass

    def watch_owner():
        fcntl.flock(owner_fd, fcntl.LOCK_SH)  # returns when the owner released or died
        end_group("owner gone")

    threading.Thread(target=watch_owner, daemon=True).start()
    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, lambda s, f: end_group("signal %d" % s))
    code = child.wait()
    end_group("adapter exited %d" % code)
    return code if code >= 0 else 128 - code


if __name__ == "__main__":
    sys.exit(main())
