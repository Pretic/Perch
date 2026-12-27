"""Browser fixture for both independent controllers, OCR formatting and key capture."""
from pathlib import Path
from main_protocol import BRIDGE
from main_ui import chromium, wait_for
import sys,tempfile,json
output=Path(sys.argv[1]) if len(sys.argv)>1 else None
root=Path(__file__).resolve().parents[1]
html=(root/'ui/index.html').read_text()
def start(b,kind,width,height):
    p=b.new_page(viewport=dict(width=width,height=height),locale='zh-CN')
    p.set_default_timeout(3800)
    p.on('pageerror',lambda ex: print('ERROR',ex,flush=True))
    mock=BRIDGE.replace('addEventListener: (_, cb) => window.receive = cb,',"""addEventListener: (_, cb) => {window.events=window.events||[];window.events.push(cb);window.receive=d=>window.events.forEach(fn=>fn(d))},""").replace("let result = true;", r"""let result = true;
    if(msg.op==='panelInit')result={kind:'KIND',item:{...docs[0],name:'技术评审签到表.xlsx',kind:'excel',ext:'xlsx',text:'编号\\t项目名称\\t具体意见\\n1\\t检修计划\\t技术评审工作方案编制后，应由项目组逐一核对参与人员及材料。\\n2\\t项目预算\\t待核对',loc:'签到表 · 第 1–3 行',loaded:true},mode:'keyword',term:'技术评审'};
    if(msg.op==='readImage') result={engine:'paddle',text:'技 术 评 审,  进度:  3.14%\\nOffice  Word  2026',w:msg.w,h:msg.h};""".replace('KIND',kind).replace('\\\\','\\'))
    p.add_init_script(mock)
    if kind=='main':p.goto((root/'ui/index.html').as_uri())
    else:
        p.goto('about:blank')
        p.evaluate(mock)
        p.set_content(html.replace('<head>','<head><meta name="perch-panel" content="1">'))
    return p
def snap(p,name):
    if output:p.screenshot(path=output/(name+'.png'))
with chromium() as b:
    p=start(b,'main',1230,770)
    p.wait_for_selector('#list .hit')
    p.click('#detach')
    assert p.evaluate('req.some(v=>v.op==="studio"&&v.item.path)')
    p.evaluate("changePage('settings');setTab('keys')")
    p.wait_for_selector('#prefs #ocrHotkey')
    for field,key in [('ocrHotkey','Alt+Shift+j'),('captureHotkey','Control+Alt+i'),('findKey','Control+Shift+w'),('fileKey','Control+Alt+l'),('followKey','Control+Alt+9')]:
        p.click('#record-'+field)
        p.keyboard.press(key)
        expected=key.replace('Control','Ctrl')[:-1]+key[-1].upper()
        assert p.input_value('#'+field)==expected,(field,p.input_value('#'+field))
    p.click('#record-ocrHotkey')
    p.keyboard.press('Escape')
    assert p.input_value('#ocrHotkey')=='Alt+Shift+J'
    p.click('#recordKey')
    p.evaluate('studioHotkeys.native("Ctrl+Alt+H")')
    assert p.evaluate("chosenKey()")=='Ctrl+Alt+H'
    p.select_option('#hotkeyMode','DoubleCtrl')
    p.wait_for_timeout(160)
    snap(p,'keys')
    assert len(set(p.evaluate("['hotkeyMode','captureHotkey','ocrHotkey','followKey','fileKey','findKey','ranking'].slice(0,6).map(n=>document.getElementById(n).closest('.keyCell').offsetWidth)")))==1
    p.click('#save')
    assert p.evaluate("req.some(x=>x.op==='settings'&&x.settings.ocrHotkey==='Alt+Shift+J')")
    p.close()
    for kind in ['ocr','reader']:
        p=start(b,kind,700 if kind=='ocr' else 942,540 if kind=='ocr' else 698)
        p.wait_for_selector('.studioOcr' if kind=='ocr' else '.studioReader')
        if kind=='ocr':
            assert p.evaluate("polishOcr('中 文,  测 试!  A   B  1,020.58  12:30  hello@example.org','zh','auto','keep')")=='中文，测试！A B 1,020.58 12:30 hello@example.org'
            assert p.evaluate("polishOcr('中 文，　 13.4','keep','keep','keep')")=='中 文，　 13.4'
            assert p.evaluate("polishOcr('计划。\\n 123','keep','en','keep')")=='计划.\n 123'
            assert p.locator('#loadOcrImage').is_visible()
            assert p.evaluate("Array.from(document.querySelectorAll('[id]')).every((el,i,a)=>a.findIndex(other=>other.id===el.id)===i)")
            with p.expect_file_chooser(timeout=2500) as chooser:
                p.click('#loadOcrImage')
            assert chooser.value.element.get_attribute('id')=='ocrLocal'
            p.evaluate("async()=>{const x=document.createElement('canvas');x.width=28;x.height=40;const b=await new Promise(r=>x.toBlob(r)); const o=new DataTransfer;o.items.add(new File([b],'test.png',{type:'image/png'}));$('ocrLocal').files=o.files;$('ocrLocal').dispatchEvent(new Event('change'))}")
            wait_for(p, "document.getElementById('ocrResult').value.includes('3.14%')")
            p.click('#ocrCopy')
            assert p.evaluate("req.filter(x=>x.op==='copy').pop().text.includes('技术评审，')")
            p.click('#original')
            assert '技 术' in p.input_value('#ocrResult')
            p.fill('#ocrResult','修订稿,   费用:  3.14  万元')
            p.select_option('#punct','zh')
            assert '修订稿，费用：3.14' in p.input_value('#ocrResult')
            p.click('#original')
            p.select_option('#punct','auto')
        else:
            p.wait_for_selector('#previewName')
            assert '技术评审' in p.inner_text('#previewName')
            assert p.locator('#preview').bounding_box()['width']>800
            assert p.locator('#excerpt').is_visible()
        snap(p,kind)
        p.keyboard.press('Escape')
        assert p.evaluate('req.at(-1).op==="hide"')
        p.close()
print('PASS five direct bindings, cancellation, saved settings, viewer, independent OCR response, normalization, clipboard and Esc')
