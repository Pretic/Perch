"""Real local index + WebView UI smoke tests, run on Linux with Python 3.10+.

From the crate directory:
  cargo build --locked --release --features qa-stdio
  python -m pip install playwright python-docx openpyxl python-pptx
  python -m playwright install chromium
  python qa/main_ui.py --output qa/preview
PERCH_TEST_BROWSER may point to a system Chromium executable. Test documents are
synthetic and live in a temporary directory. Only the native window/OS calls
are stubbed. Set --windows-paths to display the temporary fixture folder as
D:\\办公资料 in UI captures. This does not test Windows APIs.
"""

from argparse import ArgumentParser
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from playwright.sync_api import sync_playwright


def find_project():
    for location in (Path.cwd(), Path(__file__).resolve().parent.parent):
        if (location / 'ui/index.html').is_file():
            return location
    return Path.cwd() / 'perch'


@contextmanager
def chromium():
    with sync_playwright() as pw:
        browser = pw.chromium.launch(
            executable_path=os.getenv('PERCH_TEST_BROWSER'),
            args=['--disable-dev-shm-usage'],
        )
        try:
            yield browser
        finally:
            browser.close()


def create_corpus(folder):
    from docx import Document
    from openpyxl import Workbook
    from pptx import Presentation

    policy = [
        '第一条　评审原则',
        '为规范科研项目评审工作，保证评审的科学性、公正性和专业性，制定本办法。项目评审采用专家评审制度。',
        '第二条　评审组织',
        '项目管理部门根据项目所属专业领域，邀请具备相关技术背景和实践经验的专家组成评审组。评审专家应当独立发表意见，并主动说明与申报项目的利益关系。',
        '第三条　评审内容',
        '专家评审主要围绕研究目标、关键技术、实施计划、预期成果及应用前景展开。对项目预算的合理性、实施条件和成果验收标准提出具体意见。',
        '第四条　评审程序',
        '（一）受理项目申报资料，完成形式审查。',
        '（二）确定评审专家名单，分发项目资料。',
        '（三）召开评审会议，组织质询和讨论。',
        '（四）汇总评审意见并形成书面报告。',
        '第五条　材料归档',
        '项目管理部门应当核对评审结果并妥善保管会议纪要、签到表和意见汇总表。',
    ]
    policy.extend([
        '项目完成后，由管理部门汇总技术资料，整理成果清单和项目结题报告，提交验收申请。',
        '第六条　结果反馈',
        '秘书处应当汇总书面意见，在评审结束后五个工作日内将主要结论反馈给项目负责人。',
        '对需要补充材料的项目，应当一次性告知具体要求，并留出合理的修改时间。',
        '第七条　复核申请',
        '项目负责人如对评审结果有异议，可以向项目管理部门提交书面复核申请，并附相关证明材料。',
        '复核内容限于评审程序、资料完整性以及数据核对等事项。复核人员应当与原评审人员保持独立。',
        '第八条　项目跟踪',
        '项目管理部门按季度汇总里程碑完成情况，并对尚未解决的风险逐项确定责任人和处理时限。',
        '项目组应在每个阶段结束时提交执行情况简报，说明任务变更、资金执行和下一阶段安排。',
        '第九条　成果验收',
        '验收时逐项核对任务书约定的技术指标，必要时由第三方出具检测记录并保留相关过程资料。',
        '验收组根据现场核对和答辩情况形成验收意见，记载尚需补充的材料和建议整改期限。',
        '第十条　附则',
        '本办法由项目管理部门负责解释。各单位可结合实际情况制定具体操作流程。'
    ])
    records = [
        ('科研管理/科研项目专家评审管理办法（试行）.docx', policy),
        ('项目验收/专家评审打分汇总表.xlsx', '展品图文布局示例研究'),
        ('会议材料/重大项目立项评审汇报材料.pptx', '项目已通过专家评审。评审组认为技术路线可行，建议进一步明确项目里程碑和交付成果。'),
        ('项目验收/科研项目结题验收工作指引.docx', '验收工作包括成果展示、专家评审和整改复核。项目负责人应在会议召开前完成全部材料准备。'),
        ('科研管理/星橙示例展厅布局管理办法.docx', '根据年度计划，组织专家评审，重点评价各展区的样品陈列方式与导览标识的可读性。'),
        ('会议材料/示例陈列项目实施计划.docx', '本次专家评审将重点核对绘本、海报和样品陈列演示结果，复核展品分类依据及清单。'),
        ('会议材料/项目经费调整说明.docx', '本次调整涉及技术咨询及试验材料费用。'),
        ('科研管理/评价指标体系研究报告.docx', '第二轮专家评审建议将应用效果、持续改进能力和风险控制纳入成果评价指标。'),
        ('项目验收/验收意见归档.docx', '会议纪要、专家评审表及投票记录均须一同归档。'),
        ('会议材料/项目年度工作总结.docx', '各项研发工作按期推进。'),
        ('科研管理/专家评审流程及相关文件汇编_适用于科研项目和重大专项课题的内部评审材料_二〇二六年修订版_征求意见稿.docx', '专家评审办法及配套工作指引详见附件。'),
        ('项目验收/归档材料清单.docx', '提交项目验收前的归档材料清单。'),
    ]
    now = time.time()
    for i, (name, content) in enumerate(records):
        path = folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if path.suffix == '.xlsx':
            doc = Workbook()
            doc.active.title = '咨询项目'
            doc.active.append(['序号', '项目名称', '专家评审结果', '意见汇总'])
            doc.active.append([1, content, '建议通过', '补充典型案例'])
        elif path.suffix == '.pptx':
            doc = Presentation()
            slide = doc.slides.add_slide(doc.slide_layouts[1])
            slide.shapes.title.text = path.stem
            slide.placeholders[1].text = content
        else:
            doc = Document()
            for paragraph in content if isinstance(content, list) else [content]:
                doc.add_paragraph(paragraph)
        doc.save(path)
        stamp = now - 40000 * i
        os.utime(path, (stamp, stamp))
    for subfolder in folder.iterdir():
        os.utime(subfolder, (now - 800000, now - 800000))
    return len(records) + len(list(folder.iterdir()))


