"""Usage: mkdir -p out && PERCH_TEST_UI_DIR=out cargo test --release web_policy
Then python -B qa/policy17.py out with the same Chromium setup as main_ui.py.
Only local test documents, no real native bridge or network required.
"""
from main_protocol import BRIDGE
from main_ui import chromium,wait_for
from pathlib import Path
import sys

root = Path(__file__).resolve().parents[1]
sealed = Path(sys.argv[1])
mark = (root/'brand.svg').read_text()
tiny = """window.chrome=window.chrome||{};window.req=[];
chrome.webview={postMessage:m=>req.push(m.op),addEventListener:()=>{}}"""
with chromium() as b:
    for name in ('index','quick','convert','setup'):
        page=b.new_page(locale='zh-CN')
        page.set_default_timeout(4000)
        errors=[]
        page.on('pageerror',lambda e: errors.append(str(e)))
        page.on('request',lambda r: errors.append(r.url))
        bridge=BRIDGE if name=='index' else (BRIDGE.replace("if (msg.op === 'ready')",'if(false)') if name=='quick' else tiny)
        page.add_init_script(bridge)
        page.add_init_script("window.failures=[];document.addEventListener('securitypolicyviolation',e=>failures.push(e.violatedDirective))")
        page.goto('about:blank')
        doc=(sealed/(name+'.html')).read_text().replace('<!--ART-->',mark)
        assert "script-src 'nonce-" in doc and "script-src 'unsafe-inline'" not in doc
        page.set_content(doc)
        if name=='index':
            wait_for(page,'!!state&&items.length>0')
        elif name=='quick':
            page.evaluate("receive({data:{event:'show',mode:'quick',hotkey:'DoubleCtrl',sites:webDefaults}})")
            wait_for(page,'active&&!pending&&rows.length>0')
        else:
            wait_for(page,"req.includes('ready')")
        assert page.evaluate("document.scripts.length===1 && document.scripts[0].nonce.length===32")
        assert not errors and not page.evaluate("failures"), (name,errors,page.evaluate("failures"))
        page.close()
        print('PASS',name,'embedded page, script permission and offline startup')
