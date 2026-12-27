"""Exercise the offline excerpt renderer with real Perch Rust searches under Linux.

Run from the source package via python perch/qa/rich_preview.py [optional capture directory].
PERCH_TEST_BIN can specify the Linux adapter. PERCH_TEST_BROWSER can specify Chromium.
Synthetic samples live in a temporary directory. Windows path labels are simulated.
"""
from pathlib import Path
import os
import sys
from tempfile import TemporaryDirectory
from subprocess import PIPE, Popen
import time

from main_ui import Bridge, chromium, find_project, audit, wait_for
from docx import Document
from openpyxl import Workbook
from pptx import Presentation


def samples(folder):
    groups = ["兰州", "平凉", "武威", "白银", "天水", "定西", "陇南"]
    md = "# 数据导入与测试说明\n\n本次测试覆盖 **车辆、电梯、锅炉** 三类设备。请先核对各单位的任务分配，再按清单导入检查记录。\n\n## 一、各单位任务分配\n\n| 单位 | 车辆 | 电梯 | 锅炉 | 合计 |\n|:---|---:|---:|---:|---:|\n"
    records = [[city+"公司", i+6, i*2+1, 2, 9+i*3] for i, city in enumerate(groups)]
    md += '\n'.join('| ' + ' | '.join(map(str,r)) + ' |' for r in records)
    md += '\n\n> 核对要点　设备数量与台账一致后，才可提交至复核环节。\n\n## 二、导入操作\n\n1. 下载本次测试对应的标准模板。\n2. 保留模板列名，逐行填写设备编号。\n3. 在 `导入记录` 中复核状态。'
    folder.mkdir(exist_ok=True)
    def file(sub, name):
        d = folder / sub
        d.mkdir(exist_ok=True)
        return d / name
    file('查评系统', '数据导入与测试说明.md').write_text(md,encoding='utf-8')
    wb = Workbook()
    wb.active.title = '任务分配'
    wb.active.append(['测试单位','车辆','电梯','锅炉','合计'])
    for row in records:
        wb.active.append(row)
    wb.save(file('查评系统', '设备清单测试数据.xlsx'))
    wd = Document()
    wd.add_heading('现场测试与记录复核',1)
    wd.add_paragraph('项目组应当根据现场查评结果逐项核实设备台账，并在测试完成后留存复核记录。')
    wd.add_paragraph('第一条　记录填写')
    wd.add_paragraph('核实设备标识、使用地点、维护信息及检验日期。')
    tbl=wd.add_table(rows=0,cols=2)
    for r in [('测试项目','完成情况'),('设备编号','已核对'),('运行状态','待复核')]:
        row=tbl.add_row()
        for c,s in zip(row.cells,r):
            c.text=s
    wd.save(file('项目验收','系统测试验收记录.docx'))
    ppt=Presentation()
    slide=ppt.slides.add_slide(ppt.slide_layouts[1])
    slide.shapes.title.text='测试工作安排'
    slide.placeholders[1].text='完成基础台账导入、分类核对与试点运行，分组开展样本复查。'
    ppt.save(file('会议材料','数据核对会汇报材料.pptx'))
    file('查评系统', '导入清单.csv').write_text('测试事项,范围,是否通过\n"缺漏,追踪",全部单位,是\n校验,兰州,是\n',encoding='utf-8')
    file('项目验收','验收意见.txt').write_text('测试通过后由项目负责人组织开展资料汇编。',encoding='utf-8')
    file('项目验收','试点运行报告.md').write_text('## 测试结论\n试点单位已完成数据填报，复查中发现的个别名称差异已统一修订。',encoding='utf-8')
    file('会议材料','周例会纪要.txt').write_text('本周完成第一轮测试。下周重点核对设备清单、单项记录和汇总数据之间的对应关系。',encoding='utf-8')
    for i, name in enumerate(['数据导入与测试说明.md','设备清单测试数据.xlsx', '系统测试验收记录.docx','数据核对会汇报材料.pptx','导入清单.csv','验收意见.txt','试点运行报告.md','周例会纪要.txt']):
        stamp=time.time()-i*33000
        os.utime(next(folder.rglob(name)),(stamp,stamp))


