"""Fresh Chromium generated HTML, no network, office/desktop test fixtures only."""
import json,os
from pathlib import Path
from playwright.sync_api import sync_playwright

css="""*{margin:0;padding:0;box-sizing:border-box}
body{height:100vh;background:#eef0f2;color:#242935;font:16px 'Noto Sans CJK SC',sans-serif}
header{position:absolute;inset:0 0 auto;background:#fff;height:124px;border-bottom:1px solid #ccc;font-size:18px;padding:10px 28px;line-height:34px}
h1{font-size:27px;font-weight:600;margin-bottom:20px}
article{line-height:2.2;font-size:16px}
section{position:absolute}
p{margin:8px auto}
div{line-height:2}
strong{color:#198275;font-size:19px;letter-spacing:1px}
span{display:inline-block;padding:5px 16px;margin-right:18px}
button{border:1px solid #c3cbce;border-radius:5px;padding:6px 20px;font:inherit;color:inherit;background:transparent}
button+button{background:#188776;color:white;border-color:transparent;margin-left:15px}
hr{border:0;border-bottom:1px solid #e3e9ea;margin:17px auto}
footer{position:absolute;bottom:32px;right:34px}
"""
def basecontent():
    return '<h1>本地检索设置</h1><article>仅在本机建立索引，文档与模型保存在原位置。<br>可按正文或文件名搜索已添加的目录。</article>'

def ppt(color,shadow):
    return f'''<style>body{{background:{color};color:#161616}}
    .paper{{background:white;left:15%;top:16%;width:80%;height:72%;box-shadow:{shadow}}}
    .paper div{{position:absolute;left:4%;right:4%;border:1px dashed #a7a7a7;text-align:center;line-height:1.5;text-shadow:1px 2px 3px #8884}}
    .side{{position:absolute;left:0;top:125px;bottom:0;width:12%;border-right:1px solid #bdc4c6}}
    .side:after{{content:"";position:absolute;left:8%;top:6%;background:#fff;width:80%;height:98px;border:2px solid #b65137;border-radius:6px}}
    .guide{{position:absolute;top:122px;bottom:0;left:55%;border-left:1px dashed #bfc5c8}}
    </style><header>文件　开始　插入　绘图　设计　切换　动画　幻灯片放映　审阅　视图　帮助
    <br>↶　↷　　＋ 新建幻灯片　 │  思源黑体　  28　│　Ｂ　Ｉ　Ｕ　│　排列　填充　轮廓　　查找　替换</header>
    <aside class="side"></aside><section class="paper" data-id="slide" data-xy=".41,.38"><div style="top:21%;height:29%;font-size:4.6vw;padding-top:26px">单击此处添加标题</div>
    <div style="top:52%;height:30%;font-size:2.4vw;padding-top:35px">单击此处添加副标题</div></section>
    <aside class="guide"></aside><section style="top:52%;left:12%;right:0;border-top:1px dashed #c7cccd"></section>'''

def dialog(r,bg='#fff',host='#a3abaf'):
    return f'''<style>body{{background:{host}}}
    .dialog{{width:520px;height:290px;left:calc(50% - 260px);top:calc(50% - 145px);padding:32px;background:{bg};border:1px solid #d0d1d2;border-radius:{r}px;box-shadow:0 16px 42px #25304748}}</style>
    <section class="dialog" data-id="dialog">{basecontent()}<footer><button>取消</button><button>保存</button></footer></section>'''

def nested(r):
    return f'''<style>body{{background:#d9dfe4}}
    .outer{{left:13%;width:74%;top:16%;height:69%;border-radius:{r}px;box-shadow:0 3px 11px #3051792e;background:white;padding:38px}}
    .inner{{left:4%;width:92%;top:35%;height:52%;background:#dee7ec;border-radius:{r}px;padding:32px}}
    .child{{left:29%;top:30%;height:42%;width:56%;background:white;padding:23px;border-radius:{r}px;border:1px solid #b6c0c8}}
    </style><section class="outer" data-id="outer" data-xy=".23,.13">{basecontent()}
    <section class="inner" data-id="inner" data-xy=".13,.6"><strong>相关文件夹</strong><section class="child" data-id="child">文档索引进度<p>已收录 467,595 个文件</p></section></section></section>'''

def form(name,background,panel,border,radius,text):
    return f'''<style>body{{background:{background};color:{text}}}
    .prefs{{left:23%;top:22%;width:55%;height:55%;background:{panel};border:1px solid {border};border-radius:{radius}px;padding:42px}}
    hr{{border-color:{border}}}</style>
    <section class="prefs" data-id="form" data-xy=".78,.29">{basecontent()}<hr>
    <p>文档类型　　　PDF　 · 　OFD　 ·　 Word　 · 　Excel</p>
    <p>单个文档大小　200 MB</p><hr><p>自动开始索引　　　已启用</p>
    <footer><button>恢复默认</button><button>保存设置</button></footer></section>'''

scenes = {
    'ppt':ppt('#e4eaeb','0 2px 7px #1f364426'),
    'ppt-pale':ppt('#f5f5f5','0 1px 6px #0002'),
    'dialog-flat':dialog(0),
    'dialog-rounded':dialog(10),
    'nested-flat':nested(0),
    'nested-rounded':nested(9),
    'light-form':form('light','#f6f8fa','#ffffff','#d1dade',8,'#1f2933'),
    'dark-form':form('dark','#161b21','#2c3241','#465061',8,'#f8faff'),
    'minimal-form':form('minimal','#f1f4f7','#ffffff','transparent',4,'#1f2933'),
    'negative':'''<style>body{padding:125px;background:white}p{border-bottom:1px solid #9ba7b5;padding:9px}</style><h1>正文与分隔线</h1>'''+
        '<p>使用本机文字识别引擎，无需在线连接。　1,235 个文件 · 85 个子文件夹</p>'*11,
}

def render(w=1600,h=1000,scenes=scenes,folder='fixtures'):
    output=Path(folder)
    output.mkdir(exist_ok=True)
    manifest=[]
    with sync_playwright() as pw:
        browser=pw.chromium.launch(headless=True,executable_path=os.environ['PERCH_TEST_BROWSER'],args=['--disable-dev-shm-usage','--disable-background-networking'])
        for zoom in (1,1.25,1.5,2):
            p=browser.new_page(viewport={'width':w,'height':h},device_scale_factor=zoom,locale="zh-CN")
            for scene,html in scenes.items():
                p.set_content('<!doctype html><meta charset="utf-8"><style>'+css+'</style>'+html)
                p.evaluate('document.fonts.ready')
                gt=p.locator('[data-id]').evaluate_all("""els=>els.map(el=>{const {left:l,top:t,right:r,bottom:b,width:w,height:h}=el.getBoundingClientRect();
                const [u,v]=(el.dataset.xy||'.5,.5').split(',').map(Number);
                return {key:el.dataset.id,rect:[l,t,r,b].map(x=>Math.round(x*devicePixelRatio)),anchor:[l+u*w,t+v*h].map(x=>Math.round(x*devicePixelRatio))}})""")
                path=output/f'{scene}-{int(zoom*100)}.png'
                p.screenshot(path=path)
                manifest.append({'scene':scene,'zoom':int(zoom*100),'path':str(path),'targets':gt})
            p.close()
        browser.close()
    (output/'manifest.json').write_text(json.dumps(manifest,indent=2))
    print("frames", len(manifest), "targets", sum(len(s['targets']) for s in manifest))
if __name__=='__main__': render()

