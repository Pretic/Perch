"""Capture primary WebView states with synthetic data and validate interactions.

Run python perch/qa/palette_views.py OUTPUT_DIRECTORY. Requires Playwright and
Chromium, with PERCH_TEST_BROWSER optionally pointing to an installed browser.
This is a UI regression test. It never contacts the OS shell or a user index.
"""
from argparse import ArgumentParser
from pathlib import Path

from main_ui import chromium, find_project, audit, wait_for
from main_protocol import transfer


SAMPLE = r"""
window.sample = {
  folders: [
    {path:'D:\\办公资料\\研究项目',files:1286,folders:72,full:true,semantic:true,indexed:1165},
    {path:'D:\\办公资料\\技术规范',files:624,folders:28,full:true,indexed:598},
    {path:'D:\\办公资料\\会议纪要',files:342,folders:16,full:true,semantic:true,deep:true,indexed:319},
    {path:'E:\\资料归档\\往年项目',files:2568,folders:103,full:false,indexed:0}
  ],
  settings: {hotkey:'DoubleCtrl',resumeMinutes:10,glass:true,density:'compact',
    skipBuild:true,follow:true,autoFollow:true,rememberFolders:true,
    startup:false,battery:true,threads:2,idle:5,excluded:'临时资料，导出副本',
    bodyTypes:['word','excel','pdf','ppt','text']},
  issues:[{path:'D:\\办公资料\\技术规范\\合同附件.pdf',error:'PDF 需要密码'}],
  empty:true, paused:false, offline:false, conflict:false
};
const demoDocs = [
  ['技术评审会议纪要.md','both','文件名和正文命中','第 1–12 行',
   '# 技术评审会议纪要\n\n本次技术评审对照项目任务书，逐项核验交付成果和支撑材料。\n\n## 一、会议安排\n\n| 议题 | 责任组 | 进度 |\n|---|---|---|\n| 资料核对 | 综合组 | 已完成 |\n| 指标复核 | 技术组 | 进行中 |\n| 意见反馈 | 项目组 | 待确认 |\n\n> 提交前请确认所有附件均为最终版本。'],
  ['阶段验收工作方案.docx','body','正文命中','正文 · 第 7 段','阶段验收前组织技术评审，核对资料、检查成果并汇总专家意见。'],
  ['技术评审签到表.xlsx','name','文件名命中','签到表 · 第 1–2 行','序号\t姓名\t单位\t备注\n1\t参会代表\t技术组\t已签到'],
  ['项目成果复核要点.pdf','semantic','语义相关 · 文件摘要','第 1 页','对照任务书复核项目交付成果，研究各项技术指标的达成情况。'],
  ['项目验收与专家论证.pptx','semantic','语义相关 · 文件摘要','幻灯片 1','项目验收与专家论证\n会议议程、专家意见与材料归档安排。']
].map(([name,matchType,source,loc,text], i)=>({
  name,matchType,source,loc,text,id:i+1,path:sample.folders[0].path+'\\'+name,
  ext:name.split('.').pop(),count:1,pos:0
}));
window.chrome=window.chrome||{};
window.chrome.webview={
  addEventListener: (_,cb)=>window.receive=cb,
  postMessage: msg=>{
    const s=sample;
    let result=true;
    if(msg.op==='pause')s.paused=msg.enabled;
    if(msg.op==='settings')s.settings=msg.settings;
    if(msg.op==='issues'){
      const total=s.issues.length,pages=Math.max(1,Math.ceil(total/10)),page=Math.min(msg.page||1,pages),start=(page-1)*10;
      result={items:s.issues.slice(start,start+10),total,start,page,pages};
    }
    if(msg.op==='shortcutInfo')result={hotkey:s.settings.hotkey,registered:!s.conflict,
      follow:true,autoFollow:true,error:s.conflict?'快捷键已被占用，请选择其他组合键。':''};
    if(msg.op==='status'){
      result={settings:{...s.settings},roots:[],phase:'就绪',files:0,folders:0,issues:0,
        chunks:0,vectors:0,indexed:0,bytes:94208};
      if(!s.empty)Object.assign(result,{
        roots:s.folders.map((f,i)=>({...f,offline:s.offline&&i===3})),
        files:4820,folders:219,issues:s.issues.length,bytes:41287680,indexed:2082,chunks:63716,
        paused:s.paused,phase:s.paused?'索引已暂停':'建立语义索引',
        current:s.paused?'':s.folders[0].path+'\\技术评审会议纪要.md',
        done:1420,total:2130,vectors:1420,target:2130,speed:71,eta:10,
        model:'Qwen3-Embedding-0.6B',loaded:!s.paused,
        modelPath:'D:\\本地模型\\Qwen3-Embedding-0.6B-Q8_0.gguf'
      });
    }
    if(msg.op==='search'){
      const hit=msg.q==='技术评审', semantic=msg.mode==='hybrid'&&!msg.literalOnly;
      result={items:hit?demoDocs.slice(0,semantic?5:3):[],ms:12,
        note:hit&&semantic?'原词命中 3 项，另有 2 项仅语义相关。':''};
    }
    queueMicrotask(()=>window.receive({data:{id:msg.id,result}}));
  }
};
"""


