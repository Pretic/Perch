"""P-mode settings with a Chromium bridge, or a disposable real SQLite
profile with --backend. Build --features qa-stdio, set PERCH_EXE to that
binary. Optional PERCH_OLD_BIN points to another qa-stdio binary.
This does not synthesize or capture native global input.
"""
import os
import sys
from pathlib import Path
from tempfile import TemporaryDirectory


def backend():
    import desktop11_e2e as bridge
    current = bridge.exe
    previous = os.getenv("PERCH_OLD_BIN")
    for direct in (False, True):
        with TemporaryDirectory(prefix="p-keys-") as temp:
            folder = Path(temp) / "profile"
            if previous:
                bridge.exe = Path(previous).resolve()
                with bridge.adapter(folder) as call:
                    cfg = call("status")["settings"]
                    assert "pEnabled" not in cfg
                    call("settings", settings=dict(cfg, pMode=direct))
                bridge.exe = current
            with bridge.adapter(folder) as call:
                cfg = call("status")["settings"]
                assert cfg["pEnabled"] and cfg["pCtrlTaps"] == 4
                assert cfg["pMode"] == (bool(previous) and direct)
                for count in (0, 1, 2, 3, 11, 12, -1, 5.5, "5", None):
                    call("settings", settings=dict(cfg, pCtrlTaps=count), reject=True)
                for count in range(4, 11):
                    call("settings", settings=dict(cfg, pCtrlTaps=count))
                    assert call("status")["settings"]["pCtrlTaps"] == count
                call("settings", settings=dict(cfg, pEnabled=False, pMode=True, pCtrlTaps=9))
            with bridge.adapter(folder) as call:
                cfg = call("status")["settings"]
                assert not cfg["pEnabled"] and not cfg["pMode"] and cfg["pCtrlTaps"] == 9
    print("PASS validation, P switch, restart, legacy profiles =", bool(previous))


def ui():
    from main_ui import chromium, find_project, wait_for
    from main_protocol import BRIDGE
    root = find_project().resolve() / "ui"
    errors = []
    with chromium() as browser:
        for width in (1280, 690, 389):
            p = browser.new_page(viewport={"width":width, "height":710}, locale="zh-CN")
            p.on("pageerror",lambda e:errors.append(str(e)))
            p.set_default_timeout(3500)
            ev = p.evaluate
            p.add_init_script(BRIDGE.replace("let result = true;", """
                let result = true;
                if(msg.op==='checkHotkeys')result={ok:true};
            """))
            p.goto((root / "index.html").as_uri())
            wait_for(p,"!!state&&items.length>0")
            ev("changePage('settings');setTab('keys')")
            assert ev("$('pEnabled').checked&&!$('pMode').checked&&!settingsTouched")
            assert p.input_value("#pCtrlTaps") == "4"
            assert ev("Array.from($('pCtrlTaps').options,o=>Number(o.value))")==[0,*range(4,11)]
            for n in range(4,11):
                p.select_option("#pCtrlTaps",str(n))
                assert ev("$('pEnabled').checked && pCtrlTaps")==n
                assert ev("settingsTouched") == (n!=4)
            assert ev("$('pCtrlTaps').closest('.setting').scrollWidth<=$('pCtrlTaps').closest('.setting').clientWidth+1")
            ev("setTab('search');$('pMode').click();setTab('keys')")
            p.select_option("#pCtrlTaps","0")
            assert ev("!$('pEnabled').checked&&!$('pMode').checked&&$('tryP').disabled")
            p.click("#save")
            wait_for(p,"!settingsTouched&&!savingPrefs&&saved.pEnabled===false")
            assert ev("saved.pCtrlTaps===10&&!saved.pMode")
            ev("setTab('search');$('pEnabled').click();setTab('keys')")
            assert p.input_value("#pCtrlTaps")=="10"
            ev("setTab('search');$('pEnabled').click();setTab('keys')")
            assert p.input_value("#pCtrlTaps")=="0"
            assert not ev("settingsTouched")
            p.select_option("#pCtrlTaps","5")
            assert ev("$('pEnabled').checked")
            for key in ("Ctrl+Alt+Space","Off","DoubleCtrl"):
                p.select_option("#hotkeyMode", key)
                assert p.is_visible("#pKeyState") == (key!="DoubleCtrl")
            p.click("#save")
            wait_for(p,"!settingsTouched&&!savingPrefs&&saved.pEnabled===true&&saved.pCtrlTaps===5")
            p.close()

        p=browser.new_page(viewport={"width":680,"height":410})
        p.on("pageerror",lambda e:errors.append(str(e)))
        p.add_init_script(BRIDGE)
        p.goto((root/"quick.html").as_uri())
        def send(event,**kw):
            p.evaluate("data=>receive({data})",dict(event=event,**kw))
        send("show",mode="quick",pEnabled=False,pMode=True)
        send("pMode",enabled=True)
        assert not p.is_visible("#pSwitch") and not p.evaluate("direct")
        send("pEnabled",enabled=True)
        assert p.is_visible("#pSwitch")
        p.fill("#query","已输入内容")
        wait_for(p,"!pending&&rows.length>1")
        send("pMode",enabled=True)
        assert p.evaluate("direct&&document.activeElement===q&&visibleCount()===1")
        assert p.input_value("#query")=="已输入内容"
        send("pEnabled",enabled=False)
        assert not p.is_visible("#pSwitch")
        assert p.evaluate("!direct&&visibleCount()>1&&q.value==='已输入内容'")
        send("hidden")
        send("show",mode="follow",pEnabled=True,pMode=True)
        send("pMode",enabled=True)
        assert not p.is_visible("#pSwitch") and not p.evaluate("direct")
        p.close()
    assert not errors,errors
    print("PASS 3 widths, settings linkage, disable/re-enable, saved count, popup focus, follow")


if __name__=="__main__":
    backend() if "--backend" in sys.argv else ui()
