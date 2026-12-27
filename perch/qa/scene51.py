"""Linux only. Build with --features qa-stdio and set PERCH_EXE.
Exercises real app requests, persisted profile, preferences, and both private
and ordinary opens. No desktop action, personal files, or simulated clock.
"""
import json, os, sys, tempfile, sqlite3, time
from pathlib import Path
from desktop11_e2e import adapter, search, wait

def check(root):
    docs=root/'客户项目'
    profile=root/'profile'
    q='安全评价报告'
    count=0
    for i in range(1,81):
        job=docs/f"供电工程{i:03}"
        for part,names in [('研究报告',[q+'.txt',q+'2025.txt',q+'.md']),
                           ('统计数据',['进度.txt','工期.txt','联系单.txt','计划表.txt'])]:
            (job/part).mkdir(parents=True)
            for name in names:
                p=job/part/name
                p.write_text('模拟资料',encoding='utf8')
                os.utime(p,(1720000000+i,1720000000+i))
                count+=1
    def hits(call,word,**kw):
        out=search(call,'file',word,limit=32,**kw)
        return out['items']
    def use(call,word,project=None,**kw):
        rows=hits(call,word)
        row=rows[0] if not project and rows else None
        if project:
            for off in range(0,256,32):
                if off:
                    rows=hits(call,word,offset=off)
                row=next((r for r in rows if ('/'+project+'/') in r['path']),None)
                if row or not rows:break
        assert row,(word,project)
        attrs={k:row[k] for k in ('choiceBase','choiceSeen','choiceWithoutProject','choiceSignal') if k in row}
        call("open",mode="file",entry=True,doc=row["id"],expectedPath=row["path"],rankQuery=word,**attrs,**kw)
        return row
    def assert_only_explicit(call, project):
        for w,extra in [(q+'2025',{}),(q+' '+project,{}),('"'+q+'"',{}),(q,{'ext':'md'})]:
            rows=hits(call,w,**extra)
            assert rows and not any(x.get('projectMatch') or 'choiceSignal' in x for x in rows),(w,rows[:1])
            if extra:assert all(x['ext']=='md' for x in rows)
            elif '2025' in w:assert all('2025' in x['name'] for x in rows)
            elif project in w:assert all(project in x['path'] for x in rows)
    with adapter(profile) as call:
        call('add',path=str(docs))
        wait(call,lambda s:s['files']>=count)
        call('pause',enabled=True)
        settings=call('status')['settings']
        settings.update(launcher=False,measureChoices=True,learnChoices=True,ranking='smart')
        call('settings',settings=settings)
        cold=hits(call,q)
        original=cold[0]['path']
        project='供电工程001' if '供电工程001' not in original else '供电工程002'
        other='供电工程080' if '供电工程080' not in original else '供电工程079'
        assert all(project not in row['path'] for row in cold)
        use(call,'进度',project)
        use(call,'工期',project)
        warm=hits(call,q)
        assert project in warm[0]['path'] and warm[0]['choiceSignal']==2,warm[:1]
        assert warm[0]['choiceWithoutProject']>1
        assert_only_explicit(call,other)
        assert hits(call,q,private=True)[0]['path']==original
        before=call('choiceStats')
        use(call,q,private=True)
        use(call,q,reveal=True)
        assert call('choiceStats')==before
        use(call,'联系单',other)
        assert 'choiceSignal' not in hits(call,q)[0]
        use(call,'计划表',project)
        back=hits(call,q)
        # The interrupted state only promotes actual recent directories.
        assert back[0].get('choiceSignal')==3,back[:1]
        use(call,'联系单',project)
        warm=hits(call,q)
        assert project in warm[0]['path'],warm[:1]
        hit=use(call,q)
        stats=call('choiceStats')
        assert stats['scenes']['work']['first']>=1,stats
        assert project not in json.dumps(stats,ensure_ascii=False)
        settings.update(learnChoices=False)
        call('settings',settings=settings)
        assert all('choiceSignal' not in x and 'choiceSeen' not in x for x in hits(call,q))
        use(call,'计划表',other)
        assert call('choiceStats')==stats
        settings.update(learnChoices=True)
        call('settings',settings=settings)
    with adapter(profile) as call:
        assert call('choiceStats')==stats
        assert hits(call,q)[0]['path']==hit['path']
        call('clearChoices')
        stats=call('choiceStats')
        assert stats['opens']==0 and 'scenes' not in stats
        assert 'choiceSignal' not in hits(call,q)[0]
    with sqlite3.connect((profile/'catalog.sqlite3').as_uri()+'?mode=ro',uri=True) as db:
        for table in ['rank_preferences','rank_prefix','rank_memory','rank_salt']:
            assert db.execute('select count(*) from '+table).fetchone()[0]==0
        assert db.execute("select count(*) from entries where opens>0").fetchone()[0]>0
        assert db.execute("pragma integrity_check").fetchone()[0]=="ok"
    print("PASS",count,"files: beyond first 32, cross-folder, gap, term, private, reveal, filters, toggle, restart, erase, integrity")
if __name__=='__main__':
    assert sys.platform.startswith('linux')
    with tempfile.TemporaryDirectory(prefix="perch-scenetests-") as work:
        check(Path(work).resolve())

