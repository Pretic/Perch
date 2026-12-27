"""Sample rendered text contrast in the real UI using Chromium and a fake host.

Run from the crate directory with python qa/theme_qa.py. Playwright and Pillow
are required. Optional PERCH_TEST_BROWSER selects a local Chromium executable.
The measured backgrounds include gradients and blended surfaces. Native menus,
SVG, disabled controls, offscreen nodes and OS backdrop effects are excluded.
This is a regression probe of visible samples, not a compliance certification.
"""
from argparse import ArgumentParser
from io import BytesIO
from PIL import Image
from pathlib import Path
from main_ui import chromium, find_project, wait_for
from main_protocol import BRIDGE, transfer

SAMPLE = r"""() => {
 const root=document.querySelector('dialog[open]')||document.body;
 const nodes=[],walk=document.createTreeWalker(root,NodeFilter.SHOW_TEXT);
 function add(el,rect,content,placeholder=false,field=false) {
  if(!rect.width || !rect.height || el.closest(':disabled,svg,script,style,option'))return;
  let style=getComputedStyle(el,placeholder?'::placeholder':null);
  if(style.visibility!=='visible')return;
  let opacity=placeholder?Number(style.opacity):1;
  for(let p=el;p;p=p.parentElement)opacity*=Number(getComputedStyle(p).opacity);
  if(opacity<.01)return;
  let y=Math.floor(rect.top+rect.height/2);
  let x=Math.floor(rect.left+(field?Math.min(15,rect.width/3):rect.width/2));
  let at=document.elementFromPoint(x,y);
  if(!at||!el.contains(at)&&!(at.contains(el)&&style.pointerEvents==='none'))return;
  let label=el.id?'#'+el.id:el.classList.length?'.'+el.classList[0]:el.tagName;
  const color=style.color.match(/[\d.]+/g).map(Number);
  nodes.push({x,y,opacity:opacity*(color[3]??1),fg:color.slice(0,3),label,
     text:content.slice(0,20),size:parseFloat(style.fontSize),bold:Number(style.fontWeight)>=700});
 }
 let t;
 while(t=walk.nextNode()) {
  const text=t.textContent.trim();if(!text)continue;
  const r=document.createRange();r.selectNodeContents(t);
  for(const box of r.getClientRects())add(t.parentElement,box,text);
 }
 for(const el of root.querySelectorAll('select,input:not([type="checkbox"]),textarea')){
  const text=el.value||el.placeholder;
  if(text)add(el,el.getBoundingClientRect(),text,!el.value,true);
 }
 return nodes;
}"""

# Keep the original currentColor, borders and SVG fills for background sampling.
HIDE = """*,input::placeholder,textarea::placeholder{
-webkit-text-fill-color:transparent!important; text-shadow:none!important;
caret-color:transparent!important}"""


def luminance(rgb):
    def ch(v):
        v /= 255
        return v/12.92 if v<=.04045 else ((v+.055)/1.055)**2.4
    return sum(a*ch(v) for a,v in zip((.2126,.7152,.0722),rgb))


def measure(page, name, violations, *, backdrop=False):
    page.evaluate("document.fonts.ready")
    page.wait_for_timeout(145)
    rows=page.evaluate(SAMPLE)
    assert rows,name
    style=page.add_style_tag(content=HIDE)
    try:
        raw=Image.open(BytesIO(page.screenshot(animations='disabled',omit_background=backdrop)))
        if backdrop:
            raw=Image.alpha_composite(Image.new('RGBA',raw.size,'black'),raw.convert('RGBA'))
        pixels=raw.convert('RGB')
    finally:
        style.evaluate('s=>s.remove()')
    results=[]
    for row in rows:
        bg=pixels.getpixel((row['x'],row['y']))
        fg=tuple(a*row['opacity']+b*(1-row['opacity']) for a,b in zip(row['fg'],bg))
        lo,hi=sorted([luminance(fg),luminance(bg)])
        ratio=(hi+.05)/(lo+.05)
        minimum=3 if row['size']>=24 or (row['size']>=18.67 and row['bold']) else 4.5
        if ratio<minimum:
            key=(name,row['label'],'#%02x%02x%02x'%tuple(row['fg']))
            example=(ratio,'#%02x%02x%02x'%bg,row['text'])
            violations[key]=min(example,violations.get(key,example))
        results.append(ratio)
    print(f'{name:18s} {len(rows):3d} samples, lowest {min(results):.2f}')


