// Offline browser shell tests. No DOM dependency, external downloads, or real files.
'use strict';
const assert=require('node:assert/strict'),vm=require('node:vm'),fs=require('node:fs');
const path=require('node:path');
const file=process.argv[2]||path.join(__dirname,'../docs/Perch-Local-Trial.html');
const html=fs.readFileSync(file,'utf8');
const code=html.split('<script>')[1].split('</script>')[0];
assert(!/\b(?:fetch|XMLHttpRequest|WebSocket|eval|localStorage|sessionStorage|innerHTML|indexedDB|importScripts|sendBeacon)\b/.test(code));
assert(!/<(?:script|iframe|img|link)\s+[^>]*(?:src|href)\s*=/i.test(html));
assert(!/url\(\s*['"]?(?:https?|file|\/\/)/i.test(html));
class Element {
 constructor(tagName){this.classList={toggle(){}};this.tagName=tagName;this.attributes={};this.children=[];this.value='';this.scrollTop=0}
 append(...list){this.children.push(...list)}
 replaceChildren(...list){this.children=list}
 setAttribute(k,v){this.attributes[k]=v}
 querySelectorAll(s){return this.children.filter(el=>el.tagName===s)}
 set textContent(v){this.children=v?[String(v)]:[]}
 get textContent(){return this.children.map(c=>typeof c==='string'?c:c.textContent).join('')}
 set innerHTML(value){throw Error('Untrusted markup!')}
 showModal(){this.open=true} close(){this.open=false;this.onclose?.()} get childElementCount(){return this.children.length} focus(){this.focused=true}
 scrollIntoView(){this.scrolled=true}
}
const elements={};
for(const [,tag,id] of html.split('<script>')[0].matchAll(/<(\w+)\b[^>]*?\bid="([^"]+)"/g)){
 assert(!elements[id],'Duplicate ID '+id);
 elements[id]=new Element(tag);
}
const presets=Array.from({length:4},()=>new Element('button'));
elements.trialPresets.replaceChildren(...presets);
const callbacks=[],timers=new Map();
let clock=0;
const document={getElementById:id=>elements[id],createElement:t=>new Element(t),addEventListener:(name,cb)=>{assert.equal(name,'DOMContentLoaded');callbacks.push(cb)}};
const window={};
vm.runInNewContext(code,{window,document,setInterval:()=>0,clearInterval(){},TextDecoder,matchMedia:()=>({matches:false}),setTimeout:(cb,n)=>{timers.set(++clock,[cb,n]);return clock},clearTimeout:id=>timers.delete(id)});
callbacks.forEach(cb=>cb());
const {trialQ:q,trialHits:grid,trialHint:hint,trialPair:pair,trialAlert:alert}=elements;
const rows=()=>Array.from(window.trialRows());
const ids=()=>rows().map(x=>x.id);
const read=(...files)=>elements.trialRead.onchange({target:{files,value:''}});
const fake=(name,text,size=Buffer.byteLength(text))=>({name,size,arrayBuffer:async()=>Buffer.from(text)});
async function run(){
 const e=elements;
 const sleep=()=>new Promise(r=>setImmediate(r));
 await sleep();
 assert.deepEqual(ids(),[1,2,3]);
 assert.match(hint.textContent,/15个工作日.*10个工作日/);
 assert(!/perchPrepare|shareReview|trialRequest|perch_request|agentSlot/.test(html));
 e.trialRemove.onclick();
 const choose=i=>grid.children[i].children[2].children[2].onclick();
 choose(0);choose(1);
 assert.match(hint.textContent,/15个工作日.*10个工作日/);
 choose(0);
 assert(!/15个工作日.*10个工作日/.test(hint.textContent));
 presets[1].onclick();assert(q.value.includes('纸质材料'));
 q.oncompositionstart();q.value='关键词';q.oninput({isComposing:true});
 assert(![...timers.values()].some(t=>t[1]===180));
 q.oncompositionend();
 assert([...timers.values()].some(t=>t[1]===180));
 await read(fake('一份.txt','项目检查记录为 17 台。'),fake('汇总.md','项目检查记录为 18 台。'));
 window.openTrace('项目检查记录');assert.deepEqual(ids(),[101,102]);
 choose(0);choose(1);assert.match(hint.textContent,/17\s*台.*18\s*台/);
 await read(fake('错误.txt','a\0b'));assert.match(alert.textContent,/二进制/);
 assert.deepEqual(ids(),[101,102]);
 await read(fake('大文件.txt','x',131073));assert.match(alert.textContent,/128 KiB/);
 assert.deepEqual(ids(),[101,102]);
 let finish;
 const slow=read({name:'慢.txt',size:4,arrayBuffer:()=>new Promise(r=>finish=r)});
 e.trialRestore.onclick();finish(Buffer.from('late'));await slow;
 assert.deepEqual(ids(),[1,2,3]);
 assert.match(hint.textContent,/15个工作日.*10个工作日/);
}
run().then(()=>console.log('PASS local comparison, input composition, manual import, error and stale-response checks')).catch(e=>{console.error(e);process.exit(1)})
