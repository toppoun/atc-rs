"""DBG1-WA (Windows): how long a job and the processes in it live. No editor; `both_killed` uses GDB.

Usage: python -I -B wa_job.py <work_root> <scenario> [...]
  terminate      TerminateJobObject, and what is true in the moment when the job counts no process any more
  natural        the same for processes that end by themselves
  members        the processes that a look at the whole system finds in the job after TerminateJobObject
  membership     whether an ending process is still reported as a member of the job
  last_handle    the only holder of the job is killed: when the name is gone, and when the processes are
  second_handle  another process still holds the job: killing the first holder ends nothing
  late_assign    a process that is put into a job after TerminateJobObject runs
  taken_name     a job name that exists already is refused
  both_killed    owner and host of a stopped GDB session are killed at the same moment; what a later atc can
                 tell from the recorded processes and from the program file
  kill_build     atc.exe (target\\debug) is killed while it compiles: when the compilers are gone
  hold           (internal) create a job with the given programs in it and wait
"""
import ctypes
import json
import os
import shutil
import subprocess
import sys
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import w3_env as env  # noqa: E402
import wa_win as win  # noqa: E402
from wa_end import prepare  # noqa: E402


def spawn(program, count, job):
    started = []
    for _ in range(count):
        p = subprocess.Popen([program, "loop"], creationflags=0x4, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        job.assign(int(p._handle))
        win.ntdll.NtResumeProcess(int(p._handle))
        started.append(win.Process(p.pid))
    return started


def hold(name, program, count):
    job = win.Job.create(name)
    print(json.dumps([p.pid for p in spawn(program, int(count), job)]), flush=True)
    time.sleep(60)


def holder(poc, count):
    name = r"Local\atc-dbg-wa-%s" % uuid.uuid4().hex
    p = subprocess.Popen([win.PYTHON, "-I", "-B", "-u", os.path.abspath(__file__), poc, "hold", name, os.path.join(poc, "wa_main.exe"), str(count)], stdout=subprocess.PIPE)
    return name, p, [win.Process(pid) for pid in json.loads(p.stdout.readline())]


def spread(values):
    values = sorted(values)
    return {"min": round(values[0], 2), "median": round(values[len(values) // 2], 2), "max": round(values[-1], 2)}


def terminate(poc):
    out = {}
    for count in (1, 10, 40):
        empty, alive, undeletable, delete = [], 0, 0, []
        for _ in range(20):
            program = os.path.join(poc, "t-%s.exe" % uuid.uuid4().hex[:6])
            shutil.copyfile(os.path.join(poc, "wa_main.exe"), program)
            job = win.Job.create(r"Local\atc-dbg-wa-%s" % uuid.uuid4().hex)
            processes = spawn(program, count, job)
            time.sleep(0.05)
            started = win.now()
            job.terminate()
            empty.append((job.wait_empty(10)) * 1000)
            alive += sum(p.alive() for p in processes)
            try:
                os.remove(program)
            except OSError:
                undeletable += 1
            win.wait_for(lambda: not os.path.exists(program) or not _failed(os.remove, program), 10, 0.001)
            delete.append((win.now() - started) * 1000)
            for p in processes:
                p.close()
            job.close()
        out["%d processes, 20 times" % count] = {"ms until the job is empty": spread(empty), "processes still alive then": alive,
                                                 "program could not be deleted then": undeletable, "ms until it was deleted": spread(delete)}
    return out


def natural(poc):
    alive, waited = 0, []
    for _ in range(40):
        job = win.Job.create(r"Local\atc-dbg-wa-%s" % uuid.uuid4().hex)
        p = subprocess.Popen([os.path.join(poc, "wa_main.exe"), "exit", "3"], creationflags=0x4, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        job.assign(int(p._handle))
        win.ntdll.NtResumeProcess(int(p._handle))
        process = win.Process(p.pid)
        while job.active():
            pass
        started = win.now()
        alive += process.alive()
        win.wait_for(lambda: not process.alive(), 5, 0)
        waited.append((win.now() - started) * 1000)
        process.close()
        job.close()
    return {"still alive when the job was empty, of 40": alive, "ms until it had ended": spread(waited)}


def members(poc):
    out = {}
    for count in (1, 10, 40):
        found, wrong, took, look = [], 0, [], []
        for _ in range(10):
            job = win.Job.create(r"Local\atc-dbg-wa-%s" % uuid.uuid4().hex)
            processes = spawn(os.path.join(poc, "wa_main.exe"), count, job)
            started = win.now()
            everyone = job.living()
            look.append((win.now() - started) * 1000)
            assert {x.pid for x in everyone} >= {x.pid for x in processes}
            job.terminate()
            found.append(len(job.living()))
            took.append(job.wait_gone(10) * 1000)
            wrong += sum(x.alive() for x in processes)
            for x in (*processes, *everyone):
                x.close()
            job.close()
        out["%d processes, 10 times" % count] = {"found right after TerminateJobObject": sorted(found), "ms for one look at all processes": spread(look),
                                                "ms of waiting": spread(took), "still alive after the confirmation": wrong}
    return out


def membership(poc):
    """Does a process that is ending still count as a member? Asked with handles that were open before."""
    seen = {"alive and a member": 0, "alive and not a member": 0, "ended": 0}
    listed = {"alive and listed": 0, "alive and not listed": 0, "alive and opened by its number": 0, "alive and cannot be opened": 0}
    for _ in range(40):
        job = win.Job.create(r"Local\atc-dbg-wa-%s" % uuid.uuid4().hex)
        processes = spawn(os.path.join(poc, "wa_main.exe"), 5, job)
        job.terminate()
        for x in processes:
            member = job.has(x.handle)
            alive = x.alive()  # asked last: alive now means that it was alive when the question before was asked
            seen["ended" if not alive else "alive and a member" if member else "alive and not a member"] += 1
        for x in processes:
            x.close()
        job.close()

        # The same for what a look at the whole system needs. The snapshot is complete when the call
        # returns, so what is alive right after it was alive when it was taken.
        job = win.Job.create(r"Local\atc-dbg-wa-%s" % uuid.uuid4().hex)
        processes = spawn(os.path.join(poc, "wa_main.exe"), 60, job)
        job.terminate()
        opened = win.k32.OpenProcess(0x00101000, False, processes[-1].pid)
        last_alive = processes[-1].alive()
        snapshot = env._k32.CreateToolhelp32Snapshot(2, 0)
        alive = {x.pid for x in processes if x.alive()}
        pids, entry = set(), env.PROCESSENTRY32W()
        entry.dwSize = ctypes.sizeof(entry)
        more = env._k32.Process32FirstW(snapshot, ctypes.byref(entry))
        while more:
            pids.add(entry.th32ProcessID)
            more = env._k32.Process32NextW(snapshot, ctypes.byref(entry))
        env._k32.CloseHandle(snapshot)
        listed["alive and listed"] += len(alive & pids)
        listed["alive and not listed"] += len(alive - pids)
        if last_alive:
            listed["alive and opened by its number" if opened else "alive and cannot be opened"] += 1
        if opened:
            win.k32.CloseHandle(opened)
        job.wait_gone(5)
        for x in processes:
            x.close()
        job.close()
    return {"IsProcessInJob right after TerminateJobObject": seen, "process snapshot and OpenProcess": listed}


def _failed(action, *arguments):
    try:
        action(*arguments)
        return False
    except OSError:
        return True


def last_handle(poc):
    out = {}
    for count in (1, 10, 40):
        name_gone, all_gone, alive_at_name, rounds = [], [], 0, 15
        for _ in range(rounds):
            name, p, processes = holder(poc, count)
            keeper = win.Process(p.pid, terminate=True)
            started = win.now()
            keeper.kill()
            t_name = t_all = None
            while t_name is None or t_all is None:
                if t_name is None:
                    job = win.Job.open(name)
                    if job is None:
                        t_name = (win.now() - started) * 1000
                        alive_at_name += any(x.alive() for x in processes)
                    else:
                        job.close()
                if t_all is None and not any(x.alive() for x in processes):
                    t_all = (win.now() - started) * 1000
                if win.now() - started > 10:
                    break
            name_gone.append(t_name or -1)
            all_gone.append(t_all or -1)
            for x in (*processes, keeper):
                x.close()
            p.wait()
        out["%d processes, %d times" % (count, rounds)] = {"ms until the name is gone": spread(name_gone), "ms until the processes are": spread(all_gone),
                                                         "times that a process was still alive when the name was gone": alive_at_name}
    return out


def second_handle(poc):
    name, p, processes = holder(poc, 3)
    job = win.Job.open(name)
    p.kill()
    p.wait()
    time.sleep(1)
    out = {"1 s after the holder was killed": {"alive": sum(x.alive() for x in processes), "in the job": job.active()}}
    started = win.now()
    job.close()
    win.wait_for(lambda: not any(x.alive() for x in processes), 5, 0.001)
    out["ms from closing the last handle to the end of all"] = round((win.now() - started) * 1000, 2)
    return out


def late_assign(poc):
    job = win.Job.create(r"Local\atc-dbg-wa-%s" % uuid.uuid4().hex)
    job.terminate()
    processes = spawn(os.path.join(poc, "wa_main.exe"), 1, job)
    time.sleep(0.3)
    out = {"runs 0.3 s later": processes[0].alive(), "in the job": job.active()}
    job.terminate()
    out["empty after a second TerminateJobObject"] = job.wait_empty(5) is not None
    job.close()
    return out


def taken_name(poc):
    name = r"Local\atc-dbg-wa-%s" % uuid.uuid4().hex
    job = win.Job.create(name)
    try:
        win.Job.create(name)
        return {"second creation": "succeeded"}
    except OSError as error:
        return {"second creation": "refused (winerror %s)" % error.winerror}
    finally:
        job.close()


def both_killed(poc, marks):
    """The owner is a separate process here, so that it can be killed together with the host."""
    rounds = []
    for _ in range(8):
        session = os.path.join(poc, "s-" + uuid.uuid4().hex[:8])
        os.makedirs(session)
        owner = subprocess.Popen([win.PYTHON, "-I", "-B", "-u", os.path.join(env.HERE, "wa_owner.py"), "serve", session, os.path.join(poc, "in.txt")],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        arguments = json.loads(owner.stdout.readline())["arguments"]
        program = os.path.join(session, "program", "main.exe")
        shutil.copyfile(os.path.join(poc, "wa_main.exe"), program)
        from dap_client import DapClient
        from wa_end import HOOK, HOST
        c = DapClient([win.PYTHON, "-I", "-B", "-u", HOST, "--session", session, "--", env.GDB, "-q", "-x", HOOK, "-i=dap"], cwd=poc)
        c.request("initialize", {"adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
        c.send("launch", {"program": program, "cwd": poc, "args": "spawn " + arguments})
        c.wait_event("initialized")
        c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "wa_main.cpp")}, "breakpoints": [{"line": marks["end"]}]})
        c.request("configurationDone")
        c.wait_event("stopped", 15)
        name = win.read(os.path.join(session, "gen", "1.ready.json"))["job"]
        job = win.Job.open(name)
        members = [win.Process(pid) for pid in job.pids()]
        job.close()
        recorded = win.read(os.path.join(session, "adapters", "1.process.json"))
        killed = [win.Process(owner.pid, terminate=True), win.Process(c.p.pid, terminate=True)]
        started = win.now()
        for x in killed:
            x.kill()
        t = {}
        while len(t) < 4 and win.now() - started < 10:
            if "name" not in t and _job_is_gone(name):
                t["name"] = win.now()
            if "recorded" not in t and not _is_same_process_alive(recorded):
                t["recorded"] = win.now()
            if "all" not in t and not any(m.alive() for m in members):
                t["all"] = win.now()
            if "file" not in t and not _in_use(program):
                t["file"] = win.now()
        rounds.append({"members": len(members), **{k: round((v - started) * 1000, 1) for k, v in t.items()},
                       "records of the host": sorted(x for x in os.listdir(os.path.join(session, "adapters")))})
        for x in (*members, *killed):
            x.close()
        owner.wait()
        c.close(2)
        shutil.rmtree(session, ignore_errors=True)
    return {"ms after the kill (name: the job cannot be opened; recorded: GDB; all: every member; file: main.exe can be opened for writing)": rounds[0],
            "more": rounds[1:]}


def _job_is_gone(name):
    job = win.Job.open(name)
    if job:
        job.close()
    return job is None


def _is_same_process_alive(recorded):
    try:
        process = win.Process(recorded["pid"])
    except OSError:
        return False
    try:
        return process.created() == recorded["created"] and process.alive()
    finally:
        process.close()


def _in_use(program):
    """A program file cannot be opened for writing while a process has it as its image."""
    try:
        win.k32.CloseHandle(win.open_handle(program, access=0x40000000, share=7))
        return False
    except OSError:
        return True


def kill_build(poc):
    atc = os.path.join(env.REPO, "target", "debug", "atc.exe")
    if not os.path.exists(atc):
        return {"NOT RUN": "target\\debug\\atc.exe does not exist"}
    contest = os.path.join(poc, "contest")
    os.makedirs(os.path.join(contest, ".atc"), exist_ok=True)
    os.makedirs(os.path.join(contest, "tests", "A"), exist_ok=True)
    with open(os.path.join(contest, ".atc", "contest.toml"), "w", encoding="utf-8") as f:
        f.write('version = 1\ncontest_id = "abc123"\n[[problems]]\nindex = "A"\ntitle = "A"\ntask_id = "abc123_a"\n'
                'url = "https://atcoder.jp/contests/abc123/tasks/abc123_a"\nsample_count = 1\n')
    for end, text in (("in", "1\n"), ("out", "1\n")):
        with open(os.path.join(contest, "tests", "A", "sample-1." + end), "w") as f:
            f.write(text)
    with open(os.path.join(contest, "A.cpp"), "w") as f:
        f.write("#include <bits/stdc++.h>\nint main() { int x; std::cin >> x; std::cout << x << std::endl; }\n")
    rounds = []
    for delay in (0.25, 0.4, 0.6, 0.8, 1.0, 1.2):
        temp = os.path.join(poc, "temp-" + uuid.uuid4().hex[:6])
        os.makedirs(temp)
        e = {**os.environ, "TEMP": temp, "TMP": temp, "APPDATA": temp, "LOCALAPPDATA": temp, "USERPROFILE": temp}
        p = subprocess.Popen([atc, "test", "A", "--language", "cpp"], cwd=contest, env=e, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(delay)
        tree = env.descendants(p.pid)
        names = sorted({x.name for x in tree if x.alive()})
        started = win.now()
        p.kill()
        win.wait_for(lambda: not any(x.alive() for x in tree), 10, 0.001)
        gone = (win.now() - started) * 1000
        removed = win.wait_for(lambda: not _failed(shutil.rmtree, temp) or not os.path.exists(temp), 5, 0.001)
        rounds.append({"after s": delay, "running": names, "ms until all ended": round(gone, 1), "ms until TEMP was removed": removed and round((win.now() - started) * 1000, 1)})
        for x in tree:
            x.close()
    return {"rounds": rounds}


def main():
    env.utf8_stdout()
    if len(sys.argv) > 2 and sys.argv[2] == "hold":
        return hold(*sys.argv[3:])
    guard = env.guard_self()  # noqa: F841
    os.environ["PATH"] = env.child_env()["PATH"]
    poc, marks = prepare(env.outside_repo(sys.argv[1]))
    scenarios = {"terminate": terminate, "natural": natural, "members": members, "membership": membership, "last_handle": last_handle, "second_handle": second_handle, "late_assign": late_assign,
                 "taken_name": taken_name, "both_killed": lambda p: both_killed(p, marks), "kill_build": kill_build}
    for name in sys.argv[2:] or scenarios:
        try:
            result = scenarios[name](poc)
        except Exception as error:  # noqa: BLE001
            import traceback
            result = {"error": repr(error), "trace": traceback.format_exc()[-900:]}
        win.show(name, result)


if __name__ == "__main__":
    main()