def main():
    parser=ArgumentParser(description=__doc__)
    parser.add_argument('--report-only',action='store_true')
    parser.add_argument('--glass-black',action='store_true',help='Add worst-case glass samples composited over black')
    parser.add_argument('--project',type=Path,default=find_project())
    args=parser.parse_args()
    ui=args.project.resolve()/'ui'
    violations={}
    errors=[]
    with chromium() as browser:
        def load(doc,width,height,bridge):
            page=browser.new_page(viewport=dict(width=width,height=height),device_scale_factor=1)
            page.on('pageerror',lambda e:errors.append(str(e)))
            page.set_default_timeout(4000)
            page.add_init_script(bridge)
            page.goto((ui/doc).as_uri())
            return page
        p=load('index.html',1440,900,BRIDGE+'window.samples=docs;')
        wait_for(p,'items.length>0')
        p.hover('.hit[data-idx="1"]')
        measure(p,'files + hover',violations)
        transfer(p,'keyword')
        p.hover('#submit')
        measure(p,'text + hover',violations)
        p.mouse.move(0,0)
        p.evaluate(r'''() => {
          Object.assign(window.samples[0],{kind:'text',ext:'md',matchType:'both',
            text:'# 专家评审\n\n| 议题 | 状态 |\n|---|---|\n| 测试项目 | 已通过 |\n\n> 专家意见核对'});
          Object.assign(window.samples[1],{name:'项目指引.pdf',text:'评审工作安排',matchType:'semantic'});
        }''')
        p.click('[data-mode=hybrid]')
        p.wait_for_selector('.reason.related')
        p.wait_for_selector('#excerpt table')
        measure(p,'hybrid',violations)
        p.click('[data-mode=semantic]')
        measure(p,'semantic',violations)
        p.click('#clear')
        measure(p,'empty',violations)
        for section in ['folders','status','settings']:
            p.click('nav [data-page='+section+']')
            p.mouse.move(0,0)
            measure(p,section,violations)
        p.click('#recordKey')
        measure(p,'recording',violations)
        p.keyboard.press('Escape')
        p.evaluate("async()=>{window.conflict=true;await readShortcut()}")
        measure(p,'key warning',violations)
        p.evaluate("async()=>{window.conflict=false;await readShortcut()}")
        for alert in [False, True]:
            p.evaluate('warn=>toast("保存提示",warn)',alert)
            measure(p,'error toast' if alert else 'status toast',violations)
            p.click('#toast')
        p.uncheck('#rememberFolders')
        p.locator('#excluded').scroll_into_view_if_needed()
        measure(p,'settings lower',violations)
        p.click('#clearRecent')
        p.wait_for_selector('dialog[open]')
        measure(p,'confirm',violations)
        p.hover('#yes')
        measure(p,'confirm hover',violations)
        p.click('#no')
        p.close()
        p=load('quick.html',680,456,BRIDGE.replace("if (msg.op === 'ready')","if (false)"))
        folders=[dict(label=x,path='D:\\'+x,source='最近打开',pinned=i==1)
                 for i,x in enumerate(['研究报告','项目验收','资料管理'])]
        def show(mode,expanded=False,glass=False):
            p.evaluate('data=>receive({data})',dict(event='show',mode=mode,folders=folders,
                current='D:\\下载',hotkey='DoubleCtrl',expanded=expanded,ctrlG=True,glass=glass))
            p.wait_for_selector('.item')
        show('quick')
        measure(p,'quick recent',violations)
        p.fill('#query','专家')
        p.wait_for_selector('.item mark')
        p.locator('.item').nth(1).hover()
        measure(p,'quick file hover',violations)
        p.keyboard.press('Control+f')
        p.keyboard.press('Enter')
        p.wait_for_selector('.item')
        measure(p,'quick text',violations)
        p.mouse.move(0,0)
        show('quick',glass=True)
        measure(p,'glass quick',violations)
        if args.glass_black:
            measure(p,'glass quick black',violations,backdrop=True)
        p.set_viewport_size(dict(width=600,height=98))
        show('follow')
        measure(p,'follow compact',violations)
        p.set_viewport_size(dict(width=600,height=350))
        show('follow',True)
        measure(p,'follow expanded',violations)
        p.evaluate("receive({data:{event:'notice',text:'目录暂不可用',path:'D:\\\\资料'}})")
        measure(p,'follow notice',violations)
        p.click('#discard')
        p.click('#history')
        measure(p,'follow history',violations)
        p.click('#favorite')
        measure(p,'follow favorites',violations)
        show('follow',True,glass=True)
        measure(p,'glass follow',violations)
        if args.glass_black:
            measure(p,'glass follow black',violations,backdrop=True)
        p.close()
    assert not errors,errors
    for (name,label,fg),(ratio,bg,example) in violations.items():
        print(f'{name:18s} {label} {fg}/{bg} {ratio:.2f} {example}')
    if not args.report_only:
        assert not violations,f'{len(violations)} combinations below target'


if __name__=='__main__':
    main()
