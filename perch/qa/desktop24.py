"""Frontend contract with synthetic data. No real index moves and no network."""
from main_protocol import BRIDGE
from main_ui import chromium, wait_for, audit, find_project
from pathlib import Path
import os

fixture=BRIDGE.replace("if (msg.op === 'ready')","if (false)").replace("files:56, full:true", "files:56, pendingText:3,onlineOnly:2,scanning:true, full:true").replace("if (msg.op === 'issues')",r"""
    if(msg.op==='installation') result={dataDir:'D:\\Perch-Index',dbBytes:112358,installed:true,relocated:true};
    if(msg.op==='pickFolder') result='D:\\Models\\OCR';
    if(msg.op==='ocrProbe')result={detail:'PP-OCRv5 Mobile'};
    if(msg.op==='relocateIndex')result=false;
    if(msg.op==='issues')""")
errors=[]
def screenshot(p,name):
    out=os.getenv('PERCH_PREVIEW_DIR')
    if out:
        Path(out).mkdir(parents=True,exist_ok=True)
        p.wait_for_timeout(170)
        p.screenshot(path=str(Path(out)/(name+'.png')))
def run(b,width,height,show):
    p=b.new_page(viewport=dict(width=width,height=height), reduced_motion='reduce',locale='zh-CN')
    p.set_default_timeout(4000)
    p.on('pageerror',lambda err:errors.append(str(err)))
    p.add_init_script(fixture.replace('window.saved = {','window.saved = {homeResults:true,' if show else 'window.saved = {'))
    p.goto((find_project().resolve()/'ui/index.html').as_uri())
    wait_for(p,'!!state')
    p.evaluate("applyCycle('mint')")
    if show:
        wait_for(p,'items.length>0')
        assert p.evaluate("req.filter(x=>x.op==='search').length===1")
    else:
        assert p.is_visible('[data-op=browseHome]')
        assert p.evaluate("!req.some(x=>x.op==='search')")
        if width==1220:screenshot(p,'Home')
        p.click('[data-op=browseHome]')
    wait_for(p,'items.length>0')
    assert p.is_visible('#clearResults')
    p.click('#clearResults')
    wait_for(p,"!items.length&&!chosen&&!$('query').value")
    p.evaluate("refresh()")
    assert p.is_visible('[data-op=browseHome]') and p.evaluate("document.activeElement===$('query')")
    p.fill('#query','专家')
    wait_for(p,"items.length>0&&term==='专家'")
    assert p.evaluate("!req.some(x=>['clearUsage','clearText','fileAction'].includes(x.op))")
    if width==1220 and not show:screenshot(p,'Search')
    p.click('#clearResults')
    p.evaluate("changePage('folders')")
    assert '待提取正文 3 份' in p.inner_text('#rootList')
    assert '仅在线 2 项' in p.inner_text('#rootList')
    audit(p)
    p.evaluate("changePage('settings');setTab('index')")
    p.click('#storageJump')
    wait_for(p,"!$('storageMove').disabled")
    assert p.inner_text('#storagePath')=='D:\\Perch-Index'
    p.locator('#storageBox').scroll_into_view_if_needed()
    if width==1220 and not show:screenshot(p,'Storage')
    p.click('#storageMove')
    p.click('#storageReset')
    assert p.evaluate("req.filter(x=>x.op==='relocateIndex').map(x=>x.restore)") == [False,True]
    audit(p)
    p.evaluate("changePage('settings');setTab('enhance')")
    p.select_option('#ocrEngine', 'paddle')
    p.click('#chooseOcr')
    wait_for(p,"selectedData.endsWith('OCR')&&$('ocrEngine').value==='paddle'")
    assert p.evaluate("req.some(x=>x.op==='ocrProbe'&&x.engine==='paddle')")
    p.evaluate("setTab('search')")
    assert p.is_checked('#homeResults')==show
    p.locator('#homeResults').evaluate('node=>node.click()')
    p.locator('#save').click()
    wait_for(p,'!settingsTouched')
    assert p.evaluate('saved.homeResults') != show
    p.evaluate("changePage('search')")
    wait_for(p, 'items.length>0' if not show else 'items.length===0')
    p.close()
    print('PASS home, clear, focus, folder progress, storage, import, settings',width,height,show)
with chromium() as b:
    for size in [(1220,810),(760,580),(485,423)]:
        for show in (False,True):run(b,*size,show)
assert not errors,errors
