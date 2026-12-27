"""Chromium CSS and scaling smoke tests with synthetic data.

The physical display matrix estimates a 48 DIP taskbar and a 16 x 40 DIP
window frame. This exercises WebView layouts, not actual desktop messages.
Use on Windows alongside mixed-DPI monitor drag and unplug tests.
"""
from argparse import ArgumentParser

from main_protocol import BRIDGE, transfer
from main_ui import chromium, find_project, audit, wait_for

parser = ArgumentParser(description=__doc__)
parser.add_argument('--standard', action='store_true', help='Use standard density instead of compact')
if parser.parse_args().standard:
    BRIDGE = BRIDGE.replace("density:'compact'", "density:'standard'")
ui = find_project().resolve() / 'ui'
screens = [
    (1920, 1080, 1), (1366, 768, 1.25), (1920, 1080, 1.5),
    (1366, 768, 1.75), (3840, 2160, 2), (1366, 768, 2),
    (1920, 1080, 2.5), (3840, 2160, 3), (3840, 2160, 4),
    (1024, 768, 2.5), (1024, 768, 2), (1280, 720, 2),
]
errors = []


def check_inside(page, selector):
    loc = page.locator(selector).first
    loc.scroll_into_view_if_needed()
    bounds = loc.bounding_box()
    v = page.viewport_size
    assert bounds and bounds['width'] > 0 and bounds['height'] > 0, selector
    for k, length in [('x', 'width'), ('y', 'height')]:
        assert bounds[k] >= -1 and bounds[k] + bounds[length] <= v[length] + 1, (
            selector, v, bounds)


def run(browser, w, h, scale):
    width = int(w / scale)
    height = int(h / scale) - 48

    def frame(x, y):
        return dict(width=min(x, width)-16, height=min(y, height)-40)

    p = browser.new_page(viewport=frame(1216, 790), device_scale_factor=scale,
                         locale='zh-CN', reduced_motion='reduce')
    p.set_default_timeout(2500)
    p.on('pageerror', lambda e: errors.append(e.stack))
    p.add_init_script("if (!location.pathname.endsWith('convert.html')) {" + BRIDGE + "}")
    p.goto((ui / 'index.html').as_uri())
    wait_for(p, "!!state && items.length>0")
    assert p.evaluate("devicePixelRatio") == scale
    for mode in ('file', 'keyword', 'hybrid'):
        transfer(p, mode)
        audit(p)
        check_inside(p, '#query')
        assert p.evaluate("document.querySelector('#list').clientHeight>=55")
        check_inside(p, '#nextPage')
    for name in ('folders', 'status', 'settings'):
        p.click('nav [data-page='+name+']')
        audit(p)
    p.click('[data-pref=keys]')
    assert not p.is_visible('#save')
    p.evaluate("$('follow').click()")
    check_inside(p, '#save')
    p.evaluate("$('follow').click()")
    assert not p.is_visible('#save')
    p.set_viewport_size(dict(width=min(680, width-12), height=min(398, height-12)))
    p.goto((ui / 'quick.html').as_uri())
    for mode in ('quick', 'follow'):
        p.evaluate("""mode=>receive({data:{event:'show',mode,theme:'mint',
          expanded:mode==='follow',folders:[],hotkey:'DoubleCtrl'}})""", mode)
        check_inside(p, '#query')
        check_inside(p, '#close')
    p.set_viewport_size(frame(678, 668))
    p.goto((ui / 'convert.html').as_uri())
    check_inside(p, '#start')
    check_inside(p, '#add')
    p.set_viewport_size(frame(970, 820))
    p.goto("about:blank")
    p.evaluate(BRIDGE.replace("let result = true;", """
        let result = true;
        if(msg.op==='panelInit')result={kind:'reader',item:{...docs[0],loaded:true},
            mode:'keyword',term:'专家'};"""))
    html = (ui / 'index.html').read_text().replace(
        '<head>', '<head><meta name="perch-panel" content="1">')
    p.set_content(html)
    p.wait_for_selector('.studioReader')
    check_inside(p, '#open')
    assert p.locator('#excerpt').bounding_box()['height'] > 30
    assert not errors, errors
    p.close()
    print(f'PASS {w} x {h} at {scale*100:g}%', flush=True)


with chromium() as browser:
    for screen in screens:
        run(browser, *screen)
