"""Measure main-window layout with synthetic WebView data and Chromium.

Run python perch/qa/alignment27.py. Set PERCH_TEST_BROWSER for local Chromium.
No shell actions or user folders are involved.
"""
from main_ui import chromium, find_project, wait_for
from palette_views import SAMPLE

BRIDGE = SAMPLE.replace('let result=true;', r"""
    let result=true;
    if(msg.op==='installation')result={installed:true,relocated:true,dataDir:'D:\\资料\\Perch'};
    if(msg.op==='drives')result=['C:\\','D:\\','E:\\'];
    if(msg.op==='appearance')result={theme:msg.theme};
    if(msg.op==='checkHotkeys')result={ok:true};
    if(msg.op==='scan')window.scanCount++;
    if(msg.op==='infoSpace')result={groups:[500,120,140,15,1,10],free:240,total:1026,wal:80};
""") + r"""
window.scanCount=0;
sample.empty=false;
sample.settings.ocr=true;
sample.folders[0].path+='\\'+'很长的目录名称'.repeat(12);
"""

# Each property is measured in CSS pixels. Fractional DPR can move an edge by a
# subpixel, but one whole CSS pixel of misalignment should fail.
CHECK = r"""() => {
 const errors=[];
 const rect=e=>e.getBoundingClientRect(), visible=e=>!!rect(e).width;
 const label=e=>e.id||e.dataset.field||e.innerText.slice(0,14)||e.className;
 function same(nodes,key,target){
  nodes=nodes.filter(visible);
  if(!nodes.length){errors.push(['no visible elements',key]);return}
  const ref=target??rect(nodes[0])[key];
  for(const node of nodes)if(Math.abs(rect(node)[key]-ref)>=1)
   errors.push([label(node),key,rect(node)[key],ref])
 }
 const host=$(page);
 for(const el of all('body,main,aside,.page,.section,.setting,.panel,.tools,.row,.keyCell,.root,button,h1,h2,.muted-box,.perch-title,.webFields,.webRoute,#prefTabs,#prefs,#workspace,.filters,.qfield,dialog[open]')){
  if(el.clientWidth&&el.scrollWidth>el.clientWidth+2)
   errors.push(['overflow',label(el),el.scrollWidth,el.clientWidth])
 }
 if(page==='search'){
  const fields=all('.filters .picker').filter(visible);
  if(fields.length>1)same(fields,'top');
  return errors;
 }
 const title=rect(host.querySelector('h1'));
 const headings=all('.content :is(.section,.perch-heading) h2').filter(visible);
 same(headings,'left',title.left);
 for(const h of headings)if(!h.querySelector(':scope > i[data-icon] svg > *'))errors.push(['icon',label(h)]);
 if(page==='settings'){
  const fields=all('#prefs .setting>select,#prefs .keyCell,#prefs .unitField').filter(visible);
  const switches=all('#prefs input[role=switch]').filter(visible);
  if(switches.length+fields.length)same([...switches,...fields],'right');
  if(fields.length)for(const key of ['width','height','left'])same(fields,key);
  if(switches.length)for(const key of ['width','height','left'])same(switches,key);
  const tools=all('#miniTools .setting .tools button').filter(visible);
  if(visible($('miniTools'))){
   const expected=['notesLaunch','ocrLaunch','formatLaunch','captureLaunch'];
   const toggles=all('#miniTools input[role=switch]').filter(visible);
   if(tools.length!==expected.length||!expected.every(id=>tools.includes($(id)))||toggles.length!==8)
    errors.push(['missing tool controls',tools.map(label),toggles.map(label)]);
   same(tools,'right');same(tools,'width');
  }
  if(visible($('save'))!==(settingsTouched||savingPrefs)||rect($('save')).bottom>innerHeight+1)errors.push('save bar outside viewport');
 }else{
  const actions=all('.section>.row:first-child>button:last-child,.section>.row:first-child>.tools>button:last-child').filter(visible);
  const right=rect(host.querySelector('header .tools')).right;
  for(const key of ['width','height'])same(actions,key);
  same(actions,'right',right);
  same([...host.querySelectorAll('header .tools>.btn')],'width');
  if(page==='folders'){
   same(all('.semMode'),'right');same(all('.semMode'),'width');
   same(all('#rootList [data-op=remove]'),'right');
  }
  if(page==='status'){
   const buttons=[$('storageMove'),$('inspectSpace'),$('compact')];
   same(buttons,'right',right);same(buttons,'width');
  }
 }
 return errors;
}"""

