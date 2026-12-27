"""End-to-end local OCR tests against the Rust Linux JSON adapter.

Run after cargo build --release --locked with PDFium as runtime/libpdfium.so
beside target/release/Perch. Needs Linux Tesseract 5, PyMuPDF, Pillow and a
CJK font (default Noto CJK). Set PERCH_TEST_TESSDATA to a local folder
with chi_sim.traineddata and eng.traineddata or install these system-wide.
Optional argument: path of the adapter binary.
All files, index data and settings are isolated in a temporary directory.
"""
from pathlib import Path
from contextlib import closing, contextmanager
from io import BytesIO
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import fitz
from PIL import Image, ImageDraw, ImageFont

BASE = Path(__file__).resolve().parents[1]
PADDLE = os.environ.get('PERCH_TEST_PADDLE')
MODELS = Path(os.getenv("PERCH_TEST_TESSDATA", "/usr/share/tesseract-ocr/5/tessdata")).resolve()
FONT = os.getenv("PERCH_OCR_TEST_FONT", "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc")
EXE = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else BASE / "target" / "release" / "Perch"


def scan(tag, fmt="PNG"):
    im = Image.new("RGB", (1700, 2400), "white")
    draw = ImageDraw.Draw(im)
    font = ImageFont.truetype(FONT, 52, index=2 if str(FONT).endswith(".ttc") else 0)
    rows = ["技术评审工作方案", "文件编号 Perch OCR 2026", "本次会议讨论了设备管理和安全生产工作。",
            "下阶段主要任务是完善项目风险评估报告。", f"档案编号 INDEX-{tag}"]
    for i, row in enumerate(rows):
        draw.text((120, 180 + i * 108), row, font=font, fill="black")
    buf = BytesIO()
    im.save(buf, format=fmt)
    return buf.getvalue()


def write_pdf(path, *pages):
    with fitz.open() as pdf:
        for content in pages:
            page = pdf.new_page(width=510, height=720)
            if isinstance(content, bytes):
                page.insert_image(page.rect, stream=content)
            else:
                page.insert_text((20, 60), content, fontsize=18)
        pdf.save(path)


@contextmanager
def adapter(index):
    p = subprocess.Popen([EXE, index], stdin=-1, stdout=-1, text=True, encoding="utf8")

    def call(op, reject=False, **params):
        p.stdin.write(json.dumps(dict(op=op, **params)) + "\n")
        p.stdin.flush()
        reply = p.stdout.readline()
        assert reply, (p.poll(), op)
        result = json.loads(reply)
        assert ("error" in result) == reject, (op, str(result)[:500])
        return result.get("result")

    def state():
        return call("status")

    def query(s, persistent=True, kind=""):
        answer = call("search", q=s, mode="keyword", persistent=persistent, kind=kind)
        if not persistent:
            end = time.monotonic() + 20
            while not answer["finished"]:
                assert time.monotonic() < end, answer
                time.sleep(0.05)
                answer = call("scanResults", scan=answer["scan"])
        return {x["name"]: x for x in answer["items"]}

    def wait(predicate, msg, timeout=60):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            current = state()
            if predicate(current):
                return current
            time.sleep(0.1)
        raise AssertionError((msg, state(), call("issues"), records(index)))

    try:
        yield call, state, wait, query
    finally:
        p.stdin.close()
        assert p.wait(timeout=60) == 0


def records(index):
    with closing(sqlite3.connect(f"file:{index / 'catalog.sqlite3'}?mode=ro", uri=True)) as db:
        return {name: (step, finished, error) for name, step, finished, error in db.execute(
            "SELECT e.name,r.step,r.finished,r.err FROM entries e JOIN ocr_runs r ON r.e=e.id")}


