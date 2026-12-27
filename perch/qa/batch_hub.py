"""Test file selection and model manager in Chromium with no physical file writes, downloads or shell calls."""
from main_protocol import BRIDGE,transfer
from main_ui import chromium,wait_for
from pathlib import Path
import sys
mock=BRIDGE.replace('window.req = [];',r'''
window.req = [];
window.saved.ocrImages=true;
window.saved.ocrPdf=true;
window.saved.toolOcr=true;
docs[6].kind='folder'; docs[6].ext='';
''').replace('queueMicrotask',r'''
if(msg.op==='pickFolder')result='D:/OCR';
if(msg.op==='pickModel')result='D:/Embed.gguf';
if(msg.op==='ocrProbe')result={detail:'PP-OCRv5 Mobile'};
if(msg.op==='fileAction'){
 result=['pastePick','paste','trash'].includes(msg.action)?
  {ticket:'mock',title:'确认操作',detail:'请核对文件',confirmLabel:'确认'}:{message:'已成功'};
}
queueMicrotask''')
with chromium() as b:
    p=b.new_page(viewport=dict(width=1260,height=810),locale='zh-CN')
    p.set_default_timeout(3300)
    p.add_init_script(mock)
    errors=[]
    p.on('popup',lambda _page:errors.append('unexpected browser window'))
    p.on('download',lambda _file:errors.append('unexpected download'))
    p.route('https://**/*',lambda route:(errors.append(route.request.url),route.abort()))
    p.route('http://**/*',lambda route:(errors.append(route.request.url),route.abort()))
    p.on('pageerror',lambda err:errors.append(str(err)))
    p.goto((Path(__file__).resolve().parents[1]/'ui/index.html').as_uri())
    wait_for(p,'!!state&&items.length>0')
    click,ev,key=p.click,p.evaluate,p.keyboard.press
    def snap(name):
        if len(sys.argv)>1:p.screenshot(path=Path(sys.argv[1])/(name+'.png'))
    ev('window.perchConvert=paths=>{window.inbox=paths}')
    def row(n):return '#list .hit[data-idx="'+str(n)+'"]'
    def last():return ev("req.filter(x=>x.op==='fileAction').at(-1)")
    click(row(0));click(row(2),modifiers=['Control'])
    assert p.inner_text('#filePicked')=='已选 2 项'
    key('Control+c')
    assert last()['action']=='copy' and [f['doc'] for f in last()['targets']]==[1,3]
    key('Shift+ArrowDown')
    assert p.inner_text('#filePicked')=='已选 2 项'
    key('Shift+ArrowDown')
    assert p.inner_text('#filePicked')=='已选 3 项'
    snap('batch')
    click('[data-file=convert]')
    assert len(ev('inbox'))==3 and '3.docx' in ev('inbox[0]')
    click(row(1));key('Control+v')
    assert last()['action']=='pastePick' and ev("document.activeElement.id==='no'")
    key('Enter')
    wait_for(p,"req.some(x=>x.action==='cancel')")
    assert not ev("req.some(x=>x.action==='commit')")
    click(row(6));key('Control+v')
    assert last()['action']=='paste' and last()['doc']==7
    click('#no')
    click(row(0));click(row(3),modifiers=['Shift'])
    key('Delete')
    assert last()['action']=='trash' and len(last()['targets'])==4
    click('#yes')
    wait_for(p,"req.some(x=>x.action==='commit')&&items.length===52")
    ev("receive({data:{event:'fileReceipt',number:1,failed:true,message:'已完成 2/4 项，后续已停止。'}})")
    assert p.is_visible('#fileReceipt') and '2/4' in p.inner_text('#fileReceipt')
    click('#fileReceiptDismiss')
    assert last()['action']=='dismissReceipt'
    click('#query');key('Control+c')
    assert last()['action']=='dismissReceipt'
    transfer(p,'settings')
    click('[data-pref=enhance]')
    assert p.locator('#modelHub,#hubRoute,[data-hub]').count()==0
    assert not p.is_visible('#modelGuide')
    click('[data-guide=embed]')
    assert p.is_visible('[data-model=embed]')
    # The guide is a local dialog. It must never navigate or spawn downloads.
    assert p.locator('#modelGuide a,#modelGuide iframe,#modelGuide img').count()==0
    for section in ['embed','paddle','tess']:
        click('[data-model-tab='+section+']')
        panel=p.locator('#modelGuide [data-model='+section+']')
        assert panel.is_visible()
        assert panel.locator('ol li').count()>=2
        for link in panel.locator('[data-source]').all():
            value=link.get_attribute('data-source')
            assert value.startswith('https://')
            before=ev('req.length')
            link.click()
            assert p.input_value('#sourceUrl')==value
            assert ev("n=>req.slice(n).filter(x=>x.op==='copy').map(x=>[x.op,x.text])",before)==[['copy',value]]
        if section=='paddle':
            snap('local-guide')
            for width in [1260,820,600,440]:
                p.set_viewport_size(dict(width=width,height=720))
                assert ev("[$('modelGuide'),document.querySelector('.guideBody')].every(e=>e.scrollWidth<=e.clientWidth+1)")
            p.set_viewport_size(dict(width=1260,height=810))
    click('#closeModelGuide')
    assert not ev("req.some(x=>['modelHub','ocrProbe','pickModel','import'].includes(x.op))")
    before_ocr=ev("!!saved.ocr")
    p.select_option('#ocrEngine','paddle')
    click('#chooseOcr')
    wait_for(p,"req.some(x=>x.op==='ocrProbe'&&x.engine==='paddle'&&x.data==='D:/OCR')")
    click('#save')
    wait_for(p,"saved.ocrEngine==='paddle'&&saved.ocrData==='D:/OCR'")
    assert ev("!!saved.ocr")==before_ocr
    click('#importModel')
    click('#no')
    assert not ev("req.some(x=>x.op==='import')")
    click('#importModel')
    click('#yes')
    wait_for(p,"req.some(x=>x.op==='import'&&x.path==='D:/Embed.gguf')")
    assert not ev("req.some(x=>x.op==='modelHub')")
    assert not errors,errors
    print("PASS file actions, compact model guide, clipboard-only sources, local import, responsive layout (mock bridge).")
