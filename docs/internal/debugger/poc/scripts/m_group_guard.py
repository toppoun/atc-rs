"""DBG0-M (macOS): a guard process that lives inside the debuggee's process group (Job Object stand-in).

Usage (started by m_lldb_gen.py right after the launch, while the debuggee is stopped at entry):
    python3 -I -B m_group_guard.py <debuggee_pid> <owner_lock>
The starter puts this process into the debuggee's process group (setpgid while the debuggee lives,
so the group cannot be a reused number). The guard registers kqueue NOTE_EXIT for the debuggee,
for its own parent (lldb-dap) and for debugserver (the debuggee's parent) while they are alive,
waits for the owner lock in another thread, prints "ready", and then ends its own process group
with killpg(0, SIGKILL) as soon as
- the debuggee exited (its children in the group are reaped, for example after Stop or Restart),
- lldb-dap or debugserver exited (debugserver then detaches, or the debuggee is left a zombie), or
- the owner is gone (its exclusive flock on owner.lock was released).
A debuggee that is suspended at a breakpoint does not act on SIGKILL until it is resumed; the
adapter host (m_adapter_host.py) ends lldb-dap when the owner is gone, which resumes it.
No PID is used to send a signal: the signal goes to the guard's own group. A descendant that left
the group (setsid, setpgid) is not reached.
"""
import fcntl
import os
import select
import signal
import subprocess
import sys
import threading


def main():
    debuggee, owner_lock = int(sys.argv[1]), sys.argv[2]
    if os.getpgrp() != debuggee:
        print("not in the debuggee's group", flush=True)
        return 2
    # The debuggee's parent is debugserver; read it now, while the debuggee is alive and traced.
    debugserver = int(subprocess.run(["ps", "-o", "ppid=", "-p", str(debuggee)], capture_output=True, text=True).stdout.strip())
    kq = select.kqueue()
    events = [select.kevent(pid, select.KQ_FILTER_PROC, select.KQ_EV_ADD | select.KQ_EV_ONESHOT, select.KQ_NOTE_EXIT)
              for pid in (debuggee, os.getppid(), debugserver)]
    kq.control(events, 0, 0)  # fails if either process is already gone
    wake_r, wake_w = os.pipe()
    kq.control([select.kevent(wake_r, select.KQ_FILTER_READ, select.KQ_EV_ADD)], 0, 0)
    fd = os.open(owner_lock, os.O_RDONLY | os.O_NOFOLLOW)

    def owner_gone():
        fcntl.flock(fd, fcntl.LOCK_SH)
        os.write(wake_w, b"o")

    threading.Thread(target=owner_gone, daemon=True).start()
    print("ready", flush=True)
    sys.stdout.close()
    kq.control(None, 1, None)
    os.killpg(0, signal.SIGKILL)  # the whole group, this guard included
    return 0


if __name__ == "__main__":
    sys.exit(main())
