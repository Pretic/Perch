"""Repeatable rendering stress for main (60) and quick (36) results with a simulated local bridge.
Run from the crate with python qa/stress33.py [other/ui]. Times are comparative, never a CI threshold.
"""
import json
from pathlib import Path
import sys
from main_protocol import BRIDGE
from main_ui import chromium, find_project

mock = r"""
const passthrough=chrome.webview.postMessage;
const canvas = document.createElement('canvas'); canvas.width=canvas.height=48;
const ink=canvas.getContext('2d');ink.fillStyle='#246';ink.fillRect(4,4,40,40);
const picture=canvas.toDataURL();
window.bench={batches:[],searches:0};
chrome.webview.postMessage=m=>{
 const answer=(result,delay=0)=>{
   const deliver=()=>receive({data:{id:m.id,result}});
   delay?setTimeout(deliver,delay):queueMicrotask(deliver);
 };
 if(m.op==='appIcons'){
   bench.batches.push(m.items.length);
   answer(m.items.map(()=>picture),8);
 }else if(m.op==='search'){
   bench.searches++;
   const apps=Array.from({length:m.limit},(_,i)=>{
     const n=(i+17*(Number(m.q.slice(2))||0))%1024+1;
     const name='演示工具'+n;
     return {name,path:'D:\\Apps\\'+name+'\\launcher.exe',id:-n,kind:'app',ext:'exe',
       launchId:'a'+String(n).padStart(32,'0'),iconKey:'calculator',category:'Windows 工具',canReveal:true};
   });
   answer({items:apps,total:1024,note:'',ms:2},m.q==='演示999'?160:0);
 }else passthrough(m);
};
"""
runner = r"""async ({main,count,start,burst})=>{
 const frame=()=>new Promise(requestAnimationFrame);
 const input=document.querySelector('#query');
 const spans=[],gaps=[];
 input.focus();
 let prev=await frame();
 for(let i=0;i<count;i++){
   const before=performance.now();
   if(!burst){
     input.value='演示'+(start+i);
     await search();
   }else{
     for(let j=0;j<burst;j++){
       const down=Math.floor((i*burst+j)/(main?59:35))%2===0;
       input.dispatchEvent(new KeyboardEvent('keydown',{key:down?'ArrowDown':'ArrowUp',bubbles:true,cancelable:true}));
     }
   }
   spans.push(performance.now()-before);
   const now=await frame();gaps.push(now-prev);prev=now;
 }
 const node=document.querySelector(main?'.hit[aria-pressed=true]':'.item[aria-selected=true]');
 const list=node.parentElement;
 if(burst){
  const b=node.getBoundingClientRect(),p=list.getBoundingClientRect();
  if(b.bottom>p.bottom+2||b.top<p.top-2)throw Error('selection outside scrollport');
  const n=main?59:35,end=count*burst%(2*n),expected=Math.min(end,2*n-end);
  if(+node.dataset.idx!==expected)throw Error('lost keypresses: '+node.dataset.idx+' expected '+expected);
 }
 const stats=a=>{a.sort((x,y)=>x-y);return [a.reduce((x,y)=>x+y,0)/count,a[Math.floor(count*.95)]].map(x=>+x.toFixed(2))};
 return {handler_ms_avg_p95:stats(spans),frame_ms_avg_p95:stats(gaps),frames_over_33_5:gaps.filter(t=>t>33.5).length};
}"""

def run(browser,ui,main):
    errors=[]
    page=browser.new_page(viewport=dict(width=1280 if main else 690,height=740))
    page.on('pageerror',lambda e:errors.append(e.stack))
    page.on('request',lambda r:errors.append(r.url) if r.url.startswith('http') else None)
    page.add_init_script((BRIDGE if main else BRIDGE.replace("if (msg.op === 'ready')", "if(false)"))+mock)
    file='index.html' if main else 'quick.html'
    page.goto((ui/file).as_uri())
    if not main:
        page.evaluate("receive({data:{event:'show',mode:'quick',folders:[],expanded:false,current:'',hotkey:'DoubleCtrl'}})")
        page.fill('#query','演示')
    row='.hit' if main else '.item'
    page.wait_for_function("s=>!!document.querySelector(s)",arg=row+' svg image')
    dev=page.context.new_cdp_session(page)
    dev.send('Performance.enable')
    def metric():
        return {x['name']:x['value'] for x in dev.send('Performance.getMetrics')['metrics']}
    def memory():
        page.wait_for_timeout(200)
        dev.send('HeapProfiler.collectGarbage')
        return dev.send('Memory.getDOMCounters')
    def stage(count,start,burst):
        before=metric()
        stats=page.evaluate(runner,dict(main=main,count=count,start=start,burst=burst))
        after=metric()
        for key in ('LayoutCount','RecalcStyleCount','LayoutDuration','RecalcStyleDuration','ScriptDuration'):
            stats[key]=round(after[key]-before[key],4)
        return stats
    stage(8,1,0)
    stage(12,0,4)
    result={'file':file,'pre':memory()}
    for idx in range(2):
        result['search'+str(idx)]=stage(48,50*idx+10,0)
        result['arrows'+str(idx)]=stage(80,0,4)
        result['post'+str(idx)]=memory()
    page.evaluate("""async()=>{const input=document.querySelector('#query');input.value='演示999';const late=search();
       input.value='演示1000';await search();await late}""")
    assert '演示工具617' in page.locator(row).first.text_content(),page.locator(row).first.text_content()
    assert page.locator(row).count()==(60 if main else 36)
    # A browser inspector can retain one selected node. Look for a whole
    # page retained by the native icon observer after clearing the surface.
    page.evaluate("s=>window.refs=[...document.querySelectorAll(s)].map(x=>new WeakRef(x))",row)
    page.evaluate("clearSelection()" if main else "resetTasks()")
    memory()
    result['detachedRows']=page.evaluate("refs.filter(r=>r.deref()&&!r.deref().isConnected).length")
    if ui==find_project().resolve()/'ui':
        assert result['detachedRows']<=1,result
    assert not errors,errors
    info=page.evaluate("bench")
    assert info['batches'] and max(info['batches'])<=12,info
    result['icons']=sum(info['batches'])
    result['searches']=info['searches']
    print(ui,file,json.dumps(result),flush=True)
    page.close()

if __name__=='__main__':
    with chromium() as browser:
        print('Chromium',browser.version,flush=True)
        for folder in sys.argv[1:] or [find_project()/'ui']:
            for main in (True,False):
                run(browser,Path(folder).resolve(),main)
