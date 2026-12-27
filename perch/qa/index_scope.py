"""Index privacy, staging, replay and diagnostics. Linux test adapter only.
Set PERCH_EXE to the test executable beside runtime/libpdfium.so.
Only synthetic documents and a disposable catalog are used.
"""
from pathlib import Path
import sqlite3
import tempfile
import fitz
from desktop11_e2e import adapter, search, wait


def hidden(call):
    for mode, term in (("file", "范围唯一词"), ("keyword", "预算总计"),
                       ("hybrid", "范围唯一词"), ("hybrid", "预算总计")):
        assert not search(call, mode, term, literalOnly=True)["items"], mode
    assert not call("askDocs", q="专家会议预算总计多少元？")["items"]


def check(root):
    idx = root / "data"
    docs = root / "资料"
    private = docs / "SkipMe"
    private.mkdir(parents=True)
    original = private / "范围唯一词.txt"
    original.write_text("专家会议预算总计 28000 元。初稿。", encoding="utf8")
    # Force a spill past the small document buffer and query its final chunk.
    large = docs / "公开.txt"
    large.write_text("阶段性任务与执行方案。\n" * 42000 + "项目 GD-2026-031/3309", encoding="utf8")
    with adapter(idx) as call:
        call("add", path=str(docs))
        call("semantic", path=str(docs), enabled=False, full=True)
        wait(call, lambda s: s["indexed"] == 2)
        assert search(call, "keyword", "d-2026-031/33", persistent=True)["items"]
        assert search(call, "hybrid", "范围唯一词")["items"]
        call("pause", enabled=True)
        old = search(call, "keyword", "预算总计")
        assert old["items"]
        call("settings", settings={**call("status")["settings"], "excluded": "skipme"})
        assert not call("scanResults", scan=old["scan"])["items"]
        hidden(call)
    with adapter(idx) as call:
        assert call("status")["paused"]
        hidden(call)
        assert original.is_file() and search(call, "keyword", "GD-2026")["items"]
        call("settings", settings={**call("status")["settings"], "excluded": ""})
        call("pause", enabled=False)
        wait(call, lambda s: s["indexed"] == 2)
        call("pause", enabled=True)
    original.write_text("专家会议预算总计 180000 元。最新定稿已批准。", encoding="utf8")
    # Reproduce a committed names-only pass preceding the body worker.
    with sqlite3.connect(idx / "catalog.sqlite3") as db:
        meta = original.stat()
        assert db.execute("UPDATE entries SET mt=?,sz=? WHERE path=?",
                          (meta.st_mtime_ns, meta.st_size, str(original))).rowcount == 1
    with adapter(idx) as call:
        assert not search(call, "hybrid", "范围唯一词", literalOnly=True)["items"]
        assert search(call, "file", "范围唯一词")["items"]
        assert search(call, "keyword", "最新定稿")["items"]
        assert not search(call, "keyword", "初稿")["items"]
    print("PASS scope, canceled search, restart, re-enable, spill, stale text")


def diagnostics(root):
    docs = root / "临时读取"
    docs.mkdir()
    (docs / "空白.txt").write_text("")
    (docs / "损坏.docx").write_bytes(b"Not a Word document")
    with fitz.open() as pdf:
        pdf.new_page()
        pdf.save(docs / "扫描.pdf")
        pdf.save(docs / "加密.pdf", encryption=fitz.PDF_ENCRYPT_AES_256,
                 owner_pw="owner", user_pw="test")
    with adapter(root / "transient") as call:
        call("add", path=str(docs))
        wait(call, lambda s: s["files"] == 4)
        data = search(call, "keyword", "全文检测")
        print("Diagnostics", data["reasons"], data["note"])
        assert (data["done"], data["skipped"], data["errors"]) == (4, 3, 1)
        assert all(data["reasons"][k] == 1 for k in ("empty", "needsOcr", "locked", "format"))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(tmp))
        diagnostics(Path(tmp))
