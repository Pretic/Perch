"""Linux QA adapter, synthetic mixed foreground/worker workload and upgrade.
python -B qa/live36.py /path/Perch35 /path/Perch36 >live36.json
All profiles created in a temporary directory. No network, real user files or models.
"""
from contextlib import closing
from pathlib import Path
from random import Random
from tempfile import TemporaryDirectory
import hashlib
import json
import os
import sqlite3
import statistics
import sys
import time

from compare_core import launch, memory, wait_ready

clock = time.monotonic


def measure(x):
    ordered = sorted(x)
    return dict(n=len(x), p50=round(statistics.median(x), 3),
                p95=round(ordered[(len(x)*95-1)//100], 3), max=round(max(x), 3))


def proc(pid):
    raw = Path('/proc', str(pid))
    fields = (raw/'stat').read_text().rsplit(')', 1)[1].split()
    return [round((int(fields[11])+int(fields[12]))*1000/os.sysconf('SC_CLK_TCK')),
            len(list((raw/'fd').iterdir())), int(fields[17])]


def snapshot(db, n):
    with closing(sqlite3.connect(db/'catalog.sqlite3')) as c:
        assert c.execute('pragma integrity_check').fetchall() == [('ok',)]
        assert not c.execute('pragma foreign_key_check').fetchall()
        assert c.execute("select count(*) from docs where coalesce(err,'')=''").fetchone()[0] == n
        # Ignore temp root names. Include stable SQL ids, chunk locations and every decoded payload blob.
        sha = hashlib.sha256()
        for key, name, pos, loc, body in c.execute('select docs.id,docs.name,b.pos,b.loc,b.body from docs join readable b on docs.id=b.d order by docs.id,b.pos'):
            sha.update(json.dumps([key,name,pos,loc]).encode())
            sha.update(body if isinstance(body, bytes) else body.encode())
        return sha.hexdigest()


def verify(c, ids):
    for i in ids:
        for mode, key in [('file','N%06d'%i),('keyword','zxq%06dend'%i)]:
            r = c('search', mode=mode, q=key, literalOnly=True, persistent=True, limit=4)
            assert len(r['items']) == 1 and r['items'][0]['name'].endswith('N%06d.txt'%i), (mode,i,len(r['items']))


def run(binary, next_binary, root, n):
    base = root/'catalog'
    docs = root/'资料'
    for i in range(n):
        folder = docs/('归档%02d'%(i%24))
        folder.mkdir(parents=True,exist_ok=True)
        f = folder/('办公记录N%06d.txt'%i)
        f.write_text(('设备检修验收记录，工作计划和资料核对。共用模板。%06d。'%i)*49+
                     '每个文件有唯一的编号zxq%06dend。'%i, encoding='utf-8')
        os.utime(f,(1700000000+i,)*2)
    times = []
    loads = []
    wal = []
    probes = Random(917).sample(range(n), min(192,n))
    with launch(binary,base) as (pid,c):
        s = wait_ready(c, 0)
        c('settings', settings={**s['settings'],'launcher':False})
        start = clock()
        c('add',path=str(docs))
        wait_ready(c,n)
        name_time = clock()-start
        start = clock()
        c('semantic', path=str(docs), enabled=False, full=True)
        while True:
            for _ in range(8):
                i = probes[len(times)%len(probes)]
                t = clock()
                r = c('search',mode='file',q='N%06d'%i,limit=8)
                times.append((clock()-t)*1000)
                assert r['total']==1 and r['items'][0]['name'].endswith('N%06d.txt'%i)
            s = c('status')
            assert not s['error'] and not s['loaded'],s['error']
            loads.append(proc(pid))
            try:
                wal.append((base/'catalog.sqlite3-wal').stat().st_size)
            except FileNotFoundError:
                wal.append(0)
            if s['phase']=='就绪' and s['indexed']==n:
                break
            assert clock()-start < 210, (s['phase'],s['indexed'])
            time.sleep(.45)
        seconds = clock()-start
        verify(c,probes)
        peak = memory(pid)
    digest = snapshot(base,n)
    with launch(next_binary,base) as (pid,c):
        r = wait_ready(c,n,full=True)
        assert r['chunks']==s['chunks'] and not r['settings']['launcher']
        verify(c,probes)
        before = proc(pid)
        for i in range(1200):
            j = probes[(73*i)%len(probes)]
            rep = c('search',mode='file',q='N%06d'%j,limit=4)
            assert rep['total']==1 and rep['items'][0]['name'].endswith('N%06d.txt'%j)
        after = proc(pid)
        assert after[1] <= before[1]+4 and after[2] <= before[2]+2, (before,after)
        time.sleep(2)
        pause = proc(pid)
        time.sleep(3)
        idle = proc(pid)[0]-pause[0]
        mem = memory(pid)
    assert digest==snapshot(base,n)
    return dict(files=n, chunks=s['chunks'],names_seconds=round(name_time,3),
                full_seconds_with_bursts=round(seconds,3),live_lookup_ms=measure(times),
                max_observed_wal_bytes=max(wal),max_observed_fds=max(x[1] for x in loads),
                max_observed_threads=max(x[2] for x in loads),before_restart_kib=peak,
                checks_each_side=2*len(probes),same_content_and_ids=digest,
                repeated_searches=1200,fd_before_after=[before[1],after[1]],
                threads_before_after=[before[2], after[2]],idle_3s_cpu_ms=idle,after_restart_kib=mem)


if __name__ == '__main__':
    n = int(os.getenv('PERCH_LIVE_DOCS','8192'))
    paths = [Path(p).resolve(strict=True) for p in sys.argv[1:]]
    for tag, binary in zip(('upgrade','current'), paths, strict=True):
        with TemporaryDirectory() as tmp:
            print(json.dumps({tag:run(binary,paths[1],Path(tmp),n)}),flush=True)
