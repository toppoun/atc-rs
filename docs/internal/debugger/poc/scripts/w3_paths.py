"""DBG0-W3 (Windows): paths and DLL resolution with lldb-dap and MSYS2 g++.

Usage: python -I -B w3_paths.py <poc_dir> <22|23> <scenario> [...]
  compiler    the bytes that g++ writes into the debug info for a non-ASCII source directory
  nonascii    program, cwd, input, output files, session directory and source in a Japanese directory,
              one condition at a time (the compiler's limits are kept out by building under ASCII names)
  source_map  a non-ASCII source directory through -fdebug-prefix-map (g++) and sourceMap (lldb-dap)
  spelling    drive letter, separators, letter case and a junction in breakpoint paths
  dll         which libstdc++-6.dll the debuggee loads, for several PATHs and ways to set it
  environment the debuggee's environment against a normal run with the same parent environment
"""
import ctypes
import ctypes.wintypes as wt
import os
import shutil
import subprocess
import sys
import time
import _winapi

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import w3_env as env  # noqa: E402
from w3_dap import BP_LINE, Session, exit_code, read, run  # noqa: E402
from w3_owner import Owner  # noqa: E402
from w3_restart import launch_config, new_owner, requester_env  # noqa: E402

JA = "入力 テスト"
OTHER = "한국어 é"  # not representable in code page 932
PLACEHOLDER = "/atc-src"


def stop_at(poc, version, name, cfg, source, line=BP_LINE, variables=None, path=None):
    s = Session(poc, version, "paths-" + name, variables=variables, path=path)
    r = {}
    try:
        resp, bp = s.launch(cfg, [line], source, timeout=15)
        r["launch"] = resp["success"]
        if not resp["success"]:
            r["message"] = resp.get("message")
            return r
        r["verified"] = bp["body"]["breakpoints"][0].get("verified")
        try:
            _, st = s.stopped(timeout=6)
            f = s.frames(st["body"]["threadId"], 1)[0]
            shown = (f.get("source") or {}).get("path") or ""
            r["stopped"] = [f["name"], f.get("line"), "source exists" if os.path.exists(shown) else "source: " + shown[-60:]]
            r["same_file"] = os.path.exists(shown) and os.path.samefile(shown, source)
            s.c.request("setBreakpoints", {"source": {"path": source}, "breakpoints": []})
            n = s.go("continue", st["body"]["threadId"])
            r["exit"] = exit_code(s, 8, n)
        except TimeoutError:
            r["stopped"] = None
            r["exit"] = exit_code(s, 2)
    finally:
        s.close()
    return r


def build_in(directory, flags=(), compiler_cwd=None, source="m_poc.cpp", output="m_poc.exe"):
    """Build <directory>/m_poc.cpp like atc-rs does (cwd = the Contest directory, absolute source path),
    but with the output and the temporary files in an ASCII directory; return the ASCII exe path."""
    work = os.path.join(os.environ["TEMP"], "w3-build-%d" % os.getpid())
    os.makedirs(work, exist_ok=True)
    exe = os.path.join(work, output)
    e = env.child_env()
    e["TEMP"] = e["TMP"] = work
    r = subprocess.run([env.GXX, "-std=c++23", "-g", "-O0", *flags, source, "-o", exe], cwd=compiler_cwd or directory, env=e, capture_output=True)
    return exe if r.returncode == 0 else None, r.stderr.decode("utf-8", "replace")[-300:]


def prepare(poc, name):
    d = os.path.join(poc, name)
    os.makedirs(d, exist_ok=True)
    shutil.copyfile(os.path.join(poc, "m_poc.cpp"), os.path.join(d, "m_poc.cpp"))
    shutil.copyfile(os.path.join(poc, "in.txt"), os.path.join(d, "サンプル 1.in"))
    return d


def compiler(poc, version):
    out = {"ansi_code_page": ctypes.windll.kernel32.GetACP()}
    for name in (JA, OTHER):
        d = prepare(poc, name)
        for label, source in {"relative source": "m_poc.cpp", "absolute source": os.path.join(d, "m_poc.cpp")}.items():
            exe, err = build_in(d, source=source)
            row = out["%s, %s" % (name, label)] = {"built": bool(exe)}
            if not exe:
                row["error"] = err
                continue
            with open(exe, "rb") as f:
                data = f.read()
            row["utf-8 in debug info"] = name.encode("utf-8") in data
            for cp in ("cp932",):
                try:
                    row[cp + " in debug info"] = name.encode(cp) in data
                except UnicodeEncodeError:
                    row[cp + " in debug info"] = "not representable"
    return out


