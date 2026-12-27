"""Chromium/Playwright integration checks for both windows; shell actions are mocks."""
from pathlib import Path
import sys
from main_ui import chromium,wait_for
from main_protocol import BRIDGE,transfer
root=Path(__file__).resolve().parents[1]/'ui'
out=Path(sys.argv[1]) if len(sys.argv)>1 else None
if out:out.mkdir(exist_ok=True,parents=True)
mock=r"""
const mk=(id,name,ext='docx',folder=false)=>({id,name:name+(folder?'':'.'+ext),kind:folder?'folder':'file',path:'D:\\项目资料\\年度计划\\'+name+(folder?'':'.'+ext),ext:folder?'':ext,mt:1765123456000000000});
const docs=[mk(3,'项目评审会议纪要'),mk(4,'项目评审资料','',true),mk(5,'项目评审意见汇总','xlsx'),mk(6,'项目评审报告','pdf'),...Array.from({length:9},(_,i)=>mk(10+i,'项目归档材料 '+(i+1)))];
const song=mk(22,'夏日 · 现场录音','mp3');
const sum={name:'56',toolId:'value',iconKey:'calculator',id:-1,path:'25+31 · 按 Enter 复制结果',ext:'tool',kind:'app',category:'计算器'};
window.req=[];window.recents=docs.slice(0,3).map((x,i)=>({...x,lastOpen:Date.now()*1000000,opens:i+1}));
window.chrome=window.chrome||{};
chrome.webview={addEventListener:(_,f)=>window.receive=f,postMessage:msg=>{
 req.push(msg);let result=true;
 if(msg.op==='search'){
  const items=msg.ext?[song]:msg.recentOnly?recents:msg.q==='25+31'?[sum]:msg.q==='两项'?docs.slice(0,2):msg.q==='一项'?docs.slice(0,1):msg.q==='空'?[]:docs;
  result={items,recentOnly:!!msg.recentOnly,total:items.length,ms:3};
 }
 if(msg.op==='forgetUsage')window.recents=recents.filter(x=>x.id!==msg.doc);
 if(msg.op==='clearUsage')window.recents=[];
 if(msg.op==='pickFolder')result='E:\\存档';
 if(msg.op==='preview')result={text:msg.pos?'第二页原文':'项目评审会议纪要\n本次评审重点确认验收范围与项目进度。参会人员对技术方案、交付节点及资料清单进行了逐项核对。\n一、评审结论\n同意按计划开展下一阶段工作，完善附件清单并提交归档。',loc:'正文 · 第 1–4 段',count:2};
 if(msg.op==='fileAction'){
  if(msg.action==='browse')result={items:[mk(5,'子目录','',true),mk(7,'评审明细','xlsx')],total:2};
  if(['paste','trash','move'].includes(msg.action))result={ticket:'test',title:msg.action==='trash'?'移到回收站？':'确认操作',detail:'请核对项目路径\n'+msg.expectedPath,confirmLabel:'确认'};
  if(['commit','copy'].includes(msg.action))result={message:'合成数据 · 模拟操作'};
 }
 queueMicrotask(()=>receive({data:{id:msg.id,result}}))
}};
"""
errors=[]
with chromium() as b:
 p=b.new_page(viewport={'width':680,'height':400},locale='zh-CN')
 p.on('pageerror',lambda e:errors.append(str(e)));p.set_default_timeout(2000)
 p.add_init_script(mock);p.goto((root/'quick.html').as_uri())
 ev=p.evaluate;k=p.keyboard.press
 def event(event='show',**kw):ev('data=>receive({data})',{'event':event,'mode':'quick','hotkey':'DoubleCtrl',**kw})
 def wait(s='!pending'):wait_for(p,s,seconds=2)
 def fill(v):
  p.fill('#query',v);wait()
 def called(op,act=''):
  return ev("a=>req.filter(x=>x.op===a[0]&&(!a[1]||x.action===a[1]))",[op,act])
 def count():return p.locator('#list .item:visible').count()
 def snap(title,w=680):
  h=called('fit')[-1]['height']
  p.set_viewport_size(dict(width=w,height=h));p.wait_for_timeout(180)
  if out:p.screenshot(path=out/(title+'.png'))
  over=ev("""[...document.querySelectorAll('header,footer,#list,.item,.side,.action,.tools,#empty,.topline,#options,body')].filter(el=>el.clientWidth&&el.scrollWidth>el.clientWidth+1).map(el=>el.id||el.className)""")
  assert not over,(title,over)
 event(theme='neon');wait('recentOnly&&rows.length===3');snap('home')
 ev("$('pSwitch').focus()");event('focusQuery',force=True)
 assert ev('document.activeElement===q')
 p.locator('#row0').hover();p.locator('#row0 .forget').click();wait('rows.length===2')
 p.click('#clearHistory');wait('rows.length===0&&!pending')
 assert called('clearUsage') and called('forgetUsage') and p.is_visible('#empty')
 event('recentChanged',showRecent=False,cleared=False);wait();assert '隐藏' in p.inner_text('#empty')
 event('pMode',enabled=True);wait();snap('blank')
 assert ev("direct&&!rows.length&&document.activeElement===q&&$('empty').hidden")
 fill('项目');snap('single');assert count()==1 and ev("chosen===0")
 k('Control+2');assert not called('open')
 k('Enter');assert len(called('open'))==1 and called('open')[0]['doc']==3
 event(pMode=True,theme='mint')
 ev("q.value='项目';edit();q.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true}))")
 wait('!pending&&chosen===1');assert count()==3 and p.locator('.item[aria-selected=true]').count()==1
 event(pMode=True,theme='mint');fill('项目')
 for i,n in enumerate([3,5,5,7,7,9,9,9,9]):
  k('ArrowDown');assert min(count(),9)==n and ev('chosen')==i+1,(n,count(),ev('chosen'))
  if i in (0,1,5):snap('expand'+str(n))
 for i in range(9):k('ArrowUp')
 assert count()==1 and ev("chosen===0&&document.activeElement===q&&!nav")
 fill('一项');k('ArrowDown');assert count()==1 and called('fit')[-1]['height']==166
 fill('两项');k('ArrowDown');assert count()==2 and called('fit')[-1]['height']==218
 fill('空');assert count()==0 and p.is_visible('#empty')
 fill('项目');k('ArrowRight');wait('detail&&readTotal===2');snap('preview')
 k('PageDown');wait('readAt===1&&readTotal===2')
 assert '第二页' in p.inner_text('#reader')
 k('ArrowLeft');assert ev('!detail&&document.activeElement===q')
 k('ArrowDown');k('ArrowRight');wait('trail.length===1&&!pending');snap('children')
 k('ArrowRight');wait('trail.length===2&&!pending')
 k('ArrowLeft');wait('trail.length===1&&!pending')
 k('Escape');wait('!trail.length&&!pending');assert ev("chosen===1&&q.value==='项目'")
 n=len(called('hide'));k('Escape');assert len(called('hide'))==n+1
 event(theme='night');fill('项目');k('ArrowDown');k('Control+c');assert called('fileAction','copy')[-1]['doc']==4
 k('Control+v');wait('!!task');snap('confirm')
 n=len(called('open'));k('Control+1');k('ArrowDown');k('Control+Enter')
 assert len(called('open'))==n and ev('chosen===1')
 k('Enter');assert called('fileAction','cancel') and not called('fileAction','commit')
 k('Delete');wait('!!task');snap('trash')
 k('ArrowRight');k('Enter');wait('!working&&!pending');assert len(called('fileAction','commit'))==1
 assert ev('!rows.some(x=>x.id===4)');k('ArrowRight');wait('!!detail');p.locator('#options button',has_text='移动到').click()
 wait('!!task');assert called('fileAction','move')[-1]['destination']=='E:\\存档'
 k('Escape');assert ev('!task&&!!detail');n=len(called('hide'));k('Escape')
 assert len(called('hide'))==n+1
 event();fill('项目');k('Control+a');k('Control+c');k('Delete');wait('q.value===""&&!pending')
 assert len(called('fileAction','trash'))==1 and len(called('fileAction','copy'))==1
 fill('.mp3');assert called('search')[-1].get('ext')=='mp3' and not called('search')[-1]['q'] and p.is_visible('#typeHint')
 k('Space');wait("type.value==='mp3'&&!pending");assert called('search')[-1]['ext']=='mp3'
 fill('夏日');snap('type');assert called('search')[-1]['q']=='夏日'
 k('Control+f');k('Enter');wait();assert called('search')[-1]['ext']=='mp3' and called('search')[-1]['mode']=='keyword'
 k('Control+k');wait();fill('');k('Backspace');wait();assert ev("type.value===''")
 fill('.MP3');k('Tab');wait();assert ev("type.value==='mp3'")
 p.click('#typeTag');wait();fill('.mp3');k('Shift+Space');wait()
 assert not ev('type.value') and not called('search')[-1].get('ext') and called('search')[-1].get('literalDots')
 fill('');fill('.mp3 夏日');assert ev("type.value==='mp3'&&q.value==='夏日'")
 p.click('#typeTag');wait();p.fill('#query','25+31');k('Enter');wait('req.some(x=>x.op==="copy"&&x.text==="56")')
 ev("notice('')");snap('sum')
 p.click('#tack');assert called('stayTop')[-1]['enabled']
 event('hidden');event(pMode=True);assert ev('!topmost&&!type.value&&!task&&!detail&&direct')
 n=len(called('hide'));ev("""q.dispatchEvent(new CompositionEvent('compositionstart'));q.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,isComposing:true}));q.dispatchEvent(new CompositionEvent('compositionend'))""")
 assert len(called('hide'))==n;wait()
 for t in ['mint','cloud','night','neon','auto']:
  event(theme=t,pMode=True);fill('项目');k('ArrowRight');wait('!!detail');snap('narrow-'+t,395);k('ArrowLeft')
 p.close()
 p=b.new_page(viewport=dict(width=1280,height=820),locale='zh-CN');p.on('pageerror',lambda e:errors.append(str(e)))
 p.add_init_script(BRIDGE.replace('queueMicrotask',"""if(msg.op==='search'&&msg.q==='25+31')result={items:[{toolId:'value',category:'计算器',iconKey:'calculator',ext:'tool',kind:'app',name:'56',path:'25+31',id:-6}],total:1};queueMicrotask"""))
 p.goto((root/'index.html').as_uri());ev=p.evaluate;k=p.keyboard.press
 wait_for(p,"!!state&&items.length>0")
 p.fill('#query','.mp3');k('Tab');wait_for(p,"typeFilter.value==='mp3'&&req.some(x=>x.op==='search'&&x.ext==='mp3')")
 p.fill('#query','夏日');wait_for(p,"req.some(x=>x.q==='夏日'&&x.ext==='mp3')")
 p.click('#typeTag');p.fill('#query','25+31');k('Enter')
 wait_for(p,"req.some(x=>x.op==='copy'&&x.text==='56')")
 transfer(p,'settings');p.click('#tryP');assert ev("req.some(x=>x.op==='quick'&&x.pMode)")
 assert ev("$('showRecent').checked&&!$('pMode').checked")
 if out:p.screenshot(path=out/'settings.png')
assert not errors,errors
print('PASS P mode growth, keys, nested folders, action safety, preview, history, focus, scope, calculator, settings and five themes.')

