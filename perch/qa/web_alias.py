"""WebView contract only. No network, browser launch or clipboard operations."""
from pathlib import Path
from main_protocol import BRIDGE,transfer
from main_ui import chromium,wait_for
import sys
UI=Path(__file__).resolve().parents[1]/'ui'
mock=BRIDGE.replace('queueMicrotask',r"""
if(msg.op==='pickBrowser')result='C:\\Apps\\chrome.exe';
queueMicrotask""")
with chromium() as b:
 for quick in [False,True]:
  errors=[]
  p=b.new_page(viewport=dict(width=680 if quick else 1180,height=440 if quick else 830),locale='zh-CN')
  p.set_default_timeout(3400)
  p.on('pageerror',lambda e:errors.append(str(e)))
  p.add_init_script(mock if not quick else mock.replace("if (msg.op === 'ready')","if(false)"))
  p.goto((UI/('quick.html' if quick else 'index.html')).as_uri())
  ev,k,click=p.evaluate,p.keyboard.press,p.click
  def fill(text):p.fill('#query',text)
  def snap(name):
   if len(sys.argv)>1:p.screenshot(path=Path(sys.argv[1])/(name+'.png'))
  def calls():return ev("req.filter(x=>x.op==='webSearch')")
  if quick:
   ev("receive({data:{event:'show',pMode:true,mode:'quick',hotkey:'DoubleCtrl',sites:webDefaults}})")
   wait_for(p,'active&&direct')
  else:
   wait_for(p,'!!state&&items.length>0')
  scope='type' if quick else 'typeFilter'
  p.clock.install()
  def advance():
   p.clock.fast_forward(1300)
   p.wait_for_timeout(45)
  def resume(auto=True):
   if quick:
    ev("w=>{receive({data:{event:'hidden'}});receive({data:{event:'show',pMode:true,mode:'quick',hotkey:'DoubleCtrl',sites:webDefaults,webAuto:w}})}",auto)
   else:
    transfer(p,'file','')
   wait_for(p,"document.activeElement===$('query')")
  def fresh(text):
   fill(text)
   assert ev(scope+'.web?.alias') in ('bd','bing')
  # Empty tags, escaped words, plain file filters and switching away never open a URL.
  fill('.bing');k('Space');advance();assert not calls()
  click('#clear');fill('.bd');k('Shift+Space');p.keyboard.insert_text('只查本机');advance()
  assert not calls() and ev('!'+scope+'.web')
  fill('');fill('.bd');k('Shift+Tab');fill('同名文件');advance();assert not calls()
  fill('');k('Backspace')
  fresh('.bd 中断的请求');ev("$('query').blur()");advance();assert not calls()
  click('#clear');fresh('.bing 切换')
  if quick:
   ev("receive({data:{event:'hidden'}})")
  else:
   transfer(p,'settings')
  advance();assert not calls()
  resume()
  fresh('.bd 退出');k('Escape');advance();assert not calls();resume()
  # IME active, replacement and explicit submission. No local search receives this text.
  fill('.bing');k('Space');fill('中文短句997')
  ev("$('query').dispatchEvent(new CompositionEvent('compositionstart'))")
  advance();assert not calls()
  ev("$('query').dispatchEvent(new CompositionEvent('compositionend'))")
  fill('中文短句997 &/+#')
  p.clock.fast_forward(700);assert not calls()
  advance();advance();assert not calls();k("Enter")
  assert len(calls())==1 and calls()[0]['q']=='中文短句997 &/+#' and not calls()[0]['auto']
  assert not ev("req.some(x=>x.op!=='webSearch'&&JSON.stringify(x).includes('中文短句997'))")
  resume();fresh('.bd 整句粘贴');advance()
  assert len(calls())==1;k('Enter')
  assert len(calls())==2 and not calls()[-1]['auto'] and calls()[-1]['q']=='整句粘贴'
  resume();ev('req.length=0')
  fresh('.bing 按钮')
  click('#enter' if quick else '#submit')
  advance();assert len(calls())==1 and calls()[0]['q']=='按钮' and not calls()[0]['auto']
  resume();ev('req.length=0')
  fill('.bd 普通词');assert ev(scope+".web?.alias==='bd'&&$('query').value==='普通词'")
  click('#clear')
  fill('.bing');k('Shift+Space');assert ev('!'+scope+'.web&&!'+scope+'.value')
  fill('');fill('.bd');k('Shift+Tab');assert ev(scope+".value==='bd'");k('Backspace')
  fill('.bing');k('Tab');assert ev(scope+".web?.alias==='bing'")
  fill('文档 +?#777')
  p.wait_for_timeout(160)
  assert not calls() and not ev("req.some(r=>JSON.stringify(r).includes('777'))")
  k('Control+Enter')
  assert not calls()
  k('Backspace');fill('');k('Backspace')
  assert ev('!'+scope+'.web')
  fill('.bd');k('Space')
  fill('例子 &? 456')
  assert not calls() and ev(scope+".web.alias==='bd'")
  if quick:
   height=ev("req.filter(x=>x.op==='fit').at(-1)?.height")
   assert height==194,height
   p.set_viewport_size(dict(width=680,height=height))
  snap('site-quick' if quick else 'site-main')
  k('Enter');p.wait_for_timeout(90)
  assert len(calls())==1 and calls()[0]['alias']=='bd' and calls()[0]['q']=='例子 &? 456'
  assert not ev("req.some(r=>r.op!=='webSearch'&&JSON.stringify(r).includes('456'))")
  advance();assert len(calls())==1 and not calls()[0]['auto']
  if quick:
   resume(False);fresh('.bd 只手动');advance();assert len(calls())==1
   k('Enter');advance();assert len(calls())==2 and not calls()[-1]['auto']
   ev("receive({data:{event:'hidden'}});receive({data:{event:'show',mode:'quick',pMode:false,sites:[{enabled:true,name:'文库',alias:'docs'}]}})")
   fill('.docs');k('Tab');fill('自定义');k('Enter')
   assert calls()[-1]['alias']=='docs'
  else:
   transfer(p,'settings');click('[data-pref=search]')
   assert not ev("$('webAuto')")
   click('#pickWeb');click('#newWebSite')
   last='#webRows .webItem:last-child '
   p.fill(last+'[data-site=alias]','docs')
   p.fill(last+'[data-site=name]','文库')
   p.fill(last+'[data-site=url]','https://example.com/find?wd={query}')
   click(last+'[data-webcmd=pick]')
   p.locator('#webSettings').evaluate("el=>el.scrollIntoView({block:'center'})")
   snap('site-settings')
   click('#save');wait_for(p,"saved.websites?.length===3&&!settingsTouched")
   assert ev("saved.websites[2].browser.endsWith('chrome.exe')&&saved.browser.endsWith('chrome.exe')")
   for w in [720,900,1366]:
    p.set_viewport_size(dict(width=w,height=670))
    assert ev("$('webSettings').scrollWidth<=$('webSettings').clientWidth+1")
   assert ev('saved.webAuto===undefined')
   transfer(p,'file');fill('.docs');k('Tab');fill('自定义');advance();assert len(calls())==1
   k('Enter')
   assert calls()[-1]['alias']=='docs'
  assert not errors,errors
 print('PASS .bd/.bing manual, IME, cancellation, pasted tags, manual-only mode, Shift literal and type fallback, no query leakage, main, P, quick, custom engine and browser persistence (mock bridge).')
