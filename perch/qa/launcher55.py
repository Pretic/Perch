"""Real Linux qa-stdio catalog, two Chromium surfaces and inert markers.
No Windows shell launches. Run with PERCH_TEST_BIN or cargo build --features
qa-stdio. Set PERCH_TEST_PARENT outside temp, cache, backup and downloads paths.
"""
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

from desktop11_e2e import adapter, wait
import desktop11_e2e
from main_ui import chromium, wait_for

HERE = Path(__file__).resolve().parents[1]
desktop11_e2e.exe = Path(os.getenv("PERCH_TEST_BIN", HERE.parent / "target/debug/Perch")).resolve()
BRIDGE = """window.chrome=window.chrome||{};
chrome.webview = {
  addEventListener: (_, cb)=>window.receive=cb,
  postMessage: async message=>receive({data:{id:message.id,result:await testHost(message)}})
};"""


def run(browser, work):
    root = work / "Tools"
    app = root / "Telegram Portable-x64.1.0.0" / "Telegram.exe"
    dummy = [app, root / "Backup" / "Telegram.exe", root / "te.doc"]
    for n in range(48):
        folder = root / f"bundle-{n}"
        dummy.extend(folder / s for s in ["t.smali", "te.pak", "tel.smali", "tele.pak"])
        (folder / "t").mkdir(parents=True)
    for p in dummy:
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(b"qa placeholder")
    with adapter(work / "profile") as ask:
        ask("add", path=str(root))
        wait(ask, lambda s: s["files"] == len(dummy))
        cfg = ask("status")["settings"]
        cfg.update(windowsRecent=False, homeResults=True, resumeMinutes=0)
        ask("settings", settings=cfg)
        errors = []
        opened = []

        def surface(popup):
            def host(message):
                op = message.pop("op")
                message.pop("id", None)
                if op == "open":
                    opened.append(message.copy())
                if op == "appIcons":
                    return [None] * len(message["items"])
                if op in {"search", "open", "clearUsage", "forgetUsage", "status"}:
                    return ask(op, _popup=popup, **message)
                return True

            page = browser.new_page(viewport=dict(width=680 if popup else 1260, height=780))
            page.set_default_timeout(5000)
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.expose_function("testHost", host)
            page.add_init_script(BRIDGE)
            page.goto((HERE / "ui" / ("quick.html" if popup else "index.html")).as_uri())
            return page

        def show():
            quick.evaluate("receive({data:{event:'show',theme:'cloud',mode:'quick',folders:[],windowsRecent:false}})")
            wait_for(quick, "active && !pending && recentOnly")

        def enter(page, q, first=None):
            page.fill("#query", q)
            pending, result = ("pending", "rows") if page == quick else ("busy", "items")
            wait_for(page, f"!{pending} && term===document.querySelector('#query').value.trim() && {result}.length>0")
            path = page.evaluate(result + "[0].path")
            if first is not None:
                assert (path == str(app)) == first, (q, path, first)

        main, quick = surface(False), surface(True)
        wait_for(main, "!busy && !items.length && $('empty').textContent.includes('近 90 天')")
        show()
        assert quick.evaluate("rows.length") == 0
        for q in ("t","te","tel","tele"):
            enter(quick,q,False)
        enter(quick,"telegram",True)
        quick.keyboard.press("Enter")
        wait_for(quick,"!opening")
        quick.evaluate("receive({data:{event:'hidden'}})")
        assert len(opened)==1 and opened[0].get("runExe") and opened[0]["expectedPath"]==str(app)
        show()
        assert quick.evaluate("rows.length===1 && rows[0].opens===1")
        main.evaluate("search()")
        wait_for(main,"!busy && items.length===1 && items[0].opens===1")
        for page in [main,quick]:
            for q in ("t","TE","tel","tele","tel","te","t"):
                enter(page,q,True)
            for q in ('"te"','te.doc','te.pak'):
                enter(page,q,False)
        for flag in ("privateUsage","private","incognito"):
            assert ask("search",mode="file",q="",**{flag:True})["total"] == 0
            assert ask("search",mode="file",q="te",**{flag:True})["items"][0]["path"] != str(app)
        assert ask("search",mode="file",q="te",root=str(root))["items"][0]["path"] != str(app)
        for key in ["learnChoices","launcher"]:
            cfg[key]=False
            ask("settings",settings=cfg)
            assert ask("search",mode="file",q="te")["items"][0]["path"] != str(app)
            cfg[key]=True
            ask("settings",settings=cfg)
            assert ask("search",mode="file",q="te")["items"][0]["path"] == str(app)
        main.fill("#query","")
        wait_for(main,"!busy && !term && items.length===1")
        quick.fill("#query","")
        wait_for(quick,"!pending && !term && rows.length===1")
        quick.click("#clearHistory")
        wait_for(quick,"!pending && !rows.length")
        # Simulate only the native cross-window notification, after real clear.
        main.evaluate("receive({data:{event:'recommendationsChanged'}})")
        wait_for(main,"!busy && !items.length && $('empty').textContent.includes('近 90 天')")
        enter(quick,"te",False)
        enter(main,"te",False)
        main.evaluate("receive({data:{event:'recommendationsChanged'}})")
        assert main.evaluate("term==='te' && items.length>0")
        assert not errors,errors
        quick.close()
        main.close()
    with adapter(work / "profile") as ask:
        assert ask("search",mode="file",q="")["total"]==0
        assert ask("search",mode="file",q="",_popup=True)["total"]==0
        assert ask("search",mode="file",q="te")["items"][0]["path"] != str(app)
    print("PASS both windows, usage, noisy prefix + backspace, filters, privacy, settings, clear and restart")


if __name__=="__main__":
    if not sys.platform.startswith("linux"):
        raise SystemExit("Requires the isolated Linux qa-stdio adapter")
    parent = Path(os.getenv("PERCH_TEST_PARENT",Path.home())).resolve()
    with TemporaryDirectory(dir=parent,prefix="perch-launch55-") as scratch, chromium() as browser:
        run(browser,Path(scratch))