class Bridge:
    """Pass real requests through stdin/stdout to the non-Windows Rust adapter."""

    def __init__(self, proc, folder, display_aliases):
        self.proc, self.folder, self.display_aliases = proc, folder, display_aliases

    def request(self, message):
        op = message['op']
        stub = {
            'localCheckStatus': {'running': False},
            'ready': True, 'quick': True, 'clearRecentFolders': True, 'hotkey': True,
            'pickFolder': str(self.folder), 'open': True, 'copy': True, 'hide': True,
            'shortcutInfo': dict(hotkey='DoubleCtrl', registered=True, follow=True, error=''),
        }
        # Linux qa-stdio has no Windows Shell. Keep the generic glyph fallback.
        if op == 'appIcons':
            return {'id': message.get('id'), 'result': [None] * len(message['items'])}
        if op in stub:
            return {'id': message.get('id'), 'result': stub[op]}
        if self.display_aliases and message.get('expectedPath'):
            prefix = 'D:\\办公资料\\'
            if message['expectedPath'].startswith(prefix):
                message['expectedPath'] = str(self.folder / message['expectedPath'][len(prefix):].replace('\\','/'))
        if self.display_aliases and message.get('root'):
            message['root'] = str(self.folder)
        self.proc.stdin.write(json.dumps(message) + '\n')
        self.proc.stdin.flush()
        reply = json.loads(self.proc.stdout.readline())
        assert not reply.get('error'), (op,reply)
        if self.display_aliases and op in ('status', 'search', 'scanResults'):
            rows = reply['result'].get('roots' if op == 'status' else 'items', [])
            for row in rows:
                if row.get('path'):
                    row['path'] = row['path'].replace(str(self.folder), r'D:\办公资料').replace('/', '\\')
        return reply


def audit(page):
    problems = page.evaluate("""async () => {
      // These highlights slide on the next frame. Their pseudo-elements
      // temporarily extend outside the new button during the transition.
      await new Promise(requestAnimationFrame);
      const bars = document.querySelectorAll('.seg,#prefTabs');
      const slides = [...bars].flatMap(el=>el.getAnimations({subtree:true}))
          .filter(a=>a.effect?.pseudoElement==='::after');
      await Promise.allSettled(slides.map(a=>a.finished));
      const issues = [];
      for (const el of document.querySelectorAll('body,main,aside,button,h1,h2,.nav-item,#prefs,.root,#search,.filters,.setting,.shortcutRow,#workspace,#settings')) {
        if (el.offsetWidth && el.scrollWidth > el.clientWidth + 2 && !el.matches('.pathbtn'))
          issues.push([el.tagName, el.id, el.className, el.scrollWidth, el.clientWidth]);
      }
      let bottom = -Infinity;
      for (const el of document.querySelectorAll('.hit')) {
        if (!el.offsetWidth) continue;
        const rect = el.getBoundingClientRect();
        if (rect.top < bottom - .25) issues.push('overlapping results');
        bottom = rect.bottom;
      }
      if (!document.querySelector('#launchQuick svg').getBoundingClientRect().width)
        issues.push('hidden quick launcher');
      return issues;
    }""")
    assert not problems, (page.viewport_size, problems)