def nonascii(poc, version):
    ja = prepare(poc, JA)
    ascii_exe, ascii_src = os.path.join(poc, "m_poc.exe"), os.path.join(poc, "m_poc.cpp")
    ja_exe, ja_in = os.path.join(ja, "デバッグ 対象.exe"), os.path.join(ja, "サンプル 1.in")
    shutil.copyfile(ascii_exe, ja_exe)  # the debug info still names the ASCII source
    out_files = [os.path.join(ja, "出力 %s.txt" % version), os.path.join(ja, "エラー %s.txt" % version)]
    plain = [os.path.join(poc, "in.txt"), None, None]
    out = {
        "program": stop_at(poc, version, "ja-program", {"program": ja_exe, "cwd": poc, "stdio": plain}, ascii_src),
        "cwd": stop_at(poc, version, "ja-cwd", {"program": ascii_exe, "cwd": ja, "stdio": plain}, ascii_src),
        "stdin and output files": stop_at(poc, version, "ja-stdio", {"program": ascii_exe, "cwd": poc, "stdio": [ja_in, *out_files]}, ascii_src),
    }
    out["stdin and output files"]["stdout_lines"] = read(out_files[0]).count("\n")
    sdir = os.path.join(ja, "sess-%s-%d" % (version, int(time.time())))
    o = Owner(sdir, ja_in, cwd=ja)
    out["session, cwd and input (script method)"] = stop_at(poc, version, "ja-session", {**launch_config(poc, sdir, "script"), "program": ja_exe}, ascii_src, variables=requester_env(sdir))
    out["session, cwd and input (script method)"]["stdout"] = o.text(1)[-20:] if o.generations else None
    o.close()
    exe, err = build_in(ja)
    src = os.path.join(ja, "m_poc.cpp")
    out["source"] = stop_at(poc, version, "ja-source", {"program": exe, "cwd": poc, "stdio": plain}, src) if exe else {"build": err}
    return out


def source_map(poc, version):
    out = {}
    for name in (JA, OTHER):
        d = prepare(poc, name)
        src = os.path.join(d, "m_poc.cpp")
        # "." covers the relative source name; the directory is spelled as g++ sees it (its ANSI arguments).
        for label, flags in {"prefix map of the directory": ["-fdebug-prefix-map=%s=%s" % (d, PLACEHOLDER)],
                             "relative source + compilation dir": ["-fdebug-prefix-map=%s=%s" % (d.replace("\\", "/"), PLACEHOLDER)]}.items():
            exe, err = build_in(d, flags)
            row = out["%s, %s" % (name, label)] = {"built": bool(exe)}
            if not exe:
                row["error"] = err
                continue
            with open(exe, "rb") as f:
                row["placeholder in debug info"] = PLACEHOLDER.encode() in f.read()
            cfg = {"program": exe, "cwd": d, "stdio": [os.path.join(d, "サンプル 1.in"), None, None], "sourceMap": [[PLACEHOLDER, d]]}
            row.update(stop_at(poc, version, "map", cfg, src))
    return out


def spelling(poc, version):
    src = os.path.join(poc, "m_poc.cpp").replace("/", "\\")
    link = os.path.join(poc, "junction")
    if not os.path.exists(link):
        os.makedirs(os.path.join(poc, "real"), exist_ok=True)
        _winapi.CreateJunction(os.path.join(poc, "real"), link)
    real = os.path.join(poc, "real")
    shutil.copyfile(src, os.path.join(real, "m_poc.cpp"))
    cfg = {"program": os.path.join(poc, "m_poc.exe"), "cwd": poc, "stdio": [os.path.join(poc, "in.txt"), None, None]}
    out = {}
    for label, p in {"as built": src, "lower-case drive": src[0].lower() + src[1:], "forward slashes": src.replace("\\", "/"),
                     "upper-case file name": os.path.join(os.path.dirname(src), "M_POC.CPP"), "upper-case directory": src.replace("dbgw3 poc", "DBGW3 POC")}.items():
        out[label] = stop_at(poc, version, "spelling", cfg, p)
    exe, _ = build_in(real)
    out["built in real, breakpoint through the junction"] = stop_at(poc, version, "junction", {**cfg, "program": exe}, os.path.join(link, "m_poc.cpp"))
    exe, _ = build_in(link)
    out["built through the junction, breakpoint in real"] = stop_at(poc, version, "junction", {**cfg, "program": exe}, os.path.join(real, "m_poc.cpp"))
    exe, _ = build_in(link)
    out["built and set through the junction"] = stop_at(poc, version, "junction", {**cfg, "program": exe}, os.path.join(link, "m_poc.cpp"))
    return out


