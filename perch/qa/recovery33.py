"""Interrupt only the test child that we spawn with a disposable index.
Linux: python3 perch/qa/recovery33.py target/release/Perch
Build first with --features qa-stdio. No existing user catalog is opened.
"""
from contextlib import closing
from pathlib import Path
import json
import select
import sqlite3
import subprocess
import sys
import tempfile
import time
from compare_core import launch, make_corpus, wait_ready

if sys.platform != 'linux' or not __debug__:
    raise SystemExit('Run on Linux without -O')
binary = Path(sys.argv[1]).resolve(strict=True)
count = 5000
def matches(call, mode, q):
    deadline=time.monotonic()+30
    r=call('search',mode=mode,q=q,limit=36)
    while r.get('scan') and not r.get('finished'):
        assert time.monotonic()<deadline
        time.sleep(.005)
        r=call('scanResults',scan=r['scan'],limit=36)
    assert not r.get('errors')
    return r['total']

with tempfile.TemporaryDirectory(prefix='perch-restart-') as temp:
    base = Path(temp)
    docs, _ = make_corpus(base, 0, count)['keyword']
    db = base / 'index'
    catalog = db / 'catalog.sqlite3'
    with subprocess.Popen([binary,db],stdin=subprocess.PIPE,stdout=subprocess.PIPE) as child:
        def call(op, **kw):
            child.stdin.write((json.dumps(dict(op=op, **kw))+'\n').encode())
            child.stdin.flush()
            assert select.select([child.stdout], [], [], 30)[0], op
            result = json.loads(child.stdout.readline())
            assert 'result' in result,result
            return result['result']
        try:
            wait_ready(call,0)
            call('add',path=str(docs))
            wait_ready(call,count)
            call('semantic',path=str(docs),enabled=False,full=True)
            deadline = time.monotonic()+60
            with closing(sqlite3.connect(catalog.as_uri()+'?mode=ro',uri=True)) as c:
                while True:
                    done, = c.execute('select count(*) from docs').fetchone()
                    if done >= count//4:
                        break
                    assert time.monotonic()<deadline
                    time.sleep(.005)
                assert 0<done<count
                child.kill()
                child.wait(timeout=20)
                print('Interrupted with',done,'committed before stop, out of',count)
        finally:
            if child.poll() is None:
                child.kill()
    with launch(binary, db) as (_, call):
        wait_ready(call,count,full=True)
        n=matches(call,'keyword','技术评审')
        assert n==count//5,n
        print('PASS automatic resume',n,'keyword results')
    # Offline edits and moves, all in the test data directory.
    for i in range(1000):
        path=docs/f'合同_{i:05d}.txt'
        if i<250:
            path.unlink()
        elif i<500:
            path.rename(docs/f'改名_{i:05d}.txt')
        else:
            path.write_text('抽样复核 新版批次'+str(i),encoding='utf-8')
    with launch(binary,db) as (_,call):
        call('scan')
        wait_ready(call,count-250,full=True)
        for mode,q,n in [('file','改名',250),('keyword','抽样复核',500),('keyword','技术评审',850)]:
            actual=matches(call,mode,q)
            assert actual==n, (q,n,actual)
    with closing(sqlite3.connect(catalog.as_uri()+'?mode=ro',uri=True)) as c:
        assert c.execute('pragma integrity_check').fetchall()==[('ok',)]
        assert not c.execute('pragma foreign_key_check').fetchall()
        assert c.execute('select count(distinct path) from docs').fetchone()==(count-250,)
    print('PASS offline delete, rename and rewrite, SQLite integrity, references and unique paths')

