"""Exercise quick.html against the native popup contract in Chromium (no disk index needed)."""
from pathlib import Path
import os
from playwright.sync_api import sync_playwright

out = Path(__file__).resolve().parent
project = out.parent if (out.parent / 'ui/quick.html').is_file() else out.parent / 'perch'
out=Path(os.environ.get('PERCH_QA_CAPTURE',out))
out.mkdir(parents=True,exist_ok=True)
local = project.parent / 'chrome/usr/lib/chromium/chromium-headless-shell'
chrome = os.environ.get('PERCH_TEST_BROWSER') or os.environ.get('PERCH_CHROMIUM') or (str(local) if local.is_file() else None)
folder = 'D:\\PerchDemo\\Example\\20300101演示区'
names = [
    '星橙（示例）展品主题调研报告-待办事项0123.docx',
    '（策展小组）星橙示例展品巡展流程及场馆布置指导手册.pptx',
    '20300101星橙示例展品巡展布置演示成果.zip',
    '（布景小组）星橙示例展品巡展流程及场馆布置指导手册.pptx',
    '（讲解小组）星橙示例展品巡展流程及场馆布置指导手册.pptx',
    '星橙示例展品讲解课程试讲评估报告20300101v2.docx',
    '星橙示例展品巡展课程及布景衔接优化建议20300101v2.docx',
] + ['展品清点记录%02d.xlsx' % i for i in range(1, 79)]
files = [dict(id=i+1, path=folder+'\\'+name, name=name, ext=name.split('.')[-1], sz=123,
              mt=1796700000000000000, kind='archive' if name.endswith('.zip') else 'file')
         for i, name in enumerate(names)]
texts = [dict(x, id=-x['id'], text='演示'*40+'展品清单 <script>alert()</script>'+'资料'*500,
              loc='正文 · 第 3 页') for x in files]

