"""WebView contract for theme order, sidebar and lazy inspection pages."""
from pathlib import Path
import os
from main_ui import chromium, find_project, wait_for, audit
from alignment27 import BRIDGE

FIXTURE = BRIDGE.replace("if(msg.op==='issues'){", """
    if(msg.op==='quick')window.opened++;
    if(msg.op==='issues'){
      window.pages.push(msg.page);
      if(window.hold){window.delayed=msg.id;return}
""") + """
window.opened=0;window.pages=[];
sample.issues=Array.from({length:708},(_,i)=>({path:'D:/项目/归档/'+(i+1)+'.pdf',error:'文件受密码保护'}));
sample.issues[1].path+='/'+('测试'.repeat(65))+'<b>abc</b>';
"""

def run(b, width, height, dpr, density, theme, keys, out):
    errors=[]
    p=b.new_page(viewport={'width':width,'height':height},device_scale_factor=dpr,locale='zh-CN')
    p.set_default_timeout(3200)
    p.on('pageerror',lambda e:errors.append(str(e)))
    p.add_init_script(FIXTURE+f"sample.settings.density='{density}';sample.settings.hotkey='{keys}'")
    p.goto((find_project().resolve() / 'ui/index.html').as_uri())
    wait_for(p,'!!state && state.issues===708')
    ev=p.evaluate
    def shot(name):
        if out:
            ev('document.getAnimations().forEach(a=>a.finish())')
            p.screenshot(path=str(out/f'{theme}-{width}-{name}.png'),scale='css')
    ev("t=>{changePage('settings');appearance.sync(t);clearTimeout(pollTimer)}",theme)
    assert ev("all('#perchChoices input').map(x=>x.value)")==['mint','cloud','neon','night','auto']
    assert ev("!!$('launchQuick').querySelector('use[href=\"#pr-robin\"]')")
    assert ev("document.querySelector('.pocket use').getBBox().height>140")
    audit(p)
    shot('sidebar')
    p.click('#launchQuick')
    assert ev('window.opened===1')
    p.click('nav [data-page=status]')
    ev("$('status').scrollTop=$('status').scrollHeight")
    assert not p.is_visible('#issueBox') and ev('!window.pages.length')
    assert p.inner_text('#issueCount')=='708'
    p.click('#toggleIssues')
    wait_for(p,"$('issuePage').value==='1' && $('issues').childElementCount===10")
    assert p.inner_text('#issuePages')=='71' and p.is_disabled('#issuePrev')
    assert not ev("document.querySelector('#issues b')")
    assert ev("$('issuePager').getBoundingClientRect().bottom<=innerHeight+1")
    shot('opened')
    audit(p)
    assert ev("$('issues').scrollHeight>$('issues').clientHeight && $('issues').clientHeight < innerHeight*0.4")
    p.fill('#issuePage','71')
    p.press('#issuePage','Enter')
    wait_for(p,"$('issues').childElementCount===8")
    assert p.is_disabled('#issueNext') and '708.pdf' in p.inner_text('#issues')
    p.click('#issuePrev')
    wait_for(p,"$('issuePage').value==='70'")
    p.click('#issueNext')
    wait_for(p,"$('issuePage').value==='71'")
    ev("async()=>{sample.issues.length=3;await refresh()}")
    p.click('#refreshIssues')
    wait_for(p,"$('issues').childElementCount===3 && $('issuePage').value==='1'")
    assert not p.is_visible('#issuePager')
    ev("window.hold=true")
    p.click('#refreshIssues')
    p.click('#toggleIssues')
    ev("window.receive({data:{id:delayed,result:{items:sample.issues,page:1,start:0,total:3,pages:1}}})")
    assert not ev("$('issues').childElementCount")
    ev("window.hold=false;sample.issues=[]")
    p.click('#toggleIssues')
    wait_for(p,"$('issueRange').textContent==='暂无待检查文件'")
    assert not errors,errors
    print('PASS',theme,width,dpr,keys)
    p.close()

if __name__=='__main__':
    out=Path(os.environ['PERCH_TEST_OUTPUT']) if os.getenv('PERCH_TEST_OUTPUT') else None
    if out:out.mkdir(exist_ok=True,parents=True)
    with chromium() as b:
        for args in [(1250,815,1.5,'standard','mint','DoubleCtrl'),(1340,800,1,'compact','night','DoubleCtrl'),
                     (951,680,1.25,'standard','cloud','Ctrl+Alt+Shift+F11'),(1260,765,1.5,'standard','neon','Alt+A'),
                     (1170,815,1,'compact','auto','Off'),(350,445,2,'standard','mint','Alt+Q')]:
            run(b,*args,out)
