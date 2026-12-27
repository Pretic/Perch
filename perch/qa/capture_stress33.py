"""Measure the local WebView editor on deterministic screenshots, no real desktop reads.

Run once per build with --html path/to/capture.html. Compare the pixel digests
across builds. Timings are Chromium JavaScript + canvas operations, not native
capture or end-to-end frame times.
"""
import argparse
import json
import os
from pathlib import Path
from playwright.sync_api import sync_playwright

cli = argparse.ArgumentParser(description=__doc__)
cli.add_argument('--html',type=Path,default=Path(__file__).resolve().parents[1]/'ui'/'capture.html')
cli.add_argument('--runs',type=int,default=3)
args = cli.parse_args()
assert 1<=args.runs<=10
with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.getenv('PERCH_TEST_BROWSER'),args=['--disable-gpu'])
    page = browser.new_page(viewport=dict(width=1120,height=740))
    errors = []
    page.on('pageerror',lambda e: errors.append(str(e)))
    page.add_init_script(r"""window.chrome=window.chrome||{};
      window.chrome.webview={addEventListener:(_,f)=>window.send=f,
        postMessage:({id,op,y})=>{
          let result=op==='panelInit'?{ocr:true}:true;
          if(op==='frame'){
            const rows=Math.min(360-y,96);
            result={rows,data:btoa('\xff'.repeat(rows*580*4))};
          }
          if(op==='readImage')result={text:'sensitive text',engine:'windows'};
          queueMicrotask(()=>send({data:{id,result}}));
        }};""")
    page.goto(args.html.resolve().as_uri())
    page.evaluate("""() => {
      // Feed a raster directly to the editor to isolate its drawing cost.
      window.setup=()=>{
        allocate(image,2560,1440);
        const g=ctx.createLinearGradient(0,0,2560,1440);
        g.addColorStop(0,'#079768');g.addColorStop(1,'#ffe1a3');
        ctx.fillStyle=g;ctx.fillRect(0,0,2560,1440);
        draft.setAttribute('viewBox','0 0 2560 1440');
        plane.hidden=$('toolbar').hidden=false;$('waiting').hidden=true;
        ready=true;busy='';fit();refresh();
      };
      window.digest=()=>{
        // Read the whole image in bounded strips, outside measured intervals.
        let a=0x811c9dc5,b=0x9e3779b9;
        for(let y=0;y<image.height;y+=48){
          const d=new Uint32Array(ctx.getImageData(0,y,image.width,Math.min(48,image.height-y)).data.buffer);
          for(let j=0;j<d.length;j++){
            a=Math.imul(a^d[j],0x01000193);b=(Math.imul(b,33)+d[j])|0;
          }
        }
        return (a>>>0).toString(16)+'-'+(b>>>0).toString(16);
      };
      window.makeMark=(i)=>{
        const type=['arrow','ellipse','rect','mask','mosaic','step','pen'][i%7];
        const x=(i*163)%2460,y=(i*67)%1370;
        const u=i%2?x+84:Math.max(0,x-84),v=y+48;
        const m={type,x,y,u,v,line:[2,4,8][i%3],size:i%3,color:i%2?'#00abe7':'#fa5058'};
        if(type==='step'){m.radius=14;m.number=nextStep()}
        if(type==='pen')m.points=[x,y,x+30,y+8,u,v];
        return m;
      };
      window.bench=(n)=>{
        const time=(count,fn)=>{
          const list=[],t=performance.now();
          for(let i=0;i<count;i++){
            const s=performance.now();fn(i);list.push(performance.now()-s);
          }
          const ms=performance.now()-t;
          list.sort((a,b)=>a-b);
          return {ms:+ms.toFixed(2),p95:+list[Math.floor(count*.95)].toFixed(2)};
        };
        const baseline=digest();
        const draw=time(n,i=>commit(makeMark(i)));
        const annotated=digest(),peak=typeof undoBytes==='undefined'?0:undoBytes;
        const zooms=time(80,i=>resize(i%2?'fit':1));
        const undo=time(n,()=>historyMove(-1));
        if(historyPos!==0||digest()!==baseline)throw Error('Undo mismatch');
        const redo=time(n,()=>historyMove(1));
        if(historyPos!==n||digest()!==annotated)throw Error('Redo mismatch');
        return {baseline,annotated,peak,draw,zooms,undo,redo};
      };
      setup();
    }""")
    print('Chromium',browser.version,'2560x1440, 140 annotations + 80 zooms + 140 undo + 140 redo',flush=True)
    # Warm up the same code path in each build. Retain the original canvas,
    # matching the common case after the first undo.
    page.evaluate("()=>{bench(14);while(historyPos)historyMove(-1)}")
    for i in range(args.runs):
        run = page.evaluate("()=>bench(140)")
        print(json.dumps(run),flush=True)
        assert run['peak']<=8*1024*1024
        page.evaluate("()=>{while(historyPos)historyMove(-1)}")
    # Compare every undo state against its original pixels on a smaller canvas.
    # Force eviction, overwrite a redo branch, exercise both corners of a large
    # redaction, and reset to a fresh screenshot while caches are populated.
    result=page.evaluate("""async()=>{
      const check=(ok,msg)=>{if(!ok)throw Error(msg)};
      const bytes=()=>typeof undoBytes==='undefined'?0:undoBytes;
      const load=()=>loadShot({w:580,h:360});
      await load();
      const before=digest(),states=[before];
      let peak=0;
      for(let i=0;i<80;i++){
        const m=makeMark(i);
        m.x=i%2===0?3:570;m.y=i%3===0?7:355;
        m.u=i%2===0?248:310;m.v=i%3===0?168:185;
        if(m.type==='step'){m.u=i%2?580:0;m.v=i%3?360:0;m.number=120}
        if(m.type==='pen')m.points=[m.x,m.y,433,45,232,130,m.u,m.v];
        if(i===3)Object.assign(m,{type:'label',x:22,y:40,font:19,text:'保密'});
        if(i===9)Object.assign(m,{type:'mask',color:'#fa5058',x:0,y:0,u:580,v:360});
        if(i===12)Object.assign(m,{type:'label',x:30,y:34,font:15,text:'移动',replaces:3});
        commit(m);
        if(i===12)check(ctx.getImageData(35,39,1,1).data[0]===250,'label escaped redaction');
        states.push(digest());peak=Math.max(peak,bytes());
        check(bytes()<=8*1024*1024,'memory cap');
      }
      for(let i=79;i>=0;i--){
        historyMove(-1);check(digest()===states[i],'Undo '+i);
      }
      check(bytes()===0,'retained undo tiles');
      for(let i=1;i<=18;i++){
        historyMove(1);check(digest()===states[i],'Redo '+i);
      }
      commit({...makeMark(0),type:'mask',x:3,y:4,u:56,v:78});
      check(marks.length===19&&historyPos===19,'redo branch');
      await recognize();check(raw==='sensitive text','OCR fixture missing');
      commit({...makeMark(0),type:'mask',x:40,y:20,u:90,v:80});
      check(!raw&&!result.value&&recognizedAt<0,'stale OCR leak');
      historyMove(-1);historyMove(-1);
      check(digest()===states[18],'branch undo');
      await load();
      check(bytes()===0&&historyPos===0&&digest()===before,'new image');
      const reused={type:'rect',x:2,y:3,u:168,v:140,color:'#00abe7',line:4};
      for(let i=0;i<250;i++)commit(reused);
      check(historyPos===250&&bytes()<=8*1024*1024,'repeated marks');
      commit(reused);
      check(historyPos===250,'history limit');
      while(historyPos)historyMove(-1);
      check(bytes()===0&&digest()===before,'repeated mark undo');
      return {peak,checks:80,final:before};
    }""")
    print('PASS eviction, full replay, overlap, OCR invalidation and branch/reset',result)
    assert not errors,errors
    browser.close()
