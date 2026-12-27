"""Compare real Rust output and the exported statistics contract on synthetic documents.
The Windows picker is simulated. Run from the project root.
"""
from local43 import STUB
from main_ui import chromium,find_project,wait_for
import json, subprocess,os

project=find_project().resolve()
root=project.parent
source=(project/'src/platform/windows/shell.rs').read_text(encoding='utf-8')
part=source.split('unsafe fn confirm_check(',1)[1].split('unsafe fn handle_request(',1)[0]
assert 'MessageBoxW' not in part and part.count('pick(self.hwnd')==1
assert 'Visit::new(folder.into())' in part and 'request[' not in part
assert 'visit.launch(self.app.clone())' in source
def fixtures(args,prefix,n):
    p=subprocess.run(args,cwd=root,env=dict(os.environ,PERCH_SYNTHETIC_UI='1'),
        encoding='utf-8',stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
    if p.returncode:print(p.stdout[-1900:])
    p.check_returncode()
    results=[json.loads(line.split(prefix,1)[1]) for line in p.stdout.splitlines() if prefix in line]
    assert len(results)==n
    return results

cases=fixtures(['cargo','test','--locked','--lib','-p','perch-desktop',
    'mixed_office_report_for_ui','--','--nocapture'],'FIXTURE46 ',1)
with chromium() as browser:
    p=browser.new_page(viewport=dict(width=900,height=640),locale='zh-CN')
    p.set_default_timeout(6500)
    p.add_init_script(STUB)
    errors=[]
    p.on('pageerror',lambda e:errors.append(str(e)))
    p.goto((project/'ui/index.html').as_uri())
    wait_for(p,'!!state && !!state.roots.length')
    p.evaluate("clearTimeout(pollTimer);changePage('settings');setTab('enhance')")
    p.evaluate("receive({data:{event:'localCheck'}})")
    wait_for(p,"window.calls43.some(e=>e.op==='localCheckRun'&&!Object.hasOwn(e,'model')&&e.fromScript)")
    p.evaluate('v=>{window.job43={running:false,latest:v};receive({data:{event:"localCheck"}})}',cases[0]['result'])
    wait_for(p,"$('checkStatus').textContent.includes('定位核验 6 / 6')")
    assert p.is_visible('#checkFolder') and not errors
    import hashlib
    for c in cases:
        j=c["result"]
        assert json.loads(c["written"])==j["report"]
        assert j["report"]["perchVersion"]=="1.0.1"
        assert j["file"].startswith("Perch-QA-v1.0.1-")
        assert j["file"].endswith("-"+hashlib.sha256(c["written"].encode()).hexdigest()[:16]+".json")
        assert not any(t in c["written"] for t in ["98765台","模型名称","会议记录","季度办公","归档材料"])
    assert not errors, errors
print("PASS synthetic office report, background status and privacy")
