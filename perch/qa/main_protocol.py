"""Test native message contracts in Chromium using a mock WebView bridge.

Place beside main_ui.py and run python qa/main_protocol.py from the crate
directory. Requires Python 3.10+, playwright and installed Chromium. This
test intentionally does not exercise the native Windows hooks.
"""

from argparse import ArgumentParser
from pathlib import Path

from main_ui import audit, chromium, find_project, wait_for


BRIDGE = r"""
const base = 'D:\\办公资料\\研究项目';
const docs = Array.from({length: 56}, (_,i) => ({
  name:'专家意见汇总表'+(i+1)+'.docx', path:base+'\\专家意见汇总表'+(i+1)+'.docx',
  kind:'word', ext:'docx', sz:28900, id:i+1, mt:1765123456000000000,
  text:'专家意见汇总与会审复核情况一览表。\n请在会议开始前登记签到。',
  source:'正文 · 段落 24', pos:0, count:1
}));
window.saved = {
  hotkey:'DoubleCtrl', battery:true, startup:false, bodyTypes:['word','excel','ppt','pdf','text'], skipBuild:true,
  idle:5, threads:2, excluded:'', follow:true, rememberFolders:true, density:'compact'
};
window.req = [];
window.conflict = false;
window.chrome = window.chrome || {};
window.chrome.webview = {
  addEventListener: (_, cb) => window.receive = cb,
  postMessage: msg => {
    req.push(msg);
    let result = true;
    if (msg.op === 'ready') window.receive({data:{event:'transfer',q:'专家',mode:'file'}});
    if (msg.op === 'status') result = {
      settings:{...saved}, files:56, folders:0, indexed:50, bytes:283001, phase:'就绪',
      model:'Qwen3-Embedding-0.6B', modelPath:base+'\\model.gguf',
      roots:[{path:base, files:56, full:true, semantic:true, indexed:50}]
    };
    if (msg.op === 'settings') window.saved = {...msg.settings};
    if (msg.op === 'issues') result = {items:[],page:1,pages:1,start:0,total:0};
    if (msg.op === 'shortcutInfo') result = {
      hotkey:saved.hotkey, registered:!window.conflict, follow:saved.follow,
      error:window.conflict?'快捷键被占用':''
    };
    if (msg.op === 'search') result = {items:docs, total:82, note:'', ms:3};
    queueMicrotask(()=>window.receive({data:{id:msg.id,result}}));
  }
};
"""


def transfer(page, mode, query='专家'):
    page.evaluate('(data)=>receive({data})', dict(event='transfer', mode=mode, q=query))


