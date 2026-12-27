"""Chromium tests. Optional first argument is a screenshot directory. Requires Playwright and Pillow."""
from pathlib import Path
import sys,os,json,io
from PIL import Image
root=Path(__file__).resolve().parent
base=root.parent
qa=base/'qa'
sys.path.insert(0,str(qa))
from main_ui import chromium,wait_for
from theme_qa import measure, SAMPLE, HIDE
data={'__file__':str(qa/'quick.py')}
exec((qa/'quick.py').read_text().split('with sync_playwright() as pw:')[0],data)
savedir=Path(sys.argv[1]) if len(sys.argv)>1 else None
if savedir:savedir.mkdir(exist_ok=True,parents=True)
BRIDGE=r"""
window.chrome=window.chrome||{};
window.logs=[];
window.chrome.webview={
 addEventListener:(_,fn)=>window.receive=fn,
 postMessage:m=>{
  logs.push(m);let result=true;
  if(m.op==='search'){
   let pool=m.mode==='keyword'?demo.body:demo.rows;
   if(m.q==='none')pool=[];
   if(m.kind==='folder')pool=pool.filter(z=>z.kind==='folder');
   result={items:pool,total:pool.length,ms:5}
  }
  queueMicrotask(()=>receive({data:{id:m.id,result}}))
 }
}
window.demo=VALUE;
""".replace('VALUE',json.dumps({k:data[k] for k in ['rows','body','folders']},ensure_ascii=False))
def run(b,t,allchecks=True):
 p=b.new_page(viewport=dict(width=680,height=456),locale='zh-CN',device_scale_factor=1)
 p.set_default_timeout(3000);errors=[];violations={}
 p.on('pageerror',lambda x:errors.append(str(x)));p.add_init_script(BRIDGE)
 p.goto((base/'ui/quick.html').as_uri())
 def emit(event,**kw):
  p.evaluate("data=>receive({data})",dict(event=event,**kw))
 def activate(mode='quick',expand=False,glass=False,**kw):
  emit('show',mode=mode,folders=data['folders'],ctrlG=True,current=r'D:\下载',hotkey='DoubleCtrl',expanded=expand,glass=glass,**kw)
  p.wait_for_selector('#row0')
  assert p.locator('html').get_attribute('data-theme')==t
 def snap(name,glass=False):
  p.wait_for_timeout(200)
  wait_for(p,"!document.getAnimations().length",seconds=1)
  assert p.evaluate("!document.getAnimations().length"),name+' idle'
  layout=p.evaluate("""()=>[...document.querySelectorAll('header,footer,button,#list,.item,.action,.modes,.tools,.side')].filter(el=>el.clientWidth&&el.scrollWidth>el.clientWidth+1).map(el=>el.id||el.className)""")
  assert not layout,(t,name,layout)
  if savedir:p.screenshot(path=savedir/(t+'-'+name+'.png'))
  if not(name.startswith('forced')) and allchecks:
   measure(p,t+'.'+name,violations)
   if glass:measure(p,t+'.'+name+'.black',violations,backdrop=True)
 def size(w,h):p.set_viewport_size(dict(width=w,height=h))
 emit('appearance',theme=t);activate()
 p.fill('#query','专家评审');p.wait_for_selector('.item mark');p.locator('#row2').hover()
 snap('files')
 state="JSON.stringify([chosen,rows.length,q.value,logs.length,document.activeElement.id])"
 before=p.evaluate(state)
 emit('appearance',theme='cloud' if t!='cloud' else 'night')
 emit('appearance',theme=t)
 assert before==p.evaluate(state)
 p.mouse.move(0,0)
 p.keyboard.press('Control+f')
 snap('prompt')
 p.keyboard.press('Enter');p.wait_for_selector('.sub mark')
 snap('text')
 p.fill('#query','none');p.keyboard.press('Enter');p.wait_for_selector('#emptyButton');p.hover('#emptyButton')
 snap('empty');p.mouse.move(0,0)
 activate(glass=True)
 assert p.evaluate("getComputedStyle(document.documentElement).backgroundColor==='rgba(0, 0, 0, 0)'")
 snap('glass',True)
 size(600,98);activate('follow')
 snap('bar')
 size(600,350);activate('follow',True,True)
 p.hover('#row1 .name')
 snap('follow',True)
 emit('notice',text='打开窗口没有切换到指定目录。',path=data['folders'][1]['path']);p.hover('#fallback')
 snap('notice');p.click('#discard');p.click('#favorite')
 snap('favorite')
 p.click('#history');snap('history')
 emit('hidden');size(390,310);activate()
 p.fill('#query','专家');p.wait_for_selector('.item mark')
 snap('compact')
 p.emulate_media(forced_colors='active',reduced_motion='reduce')
 size(680,456);activate(glass=True)
 snap('forced')
 assert p.evaluate("getComputedStyle(document.querySelector('#row0')).outlineStyle==='solid'")
 emit('appearance',theme='bogus')
 assert p.locator('html').get_attribute('data-theme')=='mint'
 activate(theme=t)
 assert not errors,errors
 p.close()
 print('CHECKS',t,len(violations),violations,flush=True)
 return violations
with chromium() as b:
 issues={}
 for t in ('mint','night','neon','cloud'):
  issues.update(run(b,t,'--fast' not in sys.argv))
 assert not issues,issues
