from playwright.sync_api import sync_playwright
from pathlib import Path
import tempfile, os
scratch=tempfile.TemporaryDirectory(prefix='perch-capture-')
output=Path(os.getenv('PERCH_TEST_OUTPUT',scratch.name))
output.mkdir(parents=True,exist_ok=True)
import secrets
n=secrets.token_hex(16)
source=(Path(__file__).resolve().parents[1]/'ui'/'capture.html').read_text().replace("script-src 'unsafe-inline'",f"script-src 'nonce-{n}'; base-uri 'none'; form-action 'none'").replace('<script>',f'<script nonce="{n}">')
test=Path(scratch.name)/'shot-nonce.html'
test.write_text(source)
with sync_playwright() as p:
 b=p.chromium.launch(executable_path=os.environ["PERCH_TEST_BROWSER"],args=[])
 page=b.new_page(viewport={"width":1040,"height":740})
 errs=[]
 page.on('pageerror',lambda err:errs.append(str(err)))
 page.on('console', lambda msg:print(msg.text))
 page.set_default_timeout(5000)
 page.add_init_script(r"""
 window.maxCanvas=0;
 for(const d of ['width','height']){
  const prop=Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype,d);
  Object.defineProperty(HTMLCanvasElement.prototype,d,{...prop,set:function(n){
   const total=n*this[d==='width'?'height':'width'];
   maxCanvas=Math.max(total,maxCanvas);
   if(total>16000000)throw Error('Oversize canvas '+total);
   return prop.set.call(this,n);
  }});
 }
 window.trigger=(w,h,scroll=false)=>{window.W=w;window.H=h;window.rdy=0;window.handler({data:{event:'shot',w,h,scroll}})};
 window.chrome=window.chrome||{}; window.ops=[];window.biggest=0;window.ocrPixels=0;window.ocrShade=null;
 window.chrome.webview={addEventListener:(type,fn)=>window.handler=fn,postMessage(m){
  const {op,id}=m;ops.push(op);
  let result=true;
  if(op==='panelInit'){result={kind:'capture',ocr:true,autoOcr:true,theme:'neon'};setTimeout(()=>trigger(1000,16000,true),10)}
  if(op==='frame'){
   const rows=Math.min(H-m.y,Math.floor(524288/(W*4)));
   result={rows,data:btoa('\xff'.repeat(rows*W*4))};
  }
  if(op==='exportBegin')window.total=0;
  if(op==='exportPart'){let bytes=atob(m.data).length;window.biggest=Math.max(biggest,bytes);if(bytes>524288||bytes%(W*4))throw Error('bad export');window.total+=bytes}
  if(op==='exportFinish'){if(total!==W*H*4)throw Error('short export');window.rdy=1}
  if(op==='readImage'){
   if(m.w>2400||m.h>2400||atob(m.gray).length!==m.w*m.h)throw Error('bad OCR tile');
   if(ocrPixels===0)window.ocrShade=atob(m.gray).charCodeAt(100*m.w+100);
   window.ocrPixels+=m.w*m.h;
   result={text:'识别测试',engine:'windows'}
  }
  queueMicrotask(()=>window.handler({data:{id,result}}))
 }}
 """)
 page.goto(test.as_uri())
 def check(expr):
  for i in range(300):
   if page.evaluate(expr):return
   page.wait_for_timeout(40)
  raise AssertionError((expr,page.evaluate('[ops,ocrPixels,maxCanvas,busy,document.getElementById("note").innerText]'),errs))
 check('!busy&&ready')
 assert page.evaluate("ocrPixels===0&&!ops.includes('readImage')") and page.is_hidden('#side')
 page.click('#ocr')
 check('!busy&&ready&&ocrPixels===16000000')
 assert page.evaluate("ocrShade===255")
 page.click('#dismiss')
 page.evaluate("commit({type:'mask',color:'#141923', x:0,y:0,u:200,v:200,line:8})")
 page.evaluate("window.ocrPixels=0")
 page.click('#ocr')
 check('!busy&&ready&&ocrPixels===16000000')
 assert page.evaluate("ocrShade===25"),page.evaluate('ocrShade')
 page.click('#save')
 check('window.rdy===1')
 page.evaluate('trigger(8192,300)')
 check('!busy&&ready&&image.width===8192')
 page.click('#save')
 check('window.rdy===1')
 assert page.evaluate('window.biggest===524288&&window.maxCanvas===16000000')
 print('PASS',page.evaluate('[ops.length,ocrPixels,maxCanvas,biggest]'))
 assert not errs,errs
 b.close()
