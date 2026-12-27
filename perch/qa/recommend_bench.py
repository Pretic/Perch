from pathlib import Path
import sqlite3,time, tempfile, subprocess,json,statistics
import sys
if not sys.platform.startswith('linux'):
 raise SystemExit('This test uses the non-GUI Linux test adapter only.')
bin=Path(__file__).resolve().parents[2]/'target/release/Perch'
def launch():
 global proc
 proc=subprocess.Popen([bin,db],stdin=-1,stdout=-1,text=True)
def cmd(op,**kw):
 proc.stdin.write(json.dumps(dict(op=op,**kw),ensure_ascii=False)+'\n')
 proc.stdin.flush()
 a=json.loads(proc.stdout.readline())
 if 'error' in a:raise RuntimeError(a['error'])
 return a['result']
def stop():
 proc.stdin.close()
 proc.wait(5)
def find(q='',kind='',offset=0,limit=5):return cmd('search',q=q,mode='file',kind=kind,offset=offset,limit=limit)
with tempfile.TemporaryDirectory(dir=bin.parent) as d:
 db=Path(d)/'db'
 doc=Path(d)/'资料'
 doc.mkdir()
 launch()
 try:
  cmd('pause',enabled=True)
  s=cmd('status')['settings']
  stop()
  sql=sqlite3.connect(db/'catalog.sqlite3')
  sql.execute('INSERT INTO roots(path) VALUES(?)',(str(doc),))
  periods=[('专家评审','zhuanjiapingshen','zjps'),('年度报告','niandubaogao','ndbg'),('技术方案','jishufangan','jsfa'),('试点应用','shidianyingyong','sdyy'),('项目收尾','xiangmushouwei','xmsw')]
  rows=[]
  for n in range(50000):
   t,py,ab=periods[n%5]
   name=f'{t}-{n:05d}.docx'
   p=doc/name
   if n<20:p.write_bytes(b'sample')
   rows.append((str(doc),str(p),name,'docx','word',time.time_ns(),6,py+str(n),ab+str(n)))
  sql.executemany('INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,?,?,?,?,?,?,?)',rows)
  sql.commit()
  sql.close()
  launch()
  assert cmd('status')['files']==50000
  for q in ['','cmd','专家评审','zjps','设置','方案','XXX']:
   samples=[]
   for i in range(36):
    st=time.perf_counter()
    reply=find(q,limit=36 if q else 5)
    samples.append(1e3*(time.perf_counter()-st))
   print(q or 'empty',reply['total'],'p50(ms)',round(statistics.median(samples),2),'p95(ms)',round(sorted(samples)[33],2))
  for n in [5]*7+[10]*2+[15]:
   reply=cmd('open',entry=True,doc=n+1,expectedPath=rows[n][1])
  assert find()['items'][0]['path']==rows[15][1]
  app=find('powershell')['items'][0]
  cmd('open',launchId=app['launchId'],expectedPath=app['path'])
  assert find()['items'][0]['launchId']==app['launchId']
  assert find('专家评审')['items'][0]['path']==rows[15][1]
  for key in ['smart','recent','frequent','rare','docs','apps']:
   s['ranking']=key
   cmd('settings',settings=s)
   mixed=find()
   assert mixed['ranking']==key
   rows1=find('专家评审',limit=36)
   rows2=find('专家评审',offset=36,limit=36)
   assert not set(x['id'] for x in rows1['items']).intersection(x['id'] for x in rows2['items'])
   print(key,'homepage',[e['name'] for e in mixed['items']])
  stop()
  launch()
  assert cmd('status')['settings']['ranking']=='apps'
  assert find()['items'][0]['launchId']==app['launchId']
  cmd('clearUsage')
  assert find('powershell')['items'][0]['opens']==0
  assert find('专家评审-00015')['items'][0]['opens']==0
  print('PASS restart, history across 50k rows, pages and clear')
 finally:
  if proc.poll() is None:stop()
