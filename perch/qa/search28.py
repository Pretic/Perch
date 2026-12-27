"""Main window live search. Run with python qa/search28.py and Chromium."""
from main_protocol import BRIDGE
from main_ui import chromium, find_project, wait_for

LIVE = BRIDGE + """
const fallback = chrome.webview.postMessage;
window.later = [];
chrome.webview.postMessage = msg=>{
  if(msg.op !== 'search') return fallback(msg);
  req.push(msg);
  const row = {...docs[0], name:msg.q+'.docx', text:msg.q};
  const result = {items:[row], total:1, ms:1};
  const deliver = ()=>receive({data:{id:msg.id,result}});
  if(msg.q==='old'){
    Object.assign(result,{scan:88,finished:false});
    later.push(deliver);
  }else queueMicrotask(deliver);
};
"""


def exercise(page):
    page.add_init_script(LIVE)
    page.goto((find_project().resolve()/'ui/index.html').as_uri())
    wait_for(page, '!!state && !!chosen')

    def start(mode):
        page.fill('#query', '')
        page.click(f'[data-mode="{mode}"]')
        page.evaluate('req.length=0')

    def searches():
        assert not page.evaluate("req.some(x=>['open','web','fileAction'].includes(x.op))")
        return page.evaluate("req.filter(x=>x.op==='search')")

    def results(query):
        wait_for(page, f"!busy && term==='{query}' && chosen?.name==='{query}.docx'")

    for mode in ('keyword', 'hybrid', 'semantic'):
        start(mode)
        page.fill('#query', '白')
        results('白')
        calls = searches()
        assert len(calls)==1 and calls[0]['mode']==mode, calls
        assert bool(calls[0].get('typing')) == (mode=='keyword'), calls

    start('semantic')
    page.evaluate("""()=>{
      const x=$('query');
      x.dispatchEvent(new CompositionEvent('compositionstart'));
      x.value='bai';
      x.dispatchEvent(new InputEvent('input',{isComposing:true}));
    }""")
    page.wait_for_timeout(480)
    assert not searches()
    page.evaluate("""()=>{
      const x=$('query');
      x.value='白色';
      x.dispatchEvent(new CompositionEvent('compositionend'));
      x.dispatchEvent(new InputEvent('input'));
    }""")
    results('白色')
    assert [c['q'] for c in searches()]==['白色']

    start('semantic')
    for q in ('a','ab','abc'):
        page.fill('#query', q)
    results('abc')
    assert [c['q'] for c in searches()]==['abc']
    start('hybrid')
    page.evaluate('state.vectors=100')
    page.fill('#query', '文字检索')
    results('文字检索')
    assert [c['mode'] for c in searches()]==['keyword','hybrid']
    page.fill('#query', '白')
    results('白')
    assert [c['mode'] for c in searches()]==['keyword','hybrid','hybrid']

    start('keyword')
    page.fill('#query','manual')
    page.press('#query','Enter')
    results('manual')
    page.wait_for_timeout(350)
    assert len(searches())==1 and 'typing' not in searches()[0]
    page.fill('#query','old')
    wait_for(page, 'later.length===1')
    page.press('#query','Enter')
    assert len(searches())==2
    page.fill('#query','new')
    results('new')
    page.evaluate('later.pop()()')
    wait_for(page, "req.some(x=>x.op==='cancelScan' && x.scan===88)")
    assert page.evaluate("chosen.name==='new.docx' && !scan")

    start('keyword')
    page.check('#indexedOnly')
    page.fill('#query','查')
    results('查')
    assert searches()[-1]['indexedOnly'] and 'typing' not in searches()[-1]
    start('semantic')
    page.fill('#query','discard')
    page.fill('#query','')
    page.wait_for_timeout(470)
    assert not searches()
    page.fill('#query','resume')
    page.click('.nav-item[data-page=settings]')
    page.wait_for_timeout(470)
    assert not searches()
    page.click('.nav-item[data-page=search]')
    results('resume')
    assert len(searches())==1


if __name__=='__main__':
    with chromium() as browser:
        page = browser.new_page(viewport=dict(width=1350,height=860))
        page.set_default_timeout(3500)
        errors = []
        page.on('pageerror',lambda exc:errors.append(str(exc)))
        exercise(page)
        assert not errors,errors
        print('PASS live search, IME, one character, Enter, cancellation, scope, hybrid, resume')
