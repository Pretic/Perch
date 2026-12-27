"""Exercise the real settings view against a disposable browser fixture."""
from local43 import STUB
from main_ui import chromium, find_project, wait_for

with chromium() as browser:
    for width, height, scale in [(1366, 800, 1), (920, 640, 1.5), (800, 580, 1.25)]:
        p = browser.new_page(viewport={"width": width, "height": height},
                             device_scale_factor=scale, locale="zh-CN", reduced_motion="reduce")
        p.set_default_timeout(3500)
        errors = []
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.add_init_script(STUB)
        p.goto((find_project().resolve()/'ui/index.html').as_uri())
        wait_for(p, '!!state && !!state.roots.length')
        p.evaluate("""() => {
          clearTimeout(pollTimer); changePage('settings'); setTab('search');
          window.clears = 0;
          const post = chrome.webview.postMessage;
          chrome.webview.postMessage = function(m) {
             if(m.op === 'choiceStats'){
                const result={opens:5,top1:3,top5:5,baselineTop1:1,baselineTop5:4,up:3,down:1,gained:8,lost:1,projectOpens:3,projectTop1:2,withoutProjectTop1:0,projectTop5:3,withoutProjectTop5:2,projectUp:2,projectDown:0,scenes:{returned:{opens:2,first:2,beforeFirst:0,down:0},work:{opens:1,first:0,beforeFirst:0,down:0}}};
                queueMicrotask(()=>receive({data:{id:m.id,result}}));
             } else if(m.op === 'clearChoices'){
                window.clears++;
                queueMicrotask(()=>receive({data:{id:m.id,result:true}}));
             } else post.call(this,m)
          };
        }""")
        t = p.locator('#learnChoices')
        b = p.locator('[data-op="clearChoices"]')
        assert t.is_checked()
        p.locator('#title-learnChoices').click()
        assert t.is_checked()
        measure=p.locator('#measureChoices')
        assert not measure.is_checked()
        p.locator('#title-measureChoices').click()
        assert not measure.is_checked()
        measure.focus()
        p.keyboard.press("Space")
        assert measure.is_checked() and p.locator('#save').is_enabled()
        p.locator('[data-op="choiceStats"]').click()
        assert p.locator('#yes').inner_text()=='复制统计'
        assert "排名提升 3 次，下降 1 次，持平 1 次" in p.locator('body').inner_text()
        assert "3 次有近期项目线索" in p.locator('body').inner_text()
        assert "首位 0 → 2 次，前五 2 → 3 次" in p.locator('body').inner_text()
        assert "临时查阅后返回" in p.locator("body").inner_text()
        p.locator('#no').click()
        t.focus()
        p.keyboard.press("Space")
        assert not t.is_checked() and p.locator('#save').is_enabled()
        assert b.is_visible() and b.bounding_box()['x'] + b.bounding_box()['width'] <= width
        b.click()
        p.locator('#no').click()
        assert not t.is_checked() and p.evaluate('clears') == 0
        b.click()
        p.locator('#yes').click()
        wait_for(p, "clears===1")
        assert not t.is_checked() and not errors, errors
        print("PASS memory toggle, independent label, cancel & clear", width, height, scale)
        p.close()

