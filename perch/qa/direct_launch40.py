"""Direct launch integration with the Linux Rust QA host and a real Chromium page.
Use non-executable marker files. No Windows shell is invoked here.
Build cargo build --locked --features qa-stdio. Use PERCH_TEST_BIN to
override the binary, PERCH_TEST_BROWSER to point to Chromium, and
PERCH_TEST_PARENT to specify a writable directory outside temp/download/
backup trees (Perch deliberately lowers the priority of programs there).
"""
import tempfile,json,subprocess,time,sys,os,sqlite3
from pathlib import Path
from main_ui import chromium,Bridge,wait_for
base=Path(__file__).resolve().parents[1]
ui=base/'ui/quick.html'
binary=Path(os.getenv('PERCH_TEST_BIN',base.parent/'target/debug/Perch')).resolve()
if not sys.platform.startswith('linux'):
 raise SystemExit('This test requires the Linux qa-stdio host.')
with tempfile.TemporaryDirectory(dir=Path(os.getenv('PERCH_TEST_PARENT',Path.home())).resolve(),prefix='qa-') as d:
 tmp=Path(d)
 root=tmp/'DemoApps/Telegram Portable-x64.1.0.0'
 root.mkdir(parents=True)
 path=root/'Telegram.exe'
 path.write_bytes(b'not a program; offline UI test fixture')
 (root/'Telegram.docx').write_bytes(b'placeholder')
 (root/'Telegram.cmd').write_bytes(b'placeholder')
 (root/'Telegram Helper.EXE').write_bytes(b'placeholder')
 proc=subprocess.Popen([binary,tmp/'index'],stdin=-1,stdout=-1,text=True)
 try:
  bridge=Bridge(proc,root,False)
  opens=[]
  errors=[]
  def host(m):
   op=m['op']
   if op in ('fit','main','go','ready','topmost','hide','resume','forgetResume'):
    return dict(id=m.get('id'),result=True)
   if op=='open':
    proc.stdin.write(json.dumps(dict(m,_popup=True))+'\n')
    proc.stdin.flush()
    response=json.loads(proc.stdout.readline())
    opens.append((m,response))
    return response
   return bridge.request(dict(m,_popup=True))
  host(dict(op='add',path=str(root)))
  for _ in range(200):
   s=host(dict(op='status'))['result']
   if s['files']==4:break
   time.sleep(.1)
  assert s['files']==4,s['files']
  with chromium() as b:
   p=b.new_page(viewport=dict(width=680,height=460))
   p.set_default_timeout(8000)
   p.on('pageerror',lambda e:errors.append(str(e)))
   p.expose_function('host',host)
   p.add_init_script("""window.chrome=window.chrome||{};chrome.webview={addEventListener:(_,fn)=>window.receive=fn,postMessage:async req=>window.receive({data:await host(req)})}""")
   p.goto(ui.as_uri())
   def show(direct=False):
    p.evaluate("""on=>window.receive({data:{event:'show',mode:'quick',pMode:on,folders:[],hotkey:'DoubleCtrl'}})""",direct)
    wait_for(p,"!pending && (direct || recentOnly)")
   def opens_for_path():
    with sqlite3.connect(tmp/'index/catalog.sqlite3') as c:
     return c.execute('SELECT opens FROM entries WHERE path=?',[str(path)]).fetchone()[0]
   for i,key in enumerate(['Control+Enter','Enter','Control+1','Enter']):
    show(i==3)
    p.fill('#query','tele')
    wait_for(p,"!pending && term==='tele' && rows.length>=1")
    items=p.evaluate("rows.map(x=>[x.name,x.canRunExe])")
    print('tele',items,flush=True)
    assert items[0]==['Telegram.exe',True],items
    assert len(opens)==i
    p.keyboard.press(key)
    wait_for(p,'!opening')
    p.wait_for_timeout(50)
    assert not p.locator('dialog[open]').count()
    assert len(opens)==i+1,opens
    req,resp=opens[-1]
    assert resp.get('result')==True and req['expectedPath']==str(path),opens[-1]
    assert req.get('runExe',False)==(i>0) and req['reveal']==(i==0)
    assert opens_for_path()==i,opens_for_path()
   show()
   assert p.evaluate("rows[0]?.name")==path.name
   p.keyboard.press('Enter')
   wait_for(p,'!opening')
   p.wait_for_timeout(50)
   assert len(opens)==5 and opens_for_path()==4 and not errors,(opens,errors)
   print('PASS. Rust index + UI + open checks + SQLite usage, tele, Ctrl+Enter, Enter, Ctrl+1, P mode, recent item. No Windows shell.')
 finally:
  proc.stdin.close();proc.wait(timeout=15)
