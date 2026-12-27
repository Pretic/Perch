"""Check profile stability. Test two Linux qa-stdio builds; never launches Windows apps."""
from pathlib import Path
from tempfile import TemporaryDirectory
import os,sys,sqlite3
from contextlib import closing
import desktop11_e2e as host

assert sys.platform.startswith('linux')
def snapshot():
    with closing(sqlite3.connect((db/'catalog.sqlite3').as_uri()+'?mode=ro',uri=True)) as con:
        assert con.execute('PRAGMA integrity_check').fetchall()==[('ok',)]
        assert con.execute('PRAGMA user_version').fetchall()==[(26,)]
        return [con.execute(q).fetchall() for q in ('select id,path,opens,last_open from entries order by id',
               'select id,path,n from docs order by id','select * from rank_preferences order by 1,2',
               'select * from rank_memory order by 1,2','select * from rank_prefix order by 1,2')]

old=Path(os.environ.get('PERCH_OLD_BIN',os.environ['PERCH_TEST_BIN'])).resolve(strict=True)
new=Path(os.environ['PERCH_TEST_BIN']).resolve(strict=True)
with TemporaryDirectory(dir=Path(os.environ.get('PERCH_TEST_PARENT',Path.cwd())).resolve(),prefix='upgrade-') as tmp:
    root=Path(tmp)/'Tools'
    db=Path(tmp)/'Profile'
    app=root/'Portable-x64'/'Telegram.exe'
    docs=[root/f'项目{i}'/f'审查报告{i}.txt' for i in range(12)]
    for i,d in enumerate(docs):
        d.parent.mkdir(parents=True)
        d.write_text('本机升级抽测，断路器试验记录。序列号 QH-%04d。'%i,encoding='utf-8')
    noise=[app,root/'Copy'/'Telegram.exe']
    for n in range(32):
        folder=root/f'bundle-{n}'
        (folder/'t').mkdir(parents=True)
        noise.extend(folder/s for s in ('t.smali','te.pak','tel.smali'))
    for p in noise:
        p.parent.mkdir(exist_ok=True,parents=True)
        p.write_bytes(b'not executable')
    before={p:p.read_bytes() for p in docs+noise}
    for n,exe in enumerate([old,new,new]):
        host.exe=exe
        with host.adapter(db) as ask:
            version=ask('installation')['version']
            if not n:
                prior=version
                assert prior
            else:
                assert version=='1.0.1'
            if not n:
                ask('add',path=str(root))
                ask('semantic',path=str(root),enabled=False,full=True)
                cfg=ask('status')['settings']
                cfg.update(windowsRecent=False,resumeMinutes=0,homeResults=True)
                ask('settings',settings=cfg)
            host.wait(ask,lambda s:s['files']==len(before) and s['indexed']>=len(docs),timeout=30)
            def search(q):
                return host.search(ask,'file',q,_popup=True,limit=36)
            if not n:
                target=next(x for x in search('telegram')['items'] if x['path']==str(app))
                for _ in range(5):
                    ask('open',entry=True,reveal=False,doc=abs(target['id']),expectedPath=str(app),rankQuery='telegram',runExe=True,_popup=True)
            results=[search(q) for q in ('t','te','tel','tele')]
            names=[r['items'][0]['name'] for r in results]
            counts=[r['total'] for r in results]
            home=ask('search',mode='file',q='')['total']
            full=host.search(ask,'keyword','断路器试验记录')
            hits=sorted((x['path'],x['id']) for x in full['items'])
            assert len(hits)==len(docs),len(hits)
            print(version,'first',names,'total',counts,'empty',home,'fulltext',len(hits))
            if n:
                assert ask('status')['settings']==cfg
                assert (counts,hits)==expected
                assert all(r['items'][0]['path']==str(app) for r in results)
                assert home==1
            else:
                expected=(counts,hits)
        if not n:
            baseline=snapshot()
        else:
            assert snapshot()==baseline
        assert before=={p:p.read_bytes() for p in docs+noise}
    print(f'PASS real {prior} -> {version} -> {version} profiles, settings, ranks, file IDs, usage, documents, SQLite, untouched inputs')