def loaded_dlls(handle):
    psapi = ctypes.WinDLL("psapi")
    psapi.EnumProcessModules.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.DWORD, ctypes.c_void_p]
    psapi.GetModuleFileNameExW.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.LPWSTR, wt.DWORD]
    mods, need = (ctypes.c_void_p * 512)(), wt.DWORD()
    psapi.EnumProcessModules(handle, mods, ctypes.sizeof(mods), ctypes.byref(need))
    buf, out = ctypes.create_unicode_buffer(600), []
    for m in mods[: need.value // ctypes.sizeof(ctypes.c_void_p)]:
        psapi.GetModuleFileNameExW(handle, m, buf, 600)
        out.append(buf.value)
    return [x for x in out if any(k in x.lower() for k in ("libstdc++", "libgcc", "libwinpthread"))]


def dll(poc, version):
    """The PATH that matters is the adapter's: the debuggee inherits it."""
    system = os.environ.get("SystemRoot", r"C:\Windows")
    base = [os.path.join(system, "System32"), system]
    git = r"C:\Program Files\Git\mingw64\bin"
    cases = {"UCRT64 first": [env.UCRT, *base], "Git's mingw64 first (as from Git Bash)": [git, env.UCRT, *base], "no toolchain in PATH": base}
    src = os.path.join(poc, "m_poc.cpp")
    out = {}
    for label, parts in cases.items():
        if label.startswith("Git") and not os.path.isdir(git):
            continue
        for how in ("inherited", "env sets PATH", "the owner's script sets PATH"):
            cfg = {"program": os.path.join(poc, "m_poc.exe"), "cwd": poc, "stdio": [os.path.join(poc, "in.txt"), None, None]}
            good, owner, variables = {"PATH": os.pathsep.join([env.UCRT, *base])}, None, None
            if how == "env sets PATH":
                cfg["env"] = good
            elif how.startswith("the owner"):
                owner = new_owner(poc, "dll", env=good)
                cfg, variables = launch_config(poc, owner.dir, "script"), requester_env(owner.dir)
            row = out["%s, %s" % (label, how)] = {}
            try:
                s = Session(poc, version, "dll", path=os.pathsep.join(parts), variables=variables)
            except (TimeoutError, OSError) as e:
                row["adapter"] = "did not start: %r" % e
                continue
            try:
                resp, _ = s.launch(cfg, [BP_LINE], src, timeout=12)
                row["launch"] = [resp["success"], resp.get("message")]
                if resp["success"]:
                    s.stopped(timeout=6)
                    pid = next(e["body"]["systemProcessId"] for e in s.c.events if e["event"] == "process")
                    h = env._k32.OpenProcess(0x0410, False, pid)
                    row["loaded"] = loaded_dlls(h)
                    env._k32.CloseHandle(h)
            except TimeoutError as e:
                row["error"] = repr(e)
                row["exit"] = exit_code(s, 1)
            finally:
                s.close()
                if owner:
                    owner.close()
                    shutil.rmtree(owner.dir, ignore_errors=True)
    return out


def environment(poc, version):
    """Names only: values can be secrets. Python itself is the program, and the file is removed."""
    program = [sys.executable, "-I", "-c", "import os,sys;print(chr(10).join(k+chr(1)+str(hash(v)) for k,v in os.environ.items()))"]
    parse = lambda text: dict(x.split("\1") for x in text.splitlines() if "\1" in x)  # noqa: E731
    base = {**env.child_env(), "PYTHONHASHSEED": "1"}
    program.remove("-I")  # -I would ignore PYTHONHASHSEED
    normal = parse(subprocess.run(program, env=base, capture_output=True, text=True).stdout)
    target = os.path.join(poc, "env-%s.txt" % version)
    s = Session(poc, version, "env", variables={"PYTHONHASHSEED": "1"})
    try:
        s.launch({"program": program[0], "args": program[1:], "cwd": poc, "stdio": [os.path.join(poc, "empty.in"), target, target + ".err"], "env": {"ATC_EXTRA": "1"}})
        code = exit_code(s, 15)
        time.sleep(0.2)
        with open(target, encoding="utf-8", errors="replace") as f:
            debug = parse(f.read())
    finally:
        s.close()
        for name in (target, target + ".err"):
            if os.path.exists(name):
                os.remove(name)
    return {"exit": code, "normal": len(normal), "debug": len(debug), "only_debug": sorted(set(debug) - set(normal)),
            "only_normal": sorted(set(normal) - set(debug)), "different": sorted(k for k in set(normal) & set(debug) if debug[k] != normal[k])}


SCENARIOS = {"compiler": compiler, "nonascii": nonascii, "source_map": source_map, "spelling": spelling, "dll": dll, "environment": environment}

if __name__ == "__main__":
    run(SCENARIOS, sys.argv[1:])