def check_actions(page):
    def last(op):
        return page.evaluate('(op)=>req.filter(x=>x.op===op).at(-1)', op)

    assert page.input_value('#query') == '专家'
    assert last('search')['q'] == '专家'
    page.click('button[data-type=word]')
    page.select_option('#root', index=1)
    page.select_option('#days', '7')
    assert last('search')['q'] == '专家 dm:7d'
    assert last('search')['root'] and last('search')['kind'] == 'word'
    transfer(page, 'keyword', '专家意见')
    assert last('search')['q'] == '专家意见' and not last('search')['root'] and not last('search')['kind']
    assert not page.input_value('#days') and page.is_visible('#excerpt mark')
    page.keyboard.press('Control+k')
    assert last('search')['mode'] == 'file'
    page.keyboard.press('Control+f')
    assert last('search')['mode'] == 'keyword'

    transfer(page, 'file')
    page.click('#previewToggle')
    assert not page.is_visible('#preview')
    page.click('#list button[data-idx="2"]')
    assert page.evaluate('previewDirty')
    page.click('#previewToggle')
    assert page.is_visible('#preview') and '3.docx' in page.inner_text('#previewName')
    page.set_viewport_size(dict(width=720, height=460))
    transfer(page, 'file')
    page.click('#list button[data-idx="0"]')
    assert page.is_visible('#preview') and '1.docx' in page.inner_text('#previewName')
    page.click('#backToList')
    assert not page.is_visible('#preview')
    page.set_viewport_size(dict(width=1350, height=860))
    page.click('#launchQuick')
    assert last('quick')
    transfer(page, 'settings')
    assert page.is_visible('#settings') and page.input_value('#hotkeyMode') == 'DoubleCtrl'
    page.click('#recordKey')
    page.keyboard.press('Shift+K')
    assert page.get_attribute('#recordKey', 'aria-pressed') == 'true'
    page.keyboard.press('Escape')
    assert page.get_attribute('#recordKey', 'aria-pressed') == 'false'

    for chord, expected in [
        ('Control+Shift+K', 'Ctrl+Shift+K'),
        ('Alt+Q', 'Alt+Q'),
        ('Control+Alt+Space', 'Ctrl+Alt+Space'),
        ('Control+Alt+Shift+F11', 'Ctrl+Alt+Shift+F11'),
    ]:
        page.click('#recordKey')
        page.keyboard.press(chord)
        assert page.evaluate('chosenKey()') == expected

    page.select_option('#density', 'standard')
    assert page.evaluate('document.documentElement.dataset.density') == 'standard'
    page.uncheck('#follow')
    page.uncheck('#rememberFolders')
    page.click('#save')
    assert last('settings')['settings']['hotkey'] == 'Ctrl+Alt+Shift+F11'
    assert not page.evaluate('saved.follow || saved.rememberFolders')
    page.click('#clearRecent')
    page.click('#no')
    page.wait_for_selector('dialog', state='hidden')
    assert not last('clearRecentFolders')
    page.click('#clearRecent')
    page.click('#yes')
    wait_for(page, "req.some(x => x.op === 'clearRecentFolders')")
    page.select_option('#hotkeyMode', 'DoubleCtrl')
    page.evaluate('window.conflict=true')
    page.click('#save')
    assert page.is_visible('#keyFeedback') and page.is_visible('#shortcutWarn')
    page.select_option('#hotkeyMode', 'Off')
    page.evaluate('window.conflict=false')
    page.click('#save')
    assert not page.is_visible('#keys') and not page.is_visible('#shortcutWarn')
    page.click('#recordKey')
    page.keyboard.press('Control+Alt+Shift+Space')
    page.click('#save')
    assert page.evaluate('saved.hotkey') == 'Ctrl+Alt+Shift+Space'


def check_layout(page):
    sizes = [
        (1920,1080), (1472,771), (1472,696), (1440,850), (1280,721), (1260,750),
        (1200,696), (1100,696), (1025,591), (951,660), (951,696), (951,771),
        (871,595), (831,617), (800,495), (721,532), (720,465), (679,441),
        (610,501), (490,570), (390,700), (363,630)
    ]
    for density in ('standard', 'compact'):
        page.select_option('#density', density)
        for width, height in sizes:
            page.set_viewport_size(dict(width=width, height=height))
            for mode in ('file', 'keyword', 'settings'):
                transfer(page, mode)
                audit(page)
                assert page.evaluate("""() => ['aside','#search'].every(selector=>{
                    const el=document.querySelector(selector);
                    return !el.offsetWidth || el.scrollHeight<=el.clientHeight+1;
                })"""), (density, width, height, mode)
        print(f'PASS {density}, {len(sizes)} viewports, 3 modes')


def main():
    parser = ArgumentParser(description='Check Perch main UI protocol')
    parser.add_argument('--project', type=Path, default=find_project())
    index = parser.parse_args().project.resolve() / 'ui/index.html'
    errors = []
    with chromium() as browser:
        page = browser.new_page(viewport=dict(width=1350, height=860))
        page.set_default_timeout(4500)
        page.on('pageerror', lambda exc: errors.append(str(exc)))
        page.add_init_script(BRIDGE)
        page.goto(index.as_uri())
        check_actions(page)
        check_layout(page)
        assert not errors, errors
        print('PASS native protocol simulation')


if __name__ == '__main__':
    main()
