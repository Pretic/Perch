"""One shared, disposable catalog, only synthetic metadata. Each timed first
query uses a new Linux adapter process. OS page cache is not cold-flushed.
PERCH_OLD=/path/to/baseline PERCH_NEW=/path/to/candidate PERCH_ROWS=1000000 python -B qa/names16.py
Allow 1.2 GiB scratch for a full VACUUM, even though the catalog itself is smaller.
"""
from names14 import adapter, OLD, NEW, STEMS, TYPES
from pathlib import Path
from contextlib import closing
import shutil,tempfile,sqlite3,time,statistics,os,json,hashlib
ROWS=int(os.getenv('PERCH_ROWS',1000000))
REPS=int(os.getenv('PERCH_REPS',3))
assert 16384<=ROWS<=4000000
queries=[('专家',{}),('zjps',{}),('A105310',{}),('XYZ4591',{}),('技术',{'ext':'docx'}),('专家 审',{})]
def make(base):
    root='D:/reports'
    with adapter(OLD,base) as c:
        c('pause',enabled=True)
        c('settings',settings={**c('status')['settings'],'launcher':False})
    def rows():
        for i in range(ROWS):
            title,py,ab=STEMS[i%len(STEMS)]
            ext,kind=TYPES[i%len(TYPES)]
            token=f'a{i:06}'
            name=f'{title}-{token.upper()}.{ext}'
            yield (root,root+f'/{i//250}/'+name,name,ext,kind,1765865000000000000+i,10,py+token,ab+token)
    with closing(sqlite3.connect(base/'catalog.sqlite3')) as db:
        db.execute('PRAGMA journal_mode=DELETE')
        db.execute('PRAGMA synchronous=OFF')
        db.execute('INSERT INTO roots(path) VALUES(?)',(root,))
        db.executemany('INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,?,?,?,?,?,?,?)',rows())
        db.commit()
        db.execute('VACUUM')
        db.execute('PRAGMA journal_mode=WAL')
def size(base):
    with closing(sqlite3.connect(base/'catalog.sqlite3')) as db:
        assert db.execute('SELECT count(*) FROM entries').fetchone()[0]==ROWS
        assert db.execute('PRAGMA quick_check').fetchone()==('ok',)
        print('database bytes', (base/'catalog.sqlite3').stat().st_size, 'objects',dict(db.execute("select name,sum(pgsize) from dbstat group by name having sum(pgsize)>100000")),flush=True)
def timed(exe,base):
    result=[]
    for q,args in queries:
        runs=[]
        for _ in range(REPS):
            with adapter(exe,base) as c:
                ver=c('installation')['version']
                start=time.perf_counter()
                x=c('search',q=q,mode='file',limit=36,**args)
                runs.append(round((time.perf_counter()-start)*1000,2))
                x.pop('ms',None)
                digest=hashlib.sha256(json.dumps(x,ensure_ascii=False,sort_keys=True).encode()).hexdigest()
        result.append(digest)
        print(ver,q,args,'N',x['total'],'median ms',statistics.median(runs),runs,flush=True)
    return result
def paired(base, other=None):
    # Interleave both readers on the same compact catalog. Compare every
    # sampled result, including tie order. The adapter starts a new process.
    for q,args in queries:
        runs = [[], []]
        expected = None
        for i in range(REPS):
            for side in (i % 2, 1-i % 2):
                with adapter((OLD,NEW)[side],other if side and other else base) as c:
                    c("installation")
                    start=time.perf_counter()
                    x=c("search",q=q,mode="file",limit=36,**args)
                    runs[side].append(round((time.perf_counter()-start)*1000,2))
                    x.pop("ms",None)
                    if expected is None:
                        expected=x
                    assert x==expected, (q,side,i)
        print(json.dumps(dict(q=q, filters=args, n=expected["total"], before=runs[0],after=runs[1],
               medians=[statistics.median(v) for v in runs]),ensure_ascii=False),flush=True)
def main():
    with tempfile.TemporaryDirectory() as tmp:
        base=Path(tmp)/'index'
        start=time.monotonic()
        print('rows',ROWS,flush=True)
        make(base)
        print('fixture time',time.monotonic()-start,flush=True)
        size(base)
        if os.getenv("PERCH_NATIVE_LAYOUT"):
            # Identical base, including ids, aliases and mtimes. Each side
            # optimizes its own copy before interleaving the timed queries.
            newer=Path(tmp)/'new'
            shutil.copytree(base,newer)
            for exe,path in [(OLD,base),(NEW,newer)]:
                with adapter(exe,path) as c:
                    start=time.monotonic()
                    c('compact')
                    print('explicit compact + rebuild',path.name,time.monotonic()-start,flush=True)
                size(path)
            paired(base,newer)
            print('PASS totals, first page, ranks, metadata, integrity',flush=True)
            return
        if not os.getenv("PERCH_SAME_LAYOUT"):
            expected=timed(OLD,base)
        with adapter(NEW,base) as c:
            start=time.monotonic()
            c('compact')
            print('explicit compact + rebuild',time.monotonic()-start,flush=True)
        size(base)
        if os.getenv("PERCH_SAME_LAYOUT"):
            # Compare readers against exactly the same compact catalog.
            paired(base)
        else:
            assert expected==timed(NEW,base)
        print('PASS totals, first page, ranks, metadata, integrity',flush=True)
if __name__=='__main__': main()
