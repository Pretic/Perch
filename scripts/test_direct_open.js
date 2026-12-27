// node scripts/test_direct_open.js
// Exercise the two embedded pages' real input, key and click handlers. The
// in-memory bridge never starts an executable or touches a user's history.
const assert=require('node:assert/strict');
const {readFileSync}=require('node:fs');
const {join}=require('node:path');
const vm=require('node:vm');
const exe={id:42,name:'Telegram.exe',ext:'exe',kind:'other',canRunExe:true,
 path:'D:\\DemoApps\\Telegram Portable-x64.1.0.0\\Telegram.exe'};
const noop=()=>{},tick=()=>new Promise(done=>setImmediate(done));
function load(quick){
 const page=quick?'quick':'index';
 const html=readFileSync(join(__dirname,'../perch/ui/'+page+'.html'),'utf8');
 const js=html.split('<script>')[1].split('</script>')[0];
 new vm.Script(js);
 assert.doesNotMatch(html,/运行这个程序？|确认运行…|id="confirmExe"/);
 function part(start,end){
  const i=js.indexOf(start),j=js.indexOf(end,i+1);
  assert(i>=0&&j>i,page+': '+start);
  return js.slice(i,j);
 }
 const calls=[],timers=new Set(),keys=[],nodes={},modal=()=>assert.fail('unexpected confirmation');
 const $=id=>nodes[id]??={value:'',closest:()=>null,addEventListener(k,f){this['on'+k]=f},showModal:modal};
 const q=$('query'),list=$('list'),scope={value:'',parse:noop};
 const env={q,list,$,window:{addEventListener:noop,getSelection:()=>null},document:{activeElement:q,hasFocus:()=>true,
   querySelector:()=>null,addEventListener(k,f){assert.equal(k,'keydown');keys.push(f)}},
  type:scope,typeFilter:scope,mode:'file',state:{settings:{},roots:[{}]},page:'search',term:'',
  active:true,pending:false,chosen:quick?-1:null,selected:0,rows:[],items:[],offset:0,
  direct:false,cap:1,nav:false,follow:false,filter:'',trail:[],allowApps:true,privacy:false,
  opening:false,restored:false,cycle:0,epoch:0,toolSeq:0,searchId:0,limit:36,pageSize:60,
  composing:false,scan:null,task:null,working:false,recording:false,inPanel:false,detail:null,
  ticker:0,catalogTimer:0,debounce:0,delay:0,refreshLater:0,findKey:'Ctrl+F',fileKey:'Ctrl+K',
  matchMode:()=>null,quietHome:()=>false,scopeDisabled:()=>false,localPlayer:{accepts:()=>false},
  fmt:String,show:noop,text:noop,drawBar:noop,stopScan:noop,clearSelection:noop,loading:noop,
  enableActions:noop,hide:noop,forgetResume:noop,snapshot:noop,confirmAction:modal,showConfirm:modal,
  warn:assert.fail,fail:assert.fail,empty:assert.fail,
  clearTimeout:f=>timers.delete(f),setTimeout:f=>{timers.add(f);return f},
  showRows:rows=>{env.rows=rows;env.chosen=0},focusRow:i=>{env.chosen=i},
  present:result=>{env.items=result.items;env.selectItem(0)},
  selectItem:i=>{env.selected=i;env.chosen=env.items[i]},
  ask:async(op,payload)=>{calls.push({op,...payload});return {items:env.results,total:env.results.length}}};
 const script=quick?[
  part('const isLaunch=','const webDefaults='),part('function compact()', 'function syncCap('),
  part('function resultKeys(', 'function timing('),part('function cancel()', 'function resetTasks('),
  part('async function search(from=', 'function promptText('),part('function edit(e)', 'async function flip('),
  part('function plainRankQuery(', 'async function expand('),part("list.addEventListener('click'",'list.onmousedown='),
  part("q.oninput=edit;", "window.addEventListener('blur'"),
  part("$('enter').onclick=()=>run()",'// Only explicit tool invocations')
 ]:[
  part('const appItem=','function lastUsed('),part('const isEntry=','const formats='),
  part('function plainRankQuery(','function rowHtml('),part('function invalidate(','const webDefaults='),
  part('async function search(offset=','function flip('),part('function edited(e)',"$('clear').onclick=reset"),
  part('function enterFile(', "$('tryP').onclick=")
 ];
 vm.runInNewContext(script.join('\n'),env,{filename:page+'.html'});
 return {env,calls,$,list,
  key(key,extra={}){for(const fn of keys)fn({key,target:q,ctrlKey:false,preventDefault:noop,...extra})},
  async type(rows=[exe]){
   env.results=rows;q.value='tele';q.selectionStart=q.selectionEnd=4;
   q.oninput({inputType:'insertText'});
   assert.equal(timers.size,1);
   for(const fn of [...timers]){timers.delete(fn);await fn()}
   await tick();
   assert.deepEqual(calls.map(x=>x.op),['search'],'typing must not launch anything');
  }};
}
async function suite(quick){
 const ctrl={ctrlKey:true};
 const actions=[
  ['Enter',v=>v.key('Enter')],
  ['Open button',v=>v.$(quick?'enter':'open').onclick()],
  ['Ctrl+Enter',v=>v.key('Enter',ctrl),true],
  ['Reveal button',v=>v.$('reveal').onclick(),true],
  ['Mouse',v=>{
   const evt={target:{closest:s=>s===(quick?'.item':'.hit')?{dataset:{idx:'0'}}:null},ctrlKey:false};
   v.list.onclick(evt);
   if(!quick){v.list.onclick(evt);v.list.ondblclick(evt)}
  }]
 ];
 if(quick)actions.push(['P mode',v=>v.key('Enter'),false,true]);
 for(const [name,act,reveal=false,direct=false] of actions){
  const v=load(quick);v.env.direct=direct;await v.type();
  v.key('Enter',{repeat:true});v.key('Enter',{isComposing:true});v.key('Enter',{keyCode:229});
  assert.equal(v.calls.length,1,name);
  await act(v);await tick();
  assert.deepEqual(v.calls.map(x=>x.op),['search','open'],name);
  const request=v.calls[1];
  assert.equal(request.expectedPath,exe.path,name);assert.equal(request.doc,42,name);
  assert.equal(request.entry,true,name);assert.equal(request.reveal,reveal,name);
  assert.equal(request.runExe===true,!reveal,name);assert(!('confirmExe' in request),name);
  assert.equal(request.rankQuery,reveal?undefined:'tele',name);
 }
 if(quick){
  const rows=Array.from({length:9},(_,i)=>({...exe,id:42+i,path:'E:\\便携软件 '+i+'\\Telegram.exe'}));
  for(const [i,row] of rows.entries()){
   const v=load(true);await v.type(rows);
   const digit=String(i+1);
   v.key(digit,{...ctrl,repeat:true});v.key(digit,ctrl);await tick();
   assert.deepEqual(v.calls.map(x=>x.op),['search','open'],'Ctrl+'+digit);
   const selected=v.calls[1];
   assert.equal(selected.doc,row.id);assert.equal(selected.expectedPath,row.path);
   assert.equal(selected.runExe,true);assert.equal(selected.reveal,false);
  }
  const compact=load(true);compact.env.direct=true;await compact.type(rows);
  compact.key('2',ctrl);await tick();
  assert.equal(compact.calls.length,1,'P mode must not open hidden rows');
  const home=load(true);home.env.results=[{...exe,windowsRecent:true}];
  await home.env.search();assert.equal(home.calls.length,1);
  assert.equal(home.calls[0].recentOnly,true);
  home.key('Enter');await tick();
  assert.deepEqual(home.calls.map(x=>x.op),['search','open']);
  assert.equal(home.calls[1].runExe,true);assert.equal(home.calls[1].rankQuery,undefined);
  console.log('PASS Ctrl+1…9 exact row, hidden P mode rows, recent EXE');
 }
 const invalid=[{...exe,canRunExe:false},{...exe,ext:'cmd',path:'E:\\telegram.cmd',canRunExe:false}];
 for(const row of invalid){
  const v=load(quick);await v.type([row]);v.key('Enter');await tick();
  assert(!v.calls.some(x=>x.runExe||x.confirmExe));
  if(quick)assert.equal(v.calls[1].reveal,true);
 }
 console.log('PASS',quick?'quick':'main',actions.length,'direct/reveal actions, passive search, IME, repeat, restricted results');
}
(async()=>{await suite(false);await suite(true)})().catch(e=>{console.error(e);process.exitCode=1});
