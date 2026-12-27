"""Linux qa-stdio integration with PERCH_TEST_BIN.
Only disposable synthetic data. Exercises the same types/size policy as the UI.
The fixtures are CFB and OOXML with WPS template extensions, not native WPS exports.
"""
from contextlib import closing
import hashlib
import os
from pathlib import Path
import sqlite3
import tempfile
import time
import desktop11_e2e as host
from limits15 import archive, MB, MARKER
from wps_smoke import fixtures, KINDS

TEMPLATES = {"wps": "wpt", "et": "ett", "dps": "dpt"}
FAMILY = {v: KINDS[k] for k, v in TEMPLATES.items()}
CAPS = {"word": 51, "excel": 52, "ppt": 53}


def run(root):
    source, docs, data = root/"fixtures", root/"docs", root/"profile"
    docs.mkdir()
    source.mkdir()
    cases = {}
    for name, value in fixtures(source).items():
        stem, suffix = name.split('.')
        ext = TEMPLATES[suffix]
        path = docs/f"{stem}模板.{ext.upper() if stem=='A' else ext}"
        path.write_bytes((source/name).read_bytes())
        cases[path.name] = (ext, value)

    def hashes():
        return {p.name: hashlib.sha256(p.read_bytes()).digest() for p in docs.iterdir()}

    def check(call, enabled, indexed):
        for ext, kind in FAMILY.items():
            result = host.search(call, "file", "." + ext.upper(), kind=kind)
            assert result["total"] == 2, (ext, result)
            for entry in result["items"]:
                suffix, term = cases[entry["name"]]
                assert entry["kind"] == kind and ext == suffix
                rows = host.search(call,"keyword",term,ext=ext,persistent=indexed)["items"]
                assert len(rows) == int(kind in enabled), (term, rows)
                if kind not in enabled:
                    continue
                assert rows[0]["name"] == entry["name"]
                preview = call("preview",entry=entry["id"],pos=0,expectedPath=entry["path"])
                assert term in preview["text"] and preview["loc"]
                if indexed:
                    hit = call("chunk",doc=rows[0]["id"],pos=rows[0]["pos"])
                    assert term in hit["text"] and hit["loc"]

    def query(sql):
        with closing(sqlite3.connect((data/"catalog.sqlite3").as_uri()+'?mode=ro',uri=True)) as db:
            return db.execute(sql).fetchall()

    initial=hashes()
    new=Path(os.environ["PERCH_TEST_BIN"]).resolve()
    host.exe=new
    with host.adapter(root/"empty") as call:
        call("add",path=str(docs))
        host.wait(call,lambda s: s["files"]==6)
        check(call, CAPS, False)
        print("PASS on-demand OOXML/CFB templates, uppercase, exact filters and preview")

    host.exe=new
    with host.adapter(data) as call:
        prefs=call("status")["settings"]
        call("settings",settings={**prefs, "bodyTypes":["word","ppt"],
            **{k+"MaxMb":v for k,v in CAPS.items()}})
        call("add",path=str(docs))
        call("semantic",path=str(docs),enabled=False,full=True)
        host.wait(call,lambda s: s["files"]==6 and s["indexed"]==4 and s["phase"]=="就绪")
        assert dict(query("select ext,kind from entries group by ext,kind"))==FAMILY
        check(call, {"word","ppt"}, True)
        entry=host.search(call,"file","A模板")["items"][0]
        call("open",entry=True,mode="file",doc=entry["id"],expectedPath=entry["path"],rankQuery="A模板")
        stored=query("select id,path,opens from entries order by id")
        assert sum(row[2] for row in stored)==1

    host.exe=new
    with host.adapter(data) as call:
        host.wait(call, lambda s: s["indexed"]==4, timeout=30)
        assert stored==query("select id,path,opens from entries order by id")
        assert dict(query("select ext,max_bytes from body_limits where ext in ('wpt','ett','dpt')"))=={
            e:CAPS[k]*MB for e,k in FAMILY.items()}
        check(call, {"word","ppt"}, True)
        print("PASS profile reopen, disabled Excel, caps, IDs and opens retained")
        call("settings",settings={**call("status")["settings"],"bodyTypes":list(CAPS)})
        host.wait(call, lambda s: s["indexed"]==6)
        check(call, CAPS, True)
        assert call("recheckOffice", path=str(docs))["queued"]==6
        host.wait(call, lambda s: not query("select d from office_cdata_refresh"))
    with host.adapter(data) as call:
        check(call, CAPS, True)
        assert query("pragma integrity_check")==[("ok",)] and stored==query("select id,path,opens from entries order by id")
        assert initial==hashes()
        print("PASS re-enable, Office refresh, restart, original files and DB integrity")

    large=root/"large"
    large.mkdir()
    for ext,kind in FAMILY.items():
        for over in (0,1):
            archive(large/f"样本{over}.{ext}",kind,CAPS[kind]*MB+over)
    with host.adapter(root/"size") as call:
        call("settings",settings={**call("status")["settings"],**{k+"MaxMb":v for k,v in CAPS.items()}})
        call("add",path=str(large))
        call("semantic",path=str(large),enabled=False,full=True)
        host.wait(call,lambda s: s["files"]==6 and s["indexed"]==3,timeout=30)
        assert len(host.search(call,"keyword",MARKER,persistent=True)["items"])==3
        for entry in host.search(call,"file","样本")["items"]:
            blocked=entry["name"].startswith("样本1")
            reply=call("preview",entry=entry["id"],pos=0,reject=blocked)
            if blocked:
                assert f"{CAPS[entry['kind']]} MB" in reply
            else:
                assert MARKER in reply["text"]
        print("PASS exact size caps and one-byte excess, all three families")

    bad=root/"bad"
    bad.mkdir()
    for n,(wrong,ext) in enumerate(zip(("et","dps","wps"),FAMILY)):
        for stem in ("A","B"):
            (bad/f"{stem}.{ext}").write_bytes((source/f"{stem}.{wrong}").read_bytes())
        (bad/f"C.{ext}").write_text("非文档误收",encoding='utf8')
    with host.adapter(root/"rejected") as call:
        call("add",path=str(bad))
        call("semantic",path=str(bad),enabled=False,full=True)
        start=time.monotonic()
        while call("issues",group="office")["total"]!=9:
            assert time.monotonic()-start<20
            time.sleep(.1)
        assert not host.search(call,"keyword","非文档误收",persistent=True)["items"]
        print("PASS mismatched CFB and ZIP families and plain text rejected, 9 office diagnostics")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as d:
        run(Path(d).resolve())
