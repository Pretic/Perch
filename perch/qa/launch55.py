"""Chromium DOM, simulated COM bridge. No keyboard injection or OS actions."""
from pathlib import Path
import json
from main_ui import chromium, wait_for
from main_protocol import BRIDGE
from quick_pressure50 import make_page

def launch(b):
    p, errors = make_page(b)
    e = p.evaluate
    # Simulate an actual EDIT before the document was available.
    e("""()=>{
      window.seed=(id,text)=>deliver({event:'show',mode:'quick',frameId:id,initialText:text,
       resume:{q:'旧词',mode:'file',items:[{id:1,name:'旧文件',path:'X'}],offset:0,chosen:0,total:1}});
      seed(1,'安全报告');
      if(!inputReady()||q.value!=='安全报告'||restored)throw Error('resume replaced input');
    }""")
    wait_for(p,"messages.some(x=>x.op==='search'&&x.q==='安全报告')")
    assert e("messages.filter(x=>x.op==='quickFocused').length===1")
    assert not e("messages.some(x=>['open','webSearch','launch','fileAction','tool'].includes(x.op))")
    assert e("""()=>{
     const ev=(event,frameId,extra={})=>deliver({event,frameId,...extra});
     ev('hidden',1);seed(2,'te');
     ev('activationFailed',1);ev('activationFailed',2);
     if(!$('notice').hidden)throw Error('stale focus prompt');
     q.setSelectionRange(1,1);ev('focusQuery',2,{force:true});
     if(q.selectionStart!==1)throw Error('caret moved');
     q.blur();ev('focusQuery',1,{force:true});
     if(inputReady())throw Error('old activation refocused');
     ev('focusQuery',2); if(!inputReady())throw Error('missed recovery');
     q.dispatchEvent(new CompositionEvent('compositionstart'));
     q.blur();ev('focusQuery',2,{force:true});if(inputReady())throw Error('IME stolen');
     q.dispatchEvent(new CompositionEvent('compositionend'));
     $('pSwitch').dispatchEvent(new PointerEvent('pointerdown',{bubbles:true}));
     $('pSwitch').focus();ev('focusQuery',2,{force:true});
     if(inputReady())throw Error('pointer overruled');
     ev('refocus',2);if(!inputReady())throw Error('repeat gesture did not focus');
     seed(2,'discard');if(q.value!=='te')throw Error('lost edit on late delivery');
     ev('hidden',2);ev('focusQuery',2,{force:true});
     return !active&&q.value===''&&document.activeElement!==q;
    }""")
    # Untrusted input is data. Commands still need an explicit action in this UI.
    for n, text in enumerate(['.bing 预算','25+31','<script>alert(0)</script>','123🙂é','文'*500],3):
        e("([n,t])=>{deliver({event:'hidden'});messages=[];seed(n,t)}",[n,text])
        p.wait_for_timeout(75)
        assert not e("messages.some(x=>['open','webSearch','launch','fileAction','tool','copy'].includes(x.op))")
        assert e("inputReady() && messages.filter(x=>x.op==='quickFocused').length===1")
    result=e("""async()=>{
       let n=0;
       for(let i=10;i<1010;i++){
         deliver({event:'hidden'});messages=[];
         seed(i,'t'+i);
         deliver({event:'focusQuery',frameId:i-1,force:true});
         deliver({event:'activationFailed',frameId:i-1});
         if(!inputReady()||!$('notice').hidden||q.value!=='t'+i)throw Error('cycle '+i);
         n+=messages.filter(x=>x.op==='quickFocused'&&x.frameId===i).length;
       }
       await twoFrames();
       return [n,paints()];
    }""")
    assert result==[1000,[1009]],result
    assert not errors,errors
    print("PASS 1000 frame generations, input/IME, no command replay, stale prompt, deliberate tab/click")
    p.close()

def diagnostics(b):
    p=b.new_page(viewport=dict(width=990,height=710))
    errors=[]
    p.on('pageerror',lambda e:errors.append(str(e)))
    p.add_init_script(BRIDGE.replace("hotkey:saved.hotkey, registered:", """hotkey:'DoubleCtrl',
      launchHealth:{cold:{opens:4,webFocus:2,secret:'sensitive'},warm:{opens:2,webFocus:2},path:'private'},
      registered:"""))
    p.goto((Path(__file__).resolve().parents[1]/'ui/index.html').as_uri())
    wait_for(p,'!!state')
    p.evaluate("changePage('settings');setTab('keys');readShortcut()")
    wait_for(p,"req.some(x=>x.op==='shortcutInfo')")
    assert p.locator('#copyLaunchHealth').count()==0
    assert not p.evaluate("req.some(x=>x.op==='copy')")
    assert not errors,errors
    print('PASS retired activation export is absent, even for a legacy bridge')
    p.close()

if __name__=='__main__':
    with chromium() as b:
        launch(b)
        diagnostics(b)
