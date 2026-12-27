"""Exercise the update controls in Chromium. No GitHub, filesystem or installer calls."""
from main_protocol import BRIDGE
from main_ui import chromium, find_project, wait_for

STUB = BRIDGE.replace('let result = true;', r"""
    let result = true;
    if(msg.op==='installation')result={installed:offer.installed,dataDir:base};
    if(msg.op==='checkHotkeys')result={ok:true};
    if(msg.op==='panelInit')result={kind:'ocr',capture:false};
    if(msg.op==='checkUpdate')offer.state='checking';
    if(msg.op==='installUpdate')offer.state='downloading';
    if(['checkUpdate','installUpdate','updateStatus'].includes(msg.op)){
      result={ok:true,update:{...offer}};
      if(msg.op==='updateStatus'&&window.delayOne){
        window.delayOne=false;
        window.late=()=>receive({data:{id:msg.id,result}});
        return;
      }
      if(window.rejectOne){
        window.rejectOne=false;
        queueMicrotask(()=>receive({data:{id:msg.id,error:'<b>无法连接</b>'}}));
        return;
      }
    }
""") + r"""
window.offer={state:'idle',version:'1.9.27',size:13631488,installed:true,message:''};
window.count=op=>req.filter(m=>m.op===op).length;
"""
URL = (find_project().resolve() / 'ui/index.html').as_uri()


def exercise(browser, width, height, scale, installed):
    page = browser.new_page(viewport=dict(width=width, height=height), device_scale_factor=scale,
                            locale="zh-CN", reduced_motion="reduce")
    page.set_default_timeout(5000)
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.on('request', lambda r: errors.append(r.url) if r.url.startswith(('http:', 'https:')) else None)
    page.add_init_script(STUB)
    page.goto(URL)
    ev = page.evaluate
    wait_for(page, "!!state&&count('updateStatus')===1")
    assert ev("!count('checkUpdate')&&!count('installUpdate')&&!$('confirm').open")
    ev("v=>offer.installed=v", installed)
    page.click('nav [data-page=settings]')
    page.click('[data-pref=other]')
    wait_for(page, "count('updateStatus')>=2&&$('updateFeedback').dataset.state==='idle'")
    assert ev("$('updateVersion').textContent===$('buildBadge').textContent")
    assert ev("!$('autoUpdateCheck').checked&&$('saveBar').hidden")
    # The switch is part of the user's explicit settings save, with clean revert.
    for value in ('true', 'false'):
        ev("$('autoUpdateCheck').click()")
        assert ev("!$('saveBar').hidden&&settingsTouched")
        page.click('#save')
        wait_for(page, f"saved.autoUpdateCheck==={value}&&$('saveBar').hidden")
        assert ev("!count('checkUpdate')&&!count('installUpdate')")
    # A delayed status response cannot override a newer manual request.
    ev("window.delayOne=true;void softwareUpdates.refresh()")
    wait_for(page, "!!window.late")
    ev("$('checkUpdate').click();$('checkUpdate').click();late()")
    wait_for(page, "$('updateFeedback').dataset.state==='checking'")
    assert ev("count('checkUpdate')===1&&$('checkUpdate').disabled")
    ev("offer.state='ready'")
    wait_for(page, "!$('installUpdate').hidden&&!$('checkUpdate').disabled", 4)
    assert ev("document.querySelector('nav [data-page=settings]').hasAttribute('data-update')")
    assert ev("!$('confirm').open&&$('saveBar').hidden&&count('installUpdate')===0")
    assert '13 MB' in page.inner_text('#updateFeedback')
    page.click('nav [data-page=search]')
    page.click('nav [data-page=settings]')
    page.click('#updateJump')
    assert ev("""!$('softwareUpdates').hidden &&
      document.querySelector('[data-pref=other]').getAttribute('aria-pressed')==='true'""")
    assert ev("""all('#settings header,#softwareUpdates,#softwareUpdates .panel,#softwareUpdates .setting,#softwareUpdates button')
       .every(e=>e.scrollWidth<=e.clientWidth+2)""")
    assert page.inner_text('#installUpdate') == ('下载并升级' if installed else '下载便携版')
    page.click('#installUpdate')
    assert '1.9.27' in page.inner_text('#confirmTitle')
    assert 'SHA-256' in page.inner_text('#confirmText')
    assert ('升级向导' if installed else '不会覆盖') in page.inner_text('#confirmText')
    page.click('#no')
    assert ev("count('installUpdate')===0")
    page.click('#installUpdate')
    page.click('#yes')
    wait_for(page, "$('updateFeedback').dataset.state==='downloading'")
    assert ev("count('installUpdate')===1&&$('installUpdate').hidden&&$('checkUpdate').disabled")
    command = ev("req.find(m=>m.op==='installUpdate')")
    assert set(command) == {'id','op','version'} and command['version']=='1.9.27'
    ev("offer.state='launched'")
    wait_for(page, "$('updateFeedback').dataset.state==='launched'", 4)
    assert ('向导' if installed else 'ZIP') in page.inner_text('#updateFeedback')
    assert ev("!count('quit')&&$('updateJump').hidden&&!settingsTouched")
    # Display errors as text only. Allow recovery. Reject offers without a usable version.
    ev("window.rejectOne=true;$('checkUpdate').click()")
    wait_for(page, "$('updateFeedback').dataset.state==='error'")
    assert page.inner_text('#updateFeedback') == '<b>无法连接</b>'
    assert page.locator('#updateFeedback b').count()==0
    ev("offer.state='ready';offer.version='https://example.invalid';softwareUpdates.refresh()")
    assert ev("$('updateFeedback').dataset.state==='error'&&$('installUpdate').hidden")
    ev("offer.state='error';offer.message='<img src=x>';softwareUpdates.refresh()")
    assert page.inner_text('#updateFeedback') == '<img src=x>'
    assert page.locator('#updateFeedback img').count()==0
    page.click('#checkUpdate')
    ev("offer.state='current';offer.message='';softwareUpdates.refresh()")
    wait_for(page, "$('updateFeedback').dataset.state==='current'")
    assert ev("!$('checkUpdate').disabled&&$('installUpdate').hidden&&count('installUpdate')===1")
    assert not errors, errors
    print('PASS', 'installed' if installed else 'portable', width, scale, 'save, async, consent, errors')
    page.close()


