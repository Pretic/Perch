"""Synthetic Linux test only. Exercise both live search windows. No GUI or personal files."""
from pathlib import Path
from tempfile import TemporaryDirectory
import json,sys,time,os,sqlite3
from contextlib import closing
from compare_core import launch,wait_ready
def burst(exe,count):
    with TemporaryDirectory() as d:
        root=Path(d);docs=root/'docs';docs.mkdir()
        for i in range(256):
            (docs/f'压力{i}.txt').write_text('同类资料 AB项目 2026年 年度计划 '+'校验批号zx%05dend'%i)
        with launch(exe, root/'profile') as (pid,call):
            wait_ready(call,0)
            call('add',path=str(docs));wait_ready(call,256)
            call('semantic',path=str(docs),enabled=False,full=True)
            wait_ready(call,256,full=True)
            proc=Path('/proc')/str(pid)
            def size(what):return len(list((proc/what).iterdir()))
            def workers():
                num=0
                for task in (proc/'task').iterdir():
                    try:num+=(task/'comm').read_text().strip()=='ReadOnlySearch'
                    except (ProcessLookupError,FileNotFoundError):pass
                return num
            before=size('fd')
            first={};last={};peak=0;start=time.monotonic()
            for i in range(count):
                popup=bool(i%2)
                row=call('search',mode='keyword',q=('AB项目','年度计划','2026年','zx00129end')[i%4],_popup=popup,typing=True,limit=6)
                first.setdefault(popup,row['scan'])
                if i%25==0:peak=max(peak,workers())
            for popup in (False,True):
                stale=call('scanResults',scan=first[popup],_popup=popup)
                assert stale['finished'] and stale['total']==0 and not stale['items']
                last[popup]=call('search',mode='keyword',q='zx%05dend'%(181+popup),_popup=popup,indexedOnly=True,limit=8)
            for popup in (True,False):
                r=last[popup]; until=time.monotonic()+15
                while not r['finished']:
                    assert time.monotonic()<until
                    time.sleep(.002)
                    r=call('scanResults',scan=r['scan'],_popup=popup,limit=8)
                assert r['total']==1 and r['items'][0]['name']=='压力%d.txt'%(181+popup),str(r)[:90]
            elapsed=time.monotonic()-start
            time.sleep(1.2)
            after=size('fd')
            print(json.dumps(dict(version=call('installation')['version'],queries=count,peak_observed_workers=peak,
                    elapsed_s=round(elapsed,3),idle_workers=workers(),fd_before=before,fd_after=after)),flush=True)
            assert workers()==0 and after<=before+6
            if '--bounded' in sys.argv:assert peak<=2
        with closing(sqlite3.connect(root/'profile/catalog.sqlite3')) as db:
            assert db.execute('pragma integrity_check').fetchall()==[('ok',)]
            assert not db.execute('pragma foreign_key_check').fetchall()
if __name__=='__main__':
    assert sys.platform=='linux' and __debug__
    burst(Path(sys.argv[1]).resolve(strict=True),int(os.getenv('PERCH_BURST','5000')))
