"""Compare the two Linux test adapters on a fixed synthetic name catalog.

PERCH_OLD=/path/to/old PERCH_NEW=/path/to/new python qa/names14.py
No actual user documents are read. All queries check totals, IDs, order and metadata.
"""
from contextlib import contextmanager
from pathlib import Path
import json
import os
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parents[1]
OLD = Path(os.environ['PERCH_OLD']).resolve()
NEW = Path(os.getenv('PERCH_NEW',HERE.parent/'target/release/Perch')).resolve()
COUNT = int(os.getenv('PERCH_ROWS',50000))
REPS = int(os.getenv('PERCH_REPS',11))
STEMS = [
    ('专家评审','zhuanjiapingshen','zjps'),('年度报告','niandubaogao','ndbg'),
    ('技术方案','jishufangan','jsfa'),('试点应用','shidianyingyong','sdyy'),
    ('项目收尾','xiangmushouwei','xmsw'),('抽检记录','choujianjilu','cjjl'),
    ('安全分析','anquanfenxi','aqfx'),('预算审批','yusuanshenpi','yssp'),
    ('质量控制','zhiliangkongzhi','zlkz'),('验收凭据','yanshoupingju','yspj'),
]
TYPES = [('docx','word'),('pdf','pdf'),('xlsx','excel')]

@contextmanager
def adapter(exe,db):
    with subprocess.Popen([exe, db], cwd=db.parent, text=True, encoding='utf-8',
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as p:
        def ask(op, **args):
            print(json.dumps(dict(op=op,**args),ensure_ascii=False),file=p.stdin,flush=True)
            r=json.loads(p.stdout.readline())
            assert 'result' in r, r
            return r['result']
        try:
            yield ask
        finally:
            p.stdin.close()
            assert p.wait(timeout=25)==0

def fixture(work,db):
    docs=work/'办公资料'
    docs.mkdir()
    with adapter(OLD,db) as ask:
        ask('pause',enabled=True)
        cfg=ask('status')['settings']
        cfg['launcher']=False
        ask('settings',settings=cfg)
    def rows():
        for i in range(COUNT):
            t,py,ab=STEMS[i%len(STEMS)]
            ext,kind=TYPES[i%3]
            name=f'{t}-A{i:06}.{ext}'
            yield (str(docs),str(docs/f'年度 {i//200}'/name),name,ext,kind,
                   1765865000000000000+i,10,py+f'a{i:06}',ab+f'a{i:06}')
    with sqlite3.connect(db/'catalog.sqlite3') as c:
        c.execute('INSERT INTO roots(path) VALUES(?)',(str(docs),))
        c.executemany('INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,?,?,?,?,?,?,?)',rows())
    c.close()

def compare():
    assert sys.platform.startswith('linux')
    with tempfile.TemporaryDirectory() as t:
        work=Path(t);db=work/'old';db2=work/'new'
        fixture(work,db)
        shutil.copytree(db,db2)
        with adapter(OLD,db) as old,adapter(NEW,db2) as new:
            print('rows',COUNT,'runs after 1 warmup',REPS)
            for call in (old,new):
                print(call('installation')['version'])
                assert call('status')['files']==COUNT
            elapsed={}
            def pair(q,tag='',**args):
                r=[]
                for call in (old,new):
                    start=time.perf_counter_ns()
                    x=call('search',mode='file',q=q,limit=36,**args)
                    dt=(time.perf_counter_ns()-start)/1e6
                    if tag:elapsed.setdefault((tag,call),[]).append(dt)
                    x.pop('ms',None)
                    r.append(x)
                assert r[0]==r[1],(q,args,str(r[0])[:245],str(r[1])[:245])
                return r[1]['total']
            for i in range(REPS+1):
                for q,tag,args in [
                    ('专家','CJK fresh',{}),
                    ('专家评','CJK refine',{}),
                    ('专家评审','CJK refine',{}),
                    ('专家评审','CJK repeat',{}),
                    ('专家评审','CJK page 2',{'offset':36}),
                    ('zj','Pinyin fresh',{}),
                    ('zjp','Pinyin refine',{}),
                    ('zjps','Pinyin refine',{}),
                    ('zjps','Pinyin repeat',{}),
                    ('技术','Scoped fresh',{'ext':'docx'}),
                    ('技术方案','Scoped refine',{'ext':'docx'}),
                    ('年度报告 102','Multiword',{}),
                    (f'审-A{10000+i:06}','Mixed ID',{}),
                    (f'unknown{10000+i}','ASCII missing',{}),
                ]:
                    pair(q,tag if i else '',**args)
            print('label | median old, new | nearest rank P95 old, new (ms)')
            for tag in dict.fromkeys(k[0] for k in elapsed):
                x,y=[elapsed[tag,c] for c in (old,new)]
                print(tag,*(round(n,3) for n in [statistics.median(x),statistics.median(y),sorted(x)[int(.95*len(x)-1e-8)],sorted(y)[int(.95*len(y)-1e-8)]]))
            for q in ('a','an','ang','被排除','年度','年','a000','A000','a0001','"zj"','zjps','z','zj','zjps','j','ji','jishu','jiSHU','专家 102','!项目','path:年度','*.pdf','ext:pdf','A','A0','A00','a000','0','0A','docx','DOCX'):
                pair(q)
            # Changing the scope must not reuse a narrower previous candidate set.
            for args in ({'kind':'word'},{'kind':'pdf'},{'root':'not registered'},{'ext':'pdf'},{}):
                pair('专家',**args)
                pair('专家评审',**args)
            before=pair('专家')
            for path in (db,db2):
                with sqlite3.connect(path/'catalog.sqlite3') as c:
                    assert c.execute('DELETE FROM entries WHERE id=1').rowcount==1
                c.close()
            assert pair('专家')==before-1
            print('PASS identical full results, paging, backspace, filtering and external invalidation')
if __name__=='__main__':
    compare()
