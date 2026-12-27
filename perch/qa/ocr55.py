"""Interactive OCR regressions. Fake WebView/clipboard, actual Chromium UI.

Run with 'python qa/ocr55.py' from perch/. No screenshots or OCR text are saved.
Clipboard exclusion under a real Win32 lock still needs a Windows smoke test.
"""
from pathlib import Path
from main_ui import chromium

root=Path(__file__).resolve().parents[1]
pages=[(root/'ui'/f'{name}.html').read_text(encoding='utf8') for name in ('capture','index')]
def common(html):
    return html.split('// Shared verbatim by the two sealed')[1].split("const result=$('recognized');")[0].split('function startOcr(')[0]
assert common(pages[0])==common(pages[1])
bridge=r"""
window.chrome=window.chrome||{};
window.ops=[];window.copies=[];window.seqNo=42;
window.sample={engine:'windows',text:'工 作, 时 间:  08 : 30\nE : \\Office Tools\\运行-v1.2 . 5\n',w:826,h:61};
window.getShot=(tool='',h=61)=>{window.heightNow=h;post({event:'shot',w:826,h,tool,scroll:h>2000})};
window.post=d=>handlers.forEach(cb=>cb({data:d}));
window.handlers=[];
window.chrome.webview={addEventListener:(_,fn)=>handlers.push(fn),postMessage(m){
 let {op,id}=m;ops.push(op);let result=true,error;
 if(op==='panelInit')result={kind:window.which,ocr:true,windowsOcr:true};
 if(op==='frame') {
  let rows=Math.min(70,window.heightNow-m.y);
  result={rows,data:btoa('\xff'.repeat(rows*826*4))};
 }
 if(op==='ocrBegin')window.armed=seqNo;
 if(op==='readImage'){
  window.lastInput=[m.w,m.h,m.regular];
  if(window.fault==='fail')error='识别服务不可用';
  else if(window.fault==='empty')error='未识别出文字';
  else if(window.delay){window.complete=()=>post({id,result:sample});return}
  else result=sample;
 }
 if(op==='copy'){
  if(window.fault==='blocked')error='剪贴板忙';
  else if(m.automatic && window.armed!==seqNo) result=false;
  else {copies.push([!!m.automatic,m.text]);seqNo++}
 }
 queueMicrotask(()=>post({id,result,error}));
}};
"""
with chromium() as browser:
    for name,html in zip(('capture','ocr'),pages):
        p=browser.new_page(viewport={'width':1100,'height':700})
        p.set_default_timeout(4500)
        errors=[]
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.goto('about:blank')
        p.evaluate(f"window.which='{name}';"+bridge)
        p.set_content(html.replace('<head>','<head><meta name="perch-panel" content="1">'))
        p.wait_for_function("ops.includes('panelInit')")
        cap=name=='capture'
        result='#recognized' if cap else '#ocrResult'
        join='#join' if cap else '#joins'
        copy='#copyText' if cap else '#ocrCopy'
        status='#recognition' if cap else '#ocrLine'
        ev=p.evaluate
        if cap:
            ev('getShot()')
            p.wait_for_function('ready&&!busy')
            assert not ev("ops.includes('readImage')||copies.length")
            p.click('#ocr')
        else:
            p.wait_for_selector('.studioOcr')
            ev('armed=seqNo;post({event:"ocrBusy"});post({event:"ocrText",result:sample})')
        p.wait_for_function('copies.length===1')
        assert [p.input_value(x) for x in ('#spacing','#punct',join)]==['zh','zh','keep']
        expected='工作，时间：08:30\nE:\\Office Tools\\运行-v1.2.5\n'
        preserved=expected
        assert ev('copies[0]')==[True,expected],ev('copies')
        assert p.input_value(result)==expected
        p.select_option(join,'all')
        assert p.input_value(result)==preserved.strip().replace('\n',' ')
        p.select_option(join,'keep')
        assert p.input_value(result)==preserved
        assert ev("v=>polishOcr(v,'zh','zh','keep')",'甲\r\n乙\r\n\r\n丙')=='甲\n乙\n\n丙'
        assert '\n' in p.input_value(result)
        p.fill(result,'修 订稿 023  13.40')
        assert ev('copies.length')==1
        p.click(copy)
        assert ev('copies[1]')==[False,'修 订稿 023  13.40']
        p.click('#resetText' if cap else '#original')
        assert p.input_value(result)==ev('sample.text')
        assert ev('copies.length')==2
        # Formatting never changes raw input or conflates distinct numeric fields.
        for raw,expected in [
            ('小 计: 1,234.50 元, 8:05!', '小计：1,234.50 元，8:05！'),
            ('中文,\n\n段 落! 甲 乙','中文，段落！甲乙'),
            (r'C:\Program Files (x86)\Perch\Perch.exe',r'C:\Program Files (x86)\Perch\Perch.exe'),
            (r'\\share\组 A\报告_v2.7.docx',r'\\share\组 A\报告_v2.7.docx'),
            ('user+id@example.org https://a.test/c?p=3&x=1','user+id@example.org https://a.test/c?p=3&x=1'),
            ("1 2 3\n\n4   5\n","1 2 3 4 5"),
            ('10 . 20 . 30 . 40:8080','10.20.30.40:8080'),
            ('09 : 18 : 37\n120 . 5 %','09:18:37 120.5%'),
            ('2025.docx\n3.14\n\n','2025.docx 3.14'),
        ]:
            actual=ev("v=>polishOcr(v,'zh','zh','all')",raw)
            assert actual==expected,(raw,actual)
            assert ev("v=>polishOcr(v,'keep','keep','keep')",raw)==raw
        assert ev("""()=>['a','2','.','_'].every(ch=>{
            const v=ch.repeat(160000);
            return polishOcr(v,'zh','zh','all').length===160000
        })""")
        if cap:
            # Restoring raw text also selects raw punctuation and spaces.
            assert p.input_value(join)=='keep'
            p.select_option('#spacing','zh')
            p.select_option('#punct','zh')
            # Three long-image reads, one final copy. Reopening never recopies.
            ev('getShot("",3920)')
            p.wait_for_function('ready&&!busy&&long')
            p.click('#ocr')
            p.wait_for_function('!busy&&copies.length===3')
            assert ev("ops.filter(o=>o==='readImage').length===4 && copies[2][1].split('Tools').length===4")
            assert ev('copies[2][1]')==preserved*3
            p.click('#dismiss');p.click('#ocr')
            assert ev('copies.length===3')
            for fault in ('blocked','fail','empty'):
                ev('v=>window.fault=v',fault)
                p.click('#retry')
                p.wait_for_function('!busy')
                assert ev('copies.length===3')
                assert p.input_value(result)
                if fault=='blocked':assert '自动复制失败' in p.inner_text(status)
            # Delayed replies must not overwrite a subsequent copy, even after reopening.
            for action in ('seqNo++', "$('dismiss').click()"):
                ev("window.fault='';window.delay=true;window.complete=null;window.getShot()")
                p.wait_for_function('ready&&!busy&&!long')
                p.click('#ocr')
                p.wait_for_function('!!window.complete')
                ev(action+";complete()")
                p.wait_for_function('!busy')
                assert ev('copies.length===3')
            # A native action has already armed the clipboard before rendering.
            ev("window.delay=false;window.armed=seqNo;ops.length=0;getShot('ocr')")
            p.wait_for_function('!busy && copies.length===4')
            assert not ev("ops.includes('ocrBegin')")
            assert ev("copies[3][0] && String(lastInput)==='826,61,false'")
            assert '常规重试' in p.inner_text('#retry')
            p.click('#retry')
            p.wait_for_function('!busy&&copies.length===5')
            assert ev("copies[4][0] && String(lastInput)==='1239,92,true'")
            assert ev('copies[4][1]')==preserved and p.input_value(result)==preserved, (ev('copies[4]'),p.input_value(result),preserved,p.input_value(join))
            assert '增强重试' in p.inner_text('#retry')
            p.click('#retry')
            p.wait_for_function('!busy&&copies.length===6')
            assert ev("copies[5][0] && String(lastInput)==='826,61,false'")
        else:
            # Duplicate terminal notifications, failures and cancellation cannot copy.
            ev("post({event:'ocrText',result:sample});post({event:'ocrBusy'});post({event:'ocrCancel'});post({event:'ocrBusy'});post({event:'ocrError',message:'取消'})")
            assert ev('copies.length===2')
            ev("""async()=>{const c=document.createElement('canvas');c.width=74;c.height=34;
                const b=await new Promise(ok=>c.toBlob(ok));
                const d=new DataTransfer();d.items.add(new File([b],'t.png',{type:'image/png'}));
                $('ocrLocal').files=d.files;$('ocrLocal').dispatchEvent(new Event('change'))}""")
            p.wait_for_function('copies.length===3')
            assert ev("ops.includes('ocrBegin')&&copies[2][0]")
            assert ev('copies[2][1]')==preserved
        assert not errors,errors
        p.close()
print("PASS screenshot + standalone OCR defaults, formatting, one-copy lifecycle, edits, recovery, long strips, contention and long tokens")
