"""Filename-only fixtures for both actual web pages and the qa-stdio Rust index.
Run with PERCH_TEST_BIN pointing to a Linux build with --features qa-stdio.
No Office installation, user data, external browser or shell launch is used.
"""
import os
from pathlib import Path
import subprocess
import tempfile
import time

from main_ui import Bridge, chromium, find_project, wait_for


def exercise(root, binary):
    source = root / "办公资料"
    source.mkdir()
    # These files test search names. Document parsing is tested separately.
    names = [f"成果{i:03d}." + ("DOC" if i % 2 else "doc") for i in range(125)]
    names += [f"成果{i:03d}.docx" for i in range(140)]
    names += [f"成果.{suffix}" for suffix in (
        "dok", "docm", "doc.zip", "doc1", "xls", "xlsx", "xlsm", "ppt", "pptx",
        "pps", "ppsx", "pot", "potx", "rtf", "dot", "dotx", "xlt", "xltx", "wps",
        "dps", "et", "7z", "mp3", "mp30", "mp3.zip", "txt", "pdf", "md")]
    names += ["计划.DOC", "doc备份.txt", "统计.doc.zip"]
    for name in names:
        (source/name).write_text("成果归档资料", encoding="utf-8")
    (source/"成果分类.doc").mkdir()

    proc = subprocess.Popen([binary, root/"index"], stdin=-1, stdout=-1,
                            text=True, encoding="utf-8")
    bridge = Bridge(proc, source, False)
    log = []
    def send(msg):
        log.append(msg)
        if msg["op"] in ("main", "fit", "go"):
            return {"id":msg.get("id"), "result":True}
        assert msg["op"] != "webSearch", msg
        return bridge.request(msg)

    def request(op, **kwargs):
        return send({"op":op, **kwargs})["result"]

    try:
        request("add", path=str(source))
        for _ in range(120):
            status = request("status")
            if status["files"] == len(names):
                break
            time.sleep(.1)
        assert status["files"] == len(names), status
        for term, count in [(".doc",126),("成果 .DOC",125),(".doc　成果",125),
                            ("成果 .doc .XLS",126),("成果 ext:doc,xls",126),
                            ("成果 .doc !024",124),("*.doc",126),(".xls",1),(".ppt",1),
                            ("成果 .dot",1),("成果 .pot",1),("成果 .xlt",1),("成果 .pps",1)]:
            result = request("search", mode="file", q=term)
            assert result["total"] == count, (term, result["total"])
        # Literal searches are intentionally different.
        for term, flags in [('".doc"',{}),("doc",{}),(".doc",{"literalDots":True})]:
            assert request("search", mode="file", q=term, **flags)["total"] > 265, term
        print("PASS native suffix, union, quote, exclusion and literal checks", flush=True)

        with chromium() as browser:
            for quick in (True, False):
                ui = "quick" if quick else "index"
                page = browser.new_page(viewport=dict(width=680 if quick else 1250,
                                                      height=580 if quick else 820))
                errors = []
                page.on("pageerror", lambda exc: errors.append(str(exc)))
                page.expose_function("host",lambda msg:send(dict(msg, _popup=quick)))
                page.add_init_script("""window.chrome=window.chrome||{};
                  chrome.webview={addEventListener:(_,f)=>window.receive=f,
                  postMessage:async msg=>window.receive({data:await window.host(msg)})};""")
                page.goto((find_project().resolve()/"ui"/(ui+".html")).as_uri())
                if quick:
                    page.evaluate("receive({data:{event:'show',mode:'quick',sites:webDefaults}})")
                    wait_for(page,"active&&!pending")
                else:
                    wait_for(page,"!!state&&!!state.roots?.length")
                ready = "!pending" if quick else "!busy&&!delay"
                rows = "rows" if quick else "items"
                scope = "type" if quick else "typeFilter"
                start = "offset" if quick else "pageStart"
                size = 36 if quick else 60
                key = page.keyboard.press
                def fill(q):
                    page.fill("#query",q)
                    wait_for(page, ready, seconds=4)
                def names_shown():
                    return page.evaluate(f"{rows}.map(x=>x.name)")
                def assert_type(ext):
                    data = page.evaluate(f"{rows}.map(x=>[x.ext,x.kind])")
                    assert data and all(e == ext and k != "folder" for e,k in data), (ui,data[:5])
                fill(".doc")
                assert_type("doc")
                assert page.input_value("#query") == ".doc" and page.is_visible("#typeHint")
                assert page.evaluate(f"!{scope}.value")
                page.keyboard.insert_text("x")
                wait_for(page,ready)
                assert_type("docx")
                key("Backspace")
                wait_for(page,ready)
                assert_type("doc")
                fill("成果 .DoC")
                seen = []
                for offset in range(0,125,size):
                    if offset:
                        page.evaluate("flip(1)")
                        wait_for(page,f"({ready})&&{start}==={offset}")
                    assert_type("doc")
                    seen += names_shown()
                assert sorted(seen) == sorted(names[:125]), (ui,len(seen))
                for extension in ("xls","ppt","pps","pot","dot","xlt","rtf","et","dps","7z","mp3"):
                    fill("."+extension.upper())
                    assert_type(extension)
                    assert page.evaluate(f"{start}===0")
                fill(".missing")
                assert not names_shown()
                assert "没有 .missing 文件" in page.inner_text("body")
                fill(".doc")
                key("Shift+Space")
                wait_for(page,ready)
                assert [m for m in log if m["op"]=="search"][-1].get("literalDots")
                fill("")
                fill("成果 .doc .xls")
                assert set(page.evaluate(f"{rows}.map(x=>x.ext)")) <= {"doc", "xls"}
                assert len(names_shown()) == size
                fill(".doc 成果")
                assert_type("doc")
                assert page.evaluate(f"{scope}.value === 'doc'")
                page.click("#typeTag")
                wait_for(page,ready)
                fill("成果 .txt")
                key("Control+f")
                wait_for(page,f"mode==='keyword'&&{scope}.value==='txt'&&({ready})&&!!{rows}.length")
                assert page.input_value("#query") == "成果"
                assert_type("txt")
                assert not errors,errors
                page.close()
                print("PASS",ui,"editable suffix, paging, empty state, mixed-case, locked scope, literal and full-text handoff",flush=True)
    finally:
        proc.stdin.close()
        proc.wait(timeout=20)
        assert proc.returncode == 0


if __name__ == "__main__":
    binary = Path(os.environ.get("PERCH_TEST_BIN",find_project().resolve().parent/"target/release/Perch"))
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(tmp),binary)
