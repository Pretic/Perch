"""Only real changes may show the settings bar. Synthetic Chromium bridge."""
from main_protocol import BRIDGE
from main_ui import chromium,find_project,wait_for

stub=BRIDGE.replace('let result = true;',r"""
    let result=true;
    if(msg.op==='installation')result={installed:!window.portable,dataDir:base};
    if(msg.op==='checkHotkeys')result={ok:true};
    if(msg.op==='settings'&&window.defer) {
      window.finish=error=>{
        window.defer=false;
        if(!error)window.saved={...msg.settings};
        queueMicrotask(()=>window.receive({data:{id:msg.id,result:true,error}}));
      };
      return;
    }
""")
with chromium() as b:
    for width,height,scale in [(1280,800,1),(800,560,1.5),(382,520,2)]:
        p=b.new_page(viewport=dict(width=width,height=height),device_scale_factor=scale)
        p.set_default_timeout(4300)
        errors=[]
        p.on('pageerror',lambda x:errors.append(str(x)))
        ev=p.evaluate
        p.add_init_script(stub)
        p.goto((find_project().resolve()/'ui/index.html').as_uri())
        wait_for(p,'!!state && items.length>0')
        ev("changePage('settings');setTab('appearance')")
        def check(dirty):
            assert p.is_visible('#saveBar')==dirty and p.is_enabled('#save')==dirty
            assert ev('settingsTouched')==dirty
            if dirty:
                assert p.locator('#save').bounding_box()['y']<height
            else:
                assert not p.locator('#saveHint').text_content()
        check(False)
        for portable in (False,True):
            ev("v=>{window.portable=v;changePage('settings')}",portable)
            p.wait_for_timeout(30)
            assert p.locator('#buildBadge').get_attribute('title') is None
            assert p.locator('#buildBadge').text_content()=='v1.0.1'
        ev("setTab('appearance')")
        p.select_option('#density','standard')
        check(True)
        ev("changePage('status');changePage('settings');setTab('appearance')")
        check(True)
        p.select_option('#density','compact')
        check(False)
        for id in ('follow','autoFollow','learnChoices','toolCapture','startup','calc'):
            ev("id=>$(id).click()",id);check(True)
            ev("id=>$(id).click()",id);check(False)
        ev("setTab('index')")
        p.fill('#excluded','临时副本');check(True)
        p.fill('#excluded','  ');check(False)
        ev("setTab('search');$('newWebSite').click()");check(True)
        ev("$('webRows').lastElementChild.querySelector('[data-webcmd=remove]').click()")
        check(False)
        # Disabled project controls and read-only status updates must not dirty the form.
        ev("setTab('appearance');$('prefs').requestSubmit()")
        assert not ev("req.some(m=>m.op==='settings')")
        # Keep edits made after a delayed save. Compare against the committed values.
        ev("window.defer=true")
        p.select_option('#density','standard');p.click('#save')
        assert p.is_visible('#saveBar') and p.is_disabled('#save')
        ev("$('prefs').requestSubmit()")
        assert ev("req.filter(m=>m.op==='settings').length")==1
        p.select_option('#density','compact')
        ev("finish('')")
        wait_for(p,"!savingPrefs&&state.settings.density==='standard'")
        check(True)
        assert p.input_value('#density')=='compact'
        # Failure remains retryable. A successful retry dismisses the entire bar.
        ev('window.defer=true');p.click('#save');ev("finish('忙，请稍后重试')")
        wait_for(p,"!savingPrefs");check(True)
        p.click('#save');wait_for(p,"!savingPrefs&&!settingsTouched&&state.settings.density==='compact'")
        check(False)
        ev("changePage('status');changePage('settings')")
        p.wait_for_timeout(130)
        check(False)
        assert not errors,errors
        print('PASS pristine, revert, web sites, tabs, no-op, racing save, failed retry, installation badge',width,height,scale)
        p.close()
