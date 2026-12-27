"""Real Qwen comparison. Optional PERCH_OLD must point to a Linux baseline with the same test protocol."""
import json, os, tempfile, time
from pathlib import Path
from openpyxl import Workbook
from dedup import run, EXE, OLD
model=Path(os.environ.get('PERCH_QWEN_MODEL','modeldev/Qwen3-Embedding-0.6B-Q8_0.gguf')).resolve()
def exercise(exe,catalog,folder,legacy):
    with run(catalog,exe) as call:
        call('add',path=str(folder))
        call('import',path=str(model))
        call('semantic',path=str(folder),enabled=True,deep=False)
        deadline=time.time()+130
        while True:
            s=call('status')
            if s['vectors']==s['target']==8:break
            assert time.time()<deadline,s
            time.sleep(.08)
        call('unload')
        assert not call('status')['loaded']
        def search(q,mode='hybrid',**kw):
            return call('search',q=q,mode=mode,**kw)['items']
        short=search('测试')
        print('old' if legacy else 'new','测试',[(r['name'],r['source']) for r in short],flush=True)
        if legacy:return
        assert not call('status')['loaded']
        assert len(short)==4 and all('测试' in (x['name']+'\n'+x['text']) for x in short),short
        assert {x['matchType'] for x in short}=={'name','both','body'}
        assert next(x for x in short if x['name']=='工作记录.txt')['pos']>0
        assert not search('未中')
        assert len(search('测试',kind='excel'))==0
        assert len(search('系统测试',literalOnly=True))==3
        assert not call('status')['loaded']
        r=search('系统测试')
        print('new 系统测试', [(x['name'],x['matchType']) for x in r])
        assert all(x['matchType']!='semantic' for x in r[:3]) and len(r)>3
        assert all(x['matchType']=='semantic' for x in r[3:])
        assert next(x for x in r if x['name']=='工作记录.txt')['pos']>0
        assert call('status')['loaded'] and search('测试','semantic')
        print('PASS original evidence and order, late chunk, model skipped on short and strict, pure semantic')
with tempfile.TemporaryDirectory() as d:
    root=Path(d).resolve()
    docs=root/'资料';docs.mkdir()
    for city in ['酒泉','武威','天水']:
        b=Workbook()
        b.active.append(['单位名称',city+'（模拟）'])
        b.active.append(['测算时点','2026-10-28'])
        b.active.append(['管理承载率','97.1'])
        b.save(docs/(city+'公司_上报_模拟.xlsx'))
    for name,body in [('系统测试说明.md','# 系统测试记录\n已核对。'),('工作记录.txt','项目负责人确认人员安排与实施计划。\n'*140+'已完成系统测试，交付项目组复核。'),('接口测试.txt','接口正常。'),('系统测试要求.txt','验收与复核。'),('技术指标.txt','测算结果，试运行期间核对。')]:
        (docs/name).write_text(body,encoding='utf8')
    if OLD:exercise(OLD,root/'old',docs,True)
    exercise(EXE,root/'new',docs,False)
