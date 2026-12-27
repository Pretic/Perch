// Run with node scripts/test_rank_ui.js. No browser, IPC or OS launches.
// Exercise the actual WebView functions with an in-memory request/response bridge.
const {readFileSync}=require('node:fs');
const {join}=require('node:path');
const vm=require('node:vm');
const assert=require('node:assert/strict');
const read=name=>readFileSync(join(__dirname,'../perch/ui/'+name+'.html'),'utf8').split('<script>')[1].split('</script>')[0];
function load(quick){
 const code=read(quick?'quick':'index');
 new vm.Script(code);
 const part=(from,to)=>{const i=code.indexOf(from),j=code.indexOf(to,i+1);assert.ok(i>=0&&j>i,from);return code.slice(i,j)};
 const q={value:'管理'},nodes={query:q},$=id=>nodes[id]??={value:''};
 const calls=[],timers=new Map(),replies=[];
 const noop=()=>{},env={$,q,calls,timers,replies,type:{},typeFilter:{},state:{settings:{},roots:[{}]},page:'search',
  active:true,mode:'file',offset:0,pending:false,selected:0,chosen:quick?0:null,term:'',rows:[],items:[],
  document:{hasFocus:()=>true,querySelector:()=>null,activeElement:q},follow:false,filter:'',trail:[],allowApps:true,
  privacy:false,opening:false,restored:false,epoch:0,cycle:0,searchId:0,limit:36,pageSize:60,task:null,working:false,
  composing:false,scan:null,ranking:'smart',pendingRow:0,pendingOpen:null,afterSearch:null,
  fmt:String,text:noop,show:noop,empty:noop,notice:noop,enableActions:noop,loading:noop,hide:noop,forgetResume:noop,snapshot:noop,
  warn:e=>{throw e},fail:e=>{throw e},blank:()=>false,quietHome:()=>false,scopeDisabled:()=>false,
  localPlayer:{accepts:()=>false,release:noop},confirmAction:()=>assert.fail('Unexpected confirmation'),
  ask:async(op,arg)=>{calls.push({op,...arg});return op==='search'?replies.shift():true},
  clearTimeout:id=>timers.delete(id),setTimeout:fn=>{timers.set(fn,fn);return fn},
  invalidate:()=>{env.searchId++;env.pendingOpen=null},cancel:()=>{timers.delete(env.catalogTimer);env.epoch++;env.afterSearch=null;env.pending=false},
  showRows:rows=>{env.rows=rows;env.chosen=0},present:data=>{env.items=data.items;env.chosen=data.items[0]}};
 const script=quick?
  part('const isLaunch=','function typeScope(')+part('async function search(from=','function promptText(')+part('function plainRankQuery(','async function expand('):
  part('const appItem=','function lastUsed(')+part('const isEntry=','const formats=')+
  part('async function search(offset=','function flip(')+part('function plainRankQuery(',"$('open').onclick=");
 vm.runInNewContext(script,env);
 return env;
}
async function suite(quick){
 const e=load(quick),open=reveal=>quick?e.open(e.rows[e.chosen],reveal):e.openFile(reveal);
 const hit={id:4,name:'管理.docx',path:'D:\\管理.docx',ext:'docx'},app={id:-2,path:'D:\\App.exe',launchId:'catalog'};
 const feed=(x,pendingApps=false)=>e.replies.push({items:[x],pendingApps,total:1});
 const opens=()=>e.calls.filter(x=>x.op==='open');
 for(const v of ['管理','AbC-1_2','项目 管理','名'.repeat(100)])assert.equal(e.plainRankQuery(v),v);
 for(const v of ['','123','A'.repeat(101),'app.exe','t.pdf','管理 !旧','*.docx','ext:pdf','D:\\主题'])assert.equal(e.plainRankQuery(v),'');
 feed(hit);await e.search();await open(false);assert.equal(opens().at(-1).rankQuery,'管理');
 await open(true);assert.ok(!('rankQuery' in opens().at(-1)));
 e.q.value='已变化';await open(false);assert.ok(!('rankQuery' in opens().at(-1)));
 e.q.value='管理';e.type.value=e.typeFilter.value='pdf';feed(hit);await e.search();
 e.type.value=e.typeFilter.value='';await open(false);assert.ok(!('rankQuery' in opens().at(-1)));
 feed(app);await e.search();await open(false);assert.equal(opens().at(-1).rankQuery,'管理');
 e.mode='keyword';await open(false);assert.ok(!('rankQuery' in opens().at(-1)));
 e.mode='file';e.q.value='tele';
 const exe={id:12,name:'Telegram.EXE',path:'D:\\DemoApps\\Telegram Portable-x64.1.0.0\\Telegram.EXE',ext:'EXE',kind:'other',canRunExe:true};
 const before=opens().length;
 feed(exe);await e.search();assert.equal(opens().length,before);
 if(quick){await e.open({...exe,path:'E:\\Other.exe'});assert.equal(opens().length,before)}
 await open(false);
 assert.deepEqual(opens().slice(before),[{op:'open',doc:12,entry:true,reveal:false,expectedPath:exe.path,runExe:true,rankQuery:'tele'}]);
 await open(true);
 assert.deepEqual(opens().at(-1),{op:'open',doc:12,entry:true,reveal:true,expectedPath:exe.path});
 for(const blocked of [{...exe,canRunExe:false},{...exe,kind:'folder'},{...exe,ext:'bat',path:'E:\\test.bat'}]){
  feed(blocked);await e.search();await open(false);assert.ok(!('runExe' in opens().at(-1)));
 }
 e.allowApps=e.state.settings.launcher=false;
 feed(exe);await e.search();await open(false);assert.ok(!('runExe' in opens().at(-1)));
 e.allowApps=e.state.settings.launcher=true;
 e.q.value='管理';const n=opens().length;
 function queued(){
  const p=e.search();if(quick)e.afterSearch=false;else e.pendingOpen=false;return p;
 }
 const drain=async()=>{while(e.timers.size){const fn=e.timers.keys().next().value;e.timers.delete(fn);fn();await new Promise(f=>setImmediate(f))}};
 feed(hit,true);feed(app);await queued();assert.equal(opens().length,n);
 await drain();assert.equal(opens().length,n+1);assert.equal(opens().at(-1).launchId,'catalog');
 for(let i=0;i<4;i++)feed(hit,true);
 await queued();await drain();assert.equal(opens().length,n+1);assert.equal(e.replies.length,0);
 if(quick){
  e.q.value='';e.privacy=true;const count=e.calls.length;await e.search();assert.equal(e.calls.length,count);assert.equal(e.rows.length,0);
  e.privacy=false;feed(hit);await e.search();assert.equal(e.calls.at(-1).recentOnly,true);assert.equal(e.calls.at(-1).limit,5);
  const recent={...hit,windowsRecent:true,opens:0};
  e.replies.push({items:[app],total:1,recentOnly:true,pendingApps:true,pendingWindowsRecent:true});
  e.replies.push({items:[recent,app,hit,hit,hit,hit],total:6,recentOnly:true});
  await e.search();assert.equal(e.timers.size,1);await drain();
  assert.equal(e.rows.length,5);assert.equal(e.rows[0].windowsRecent,true);assert.equal(opens().length,n+1);
  e.replies.push({items:[app],total:1,recentOnly:true,pendingApps:true,pendingWindowsRecent:true});
  await e.search();assert.equal(e.timers.size,1);const prior=e.calls.length;e.q.value='新查询';
  await drain();assert.equal(e.calls.length,prior);
 }
 console.log('PASS',quick?'quick':'main','syntax, scopes, open, stale query, direct EXE opens and exclusions, catalog races');
}
(async()=>{await suite(false);await suite(true)})().catch(e=>{console.error(e);process.exitCode=1});
