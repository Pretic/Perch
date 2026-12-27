from pathlib import Path
import time,sys, tempfile,statistics,json

from desktop11_e2e import adapter,wait,search
with tempfile.TemporaryDirectory() as rt:
    root=Path(rt); data=root/'db'; main=root/'材料';main.mkdir()
    for i in range(240):
        (main/('项目申报%03d.txt'%i)).write_text(''.join('项目技术评审议题，工作安排和预算审核，地址核对、验收复查、下阶段计划。研究任务编号 GD-2026-%03d-%04d。\n'%(i,n) for n in range(900)), encoding='utf8')
    with adapter(data) as c:
        print(c('installation')['version'])
        c('add',path=str(main));wait(c,lambda s:s['files']>=240,timeout=24)
        c('semantic',path=str(main),enabled=False,full=True);s=wait(c,lambda s:s['indexed']==240,timeout=72)
        print({k:s[k] for k in ['files','indexed','chunks','bytes','error','issues']})
        results={q:[] for q in ('蒸汽除尘','GD-2026-999','GD-2026-220-0515','6661686789')}
        for i in range(12):
            for q in results:
                start=time.perf_counter_ns()
                res=c('search',mode='keyword',q=q,persistent=True)
                dt=(time.perf_counter_ns()-start)/1000000
                if i==0:print(q,'n',len(res['items']),'scan',res.get('scan'),'done',res.get('finished'))
                expected=1 if q=='GD-2026-220-0515' else 0
                assert len(res['items'])==expected, (q,res['items'][:1])
                if i>0:results[q].append(dt)
        for q,r in results.items():print(q, 'p50',round(statistics.median(r),2),'ms','[min-max]',round(min(r),2),round(max(r),2))
    print('Closed database bytes', (data/'catalog.sqlite3').stat().st_size)
