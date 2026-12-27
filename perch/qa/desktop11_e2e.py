"""Integration regression. Build the Linux qa-stdio binary, then set PERCH_EXE.
Set PERCH_QWEN_MODEL for additional real embedding coverage. No downloads.
All document data and indexes are synthetic and disposable. No UI/registry or
desktop actions. No subprocesses other than the Linux CLI and its local models.
"""
import contextlib, hashlib, json, os, re, select, sqlite3, subprocess, tempfile, time
from pathlib import Path

base = Path(__file__).resolve().parent
exe = Path(os.getenv("PERCH_EXE",base.parent.parent/'target/release/Perch')).resolve()
embed = Path(os.environ['PERCH_QWEN_MODEL']).resolve() if os.getenv('PERCH_QWEN_MODEL') else None
os.environ.setdefault('PERCH_LLAMA_DIR',str(base/'llm'))
start = time.monotonic()
question = "专家会议预算总计多少元？"
passed = []
def ok(label, **detail):
    passed.append(label)
    print(f'+{time.monotonic()-start:.2f}s {label}',json.dumps(detail,ensure_ascii=False),flush=True)

@contextlib.contextmanager
def adapter(directory):
    proc = subprocess.Popen([exe, directory], cwd=directory.parent, stdin=-1, stdout=-1, text=True,encoding='utf8')
    def call(op, *, reject=False, **args):
        assert proc.poll() is None, proc.returncode
        print(json.dumps(dict(op=op,**args)),file=proc.stdin,flush=True)
        assert select.select([proc.stdout],[],[],225)[0],(op,'timeout')
        line=proc.stdout.readline()
        assert line,(op,'adapter closed',proc.poll())
        message=json.loads(line)
        if reject:
            assert 'error' in message,(op,'unexpected success',str(message)[:300])
            return message['error']
        assert 'error' not in message,(op,message.get('error'))
        return message['result']
    try:yield call
    finally:
        proc.stdin.close()
        try:proc.wait(timeout=12)
        except subprocess.TimeoutExpired:
            proc.terminate();proc.wait(timeout=10)
        assert proc.returncode==0,proc.returncode

def wait(call,predicate,timeout=90):
    limit=time.monotonic()+timeout
    while True:
        s=call('status')
        assert not s['error'] and not s['issues'],(s['error'],call('issues'))
        if predicate(s):return s
        assert time.monotonic()<limit, {k:s[k] for k in ['files','indexed','phase','vectors','target']}
        time.sleep(.12)

def search(call,mode,q,**args):
    result=call('search',mode=mode,q=q,**args)
    limit=time.monotonic()+12
    while result.get('scan') and not result['finished']:
        assert time.monotonic()<limit
        time.sleep(.02)
        result=call('scanResults',scan=result['scan'])
    return result

def integrity(root):
    out=root/'result.json'
    def probe(*args):
        return subprocess.run([exe,'--self-test',*args],cwd=root,stdin=subprocess.DEVNULL,
            capture_output=True,timeout=12,check=False).returncode
    assert probe(out)==0
    data=json.loads(out.read_text())
    assert data['protocol']==1 and data['ok'] and {x['id'] for x in data['checks'] if x['ok']}=={'catalog','search','calc'}
    original=out.read_bytes()
    assert probe(out)!=0 and out.read_bytes()==original
    assert probe(root/'wrong.json')!=0 and not (root/'wrong.json').exists()
    assert probe()!=0
    assert list(root.iterdir())==[out]
    ok('self-test',result=data)

def arithmetic(call):
    probes={'(38+12)×2.5':'125','=2^3^2':'512','0.1+0.2':'0.3','240*15%':'36',
            '1/2':'0.5','(3+5)/2':'4','1m/s转km/h':'3.6 km/h',
            '1mW转W':'0.001 W','1MW转mW':'1000000000 mW','1MW转W':'1000000 W',
            '1MWh转Wh':'1000000 Wh','1mWh转Wh':'0.001 Wh',
            '1MPa转Pa':'1000000 Pa','1mPa转Pa':'0.001 Pa','1mV TO V':'0.001 V',
            '1.2MW转kW':'1200 kW','20千伏转伏':'20000 伏','1GiB to MiB':'1024 MiB',
            '98.6°F转℃':'37 ℃','2024-02-28+2天':'2024-03-01 周五',
            '2024-02-28至2024-03-01':'2 天','2026年12月15日':'2026-12-15 周二'}
    def tools(q):return [x for x in search(call,'file',q)['items'] if x.get('toolId')=='value']
    for q,expected in probes.items():
        got=tools(q)
        assert len(got)==1 and got[0]['name']==expected,(q,got)
    for q in ['2/0','2 3+4','1kg转m','2023-02-29','(2+3','3;4']:
        assert not tools(q),q
    s=call('status')['settings']
    for k,q in [('calc','0.1+0.2'),('convert','20千伏转伏'),('dates','2024-02-28+2天')]:
        call('settings',settings={**s,k:False})
        assert not tools(q),(q,k)
    call('settings',settings=s)
    assert tools('240*15%')
    ok('quick values',valid=len(probes),invalid=6,toggles=3)

def inspect(call,expected):
    data=call('infoSpace')
    assert data['incremental'] is True and len(data['groups'])==6
    assert sum(data['groups'])+data['free']==data['total'],data
    assert data['duplicates']==expected,(data['duplicates'],expected)
    ok('space accounting',**data)

