"""DBG0-M (macOS): paths with spaces, Japanese, Unicode normalization, case and symlinks.

Usage: python3 -I -B m_paths.py <poc_dir>
Uses "入力 テスト/デバッグ 対象" built in place by m_prepare.py (source, cwd, binary and input in a
directory with Japanese and a space), a FIFO session directory with Japanese in its name, and
breakpoint paths written as NFC, NFD, with other letter case, and through a symlink.
"""
import json
import os
import sys
import time
import unicodedata

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from m_dap import BP_LINE, Session, redirect  # noqa: E402
from m_fifo import FifoReader, make_fifo, make_session_dir  # noqa: E402

UNICODE_DIR = "入力 テスト"


def one(poc, label, bp_source, cfg_extra=None):
    sub = os.path.join(poc, UNICODE_DIR)
    sd = make_session_dir(os.path.join(poc, "セッション %s %d" % (label, os.getpid())))
    fo, fe = make_fifo(sd, "出力"), make_fifo(sd, "エラー")
    ro, re_ = FifoReader(fo, "o"), FifoReader(fe, "e")
    s = Session(poc, "paths-" + label)
    r = {"bp_source": bp_source}
    try:
        cfg = {"program": os.path.join(sub, "デバッグ 対象"), "cwd": sub,
               **redirect("settings", os.path.join(sub, "サンプル 1.in"), fo, fe)}
        cfg.update(cfg_extra or {})
        resp, bp = s.launch(cfg, [BP_LINE], bp_source)
        b = bp["body"]["breakpoints"][0]
        r["launch"] = resp.get("success")
        r["bp_verified"] = b.get("verified")
        r["bp_source_returned"] = (b.get("source") or {}).get("path")
        try:
            _, st = s.stopped(timeout=8)
            fr = s.frames(st["body"]["threadId"], 1)[0]
            r["stopped_at"] = (fr["name"], fr["line"])
            r["frame_source"] = fr["source"]["path"]
            r["frame_source_is_nfc"] = fr["source"]["path"] == unicodedata.normalize("NFC", fr["source"]["path"])
            s.c.request("setBreakpoints", {"source": {"path": bp_source}, "breakpoints": []})
            s.c.request("continue", {"threadId": st["body"]["threadId"]})
        except TimeoutError:
            r["stopped_at"] = None
        try:
            _, ex = s.c.wait_event("exited", 10)
            r["exitCode"] = ex["body"]["exitCode"]
        except TimeoutError:
            r["exitCode"] = "timeout"
        time.sleep(0.2)
    finally:
        s.close()
        r["stdout"] = ro.finish()["head"][:40]
        r["stderr"] = re_.finish()["head"][:20]
        for name in os.listdir(sd):
            os.unlink(os.path.join(sd, name))
        os.rmdir(sd)
    return r


def main():
    poc = os.path.abspath(sys.argv[1])
    sub = os.path.join(poc, UNICODE_DIR)
    src = os.path.join(sub, "m_poc.cpp")
    link = os.path.join(poc, "link-to-unicode")
    if not os.path.islink(link):
        os.symlink(sub, link)
    out = {
        "dir_name_on_disk_is_nfc": [n for n in os.listdir(poc) if n.startswith("入")] == [unicodedata.normalize("NFC", UNICODE_DIR)],
        "nfc": one(poc, "nfc", unicodedata.normalize("NFC", src)),
        "nfd": one(poc, "nfd", unicodedata.normalize("NFD", src)),
        "case": one(poc, "case", src.replace("m_poc.cpp", "M_POC.CPP")),
        "symlink": one(poc, "symlink", os.path.join(link, "m_poc.cpp")),
    }
    print(json.dumps(out, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
