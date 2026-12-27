"""Real background indexing, real quick.html, simulated WebView2 message bridge.

Linux, from the source root, using the Python Playwright environment of main_ui.py:
  cargo build --locked -p perch-desktop --features qa-stdio
  PERCH_TEST_BIN=target/debug/Perch python -B perch/qa/quick_pressure50.py

PERCH_TEST_BROWSER may point at a local Chromium executable. All files and the
profile are temporary. Never use the regular GUI binary. This exercises the DOM
and frame handshake, not the native Windows hotkey, compositor or installer.
"""
from pathlib import Path
import os
import tempfile
import time

import desktop11_e2e as engine
from main_ui import chromium, wait_for

COUNT = 14_469
CYCLES = 100
PAGE = (Path(__file__).resolve().parent.parent / "ui/quick.html").as_uri()
BRIDGE = """
window.messages=[];
window.chrome ||= {};
window.chrome.webview={
 postMessage(m){messages.push(m)},
 addEventListener(type,fn){if(type==='message')window.deliver=data=>fn({data})}
};
window.reveal=frameId=>deliver({event:'show',mode:'quick',glass:false,frameId});
window.twoFrames=()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)));
window.hasGlass=()=>document.documentElement.classList.contains('glass');
window.inputReady=()=>active&&document.activeElement===q&&q.clientWidth>0&&q.clientHeight>0;
window.paints=()=>messages.filter(m=>m.op==='quickPainted').map(m=>m.frameId);
"""


def make_page(browser):
    p = browser.new_page(viewport=dict(width=680, height=397), device_scale_factor=1.5,
                         locale="zh-CN", reduced_motion="reduce")
    errors = []
    p.on("pageerror", lambda e: errors.append(str(e)))
    p.add_init_script(BRIDGE)
    p.goto(PAGE)
    wait_for(p, 'messages.some(m=>m.op==="ready")')
    return p, errors


def missed_replies(browser):
    p, errors = make_page(browser)
    # No responses at all, even to search. The text box must stay usable.
    p.evaluate("reveal(1)")
    p.wait_for_timeout(1500)
    assert p.evaluate("inputReady() && !hasGlass() && pending")
    p.locator("#query").fill("技术报告")
    wait_for(p, 'messages.some(m=>m.op==="search"&&m.q==="技术报告")')
    assert p.evaluate("q.value==='技术报告' && inputReady()")
    # Probe an already-shown view, without clearing input. Lose the next
    # show message entirely, then ask the page to request a replay.
    assert p.evaluate("""async()=>{
      messages=[];
      deliver({event:'frameProbe',frameId:1});
      await twoFrames();
      if(!inputReady()||q.value!=='技术报告'||paints().join()!=='1')return false;
      deliver({event:'hidden'});
      deliver({event:'frameProbe',frameId:2});
      if(!messages.some(m=>m.op==='needShow'&&m.frameId===2))return false;
      reveal(2);
      return inputReady();
    }""")
    summary = p.evaluate("""async()=>{
      messages=[];
      for(let i=3;i<=252;i++){
        deliver({event:'hidden'});
        reveal(i);
        if(!inputReady()||hasGlass())throw new Error('lost input at '+i);
      }
      await twoFrames();
      return {frames:paints(),outstanding:requests.size};
    }""")
    assert summary == {"frames": [252], "outstanding": 1}, summary
    assert not errors, errors
    p.close()
    print("PASS lost replies, replay and 250 rapid opens", summary, flush=True)


def populate(folder):
    folder.mkdir()
    for i in range(COUNT):
        sub = folder / f"项目{i//100}"
        if i % 100 == 0:
            sub.mkdir()
        (sub / f"日常技术报告{i:05}.txt").write_text(
            f"安全生产评估第{i:05}号，研究项目申报，评审制度和专家咨询。\n" * 34,
            encoding="utf-8",
        )


def pressure(browser, tmp):
    docs = tmp / "documents"
    populate(docs)
    p, errors = make_page(browser)
    phases = set()
    progress = []
    took = []
    with engine.adapter(tmp / "profile") as call:
        call("add", path=str(docs))
        call("semantic", path=str(docs), enabled=False, full=True)
        for i in range(CYCLES):
            status = call("status")
            assert not status["error"] and not status["issues"]
            phases.add(status["phase"])
            progress.append((status["files"], status["indexed"]))
            start = time.monotonic()
            recent_id = p.evaluate("""async n=>{
              deliver({event:'hidden'});
              messages=[];
              reveal(n);
              await twoFrames();
              if(!inputReady()||hasGlass()||paints().join()!==String(n))
                throw new Error('bad frame '+n);
              deliver({event:'backdrop',glass:true,frameId:n-1});
              if(hasGlass())throw new Error('accepted stale glass');
              deliver({event:'backdrop',glass:true,frameId:n});
              if(!hasGlass())throw new Error('missed current glass');
              if(messages.find(m=>m.op==='quickPainted').glass!==false)throw new Error('early glass');
              deliver({event:'frameProbe',frameId:n});
              await twoFrames();
              const confirm=messages.filter(m=>m.op==='quickPainted');
              if(confirm.length!==2||!confirm[1].glass||confirm[1].frameId!==n)
                throw new Error('no post-backdrop frame '+n);
              // A compositor timeout must clear glass without starting another query.
              if(n%2===0){
                deliver({event:'backdrop',frameId:n,glass:false});
                if(hasGlass()||!inputReady())throw new Error('opaque fallback');
              }
              if(messages.filter(m=>m.op==='search').length!==1)throw new Error('query replayed');
              return messages.find(m=>m.op==='search'&&m.q==='').id;
            }""", i + 1)
            took.append((time.monotonic() - start) * 1000)
            recent = call("search", q="", mode="file", _popup=True, limit=5, offset=0)
            p.evaluate("d=>deliver(d)", dict(id=recent_id, result=recent))
            p.locator("#query").fill("技术报告")
            wait_for(p, 'messages.some(m=>m.op==="search"&&m.q==="技术报告")')
            mid = p.evaluate("messages.find(m=>m.op==='search'&&m.q==='技术报告').id")
            result = call("search", q="技术报告", mode="file", _popup=True, limit=36, offset=0)
            p.evaluate("d=>deliver(d)", dict(id=mid, result=result))
            assert p.evaluate("inputReady() && q.value==='技术报告'"), i
        # The foreground loop deliberately ends before indexing must finish.
        assert any(0 < indexed < COUNT for _, indexed in progress), (progress[-1], phases)
        assert result["total"] > 0, result["total"]
        assert not errors, errors
        p.close()
    print("PASS", CYCLES, "cycles during indexing", progress[-1], sorted(phases),
          "simulated bridge + two pairs of browser frames P95 ms", round(sorted(took)[94], 2))


if __name__ == "__main__":
    engine.exe = Path(os.environ.get("PERCH_TEST_BIN", engine.exe)).resolve()
    if not engine.exe.is_file():
        raise SystemExit("Point PERCH_TEST_BIN at the Linux qa-stdio build.")
    with tempfile.TemporaryDirectory(prefix="perch-quick50-") as temp, chromium() as session:
        missed_replies(session)
        pressure(session, Path(temp).resolve())
