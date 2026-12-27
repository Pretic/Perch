"""Exercise the shipped OFD index/search path with a synthetic package.

Run with the Linux qa-stdio Perch binary, optionally followed by a baseline build
to seed a previous catalog before upgrade. No private documents or models.
"""
import sys
import tempfile
import time
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

from compare_core import launch, wait_ready


def corpus(directory):
    directory.mkdir()
    with ZipFile(directory / "票据.OFD", "w", ZIP_DEFLATED) as z:
        z.writestr("OFD.xml", "<OFD><DocBody><DocRoot>Doc/Document.xml</DocRoot></DocBody></OFD>")
        z.writestr("Doc/Document.xml", "<Document><Pages><Page ID='2' BaseLoc='P2.xml'/>"
                   "<Page ID='1' BaseLoc='/Doc/P1.xml'/></Pages></Document>")
        for name, text in (("Doc/P2.xml", "电子发票"), ("Doc/P1.xml", "票号12345678901234567890"),
                           ("Doc/Attachments/P3.xml", "附件内容")):
            z.writestr(name, "<Page><Content><Layer><TextObject Boundary='1 1 120 6'>"
                       f"<TextCode>{text}</TextCode></TextObject></Layer></Content></Page>")


def search(call, q, mode="keyword", **kw):
    start = time.monotonic()
    reply = call("search", mode=mode, q=q, limit=36, **kw)
    while reply.get("scan") and not reply["finished"]:
        if time.monotonic() - start > 10:
            raise TimeoutError(q)
        time.sleep(.005)
        reply = call("scanResults", scan=reply["scan"], limit=36)
    assert not reply.get("errors"), reply
    return reply["items"]


def run(binary, previous=None):
    with tempfile.TemporaryDirectory() as root:
        data, db = Path(root)/"资料", Path(root)/"catalog"
        corpus(data)
        if previous:
            with launch(previous, db) as (_, call):
                wait_ready(call, 0)
                call("add", path=str(data))
                old = wait_ready(call, 1)
                original = search(call, ".ofd", "file")[0]
                assert original["kind"] == "other"
        with launch(binary, db) as (_, call):
            if not previous:
                wait_ready(call, 0)
                call("add", path=str(data))
            state = wait_ready(call, 1)
            settings = state["settings"]
            assert "ofd" not in settings["bodyTypes"]
            if previous:
                assert settings["bodyTypes"] == old["settings"]["bodyTypes"]
            for ext in [".ofd", "*.ofd", "ext:ofd"]:
                hits = search(call, ext, "file")
                assert len(hits) == 1 and hits[0]["kind"] == "ofd", (ext, hits)
            row = hits[0]
            if previous:
                assert row["id"] == original["id"]
            preview = call("preview", entry=row["id"], expectedPath=row["path"], pos=1)
            assert preview["loc"] == "第 2 页" and "1234567890" in preview["text"], preview
            assert not search(call,"电子发票")
            call("settings", settings={**settings, "bodyTypes": ["ofd"]})
            wait_ready(call, 1)
            found = search(call, "电子发票", kind="ofd")
            assert len(found) == 1, found
            call("semantic", path=str(data), enabled=False, full=True)
            state = wait_ready(call, 1, full=True)
            assert state["chunks"] == 2, state
            assert not search(call, "附件内容")
            assert not search(call, "电子发票", kind="pdf")
            hits = search(call, "12345678901234567890", kind="ofd")
            assert len(hits) == 1 and hits[0]["loc"] == "第 2 页", hits
        with launch(binary, db) as (_, call):
            wait_ready(call, 1, full=True)
            assert search(call, "电子发票", kind="ofd")
            call("settings", settings=settings)
            assert not search(call, "电子发票")
            print("PASS OFD extension, opt-in, preview, temporary + persistent search, page text, reopen, disable")


if __name__ == "__main__":
    run(*(Path(arg).resolve(strict=True) for arg in sys.argv[1:]))

