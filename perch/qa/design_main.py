"""Verify the quick-window preferences in the main UI.
Run next to main_protocol.py. Optional argument: PNG filename for the initial settings.
"""
from pathlib import Path
import sys

if not (Path(__file__).parent / 'main_ui.py').exists():
    sys.path.insert(0, str(Path.cwd() / 'perch' / 'qa'))
from main_ui import audit, chromium, find_project, wait_for
from main_protocol import BRIDGE, transfer

project = find_project().resolve()
errors = []

with chromium() as browser:
    page = browser.new_page(viewport={"width": 1220, "height": 668}, device_scale_factor=1.25)
    page.set_default_timeout(4000)
    page.on("pageerror", lambda exc: errors.append(str(exc)))
    page.add_init_script(BRIDGE)
    page.goto((project / 'ui/index.html').as_uri())
    transfer(page, 'settings')
    page.wait_for_selector('#glass')
    assert page.input_value('#resumeMinutes') == '10' and page.input_value('#glass') == 'true'
    if len(sys.argv) > 1:
        page.mouse.move(0,0)
        page.evaluate('document.activeElement.blur()')
        page.evaluate('document.fonts.ready')
        page.screenshot(path=sys.argv[1])

    page.evaluate("""receive({data:{event:'quickStats', info:{hotkey:'DoubleCtrl',registered:true,shortcutCount:3,lastReady:{ms:248,cold:true,foreground:false}}}})""")
    assert '3 次快捷键' in page.inner_text('#quickStats') and '248 毫秒' in page.inner_text('#quickStats') and '未在前台' in page.inner_text('#quickStats')
    page.evaluate("""receive({data:{event:'quickStats', info:{hotkey:'DoubleCtrl',registered:true,shortcutCount:4,lastReady:{ms:0,cold:false,foreground:true}}}})""")
    assert '不足 1 毫秒' in page.inner_text('#quickStats') and '未在前台' not in page.inner_text('#quickStats')
    for minute, glass in [(2,False), (0,False), (30,True), (10,True)]:
        page.select_option('#resumeMinutes', str(minute))
        page.select_option('#glass', str(glass).lower())
        assert page.is_enabled('#save')
        page.evaluate('refresh()')
        assert page.input_value('#resumeMinutes') == str(minute)
        assert page.input_value('#glass') == str(glass).lower()
        page.click('#save')
        wait_for(page, '!settingsTouched')
        assert page.evaluate('typeof saved.resumeMinutes==="number" && typeof saved.glass==="boolean"')
        assert page.evaluate('saved.resumeMinutes') == minute
        assert page.evaluate('saved.glass') is glass
        page.evaluate('fillSettings(saved)')
        assert page.input_value('#resumeMinutes') == str(minute)
        assert page.input_value('#glass') == str(glass).lower()
    for w in [363, 536, 831, 951, 1180, 1440]:
        page.set_viewport_size(dict(width=w,height=640))
        for tab in ['folders','status','settings']:
            page.click('nav [data-page='+tab+']')
            audit(page)
    assert not errors, errors
    print('PASS 4 quick settings save/restore combinations, legacy defaults, 18 page layouts')