def wait_for(page, expr, seconds=12):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if page.evaluate(expr):
            return
        page.wait_for_timeout(60)
    raise AssertionError((expr, page.locator('body').inner_text()[:750]))


def exercise(page, index, adapter, count, output, first):
    errors = []
    page.on('pageerror', lambda exc: errors.append(str(exc)))
    page.expose_function('creRequest', adapter.request)
    page.add_init_script("""window.chrome=window.chrome||{};
    chrome.webview = {
      addEventListener: (_, listener) => window.receive = listener,
      postMessage: async msg => window.receive({data:await window.creRequest(msg)})
    }""")
    page.goto(index.as_uri())
    page.set_default_timeout(7000)

    def nav(name):
        page.click('.nav-item[data-page=' + name + ']')

    def capture(tag):
        audit(page)
        if output and first:
            page.mouse.move(0, 0)
            page.screenshot(path=output / (tag + '.png'))

    if first:
        page.click('#emptyWrap [data-op=add]')
        page.wait_for_selector('.semMode')
        wait_for(page, f'state.files + state.folders === {count}')
        nav('search')
    page.click("[data-op=browseHome]")
    wait_for(page, "!busy && !items.length && $('empty').textContent.includes('近 90 天')")
    page.select_option("#root", index=1)
    wait_for(page, f"items.length === {count} && items.every(x=>!x.launchId) && items.length===document.querySelectorAll('.hit').length")
    capture('files')
    page.fill('#query', 'zjps')
    wait_for(page, "document.querySelectorAll('.hit').length === 3")
    audit(page)
    page.locator('#query').press('Control+f')
    page.wait_for_selector('[data-mode=keyword][aria-pressed=true]')
    page.fill('#query', '专家评审')
    if first:  # Remaining viewports exercise automatic full-text search.
        page.locator('#query').press('Enter')
    wait_for(page, "document.querySelectorAll('.hit').length === 9 && !scan?.active")
    page.locator('.hit').filter(has_text='科研项目专家评审管理办法').first.click()
    capture('fulltext')
    page.click('#next')
    wait_for(page, "document.getElementById('pageNum').innerText.includes('2')")
    page.click('#prev')
    wait_for(page, "document.getElementById('pageNum').innerText.includes('1')")
    if page.is_visible('#backToList'):
        page.click('#backToList')
    page.locator('.hit').filter(has_text='征求意见稿').first.click()
    audit(page)
    for section in ('folders', 'status', 'settings'):
        nav(section)
        audit(page)
    capture('settings')
    if first:
        page.locator('#adaptiveThreads').evaluate("node=>node.checked&&node.click()")
        page.select_option('#threads', '3')
        page.click('#save')
        wait_for(page, "document.querySelector('#toast:not([hidden])')?.textContent.includes('已保存')")
        assert adapter.request({'op': 'status'})['result']['settings']['threads'] == 3
    assert not errors, errors


def main():
    parser = ArgumentParser(description='Test Perch desktop WebView and local Rust adapter')
    parser.add_argument('--project', type=Path, default=find_project())
    parser.add_argument('--output', type=Path, help='Optional output directory for demo captures')
    parser.add_argument('--windows-paths', action='store_true', help='Use simulated D drive labels in demo captures')
    args = parser.parse_args()
    project = args.project.resolve()
    if args.output:
        args.output.mkdir(parents=True, exist_ok=True)
    exe = Path(os.getenv('PERCH_TEST_BIN',project.parent / 'target/release/Perch'))
    if os.name == 'nt' or not exe.is_file():
        parser.error('Build the Linux command-line adapter with cargo build --features qa-stdio --release --locked first.')
    sizes = [(1440, 884, 1), (1278, 792, 1.25), (1065, 660, 1.5), (800, 495, 2), (720, 465, 1), (390, 700, 1)]
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        folder = root / '办公资料'
        count = create_corpus(folder)
        proc = subprocess.Popen([exe, root / 'cache'], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding='utf-8')
        adapter = Bridge(proc, folder, args.windows_paths)
        try:
            with chromium() as browser:
                for i, (w, h, scale) in enumerate(sizes):
                    page = browser.new_page(viewport=dict(width=w, height=h), device_scale_factor=scale)
                    exercise(page, project / 'ui/index.html', adapter, count, args.output, i == 0)
                    page.close()
                    print(f'PASS {w} x {h} @ {scale}')
        finally:
            proc.stdin.close()
            try:
                proc.wait(timeout=12)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            proc.stdout.close()
        assert proc.returncode == 0


if __name__ == '__main__':
    main()
