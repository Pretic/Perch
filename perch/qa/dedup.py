"""Linux CLI regression tests for shared storage using fresh synthetic catalogs."""
from contextlib import closing, contextmanager
from pathlib import Path
import json
import os
import sqlite3
import subprocess
import tempfile
import time

EXE = Path(os.getenv("PERCH_NEW", Path(__file__).resolve().parents[2] / "target/release/Perch")).resolve()
OLD = os.getenv("PERCH_OLD")
A = "合同验收范围由本项目评审组共同确定，形成书面记录。" * 11
B = "整改闭环清单由责任部门记录，项目负责人签字确认。" * 10
C = "变更后独立归档，不继续沿用模板中的签字流程。" * 12

@contextmanager
def run(catalog, exe=EXE):
    with subprocess.Popen([exe, catalog], stdin=-1, stdout=-1, text=True, encoding="utf-8") as proc:
        def call(op, **args):
            proc.stdin.write(json.dumps(dict(op=op, **args)) + "\n")
            proc.stdin.flush()
            r = json.loads(proc.stdout.readline())
            assert 'result' in r, (op,r)
            return r['result']
        try:
            yield call
        finally:
            proc.stdin.close()
            assert proc.wait(timeout=30) == 0


def wait(call, files, indexed):
    deadline = time.monotonic() + 40
    while True:
        s = call('status')
        if s['files']==files and s['indexed']==indexed and s['phase']=='就绪':
            return
        assert not s['error'] and time.monotonic() < deadline, s
        time.sleep(.08)


def inspect(db, counts, rows):
    with closing(sqlite3.connect(db)) as conn:
        assert conn.execute('PRAGMA user_version').fetchone() in ((24,), (25,))
        assert not conn.execute('PRAGMA foreign_key_check').fetchall()
        data=conn.execute('SELECT h,uses FROM shared_body ORDER BY uses').fetchall()
        assert [n for _,n in data] == sorted(counts), ([n for _,n in data],counts)
        assert conn.execute('SELECT count(*) FROM c WHERE body IS NULL').fetchone()[0]==sum(counts)
        assert conn.execute('SELECT count(*) FROM readable WHERE body IS NOT NULL').fetchone()[0]==rows
        for h,n in data:
            assert conn.execute('SELECT count(*) FROM c WHERE h=? AND body IS NULL',[h]).fetchone()[0]==n
        return conn.execute('SELECT d.path,d.id,c.id,c.pos,c.h,c.loc,b.h FROM docs d JOIN c ON d.id=c.d LEFT JOIN brief b ON b.id=c.id ORDER BY d.path,c.pos').fetchall()


def results(call, term, expected):
    for kw in ({}, {'_popup':True}, {'persistent':True}):
        r=call('search',q=term,mode='keyword',**kw)
        end=time.monotonic()+10
        while r.get('scan') and not r['finished']:
            assert time.monotonic()<end, r
            time.sleep(.01)
            r=call('scanResults',scan=r['scan'],_popup=kw.get('_popup',False))
        # Include folded hits but require that every backing path still works.
        found=[]
        for row in r['items']:
            found.append(row['name'])
            assert row.get('copyCount',0)==len(row.get('copies',[]))
            for cp in row.get('copies',[]):
                found.append(cp['name'])
                assert call('chunk',doc=cp['id'],pos=row['pos'])['text']==expected[cp['name']]==row['text']
        assert not r.get('errors') and sorted(found)==sorted(expected), (term,r)
        for x in r['items']:
            assert x['text']==expected[x['name']]
            assert call('chunk',doc=x['id'],pos=x['pos'])['text']==expected[x['name']]
    by_name=call('search',q='*.txt',mode='file')['items']
    for x in by_name:
        if x['name'] in expected:
            assert call('preview',entry=x['id'],pos=0)['text']==expected[x['name']]


def build(call, folder, n):
    call('add',path=str(folder))
    wait(call,n,0)
    call('semantic',path=str(folder),enabled=False,full=True)
    wait(call,n,n)


def fresh(path):
    folder=path/'fresh'
    folder.mkdir()
    catalog=path/'new-db'
    db=catalog/'catalog.sqlite3'
    files={'甲.txt':A, '乙.txt':A, '丙.txt':A}
    for name,body in files.items():
        (folder/name).write_text(body,encoding='utf-8')
    with run(catalog) as call:
        build(call,folder,3)
        first=inspect(db,[3],3)
        results(call,'合同验收',files)
    with run(catalog) as call:
        wait(call,3,3)
        assert inspect(db,[3],3)==first
        results(call,'合同验收',files)
        (folder/'甲.txt').unlink()
        del files['甲.txt']
        call('scan')
        wait(call,2,2)
        inspect(db,[2],2)
        results(call,'合同验收',files)
        (folder/'乙.txt').write_text(C,encoding='utf-8')
        call('scan')
        end=time.monotonic()+15
        while True:
            with closing(sqlite3.connect(db)) as conn:
                if conn.execute('SELECT uses FROM shared_body').fetchone()==(1,):
                    break
            assert time.monotonic()<end
            time.sleep(.08)
        inspect(db,[1],2)
        results(call,'合同验收',{'丙.txt':A})
        results(call,'变更后',{'乙.txt':C})
        (folder/'丙.txt').unlink()
        call('scan')
        wait(call,1,1)
        inspect(db,[],1)
        results(call,'合同验收',{})
        results(call,'变更后',{'乙.txt':C})
    print('PASS new database, restart, 3→2→1→0 references, replacement, FTS and both preview APIs')


if __name__=='__main__':
    with tempfile.TemporaryDirectory() as folder:
        fresh(Path(folder))
