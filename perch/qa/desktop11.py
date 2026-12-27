"""UI actions on the local pages with fake native replies. Does not launch apps."""
from main_protocol import BRIDGE,transfer
from main_ui import chromium,wait_for
from pathlib import Path
root=Path(__file__).resolve().parents[1]/'ui'
bridge=BRIDGE.replace("queueMicrotask",r"""
 if(msg.op==='askDocs'){
   if(msg.q==='hold')return;
   const prefix='<img onerror=alert(1)>。',quote='评审 28000 元',text=prefix+quote+'。';
   result={items:[{...docs[0],loc:'第 2 段',text,snapshot:'fixture',pos:0,offset:0,end:text.length,focusOffset:prefix.length,focusEnd:prefix.length+quote.length}],qaMode:msg.semantic?'extract':'source',answer:msg.semantic?quote+' [1]':''};
 }
 if(msg.op==='infoSpace')result={schema:window.testSchema||25,current:"DO_NOT_COPY",incremental:true,total:102400,wal:0,free:10240,groups:[10240,10240,10240,10240,20480,30720],duplicates:{groups:5,copies:8,bytes:45100}};
 if(msg.op==='infoSpace'&&window.withDetail)result.breakdown={path:"DO_NOT_COPY",chunks:4096,shared:2048,templates:1024,metadata:3072,terms:8192,identifiers:2048,vectors:6144,briefs:3072,queue:1024};
 if(msg.op==='search'&&msg.mode==='keyword')result.items=[{...docs[0],copyCount:1,copies:[docs[1]]}];
 if(msg.op==='search'&&msg.q==='1/2')result={items:[{id:-1,kind:'app',ext:'tool',iconKey:'calculator',toolId:'value',name:'0.5',category:'计算器',path:'1/2'}],ms:1,total:1};
 if(msg.op==='pickFolder')result='D:\\Paddle';
 if(msg.op==='ocrProbe')result={detail:'检查完成'};
 queueMicrotask""")
errors=[]
with chromium() as browser:
 p=browser.new_page(viewport=dict(width=1280,height=800),locale='zh-CN')
 p.on('pageerror',lambda e:errors.append(str(e)))
 p.set_default_timeout(4200);p.add_init_script(bridge)
 p.goto((root/'index.html').as_uri())
 click=p.click;ev=p.evaluate;press=p.keyboard.press
 wait_for(p,"!!state&&items.length>0")
 click('#askLaunch');assert not p.locator('#askGen').count()
 click('#askSetup');p.wait_for_selector('#importModel')
 transfer(p,'keyword');click('#showCopies')
 assert p.locator('#copyPaths article').count()==2
 click('#copyPaths article:nth-child(2) button:nth-child(2)')
 assert ev("req.some(x=>x.op==='open'&&x.reveal&&x.doc===2&&x.expectedPath.endsWith('专家意见汇总表2.docx'))")
 press('Escape');p.select_option('#root',index=1)
 click('#askLaunch');assert not p.is_checked('#askSem')
 click('#askRun');wait_for(p,"$('evidence').childElementCount===1")
 assert ev("req.some(x=>x.op==='askDocs'&&!('generate' in x)&&x.root.endsWith('研究项目'))")
 assert not p.is_visible('#askResult') and not p.locator('#evidence img').count()
 click('#askSem');click('#askRun')
 wait_for(p,"$('answerText').textContent.includes('28000')")
 click('#answerCopy');assert ev("req.some(x=>x.op==='copy'&&x.text.includes('28000'))")
 p.fill('#docQuestion','hold');press('Enter');click('#askStop')
 assert ev("req.some(x=>x.op==='cancelAnswer')")
 press('Escape');click('[data-page=status]');click('#inspectSpace')
 assert '8 个额外副本' in p.inner_text('#spacePanel')
 assert not p.is_visible('#spaceDetail')
 ev("window.withDetail=true");click('#inspectSpace')
 assert not p.is_visible('#spaceSections')
 click('#spaceDetail summary')
 assert p.locator('#spaceSections dd').count()==9
 assert p.locator('#spaceSections span').all_text_contents()==[f'{n} KB' for n in (4,2,1,3,8,2,6,3,1)]
 assert ev("!$('spaceSections').querySelector('dd').matches('[hidden]')&&$('spaceSections').scrollWidth<=$('spaceSections').clientWidth")
 assert '可启用双字符索引' in p.inner_text('#spaceBasis')
 ev("window.testSchema=24");click('#inspectSpace')
 assert '可启用双字符索引' in p.inner_text('#spaceBasis')
 ev("window.testSchema=26");click('#inspectSpace')
 assert '已启用双字符与紧凑编号索引' in p.inner_text('#spaceBasis')
 click('#copySpace')
 copied=ev("JSON.parse(req.filter(o=>o.op==='copy').at(-1).text)")
 assert copied['schema']==26 and copied['perchVersion']=='1.0.1'
 assert copied['breakdown']['identifiers']==2048 and len(copied['breakdown'])==9
 assert 'DO_NOT_COPY' not in str(copied) and 'path' not in str(copied)
 transfer(p,'settings');click('[data-pref=enhance]')
 assert not p.locator('#chatSettings').count()
 ev("for(const k of ['ntfs','ocr'])if(!$(k).checked)$(k).click()")
 p.select_option('#ocrEngine','paddle')
 click('#save');assert not ev("req.some(x=>x.op==='settings')")
 click('#chooseOcr');click('#save');wait_for(p,"saved.ocrEngine==='paddle'&&saved.ntfs")
 assert ev("req.filter(x=>x.op==='ocrProbe'&&x.engine==='paddle'&&x.data==='D:\\\\Paddle').length>=2")
 transfer(p,'file','1/2');wait_for(p,"chosen?.toolId==='value'");click('#open')
 assert ev("req.some(x=>x.op==='copy'&&x.text==='0.5')")
 p.goto((root/'quick.html').as_uri())
 ev("receive({data:{event:'show',mode:'quick',theme:'mint',launcher:false,folders:[]}})")
 p.fill('#query','1/2');wait_for(p,"!pending&&rows[0]?.toolId==='value'")
 press('Enter');wait_for(p,"req.some(x=>x.op==='copy'&&x.text==='0.5')")
 assert not ev("req.some(x=>x.op==='open'||x.op==='tool')") and not errors,errors
 print('PASS evidence, grounding UI, stop, scope, paths, idle cleanup settings, OCR probing and calculated result copy')

