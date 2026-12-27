"""Regression for direct entry, conflict recovery and local SQLite persistence.
Use --backend to run the disposable Linux CLI separately, PERCH_EXE can override.
No native global shortcuts are registered by this test.
"""
from pathlib import Path
from tempfile import TemporaryDirectory
import sys

def backend():
    from desktop11_e2e import adapter
    with TemporaryDirectory() as d:
        folder = Path(d)/'private'
        with adapter(folder) as call:
            current = call('status')['settings']
            print(call('installation')['version'])
            current.update(toolOcr=True,toolCapture=True,ocrHotkey='Alt+Q',captureHotkey='Alt+A',
                           hotkey='DoubleCtrl',fileKey='Ctrl+Shift+K',findKey='Alt+F11',followKey='Ctrl+Alt+9')
            call('settings',settings=current)
            call('settings',settings=dict(current,captureHotkey='Alt+Q'),reject=True)
            call('settings',settings=dict(current,ocrHotkey='Ctrl+C'),reject=True)
        with adapter(folder) as call:
            after=call('status')['settings']
            for k in ('ocrHotkey','captureHotkey','hotkey','fileKey','findKey','followKey'):
                assert after[k]==current[k],(k,after[k])
            call('settings',settings=dict(current,ocrHotkey='Alt+A',captureHotkey='Alt+Q',
                                          fileKey='Off',findKey='Off',followKey='Off'))
        with adapter(folder) as call:
            after=call('status')['settings']
            assert (after['ocrHotkey'],after['captureHotkey'])==('Alt+A','Alt+Q')
            assert all(after[k]=='Off' for k in ('fileKey','findKey','followKey'))
    print('PASS restart, rejection, atomic pair swap and disable in disposable CLI catalogue')

def editor():
    from main_protocol import BRIDGE, transfer
    from main_ui import chromium, wait_for
    mock=BRIDGE.replace("if (msg.op === 'settings') window.saved", """
        if(msg.op==='settings' && window.failNext){
            window.failNext=false;
            queueMicrotask(()=>window.receive({data:{id:msg.id,error:'正在写入索引，请稍后重试'}}));return
        }
        if(msg.op==='checkHotkeys') result=msg.captureHotkey==='Alt+B'
            ?{ok:false,field:'captureHotkey',error:'截图与标注快捷键已被其他程序占用'}
            :{ok:true,warning:''};
        if(msg.op==='gestureHint')result='本次发现与 Listary 相关的进程，无法确认其手势设置。';
        if (msg.op === 'settings') window.saved""")
    with chromium() as b:
        p=b.new_page(viewport=dict(width=1220,height=795),locale='zh-CN')
        errors=[]
        p.on('pageerror',lambda exc:errors.append(str(exc)))
        p.set_default_timeout(4500)
        p.add_init_script(mock)
        p.goto((Path(__file__).resolve().parents[1]/'ui/index.html').as_uri())
        wait_for(p,'state && items.length>0')
        transfer(p,'settings')
        p.click('[data-pref=keys]')
        assert p.is_hidden('#bindingWarning') and not p.evaluate("req.some(x=>x.op==='gestureHint')")
        p.click('#gestureCheck')
        wait_for(p,"$('gestureResult').textContent.includes('Listary')")
        p.evaluate("dispatchEvent(new Event('blur'))")
        assert p.is_hidden('#gestureResult') and p.is_hidden('#bindingWarning')
        assert p.evaluate("req.filter(x=>x.op==='gestureHint').length===1")
        ev=p.evaluate
        press=p.keyboard.press
        def enter(field):
            selector='.keyCell[data-field='+field+']'
            cell=p.locator(selector)
            cell.scroll_into_view_if_needed()
            box=cell.bounding_box()
            p.mouse.click(box['x']+box['width']/2,box['y']+box['height']/2)
            wait_for(p,"recording && document.activeElement.closest('.keyCell').dataset.field==='"+field+"'")
            assert ev("req.filter(m=>m.op==='recordBinding').at(-1).active===true")
        def chord(field,key,value):
            enter(field)
            press(key)
            assert p.input_value('#'+field)==value
            assert not ev('recording')
        chord('ocrHotkey','Alt+q','Alt+Q')
        chord('captureHotkey','Alt+b','Alt+B')
        wait_for(p,"$('detail-captureHotkey').textContent.includes('其他程序占用')")
        chord('captureHotkey','Alt+a','Alt+A')
        assert ev("$('detail-captureHotkey').hidden")
        enter('hotkeyMode')
        press('Control+c')
        assert ev("recording && $('recordKey').getAttribute('aria-invalid')==='true'")
        press('Escape')
        assert ev("!recording && chosenKey()==='DoubleCtrl'")
        enter('hotkeyMode')
        ev("receive({data:{event:'recordChord',chord:'Alt+Q'}})")
        assert ev("!recording&&chosenKey()==='Alt+Q'&&keyProblem()!==''")
        assert ev("document.querySelectorAll('.recordChord[aria-invalid=true]').length===2")
        p.click('#save')
        assert not ev("req.some(m=>m.op==='settings')")
        enter('hotkeyMode')
        press('Control')
        press('Control')
        assert ev("!recording&&chosenKey()==='DoubleCtrl'&&!keyProblem()")
        chord('fileKey','Backspace','Off')
        chord('findKey','Delete','Off')
        chord('followKey','Control+Alt+9','Ctrl+Alt+9')
        enter('ocrHotkey')
        press('Tab')
        assert ev("!recording && $('ocrHotkey').value==='Alt+Q'")
        ev("window.failNext=true")
        p.click('#save')
        wait_for(p,"!$('save').disabled && settingsTouched")
        assert ev("!saved.ocrHotkey && $('ocrHotkey').value==='Alt+Q' && $('captureHotkey').value==='Alt+A'")
        p.click('#save')
        wait_for(p,"!settingsTouched&&saved.ocrHotkey==='Alt+Q'&&saved.captureHotkey==='Alt+A'")
        ev("fillSettings(saved)")
        assert ev("$('record-ocrHotkey').innerText==='Alt+Q'&&$('record-captureHotkey').innerText==='Alt+A'")
        assert ev("!req.some(m=>['tool','studio','quick'].includes(m.op))")
        if len(sys.argv)>1:p.screenshot(path=Path(sys.argv[1])/'editor.png')
        chord('captureHotkey','Control+Alt+Shift+Space','Ctrl+Alt+Shift+Space')
        for density in ['compact','standard']:
            ev("document.documentElement.dataset.density='"+density+"'")
            for width in [1450,1030,930,760,700,530,395,363]:
                p.set_viewport_size(dict(width=width,height=655))
                faults=ev("""()=>Array.from(document.querySelectorAll('.keyCell')).flatMap(e=>{
                  const b=e.querySelector('button'),m=e.querySelector('.keyMenu'),span=b.querySelector('span');
                  return [b,e,span].some(t=>t.scrollWidth>t.clientWidth+1)||span.getBoundingClientRect().right>m.getBoundingClientRect().left+1
                    ?[[e.dataset.field,e.clientWidth,b.clientWidth,b.scrollWidth,span.scrollWidth]]:[];
                 })""")
                assert not faults,(density,width,faults)
        assert not errors,errors
        print('PASS direct entry, Alt+Q and Alt+A, hotkey forwarding simulation, failed save recovery, cancellation, clear, double Ctrl and layout')
if __name__=='__main__':
    backend() if '--backend' in sys.argv else editor()
