"""End-to-end WebView motion budgets. Uses synthetic UI messages only."""
from main_ui import chromium, find_project, wait_for
from main_protocol import BRIDGE
from palette_views import SAMPLE

UI = find_project().resolve() / 'ui'
CYCLES = ('dawn', 'day', 'breeze', 'sunset', 'dusk')
MOCK = SAMPLE.replace('empty:true', 'empty:false').replace('let result=true;', """
    let result=true;
    if(msg.op==='installation')result={installed:true,dataDir:'D:/Demo'};
    if(msg.op==='appearance')result={theme:msg.theme};
""")
PROBE = """document.getAnimations().map(a => [a.animationName || a.transitionProperty ||
  a.effect.pseudoElement || 'WAAPI', a.effect.getTiming().duration, a.effect.getTiming().iterations])"""


def act(p, js='', quiet=False):
    observed = p.evaluate('() => {' + js + ';return ' + PROBE + '}')
    assert all(0 < ms <= 360 and count == 1 for _, ms, count in observed), (js, observed)
    if quiet:
        assert not observed, (js, observed)
    return [name for name, _, _ in observed]


def after_frame(p, js):
    observed = p.evaluate('() => {' + js + ';return new Promise(resolve=>requestAnimationFrame(()=>resolve(' + PROBE + ')))}')
    assert all(0 < ms <= 360 and count == 1 for _, ms, count in observed), (js, observed)
    return [name for name, _, _ in observed]


def idle(p):
    p.wait_for_timeout(440)
    act(p, quiet=True)


def main(browser):
    errors = []
    p = browser.new_page(viewport={'width': 1160, 'height': 765}, locale='zh-CN')
    p.on('pageerror', lambda e: errors.append(str(e)))
    p.add_init_script(MOCK)
    p.goto((UI / 'index.html').as_uri())
    wait_for(p, '!!state')
    idle(p)
    for selector in ('#submit', '#launchQuick'):
        box = p.locator(selector).bounding_box()
        x, y = box['x'] + box['width']/2, box['y'] + box['height'] - .5
        p.mouse.move(x, y)
        p.wait_for_timeout(190)
        assert p.evaluate("([s,x,y])=>!!document.elementFromPoint(x,y)?.closest(s)",[selector,x,y])
    p.mouse.move(1, 1)
    idle(p)
    assert '::after' in after_frame(p, "setMode('keyword')")
    idle(p)
    assert '::before' in after_frame(p, "changePage('settings')")
    idle(p)
    assert '::after' in after_frame(p, "setTab('appearance')")
    idle(p)
    act(p, "document.querySelector('#perchChoices input[value=auto]').click()")
    assert p.evaluate("""()=>new Promise(resolve=>requestAnimationFrame(()=>resolve(
       document
       .getAnimations().some(a=>a.effect.pseudoElement==='::after'&&a.effect.target.classList.contains('perch-art')))))""")
    idle(p)
    for period in CYCLES:
        p.evaluate("key=>{cycleNow=()=>key;applyCycle('auto')}", period)
        assert p.get_attribute('.hours [data-current]', 'data-when') == period
        idle(p)
        act(p, "for(let i=0;i<50;i++)applyCycle('auto')", quiet=True)
    for width in (420, 750, 1024, 1440):
        p.set_viewport_size({'width': width, 'height': 740})
        p.evaluate("""()=>{for(const button of document.querySelectorAll('#perchChoices input'))button.click();
         setTab('appearance')}""")
        idle(p)
        assert p.evaluate("""()=>document.querySelectorAll('#perchChoices input:checked').length===1 &&
          document.querySelector('#perchChoices input:checked').value==='auto' &&
          document.querySelector('#settings').scrollWidth<=document.querySelector('#settings').clientWidth+1""")
    # Switching to battery must work when the user keeps indexing enabled.
    act(p, "setTab('keys');applyStatus({...state,eco:true,battery:false})", quiet=True)
    act(p, "setTab('appearance');setTab('index');changePage('search');setMode('file')", quiet=True)
    act(p, "applyStatus({...state,eco:false})")
    idle(p)
    act(p, "for(let i=0;i<40;i++)applyStatus({...state,done:i})", quiet=True)
    for name, on, off in [('reduced_motion','reduce','no-preference'),('forced_colors','active','none')]:
        assert '::after' in after_frame(p, "setMode('hybrid')")
        p.emulate_media(**{name: on})
        wait_for(p, "document.documentElement.classList.contains('motion-off')")
        act(p, "setMode('file');changePage('folders')", quiet=True)
        p.emulate_media(**{name: off})
        wait_for(p, "!document.documentElement.classList.contains('motion-off')")
        act(p, "changePage('search')")
        idle(p)
    act(p, """setMode('hybrid'); Object.defineProperty(document,'hidden',{value:true,configurable:true});
       document.dispatchEvent(new Event('visibilitychange'));""", quiet=True)
    p.evaluate("delete document.hidden;document.dispatchEvent(new Event('visibilitychange'))")
    idle(p)
    assert not errors, errors
    p.close()
    print('PASS main motion, 5 clocks, reselect, repeated progress, rapid switches, battery, reduce, contrast, hide')


def quick(browser):
    p = browser.new_page(viewport=dict(width=680, height=456), locale='zh-CN')
    p.add_init_script(BRIDGE.replace("if (msg.op === 'ready')", "if (false)"))
    p.goto((UI / 'quick.html').as_uri())
    show = "eco=>receive({data:{event:'show',mode:'quick',folders:[],eco}})"
    p.evaluate(show, True)
    p.wait_for_selector('#row0', state='attached')
    act(p, quiet=True)
    act(p, "receive({data:{event:'hidden'}})", quiet=True)
    assert act(p, '(' + show + ')(false)')
    act(p, "receive({data:{event:'hidden'}})", quiet=True)
    idle(p)
    p.close()
    print('PASS quick show on AC / battery, immediate hide')


if __name__ == '__main__':
    with chromium() as b:
        main(b)
        quick(b)