def check():
    if not sys.platform.startswith("linux"):
        raise SystemExit("Use the Linux test adapter only.")
    for name in ("chi_sim.traineddata", "eng.traineddata"):
        assert (MODELS / name).is_file(), f"Set PERCH_TEST_TESSDATA to a directory containing {name}"
    assert (EXE.parent / "runtime/libpdfium.so").is_file()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        index, docs, names = (root / d for d in ["index", "测试原件", "仅名称"])
        docs.mkdir()
        names.mkdir()
        fmt = "BMP" if PADDLE else "PNG"
        ext = "." + fmt.lower()
        pic, scanned, mixed = (docs / n for n in ["原始图片" + ext, "无文本层.pdf", "混排文件.pdf"])
        pic.write_bytes(scan(1001, fmt))
        write_pdf(scanned, scan(1002), scan(1003))
        write_pdf(mixed, "NativeMarkerAlpha", scan(1004), "NativeMarkerGamma")
        (names / ("不索引" + ext)).write_bytes(scan(1005, fmt))
        with adapter(index) as (call, state, wait, query):
            settings = state()["settings"]
            assert not settings["ocr"] and settings["threads"] == 3
            call("ocrProbe", engine="windows", reject=True)
            call("ocrProbe", engine="unsupported", reject=True)
            call("ocrProbe", engine="tesseract", data="relative", reject=True)
            call("ocrProbe", engine="tesseract", data=str(root / "missing"), reject=True)
            # The CLI accepts chi_sim+eng even with a damaged Chinese file
            # when the English file still works. Require per-language checks.
            bad = root / "损坏的语言包"
            bad.mkdir()
            (bad / "chi_sim.traineddata").write_bytes(b"broken")
            shutil.copyfile(MODELS / "eng.traineddata", bad / "eng.traineddata")
            call("ocrProbe", engine="tesseract", data=str(bad), reject=True)
            assert "chi_sim" in call("ocrProbe", engine="tesseract", data=str(MODELS))["detail"]
            call("add", path=str(docs))
            call("add", path=str(names))
            call("semantic", path=str(docs), enabled=False, full=True)
            wait(lambda s: s["files"] == 4 and mixed.name in query("NativeMarkerAlpha"), "native text missing")
            assert not records(index)
            assert not query("风险评估报告")
            print("PASS manual opt-in, engine probe, native text before OCR", flush=True)
            settings.update(ocr=True, ocrEngine="paddle" if PADDLE else "tesseract", ocrData=PADDLE or str(MODELS))
            call("settings", settings=settings)
            wait(lambda s: len(records(index)) == 3 and
                 all(t[1] for t in records(index).values()), "batch incomplete")
            rec = records(index)
            assert rec == {pic.name: (1,1,""), scanned.name: (2,1,""), mixed.name: (2,1,"")}, rec
            for stored in (True, False):
                hits = query("风险评估报告", persistent=stored)
                assert set(hits) == {pic.name, scanned.name, mixed.name}, hits
                assert "OCR" in hits[pic.name]["loc"]
                assert "第 2 页" in hits[mixed.name]["loc"] and "OCR" in hits[mixed.name]["loc"]
                assert set(query("风险评估报告", persistent=stored, kind="image")) == {pic.name}
            assert "第 2 页" in query("1003")[scanned.name]["loc"]
            assert "第 3 页" in query("NativeMarkerGamma")[mixed.name]["loc"]
            assert "OCR" not in query("NativeMarkerAlpha")[mixed.name]["loc"]
            frame = call("pdfPage", doc=hits[mixed.name]["id"], expectedPath=str(mixed), entry=False, page=2)
            assert frame["total"] == 3 and frame["image"].startswith("data:image/png;base64,")
            print("PASS Chinese image, two scan pages, native+scanned mixed PDF, page navigation, names-only exclusion", flush=True)

        with adapter(index) as (call, state, wait, query):
            assert state()["settings"]["ocr"]
            assert records(index) == rec and pic.name in query("1001")
            added = docs / ("新增资料" + ext)
            added.write_bytes(scan(1005, fmt))
            call("scan")
            wait(lambda s: added.name in query("1005"), "new file not recognized")
            assert "不索引" + ext not in records(index)
            pic.unlink()
            call("scan")
            wait(lambda s: pic.name not in records(index) and not query("1001"), "stale image")
            print("PASS restart, add, delete", flush=True)
            settings["ocr"] = False
            call("settings", settings=settings)
            more = docs / ("关闭识别后" + ext)
            more.write_bytes(scan(1006, fmt))
            call("scan")
            wait(lambda s: s["files"] == 5 and not s["recognition"]["active"], "disable")
            assert more.name not in records(index) and not query("1006")
            assert not query("风险评估报告", kind="image")
            assert mixed.name in query("NativeMarkerAlpha")
            call("remove", path=str(docs))
            wait(lambda s: not records(index) and not query("风险评估报告"), "root cleanup")
            assert mixed.is_file() and added.is_file() and more.is_file()
            print("PASS disable, root cleanup, original files retained", flush=True)


def check_resume():
    """Interrupt a multi-page scan, then restart and check each stored page."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        index, docs = root / "index", root / "文档"
        docs.mkdir()
        book = docs / "批量扫描.pdf"
        write_pdf(book, *(scan(n) for n in range(1001, 1005)))
        with adapter(index) as (call, state, wait, query):
            call("add", path=str(docs))
            call("semantic", path=str(docs), enabled=False, full=True)
            settings = state()["settings"]
            settings.update(ocr=True, ocrEngine="paddle" if PADDLE else "tesseract", ocrData=PADDLE or str(MODELS))
            call("settings", settings=settings)
            wait(lambda s: records(index).get(book.name, (0,))[0] >= 1, "no checkpoint")
            call("pause", enabled=True)
            wait(lambda s: not s["recognition"]["active"], "OCR did not pause")
            before = records(index)
            assert 1 <= before[book.name][0] < 4 and before[book.name][1] == 0, before
        with adapter(index) as (call, state, wait, query):
            assert state()["paused"] and before == records(index)
            call("pause", enabled=False)
            wait(lambda s: records(index).get(book.name, (0, 0))[1] == 1, "resume failed")
            assert records(index) == {book.name: (4, 1, "")}, records(index)
            assert set(query("风险评估报告")) == {book.name}
            assert "第 1 页" in query("1001")[book.name]["loc"]
            assert "第 4 页" in query("1004")[book.name]["loc"]
            with closing(sqlite3.connect(index / "catalog.sqlite3")) as db:
                assert db.execute("SELECT count(*) FROM ocr_pages").fetchone()[0] == 0
                assert db.execute("SELECT count(*) FROM c").fetchone()[0] == 4
            print("PASS pause, restart, resume, all 4 pages published once, checkpoints removed", flush=True)


if __name__ == "__main__":
    check()
    check_resume()

