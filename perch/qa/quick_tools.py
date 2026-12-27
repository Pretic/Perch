from pathlib import Path
import sys

from main_ui import chromium,wait_for
js=r"""
window.calls=[];window.plan={active:false};window.chrome=window.chrome||{};
window.chrome.webview={addEventListener:(_,fn)=>window.rcv=fn,postMessage:r=>{
  calls.push(r);let result=true,error='';
  if(r.op==='search'){
   let toolId=r.q==='截图'?'capture':r.q==='取消'?'cancel':'shutdown';
   let items=r.q?[{id:-1,kind:'app',toolId,iconKey:toolId,ext:'tool',name:r.q,minutes:22,category:'Perch 工具',path:'请确认倒计时',canReveal:false}]:[];
   result={items,launcher:false,total:items.length,ms:1};
  }
  if(r.op==='tool'){
    if(r.action==='status'&&window.fail)error='服务未响应';
    if(r.action==='shutdown')window.plan={active:true,dueMs:Date.now()+r.minutes*60000,remainingSeconds:r.minutes*60};
    if(r.action==='cancel')window.plan={active:false};
    result=window.plan;
  }
  const send=()=>rcv({data:{id:r.id,result,error}});
  if(window.defer&&r.action==='status')window.later=send;else queueMicrotask(send);
}};
"""
errors=[]
with chromium() as browser:
 p=browser.new_page(viewport={'width':670,'height':286},locale='zh-CN')
 p.set_default_timeout(2000);p.add_init_script(js)
 p.on('pageerror',lambda e:errors.append(str(e)))
 p.goto((Path(__file__).resolve().parents[1]/'ui/quick.html').as_uri())
 ev=p.evaluate;key=p.keyboard.press
 def show(theme='mint',mode='quick'):
  ev('([theme,mode])=>rcv({data:{event:"show",mode,theme,expanded:mode==="follow",findKey:"Ctrl+Shift+F",fileKey:"Ctrl+J",launcher:false,folders:[]}})',[theme,mode])
  wait_for(p,'!pending')
 def search(s):
  p.fill('#query',s)
  wait_for(p,'!pending')
 show();assert ev('document.activeElement===q')
 search('定时关机')
 ev("q.setSelectionRange(2,2);q.blur();rcv({data:{event:'focusQuery'}})")
 assert ev('document.activeElement===q&&q.selectionStart===2&&q.selectionEnd===2')
 assert ev("$('keyword').title.includes('Ctrl+Shift+F')")
 key('Control+Shift+f')
 assert ev("mode==='keyword'&&$('keyword').title.includes('Ctrl+J')")
 key('Control+j')
 wait_for(p,"mode==='file'&&!pending")
 assert ev('!calls.some(c=>c.op==="tool")')
 assert ev("$('reveal').disabled&&!list.querySelector('button')")
 key('Control+Enter')
 assert ev('!calls.some(c=>c.op==="tool")')
 key('Enter')
 wait_for(p,"$('clockBox').open")
 assert ev("$('minutes').value==='22'&&calls.at(-1).height>=286&&calls.filter(c=>c.op==='tool').at(-1).action==='status'")
 ev("rcv({data:{event:'focusQuery'}})")
 assert ev("document.activeElement===$('minutes')")
 key('Control+Shift+f')
 assert ev("mode==='file'")
 p.fill('#minutes','0');assert ev("$('confirmClock').disabled")
 p.click('[data-min="15"]');p.click('#confirmClock')
 assert ev("plan.active&&calls.some(c=>c.action==='shutdown'&&c.confirmed&&c.minutes===15)&&!$('clockBox').open")
 search('取消')
 p.click('.item')
 assert ev("$('clockBox').open&&$('timeEdit').hidden&&document.activeElement===$('leaveClock')")
 p.click('#confirmClock');assert ev("!plan.active")
 key('Enter');assert ev("$('noticeText').textContent.includes('当前没有')")
 search('截图')
 assert ev("!calls.some(c=>c.action==='capture')")
 key('Enter');assert ev("calls.filter(c=>c.action==='capture').length===1&&!calls.some(c=>c.op==='hide'||c.op==='open')")
 search('关机');ev("window.fail=true")
 key('Enter');assert ev("$('noticeText').textContent==='服务未响应'")
 ev("window.fail=false;window.defer=true")
 key('Enter');ev("rcv({data:{event:'hidden'}});window.defer=false")
 show();ev("later()");assert ev("!$('clockBox').open")
 for theme in ['mint','night','cloud','neon','auto']:
  show(theme);search('关机');key('Enter')
  wait_for(p,"$('clockBox').open")
  assert ev("$('clockBox').scrollHeight<=$('clockBox').clientHeight&&$('clockBox').scrollWidth<=$('clockBox').clientWidth")
  assert p.locator('#clockBox').is_visible()
  key('Escape');wait_for(p,"!$('clockBox').open")
  assert ev("active&&document.activeElement===q")
 key('Enter');ev("rcv({data:{event:'hidden'}})")
 assert ev("!$('clockBox').open")
 show(mode='follow');search('截图');assert ev('!rows.some(r=>r.toolId)')
 assert not errors,errors
 print('PASS quick tools, focus, shortcuts, modal/hidden state, timers, failure/capture, 5 theme requests and follow blocking')

