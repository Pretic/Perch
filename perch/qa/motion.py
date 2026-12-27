"""Chromium smoke checks for Perch's native-message-driven microinteractions.

Run python perch/qa/motion.py with optional PERCH_TEST_BROWSER. Uses synthetic data
from the other UI tests. No system windows, real documents or indexes touched.
"""
from main_ui import chromium, find_project, wait_for
from main_protocol import BRIDGE, transfer
from palette_views import SAMPLE

UI = find_project().resolve() / 'ui'
# Sample in the same JavaScript task as the triggering action. Waiting for a
# second browser round-trip can miss fast transitions on a busy build machine.
PROBE = """() => document.getAnimations().map(a => {
 const t=a.effect.getTiming(), el=a.effect.target;
 return {ms:t.duration, repeat:t.iterations, type:a.animationName||a.transitionProperty||'WAAPI',
         target:el?.id||el?.closest('[id]')?.id||el?.tagName};
})"""


def settle(p, tag, enabled, action='', expect=None, quiet=False):
    anim = p.evaluate("() => {" + action + ";return (" + PROBE + ")()}")
    assert all(a['repeat'] == 1 and 0 < a['ms'] <= 360 for a in anim), (tag, anim)
    if not enabled or quiet:
        assert not anim, (tag, anim)
    elif expect:
        assert any(a['type'] == expect for a in anim), (tag, expect, anim)
    # Check that idle windows do not retain any running or repeating effects.
    p.wait_for_timeout(420 if anim else 100)
    assert not p.evaluate(PROBE), (tag, 'animation still running')


def main_window(p, enabled, eco):
    # Simulate the battery flag on every status poll, including first load.
    bridge = SAMPLE.replace("result={settings:", "result={battery:true,settings:", 1) if eco else SAMPLE
    p.add_init_script(bridge)
    p.add_init_script("""window.intro=[];
    document.addEventListener('animationstart',e=>{
      if(e.target.closest('.arrival'))window.intro.push(e.animationName);
    });""")
    p.goto((UI / 'index.html').as_uri())
    p.wait_for_selector('#empty .arrival .songbird', state='attached')
    p.wait_for_timeout(460)
    assert p.evaluate("!!state.battery && document.documentElement.classList.contains('eco')") == eco
    intro = p.evaluate("window.intro")
    assert ('settle' in intro if enabled else not intro), intro
    assert not p.evaluate(PROBE), 'welcome should be idle'
    settle(p, 'folders', enabled, "document.querySelector('nav [data-page=folders]').click()", 'liftIn')
    p.evaluate("async()=>{sample.empty=false;await refresh()}")
    transfer(p, 'keyword', '技术评审')
    p.wait_for_selector('.hit[data-idx="1"]', state='attached')
    p.wait_for_timeout(400)
    settle(p, 'hit', enabled, "document.querySelector('.hit[data-idx=\"1\"]').click()", 'WAAPI')
    assert p.get_attribute('.hit[data-idx="1"]', 'aria-pressed') == 'true'
    settle(p, 'toast', enabled, "toast('已保存')", 'liftIn')


def quick_window(p, enabled):
    p.add_init_script(BRIDGE.replace("if (msg.op === 'ready')", "if (false)"))
    p.goto((UI / 'quick.html').as_uri())
    settle(p, 'show', enabled, "receive({data:{event:'show',mode:'quick',folders:[]}})", 'WAAPI')
    p.wait_for_selector('#row0', state='attached')
    settle(p, 'row', enabled, "q.dispatchEvent(new KeyboardEvent('keydown',"
           "{key:'ArrowDown',bubbles:true}))", 'transform')
    assert p.get_attribute('#row1', 'aria-selected') == 'true'
    p.fill('#query', '专家')
    wait_for(p, "!pending && rows.length>0")
    settle(p, 'requery', enabled, quiet=True)
    settle(p, 'switch', enabled, "$('keyword').click()", 'transform')
    settle(p, 'notice', enabled, "notice('已复制路径')", 'notice-in')


def main():
    with chromium() as browser:
        for profile in ('default', 'reduce', 'forced', 'eco'):
            for quick in (False, True):
                if quick and profile == 'eco':
                    continue  # Only the main WebView receives status.battery.
                p = browser.new_page(viewport=dict(width=680, height=456) if quick
                                     else dict(width=1280, height=800), locale='zh-CN',
                                     reduced_motion='reduce' if profile == 'reduce' else 'no-preference',
                                     forced_colors='active' if profile == 'forced' else 'none')
                errors = []
                p.on('pageerror', lambda exc: errors.append(str(exc)))
                p.set_default_timeout(5000)
                if quick:
                    quick_window(p, profile == 'default')
                else:
                    main_window(p, profile == 'default', profile == 'eco')
                assert not errors, errors
                p.close()
                print('PASS', 'quick' if quick else 'main', profile, 'settled')


if __name__ == '__main__':
    main()