with sync_playwright() as playwright:
    browser = playwright.chromium.launch(executable_path=chrome, headless=True)
    p = browser.new_page(viewport=dict(width=680, height=456),device_scale_factor=1.5)
    p.set_default_timeout(2400)
    calls, errors = [], []
    finished, fail, changed = False, False, False

    def host(req):
        if req['op']=='fit':return dict(id=req['id'],result=True)
        calls.append(req)
        op = req['op']
        if op == 'open' and fail:
            return dict(id=req['id'], error='文件已移动，请刷新后重试')
        result = True
        if op in ('search','scanResults','cancelScan'):
            body = op != 'search' or req['mode'] == 'keyword'
            data = texts if body else files if req.get('q') == '清点' else files[:16]
            if changed:
                data = data[:3]
            begin = req.get('offset',0)
            result = dict(items=data[begin:begin+req['limit']], total=len(data), ms=39)
            if body:
                result.update(scan=9,finished=finished)
        return dict(id=req['id'],result=result)

    p.on('pageerror',lambda e:errors.append(str(e)))
    p.expose_function('askHost',host)
    p.add_init_script("""window.chrome=window.chrome||{};chrome.webview={
        addEventListener:(_,fn)=>window.receive=fn,
        postMessage:async r=>window.receive({data:await window.askHost(r)})}""")
    p.goto((project / 'ui/quick.html').as_uri())
    def emit(event='show',mode='quick',resume=None,glass=False,enabled=True):
        p.evaluate('data=>window.receive({data})',dict(event=event, mode=mode, resume=resume, folders=[], glass=glass, resumeEnabled=enabled))
        p.wait_for_timeout(60)
    def fill(query):
        p.fill('#query',query)
        p.wait_for_timeout(100)
    def key(k):
        p.keyboard.press(k)
        p.wait_for_timeout(75)
    def open_latest():
        p.wait_for_timeout(75)
        assert calls[-1]['op']=='hide' and 'forget' not in calls[-1]
        req=next(r for r in reversed(calls) if r['op']=='open')
        emit('hidden')
        return req
    def resume(s):
        before=len(calls)
        emit(resume=s)
        assert not calls[before:],calls[before:]
        assert p.evaluate('q.selectionStart===0&&q.selectionEnd===q.value.length&&document.activeElement===q')
        assert p.evaluate('restored && !pending && !scan?.live')
        assert p.locator('#list [aria-selected=true]').get_attribute('data-idx')==str(s['chosen'])
        assert p.locator('#resumeLabel').is_visible()
        assert abs(p.evaluate('list.scrollTop') - s['scrollTop']) <= 1
    def layout():
        for w in (850, 745, 680, 661, 640, 596, 580, 546, 485, 420, 380, 320):
            p.set_viewport_size(dict(width=w,height=456))
            overflow=p.evaluate("""[...document.querySelectorAll('body,header,footer,.item,.tools,.side,#total')].filter(x=>x.clientWidth&&x.scrollWidth>x.clientWidth+1).map(x=>[x.id||x.className,x.scrollWidth,x.clientWidth])""")
            assert not overflow,(w,overflow)
        p.set_viewport_size(dict(width=680,height=456))

    emit()
    key('Enter')
    assert 'resume' not in open_latest()
    emit()
    fill('展品')
    p.click('#row0 .name')
    s=open_latest()['resume']
    assert s['q']=='展品' and len(s['opened'])==1 and 'sz' not in s['items'][0]
    resume(s)
    key('ArrowDown')
    key('Enter')
    s=open_latest()['resume']
    resume(s)
    assert len(s['opened'])==2 and p.locator('.seen').count()==2
    p.mouse.move(0,0)
    layout()
    p.screenshot(path=str(out/'resume.png'))
    emit(resume=s,glass=True)
    assert p.evaluate("getComputedStyle(document.documentElement).backgroundColor==='rgba(0, 0, 0, 0)'")
    # Approximate an already blurred desktop for the preview only. DWM is Windows-only.
    p.evaluate("""document.documentElement.style.background='radial-gradient(ellipse at 8% 97%,#87c2fd,transparent 63%),radial-gradient(ellipse at 85% 30%,#a188ff,transparent 68%),linear-gradient(140deg,#54d8c9,#ffba86)'""")
    p.screenshot(path=str(out/'glass.png'))
    p.evaluate("document.documentElement.style.removeProperty('background')")
    before=len(calls)
    emit('hidden')
    assert len(calls)==before
    resume(s)
    assert p.evaluate("!document.documentElement.classList.contains('glass')")
    p.keyboard.insert_text('清点')
    p.wait_for_timeout(120)
    assert p.input_value('#query')=='清点' and calls[before]['op']=='forgetResume'
    key('PageDown')
    for _ in range(10):
        p.keyboard.press('ArrowDown')
    key('Control+Enter')
    req=open_latest()
    s2=req['resume']
    assert req['reveal'] and req['expectedPath']==files[46]['path'] and s2['chosen']==10
    assert len(s2['items'])==36 and s2['offset']==36 and s2['scrollTop']>0
    resume(s2)
    key('PageUp')
    assert calls[-1]['op']=='search' and calls[-1]['offset']==0
    resume(s2)
    changed=True
    key('PageDown')
    assert p.locator('#emptyButton').inner_text()=='返回第一页'
    p.click('#emptyButton')
    p.wait_for_timeout(100)
    assert p.locator('.item').count()==3 and calls[-1]['offset']==0
    changed=False
    key('Control+f')
    key('Enter')
    key('ArrowDown')
    key('Enter')
    req=open_latest()
    t=req['resume']
    assert req['entry'] and req['doc']==2 and t['mode']=='keyword' and t['live']
    assert '展品' in t['items'][0]['text'] and len(t['items'][0]['text'])<=151
    resume(t)
    assert '部分' in p.inner_text('#total') and p.locator('#list script').count()==0
    layout()
    before=len(calls)
    p.wait_for_timeout(580)
    assert len(calls)==before
    key('Enter')
    assert open_latest()['resume']['live']
    resume(t)
    finished=True
    key('PageDown')
    assert calls[-1]['op']=='search' and calls[-1]['offset']==36
    key('Enter')
    complete=open_latest()['resume']
    assert not complete['live']
    resume(complete)
    assert '部分' not in p.inner_text('#total')
    key('F5')
    assert calls[-1]['op']=='search' and calls[-1]['offset']==0
    assert calls[-2]['op']=='forgetResume'
    resume(s)
    fail=True
    key('ArrowDown')
    key('Enter')
    assert calls[-1]['op']=='open' and p.locator('#notice.warn').is_visible()
    assert p.locator('.seen').count()==2
    assert p.evaluate("document.querySelector('#notice').getBoundingClientRect().bottom <= document.querySelector('body > footer.expandedOnly').getBoundingClientRect().top")
    fail=False
    p.click('#reload')
    p.wait_for_timeout(75)
    assert calls[-1]['op']=='search' and calls[-2]['op']=='forgetResume'
    for control in ('Escape','#close','#clear','#keyword','#toMain'):
        resume(s)
        before=len(calls)
        if control.startswith('#'):
            p.click(control)
            p.wait_for_timeout(80)
        else:
            key(control)
        assert calls[before]['op']=='forgetResume',control
        if control in ('Escape','#close'):
            assert calls[-1]['op']=='hide' and calls[-1]['forget']
    resume(s)
    before=len(calls)
    p.dispatch_event('#query','compositionstart')
    p.fill('#query','shi')
    key('Enter')
    assert len(calls)==before
    p.dispatch_event('#query','compositionend')
    p.wait_for_timeout(140)
    assert calls[before]['op']=='forgetResume' and calls[-1]['q']=='shi'
    emit(mode='follow',resume=s)
    assert p.input_value('#query')=='' and not p.locator('#resumeLabel').is_visible()
    emit(resume=s,enabled=False)
    assert p.input_value('#query')=='' and not p.locator('#resumeLabel').is_visible()
    fill('展品')
    key('Enter')
    assert 'resume' not in open_latest()
    assert not errors,errors
    browser.close()
    print('PASS quick resume, paging, stale results, opened marks, retyping, scroll, full text, no automatic queries, F5, errors, IME, dismissal, folder isolation, layout, glass toggle, opt-out')
