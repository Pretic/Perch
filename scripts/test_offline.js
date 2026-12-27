// Node-only tests. No real shell handoff, network, clipboard or user files.
const fs=require('node:fs'), path=require('node:path'), vm=require('node:vm'), assert=require('node:assert/strict');
const root=path.join(__dirname,'..'), read=p=>fs.readFileSync(path.join(root,p),'utf8');
const main=read('perch/ui/index.html'), quick=read('perch/ui/quick.html');
const guide=read('docs/LOCAL-MODELS.md');
const part=(s,from,to)=>{
 const start=s.indexOf(from),end=s.indexOf(to,start+from.length);
 assert(start>=0&&end>start,from);
 return s.slice(start,end);
};
for(const file of ['perch/ui/index.html','perch/ui/quick.html','perch/ui/convert.html','perch/ui/capture.html','installer/setup.html']){
 const s=read(file);
 assert.equal(s.split('<script>').length,2,file);
 new vm.Script(part(s,'<script>','</script>').slice(8),{filename:file});
 for(const policy of ['default-src','connect-src','frame-src','object-src'])assert(s.includes(policy+" 'none'"),file);
 assert(!/\b(?:fetch|WebSocket|EventSource|XMLHttpRequest|sendBeacon|window\.open)\s*\(|(?:src|href|action)=["']https?:/i.test(s),file);
 assert(!/modelHub|catalogEdition|webAuto|scheduleWeb|downloadModel|offlinePack|hubRoute|checkForUpdates/.test(s),file);
}
const portal=read('perch/src/portal.rs');
assert(portal.includes('v["auto"] == false')&&portal.includes('item.url.replace("{query}", &encode(query))'));
assert(!fs.existsSync(path.join(root,'perch/src/catalog.rs')));
assert(!fs.existsSync(path.join(root,'scripts/release_catalog.py')));
const runner=read('crates/embedding/src/model.rs');
assert(runner.includes('"--offline"')&&runner.includes('"127.0.0.1"'));
assert(!Object.keys(JSON.parse(read('scripts/windows-runtime.json'))).some(n=>/\.(gguf|onnx|traineddata|safetensors)$/i.test(n)));
for(const ui of [main,quick]){
 const methods={}, nodes={}, opened=[];
 const input={value:'',placeholder:'查找',dataset:{},addEventListener:(k,v)=>methods[k]=v,closest:()=>null,
  hasAttribute:()=>Object.hasOwn(input.dataset,'localPlaceholder'),focus(){}};
 const ctx={document:{hidden:false},composing:false,$:id=>nodes[id]??={setAttribute(){}},input,
  submit:(site,word)=>opened.push([site.alias,word])};
 const js=part(ui,'const webDefaults=[','\n}\n');
 vm.runInNewContext(js+'\n}\nthis.scope=typeScope(input,()=>true,()=>{},a=>webDefaults.find(x=>x.alias===a),submit);',ctx);
 const scope=ctx.scope;
 const key=(key,props={})=>methods.keydown({key,preventDefault(){},stopImmediatePropagation(){},...props});
 const fill=(text,inputType='insertText')=>{input.value=text;input.selectionStart=input.selectionEnd=text.length;scope.parse({inputType})};
 fill('普通文档');key('Enter');assert.equal(opened.length,0);
 fill('.pdf 报告','insertFromPaste');assert.equal(scope.value,'pdf');assert.equal(input.value,'报告');
 scope.set();fill('.bd');key('Tab',{shiftKey:true});assert.equal(scope.value,'bd');assert(!scope.web);
 scope.set();fill('.bd');key(' ');fill('关键词');assert.equal(scope.web.alias,'bd');assert.equal(opened.length,0);
 for(const props of [{isComposing:true},{repeat:true},{ctrlKey:true},{keyCode:229}])key('Enter',props);
 ctx.document.hidden=true;key('Enter');ctx.document.hidden=false;assert.equal(opened.length,0);
 key('Enter');scope.set();
 fill('.BING 测试 +?#','insertFromPaste');assert.equal(scope.web.alias,'bing');assert.equal(opened.length,1);
 key('Enter');scope.set();fill('.bing');key(' ',{shiftKey:true});fill('.bing 不外发');key('Enter');
 assert.deepEqual(opened,[['bd','关键词'],['bing','测试 +?#']]);
 assert(ui.includes("ask('webSearch',{alias:site.alias,template:site.url,q:word,auto:false})"));
}
console.log('PASS. Five sealed-page templates, explicit browser handoff in both search boxes, no input timer, paste/IME/literal/file tag cases.');
async function checkGuide(){
 const store={},$=id=>store[id]??={focus(){},select(){this.selected=true}};
 const select=(attr,key)=>[...main.matchAll(new RegExp('data-'+attr+'="([^"]+)"','g'))].map(m=>({
  dataset:{[key]:m[1]},setAttribute(k,v){this[k]=v},querySelector(){return {}}
 }));
 const ops=select('guide','guide'),tabs=select('model-tab','modelTab'), pages=select('model','model'),links=select('source','source');
 assert.equal(ops.length,2);assert.equal(pages.length,3);assert.equal(links.length,12);
 const panel=$('modelGuide'),url=$('sourceUrl'),calls=[];
 Object.assign(panel,{showModal(){this.open=true},close(){this.open=false;this.onclose()},addEventListener(k,f){this['on'+k]=f},
  querySelectorAll:k=>({'[data-model-tab]':tabs,'[data-model]':pages,'[data-source]':links}[k]),querySelector(){return {}}});
 let error=false;
 const env={document:{querySelectorAll:k=>k==='[data-guide]'?ops:[]},$,set:(k,v)=>$(k).text=v,show:(k,v)=>$(k).hidden=!v,
  ask:async(op,{text})=>{calls.push([op,text]);if(error)throw new Error('clipboard busy')}};
 vm.runInNewContext(part(main,'// Manual import guide.','// End of manual import guide'),env);
 const visible=()=>pages.filter(x=>!x.hidden).map(x=>x.dataset.model);
 for(const opener of ops){
  opener.onclick();assert(panel.open);assert.deepEqual(visible(),[opener.dataset.guide]);$('closeModelGuide').onclick();assert(!panel.open);
 }
 $('ocrEngine').value='tesseract';ops[1].onclick();assert.deepEqual(visible(),['tess']);
 for(const tab of tabs){tab.onclick();assert.deepEqual(visible(),[tab.dataset.modelTab]);assert(url.hidden)}
 assert.equal(calls.length,0);
 const hosts=new Set(['www.modelscope.cn','aka.ms','huggingface.co','github.com','www.nuget.org','gitee.com']);
 for(const link of links){
  const address=link.dataset.source,u=new URL(address);
  assert.equal(u.protocol,'https:');assert(hosts.has(u.host));assert(guide.includes(address));
  await link.onclick();assert.deepEqual(calls.at(-1),['copy',address]);assert.equal(url.value,address);assert(!url.hidden);
 }
 assert.equal(calls.length,links.length);error=true;await links[0].onclick();assert(url.selected);
 tabs[0].onclick();assert(url.hidden&&!url.value);assert.equal(calls.length,links.length+1);
 const hashes=Array.from(guide.matchAll(/\| ([a-f0-9]{64}) \|/g),m=>m[1]);
 assert.equal(hashes.length,6);for(const h of hashes)assert(main.includes(h));
 assert(main.includes("'showRecent','windowsRecent'")&&quick.includes('pendingWindowsRecent||'));
 const controls={showRecent:{checked:false,addEventListener(k,fn){this.change=fn}},windowsRecent:{checked:true}};
 vm.runInNewContext(part(main,'function syncRecentControl(){','function fillSettings(s)'),{$:k=>controls[k]});
 controls.showRecent.change();assert(controls.windowsRecent.disabled);controls.showRecent.checked=true;controls.showRecent.change();
 assert(!controls.windowsRecent.disabled&&controls.windowsRecent.checked);
 console.log('PASS. Two guide buttons, three panels, 12 copy-only sources, clipboard fallback, six hashes and recent-history switches.');
}
checkGuide().catch(e=>{console.error(e);process.exitCode=1});