def capture(page, folder):
    captured = []

    def shot(name):
        audit(page)
        page.mouse.move(1, 1)
        page.evaluate("document.fonts.ready")
        page.screenshot(path=folder / (name + ".png"), animations="disabled", caret="hide")
        captured.append(name)

    def nav(key):
        page.click(f'nav button[data-page="{key}"]')
        assert page.is_visible('#' + key)

    def dialog(title):
        page.wait_for_selector('#confirm[open]')
        assert title in page.inner_text('#confirmTitle')
        shot('dialog-' + ('remove' if '移除' in title else 'compact'))
        page.click('#no')
        assert not page.is_visible('#confirm')

    wait_for(page, '!!state && !state.roots.length')
    assert '选择' in page.inner_text('#empty h2')
    shot('welcome')
    nav('folders')
    shot('folders-empty')
    page.evaluate("async()=>{sample.empty=false;await refresh()}")
    assert page.locator('#rootList .root').count() == 4
    assert page.locator('.semMode').evaluate_all("els=>els.map(e=>e.value)") == ['quick','none','deep','file']
    shot('folders')
    page.locator('#rootList [data-op=remove]').first.click()
    dialog('移除')
    page.evaluate("async()=>{sample.offline=true;await refresh()}")
    assert '离线' in page.inner_text('#rootList .root:last-child')
    shot('folders-offline')
    page.evaluate("async()=>{sample.offline=false;await refresh()}")
    nav('status')
    page.click('#toggleIssues')
    page.wait_for_selector('#issues .issue')
    assert page.is_visible('#speed') and page.is_visible('#vecProgress')
    shot('indexing')
    page.click('#compact')
    page.wait_for_selector('#toast.alert')
    shot('alert')
    page.click('#toast')
    page.click('#pause')
    wait_for(page, 'state.paused && !document.querySelector("#pause").disabled')
    assert not page.is_visible('#speed')
    shot('paused')
    page.click('#compact')
    dialog('整理')
    page.click('#pause')
    wait_for(page, '!state.paused')
    nav('settings')
    page.evaluate("document.querySelector('#settings').scrollTop=0")
    shot('settings')
    page.click('#recordKey')
    page.wait_for_selector('#recordKey[aria-pressed=true]')
    shot('record')
    page.keyboard.press('Escape')
    page.select_option('#hotkeyMode','DoubleCtrl')
    page.evaluate("async()=>{sample.conflict=true;await readShortcut()}")
    assert page.is_visible('#keyFeedback') and page.is_visible('#shortcutWarn')
    shot('shortcut-warning')
    page.evaluate("async()=>{sample.conflict=false;await readShortcut()}")
    page.evaluate("document.querySelector('#modelName').scrollIntoView({block:'center'})")
    shot('settings-model')
    page.evaluate("document.querySelector('#settings').scrollTop=100000")
    page.locator('#bodyScope label').filter(has_text='演示文稿').click()
    assert page.locator('#bodyScope input:checked').count() == 4 and page.is_enabled('#save')
    shot('scope')
    page.click('#save')
    page.wait_for_selector('#toast:not(.alert)')
    shot('saved')
    page.click('#toast')
    transfer(page, 'keyword', '技术评审')
    page.click('[data-mode=hybrid]')
    wait_for(page, "items.length===5&&!busy")
    assert page.locator('.reason.related').count() == 2
    assert page.locator('#excerpt table').count() == 1
    shot('mixed')
    page.click('#literalOnly')
    wait_for(page, "items.length===3&&!busy")
    assert not page.locator('.reason.related').count()
    shot('literal')
    transfer(page, 'keyword', '无匹配的材料')
    wait_for(page, "!busy && !items.length")
    assert '未找到' in page.inner_text('#empty h2')
    shot('no-match')
    return captured


def main():
    ap = ArgumentParser(description=__doc__)
    ap.add_argument('out',type=Path)
    args=ap.parse_args()
    args.out.mkdir(exist_ok=True,parents=True)
    errors=[]
    with chromium() as browser:
        page=browser.new_page(viewport=dict(width=1280,height=800),locale="zh-CN")
        page.set_default_timeout(4000)
        page.on('pageerror',lambda exc:errors.append(str(exc)))
        page.add_init_script(SAMPLE)
        page.goto((find_project().resolve() / 'ui/index.html').as_uri())
        captured=capture(page,args.out)
        assert not errors, errors
        print('PASS synthetic UI states',len(captured),', '.join(captured))


if __name__ == '__main__':
    main()
