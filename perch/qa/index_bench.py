"""Run from the source root. PERCH_OLD must be a Linux baseline with the same test protocol."""
import statistics, tempfile, sqlite3, time, random
from pathlib import Path
from dedup import run, OLD, EXE
assert OLD,'set PERCH_OLD to the previous Linux test binary'
def trial(exe,folder,db):
    with run(db,exe) as call:
        call('add',path=str(folder))
        start=time.monotonic()
        while True:
            s=call('status')
            if s['phase']=='就绪' and s['files']==600:break
            assert time.monotonic()-start<50,s
            time.sleep(.005)
        start=time.monotonic()
        call('semantic',path=str(folder),full=True,enabled=False)
        while True:
            s=call('status')
            if s['phase']=='就绪' and s['indexed']==600:break
            assert time.monotonic()-start<90,s
            time.sleep(.005)
        elapsed=time.monotonic()-start
        assert not s['issues']
        assert call('search',mode='hybrid',q='项目编号000599')['items']
    filename=db/'catalog.sqlite3'
    con=sqlite3.connect(filename)
    assert con.execute("pragma integrity_check").fetchone()[0]=='ok'
    n,nu=con.execute('SELECT count(*),count(distinct h) FROM c').fetchone()
    con.close()
    return round(elapsed,3),sum(f.stat().st_size for f in db.glob('catalog.sqlite3*')),n,nu
with tempfile.TemporaryDirectory() as tmp:
    root=Path(tmp).resolve()
    for dup in [False,True]:
        r=random.Random(53)
        def text():
            return ''.join(r.choice(['验收环节','技术评审','资料核对','现场记录','任务安排','设备台账','责任单位','人员管理','计划时间','设备种类','进度情况','文字说明','相关内容','结果分析','会议纪要','项目概况','检修计划','复核意见'])+str(r.randint(1,100))+'。' for _ in range(66))
        docs=root/('模板' if dup else '独立')
        docs.mkdir()
        template=['\n'.join(text() for _ in range(9)) for _ in range(30)]
        for i in range(600):
            body=template[i%30] if dup and i%4!=0 else '\n'.join(text() for _ in range(9))
            (docs/(str(i)+'.txt')).write_text(body+'\n项目编号%06d'%i,encoding='utf-8')
        logs=[[],[]]
        for rnd in range(3):
            for version in ([0,1] if rnd%2==0 else [1,0]):
                t=trial([OLD,EXE][version],docs,root/f'{dup}-{rnd}-{version}')
                logs[version].append(t)
                print(docs.name,rnd,version,t,flush=True)
        for vs in logs: print('median',docs.name,[statistics.median(a) for a in zip(*vs)],flush=True)
