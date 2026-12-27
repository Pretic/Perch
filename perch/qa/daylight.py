"""Timed appearance and mixed launch results in the packaged WebViews. Pass optional capture directory."""
from pathlib import Path as P
import sys,ast
from main_ui import chromium,wait_for,audit
from main_protocol import transfer
from palette_views import SAMPLE
from theme_qa import measure
qa=P(__file__).resolve().parent
ui=qa.parent/'ui'
out=P(sys.argv[1]) if len(sys.argv)>1 else None
if out:out.mkdir(parents=True,exist_ok=True)
mock=next(ast.literal_eval(s.value) for s in ast.parse((qa/'quick_launcher.py').read_text(encoding='utf8')).body if isinstance(s,ast.Assign) and getattr(s.targets[0],'id','')=='MOCK')
hours=['dusk']*5+['dawn']*4+['day']*5+['breeze']*3+['sunset']*4+['dusk']*3
test= r"""
window.hour=7;Date.prototype.getHours=function(){return window.hour};
"""
main=SAMPLE.replace('let result=true;',r"""let result=true;
(window.calls??=[]).push(msg);
if(msg.op==='appearance')result={theme:msg.theme};
if(msg.op==='installation')result={installed:true,dataDir:'Demo'};
""").replace("if(msg.op==='search'){",r"""
if(msg.op==='search'&&msg.mode==='file'){
 const app=(name,key,n)=>({name,kind:key==='settings'?'setting':'app',category:key==='settings'?'Windows 设置':'系统工具',ext:'exe',iconKey:key,canReveal:key!=='settings',launchId:'app'+n,id:-n,opens:4,lastOpen:Math.round(Date.now()/1000)-11,path:key==='settings'?'ms-settings:display':'C:\\Windows\\System32\\'+key+'.exe'});
 const items=[app('命令提示符','cmd',1),app('Windows PowerShell','powershell',2),app('显示设置','settings',3),{name:'测试程序.exe',id:3,path:'D:\\开发测试\\测试程序.exe',kind:'other',canRunExe:true,ext:'exe'}];
 result={items,total:items.length,ms:6};
}else if(msg.op==='search'){
""")
errors=[];bad={}
def shot(p,k,check=True):
 p.mouse.move(0,0);p.wait_for_timeout(275)
 if out:p.screenshot(path=str(out/(k+'.png')),caret='hide')
 if check:measure(p,k,bad)
def phase(p,h):
 p.evaluate("h=>{hour=h;receive({data:{event:'appearance',theme:'auto'}})}",h)
 assert p.locator('html').get_attribute('data-cycle')==hours[h],h
 assert p.locator('html').get_attribute('data-theme')=='cloud'
with chromium() as b:
 p=b.new_page(viewport={'width':1280,'height':800},locale='zh-CN')
 p.set_default_timeout(3500)
 p.on('pageerror',lambda e:errors.append(str(e)))
 p.add_init_script(test+main)
 p.goto((ui/'index.html').as_uri())
 p.click('nav [data-page=settings]')
 p.check('#perchChoices input[value=auto]')
 wait_for(p,"calls.some(m=>m.op==='appearance'&&m.theme==='auto')")
 assert p.is_disabled('#save')
 for h in range(24):phase(p,h)
 for h in [5,9,14,17,21]:
  phase(p,h);p.evaluate("document.querySelector('#settings').scrollTop=0")
  assert p.is_visible('#timeBand')
  shot(p,hours[h]+'-settings')
  audit(p)
 for k in ['recent','frequent','rare','docs','apps','smart']:
  p.select_option('#ranking',k)
  assert p.inner_text('#rankHelp')
 p.select_option('#ranking','apps')
 p.locator('#launcher').uncheck(force=True)
 assert p.input_value('#ranking')=='smart'
 p.locator('#launcher').check(force=True)
 p.select_option('#ranking','docs');p.click('#save')
 wait_for(p,"sample.settings.ranking==='docs'&&sample.settings.launcher===true")
 p.click('[data-op=clearUsage]');p.click('#yes');wait_for(p,"calls.some(x=>x.op==='clearUsage')")
 p.click('nav [data-page=search]')
 p.evaluate("async()=>{sample.empty=false;await refresh()}")
 transfer(p,'file','cmd')
 p.wait_for_selector('.hit')
 p.click('#open');wait_for(p,"calls.some(x=>x.op==='open'&&x.launchId==='app1'&&x.expectedPath)")
 p.click('.hit[data-idx="2"]');assert not p.is_visible('#reveal')
 p.click('.hit[data-idx="3"]')
 matching="calls.filter(x=>x.op==='open'&&x.doc===3)"
 assert not p.evaluate(matching)
 p.click('#reveal')
 p.click('#open')
 p.dblclick('.hit[data-idx="3"]')
 wait_for(p,matching+".length===3")
 requests=p.evaluate(matching)
 assert [m['reveal'] for m in requests]==[True,False,False]
 assert [bool(m.get('runExe')) for m in requests]==[False,True,True]
 assert all(m['entry'] and m['expectedPath']==r'D:\开发测试\测试程序.exe' and 'confirmExe' not in m for m in requests)
 assert not p.locator('dialog[open]').count()
 p.click('.hit[data-idx="0"]')
 shot(p,'app')
 transfer(p,'keyword','技术评审');p.click('[data-mode=hybrid]')
 for h in [6,12,16,20,23]:
  phase(p,h);shot(p,hours[h]+'-results')
  audit(p)
 p.evaluate("receive({data:{event:'appearance',theme:'night'}})")
 assert not p.locator('html').get_attribute('data-cycle')
 p.close()
 q=b.new_page(viewport={'width':680,'height':398},locale='zh-CN')
 q.set_default_timeout(3500);q.on('pageerror',lambda e:errors.append(str(e)))
 q.add_init_script(test+mock)
 q.goto((ui/'quick.html').as_uri())
 q.evaluate("receive({data:{event:'show',theme:'auto',mode:'quick',folders:[],launcher:true,ranking:'smart'}})")
 wait_for(q,'rows.length===5&&!pending')
 for h in range(24):phase(q,h)
 for h in [6,11,15,17,23]:
  phase(q,h);shot(q,hours[h]+'-quick')
 assert q.evaluate("calls.filter(x=>x.op==='search').length===1")
 print('Errors',errors,'Contrast',bad)
 assert not errors and not bad
 print('PASS 24h × main/quick, ranking, clear history, launch intent, direct EXE and reveal, no duplicate search')
