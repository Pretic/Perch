"""Exercise selection and saved-state behavior using an emulated WebView2 bridge.
Run beside main_ui.py and main_protocol.py. Optional argument: screenshot path.
"""
from pathlib import Path
import sys
if not (Path(__file__).parent/'main_ui.py').exists():
    sys.path.insert(0,str(Path.cwd()/'perch'/'qa'))
from main_ui import audit, chromium, find_project, wait_for
from main_protocol import BRIDGE, transfer

project=find_project().resolve()
errors=[]
with chromium() as browser:
    page=browser.new_page(viewport=dict(width=1310,height=810))
    page.set_default_timeout(4600)
    page.on('pageerror',lambda exc: errors.append(str(exc)))
    page.add_init_script(BRIDGE)
    page.goto((project/'ui/index.html').as_uri())
    click=page.click
    read=page.evaluate
    def types():
        return read("checkedBodyTypes()")
    def pick(key):
        click(f'.scopeGrid label:has(input[value="{key}"])')
    def preset(key):
        click(f'[data-scope="{key}"]')
    def save():
        click('#save')
        wait_for(page,"!settingsTouched")
    transfer(page,'keyword')
    assert page.is_visible('#list .hit')
    transfer(page,'settings')
    assert page.is_checked('#autoFollow')
    if len(sys.argv)>2:
        page.locator('.section:has(#autoFollow)').screenshot(path=sys.argv[2])
    page.uncheck('#follow')
    assert page.is_enabled('#autoFollow') and page.is_checked('#autoFollow')
    save()
    assert read('!saved.follow&&saved.autoFollow')
    page.check('#follow')
    page.uncheck('#autoFollow')
    save()
    assert read('saved.follow&&!saved.autoFollow')
    defaults=['word','excel','ppt','pdf','text']
    assert types()==defaults
    assert read("fixedScope.indeterminate && bodyChecks.length===6 && !saved.bodyTypes.includes('ofd')")
    preset('all')
    assert types()==defaults+['other','ofd']
    preset('default')
    pick('ppt')
    pick('text')
    assert types()==['word','excel','pdf','ofd']
    read("saved.excluded='other folder';refresh()")
    assert types()==['word','excel','pdf','ofd'] and page.input_value('#excluded')==''
    page.fill('#excluded','临时资料')
    page.select_option('#threads','3')
    assert len(page.query_selector_all('#bodyScope input:checked'))==3
    wait_for(page,"document.fonts.status==='loaded'")
    if len(sys.argv)>1:
        page.mouse.move(0,0)
        read("document.activeElement.blur();document.querySelector('#settings').scrollTop=100000")
        page.wait_for_timeout(150)
        page.locator('#bodyScope').screenshot(path=sys.argv[1])
    save()
    assert read('saved.bodyTypes')==types() and read("saved.excluded==='临时资料'&&saved.threads===3&&saved.follow")
    click('nav [data-page=search]')
    assert not page.is_visible('#list .hit') and page.input_value('#query')=='专家'
    assert not page.is_visible('button[data-type=ppt]')
    assert page.is_visible('button[data-type=fixed]')
    page.keyboard.press('Enter')
    assert page.is_visible('#list .hit')
    transfer(page,'file')
    # On short windows the file view moves all types to a native picker.
    assert page.is_visible('#kindPicker')
    assert read("!document.querySelector('#kind option[value=ppt]').disabled")
    page.set_viewport_size(dict(width=1310,height=1300))
    assert page.is_visible('button[data-type=ppt]')
    page.set_viewport_size(dict(width=1310,height=810))
    click('nav [data-page=settings]')
    preset('none')
    assert not types() and '仅搜索文件名' in page.inner_text('#scopeHelp')
    save()
    assert read('saved.bodyTypes')==[]
    count=read("req.filter(x=>x.op==='search').length")
    transfer(page,'keyword')
    page.keyboard.press('Enter')
    assert page.is_visible('button[data-op=bodyScope]') and count==read("req.filter(x=>x.op==='search').length")
    click('button[data-op=bodyScope]')
    assert read("document.activeElement.value==='word'")
    page.keyboard.press('Space')
    assert types()==['word']
    preset('all')
    assert types()==defaults+['other','ofd']
    preset('none')
    pick('other')
    save()
    transfer(page,'keyword')
    assert page.is_visible('button[data-type=text]') and not page.is_visible('button[data-type=word]')
    transfer(page,'settings')
    preset('none')
    read("setBodyChecks(['ofd'])")
    assert types()==['ofd'] and read("fixedScope.indeterminate")
    pick('pdf')
    assert types()==['pdf','ofd']
    pick('pdf')
    assert types()==[]
    pick('pdf')
    save()
    transfer(page,'keyword')
    assert page.is_visible('button[data-type=fixed]') and not page.is_visible('button[data-type=ofd]')
    transfer(page,'settings')
    for density in ['standard','compact']:
        page.select_option('#density',density)
        for w in [363,390,536,720,798,853,982,1065,1180,1278,1470,1920]:
            page.set_viewport_size(dict(width=w,height=680))
            audit(page)
            assert read("Array.from(document.querySelectorAll('#bodyScope *')).every(el=>el.clientWidth<2||el.scrollWidth<=el.clientWidth+2)"),(w,density)
    assert not errors,errors
    print("PASS default and independent autoFollow, 6 cards, 7 formats, presets, draft edits, saved settings, invalidation, zero scope, accessible keyboard input, 24 layouts")
