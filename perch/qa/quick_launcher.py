"""Launcher-specific UI regressions, using an isolated mock WebView with no shell access.
Optional first argument is a folder for captures. Requires Playwright, Chromium and Pillow.
"""
from pathlib import Path
import sys
from main_ui import chromium, wait_for
from theme_qa import measure

capture = Path(sys.argv[1]) if len(sys.argv) > 1 else None
if capture:
    capture.mkdir(exist_ok=True, parents=True)

MOCK = r"""
window.calls=[];
window.chrome=window.chrome||{};
window.chrome.webview={
 addEventListener:(_,fn)=>window.receive=fn,
 postMessage:req=>{
  calls.push(req);
  let result=true;
  if(req.op==='search'){
   const app=(name,icon,id,path,category='Windows 工具',source='')=>({
    name,kind:icon==='settings'?'setting':'app',ext:icon==='settings'?'setting':'exe',
    canReveal:icon!=='settings',id:-id,launchId:'catalog-'+id,source,iconKey:icon,path,category
   });
   const file=(name,ext,id,canRunExe=false)=>({
    name,kind:ext==='folder'?ext:'file',ext,id,path:'D:\\办公资料\\2026 技术评审\\'+name,canRunExe
   });
   const cmd=app('命令提示符','cmd',1,'C:\\Windows\\System32\\cmd.exe','Windows 工具','cmd');
   const ps=app('Windows PowerShell','powershell',2,'C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe');
   const settings=app('显示设置','settings',3,'ms-settings:display','Windows 设置');
   const doc=file('技术评审工作方案（修订版）.docx','docx',4);
   const exe={...file('Telegram.exe','exe',5,true),path:'D:\\DemoApps\\Telegram Portable-x64.1.0.0\\Telegram.exe'};
   const pdf=file('技术评审会议纪要.pdf','pdf',6);
   const home=[doc,app('计算器','calculator',7,'C:\\Windows\\System32\\calc.exe'),
      file('项目进度与验收材料','folder',8),ps,file('评审意见汇总表.xlsx','xlsx',9)];
   const batch=[cmd,ps,settings,doc,exe,pdf,file('备份命令.cmd','cmd',10),home[1],home[2]];
   const mixed=[file('Windows 系统设置说明.docx','docx',11),settings,
      app('蓝牙和设备设置','settings',12,'ms-settings:bluetooth','Windows 设置'),
      file('设置手册.pdf','pdf',13),file('终端设置','folder',14),
      app('网络设置','settings',15,'ms-settings:network','Windows 设置'),
      file('开发环境设置清单.xlsx','xlsx',16),file('设置与偏好测试.pptx','pptx',17),
      file('设置示例.zip','zip',18),file('项目个性化设置','folder',19)];
   const q=req.q;
   let items=q==='cmd'?[cmd]:q==='test'?batch:q==='设置'?mixed:q==='tele'?[exe]:
    q==='wait'&&calls.filter(x=>x.q==='wait').length>=2?[ps]:q?[ ]:home.map((x,i)=>({
     ...x,opens:10-i,lastOpen:Date.now()/1000-[10,1220,5410,172800,400000][i]
    }));
   if(q==='timeout'&&calls.filter(x=>x.q==='timeout').length===1){
    // Supersede the partial reply on the next turn, before the first retry.
    setTimeout(()=>{
     const input=document.getElementById('query');
     input.value='cmd';input.dispatchEvent(new Event('input',{bubbles:true}));
    },0);
   }
   if(q==='off')items=[exe];
   if(q==='blocked')items=[{...exe,canRunExe:false}];
   if(q==='xss')items=[{...cmd,name:'<img src=x onerror=alert()>',category:'<script>bad</script>'}];
   if(req.mode==='keyword')items=[{...doc,text:'请在应用设置中填写字数并保存。',loc:'第 1 段'}];
   result={items:items.slice(0,req.limit),total:items.length,ms:6,
      ranking:window.pref,launcher:req.q!=='off',pendingApps:['wait','timeout'].includes(req.q)};
  }
  queueMicrotask(()=>receive({data:{result,id:req.id}}))
 }
};
"""
errors, contrasts = [], {}
with chromium() as browser:
    p = browser.new_page(viewport=dict(width=680, height=398), locale='zh-CN')
    p.set_default_timeout(2600)
    p.add_init_script(MOCK)
    p.on('pageerror', lambda e: errors.append(str(e)))
    p.goto((Path(__file__).resolve().parent.parent/'ui/quick.html').as_uri())

    def show(theme='mint', ranking='smart', **kw):
        p.evaluate("d=>{calls.length=0;window.pref=d.ranking;receive({data:d})}",
                   dict(theme=theme, ranking=ranking, event='show', mode='quick', folders=[], **kw))
        wait_for(p, 'rows.length===5&&!pending')
        assert p.locator('.item').count() == 5

    def fit(name='', width=680, height=None, check=False):
        expected = p.evaluate("calls.filter(x=>x.op==='fit').at(-1)?.height")
        assert expected and 166 <= expected <= 588, expected
        if height:
            assert height==expected,(name,expected)
        p.set_viewport_size(dict(width=width,height=expected))
        p.mouse.move(0,0)
        p.wait_for_timeout(230)
        if name and capture:
            p.screenshot(path=capture/(name+'.png'))
        if check:
            measure(p, name, contrasts)
        overflow=p.evaluate("""()=>[...document.querySelectorAll(
         'body,header,footer,button,.item,.side,.action,.tools,.num,#empty')]
         .filter(e=>e.clientWidth&&e.scrollWidth>e.clientWidth+1).map(e=>e.id||e.className)""")
        assert not overflow,(name,width,overflow)
        assert not p.evaluate('document.getAnimations().length'),name

    def query(q):
        p.fill('#query',q)
        wait_for(p,'!pending&&term===q.value.trim()')

    def key(k):
        p.keyboard.press(k)
        p.wait_for_timeout(40)

    def called(op):
        return p.evaluate('op=>calls.filter(x=>x.op===op)',op)

    def check_exe(reveal=False):
        wait_for(p,"calls.some(x=>x.op==='open')")
        requests=called('open')
        assert len(requests)==1,requests
        req=requests[0]
        assert req['doc']==5 and req['entry'] and req['reveal']==reveal
        assert req['expectedPath']==r'D:\DemoApps\Telegram Portable-x64.1.0.0\Telegram.exe'
        assert bool(req.get('runExe')) == (not reveal) and 'confirmExe' not in req
        assert not p.locator('dialog[open]').count()

    for theme in ('mint','night','neon','cloud','auto'):
        show(theme)
        fit(theme+'-home',height=398,check=True)
        assert p.inner_text('#homeLabel')=='最近与常用'
        assert p.locator('.when').count()==5
        query('设置')
        fit(theme+'-settings',height=582,check=True)
        assert p.locator('.num').count()==9 and p.locator('.item').count()==10
        assert p.locator('.name mark').count()==10
        query('字数')
        fit(theme+'-empty',height=194,check=True)
        assert p.locator('#emptyButton').inner_text().startswith('搜索正文')
        key('Enter')
        wait_for(p,'mode==="keyword"&&!pending&&rows.length===1')
        assert p.locator('#row0 mark').inner_text()=='字数'
        key('Control+k')
        wait_for(p,'mode==="file"&&!pending')
        query('tele')
        fit(theme+'-exe',height=166,check=True)
        assert not called('open')
        key('Enter')
        check_exe()
    show()
    query('test')
    fit('all-types')
    key('Control+2')
    req=called('open')[-1]
    assert req['launchId']=='catalog-2' and not req['reveal'] and all(k not in req for k in ('doc','entry','resume','q'))
    show()
    query('cmd')
    fit('cmd',height=166,check=True)
    assert p.locator('#row0 .sub mark').inner_text()=='cmd'
    key('Control+Enter')
    req=called('open')[-1]
    assert req['launchId']=='catalog-1' and req['reveal']
    show()
    query('test')
    key('Control+3')
    assert called('open')[-1]['launchId']=='catalog-3'
    show()
    query('test')
    key('Control+9')
    assert called('open')[-1]['doc']==8
    show()
    query('test')
    key('Control+7')
    assert called('open')[-1]['reveal'] and not called('open')[-1].get('runExe')
    show()
    query('tele')
    p.click('#row0 .name')
    check_exe()
    show()
    query('test')
    key('Control+5')
    check_exe()
    for term, action in [('tele','Control+Enter'), ('off','Enter'), ('blocked','Enter')]:
        show()
        query(term)
        key(action)
        check_exe(reveal=True)
    show()
    query('tele')
    key('Escape')
    assert not called('open')
    p.evaluate("receive({data:{event:'show',mode:'quick',pMode:true,launcher:true}})")
    wait_for(p,'blank()&&!pending')
    query('tele')
    key('Enter')
    check_exe()
    show()
    query('wait')
    assert len([r for r in called('search') if r['q']=='wait'])==2
    p.fill('#query','timeout')
    wait_for(p,"!pending&&term==='cmd'")
    p.wait_for_timeout(500)
    assert len([r for r in called('search') if r['q']=='timeout'])==1
    query('xss')
    assert p.locator('.item img,.item script').count()==0
    p.click('#quickSettings')
    assert called('main')[-1]['mode']=='settings'
    for rank,label in [('rare','低频使用'),('frequent','高频使用'),('recent','最近打开'),('docs','文档优先'),('apps','应用优先')]:
        show(ranking=rank)
        assert p.inner_text('#homeLabel')==label
    for width in (565,395,320):
        show()
        fit('home'+str(width),width)
        query('设置')
        fit('results'+str(width),width)
        query('字数')
        fit('empty'+str(width),width)
        query('tele')
        fit('direct'+str(width),width)
        key('Enter')
        check_exe()
    show()
    p.evaluate("receive({data:{mode:'follow',event:'show',folders:[]}})")
    n=len(called('fit'))
    query('设置')
    assert n==len(called('fit'))
    assert not errors,errors
    assert not contrasts,contrasts
    print('PASS fit, home, shortcuts, launch, preferences, empty search, catalog retry, direct EXE and reveal-only cases, layout and contrast')
