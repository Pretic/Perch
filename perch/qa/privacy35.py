"""Local-only scope and lifecycle regression. Run with PERCH_EXE=<Linux qa-stdio>.
Only temporary synthetic files are added. No execution of files or web actions.
"""
from pathlib import Path
from tempfile import TemporaryDirectory
from contextlib import closing
import sqlite3
from desktop11_e2e import adapter,wait,search

def ready(c,n):
    return wait(c,lambda s:s["files"]==n and s["phase"]=="就绪")
def check(c):
    for mode in ("file","keyword","hybrid"):
        for q in ("未收录标记","不向外跟随"):
            r=search(c,mode,q,literalOnly=True)
            assert not r["items"] and not r.get("total"),(mode,q,r)
def integrity(db):
    with closing(sqlite3.connect((db/"catalog.sqlite3").as_uri()+"?mode=ro",uri=True)) as sql:
        assert sql.execute("pragma integrity_check").fetchall()==[("ok",)]
        assert not sql.execute("pragma foreign_key_check").fetchall()

def run():
    with TemporaryDirectory() as tmp:
        base=Path(tmp)
        db=base/"index"
        a,b,out=[base/p for p in ("手册","台账","非收录区域")]
        for p in (a,b,out):p.mkdir()
        outside=out/"不向外跟随.txt"
        outside.write_text("不向外跟随",encoding="utf-8")
        hidden=a/"不收录"
        hidden.mkdir()
        for i in range(128):
            (hidden/f"未收录标记{i}.txt").write_text(f"未收录标记{i}",encoding="utf-8")
            (a/f"不向外跟随{i}.txt").symlink_to(outside)
        (a/"不向外跟随").symlink_to(out,target_is_directory=True)
        for p in (a,b):
            for i in range(256):
                (p/f"{p.name}资料{i:04}.txt").write_text(f"统一测试文档 {p.name}条款第{i:04}项。",encoding="utf-8")
        with adapter(db) as c:
            st=ready(c,0)
            cfg={**st["settings"],"launcher":False,"excluded":"不收录"}
            c("settings",settings=cfg)
            for p in [a,b]:
                c("add",path=str(p))
                c("semantic",path=str(p),enabled=False,full=True)
            state=ready(c,512)
            assert state["indexed"]==512
            check(c)
            for p,other in [(a,b),(b,a)]:
                for mode in ("file","keyword","hybrid"):
                    for j in range(40):
                        q=other.name+("资料" if mode=="file" else "条款第")+str(j).zfill(4)
                        r=search(c,mode,q,root=str(p),literalOnly=True)
                        assert not r["items"] and not r.get("total"),(q,mode,r)
            r=search(c,"file","台账资料")
            assert r["total"]==256
            ids=[(x["id"],x["path"]) for x in r["items"]]
            for i,path in ids:
                c("preview",entry=i,expectedPath=path,pos=0)
                c("preview",entry=i,expectedPath=str(outside),pos=0,reject=True)
            c("settings",settings={**cfg,"bodyTypes":[]})
            ready(c,512)
            for q in ("手册条款","台账条款"):
                for mode in ("keyword","hybrid"):
                    assert "勾选" in c("search",mode=mode,q=q,literalOnly=True,reject=True)
            c("settings",settings=cfg)
            ready(c,512)
            assert search(c,"keyword","台账条款")["total"]==256
            c("remove",path=str(b))
            ready(c,256)
            for i,path in ids:
                c("preview",entry=i,expectedPath=path,pos=0,reject=True)
            assert not search(c,"keyword","台账条款")["total"]
            check(c)
        with adapter(db) as c:
            ready(c,256)
            check(c)
            assert not search(c,"keyword","台账条款")["total"]
            assert search(c,"keyword","手册条款")["total"]==256
        integrity(db)
        assert outside.read_text(encoding="utf-8")=="不向外跟随"
        assert len(list(b.glob("*.txt")))==256
        print("PASS scope, 240 cross-root queries, 128 excluded files, 129 links,",
              len(ids)*2,"mismatched or detached previews rejected, integrity, reopen")
if __name__=="__main__":
    assert __debug__
    run()
