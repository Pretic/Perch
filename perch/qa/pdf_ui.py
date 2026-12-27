"""Offline UI and PDFium integration. Run from source root with PyMuPDF + Chromium."""
from main_ui import chromium, find_project, Bridge, wait_for, audit
from dedup import EXE
import time, subprocess, tempfile, fitz
from pathlib import Path
with tempfile.TemporaryDirectory() as temp:
    root=Path(temp).resolve()
    docs=root/'我的资料'
    docs.mkdir()
    with fitz.open() as d:
        first=d.new_page(width=400,height=600)
        first.draw_rect((40,40,320,500),fill=(0,.5,.4))
        second=d.new_page(width=640,height=440)
        second.insert_text((60,110),'Perch PDF page marker',fontsize=18)
        d.save(docs/'样本.pdf')
    (docs/'其他文件.txt').write_text('纯文本')
    with subprocess.Popen([EXE,root/'index'],stdin=-1,stdout=-1,text=True) as p, chromium() as browser:
        bridge=Bridge(p,docs,False)
        calls=[];errors=[]
        def host(m):
            calls.append(m)
            return bridge.request(m)
        host(dict(op='add',path=str(docs)))
        host(dict(op='semantic',path=str(docs),enabled=False,full=True))
        for _ in range(100):
            if host(dict(op='status'))['result']['indexed']==2:break
            time.sleep(.05)
        page=browser.new_page(viewport=dict(width=1366,height=825))
        page.on('pageerror',lambda exc:errors.append(str(exc)))
        page.expose_function('askHost',host)
        page.add_init_script("""window.chrome=window.chrome||{};chrome.webview={
        addEventListener: (_,cb)=>window.receive=cb,
        postMessage: async msg=>window.receive({data:await window.askHost(msg)})}""")
        page.goto((find_project().resolve()/'ui/index.html').as_uri())
        page.set_default_timeout(5000)
        page.select_option("#root", index=1)
        wait_for(page,"items.some(x=>x.ext==='pdf')")
        page.locator('.hit').filter(has_text='样本.pdf').first.click()
        assert not any(c['op']=='pdfPage' for c in calls)
        page.click('#pdfView')
        wait_for(page,'pdf?.page===1')
        assert page.locator('#pdfSheet img').evaluate("x=>x.naturalHeight===1500")
        page.click('#next')
        wait_for(page,'pdf?.page===2')
        assert page.locator('#pdfSheet img').evaluate("x=>x.naturalWidth===1100")
        page.click('#pdfView')
        assert page.is_visible('#fileCard') and not page.is_visible('#pdfSheet')
        page.click('[data-mode=hybrid]')
        page.fill('#query','marker')
        page.locator('#query').press('Enter')
        wait_for(page,'items.length===1&&!busy')
        assert page.locator('#excerpt mark').inner_text()=='marker'
        page.click('#pdfView')
        wait_for(page,'pdf?.page===2')
        page.click('#prev')
        wait_for(page,'pdf?.page===1')
        page.click('#pdfView')
        assert page.locator('#excerpt mark').inner_text()=='marker'
        page.click('#pdfView')
        wait_for(page,'pdf?.page===2')
        page.click('#previewToggle')
        assert page.locator('#pdfSheet img').count()==0
        assert not errors,errors
        print('PASS UI deferred PDF request, page 2 first text hit, page turn, return and release')
        p.stdin.close()
