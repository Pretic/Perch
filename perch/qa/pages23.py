"""Linux qa-stdio, disposable synthetic database. No personal files or model.
python3 perch/qa/pages23.py /path/to/baseline /path/to/candidate
"""
from compare_core import launch, memory
from contextlib import closing
from pathlib import Path
import json
import os
import sqlite3
import statistics
import sys
import tempfile
import time


def fixture(db, exe, n):
    with launch(exe, db) as (_, ask):
        ask("pause", enabled=True)
    with closing(sqlite3.connect(db / "catalog.sqlite3")) as c:
        c.execute("INSERT INTO roots(path) VALUES('demo')")
        c.execute("WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<?) "
                  "INSERT INTO entries(id,root,name,path,ext,kind,mt,sz,pinyin,initials) "
                  "SELECT i,'demo','报告'||i||'.txt','demo/项目/报告'||i||'.txt','txt','text',i,123,'','' FROM ids", (n,))
        c.execute("INSERT INTO docs(id,root,path,name,ext,kind,mt,sz,n) "
                  "SELECT id,root,path,name,ext,kind,mt,sz,1 FROM entries")
        c.execute("INSERT INTO c(id,d,pos,loc,body) SELECT id,id,0,'第 1 段',"
                  " (CASE WHEN id=7 THEN '独有' ELSE '' END)||?||id FROM docs", 
                  ("年度报告的指标通过复核，数据仅用于测试。" * 16,))
        c.execute("INSERT INTO ft(rowid,terms) SELECT id,CASE WHEN id=7 THEN '独 有 独有 报 告 报告' "
                  "ELSE '报 告 报告' END FROM c")
        c.commit()


def scan(ask, query, **options):
    start = time.perf_counter()
    result = ask("search", mode="keyword", q=query, limit=1, **options)
    first = None
    while True:
        elapsed = (time.perf_counter() - start) * 1000
        if result["items"] and first is None:
            first = elapsed
        if result["finished"]:
            assert not result["errors"], result["note"]
            return result, first, elapsed
        assert elapsed < 90000
        time.sleep(.001)
        result = ask("scanResults", scan=result["scan"], limit=1)


def measure(db, exe, n):
    with launch(exe, db) as (pid, ask):
        ask("installation")
        unique, first, done = scan(ask, "独有")
        assert unique["total"] == 1 and unique["items"][0]["id"] == 7
        assert unique["planned"] == 0
        warm = []
        for i in range(6):
            res, _, elapsed = scan(ask, "独有" if i%2 else "空缺")
            assert res["total"] == i%2
            warm.append(elapsed)
        many, head, total = scan(ask, "报告")
        assert many["total"] == n
        rss = memory(pid)
        for offset in [0,55,64,120,191,n//2,n-3,n,n+5]:
            page = ask("scanResults",scan=many["scan"],offset=offset,limit=60)
            assert [v['id'] for v in page["items"]] == list(range(offset+1,min(n,offset+60)+1))
            assert all(v["text"].endswith(str(v['id'])) for v in page["items"])
        return dict(first_ms=first, ready_ms=done, warm_ms=statistics.median(warm),
                    broad_first_ms=head, broad_done_ms=total, rss_kib=rss["VmRSS"], peak_kib=rss["VmHWM"])


def invalidate(db, exe):
    with launch(exe, db) as (_, ask):
        assert scan(ask,"独有")[0]["planned"] == 0
        raw = db.parent / "临时校验.txt"
        raw.write_text("这里有独有短语",encoding="utf-8")
        with closing(sqlite3.connect(db / "catalog.sqlite3")) as c:
            c.execute("INSERT INTO entries(root,name,path,ext,kind,mt,sz,pinyin,initials) "
                      "VALUES('demo',?,?,'txt','text',?,?,'','')",
                      (raw.name,str(raw),raw.stat().st_mtime_ns,raw.stat().st_size))
            c.commit()
        limited = scan(ask,"独有",indexedOnly=True)[0]
        assert (limited["total"],limited["planned"]) == (1,0)
        assert scan(ask,"独有",ext="pdf")[0]["total"] == 0
        expanded = scan(ask,"独有")[0]
        assert (expanded["total"],expanded["planned"]) == (2,1), expanded
        prior = ask("search",mode="keyword",q="报告",limit=1)
        ask("cancelScan",scan=prior["scan"])
        assert scan(ask,"独有",indexedOnly=True)[0]["total"] == 1
        assert not ask("scanResults",scan=prior["scan"])["items"]


def main():
    old,new = [Path(p).resolve() for p in sys.argv[1:]]
    n = int(os.getenv('PERCH_PAGE_DOCS',30000))
    rounds = int(os.getenv('PERCH_PAGE_ROUNDS',5))
    assert n>=255
    with tempfile.TemporaryDirectory() as folder:
        db=Path(folder)/'Data'
        fixture(db, old, n)
        runs=[[],[]]
        for i in range(rounds):
            for j in (i%2,1-i%2):
                runs[j].append(measure(db, (old,new)[j], n))
        invalidate(db,new)
        medians=[{k:round(statistics.median(z[k] for z in a),3) for k in a[0]} for a in runs]
        print(json.dumps(dict(docs=n,rounds=rounds,medians=medians,samples=runs),ensure_ascii=False))


if __name__ == "__main__":
    main()