def passive(browser):
    page = browser.new_page()
    page.add_init_script(STUB)
    page.clock.install()
    page.goto(URL)
    wait_for(page, "!!state&&count('updateStatus')===1")
    page.evaluate("offer.state='ready'")
    page.clock.fast_forward(119000)
    assert page.evaluate("count('updateStatus')===1")
    page.clock.fast_forward(2000)
    wait_for(page, "count('updateStatus')===2&&!$('updateJump').hidden")
    assert page.evaluate("!count('checkUpdate')&&!count('installUpdate')&&!$('confirm').open")
    page.close()

    panel = browser.new_page()
    panel.add_init_script(STUB)
    html = (find_project()/'ui/index.html').read_text('utf-8')
    html = html.replace('<head>', '<head><meta name="perch-panel" content="ocr">', 1)
    panel.route('https://example.invalid/', lambda r: r.fulfill(content_type='text/html',body=html))
    panel.goto('https://example.invalid/')
    wait_for(panel, "count('panelInit')===1")
    assert panel.evaluate("!count('updateStatus')&&!count('checkUpdate')&&!count('installUpdate')")
    panel.close()
    print('PASS background cached status only and no panel requests')


if __name__ == '__main__':
    with chromium() as browser:
        for size in [(1280,800,1,True), (800,560,1.5,False), (382,520,2,True)]:
            exercise(browser, *size)
        passive(browser)
