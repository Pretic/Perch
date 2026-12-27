"""Chromium mock with delayed search and open replies. No shell is invoked."""
from main_ui import chromium
from pathlib import Path
with chromium() as b:
 p=b.new_page(viewport=dict(width=620,height=390))
 errors=[]
 p.on('pageerror',lambda e:errors.append(str(e)))
 p.add_init_script(r"""
 window.log=[]; window.queue=[]; window.pendingReplies=[];
 window.chrome=window.chrome||{};
 window.chrome.webview={
  addEventListener:(_,fn)=>window.reply=fn,
  postMessage:r=>{
    const send=val=>reply({data:{id:r.id,result:val}});
    if(r.op==='search'){
      const result={items:r.q?[{name:r.q+'.exe',id:34,kind:'file',ext:'exe',canRunExe:true,path:'E:\\Portable\\'+r.q+'.exe'}]:[],total:r.q?1:0,recentOnly:!r.q,launcher:true};
      if(r.q)queue.push(()=>send(result));else queueMicrotask(()=>send(result));
    }else if(r.op==='open'){
      log.push(r);pendingReplies.push(()=>send(true))
    }else queueMicrotask(()=>send(r.op==='appIcons'?[]:true))
  }
 };""")
 p.goto((Path(__file__).resolve().parents[1]/'ui/quick.html').as_uri())
 print(p.evaluate(r"""async ()=>{
 const q = document.getElementById('query');
 const type=s=>{q.value=s;q.focus();q.dispatchEvent(new Event('input',{bubbles:true}))};
 const key=(key,props={})=>q.dispatchEvent(new KeyboardEvent('keydown',{key,bubbles:true,...props}));
 const tick=()=>new Promise(resolve=>queueMicrotask(()=>queueMicrotask(resolve)));
 const results=[0,0,0,0,0];
 for(let n=0;n<250;n++){
  log.length=0;queue.length=0;pendingReplies.length=0;
  const test=n%5;
  reply({data:{event:'show',mode:'quick',pMode:!!(n%2),folders:[]}});await tick();
  const name='tele'+n; type(name);key('Enter',{ctrlKey:test===1});
  if(test===2)type('replacement');
  if(test===3)key('Escape');
  if(test===4)key('Enter',{repeat:true});
  if(queue.length!==1)throw new Error('unexpected searches '+queue.length+' at '+n);
  queue.shift()();await tick();
  if(test===4){key('Enter');key('1',{ctrlKey:true});}
  await tick();
  const expected=test===2||test===3?0:1;
  if(log.length!==expected||document.querySelector('dialog[open]'))throw new Error('unexpected opens '+JSON.stringify(log)+' at '+n);
  if(expected && (log[0].expectedPath!=='E:\\Portable\\'+name+'.exe'||Boolean(log[0].runExe)!==(test!==1)||log[0].reveal!==(test===1)))throw new Error('wrong target '+n);
  for(const fn of pendingReplies.splice(0))fn();
  await tick();results[test]++;
 }
 return {fast:results[0],reveal:results[1],newText:results[2],escape:results[3],repeated:results[4]};
}"""))
 assert not errors, errors
