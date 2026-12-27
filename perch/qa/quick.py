"""Run python qa/quick.py after installing Playwright and Chromium.
PERCH_CHROMIUM may specify an installed Chromium executable.
Only the WebView2 bridge is simulated, all HTML/CSS and JS run in Chromium.
"""
import os
from pathlib import Path
from playwright.sync_api import sync_playwright
P=Path(__file__).resolve().parent
captures=Path(os.environ.get('PERCH_QA_CAPTURE',P))
captures.mkdir(parents=True,exist_ok=True)
BASE=P.parent if (P.parent/'ui/quick.html').exists() else P.parent/'perch'
local_chrome=BASE.parent/'chrome/usr/lib/chromium/chromium-headless-shell'
chrome=os.environ.get('PERCH_CHROMIUM') or (str(local_chrome) if local_chrome.exists() else None)
ROOT=r'D:\PerchDemo\Examples'
folders=[
 dict(path=ROOT+'\\2030 展览\\展品分组样例',label='展品分组样例',source='资源管理器',pinned=False),
 dict(path=ROOT+'\\示例展厅布局方案\\现场照片',label='现场照片',source='资源管理器',pinned=False),
 dict(path=ROOT+'\\标准模板\\公司资料',label='公司资料',source='已收藏',pinned=True),
 dict(path=ROOT+'\\2030 示例数据文件',label='2030 示例数据文件',source='本应用最近',pinned=True),
 dict(path=ROOT+'\\研究报告\\专家评审材料',label='专家评审材料',source='最近打开',pinned=False),
 dict(path='D:\\合同评审',label='合同评审',source='最近使用',pinned=False),
]
files=[('专家评审工作方案（修订版）.docx','word','样例资料 · 展厅管理'),('专家评审打分汇总表.xlsx','excel','专项研究\\验收材料'),('专家评审会议纪要.pdf','pdf','2030 展览\\展品分组样例'),('专家评审材料','folder','研究报告'),('关于召开专家评审会的通知.docx','word','科研项目\\管理制度'),('专家评审汇报材料.pptx','ppt','项目汇报\\现场评审会'),('专家评审意见反馈表.xlsx','excel','专项研究\\验收材料'),('专家评审工作资料.zip','archive','2030 展览\\评审资料'),('星橙展厅专家评审报告2030年09月第三季度展厅布局样例（修订版）专家评审展品设计样稿终稿.docx','word','2030 展览\\评审资料')]
rows=[dict(id=i+1,name=s,ext=s.split('.')[-1] if k!='folder' else '',path=ROOT+'\\'+p+'\\'+s,kind=k,sz=150000,mt=1797351705000000000-i*86400000000000)for i,(s,k,p)in enumerate(files)]
texts=['项目管理部门应当按照专家评审程序要求，检查资料完整性和规范性。','主要指标 | 评分标准 | 专家评审结果 | 结论建议','会议听取了项目进展情况汇报，专家评审组认为研究成果符合预期目标。','会议将邀请专家评审项目技术方案，请各单位提前准备好汇报材料。','阶段一，项目论证与专家评审。','按计划开展内部评审和专家评审，完成意见闭环整改。']
body=[dict(x,loc='正文 · 段落 1–9' if j==0 else ['工作表 1','第 2 页','正文 · 段落 1–12','幻灯片 3','正文'][j-1],text=texts[j],id=(-1 if j%2 else 1)*x['id']) for j,x in enumerate([z for z in rows if z['kind'] not in ['folder','archive']][:6])]
with sync_playwright() as pw:
 b=pw.chromium.launch(executable_path=chrome,headless=True)
 page=b.new_page(viewport={'width':680,'height':456})
 page.set_default_timeout(2500)
 errs=[];calls=[];scanning=False
 def call(x):
  op=x['op']
  if op=='fit':return dict(id=x['id'],result=True)
  calls.append(x)
  result=True
  if op=='search':
   if x['mode']=='keyword':
    result=dict(items=[],total=0,scan=19,finished=False)
    if x['q']=='persistent':
     result=dict(items=(body*8)[x['offset']:x['offset']+x['limit']],total=48,scan=0)
   elif x.get('kind')=='folder':
    result=dict(items=[r for r in rows if r['kind']=='folder' and x['q'] in r['name']],total=1,ms=1)
   else:
    arr=[] if x['q']=='none' else rows
    if x['q']=='many':arr=arr*7
    result=dict(items=arr[x['offset']:x['offset']+x['limit']],total=len(arr),ms=4)
  if op=='scanResults':
   result=dict(items=body,total=len(body),finished=True)
   if scanning:
    allrows=body*8
    result=dict(items=allrows[x['offset']:x['offset']+x['limit']],total=len(allrows),finished=False,done=134,planned=9810,errors=3)
  if op=='cancelScan':
   result=dict(items=body,total=len(body),finished=False,done=134,planned=9810)
  if op=='pin':
   for f in folders:
    if f['path']==x['path']:f['pinned']=x['enabled']
   result=folders
  return dict(id=x['id'],result=result)
 page.on('pageerror',lambda e:errs.append(str(e)))
 page.expose_function('creRequest',call)
 page.add_init_script("""window.chrome=window.chrome||{};window.chrome.webview={addEventListener:(s,f)=>window.receive=f,postMessage:async o=>{const data=await window.creRequest(o);if(o.q==='slow')await new Promise(r=>setTimeout(r,220));window.receive({data})}}""")
 page.goto((BASE/'ui/quick.html').as_uri())
 def emit(**args):
  page.evaluate('data=>window.receive({data})',args);page.wait_for_timeout(90)
 def size(w,h):page.set_viewport_size(dict(width=w,height=h))
 def show(mode,expanded=False,count=6):
  emit(event='show',mode=mode,folders=folders[:count],expanded=expanded,current='D:\\下载',hotkey='DoubleCtrl',ctrlG=True)
 def shot(s):
  page.wait_for_timeout(100)
  page.mouse.move(0,0)
  page.screenshot(path=str(captures/(s+'.png')))
  print(s,page.evaluate("""()=>[...document.querySelectorAll('body,header,footer, .item,.tools, .modes,kbd,.side')].filter(el=>el.clientWidth&&el.scrollWidth>el.clientWidth+1).map(el=>[el.className,el.innerText.slice(0,15),el.clientWidth,el.scrollWidth])"""),flush=True)
 def press(key):
  page.keyboard.press(key);page.wait_for_timeout(100)
 def query(s):
  page.fill('#query',s);page.wait_for_timeout(125)
 def req(op):
  assert calls[-1]['op']==op,calls[-3:]
 show('quick')
 query('专家评审')
 shot('files')
 press('Control+f');shot('prompt');page.wait_for_function('scan && rows.length > 1 && !pending')
 shot('text')
 press('ArrowDown');press('Control+Enter')
 assert any(x['op']=='open' and x['reveal'] and x['entry'] and x['doc']==2 for x in calls), calls[-4:]
 show('quick');query('none');shot('none')
 emit(event='hidden')
 size(600,98);show('follow');shot('follow')
 assert not page.evaluate("document.activeElement.id==='query'"),'auto-focused compact follow'
 page.click('.item .name')
 req('go')
 page.click('#expand');page.wait_for_timeout(125);size(600,350)
 shot('expanded')
 press('Control+c');req('copy')
 press('Control+g');req('go')
 page.click('#favorite');shot('favorite')
 page.click('#history');shot('history')
 page.click('#history');query('专家');shot('folderquery')
 press('Escape');req('hide')
 emit(event='hidden')
 size(600,350)
 show('follow',True,0);shot('enrich')
 emit(event='folders',folders=folders)
 assert page.locator('.item').count()==len(folders)
 emit(event='notice',text='打开窗口没有切换到指定目录。',path=folders[1]['path'])
 page.click('#fallback');req('copy');assert calls[-1]['text']==folders[1]['path']
 page.click('.item[aria-selected=true] .pin');req('pin')
 assert page.locator('.item[aria-selected=true] .pin').get_attribute('title')=='取消收藏'
 size(396,285);shot('follow_small')
 press('F5');req('refreshFolders')
 size(680,456);show('quick')
 query('many')
 assert page.locator('.item').count()==36
 press('PageDown');req('search');assert calls[-1]['offset']==36
 assert page.locator('.item').count()==27
 press('PageUp');req('search');assert calls[-1]['offset']==0
 press('Control+f');query('persistent');press('Enter')
 press('PageDown');req('search');assert calls[-1]['offset']==36
 assert page.locator('.item').count()==12
 scanning=True
 query('专家评审');press('Enter');shot('scanning')
 press('PageDown');req('scanResults');assert calls[-1]['offset']==36
 assert page.locator('.item').count()==12
 press('PageUp')
 size(384,290);shot('small')
 page.click('#stop');req('cancelScan')
 assert page.locator('#stop').is_hidden()
 press('Control+k')
 page.fill('#query','slow');page.wait_for_timeout(80);press('Enter')
 page.wait_for_timeout(225);req('hide')
 assert calls[-2]['op']=='open'
 assert len([x for x in calls if x.get('q')=='slow'])==1
 show('quick')
 page.fill('#query','slow');page.wait_for_timeout(80);press('Enter')
 query('none');page.wait_for_timeout(250)
 assert page.locator('.item').count()==0
 n=len(calls)
 page.dispatch_event('#query','compositionstart')
 page.fill('#query','shi')
 press('Enter')
 assert len(calls)==n,calls[n:]
 page.dispatch_event('#query','compositionend')
 page.wait_for_timeout(150);req('search')
 assert calls[-1]['q']=='shi'
 emit(event='toMain');req('main');assert calls[-1]['q']=='shi'
 size(600,98);show('follow')
 page.click('#query');req('expand')
 size(600,350)
 page.click('#expand');req('expand');assert not calls[-1]['expanded']
 size(600,98)
 show('follow')
 page.click('#favorite');req('expand')
 size(600,350)
 assert page.locator('.item').count()==3
 emit(event='hidden')
 assert not errs,errs
 print('errors',errs)
 print('calls',[x['op'] for x in calls])
 b.close()
