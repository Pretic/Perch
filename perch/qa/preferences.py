"""Chromium only. Simulate native replies and verify preferences, preview and tool lifecycle."""
from main_protocol import BRIDGE,transfer
from main_ui import chromium,wait_for
from pathlib import Path
import sys
pre = BRIDGE.replace("if (msg.op === 'ready')", """
if(msg.op==='checkHotkeys') result=msg.captureHotkey==='Alt+F9'?{ok:false,error:'快捷键已被占用'}:{ok:true,warning:msg.hotkey==='DoubleCtrl'?'检测到 Listary，双击 Ctrl 可能冲突':''};
if(msg.op==='tool'){
 if(msg.action==='shutdown') window.demoPlan={active:true,dueMs:Date.now()+60000,remainingSeconds:60};
 if(msg.action==='cancel') window.demoPlan=null;
 result=window.demoPlan||{active:false}
}
if (msg.op === 'ready')""").replace('settings:{...saved}', 'shutdown:window.demoPlan,settings:{...saved}').replace("queueMicrotask", """
if(msg.op==='search'&&msg.q==='关机')result={items:[{toolId:'shutdown',id:-24,ext:'tool',kind:'app',name:'定时关机',iconKey:'shutdown',category:'Perch 工具',path:'确认后开始倒计时'}],ms:1,total:1};
queueMicrotask""")
with chromium() as b:
    p=b.new_page(viewport=dict(width=1290,height=804),locale='zh-CN')
    errors=[]
    p.on('pageerror',lambda err:errors.append(str(err)))
    p.set_default_timeout(4200)
    p.add_init_script(pre)
    p.goto((Path(__file__).resolve().parents[1]/'ui/index.html').as_uri())
    wait_for(p,"!!state&&items.length>0")
    click=p.click
    sel=p.select_option
    ev=p.evaluate
    key=p.keyboard.press
    def snap(name):
        if len(sys.argv)>1:p.screenshot(path=Path(sys.argv[1])/(name+'.png'))
    transfer(p,'settings')
    click('[data-pref=keys]')
    wait_for(p,"$('bindingWarning').textContent.includes('Listary')")
    assert p.is_visible('#hotkeyMode') and not p.is_visible('#toolCapture') and not p.is_visible('#ocr')
    sel('#captureHotkey','Alt+F9')
    wait_for(p,"$('bindingWarning').textContent.includes('占用')")
    sel('#captureHotkey','Ctrl+Shift+A')
    sel('#followKey','Alt+G')
    sel('#fileKey','Ctrl+F')
    click('#save')
    assert not ev("req.some(x=>x.op==='settings')")
    sel('#fileKey','Ctrl+J')
    sel('#findKey','Ctrl+Shift+F')
    snap('check-keys')
    click('[data-pref=tools]')
    assert p.is_visible('#toolShutdown') and not p.is_visible('#fileKey')
    snap('check-tools')
    click('#save')
    wait_for(p,"!settingsTouched&&saved.fileKey==='Ctrl+J'&&state.settings.findKey==='Ctrl+Shift+F'")
    assert ev("saved.followKey==='Alt+G'&&saved.captureHotkey==='Ctrl+Shift+A'")
    key('Control+Shift+f')
    wait_for(p,"page==='search'&&mode==='keyword'")
    transfer(p,'keyword','专家')
    click('#expandPage')
    assert not p.is_visible('#results') and p.is_visible('#excerpt mark')
    click('#enlarge')
    assert p.inner_text('#zoomLabel')=='110%'
    snap('check-read')
    key('Escape')
    assert p.is_visible('#results')
    key('Control+j')
    wait_for(p,"mode==='file'")
    transfer(p,'file','关机')
    wait_for(p,"chosen?.toolId==='shutdown'")
    assert not ev("req.some(x=>x.op==='tool')")
    click('#open')
    wait_for(p,"$('clockBox').open")
    p.fill('#minutes','0')
    assert p.is_disabled('#confirmClock')
    click('#clockBox [data-min="15"]')
    click('#confirmClock')
    wait_for(p,"!!window.demoPlan&&!$('scheduledBar').hidden")
    assert ev("req.some(x=>x.op==='tool'&&x.action==='shutdown'&&x.minutes===15&&x.confirmed)")
    click('#editPlan')
    click('#confirmClock')
    wait_for(p,"!window.demoPlan&&$('scheduledBar').hidden")
    assert not errors,errors
    print('PASS setting groups, conflicts, save, custom keys, expanded reader, timer and cancellation (mock)')

