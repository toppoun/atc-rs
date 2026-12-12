"""DBG1-WA (Windows): the adapter host for a job that the owner of the session created. It does not read DAP.

  python -I -B -u wa_host.py --session <dir> --start <k> [--no-hook] [--delay-result <ms>] -- <adapter> [args...]

Differences from w3_adapter_host.py:
- The host asks the owner for an execution generation (gen/<n>.request) and starts nothing before the
  answer. The answer names the job. The owner keeps a handle to it, so the end of this process ends
  nothing by itself; the owner does that.
- It records three facts separately, each as soon as it is known: the adapter process (before it runs its
  first instruction), how the adapter ended, and whether every process of the job was gone afterwards. An editor can kill
  this process between any two of them.
- It also ends the job when the editor (its parent) is gone, and it keeps its standard streams open, so
  that the editor does not notice the end of the adapter before the first record was written.
Exit codes: the adapter's, 3 (nothing was started), 5 (ended for the owner), 6 (the editor is gone).
"""
import os
import subprocess
import sys
import threading
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import wa_win as win  # noqa: E402

READY_SECONDS = 10


def main(argv):
    split = argv.index("--")
    options, command = argv[:split], argv[split + 1:]
    value = lambda name, default=None: options[options.index(name) + 1] if name in options else default  # noqa: E731
    session = value("--session")
    adapters, gen = os.path.join(session, "adapters"), os.path.join(session, "gen")
    os.chdir(os.path.dirname(os.path.abspath(sys.executable)))  # the session directory must stay removable

    number = 1
    while True:
        try:
            lock = win.Lock(os.path.join(adapters, "%d.lock" % number))
            break
        except FileExistsError:
            number += 1
    record = lambda kind, **v: win.publish(os.path.join(adapters, "%d.%s.json" % (number, kind)), {"t": win.now(), **v})  # noqa: E731
    owner_lock = os.path.join(session, "owner.lock")
    if not win.is_locked(owner_lock):
        return 3
    editor = win.parent_process()
    nonce = uuid.uuid4().hex
    record("started", adapter=number, nonce=nonce, start=int(value("--start", "1")), host=os.getpid(), hostJob=win.own_job_limits())

    # One adapter runs one generation, so the host can ask for it before the adapter exists.
    n = 1
    while True:
        try:
            win.publish(os.path.join(gen, "%d.request.json" % n), {"adapter": number, "adapterNonce": nonce, "nonce": nonce, "t": win.now()})
            break
        except FileExistsError:
            n += 1
    ready = win.wait_for(lambda: win.read(os.path.join(gen, "%d.ready.json" % n)), READY_SECONDS)
    if not ready or ready["nonce"] != nonce or "refused" in ready:
        record("end", how="notStarted", message=(ready or {}).get("refused", "no answer"))
        return 3
    job = win.Job.open(ready["job"])
    if job is None:
        record("end", how="notStarted", message="the job of the session is gone")
        return 3

    environment = {**os.environ, "ATC_WA_GEN": os.path.join(gen, str(n)), "ATC_WA_NONCE": nonce}
    adapter = subprocess.Popen(command, creationflags=0x4, env=environment)  # CREATE_SUSPENDED
    handle = int(adapter._handle)
    try:
        job.assign(handle)
        record("process", pid=adapter.pid, created=win.Process(adapter.pid).created())
        if not win.is_locked(owner_lock):
            raise OSError("the owner is gone")
    except OSError:
        adapter.kill()
        raise
    win.ntdll.NtResumeProcess(handle)

    cause = []

    def watch():
        while True:
            if not win.is_locked(owner_lock):
                cause.append("ownerGone")
            elif not editor.alive():
                cause.append("editorGone")
            else:
                time.sleep(0.05)
                continue
            return job.terminate(5)

    threading.Thread(target=watch, daemon=True).start()
    code = adapter.wait()
    if cause:
        record("end", how="stopped", cause=cause[0])
    else:
        record("end", how="exited", code=code)
    time.sleep(float(value("--delay-result", "0")) / 1000)
    job.terminate(5)
    waited = job.wait_gone(10)  # not wait_empty: an empty job does not mean that its processes ended
    record("result", reclaimed=waited is not None, waited=waited)
    lock.close()
    return {"ownerGone": 5, "editorGone": 6}.get(cause[0] if cause else None, code)


if __name__ == "__main__":
    try:
        result = main(sys.argv[1:])
    except BaseException:  # the editor does not show what the host writes to stderr
        import traceback
        with open(os.path.join(sys.argv[sys.argv.index("--session") + 1], "adapters", "error-%d.txt" % os.getpid()), "w", encoding="utf-8") as file:
            file.write(traceback.format_exc())
        raise
    sys.stderr.flush()
    os._exit(result & 0xFFFFFFFF if result >= 0 else 1)
