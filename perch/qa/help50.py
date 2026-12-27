"""Perch settings. Exercise the actual page and synthetic host in local Chromium."""
from alignment27 import BRIDGE
from main_ui import chromium, find_project, wait_for


def exercise(browser, width, height, scale):
    page = browser.new_page(viewport=dict(width=width, height=height), device_scale_factor=scale,
                            locale="zh-CN", reduced_motion="reduce")
    page.set_default_timeout(4300)
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.add_init_script(BRIDGE)
    page.goto((find_project().resolve() / 'ui/index.html').as_uri())
    wait_for(page, '!!state && !!state.roots.length')
    page.evaluate("clearTimeout(pollTimer);changePage('settings');setTab('all')")
    sections = page.locator('#prefs .section[data-group]')
    buttons = page.locator('#prefs .section h2 .modelHelp')
    assert sections.count() == buttons.count() >= 14
    assert page.locator('#prefs .section h2 .modelHelp[title]').count() == 0
    assert page.locator('#prefs [data-note]:visible').count() <= 2
    assert page.locator('#prefs [data-note]').count() >= 55
    for i, button in enumerate(buttons.all()):
        assert button.get_attribute("type") == "button"
        dest = button.get_attribute("aria-controls")
        assert dest in ("settingsHelp", "modelGuide")
        if i % 2:
            button.focus()
            page.keyboard.press("Enter")
        else:
            button.click()
        assert page.locator("dialog[open]").count() == 1
        dialog = page.locator('#' + dest)
        assert dialog.is_visible() and dialog.evaluate("e=>e.contains(document.activeElement)")
        assert dialog.evaluate("e=>e.scrollWidth<=e.clientWidth+1 && e.offsetHeight<=innerHeight")
        if dest == 'settingsHelp':
            assert page.locator('#settingsTerms dt').count() > 0
            assert page.locator('#settingsTerms dt').count() == page.locator('#settingsTerms dd').count()
            assert all(s.strip() for s in page.locator('#settingsTerms dd').all_inner_texts())
            assert page.locator('#settingsHelpTitle').inner_text() == button.get_attribute('aria-label')
            assert page.locator('#settingsTerms').evaluate('e=>e.clientWidth>=e.scrollWidth-1')
        if i % 3 == 0:
            page.keyboard.press("Escape")
        elif i % 3 == 1:
            page.mouse.click(2,2)
        else:
            dialog.locator('header button').click()
        page.wait_for_selector("dialog[open]",state='detached')
        assert button.evaluate("e=>e===document.activeElement")
        assert page.evaluate("!settingsTouched")
    page.evaluate("setTab('search')")
    page.select_option('#ranking','rare')
    page.get_by_role("button",name="应用与推荐说明").click()
    assert "少用或从未打开" in page.locator("#settingsTerms").inner_text()
    page.keyboard.press("Escape")
    page.wait_for_selector("dialog[open]",state='detached')
    page.evaluate("setTab('appearance')")
    page.locator("#title-density").dblclick()
    assert page.evaluate('!window.getSelection().toString()')
    page.evaluate("setTab('index')")
    page.click('[data-scope=none]')
    assert '仅搜索文件名' in page.locator('#scopeHelp').inner_text()
    assert page.locator('#scopeHelp').is_visible()
    page.click('[data-scope=default]')
    assert not page.locator('#scopeHelp').is_visible()
    page.fill('#excluded', '临时资料, 导出副本')
    page.keyboard.press('Control+a')
    assert page.locator('#excluded').evaluate(
        "e=>e.selectionStart===0 && e.selectionEnd===e.value.length && getComputedStyle(e).userSelect==='text'")
    page.keyboard.press('Control+c')
    page.keyboard.press('End')
    page.keyboard.press('Control+v')
    assert page.input_value('#excluded') == '临时资料, 导出副本'*2
    page.evaluate("setTab('appearance')")
    page.evaluate("setTab('index')")
    assert page.locator('#storageSummary').evaluate("e=>getComputedStyle(e).userSelect==='text'")
    assert not errors, errors
    print('PASS',width,height,scale,sections.count(),'help dialogs, live choices, Esc, backdrop, focus, passive chrome and copying')
    page.close()


if __name__ == '__main__':
    with chromium() as b:
        for dims in [(1280, 780, 1), (780, 570, 1.25), (350, 445, 2)]:
            exercise(b, *dims)

