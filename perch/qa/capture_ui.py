from playwright.sync_api import sync_playwright
from pathlib import Path
import tempfile, os
scratch=tempfile.TemporaryDirectory(prefix='perch-capture-')
output=Path(os.getenv('PERCH_TEST_OUTPUT',scratch.name))
output.mkdir(parents=True,exist_ok=True)
with sync_playwright() as p:
 b=p.chromium.launch(executable_path=os.environ["PERCH_TEST_BROWSER"],args=[])
 page=b.new_page(viewport={"width":1040,"height":740})
 errs=[]
 page.on('pageerror',lambda err:errs.append(str(err)))
 page.on('console', lambda msg:print(msg.text))
 page.set_default_timeout(8000)
 if os.getenv("PERCH_TEST_TESSERACT"):
  import base64, subprocess
  models=Path(os.getenv('PERCH_TEST_TESSDATA','/usr/share/tesseract-ocr/5/tessdata')).resolve()
  for name in ('chi_sim.traineddata', 'eng.traineddata'):
   assert (models/name).is_file(),f'Set PERCH_TEST_TESSDATA to the directory containing {name}'
  def recognize(w,h,data):
   pgm=base64.b64decode(data,validate=True)
   assert len(pgm)==w*h
   r=subprocess.run(["tesseract","stdin","stdout","--tessdata-dir",str(models),"-l","chi_sim+eng","--oem","1","--dpi","200","-c","tessedit_create_tsv=1"],
      input=f"P5\n{w} {h}\n255\n".encode()+pgm,capture_output=True,check=True,timeout=20)
   lines=[];boxes=[]
   for row in r.stdout.decode().splitlines():
    cols=row.split('\t',11)
    if cols[0]=='4':lines.append([])
    if cols[0]!='5' or len(cols)!=12:continue
    x,y,width,height=map(int,cols[6:10]);word=cols[11]
    lines[-1].append(word)
    boxes.append(dict(x=x,y=y,w=width,h=height,line=len(lines),text=word))
   return dict(text='\n'.join(' '.join(row) for row in lines),boxes=boxes)
  page.expose_function("recognizeInTest",recognize)
 page.add_init_script(r"""
 const dispatch=r=>window.handler({data:r});
 const sample=document.createElement('canvas');sample.width=900;sample.height=500;
 const g=sample.getContext('2d',{willReadFrequently:true});
 g.fillStyle='#fefefd';g.fillRect(0,0,900,500);g.fillStyle='#e3f3eb';g.fillRect(0,0,900,150);g.fillStyle='#166352';
 g.font='bold 14px Noto Sans CJK SC';g.fillText('PERCH    /    项目看板',46,47);g.fillStyle='#123832';g.font='bold 30px Noto Sans CJK SC';g.fillText('内容整理进度报告',46,101);
 g.font='18px Noto Sans CJK SC';g.fillText('本周完成 1,684 份文档整理，与上周相比提升 23%。',46,204);
 for(let i=0;i<7;i++){
  let h=[60,74,114,96,166,108,82][i];g.fillStyle=i===4?'#26a78c':'#cee4e3';g.fillRect(56+115*i,415-h,90,h);
  g.fillStyle='#72817c';g.font='15px Noto Sans CJK SC';g.fillText('周'+'一二三四五六日'[i],85+115*i,448);
 }
 const width=sample.width;
 window.getNew=(h=500,scroll=false)=>{window.ht=h;dispatch({event:'shot',w:width,h,scroll})};
 window.calls=[];window.hideCount=0;
 window.chrome=window.chrome||{};
 window.chrome.webview={addEventListener:(type,fn)=>window.handler=fn,postMessage(m){
  const {op,id}=m;window.calls.push(op);
  let result=true;
  if(op==='panelInit'){result={kind:'capture',ocr:true,ocrHint:true};setTimeout(()=>window.getNew(),5)}
  if(op==='frame'){
   const rows=Math.min(500-(m.y%500),ht-m.y,64),pix=g.getImageData(0,m.y%500,900,rows).data;
   let data='';for(let i=0;i<pix.length;i+=24576)data+=btoa(String.fromCharCode(...pix.subarray(i,i+24576)));
   result={data,rows};
  }
  if(op==='exportBegin')window.total=0;
  if(op==='exportPart'){let bytes=atob(m.data).length;if(bytes>524288||bytes%3600)throw Error('bad export');window.total+=bytes}
  if(op==='readImage'){
   if(m.w>2400||m.h>2400||atob(m.gray).length!==m.w*m.h)throw Error('bad OCR tile');
   if(window.recognizeInTest){
    window.recognizeInTest(m.w,m.h,m.gray).then(data=>dispatch({id,result:{...data,engine:'tesseract'}}),
     e=>dispatch({id,error:e.message}));return
   }
   result={text:'PERCH   /   项目看板\n内  容整理进度报告\n本周完成 1,684 份文档整理, 与上周相比提升 23%。',engine:'windows',
    boxWidth:900,boxHeight:500,
    boxes:[{x:46,y:32,w:126,h:19,text:'PERCH   /   项目看板',line:1},
     {x:46,y:73,w:121,h:33,text:'内容整理',line:2},{x:167,y:73,w:120,h:33,text:'进度报告',line:2},
     {x:46,y:185,w:406,h:25,text:'本周完成 1,684 份文档整理，与上周相比提升 23%。',line:3}]}
  }
  if(op==='scroll')setTimeout(()=>window.getNew(3920,true),5);
  if(op==='snip')setTimeout(()=>dispatch({event:'shotCancel'}),5);
  if(op==='hide')window.hideCount++;
  if(op==='copy')window.copied=m.text;
  queueMicrotask(()=>dispatch({id,result}))
 }}
 """)
 page.goto((Path(__file__).resolve().parents[1]/'ui'/'capture.html').resolve().as_uri())
 page.wait_for_timeout(150)
 page.wait_for_selector('#plane:visible')
 def wait_for_check(expr):
  for _ in range(100):
   if page.evaluate(expr):return
   page.wait_for_timeout(55)
  raise AssertionError((expr,page.evaluate('[total,hideCount,calls,busy,document.activeElement.id]')))
 def snap(id):page.screenshot(path=output/f'shot-{id}.png')
 def draw(tool,x,y,u,v):
  page.click('#tools [data-value='+tool+']')
  box=page.locator('#plane').bounding_box()
  page.mouse.move(box['x']+x,box['y']+y)
  page.mouse.down();page.mouse.move(box['x']+u,box['y']+v,steps=4);page.mouse.up()
 assert page.evaluate("!calls.includes('readImage')") and page.is_hidden('#side')
 draw('rect',505,227,621,425)
 draw('arrow',727,254,636,287)
 draw('label',734,238,734,238)
 page.fill('#label','重点关注')
 page.click('#sizes [data-value="2"]')
 assert page.evaluate("writing.font===36 && document.activeElement.id==='label'")
 page.click('#sizes [data-value="1"]')
 assert page.evaluate("writing.font===26")
 corner=page.locator('#editor [data-corner=se]').bounding_box()
 page.mouse.move(corner['x']+4,corner['y']+4);page.mouse.down();page.mouse.move(corner['x']+32,corner['y']+4);page.mouse.up()
 assert page.evaluate("writing.font>26")
 page.click('#sizes [data-value="1"]')
 snap('inline')
 page.keyboard.press('Enter')
 assert page.locator('#plane #editor').count()==1
 draw('label',739,245,739,245)
 assert page.input_value('#label')=='重点关注'
 page.fill('#label','保留原文')
 page.keyboard.press('Escape')
 assert page.evaluate("marks.length===3&&marks[2].text==='重点关注'")
 draw('label',739,245,739,245);page.fill('#label','修改文字')
 page.keyboard.press('Enter')
 assert page.evaluate("edits(historyPos).get(2).text==='修改文字'")
 page.keyboard.press('Control+z')
 assert page.evaluate("edits(historyPos).get(2).text==='重点关注'")
 snap('demo')
 assert page.text_content('#count').endswith('3 处标注')
 page.click('#ocr');page.wait_for_timeout(50)
 if os.getenv("PERCH_TEST_TESSERACT"):
  page.wait_for_function("!busy",timeout=25000)
  page.select_option('#spacing','zh')
  actual=page.input_value('#recognized')
  print(actual)
  assert page.locator('#textLayer span').count()>=5
  snap('tesseract')
  assert '进度报告' in actual and '23%' in actual and not errs
  b.close()
  print('PASS local OCR test')
  raise SystemExit(0)
 # Actual pointer selection, zoom-scaled geometry, keyboard and click copy.
 assert page.locator('#toolbar #ocr,#toolbar #scroll').count()==2
 def check_map():
  page.wait_for_timeout(65)
  img=page.locator('#image').bounding_box();word=page.locator('#textLayer span').nth(1).bounding_box()
  assert abs(img['x']+46*img['width']/900-word['x'])<1
  assert abs(img['y']+73*img['height']/500-word['y'])<1
  assert abs(img['width']*121/900-word['width'])<1
  return word
 word=check_map()
 page.mouse.click(word['x']+2,word['y']+5)
 page.wait_for_selector('#pickCopy:visible')
 page.click('#pickCopy')
 assert page.evaluate('window.copied')=='内容整理',page.evaluate('window.copied')
 page.click('#scale');page.evaluate('view.scrollTo(0,0)');word=check_map()
 page.mouse.move(word['x']+1,word['y']+8);page.mouse.down()
 page.mouse.move(word['x']+239,word['y']+8,steps=15);page.mouse.up()
 page.keyboard.press('Control+c')
 assert page.evaluate('window.copied')=='内容整理进度报告',page.evaluate('[getSelection().toString(),window.copied]')
 assert not page.evaluate("calls.includes('exportBegin')")
 page.click('#fit');page.select_option('#spacing','zh');page.select_option('#punct','smart');page.click('#copyText')
 assert '内容整理' in page.evaluate('copied') and '整理，' in page.evaluate('copied')
 page.wait_for_timeout(2850);snap('ocr')
 page.set_viewport_size({'width':500,'height':580});snap('narrow-ocr')
 page.click('#dismiss');snap('narrow')
 page.set_viewport_size({'width':1040,'height':740})
 for t in ['ellipse','mosaic','pen']:draw(t,60,75,190,140)
 page.keyboard.press('Control+z');page.keyboard.press('Control+y')
 assert page.text_content('#count').endswith('6 处标注')
 page.click('#save');page.wait_for_timeout(75);wait_for_check('total===900*500*4')
 page.click('#resnip');page.wait_for_timeout(70);assert page.text_content('#count').endswith('6 处标注')
 page.click('#scroll');assert '撤销' in page.text_content('#note')
 for i in range(6):page.click('#undo')
 page.click('#scroll');page.click('#proceed');page.wait_for_timeout(200);assert page.evaluate("document.getElementById('image').height===3920")
 assert page.evaluate("calls.filter(t=>t==='readImage').length")==1 and page.is_hidden('#side')
 page.click('#ocr');page.wait_for_timeout(180)
 assert page.evaluate("calls.filter(t=>t==='readImage').length")>=4
 assert page.evaluate("layer.lastChild.getBoundingClientRect().top>plane.getBoundingClientRect().top+plane.getBoundingClientRect().height*.85")
 page.click('#dismiss')
 page.keyboard.press('Enter');page.wait_for_timeout(200)
 wait_for_check('hideCount===1&&total===3920*900*4')
 page.evaluate('closing=false;window.getNew()');page.wait_for_timeout(90)
 page.click('#ocr');page.wait_for_timeout(50);page.click('#dismiss')
 before=page.evaluate('Array.from(ctx.getImageData(80,100,1,1).data)')
 
 page.click('#ocr');page.fill('#recognized','未保存修改');page.click('#dismiss')
 draw('mask',150,125,50,85)
 page.click('#stay');assert page.input_value('#recognized')=='未保存修改'
 draw('mask',150,125,50,85)
 page.click('#proceed')
 assert page.evaluate('Array.from(ctx.getImageData(80,100,1,1).data)')==[255,89,91,255]
 assert not page.input_value('#recognized') and not page.locator('#textLayer span').count()
 page.click('#undo');assert page.evaluate('Array.from(ctx.getImageData(80,100,1,1).data)')==before
 page.click('#in');assert page.inner_text('#scale')=='125%'
 page.click('#scale');assert page.inner_text('#scale')=='100%'
 page.click('#ocr');page.keyboard.press('Escape');page.wait_for_timeout(80)
 assert page.is_hidden('#side')
 page.keyboard.press('Escape');page.wait_for_timeout(30)
 assert page.evaluate('hideCount===2')
 page.evaluate('closing=false')
 draw('rect',44,55,188,110)
 page.evaluate('window.handler({data:{event:"shotClose"}})')
 page.wait_for_selector('#confirm[open]')
 page.keyboard.press('Escape');page.wait_for_timeout(60);assert page.is_hidden('#confirm')
 page.click('#resnip');page.click('#proceed');page.wait_for_timeout(70)
 assert page.text_content('#count').endswith('1 处标注')
 page.keyboard.press('Escape');page.click('#proceed')
 assert page.evaluate('hideCount===3')
 page.evaluate('closing=false')
 
 for width in [320,470,640,790,830,975,1040,1366,1920]:
  page.set_viewport_size({'width':width,'height':600})
  for withocr in [False,True]:
   page.evaluate('(on)=>{document.getElementById("side").hidden=!on}',withocr)
   page.wait_for_timeout(30)
   bad=page.evaluate("""Array.from(document.querySelectorAll('header,footer,main,#toolbar,aside')).filter(o=>o.scrollWidth>o.clientWidth+1).map(o=>[o.id,o.tagName,o.scrollWidth,o.clientWidth])""")
   assert not bad,(width,bad)
 page.evaluate('window.handler({data:{event:"shot",w:8200,h:17000}})')
 assert page.is_visible('#again')
 page.evaluate('window.getNew()');page.wait_for_timeout(80)
 assert page.is_visible('#plane')

 # Selecting a tool at the native bar is scoped to one shot, including 文.
 previous=page.evaluate("calls.filter(t=>t==='readImage').length")
 page.set_viewport_size({'width':1040,'height':740})
 for tool in ['arrow','ocr','rect']:
  page.evaluate("tool=>window.handler({data:{event:'shot',w:900,h:500,tool}})",tool)
  wait_for_check("ready&&!busy")
  if tool=='ocr':
   assert page.is_visible('#side')
   previous+=1
  else:
   assert page.is_hidden('#side') and page.evaluate('active')==tool
  assert page.evaluate("calls.filter(t=>t==='readImage').length")==previous
 for theme,cycle in [('mint',''),('night',''),('cloud',''),('neon','')]+[('auto',v) for v in ['day','dawn','breeze','sunset','dusk']]:
  page.evaluate('([theme,cycle])=>Object.assign(document.documentElement.dataset,{theme,cycle})&&true',[theme,cycle])
  dark=page.evaluate("getComputedStyle(document.documentElement).colorScheme==='dark'")
  assert dark==(theme=='night')
  snap(cycle or theme)
 print('passes',page.evaluate('calls.length'),errs)
 assert not errs
 b.close()
