"""Run in Chromium via python -B qa/interaction17.py. The WebView is mocked.
No file or browser is launched. A frozen clock makes the 85 ms race deterministic.
"""
from pathlib import Path
from main_protocol import BRIDGE
from main_ui import chromium, wait_for


UI = Path(__file__).resolve().parents[1] / 'ui'
MOCK = BRIDGE.replace('queueMicrotask(', """
    if (msg.op==='search' && window.delayed) {
      window.flush = () => window.receive({data:{id:msg.id,result}});
      return;
    }
    queueMicrotask(""")
errors = []


def page(browser, quick):
    p = browser.new_page(viewport={'width': 675 if quick else 1240,
                                   'height': 440 if quick else 820}, locale='zh-CN')
    p.on('pageerror', lambda err: errors.append(str(err)))
    p.add_init_script(MOCK.replace("if (msg.op === 'ready')", 'if(false)') if quick else MOCK)
    p.goto((UI / ('quick.html' if quick else 'index.html')).as_uri())
    if quick:
        p.evaluate("receive({data:{event:'show',mode:'quick',hotkey:'DoubleCtrl',sites:webDefaults}})")
        wait_for(p, 'active&&!pending&&rows.length>0')
    else:
        wait_for(p, '!!state&&items.length>0')
    p.clock.install()
    p.clock.pause_at(p.evaluate('Date.now()+1000'))
    return p


def web_exit(browser, quick):
    p = page(browser, quick)
    ev = p.evaluate
    for alias, by_mouse in [('bing', False), ('bd', not quick)]:
        p.fill('#query', '.' + alias + ' 临时搜索')
        assert p.is_visible('#typeTag')
        if by_mouse:
            ev("document.querySelector('[data-mode=file]').click()")
        else:
            p.keyboard.press('Control+k')
        p.clock.fast_forward(100)
        assert not p.is_visible('#typeTag') and not p.input_value('#query')
        assert ev("mode==='file'&&document.activeElement===$('query')")
        assert ev('rows.length>0' if quick else "!items.length && !document.getElementById('emptyWrap').hidden")
        p.keyboard.insert_text('纯本地词')
        p.clock.fast_forward(1400)
        assert not ev("req.some(x=>x.op==='webSearch')")
        assert ev("req.some(x=>x.op==='search'&&x.q==='纯本地词'&&x.mode==='file')")
    print('PASS', 'quick' if quick else 'main', 'local mode exits web, cancels timer and restores results')
    p.close()


def navigation(browser):
    p = page(browser, False)
    ev, key = p.evaluate, p.keyboard.press
    ev("req.length=0")
    p.fill('#query', '专家意见')
    key('ArrowDown')
    key('Enter')
    p.clock.fast_forward(160)
    assert ev("req.filter(x=>x.op==='open').map(x=>x.doc)") == [2]
    assert ev("req.filter(x=>x.op==='search').length===1")
    p.fill('#query', '待修订')
    key('ArrowDown')
    p.fill('#query', '另一个词')
    p.clock.fast_forward(150)
    assert ev('selected===0')
    ev('req.length=0;window.delayed=true')
    p.fill('#query', '较慢的搜索')
    key('ArrowDown')
    p.clock.fast_forward(130)
    assert ev('busy')
    key('ArrowDown')
    key('ArrowDown')
    key('ArrowUp')
    key('Control+Enter')
    assert ev("req.filter(x=>x.op==='search').length===1")
    ev('flush()')
    assert ev("req.filter(x=>x.op==='open').map(x=>[x.doc,x.reveal])") == [[3, True]]
    for abandon in ["$('query').blur();$('query').focus()", "changePage('settings')",
                    "window.dispatchEvent(new Event('blur'))", "reset()"]:
        ev("changePage('search');req.length=0")
        p.fill('#query', '取消操作')
        key('ArrowDown')
        key('Enter')
        assert ev('busy')
        ev(abandon)
        ev('flush()')
        assert not ev("req.some(x=>x.op==='open')")
    print('PASS debounce, in-flight navigation, one request, Ctrl+Enter and abandoned searches')
    p.close()


def converter(browser):
    p = browser.new_page(viewport={'width': 550, 'height': 625}, locale='zh-CN')
    p.on('pageerror', lambda err: errors.append(str(err)))
    p.add_init_script("window.chrome=window.chrome||{};window.req=[];"
                      "chrome.webview={postMessage:m=>req.push(m.op),addEventListener:()=>{}}")
    p.goto((UI / 'convert.html').as_uri())
    ev = p.evaluate
    ev("receive({type:'state',office:true,auto:true,"
       "files:[{kind:'text',name:'甲.docx',path:'D:\\\\甲.docx',ext:'docx'}]})")
    p.locator('#formats button').nth(1).focus()
    p.keyboard.press('Space')
    assert ev("document.activeElement.matches('#formats [aria-pressed=true]')&&format==='png'")
    p.keyboard.press('Tab')
    p.keyboard.press('Enter')
    assert ev("document.activeElement.matches('#formats [aria-pressed=true]')&&format==='jpg'")
    p.focus('#range')
    ev("document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',isComposing:true,bubbles:true}))")
    ev("document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',keyCode:229,bubbles:true}))")
    p.keyboard.down('Control')
    p.keyboard.down('o')
    p.keyboard.down('o')
    p.keyboard.up('o')
    p.keyboard.up('Control')
    assert ev('req') == ['ready', 'add']
    ev('lock(true)')
    p.keyboard.press('Escape')
    p.keyboard.press('Control+o')
    ev('lock(false)')
    p.keyboard.press('Escape')
    assert ev('req') == ['ready', 'add', 'close']
    print('PASS converter focus continuity, IME Escape, key repeat and busy state')
    p.close()


with chromium() as browser:
    web_exit(browser, False)
    web_exit(browser, True)
    navigation(browser)
    converter(browser)
    assert not errors, errors
