"""Exercise deferred icon rendering with the regular WebView mock, not Shell."""
from main_protocol import BRIDGE
from main_ui import chromium, find_project

ui = find_project().resolve() / 'ui'
errors = []
mock = r"""
const basic = chrome.webview.postMessage;
const png = document.createElement('canvas');png.width=png.height=48;
const iconPng = png.toDataURL();
const apps = [
 {name:'计算器',path:'C:\\Windows\\System32\\calc.exe',id:-1,kind:'app',ext:'exe',
  launchId:'a'+'9'.repeat(32),iconKey:'calculator',category:'Windows 工具',canReveal:true},
 {name:'本机应用.exe',path:'D:\\test\\demo.exe',id:83,kind:'file',ext:'exe',canRunExe:true},
 {name:'应用文件.txt',path:'D:\\test\\a.txt',id:73,kind:'file',ext:'txt'},
 {name:'设置',path:'ms-settings:',id:-2,kind:'setting',ext:'setting',launchId:'a'+'8'.repeat(32)}
];
window.attempts=0;
chrome.webview.postMessage=msg=>{
 if(msg.op!=='appIcons'&&msg.op!=='search')return basic(msg);
 req.push(msg);
 let result={items:apps,total:apps.length,note:'',ms:2};
 if(msg.op==='appIcons'){
  attempts++;
  result=msg.items.map(o=>o.entry?iconPng:o.launchId.startsWith('a8')?'https://invalid.test/bad.png':attempts<2?null:iconPng);
 }
 queueMicrotask(()=>receive({data:{id:msg.id,result}}));
};
"""


def code(name):
    return (ui / name).read_text(encoding='utf8').split('const nativeIcons=')[1].split('const bridge=')[0]


assert code('index.html') == code('quick.html')
with chromium() as b:
    for main in (True, False):
        view = 'index.html' if main else 'quick.html'
        page = b.new_page(viewport=dict(width=1250 if main else 670,height=740), reduced_motion='reduce')
        page.set_default_timeout(3200)
        page.on('pageerror', lambda e: errors.append(e.stack))
        page.on('request', lambda r: errors.append(r.url) if r.url.startswith('http') else None)
        page.add_init_script((BRIDGE if main else BRIDGE.replace("if (msg.op === 'ready')", "if(false)")) + mock)
        page.goto((ui/view).as_uri())
        if not main:
            page.evaluate("receive({data:{event:'show',mode:'quick',folders:[],expanded:false,current:'',hotkey:'DoubleCtrl'}})")
            page.fill('#query','计算器')
        row = '.hit' if main else '.item'
        glyph = 'svg.file' if main else 'svg.glyph'
        for i in (0, 1):
            page.wait_for_selector(f'{row}[data-idx="{i}"] {glyph} image')
        for i in (2, 3):
            assert page.locator(f'{row}[data-idx="{i}"] {glyph} image').count() == 0
        if main:
            page.wait_for_selector('#previewIcon svg.file image')
        requests = page.evaluate("req.filter(x=>x.op==='appIcons').map(x=>x.items)")
        assert requests and all(1 <= len(batch) <= 12 for batch in requests)
        for batch in requests:
            for elm in batch:
                assert set(elm) == {'launchId'} or elm == {'entry':83,'expectedPath':r'D:\test\demo.exe'}
        page.close()
        print('PASS', view, 'native glyph replacement, pending retry, EXE validation, fallback and URL rejection')
assert not errors,errors
