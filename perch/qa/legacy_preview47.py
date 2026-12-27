"""End-to-end Office preview/index regression with a disposable Rust qa-stdio profile.

PERCH_LEGACY_FIXTURES selects the seven synthetic QA files listed in CASES.
If omitted, generate them with parser-tests/legacy.py, python-docx, openpyxl,
python-pptx and the build machine's local LibreOffice (soffice).
PERCH_TEST_BIN selects the Linux qa-stdio executable. Requires Python Playwright
and a local Chromium. No real desktop profile, user documents or model are used.
Only the listed synthetic files are copied, never scanned in their original folder.
"""
from argparse import ArgumentParser
from pathlib import Path
import hashlib
import os
import runpy
import subprocess
import tempfile

from main_ui import chromium, find_project, wait_for
if os.getenv("PERCH_TEST_BIN"):
    os.environ["PERCH_EXE"] = str(Path(os.environ["PERCH_TEST_BIN"]).resolve())
from desktop11_e2e import adapter, wait, search

# Anchors deliberately do not occur in the file names. The last is on the last
# slide, inside the Word table, or on the second sheet of the original workbook.
CASES = {
    **{ext: ("历史项目验收资料", "word", "风险评估第1项", "定期检验") for ext in ("doc", "docx", "rtf")},
    **{ext: ("电力安全检查表", "excel", "作业承载率", "试验单位") for ext in ("xls", "xlsx")},
    **{ext: ("现场讨论演示文稿", "ppt", "项目管理人员", "第3项") for ext in ("ppt", "pptx")},
}
VARIANTS = {"dot":"doc", "wps":"doc", "xlt":"xls", "et":"xls",
            "pot":"ppt", "pps":"ppt", "dps":"ppt"}


def generate(folder):
    folder.mkdir()
    builder = Path(__file__).resolve().parents[2]/"parser-tests"/"legacy.py"
    runpy.run_path(str(builder))["fixtures"](folder)
    for old, modern in (("doc","docx"),("rtf","docx"),("xls","xlsx"),("ppt","pptx")):
        family = {"docx":"word","xlsx":"sheet","pptx":"slides"}[modern]
        subprocess.run([
            "soffice","-env:UserInstallation="+(folder/"profile").as_uri(),
            "--headless","--convert-to",old,f"{family}.{modern}"
        ],cwd=folder,check=True,timeout=90)
        (folder/f"{family}.{old}").rename(folder/(CASES[old][0]+"."+old))
    for modern, family in (("docx","word"),("xlsx","sheet"),("pptx","slides")):
        (folder/f"{family}.{modern}").rename(folder/(CASES[modern][0]+"."+modern))


def snapshot(folder):
    return {p.name:(p.stat().st_mtime_ns,hashlib.sha256(p.read_bytes()).digest())
            for p in folder.iterdir()}


def check_all(call, cases, indexed, rounds):
    counts = {}
    for ext, (stem, kind, first, last) in cases.items():
        records = call("search", q="."+ext.upper(), mode="file")
        assert records["total"] == 1, (ext,"file count",records["total"])
        entry = records["items"][0]
        assert entry["kind"] == kind and entry["name"] == stem+"."+ext, (ext,entry["kind"])
        req = dict(entry=entry["id"],expectedPath=entry["path"])
        # An unindexed preview reports how far the reader has looked ahead;
        # follow the real Next criterion instead of treating it as a total.
        chunks = []
        for pos in range(256):
            hit = call("preview", pos=pos, **req)
            assert hit["pos"] == pos and hit["loc"] and hit["text"].strip(), (ext,pos)
            assert hit['countExact'] == (indexed or hit['count']==pos+1), (ext,pos,'precision')
            chunks.append(hit["text"])
            if hit["count"] == pos+1:
                break
        else:
            raise AssertionError((ext, "reader failed to reach end of fixture"))
        counts[ext] = len(chunks)
        assert len(chunks) > 1 and first in chunks[0] and last in chunks[-1], (ext,"anchor")
        text = "\n".join(chunks)
        if kind == "excel":
            assert all("第"+str(i)+"条" in text for i in range(1,1001)), ext
        if kind == "word":
            assert all("风险评估第"+str(i)+"项" in text for i in range(1,201)), ext
        assert call("preview", pos=0, entry=entry["id"], expectedPath="changed", reject=True)
        for n in range(rounds):
            term = (first,last)[n%2]
            result = search(call, "keyword", term, ext=ext, persistent=indexed)
            assert not result.get("errors") and len(result["items"]) == 1, (ext,n,"keyword")
            hit = result["items"][0]
            assert hit["name"] == entry["name"] and (hit["id"] > 0) == indexed, (ext,n,"source")
            assert term in hit["text"] and hit["loc"], (ext,n,"anchor")
            if indexed:
                current = call("chunk", doc=hit["id"], pos=hit["pos"],expectedPath=entry["path"])
                assert term in current["text"] and current["loc"], (ext,n,"chunk")
            else:
                current = call("preview", pos=hit["pos"], **req)
                assert term in current["text"], (ext,n,"preview")
    print("PASS", "indexed" if indexed else "unindexed", counts, "keyword probes",rounds*len(cases), flush=True)
    return counts


