"""Background retrieval panel tests with a simulated native host, no user data or picker."""
from alignment27 import BRIDGE
from main_ui import chromium,find_project,wait_for
import os

STUB=BRIDGE.replace("const s=sample;", """const s=sample;
    if(msg.op.startsWith('localCheck')){
      window.calls43.push(msg);
      let result=true;
      if(msg.op==='localCheckStatus')result=structuredClone(window.job43);
      if(msg.op==='localCheckRun'){
        if(window.cancel43)result={cancelled:true};
        else{
          result={started:true};
          window.job43={running:true,docs:2049,queries:2045,batches:21,folders:105,found:5120};
        }
      }
      if(msg.op==='localCheckPause')window.job43.paused=msg.paused;
      if(msg.op==='localCheckStop')window.job43.finishing=true;
      queueMicrotask(()=>receive({data:{id:msg.id,result}}));return;
    }
""")+"""
window.cancel43=false;window.job43={running:false};window.calls43=[];
window.done43=(file='qa.json')=>window.job43={running:false,latest:{file,partial:true,report:{probe:{located:1799},metrics:{
  docs:2049,queries:2049,batches:22,top1:1251,top5:1800,anyTop5:1820,p95Us:2702,
  ambiguous:56}}}};
"""

def check(browser,w,h,scale):
    p=browser.new_page(viewport=dict(width=w,height=h),device_scale_factor=scale,locale='zh-CN',reduced_motion='reduce')
    p.set_default_timeout(4800)
    errors=[]
    p.on("pageerror", lambda error:errors.append(str(error)))
    p.add_init_script(STUB)
    p.goto((find_project().resolve()/'ui/index.html').as_uri())
    wait_for(p,'!!state && !!state.roots.length')
    p.evaluate('clearTimeout(pollTimer)')
    def launch():
        p.evaluate("receive({data:{event:'localCheck'}})")
    def status(sub):
        wait_for(p,"$('checkStatus').textContent.includes('"+sub+"')")
    def fit():
        assert p.evaluate("$('checkWindow').scrollWidth <= $('checkWindow').clientWidth+2")
    def screen(stage):
        if os.environ.get('PERCH_SCREEN'):
            p.screenshot(path=os.environ['PERCH_SCREEN']+str(w)+'-'+stage+'.png')
    p.evaluate("renderLoad({adaptive:true,cpu:31,batch:32,embedding:3,delayMs:10})")
    if p.is_checked('#adaptiveThreads'):
        assert '语义 3 线程 · 索引每批 32 份 · 间隔 10 毫秒' in p.text_content('#planHint')
    launch()
    wait_for(p,"checkBusy&&!checkPending")
    assert not p.is_visible('#checkWindow')
    assert p.evaluate("calls43.filter(e=>e.op==='localCheckRun').length===1")
    assert p.evaluate("calls43.find(e=>e.op==='localCheckRun').fromScript===true")
    launch()
    p.wait_for_selector('#checkPause')
    wait_for(p,"$('checkDocs').textContent==='2049'")
    assert p.inner_text('#checkBatches')=='21'
    assert p.is_hidden('#checkSetup') and p.is_hidden('#checkRun')
    fit()
    screen('running')
    p.click('#checkPause')
    status('已暂停')
    p.click('#checkHide')
    p.evaluate("changePage('settings');setTab('enhance')")
    wait_for(p,"$('localCheckOpen').textContent.includes('已暂停')")
    p.click('#localCheckOpen')
    assert p.inner_text('#checkPause')=='继续'
    p.click('#checkPause')
    status('后台测试中')
    p.evaluate("const j=job43;done43();j.latest=job43.latest;window.job43=j;job43.waiting=true")
    status('自动继续')
    assert p.is_visible('#checkFolder') and p.is_visible('#checkCopy')
    fit()
    screen('partial')
    p.click('#checkCancel')
    status('正在结束')
    assert p.is_hidden('#checkPause')
    p.evaluate('done43()')
    status('前五命中 1800')
    status('定位核验 1799 / 1800')
    fit()
    screen('report')
    p.click('#checkFolder')
    assert p.evaluate("calls43.filter(e=>e.op==='localCheckRun').length===1")
    assert p.locator('#probeModel').count()==0
    p.evaluate('cancel43=true')
    p.click('#checkRun')
    status('已取消')
    assert p.is_enabled('#checkRun')
    p.evaluate('cancel43=false')
    p.click('#checkRun')
    wait_for(p,"checkBusy&&!checkPending")
    assert p.is_hidden('#checkWindow')
    p.click('#localCheckOpen')
    wait_for(p,"$('checkDetails').textContent.includes('5120')")
    p.evaluate("job43={running:false,error:'未找到有效文档'}")
    status('未找到有效文档')
    fit()
    assert p.is_visible('#checkRun')
    p.click('#checkClose')
    p.evaluate('done43(null)')
    launch()
    status('未能写入')
    status('定位核验 1799 / 1800')
    fit()
    assert p.is_hidden('#checkFolder') and p.is_visible('#checkCopy')
    assert p.evaluate("calls43.filter(e=>e.op==='localCheckRun').map(e=>e.fromScript)")==[True,False,False]
    assert p.evaluate("calls43.every(e=>!('path' in e || 'folder' in e || 'model' in e))")
    assert not errors,errors
    print('PASS',w,h,scale,'script launch, background, progress, pause, resume, busy, finish, report, retry, no model, no path')
    p.close()

if __name__=='__main__':
    with chromium() as b:
        for viewport in [(1280,780,1),(900,600,1.25),(556,500,1.5),(375,500,2)]:
            check(b,*viewport)