def exercise(proc, folder, project, out):
    calls, errors, remote = [], [], []
    bridge=Bridge(proc,folder,True)
    def host(msg):
        calls.append(msg.copy())
        return bridge.request(msg)
    host(dict(op='add', path=str(folder)))
    for _ in range(160):
        state=host(dict(op='status'))['result']
        if state['files']==8 and state['folders']==3: break
        time.sleep(.1)
    assert state['files']==8,state
    with chromium() as browser:
        page=browser.new_page(viewport=dict(width=1440,height=912))
        page.on('pageerror',lambda exc:errors.append(str(exc)))
        page.on('request',lambda req:remote.append(req.url) if req.url.startswith('http') else None)
        page.expose_function('askHost',host)
        page.add_init_script("""window.chrome=window.chrome||{};chrome.webview={
        addEventListener: (_,cb)=>window.receive=cb,
        postMessage: async msg=>window.receive({data:await window.askHost(msg)})}""")
        page.goto((project/'ui/index.html').as_uri())
        page.set_default_timeout(4500)
        page.select_option("#root", index=1)
        wait_for(page,"items.filter(x=>!x.launchId).length===11")
        def shot(name):
            audit(page)
            if out:
                page.mouse.move(0,0)
                page.evaluate('document.fonts.ready')
                page.screenshot(path=out/(name+'.png'))
        def select(name):
            page.locator('.hit').filter(has_text=name).first.click()
        select('数据导入与测试说明')
        assert not page.is_visible('#richControls') and not any(r['op']=='preview' for r in calls)
        page.click('#readText')
        page.wait_for_selector('.paper table')
        assert sum(r['op']=='preview' for r in calls)==1
        page.locator('#query').press('Control+f')
        page.fill('#query','测试')
        page.locator('#query').press('Enter')
        wait_for(page,"items.length===8&&!scan?.active")
        select('数据导入与测试说明')
        assert page.inner_text('.paper h1')=='数据导入与测试说明'
        assert page.locator('.paper strong').count()==1
        assert page.locator('.paper code').count()==1
        assert page.locator('.paper blockquote').count()==1
        assert page.locator('.paper ol li').count()==3
        assert page.locator('.paper tbody tr').count()==7
        assert page.locator('.paper td.right').count()==28
        assert page.locator('.paper h1 mark').inner_text()=='测试'
        shot('markdown')
        original=page.evaluate('chosen.text')
        before=sum(r['op'] in ('preview','chunk','search') for r in calls)
        page.click('#layoutOff')
        assert page.text_content('#excerpt')==original
        assert page.locator('#excerpt table').count()==0
        page.click('#layoutOn')
        page.click('#copy')
        wait_for(page,'!!document.querySelector("#excerpt table")')
        assert any(r['op']=='copy' and r['text']==original for r in calls)
        assert before==sum(r['op'] in ('preview','chunk','search') for r in calls)
        page.click('#toast')
        select('设备清单测试数据')
        assert page.locator('.paper tbody tr').count()==7
        assert page.locator('.paper th').first.inner_text()=='测试单位'
        shot('spreadsheet')
        select('系统测试验收记录')
        assert page.locator('article.word').count()==1
        assert page.locator('article.word h3').count()>=1
        page.click('#next')
        wait_for(page,'!!document.querySelector("#excerpt table")')
        assert page.locator('.paper tr').count()==3
        select('数据核对会汇报材料')
        assert page.locator('article.slides h1').first.inner_text()=='测试工作安排'
        select('导入清单.csv')
        assert page.locator('.paper tbody td').first.inner_text()=='缺漏,追踪'
        select('验收意见.txt')
        assert not page.is_visible('#richControls')
        assert page.locator('#excerpt mark').count()==1
        select('数据导入与测试说明')
        for w in [1440,1120,951,831,830,680,540,440,390,363]:
            page.set_viewport_size(dict(width=w,height=665))
            audit(page)
            assert page.evaluate("document.querySelector('.preview-title').scrollWidth<=document.querySelector('.preview-title').clientWidth+10"),w
        page.set_viewport_size(dict(width=1440,height=912))
        # Recreate the user's hybrid-mode document preview with a real persisted
        # text index. The optional embedding model is intentionally not loaded.
        host(dict(op='semantic',path=str(folder),full=True,enabled=False))
        for _ in range(100):
            state=host(dict(op='status'))['result']
            if state['indexed']==8:break
            time.sleep(.1)
        assert state['indexed']==8,state
        page.click('[data-mode=hybrid]')
        wait_for(page,'!busy&&items.length===8&&items.every(x=>x.id>0)')
        select('数据导入与测试说明')
        assert page.locator('.paper tbody tr').count()==7
        assert page.locator('.paper h1 mark').inner_text()=='测试'
        assert page.locator('#previewName mark').inner_text()=='测试'
        assert page.locator('.hit').count()==page.locator('.hit:has(mark)').count()==8
        assert page.locator('.reason').count()==8 and page.is_visible('#literalPicker')
        shot('hybrid')
        page.click('#literalOnly')
        wait_for(page,"!busy&&items.length===8")
        assert [m for m in calls if m.get('op')=='search'][-1]['literalOnly']==True
        for w in [1440,1120,951,831,830,680,540,440,390,363]:
            page.set_viewport_size(dict(width=w,height=665))
            audit(page)
        page.set_viewport_size(dict(width=1440,height=912))
        select('系统测试验收记录')
        assert page.locator('article.word').count()==1
        page.click('#next')
        wait_for(page,'!!document.querySelector("#excerpt table")')
        assert page.locator('.paper tr').count()==3
        def test(raw,ext='md',kind='text'):
            page.evaluate("""args=>{chosen={...chosen, ...args};showFragment(chosen)}""",dict(text=raw,ext=ext,kind=kind,loc='第 1–9 行'))
        test('# 测试\n| 项目 | 备注 |\n|:--|:--:|\n| A\\|B | `v|t` |\n```js\n<script>alert(1)</script>\n```\n![测试](https://invalid.invalid/test)\n<img src="https://invalid.invalid" onerror="alert(1)">\n[执行](javascript:alert(1))')
        assert page.locator('.paper tbody td').first.inner_text()=='A|B'
        assert page.locator('.paper td.center').first.inner_text()=='v|t'
        assert page.locator('.paper pre').inner_text()=='<script>alert(1)</script>'
        assert not page.locator('.paper img,.paper a,.paper script,.paper iframe').count()
        assert not remote
        for raw,ext in [('测试,第二列\n"未结束,单元格','csv'), ('测试,两列\n三,列,数据','csv'), ('测试'*3000,'md')]:
            test(raw,ext)
            assert not page.is_visible('#richControls')
            assert page.text_content('#excerpt')==raw
        test('第一列\t第二列\t第三列\n测试\t\t结论','xlsx','excel')
        assert page.locator('.paper tr').nth(1).locator('td').nth(1).inner_text()==''
        test('\t'.join(['项目']*18+['测试']),'xlsx','excel')
        assert page.evaluate("document.querySelector('.gridWrap').scrollLeft>0")
        test('第一列\t第二列\t第三列\n测试\t完成\t','tsv')
        assert page.locator('.paper td').count()==3
        assert not errors, errors
        print('PASS on-demand, fulltext and indexed hybrid preview, Markdown, Word paragraphs and tables, Excel, CSV, slides, raw, copy, safe untrusted markup, size limits, malformed CSV and 10 widths')

def main():
    project=find_project().resolve()
    exe=Path(os.environ.get('PERCH_TEST_BIN',project/'target'/'release'/'Perch'))
    out=Path(sys.argv[1]) if len(sys.argv)>1 else None
    if out:out.mkdir(exist_ok=True,parents=True)
    with TemporaryDirectory() as tmp:
        folder=Path(tmp)/'资料'
        samples(folder)
        p=Popen([exe,Path(tmp)/'index'],stdout=PIPE,stdin=PIPE,text=True,encoding='utf-8')
        try:
            exercise(p,folder,project,out)
        finally:
            p.stdin.close();p.wait(timeout=15);p.stdout.close()
if __name__=='__main__':
    main()
