"""DBG0-W2: stand-in for the atc-rs owner of one debug session (Windows only).

Usage: python -I -B -u w2_owner.py <session_dir> <stdout_pipe> <stderr_pipe>
Holds <session_dir>/owner.lock open without sharing, serves the two output pipes (keep
reading, retain up to 8 MiB, drop the rest), prints "ready", then waits until killed or
until stdin closes. Used to test what happens when the owner dies abruptly.
"""
import ctypes.wintypes as wt
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from w2_pipe_server import PipeReader, k32  # noqa: E402
import ctypes  # noqa: E402

k32.CreateFileW.restype = wt.HANDLE
k32.CreateFileW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.c_void_p, wt.DWORD, wt.DWORD, wt.HANDLE]


def main():
    session, out, err = sys.argv[1:4]
    lock = k32.CreateFileW(os.path.join(session, "owner.lock"), 0x40000000, 0, None, 4, 0x80, None)
    if lock == wt.HANDLE(-1).value:
        print("lock busy", flush=True)
        return 3
    readers = [PipeReader(out, 8 * 1024 * 1024), PipeReader(err, 8 * 1024 * 1024)]
    print("ready", flush=True)
    sys.stdin.read()  # until the parent closes stdin or kills this process
    for r in readers:
        r.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
