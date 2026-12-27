"""Validate both search surfaces and settings. Window calls are mocked."""
from main_protocol import BRIDGE, transfer
from main_ui import chromium, find_project

mock = r"""
const basic=chrome.webview.postMessage;
chrome.webview.postMessage=msg=>{
 if(msg.op!=='search')return basic(msg);
 req.push(msg);
 const create=msg.q==='新建便签';
 const key=create?'noteNew':'notes';
 const item={kind:'app',ext:'tool',toolId:key,id:create?-5000000000000007:-5000000000000006,
   iconKey:key,name:create?'新建便签':'桌面便签',category:'Perch 工具',source:'Perch 工具',canReveal:false,
   sz:0,mt:0,path:'打开便签并在本机保存'};
 const result={items:[item],total:1,ms:2,note:''};
 queueMicrotask(()=>receive({data:{id:msg.id,result}}));
};
"""
errors=[]
ui=find_project().resolve()/'ui'
with chromium() as browser:
    for main in [True,False]:
        page=browser.new_page(viewport={'width':1280 if main else 680,'height':728},locale='zh-CN')
        page.set_default_timeout(3000)
        page.on('pageerror',lambda e:errors.append(e.stack))
        page.on('request',lambda r:errors.append(r.url) if r.url.startswith('http') else None)
        bridge=BRIDGE.replace("q:'专家'","q:'便签'") if main else BRIDGE.replace("if (msg.op === 'ready')","if(false)")
        page.add_init_script(bridge+mock)
        page.goto((ui/('index.html' if main else 'quick.html')).as_uri())
        if not main:
            page.evaluate("receive({data:{event:'show',mode:'quick',folders:[],expanded:false,current:'',hotkey:'DoubleCtrl'}})")
        for create in (False,True):
            name='新建便签' if create else '桌面便签'
            action='noteNew' if create else 'notes'
            if create or not main:
                page.fill('#query',name if create else '便签')
            row=page.locator('.hit' if main else '.item').filter(has_text=name).first
            row.wait_for()
            assert not page.evaluate("req.some(m=>m.op==='tool'&&m.action==='"+action+"')")
            if main:
                page.locator('#open').filter(has_text='新建便签' if create else '打开便签').click()
            else:
                assert page.locator('#enter').inner_text().find('便签')>=0
                page.keyboard.press('Enter')
            page.wait_for_function("req.some(m=>m.op==='tool'&&m.action==='"+action+"')")
            assert not page.evaluate("req.some(m=>['status','shutdown','capture'].includes(m.action)||m.op==='open')")
        if main:
            transfer(page,'settings')
            page.locator('#notesLaunch').click()
            assert page.evaluate("req.filter(m=>m.action==='notes').length===2")
            assert page.is_checked('#toolNotes')
            page.locator('#toolNotes').evaluate('el=>el.click()')
            assert page.is_disabled('#notesLaunch')
        page.close()
        print('PASS', 'main' if main else 'quick', 'notes and new note actions')
assert not errors,errors
