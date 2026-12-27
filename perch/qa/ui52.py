"""Passive chrome, clipboard and compact help checks in local Chromium.
Use synthetic bridge data only. Run python perch/qa/ui52.py.
"""
from alignment27 import BRIDGE
from main_ui import chromium, find_project, wait_for

UI = find_project().resolve() / "ui"


def styles(page, css, expected):
    seen = page.evaluate("""css => css.split(',').map(sel=>{
      const el=document.querySelector(sel);
      return [sel,el&&getComputedStyle(el).userSelect]
    })""", css)
    assert all(value == expected for _, value in seen), (seen, expected)


def passive(page, selector):
    el = page.locator(selector).first
    el.dblclick()
    assert not page.evaluate('window.getSelection().toString()'), selector


def selection(page, selector, part=False):
    el = page.locator(selector).first
    el.scroll_into_view_if_needed()
    if part:
        r = el.bounding_box()
        x, y = r['x'] + 1, r['y'] + r['height'] / 2
        page.mouse.move(x, y)
        page.mouse.down()
        page.mouse.move(x + 43, y, steps=12)
        page.mouse.up()
    else:
        el.evaluate('e=>window.getSelection().selectAllChildren(e)')
    copied = page.evaluate('window.getSelection().toString()')
    assert copied.strip(), selector
    if part:
        assert copied != el.inner_text()
    page.keyboard.press("Control+c")
    page.evaluate("""()=>{
      const t=document.createElement('textarea');t.id='pasteCheck';
      document.body.append(t);t.focus()
    }""")
    page.keyboard.press("Control+v")
    assert page.input_value("#pasteCheck").strip() == copied.strip(), selector
    page.evaluate("document.querySelector('#pasteCheck').remove()")


def exercise(browser, w, h, dpr):
    page = browser.new_page(viewport=dict(width=w, height=h), device_scale_factor=dpr,
                            locale='zh-CN', reduced_motion='reduce')
    page.set_default_timeout(3600)
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.add_init_script(BRIDGE.replace("const s=sample;", "(window.sent??=[]).push(msg.op);const s=sample;"))
    page.goto((UI / "index.html").as_uri())
    wait_for(page, '!!state&&!!state.roots.length')
    page.evaluate("clearTimeout(pollTimer);changePage('folders')")
    passive(page, '#folders h1')
    styles(page, '#folders h1,#driveHint span,#rootList .officeMeta small', 'none')
    styles(page, '.pathbtn,#answerText,#ocrResult,#previewName,#excerpt,#error', 'text')
    selection(page, '#rootList .root:nth-child(2) .pathbtn', True)
    assert page.evaluate("!sent.includes('copy')")
    page.locator('#rootList .pathbtn').nth(1).click()
    assert page.evaluate("sent.includes('copy')")
    guide = page.locator('#indexGuide summary')
    assert not page.is_visible('#semanticHint')
    guide.focus()
    page.keyboard.press('Enter')
    assert page.is_visible('#semanticHint')
    guide.click()
    assert not page.is_visible('#semanticHint')
    page.evaluate("changePage('status')")
    passive(page, '#files')
    page.click('#toggleIssues')
    page.wait_for_selector('#issues .issue')
    styles(page, '#files,#chunks,#vectors,#coverage,#speed,#vecHelp', 'none')
    styles(page, '#issues .issue p,#storagePath,#current', 'text')
    selection(page, '#issues .issue p')
    selection(page, '#storagePath')
    page.evaluate("changePage('settings');setTab('all')")
    passive(page, '#title-density')
    sizes = page.evaluate("""()=>Array.from(document.querySelectorAll('#prefs h2 .modelHelp'),b=>[
      parseFloat(getComputedStyle(b,'::after').width),b.parentElement.querySelector('svg').getBoundingClientRect().width,
      b.getBoundingClientRect().width,b.getBoundingClientRect().height])""")
    assert len(sizes)>=14 and all(0<a<b and min(c,d)>=24 for a,b,c,d in sizes), sizes
    page.evaluate("changePage('search')")
    passive(page, '#empty h2')
    page.click('[data-mode=keyword]')
    page.fill('#query', '技术评审')
    page.press('#query', 'Enter')
    page.wait_for_selector('.hit')
    styles(page, '.hit,#pageNum,#resultCount,#notice', 'none')
    if w>=900:
        page.wait_for_selector('#excerpt')
        selection(page, '#excerpt')
        selection(page, '#fullPath', True)
    page.evaluate("startOcr({})")
    page.fill('#ocrResult', '原文 123')
    page.press('#ocrResult', 'Control+a')
    page.press('#ocrResult', 'Control+c')
    page.press('#ocrResult', 'End')
    page.press('#ocrResult', 'Control+v')
    assert page.input_value('#ocrResult') == '原文 123原文 123'
    assert not errors, errors
    print('PASS', w,h,dpr,'main pages, native copy and path drag, folder guide, OCR,', len(sizes),'compact help targets')
    page.close()


def tools(browser):
    page = browser.new_page(locale='zh-CN')
    page.add_init_script(BRIDGE)
    for name, passive_chrome, data in (
        ('quick','body,#noticeText','#query,#reader,#taskBody,#objectPath'),
        ('convert','body,#folder','#range'),
        ('capture','body,#recognition','#label,#recognized,#textLayer')
    ):
        page.goto((UI / (name+'.html')).as_uri())
        styles(page, passive_chrome, 'none')
        styles(page, data,'text')
        print('PASS',name,'selection styles')
    page.close()


if __name__ == '__main__':
    with chromium() as browser:
        for dims in ((1130,710,1), (855,615,1.25),(390,520,2)):
            exercise(browser,*dims)
        tools(browser)
