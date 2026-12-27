import os
from PIL import Image
from pathlib import Path
from statistics import median
from math import ceil
import json,subprocess,sys
import hashlib
def quant(xs,q):return sorted(xs)[max(0,ceil(len(xs)*q)-1)]
def run(kernel,out,n):
    manifest=json.loads(Path(os.environ.get('SNAPTEST_FIXTURES', 'fixtures') + '/manifest.json').read_text())
    trials=[]
    for item in manifest:
        im=Image.open(item['path']).convert("RGBA")
        w,h=im.size
        scale=min(1.0,2304/w,1440/h)
        nx,ny=[int(c*scale+0.5) for c in (w,h)]
        if (nx,ny)!=im.size:
            im=im.resize((nx,ny),getattr(Image.Resampling,kernel))
        args=['./probe',str(nx),str(ny),str(n)]
        r=json.loads(subprocess.check_output(args,input=im.tobytes('raw','BGRA')))
        rects=[[int((u*c+d//2)//d) for u,c,d in zip(rect,(w,h,w,h),(nx,ny,nx,ny))] for rect in r['rects']]
        t=item.copy()
        t.update(us=r['us'],width=w,height=h,nx=nx,ny=ny,rects=rects)
        for target in t['targets']:
            x,y=target['anchor']
            valid=[a for a in rects if a[0]<=x<a[2] and a[1]<=y<a[3]]
            valid.sort(key=lambda r:(r[2]-r[0])*(r[3]-r[1]))
            err=lambda r:max(abs(a-b) for a,b in zip(r,target['rect']))
            closest=min(valid,key=err,default=None)
            e=err(closest) if closest else None
            target.update(err=e,best=closest,top=valid[0] if valid else None,ok=e is not None and e<=4,
                ok8=e is not None and e<=8,topok=bool(valid) and err(valid[0])<=4)
        trials.append(t)
    sha=hashlib.sha256(Path('../../../crates/capture/src/snap.rs').read_bytes()).hexdigest()
    Path(out+'.json').write_text(json.dumps(dict(trials=trials,kernel=kernel,source_sha=sha),indent=2))
    print(kernel,sha[:10])
    for scene in sorted(set(x['scene'] for x in trials)):
        group=[x for x in trials if x['scene']==scene]
        print(f"{scene:18s}",' '.join(str(t['zoom'])+':'+(','.join(str(x['err']) if x['err'] is not None else '-' for x in t['targets']) or 'N')+' ('+str(len(t['rects']))+')' for t in group))
    for zoom in (100,125,150,200,0):
        group=[t for t in trials if not zoom or t['zoom']==zoom]
        times=[x/1000 for t in group for x in t['us']]
        targets=[x for t in group for x in t['targets']]
        hits=[x["err"] for x in targets if x['ok']]
        print(zoom or 'all','targets',len(targets),'hit4',len(hits),'top4',sum(x['topok'] for x in targets),'hit8',sum(x['ok8'] for x in targets),'meanHitErr',round(sum(hits)/max(1,len(hits)),2),'ms median/p95',round(median(times),2),round(quant(times,.95),2))
if __name__=='__main__':
    run(sys.argv[1] if len(sys.argv)>1 else "BILINEAR",sys.argv[2] if len(sys.argv)>2 else "run",int(sys.argv[3]) if len(sys.argv)>3 else 7)

