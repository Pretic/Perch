"""Chromium quick dialog + Linux Rust index. Provide a directory to save captures."""
from main_ui import Bridge, chromium, find_project, create_corpus, wait_for
from pathlib import Path
import os,subprocess,tempfile,time,sys
out=Path(sys.argv[1]) if len(sys.argv)>1 else None
project=find_project().resolve()
if out:out.mkdir(exist_ok=True,parents=True)
with tempfile.TemporaryDirectory() as scratch:
    folder=Path(scratch)/'办公资料'
    n=create_corpus(folder)
    proc=subprocess.Popen([Path(os.getenv('PERCH_TEST_BIN',project.parent/'target/release/Perch')),Path(scratch)/'index'],stdin=-1,stdout=-1,text=True)
    bridge=Bridge(proc,folder,True)
    log=[]
    def send(msg):
        log.append(msg)
        if msg['op'] in ('main','go','fit'):
            return dict(id=msg['id'],result=True)
        return bridge.request(dict(msg,_popup=True))
    try:
        send(dict(op='add',path=str(folder)))
        for i in range(120):
            s=send(dict(op='status'))['result']
            if s['files']+s['folders']==n:break
            time.sleep(.1)
        assert s['files']==12 and s['folders']==3
        with chromium() as browser:
            errors=[]
            page=browser.new_page(viewport=dict(width=680,height=456))
            page.on('pageerror',lambda exc:errors.append(str(exc)))
            page.expose_function('askHost',send)
            page.add_init_script("""window.chrome=window.chrome||{};chrome.webview={addEventListener: (_,listener)=>window.receive=listener,postMessage:async msg=>window.receive({data:await window.askHost(msg)})}""")
            page.goto((project/'ui/quick.html').as_uri())
            def show(mode):
                page.evaluate('mode=>window.receive({data:{event:"show",mode,expanded:mode==="follow",folders:[],hotkey:"DoubleCtrl"}})',mode)
            def capture(name):
                page.wait_for_timeout(130)
                if out:page.screenshot(path=str(out/(name+'.png')))
            show('quick')
            wait_for(page,'!pending && recentOnly && !rows.length')
            page.fill('#query','25+31')
            page.keyboard.press('Enter')
            wait_for(page,"!pending && rows[0]?.name==='56' && rows.length===1")
            page.wait_for_timeout(80)
            assert any(x['op']=='copy' and x['text']=='56' for x in log)
            page.fill('#query','.XLSX')
            page.keyboard.press('Space')
            wait_for(page,"!pending && type.value==='xlsx' && rows.length===1 && rows[0].ext==='xlsx'")
            page.click('#typeTag')
            wait_for(page,"!pending && !type.value && recentOnly && rows.length===0")
            page.fill('#query','zjps')
            wait_for(page,'!pending && rows.length===3 && rows[0].name.includes("专家评审")')
            page.fill('#query','评审')
            wait_for(page,'!pending && rows.length>=4')
            capture('files')
            page.fill('#query','专家评审')
            page.keyboard.press('Control+f')
            page.keyboard.press('Enter')
            wait_for(page,'scan && !scan.live && rows.length>4')
            actual=page.evaluate('total')
            capture('text')
            page.keyboard.press('Control+Shift+Enter')
            page.wait_for_timeout(140)
            assert any(x['op']=='main' and x['mode']=='keyword' and x['q']=='专家评审' for x in log)
            send(dict(op='semantic',path=str(folder),full=True,enabled=False))
            for i in range(120):
                s=send(dict(op='status'))['result']
                if s['indexed']==12:break
                time.sleep(.1)
            assert s['indexed']==12
            show('quick')
            page.keyboard.press('Control+f')
            page.fill('#query','专家评审')
            wait_for(page,'scan && !scan.live && rows.length>4')
            assert page.evaluate('total')==actual
            page.set_viewport_size(dict(width=600,height=350))
            show('follow')
            page.fill('#query','k y'.replace(' ',''))
            wait_for(page,'!pending && rows.some(x=>x.name==="科研管理")')
            page.keyboard.press('Enter')
            page.wait_for_timeout(180)
            assert any(x['op']=='go' and x['path'].endswith('科研管理') for x in log)
            assert not errors,errors
            print('PASS: quick files, pinyin, temporary and indexed fulltext',actual,'handoff, folder query')
    finally:
        proc.stdin.close()
        proc.wait(timeout=30)
