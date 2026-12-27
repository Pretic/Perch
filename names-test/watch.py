from pathlib import Path
import tempfile,os,sys,time,json,subprocess,shutil,sqlite3
exe=Path('target/release/Perch')
d=Path(tempfile.mkdtemp(dir='names-test')).resolve()
docs=d/'资料';data=d/'index';docs.mkdir()
def launch():return subprocess.Popen([exe,data],stdin=-1,stdout=-1,text=True)
p=launch()
def call(op,**kw):
 p.stdin.write(json.dumps(dict(op=op,**kw))+'\n');p.stdin.flush()
 r=json.loads(p.stdout.readline())
 if 'error' in r:raise RuntimeError(r)
 return r['result']
def until(fn,limit=8):
 t=time.time()
 while 1:
  s=call('status')
  if fn(s):return s
  if s['error'] or time.time()-t>limit:raise Exception(s)
  time.sleep(.15)
def search(q,mode='file'):return call('search',q=q,mode=mode,persistent=True)['items']
def finish():
 p.stdin.close()
 p.wait(30)
try:
 for x in ['profile/Default/Local Storage','node_modules','release-verification-1.6.1','dist','target','.git','__pycache__','.hidden']:
  (docs/x).mkdir(parents=True)
  (docs/x/'杂项.txt').write_text('排除演示')
 x=docs/'规划_新%t.2027'
 y=docs/'规划_新%t.2027b'
 x.mkdir();y.mkdir()
 (x/'a.txt').write_text('规划文件内容一')
 (x/'b.txt').write_text('规划文件内容二')
 (y/'c.txt').write_text('规划文件内容三')
 (docs/'历史构建').mkdir()
 (docs/'历史构建'/'old.txt').write_text('规划文件副本')
 (docs/'readme').write_text('普通无后缀名')
 (docs/'采购.json').write_text('{"year":"2024"}')
 (docs/'logo.png').write_text('mock')
 call('add',path=str(docs))
 s=until(lambda s:s['files']==7)
 print('first',s,flush=True)
 assert s['folders']==3 and s['indexed']==0 and s['issues']==0
 assert not search('排除演示','keyword')
 assert search('old.txt') and search('采购') and search('readme') and search('logo.')
 call('semantic',path=str(docs),enabled=False,full=True)
 s=until(lambda s:s['indexed']==3)
 assert len(search('规划文件','keyword'))==3
 print('fulltext',flush=True)
 # Dirty subtree move; sibling prefix is intentionally similar.
 z=docs/'规划_新%.2028'
 x.rename(z)
 s=until(lambda s:s['folders']==3 and s['files']==7 and len(search('path:2028'))==3)
 assert len(search('规划文件','keyword'))==3
 print('rename',flush=True)
 # Name metadata should survive modification.
 item=search('c.txt')[0]
 db=sqlite3.connect(data/'catalog.sqlite3')
 db.execute('UPDATE entries SET opens=7 WHERE id=?',[item['id']])
 db.commit()
 (y/'c.txt').write_text('新增替换计划')
 s=until(lambda s:search('替换计划','keyword'))
 assert db.execute('SELECT opens FROM entries WHERE id=?',[item['id']]).fetchone()==(7,)
 print('modify',flush=True)
 shutil.rmtree(z)
 s=until(lambda s:s['folders']==2 and s['files']==5 and s['indexed']==1)
 print('delete',flush=True)
 # Hidden ancestor's events should not bypass filtering.
 (docs/'.hidden'/'ignore.txt').write_text('不应收录隐藏文件')
 time.sleep(2)
 assert not search('ignore.txt'),search('ignore.txt')
 print('hidden',flush=True)
 finish()
 db.close()
finally:
 if p.poll() is None:finish()
 shutil.rmtree(d)
