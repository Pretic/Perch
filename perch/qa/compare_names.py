"""Linux CLI file-name benchmark. PERCH_OLD points to a baseline executable with the same test protocol."""
from pathlib import Path
import os,statistics,tempfile,subprocess,json,time,shutil,contextlib
old=Path(os.environ['PERCH_OLD'])
new=Path(os.environ.get('PERCH_NEW',Path(__file__).resolve().parents[2] / "target/release/Perch"))
@contextlib.contextmanager
def launch(exe,db):
    p=subprocess.Popen([exe,db],text=True,stdin=-1,stdout=-1)
    def call(op,**kw):
        p.stdin.write(json.dumps(dict(op=op,**kw))+'\n');p.stdin.flush()
        r=json.loads(p.stdout.readline())
        assert 'result' in r,r
        return r['result']
    try:
        yield call
    finally:
        p.stdin.close()
        p.wait(timeout=20)
with tempfile.TemporaryDirectory() as d:
    d=Path(d)
    root=d/'办公资料'
    docs=['隐患排查记录','工作计划','0230 ABC期中报告','签收登记','安全评价报告','地区项目抽检']
    for i in range(7898):
        folder=root/f'年度资料 {i%32:02d}'
        folder.mkdir(exist_ok=True,parents=True)
        f=folder/f'{docs[i%len(docs)]}_{i:05d}.txt'
        f.touch()
        os.utime(f,ns=(1788800000000000000+i,1788800000000000000+i))
    with launch(old,d/'before') as run:
        run('add',path=str(root))
        stop=time.monotonic()+60
        while time.monotonic()<stop:
            state=run('status')
            if state['files']==7898 and state['phase']=='就绪':
                break
            time.sleep(.1)
        assert state['files']==7898 and state['phase']=='就绪'
    shutil.copytree(d/'before',d/'after')
    all_queries=['隐','隐患','隐患排查','隐患排查记录','yh','yhpc','yhpcjl','yinhuan','yinhua','YINHUAN','y','ab','ABC','abc期中','签收','安全','0230','2026','计划 03','*.txt','报告 !期中','年度资料 报告','path:年度资料','不存在的词','']
    expected={}
    times={}
    with launch(old,d/'before') as a, launch(new,d/'after') as b:
        def search(call,q,**kw):
            r=call('search',mode='file',q=q,limit=36,_popup=True,**kw)
            r.pop('ms',None)
            return r
        for i in range(17):
            for j,q in enumerate(all_queries):
                for run in ([a,b] if (i+j)%2==0 else [b,a]):
                    t=time.perf_counter_ns()
                    r=search(run,q)
                    ms=(time.perf_counter_ns()-t)/1e6
                    if i>=2: times.setdefault((run,q),[]).append(ms)
                    assert r==expected.setdefault(q,r),(run,q)
        for q in all_queries:
            x=statistics.median(times[a,q]);y=statistics.median(times[b,q])
            print(q,expected[q]['total'],round(x,3),round(y,3),round(x/y,2))
        for q in all_queries:
            for kwargs in (dict(offset=36),dict(root=str(root)),dict(kind="text")):
                assert search(a,q,**kwargs)==search(b,q,**kwargs), (q,kwargs)
        def check_update(run):
            q='隐患'
            old=search(run,q)
            x=old['items'][-1]
            run('open',entry=True,doc=x['id'])
            assert search(run,q)['items'][0]['id']==x['id']
        check_update(a)
        check_update(b)
        f=root/'隐患排查新增.txt'
        f.touch()
        for run in [a,b]:
            stop=time.monotonic()+10
            while time.monotonic()<stop:
                r=search(run,'隐患')
                if r['total']==1318:break
                time.sleep(.1)
            assert r['total']==1318
    print('PASS')