def exercise_ui(browser, call, cases, quick, indexed):
    errors = []
    previews = []
    ui = "quick" if quick else "index"
    page = browser.new_page(viewport=dict(width=720 if quick else 1260,height=570 if quick else 840),
                            reduced_motion="reduce",locale="zh-CN")
    def host(msg):
        op = msg.pop("op")
        request_id = msg.pop("id",None)
        try:
            if op == "shortcutInfo":
                result = dict(hotkey="DoubleCtrl", registered=True, follow=True,error="")
            elif op in ("ready","fit","hide","forgetResume","hotkey","clearRecentFolders"):
                result = True
            elif op == "appIcons":
                result = [None]*len(msg["items"])
            else:
                assert op not in {"open","webSearch","copy","fileAction"},op
                result = call(op,_popup=quick,**msg)
                if op == "preview":
                    previews.append((msg["entry"],result["pos"]))
            return dict(id=request_id,result=result)
        except Exception as exc:
            errors.append((op,str(exc)))
            return dict(id=request_id,error=str(exc))
    page.on("pageerror",lambda err:errors.append(str(err)))
    page.expose_function("host",host)
    page.add_init_script("""window.chrome=window.chrome||{};
          chrome.webview={addEventListener:(_,f)=>window.receive=f,
          postMessage:async msg=>window.receive({data:await window.host(msg)})};""")
    page.goto((find_project().resolve()/"ui"/(ui+".html")).as_uri())
    page.set_default_timeout(5000)
    if quick:
        page.evaluate("receive({data:{event:'show',mode:'quick',sites:webDefaults}})")
        wait_for(page,"active&&!pending")
    else:
        wait_for(page,"!!state&&!!state.roots?.length")
    for ext, (_,kind,first,_) in cases.items():
        page.fill("#query","."+ext)
        if quick:
            wait_for(page,f"!pending&&rows.length===1&&rows[0].ext==='{ext}'")
            page.click("#inspectBtn")
            wait_for(page,"!!detail&&readAt===0&&readTotal>1")
        else:
            wait_for(page,f"!busy&&!delay&&items.length===1&&chosen?.ext==='{ext}'")
            page.click("#readText")
            wait_for(page,"chosen?.loaded&&chosen.pos===0")
        counter = "#readCount" if quick else "#pageNum"
        value = page.inner_text(counter)
        assert (value.startswith("1 / ") if indexed else value == "第 1 段"), (ui, ext, value)
        selector = "#reader" if quick else "#excerpt"
        assert page.is_visible(selector) and first in page.inner_text(selector), (ui,ext,errors)
        if kind == "excel":
            assert page.locator(selector+" tr").count()>1, (ui,ext,"missing table")
        page.click("#readerNext" if quick else "#next")
        wait_for(page,"readAt===1&&readTotal>1" if quick else "chosen.pos===1")
        assert page.inner_text(selector).strip() and previews[-1][1]==1, (ui,ext,"next",errors)
        value = page.inner_text(counter)
        assert (value.startswith("2 / ") if indexed else value == "第 2 段"), (ui,ext,value)
        page.click("#readerPrev" if quick else "#prev")
        wait_for(page,"readAt===0&&readTotal>1" if quick else "chosen.pos===0")
        assert first in page.inner_text(selector), (ui,ext,"previous",errors)
        if quick:
            page.click("#returnToList")
            wait_for(page,"!detail")
        assert not errors,errors
    assert [p for _,p in previews] == [0,1,0]*len(cases), (ui,"preview requests")
    page.close()
    print("PASS",ui,"indexed" if indexed else "unindexed",len(cases),"preview / next / previous", flush=True)


def run(fixtures, root, args):
    cases = dict(CASES)
    source = root/"测试资料"
    source.mkdir()
    for ext, (stem,*_) in CASES.items():
        src = fixtures/(stem+"."+ext)
        assert src.is_file() and not src.is_symlink(), ("Missing known QA sample",src.name)
        (source/src.name).write_bytes(src.read_bytes())
    aliases = VARIANTS.copy() if args.variants else {}
    if args.templates:
        aliases.update({"wpt":"doc","ett":"xls","dpt":"ppt"})
    if aliases:
        for ext, base in aliases.items():
            stem, *anchors = CASES[base]
            (source/(stem+"."+ext)).write_bytes((source/(stem+"."+base)).read_bytes())
            cases[ext] = (stem,*anchors)
    before = snapshot(source)
    data = root/"索引"
    with adapter(data) as call, chromium() as browser:
        call("add",path=str(source))
        for indexed in (False,True):
            if indexed:
                call("semantic",path=str(source),enabled=False,full=True)
            wait(call,lambda s:s["files"]==len(cases) and s["indexed"]==len(cases)*int(indexed))
            counts = check_all(call,cases,indexed,args.rounds)
            if not indexed:
                unindexed_counts = counts
            else:
                assert counts == unindexed_counts
            for quick in (True,False):
                exercise_ui(browser,call,cases,quick,indexed)
            status = call("status")
            assert status["indexed"]==len(cases)*int(indexed) and not status["loaded"]
            assert not status["issues"] and snapshot(source)==before
    with adapter(data) as call:
        wait(call,lambda s:s["indexed"]==len(cases))
        assert check_all(call,cases,True,2)==counts
        assert snapshot(source)==before
    print("PASS restart, unchanged files and saved index", flush=True)


if __name__ == "__main__":
    parser = ArgumentParser()
    parser.add_argument("--rounds",type=int,default=2,help="keyword searches per document in each state")
    parser.add_argument("--variants",action="store_true",help="Also test .dot/.xlt/.pot/.pps and WPS aliases on these binary files")
    parser.add_argument("--templates",action="store_true",help="Also test WPT/ETT/DPT on binary fixtures")
    args = parser.parse_args()
    if args.rounds<2:
        parser.error("At least two rounds are needed to test both anchors.")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        if os.getenv("PERCH_LEGACY_FIXTURES"):
            fixtures = Path(os.environ["PERCH_LEGACY_FIXTURES"])
        else:
            fixtures = root/"fixtures"
            generate(fixtures)
        run(fixtures,root,args)
