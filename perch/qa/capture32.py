"""Exercise the screenshot web editor with a local, synthetic WebView bridge."""
from pathlib import Path
import os
from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[1]
with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.getenv('PERCH_TEST_BROWSER'))
    p = browser.new_page(viewport={"width":1040, "height":740}, device_scale_factor=1.25)
    errors = []
    p.on('pageerror', lambda e: errors.append(str(e)))
    p.set_default_timeout(4000)
    p.add_init_script(r"""
    window.chrome = window.chrome || {};
    window.shot = () => window.receive({data:{event:'shot',w:800,h:460}});
    window.chrome.webview={addEventListener:(_,cb)=>window.receive=cb,postMessage:m=>{
      const {op,id}=m;
      let result=true;
      if(op==='panelInit'){result={ocr:true};setTimeout(window.shot,20)}
      if(op==='frame'){
        const rows=Math.min(100,460-m.y);
        result={rows,data:btoa('\xff'.repeat(rows*800*4))};
      }
      if(op==='copy')window.copied=m.text;
      if(op==='readImage')result={text:'本机识别结果',engine:'windows'};
      if(op==='exportBegin'){window.exportsMade=(window.exportsMade||0)+1;window.exportBytes=''}
      if(op==='exportPart')window.exportBytes+=atob(m.data);
      queueMicrotask(()=>window.receive({data:{id,result}}))
    }};
    """)
    def wait_for(condition):
        for _ in range(100):
            if p.evaluate(condition):
                return
            p.wait_for_timeout(30)
        raise AssertionError((condition,errors))
    p.goto((root/'ui'/'capture.html').as_uri())
    wait_for("ready && !busy")
    mouse, key, js = p.mouse, p.keyboard, p.evaluate
    def move(x, y):
        box = p.locator('#plane').bounding_box()
        mouse.move(box['x'] + x*box['width']/800, box['y'] + y*box['height']/460)
    key.press('n')
    key.press('1')
    move(140, 110)
    mouse.down()
    move(210, 155)
    assert js("draft.querySelector('text').textContent==='1' && historyPos===0")
    mouse.up()
    assert js("marks[0].number===1 && marks[0].u===210 && marks[0].v===155 && marks[0].size===0")
    key.press('2')
    move(320,155)
    mouse.down()
    mouse.up()
    assert js("marks[1].number===2 && marks[1].size===1")
    key.press('Control+z')
    assert js("nextStep()===2 && ctx.getImageData(313,154,1,1).data[1]===255")
    key.press('Control+y')
    assert js("nextStep()===3 && ctx.getImageData(313,154,1,1).data[1]===89")
    key.press('Control+z')
    key.press('3')
    move(330,155)
    mouse.down()
    mouse.up()
    assert js("historyPos===2 && marks[1].number===2 && marks[1].size===2")
    move(440,155)
    mouse.down()
    key.press('Escape')
    mouse.up()
    assert js("historyPos===2 && nextStep()===3 && !draft.childElementCount")
    key.press('r')
    move(155,200)
    mouse.down()
    move(255,265)
    assert js("drag.u===255 && drag.v===265")
    key.down('Shift')
    assert js("drag.u===255 && drag.v===300")
    key.up('Shift')
    assert js("drag.u===255 && drag.v===265")
    key.down('Shift')
    mouse.up()
    key.up('Shift')
    assert js("marks[2].u===255 && marks[2].v===300")
    for tool,x,y,u,v,assertion in [
        ('o', 350,250, 250,300, 'm.x-m.u===m.v-m.y'),
        ('a', 450,300, 520,315, 'm.y===m.v && m.u===520'),
        ('a', 540,330, 550,240, 'm.x===m.u && m.v===240'),
        ('a', 750,200, 798,290, 'm.u<=800 && m.u-m.x===m.v-m.y'),
    ]:
        key.press(tool)
        move(x,y)
        mouse.down()
        key.down('Shift')
        move(u,v)
        mouse.up()
        key.up('Shift')
        assert js("(()=>{const m=marks[historyPos-1];return "+assertion+"})()")
    if os.getenv('PERCH_TEST_OUTPUT'):
        p.screenshot(path=str(Path(os.environ['PERCH_TEST_OUTPUT'])/'shot-steps.png'))
    key.press('Control+s')
    wait_for("!busy && window.exportBytes?.length===800*460*4")
    assert js("exportBytes.charCodeAt(4*(155*800+320)+1)===89")
    p.click('#ocr')
    p.fill('#recognized','确认编号和文字')
    js("result.setSelectionRange(2,4)")
    wait_for("document.querySelector('#copyText span').textContent==='复制选中'")
    p.click('#copyText')
    assert js("window.copied==='编号' && textDirty")
    p.click('#cancel')
    p.wait_for_selector('#confirm[open]')
    p.click('#stay')
    js("result.setSelectionRange(1,1)")
    wait_for("document.querySelector('#copyText span').textContent==='复制文字'")
    p.click('#copyText')
    assert js("window.copied==='确认编号和文字' && !textDirty")
    p.click('#dismiss')
    js('window.shot()')
    wait_for("ready && !busy && nextStep()===1")
    key.press('n')
    for width in [320,375,410,500,572,573,625,730,731,800,960,1200]:
        p.set_viewport_size(dict(width=width,height=590))
        p.wait_for_timeout(30)
        assert js("""[...document.querySelectorAll('header,footer,#toolbar,.bar,.bar>.set')]
                     .every(el=>el.scrollWidth<=el.clientWidth+1)"""),width
    # Keep free stroke width independent from text/number size.
    p.set_viewport_size(dict(width=1050,height=715))
    key.press('p')
    p.focus('#weight')
    key.press('Home')
    assert js("thickness===1 && $('widthVal').value==='1'")
    for _ in range(12): key.press('ArrowRight')
    assert js("thickness===13 && !document.querySelector('#sizes [aria-pressed=true]')")
    move(180,160)
    mouse.down()
    move(300,181)
    mouse.up()
    assert js("marks[0].line===13 && historyPos===1")
    key.press('t')
    assert not p.locator('#weight').is_visible()
    key.press('3')
    key.press('m')
    assert js("thickness===13")
    p.focus('#weight')
    key.press('End')
    assert js("thickness===24 && $('widthVal').value==='24'")
    move(180,120)
    mouse.down()
    move(444,302)
    mouse.up()
    assert js("marks[1].type==='mosaic' && marks[1].block===78")
    key.press('2')
    assert js("thickness===4 && $('widthVal').value==='4'")
    for tool in ['r','m','a','p','o','b','t','n']:
        key.press(tool)
        for width in [320,375,510,572,573,760,1200]:
            p.set_viewport_size(dict(width=width,height=590))
            p.wait_for_timeout(15)
            assert js('''[...document.querySelectorAll('#toolbar,.bar,.bar>.set,#tuning')]
                           .every(el=>el.scrollWidth<=el.clientWidth+1)'''),(tool,width)
    js("window.exportBytes=null; window.receive({data:{event:'shot',w:800,h:460,scroll:true,tool:'save'}})")
    wait_for("ready && !busy && long && window.exportBytes?.length>0")
    for fallback in [False, True]:
        p.reload()
        wait_for("ready && !busy")
        if fallback:
            js("Uint8Array.prototype.toBase64=undefined;Uint8Array.fromBase64=undefined;shot()")
            wait_for("ready && !busy")
        assert js("""()=>{let a=Uint8ClampedArray.of(245,0,255,2,99);
          return bytes64(a.subarray(1,4))===btoa(String.fromCharCode(0,255,2))}""")
        # Don't copy when the user double-clicks in the OCR view.
        js("$('side').hidden=false")
        p.locator('#plane').dblclick()
        assert js('!window.exportsMade')
        js("$('side').hidden=true")
        p.locator('#plane').dblclick()
        wait_for("!busy && window.exportBytes?.length===800*460*4")
        assert js("exportsMade===1 && historyPos===0 && !exportBytes.match(/[^\\xff]/)")
    assert not errors,errors
    browser.close()
print('PASS capture editor numbering, export, constraints, OCR selection, fine thickness, scroll save and responsive toolbar')
