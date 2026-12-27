"""Appearance regression with a delayed, failure-injecting mock of the Windows bridge.
Run python qa/theme_switch.py [output-directory] in perch. Requires Chromium,
Playwright, Pillow and CJK fonts. No OS preferences or user data are touched.
"""
from pathlib import Path
import sys
from main_ui import chromium
from main_protocol import transfer
from theme_qa import measure
import palette_views as pv

THEMES=('mint','cloud','neon','night')
FILE=Path(__file__).resolve().parent.parent/'ui/index.html'
OUT=Path(sys.argv[1]) if len(sys.argv)>1 else None
if OUT: OUT.mkdir(exist_ok=True,parents=True)
bridge=pv.SAMPLE.replace('let result=true;',r"""
    let result=true;
    (window.ops??=[]).push(msg.op);
    if(msg.op==='installation')result={installed:true,dataDir:'D:/Demo'};
    if(msg.op==='appearance'){
      const broken=window.forceFailure;
      return setTimeout(()=>{
        if (broken) {receive({data:{id:msg.id,error:'模拟写入失败'}});return}
        window.savedKey=msg.theme;
        receive({data:{event:'appearance',theme:savedKey}});
        receive({data:{id:msg.id,result:{theme:savedKey}}});
      },90)
    }
""")
errors=[]
bad={}
with chromium() as browser:
 p=browser.new_page(viewport={'width':1280,'height':800},locale='zh-CN')
 p.set_default_timeout(4000)
 p.on('pageerror',lambda e:errors.append(str(e)))
 p.add_init_script(bridge)
 p.goto(FILE.as_uri())
 p.wait_for_selector('nav button[data-page=settings]')
 def settings():
  p.click('nav button[data-page=settings]')
  p.evaluate("document.querySelector('#settings').scrollTop=0")
 def current(key):
  p.wait_for_function("k=>document.documentElement.dataset.theme===k && document.querySelector('#perchChoices input:checked')?.value===k",arg=key)
 def choose(k):
  p.locator('#perchChoices input[value='+k+']').check()
  current(k)
  p.wait_for_function("k=>window.savedKey===k",arg=k)
 def snap(k,name):
  p.mouse.move(0,0)
  p.wait_for_timeout(280)
  if OUT:p.screenshot(path=str(OUT/f'{k}-{name}.png'),animations='disabled',caret='hide')
  measure(p,k+' '+name,bad)
  pv.audit(p)
 settings()
 current('mint')
 choose('neon')
 assert p.is_disabled('#save')
 p.select_option('#density','standard')
 assert p.is_enabled('#save')
 p.evaluate("""()=>{for(const k of ['cloud','night','mint','cloud','night'])
 document.querySelector('#perchChoices input[value='+k+']').click()}""")
 p.wait_for_function("()=>window.savedKey==='night'")
 current('night')
 assert p.input_value('#density')=='standard' and p.is_enabled('#save')
 assert p.evaluate("!ops.includes('settings') && ops.filter(x=>x==='appearance').length===3")
 p.evaluate("window.forceFailure=true")
 p.click('#perchChoices input[value=cloud]')
 current('night')
 p.evaluate("window.forceFailure=false")
 choose('cloud')
 p.keyboard.press('ArrowRight')
 p.wait_for_function("()=>window.savedKey==='neon'")
 current('neon')
 p.evaluate("receive({data:{event:'appearance',theme:'malformed'}})")
 current('neon')
 p.reload()
 settings()
 for density in ['standard','compact']:
  p.select_option('#density',density)
  for w,h in [(1440,900),(1065,660),(940,600),(800,495),(720,465),(390,700)]:
   p.set_viewport_size({'width':w,'height':h})
   p.evaluate("document.querySelector('#settings').scrollTop=0")
   for k in THEMES:
    p.evaluate("theme=>receive({data:{event:'appearance',theme}})",k)
    current(k)
    issues=p.evaluate("""()=>[...document.querySelectorAll('#perchAppearance,#perchChoices,.perch-choice,.perch-title')]
      .filter(e=>e.scrollWidth>e.clientWidth+1||!e.offsetHeight).map(e=>e.className||e.id)""")
    assert not issues,(k,w,density,issues)
  print('PASS',density,'× 6 widths × 4 themes')
 p.emulate_media(forced_colors='active',reduced_motion='reduce')
 choose('mint')
 assert p.evaluate("getComputedStyle(document.querySelector('#perchChoices input:checked').parentElement).outlineStyle==='solid'")
 p.emulate_media(forced_colors='none',reduced_motion='no-preference')
 p.set_viewport_size({'width':1280,'height':800})
 for k in THEMES:
  p.reload()
  settings()
  if k!='mint':choose(k)
  p.click('nav [data-page=search]')
  snap(k,'welcome')
  p.evaluate('async()=>{sample.empty=false;await refresh()}')
  transfer(p,'keyword','技术评审')
  p.click('[data-mode=hybrid]')
  snap(k,'mixed')
  p.click('.hit[data-idx="2"]')
  snap(k,'sheet')
  state="JSON.stringify([document.querySelector('#query').value,document.querySelector('#preview').innerText,ops.filter(x=>x==='search').length])"
  before=p.evaluate(state)
  for key in THEMES+(k,):
   p.evaluate("theme=>receive({data:{event:'appearance',theme}})",key)
   current(key)
  assert p.evaluate(state)==before,'Changing appearance must preserve results, selection and query'
  for name in ['folders','status','settings']:
   p.click('nav [data-page='+name+']')
   snap(k,name)
  p.evaluate("document.querySelector('#settings').scrollTop=100000")
  snap(k,'scope')
  assert not p.evaluate("document.getAnimations().some(a=>a.effect.getTiming().iterations===Infinity)")
 assert not errors,errors
 assert not bad,bad
 print('PASS theme switch, queue, rollback, keyboard, draft isolation, selection, forced colors and contrast')
