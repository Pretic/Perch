"""Confirm root scoping and cancel behaviour without granting the browser disk access."""
from local43 import STUB
from main_ui import chromium, find_project, wait_for

with chromium() as browser:
    for width,height,dpr in ((350,445,2),(780,520,1.25),(1366,800,1)):
        p=browser.new_page(viewport={"width":width,"height":height},device_scale_factor=dpr,
                           locale="zh-CN",reduced_motion="reduce")
        p.set_default_timeout(4500)
        errors=[]
        p.on("pageerror",lambda error: errors.append(str(error)))
        p.add_init_script(STUB)
        p.goto((find_project().resolve()/'ui/index.html').as_uri())
        wait_for(p,'!!state && !!state.roots.length')
        intended=p.evaluate(r"""()=>{
            clearTimeout(pollTimer);changePage('folders');
            const r=state.roots[0];
            const a={...r,full:true,offline:false,path:'D:\\项目\\年度报告'};
            const b={...a,full:false,path:'D:\\项目\\仅名称'};
            const d={...a,offline:true,path:'E:\\离线'};
            syncRoots([a,b,d]);
            window.requests=[];
            const post=chrome.webview.postMessage;
            chrome.webview.postMessage=function(m){
                if(m.op==='recheckOffice'){
                    requests.push(m.path);
                    queueMicrotask(()=>receive({data:{id:m.id,result:{queued:9}}}));
                } else post.call(this,m);
            };
            return a.path;
        }""")
        btn=p.locator('#rootList [data-op=recheckOffice]:visible')
        assert btn.count()==1
        btn.click()
        assert p.locator('#yes').inner_text()=='后台复查'
        p.locator('#no').click()
        assert p.evaluate('requests')==[]
        btn.click()
        p.locator('#yes').click()
        wait_for(p,'requests.length === 1')
        assert p.evaluate('requests')==[intended] and not errors,errors
        print("PASS scoped office button, scope, offline, cancel",width,dpr)
        p.close()
