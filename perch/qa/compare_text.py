import subprocess, json, time,sys,statistics,os,shutil,tempfile
from pathlib import Path
from collections import defaultdict
base=Path(sys.argv[1]) if len(sys.argv)>1 else Path('temp/paired')
base=base.resolve()
docs=base/'docs'
exe=Path(sys.argv[2]) if len(sys.argv)>2 else Path(os.environ['PERCH_OLD'])
mode=sys.argv[3] if len(sys.argv)>3 else 'old'
if not docs.exists():
    docs.mkdir(parents=True)
    for i in range(600):
        x=docs/f'工作计划{i:03d}.txt'
        n=5 if i<400 else 240 if i<590 else 7000
        text='A-'+str(i)+'-th 施工计划评审人员及专家名单，各工程科室内部审阅，复核今年计划的进度。CDc0269.\n'
        x.write_text(((text*n) if i%3 else ''.join(f'第{j}组 '+text for j in range(n)))+f'学期末独特字{4560+i}XYZ126-9955+!!! AX9.\n')
database=base/mode
p=subprocess.Popen([exe,database],stdin=-1,stdout=-1,text=True)
def call(op,**kw):
    p.stdin.write(json.dumps(dict(op=op,**kw))+'\n');p.stdin.flush()
    r=json.loads(p.stdout.readline())
    if 'error' in r:raise RuntimeError(r)
    return r['result']
try:
    ts=time.monotonic()
    if not call('status')['roots']:
        call('add',path=str(docs));call('semantic',path=str(docs),full=True,enabled=False)
    while True:
        s=call('status')
        if s['indexed']==600 and s['phase']=='就绪':
            break
        if time.monotonic()-ts>120:raise TimeoutError(s)
        time.sleep(.075)
    print('indexed',mode,s['chunks'],round(time.monotonic()-ts,2))
    totals={}
    for q,kw in [
        ('专家',{}), ('CDD024612',{}),('955+!!! A',{}),('学期末',{}),('CDc0269',{}), ('9xyz126',{}),('unlikely',{}),('员',{}),
        ('施工计划评审人员及专家名单',dict(mode='hybrid')),('施工计划评审XZX',dict(mode='hybrid')),('工作计划',dict(mode='hybrid')), ('cdC0269',dict(mode='hybrid')),('专家',dict(mode='hybrid'))
    ]:
        ms=[]
        for i in range(23):
            t=time.perf_counter()
            r=call('search', q=q, mode=kw.get('mode','keyword'),limit=8)
            while r.get('scan') and not r['finished']:
                time.sleep(.0005);r=call('scanResults',scan=r['scan'],limit=8)
            if i>=2:ms.append(round((time.perf_counter()-t)*1000,4))
        total=r.get('total',len(r['items']))
        key=(kw.get('mode') or 'exact')+'-'+q
        matches=[(x['name'],x['pos'],x['text']) for x in r['items']]
        if r.get('scan'):
            for j in range(8,total,200):
                page=call('scanResults',scan=r['scan'],limit=200,offset=j)
                matches.extend((x['name'],x['pos'],x['text']) for x in page['items'])
        assert len(matches)==total
        totals[key]=matches
        print(mode,key,total,statistics.median(ms),sorted(ms)[19],flush=True)
    f=base/(mode+'.json')
    f.write_text(json.dumps(totals,ensure_ascii=False))
    if mode!='old':
        old=json.loads((base/'old.json').read_text())
        new=json.loads(f.read_text())
        for k,v in old.items():
            print(k,'exact output' if new[k]==v else 'permuted output' if sorted(new[k])==sorted(v) else 'DIFF')
finally:
    p.stdin.close()
    p.wait()