FEEDBACK = r"""() => {
 const r=id=>$(id).getBoundingClientRect();
 const main=document.querySelector('main').getBoundingClientRect();
 const t=r('toast');
 return [t.width>0,Math.abs(t.left+t.right-main.left-main.right)<2,
  t.left>=main.left&&t.right<=main.right,t.bottom<($('saveBar').hidden?innerHeight:r('save').top),
  $('saveHint').textContent!==$('toast').textContent];
}"""

DIALOGS = r"""() => {
 const errors=[];
 for(const dlg of all('dialog')){
  dlg.showModal();
  for(const a of dlg.getAnimations())a.finish();
  const r=dlg.getBoundingClientRect();
  if(!r.width||!r.height||Math.abs(r.left+r.right-innerWidth)>=2||
     Math.abs(r.top+r.bottom-innerHeight)>=2||r.top<0||r.left<0||
     dlg.scrollWidth>dlg.clientWidth+2)errors.push([dlg.id,r.toJSON()]);
  dlg.close()
 }
 return errors
}"""


def run(browser, width, height, scale, density, theme):
    errors = []
    page = browser.new_page(viewport={'width': width, 'height': height},
                            device_scale_factor=scale, locale='zh-CN',
                            reduced_motion='no-preference')
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.add_init_script(BRIDGE + f"sample.settings.density='{density}'")
    page.goto((find_project().resolve() / 'ui/index.html').as_uri())
    ev = page.evaluate
    wait_for(page, "!!state && !!state.roots.length")
    ev("theme=>{applyCycle(theme);clearTimeout(pollTimer)}", theme)

    def check(view):
        problems = ev(CHECK)
        assert not problems, (width, scale, density, view, problems)

    for mode in ('file', 'keyword', 'hybrid', 'semantic'):
        ev("async m=>{setMode(m);$('query').value='技术评审';await search()}", mode)
        check(mode)
    for view in ('folders', 'status'):
        ev("name=>changePage(name)", view)
        if view == 'folders':
            ev("$('driveToggle').click()")
            wait_for(page, "$('driveBtns').childElementCount===3")
        else:
            ev("$('inspectSpace').click()")
            wait_for(page, "!$('spacePanel').hidden")
        check(view)
        scan = page.locator(f'#{view} [data-op=scan]')
        assert scan.inner_text() == '更新索引'
        scan.evaluate('button=>button.click()')
        wait_for(page, 'window.scanCount===' + ('1' if view == 'folders' else '2'))

    ev("changePage('settings')")
    tabs = ev("all('[data-pref]').map(e=>e.dataset.pref)")
    assert len(tabs) == 8
    for tab in tabs:
        ev("name=>setTab(name)", tab)
        check(tab)
    ev("setTab('tools');$('calc').click();$('save').click()")
    wait_for(page, "!$('toast').hidden&&$('toast').textContent==='设置已保存'")
    for _ in range(2):
        checks = ev(FEEDBACK)
        assert all(checks), (width, checks)
        page.wait_for_timeout(100)
    ev("toast('长路径及错误提示'.repeat(48),true)")
    assert all(ev(FEEDBACK)), width
    ev("show('toast',false)")
    dialogs = ev(DIALOGS)
    assert not dialogs, (width, dialogs)
    assert not errors, errors
    page.close()
    print(f'PASS {width}x{height} @{scale:g} {density} {theme}', flush=True)


if __name__ == '__main__':
    with chromium() as browser:
        for size in [(350, 445, 2, 'standard', 'night'),
                     (486, 464, 1.75, 'compact', 'cloud'),
                     (600, 480, 1.5, 'standard', 'auto'),
                     (760, 520, 1.25, 'compact', 'neon'),
                     (831, 480, 1.25, 'standard', 'mint'),
                     (951, 610, 1.5, 'standard', 'night'),
                     (1200, 800, 1, 'standard', 'mint'),
                     (1680, 960, 2, 'compact', 'auto')]:
            run(browser, *size)
