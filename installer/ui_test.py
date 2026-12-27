from pathlib import Path
import os, sys
from datetime import datetime, timezone
from playwright.sync_api import sync_playwright
base=Path(__file__).resolve().parents[1];out=Path(sys.argv[1]) if len(sys.argv)>1 else None
if out:out.mkdir(exist_ok=True,parents=True)
html=(base/'installer/setup.html').read_text().replace('<!--ART-->',(base/'perch/brand.svg').read_text())
with sync_playwright() as pw:
 b=pw.chromium.launch(executable_path=os.getenv('PERCH_TEST_BROWSER'),headless=True)
 for width,height,dpr in [(560,416,1),(560,416,1.5),(560,416,2),(465,360,1),(510,385,1.25),(560,336,2),(410,259,2.5),(340,240,3),(512,277,2),(560,310,1.75)]:
  p=b.new_page(viewport=dict(width=width,height=height),device_scale_factor=dpr)
  p.set_default_timeout(2500)
  errors=[];p.on('pageerror',lambda e:errors.append(str(e)))
  p.on('request',lambda r:errors.append(r.url))
  p.evaluate("""()=>{window.chrome=window.chrome||{};window.ops=[];chrome.webview={addEventListener:(k,f)=>window.cb=f,postMessage:m=>ops.push(m)}}""")
  # Check both motion preferences and a forced-colors session alongside normal rendering.
  quiet=dpr==1.75
  contrast=dpr==1.25
  if quiet:p.emulate_media(reduced_motion='reduce')
  if contrast:p.emulate_media(forced_colors='active')
  # Make an entire loop deterministic without delaying the real installer.
  p.clock.install(time=datetime(2026,1,1,tzinfo=timezone.utc))
  p.clock.pause_at(datetime(2026,1,1,0,0,1,tzinfo=timezone.utc))
  p.set_content(html)
  def touring(frame,running):
   assert p.get_attribute('body','data-slide')==str(frame),frame
   assert p.get_attribute(f'#tourNav [data-index="{frame}"]','aria-current')=='true'
   assert p.evaluate('tourTimer!==null')==running
   assert p.locator('[aria-current=true]').count()==1
  def stopped():
   p.clock.fast_forward(3600)
   assert p.get_attribute('body','data-slide') is None
   assert not p.is_visible('#tourNav') and not p.is_visible('#tour') and p.evaluate('tourTimer===null')
  def send(kind,**kw):
   p.evaluate('data=>cb({data})',{'type':kind,**kw})
  def test(name):
   p.mouse.move(0,0)
   if quiet or contrast:
    assert p.evaluate("document.getAnimations().length")==0,(name,width,'motion not disabled')
   p.evaluate("document.getAnimations().forEach(a=>a.finish())")
   issues=p.evaluate("""()=>[document.body.scrollHeight>innerHeight,document.body.scrollWidth>innerWidth,...Array.from(document.querySelectorAll('button,section,footer,header,#note')).filter(el=>el.clientWidth&&el.scrollWidth>el.clientWidth+1).map(x=>x.id||x.tagName)]""")
   assert not any(issues),(name,width,issues)
   if out:
    p.screenshot(path=str(out/f'{width}x{height}@{dpr}-{name}.png'),scale='css')
    if width==560 and dpr==1.5:p.screenshot(path=str(out/('wizard-'+name+'.png')))
   assert not errors,errors
  assert p.evaluate('ops[0].op')=='ready'
  def change_check(path):
   assert p.is_visible('#browse') and p.is_hidden('#restore')
   p.click('#browse')
   assert p.evaluate('ops.at(-1).op')=='changeDestination'
   send('destination',path=path,changed=True)
   assert p.inner_text('#path')==path and p.is_visible('#restore')
   assert p.get_attribute('#path','title')==path
   test('custom')
   p.click('#restore')
   assert p.evaluate('ops.at(-1).op')=='resetDestination'
   send('destination',path=opts['path'],changed=False)
   assert p.inner_text('#path')==opts['path'] and p.is_hidden('#restore')
  opts=dict(path=r'C:\TestProfile\AppData\Local\Programs\Perch',repair=False)
  opts['license']=(base/'LICENSE').read_text(encoding='utf-8')
  send('init',**opts);test('start')
  initial=p.evaluate('ops.length')
  assert p.inner_text('#tag')=='v1.0.1' and p.is_enabled('#license')
  p.click('#license');test('license')
  assert p.is_visible('#terms') and p.text_content('#termsContent')==opts['license']
  assert p.evaluate('document.querySelector("#termsContent").scrollHeight > 0')
  p.evaluate('document.querySelector("#go").click()')
  p.keyboard.press('Escape');p.wait_for_selector('#terms',state='hidden')
  assert p.evaluate('ops.length')==initial and p.is_visible('#options')
  p.click('#license');p.click('#termsClose')
  assert p.is_hidden('#terms') and p.evaluate('ops.length')==initial
  assert p.is_checked('#shortcut') and p.inner_text('#action')=='立即安装'
  assert not p.locator('#pick,#source,#clear,#keep').count()
  change_check('E:\\'+'应用文件夹\\'*19+'Perch')
  p.uncheck('#shortcut')
  p.click('#go');assert p.evaluate('ops.at(-1)')=={'op':'install','desktop':False}
  assert not p.inner_text('#percent') and not p.get_attribute('#track','aria-valuenow')
  for value in (4,11,48):
   send('stage',value=value,text='正在安装 Perch')
   assert p.inner_text('#percent')==str(value)+'%' and p.get_attribute('#track','aria-valuenow')==str(value)
  tour_allowed=not (quiet or contrast)
  touring(0 if tour_allowed else 6,tour_allowed)
  test('progress')
  assert p.evaluate("Math.abs(document.querySelector('#fill').getBoundingClientRect().width/document.querySelector('#track').clientWidth-.48)<.002")
  if tour_allowed:
   # A burst of progress reports must not keep restarting the first slide.
   p.clock.fast_forward(2700)
   for value in [48]*4:send('stage',value=value,text='正在安装 Perch')
   p.clock.fast_forward(100)
   for frame in range(1,7):
    touring(frame,True)
    test('tour-'+str(frame))
    assert p.inner_text('#percent')=='48%'
    assert p.evaluate('document.activeElement===document.body')
    p.clock.fast_forward(2800)
   touring(0,True)
   p.click('#tourNav [data-index="3"]')
   p.clock.fast_forward(8200);touring(3,False)
   p.keyboard.press('ArrowRight');touring(4,False)
   p.keyboard.press('Home');touring(0,False)
   p.keyboard.press('ArrowLeft');touring(6,False)
   p.keyboard.press('End');touring(6,False)
   p.click('#tourToggle');touring(6,True)
   p.clock.fast_forward(2800);touring(0,True)
   assert p.evaluate('document.activeElement.id')=='tourToggle'
   p.focus('#min');p.keyboard.press('Tab');touring(0,False)
   p.keyboard.press('ArrowRight');touring(1,False)
   p.click('#tourToggle');touring(1,True)
   p.focus('#min')
   p.evaluate('document.activeElement.blur()')
   # Simulate WebView2 IsVisible changes without triggering real Windows actions.
   p.evaluate('''()=>{window.hiddenTest=v=>{
     Object.defineProperty(document,'hidden',{configurable:true,value:v});
     document.dispatchEvent(new Event('visibilitychange'))
   };hiddenTest(true)}''')
   p.clock.fast_forward(5600);touring(1,False)
   assert p.evaluate('document.getAnimations().length')==0
   p.evaluate('hiddenTest(false)');p.clock.fast_forward(2800);touring(2,True)
   if width==560 and dpr==1:
    for key,val,reset in [('reduced_motion','reduce','no-preference'),('forced_colors','active','none')]:
     p.emulate_media(**{key:val})
     p.locator('body[data-slide="6"]').wait_for(state='attached')
     touring(6,False)
     p.emulate_media(**{key:reset})
     p.locator('body[data-slide="2"]').wait_for(state='attached')
     touring(2,True)
  else:
   p.clock.fast_forward(5600);touring(6,False)
   assert p.is_hidden('#tourNav') and p.is_hidden('#tour')
  n=p.evaluate('ops.length');p.keyboard.press('Escape');p.keyboard.press('Enter');assert p.evaluate('ops.length')==n
  p.click('#min');assert p.evaluate('ops.at(-1).op')=='min'
  assert p.is_disabled('#close')
  send('error',text='请退出便携版后重试。');test('error');stopped()
  send('error',text='文件校验失败。'*400);test('long-error')
  p.click('#go');assert p.is_visible('#options') and not p.is_checked('#shortcut')
  p.click('#go')
  assert not p.inner_text('#percent') and not p.get_attribute('#track','aria-valuenow')
  touring(0 if tour_allowed else 6,tour_allowed)
  send('stage',value=100,text='已完成')
  assert p.get_attribute('#track','aria-valuenow')=='100'
  send('done',text='首次启动自动收录常用目录文件名。双击 Ctrl 搜索。');test('installed');stopped()
  p.click('#later');assert p.evaluate('ops.at(-1).op')=='close'
  opts.update(repair=True)
  send('init',**opts);test('repair')
  assert p.is_hidden('#browse') and p.is_hidden('#restore') and p.is_hidden('#shortcutRow')
  assert p.inner_text('#action')=='修复安装'
  p.click('#go')
  send('done',text='已修复程序文件，索引和设置保持不变。');test('done');stopped()
  n=p.evaluate('ops.length')
  p.evaluate('for(let i=0;i<100;i++)document.querySelector("#go").click()')
  assert p.evaluate('ops.at(-1).op')=='launch' and p.evaluate('ops.length')==n+1
  opts.update(path=r'D:\工作 软件\Perch',repair=False,version='1.0.1')
  for previous in ('0.99.99', '1.0.0'):
   send('init',upgradeFrom=previous,**opts);test('upgrade-'+previous)
   assert p.inner_text('#tag')=='v1.0.1'
   assert p.inner_text('#action')=='立即升级' and p.inner_text('#path')==opts['path']
   assert p.is_hidden('#browse') and p.is_hidden('#restore') and p.is_hidden('#shortcutRow')
   assert p.is_visible('#keepOptions') and previous+' → 1.0.1' in p.text_content('.welcome p')
  p.click('#go');assert p.evaluate('ops.at(-1).op')=='install'
  send('error',text='正在运行的 Perch 与安装位置不符。');stopped()
  p.click('#go');assert p.inner_text('#action')=='立即升级' and p.inner_text('#path')==opts['path']
  send('init',running=True,upgradeFrom='1.0.0',**opts);test('running')
  assert p.inner_text('#action')=='关闭并升级' and p.is_hidden('#force')
  p.click('#go');send('stage',value=6,text='正在等待 Perch 保存并退出')
  assert p.is_hidden('#force')
  send('blocked');test('blocked');stopped()
  assert p.is_visible('#force') and '未保存' in p.inner_text('#message')
  p.keyboard.press('Enter');assert p.evaluate('ops.at(-1).op')=='install' and p.is_hidden('#force')
  send('blocked');p.keyboard.press('Escape');assert p.evaluate('ops.at(-1).op')=='close'
  p.click('#force');assert p.evaluate('JSON.stringify(ops.at(-1))')=='{"op":"forceClose"}'
  assert p.is_hidden('#force') and p.is_disabled('#go')
  send('error',text='进程已变化');test('changed')
  assert p.is_hidden('#force')
  p.click('#go');p.click('#go')
  send('blocked');p.click('#force')
  send('stage',value=48,text='正在升级 Perch')
  assert p.inner_text('#stage')=='正在升级 Perch'
  send('done',text='已保留原安装位置、索引和设置。');test('upgraded');stopped()
  assert p.inner_text('#success')=='升级完成' and p.inner_text('#action')=='打开 Perch'
  send('done',text='请重启 Windows 后再使用 Perch。')
  n=p.evaluate('ops.length');p.keyboard.press('Enter');assert p.evaluate('ops.length')==n
  send('done',reboot=True,text='系统重启后再打开应用。')
  assert p.is_hidden('#go') and p.is_disabled('#go') and p.inner_text('#success')=='需重启 Windows'
  p.evaluate('document.querySelector("#go").click()')
  assert p.evaluate('ops.length')==n
  p.click('#later');assert p.evaluate('ops.at(-1).op')=='close'
  print('PASS', width,height,dpr)
  p.close()
 b.close()
