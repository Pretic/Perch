"""Status cost on a private synthetic catalogue. Linux CLI only, or --ui for browser fixtures.

Run PERCH_EXE=target/release/Perch python qa/resident14.py, then repeat with
the baseline binary. Numbers include request serialization and pipe transfer.
The synthetic catalogue has no corresponding files and is deliberately paused.
"""
from contextlib import closing
import sqlite3
import statistics
import sys
import tempfile
import time
from pathlib import Path

def backend():
    from desktop11_e2e import adapter
    n=100_000
    with tempfile.TemporaryDirectory() as root:
        db=Path(root)/'index'
        folder=str(Path(root)/'synthetic')
        with adapter(db) as run:
            run('pause',enabled=True)
            print('version',run('installation')['version'],flush=True)
        with closing(sqlite3.connect(db/'catalog.sqlite3')) as con:
            con.execute("INSERT INTO roots(path) VALUES(?)",(folder,))
            con.execute("INSERT INTO active(root) VALUES(?)",(folder,))
            con.execute("""WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<?)
                        INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
                        SELECT ?2,?2 || '/' || i,'模拟技术材料' || i,'txt',case when i%20=0 then 'folder' else 'text' end,
                        1,60,'','' FROM seq""",(n,folder))
            con.execute("""INSERT INTO docs(root,path,name,ext,kind,mt,sz,n,err)
                        SELECT root,path,name,ext,kind,mt,sz,8,'' FROM entries WHERE id%5=1""")
            con.commit()
            with adapter(db) as run:
                def probe():
                    t=time.perf_counter()
                    s=run('status')
                    elapsed=(time.perf_counter()-t)*1e3
                    assert s['paused'] and s['folders']==n//20 and s['files']==n-n//20, s
                    assert s['indexed']==n//5 and s['chunks']==8*n//5
                    return elapsed,s
                start,one=probe()
                warm=[probe()[0] for _ in range(25)]
                print('ms: first %.3f, warm median %.3f, p95 %.3f'%(start,statistics.median(warm),sorted(warm)[23]),flush=True)
                # A writer other than the status reader must invalidate any cached counters.
                cold=[]
                for i in range(1,6):
                    con.execute('UPDATE docs SET err=? WHERE rowid=?',('error',i))
                    con.commit()
                    elapsed,current=probe()
                    assert current['issues']==one['issues']+i
                    cold.append(elapsed)
                    assert probe()[1]['issues']==current['issues']
                print('after commit median %.3f ms'%statistics.median(cold),flush=True)
                # No transaction survives an idle response; WAL can be checkpointed.
                assert con.execute('PRAGMA wal_checkpoint(TRUNCATE)').fetchone()[0]==0
                assert probe()[1]['issues']==current['issues']
                # Uncommitted pages must not leak. Committed changes to both
                # entry counts and masks have to appear in a single response.
                con.execute("UPDATE entries SET kind='folder' WHERE id=2")
                assert probe()[1]['issues']==current['issues']
                con.execute("DELETE FROM active WHERE root=?",(folder,))
                con.execute("DELETE FROM body_ext WHERE ext='txt'")
                con.commit()
                updated=run('status')
                assert updated['files']==n-n//20-1 and updated['folders']==n//20+1
                assert updated['roots'][0]['full'] is False and updated['indexed']==0
                assert updated['chunks']==0 and updated['issues']==0
                print('PASS committed counts, masks, repeated reads and WAL checkpoint')


def browser():
    from main_protocol import BRIDGE
    from main_ui import chromium
    html=Path(__file__).resolve().parents[1]/'ui/index.html'
    with chromium() as b:
        p=b.new_page(viewport=dict(width=1240,height=820))
        p.set_default_timeout(4000)
        p.add_init_script(BRIDGE)
        p.goto(html.as_uri())
        p.wait_for_selector('#list .hit')
        redraws=p.evaluate("""async()=>{
          let count=0;
          const prev=applyStatus;
          applyStatus=data=>{count++;prev(data)};
          await refresh();
          await refresh(true);
          const unchanged=count;
          await refresh();
          const explicit=count;
          const prior=ask;
          ask=async(op,args)=>op==='status'?{...await prior(op,args),files:57}:prior(op,args);
          await refresh(true);
          ask=prior;
          applyStatus=prev;
          return [unchanged,explicit,count];
        }""")
        assert redraws==[1,2,3],redraws
        requests=p.evaluate("""async()=>{
          const counters={status:0,scanResults:0};
          const prior=ask;
          ask=(op,args)=>{
            if(op in counters)counters[op]++;
            if(op==='scanResults')return new Promise(()=>{});
            return prior(op,args);
          };
          function hide(value){
            Object.defineProperty(document,'hidden',{configurable:true,value});
            document.dispatchEvent(new Event('visibilitychange'));
          }
          scan={id:123,active:true};
          scanTimer=setTimeout(()=>pollScan(),100);
          hide(true);
          await refresh();
          await pollScan();
          const hidden={...counters};
          hide(false);
          return [hidden,counters];
        }""")
        assert requests==[dict(status=0,scanResults=0),dict(status=1,scanResults=1)],requests
        p.close()
        panel=BRIDGE.replace('let result = true;',"""let result = true;
          if(msg.op==='panelInit')result={kind:'ocr'};""")
        p=b.new_page()
        p.set_default_timeout(4000)
        p.evaluate(panel)
        p.set_content(html.read_text().replace('<head>','<head><meta name="perch-panel" content="1">'))
        p.wait_for_selector('.studioOcr')
        assert p.evaluate("""()=>{
          document.dispatchEvent(new Event('visibilitychange'));
          return !req.some(x=>x.op==='status');
        }""")
        p.close()
        print('PASS unchanged, explicit, changed, hidden, resumed and independent pane')


if __name__=='__main__':
    if '--ui' in sys.argv:browser()
    else:backend()