def suite(root):
    integrity(root)
    main=root/'资料 文件'; secondary=root/'其他'
    main.mkdir(); secondary.mkdir()
    data=root/'状态 data'
    report="2026 年专家会议预算总计 28000 元。"
    first=main/'会议预算.txt'; second=main/'会议预算 副本.txt'
    first.write_text(report);second.write_text(report)
    (secondary/'另一份资料.txt').write_text('2025 年专家会议预算总计 18000 元。')
    docs={x:x.read_bytes() for d in (main,secondary) for x in d.iterdir()}
    target=dict(groups=1,copies=1,bytes=len(docs[first]))
    zero=dict(groups=0,copies=0,bytes=0)
    with adapter(data) as call:
        ok('build',version=call('installation')['version'],sha256=hashlib.sha256(exe.read_bytes()).hexdigest())
        inspect(call,zero)
        arithmetic(call)
        for directory in [main,secondary]:
            call('add',path=str(directory))
        wait(call,lambda s:s['files']==3)
        assert not call('askDocs',q=question)['items']
        assert len(search(call,'keyword','专家会议')['items'])==3
        for directory in [main,secondary]:
            call('semantic',path=str(directory),enabled=False,full=True)
        wait(call,lambda s:s['indexed']==3)
        inspect(call,target)
        def ask(**params):return call('askDocs',q=question,root=str(main),kind='text',**params)
        evidence=ask()
        assert evidence['qaMode']=='extract' and {x['text'] for x in evidence['items']}=={report},evidence
        assert '28000' in evidence['answer'] and '[1]' in evidence['answer'],evidence
        passage=evidence['items'][0]
        assert all(Path(x['path']).parent==main for x in evidence['items']),evidence
        assert passage['offset']<=passage['focusOffset']<passage['focusEnd']<=passage['end']
        assert report[passage['focusOffset']:passage['focusEnd']]+' [1]'==evidence['answer']
        assert report in call('chunk',doc=passage['id'],pos=passage['pos'])['text']
        assert not call('askDocs',q=question,kind='excel')['items']
        assert not call('askDocs',q='射电望远镜安装',root=str(main))['items']
        all_years=call('askDocs',q=question)
        assert not all_years['answer'] and all_years['qaState']=='ambiguous',all_years
        call('askDocs',q=' ',reject=True)
        call('askDocs',q='甲'*241,reject=True)
        call('generator',path='retired.gguf',reject=True)
        assert 'chat' not in call('status')
        ok('scope, ambiguity, prompts, removed generation',firstEvidence=passage['text'])
        assert not call('status')['loaded']
        assert search(call,'file','会议预算')['total']==2
        for mode in ['keyword','hybrid']:
            item=search(call,mode,'专家会议',root=str(main))['items']
            assert len(item)==1 and item[0]['copyCount']==1,item
            another=item[0]['copies'][0]
            assert another['path']!=item[0]['path'] and Path(another['path']).parent==main
            assert report in call('chunk',doc=another['id'],pos=0)['text']
        s=call('status')['settings']
        call('settings',settings={**s,'squashDuplicates':False})
        assert len(search(call,'keyword','专家会议',root=str(main))['items'])==2
        call('settings',settings=s)
        ok('merge toggle, preview, search scope')
        if embed:
            assert embed.is_file(),embed
            call('import',path=str(embed))
            call('semantic',path=str(main),enabled=True,deep=False)
            state=wait(call,lambda s:s['vectors']==2 and s['target']==2,150)
            ok('embedding index',model=state['model'],vectors=state['vectors'])
            sem=search(call,'semantic','会议经费',root=str(main))
            assert len(sem['items'])==1 and sem['items'][0]['copyCount']==1,sem
            semantic=ask(semantic=True)
            assert {x['text'] for x in semantic['items']}=={report} and '28000' in semantic['items'][0]['text'],semantic
            assert Path(semantic['items'][0]['path']).parent==main
            assert semantic['qaMode']=='extract' and '[1]' in semantic['answer'] and '28000' in semantic['answer']
            ok('semantic + source extract',items=len(semantic['items']))
        else:
            print('SKIP optional real embedding checks (PERCH_QWEN_MODEL unset)')
        inspect(call,target)
        call('compact',reject=True)
        call('pause',enabled=True);call('compact');inspect(call,target)
        ok('manual compaction')
    with adapter(data) as call:
        status=call('status')
        assert 'chat' not in status and status['paused']
        assert status['vectors']==(2 if embed else 0)
        inspect(call,target)
        call('clearText')
        assert not call('status')['vectors']
        inspect(call,zero)
        assert all(path.read_bytes()==original for path,original in docs.items())
        ok('reopen, reset and original files intact')
    with contextlib.closing(sqlite3.connect((data/'catalog.sqlite3').as_uri()+'?mode=ro',uri=True)) as db:
        assert not list(db.execute('PRAGMA foreign_key_check'))
        assert db.execute('PRAGMA integrity_check').fetchone()==('ok',)
    ok('SQLite integrity')
    print(f'PASS {len(passed)} checks, elapsed {time.monotonic()-start:.2f}s')
if __name__=='__main__':
    with tempfile.TemporaryDirectory(prefix='perch-e2e-') as root:
        suite(Path(root).resolve())
