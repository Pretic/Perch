// WebView logic regression on synthetic material, without Windows or a live clipboard.
// The application owns the functions under test. This harness only stands in for DOM & IPC.
'use strict';
const fs=require('node:fs'),path=require('node:path'),vm=require('node:vm'),assert=require('node:assert/strict');
const read=name=>fs.readFileSync(path.join(__dirname,'../perch/ui/'+name+'.html'),'utf8');
const html=read('index'),cap=read('capture');
const slice=(s,start,end)=>{
 const a=s.indexOf(start),b=s.indexOf(end,a+1);assert.ok(a>=0&&b>a,start);
 return s.slice(a,b);
};
class El{
 constructor(tag){this.tag=tag;this.children=[];this.value='';this.props={};this.classList={remove(){}}}
 querySelector(tag){
  if(this.tag!=='askResult'||!['b','small'].includes(tag))return null;
  return this.children.find(n=>n.tag===tag)||null
 }
 setAttribute(k,v){this.props[k]=v}
 removeAttribute(k){delete this.props[k]}
 toggleAttribute(k,add){if(add)this.props[k]=true;else this.removeAttribute(k)}
 get textContent(){return this.children.map(n=>typeof n==='string'?n:n.textContent).join('')}
 set textContent(t){this.replaceChildren(String(t))}
 append(...ns){this.children.push(...ns)}
 replaceChildren(...ns){this.children=ns}
 focus(){} select(){} scrollIntoView(){}
 showModal(){this.open=true}
 close(){this.open=false;this.onclose?.()}
 requestSubmit(){return this.onsubmit({preventDefault(){}})}
}
function run(){
 const parts=[slice(html,'// Origins are local,','// Shortcut recorder.'),slice(html,'function renderBody(','function chooseLayout('),slice(html,'async function move(delta)',"$('prev').onclick"),slice(html,'function receiveTransfer(data)','function renderTypes()')].join('\n');
 const nodes={},calls=[],events=[];
 const $=id=>nodes[id]??=new El(id);
 $('root').options=[{text:'全部文件夹',value:''},{text:'材料',value:'D:/材料'}];$('root').value='D:/材料';
 $('askResult').append(new El('b'),new El('small'));
 const first={id:12,kind:'pdf',ext:'pdf',name:'合同.pdf',path:'D:/材料/合同.pdf',text:'履约期 15 个工作日',loc:'第 12 页',offset:2,pos:24,snapshot:'snap',count:40,matchKind:'exact'};
 first.end=first.offset+Array.from(first.text).length;
 const second={...first,id:13,text:'<b>10 个自然日</b>',matchKind:'similar',reranked:true};
 const data={items:[first,second],answer:''};
 const ctx={$,localPlayer:{accepts:()=>false,release(){}},window:{},inPanel:false,document:{querySelector:()=>null,createElement:tag=>new El(tag)},
  show:(k,b)=>$(k).hidden=!b,set:(k,v)=>$(k).textContent=v,icon:()=>'',typeFilter:{value:'pdf'},state:{model:'Qwen3-Embedding'},
  Option:function(text,value){this.text=text;this.value=value},
  toast:m=>events.push(m),fail:e=>events.push(e.message),pdf:null,manual:false,previewId:0,
  appItem:()=>false,isEntry:()=>false,showFragment:x=>ctx.shown=x,chunk:{loc:first.loc,text:'📕①'+first.text+' 结束'},
  ask:async(op,args)=>{calls.push({op,...args});if(op==='chunk')return ctx.chunk;if(op==='askDocs')return ctx.reply||data;return true}};
 vm.runInNewContext(parts,ctx);
 return {ctx,$,first,second,calls,data,events}
}
const tick=()=>new Promise(r=>setImmediate(r));
async function test(){
 const {ctx,$,first,second,calls,data,events}=run();
 assert.throws(()=>ctx.traceQuery(' '.repeat(6)));
 assert.throws(()=>ctx.traceQuery('甲'.repeat(241)));
 assert.equal(ctx.traceQuery('📕'.repeat(240)).length,480);
 const changes=ctx.traceChanges('3 项，3 项，共 15 个工作日，不得超过 1 万元','3 项，共 15 个自然日，至少 1 万元');
 assert.deepEqual([...changes[0]].map(x=>x[0].trim()),['3 项','15 个工作日','不得超过']);
 assert.deepEqual([...changes[1]].map(x=>x[0].trim()),['15 个自然日','至少']);
 assert.deepEqual([...ctx.traceChanges('2026-05-06','2026-05-08')[0]].map(x=>x[0]),['2026-05-06']);
 assert(ctx.traceChanges('单价5元','单价15元')[0].length===1);
 ctx.receiveTransfer({mode:'trace',q:' .bing  \n 合同 '});await tick();
 assert.equal(calls.length,1);assert.equal(calls[0].op,'askDocs');
 assert.equal(calls[0].q,'.bing 合同');assert.equal(calls[0].root,'');assert(!calls[0].ext);
 assert(calls[0].trace&&!('generate' in calls[0])&&!calls[0].semantic);
 assert($('docDialog').open&&!$('askSem').disabled);
 const cards=$('evidence').children;assert.equal(cards.length,2);
 assert(cards[1].textContent.includes('已语义排序'));
 assert.equal(cards[1].children[2].textContent,second.text);
 const button=(card,text)=>card.children.at(-1).children.find(n=>n.textContent===text);
 button(cards[0],'对照').onclick();button(cards[1],'对照').onclick();
 assert.equal($('tracePair').children.length,2);
 assert($('tracePair').textContent.includes('<b>10 个自然日</b>'));
 $('traceClear').onclick();assert($('traceCompare').hidden);
 await button(cards[0],'看原页').onclick();
 assert.equal(calls.at(-2).op,'chunk');assert.equal(calls.at(-2).expectedPath,first.path);
 assert.equal(calls.at(-2).snapshot,'snap');assert.equal(calls.at(-1).op,'studio');
 assert.equal(calls.at(-1).num,12);assert.equal(calls.at(-1).mode,'keyword');
 const item=calls.at(-1).item;ctx.chosen=item;
 const box=new El('div');ctx.renderBody(item,box);
 assert.equal(box.children[0],'📕①');assert.equal(box.children[1].textContent,first.text);
 await ctx.move(1);assert.equal(calls.at(-1).snapshotPos,24);assert.equal(calls.at(-1).pos,25);
 assert.equal(ctx.shown.pos,25);
 ctx.chosen={...first,pos:-1,summaryOnly:true};await ctx.move(1);assert.equal(ctx.shown.pos,0);assert(!ctx.shown.summaryOnly);
 ctx.chunk.text='📕① 已替换';await assert.rejects(ctx.locateEvidence(first),/已变化/);
 assert.equal(calls.at(-1).op,'chunk');
 $('askSem').checked=true;await $('askForm').requestSubmit();assert(calls.at(-1).semantic&&!('generate' in calls.at(-1)));
 $('docDialog').close();assert(!$('evidence').children.length&&!$('docQuestion').value);
 $('query').value='验收日期';$('askLaunch').onclick();assert(!$('askSem').checked);
 first.focusOffset=first.offset;first.focusEnd=first.end;
 data.qaMode='extract';data.answer=first.text+' [1]';await $('askForm').requestSubmit();
 const q=calls.at(-1);assert(!('generate' in q)&&!q.trace&&q.root==='D:/材料'&&q.ext==='pdf');
 assert.equal($('answerText').textContent,data.answer);
 assert.equal($('answerText').children.filter(x=>x.tag==='button').length,1);
 assert(!html.match(/id="(?:askGen|genOption|pickChat|chatSettings|probeModel)"|文档问答|生成答案|导入对话模型/));
 assert.equal($('askResult').querySelector('b').textContent,'原文摘录');
 assert.match($('askResult').querySelector('small').textContent,/编号/);
 const refText='含[1]脚注的原文',refEnd=first.offset+Array.from(refText).length;
 const cited={...first,end:refEnd,focusEnd:refEnd,text:refText};
 assert(ctx.showExcerpt(refText+' [2]',[first,cited]));
 assert.equal($('answerText').children.filter(x=>x.tag==='button').length,1);
 assert(!$('answerText').children[0].tag);
 assert(!ctx.showExcerpt('无对应来源 [2]',[first,cited]));
 assert(!ctx.showExcerpt(refText+' [3]',[first,cited]));
 assert(!ctx.showExcerpt(refText+' [2]',[first,{...cited,focusEnd:0}]));
 assert.equal($('answerText').textContent,'');
 $('docQuestion').oninput();assert(!$('evidence').children.length&&$('askResult').hidden);
 data.qaMode='conflict';data.note='找到不同的数值';await $('askForm').requestSubmit();
 assert($('askResult').hidden&&$('askStatus').props['data-conflict']);
 delete data.qaMode;delete data.note;
 const precise={...first,offset:2,end:9,text:'📕共15元整。',focusOffset:4,focusEnd:7};
 const excerpt=new El('p');ctx.markExcerpt(excerpt,precise,'');
 assert.equal(excerpt.children[1].textContent,'15元');assert.equal(excerpt.textContent,precise.text);
 ctx.chunk.text='正文'+precise.text;await ctx.locateEvidence(precise);
 const reader=new El('div');ctx.renderBody(calls.at(-1).item,reader);
 assert.equal(reader.children[1].textContent,'15元');
 for(const [focusOffset,focusEnd] of [[1,5],[2,2],[3,10],[3.1,5],[4,undefined]]){
  const pos=ctx.sourceAnchor({...precise,focusOffset,focusEnd});
  assert.equal(pos.offset,2);assert.equal(pos.end,9)
 }

 // Repeated content must highlight the occurrence selected by the engine.
 // The native offsets count Unicode scalar values, not UTF-16 code units.
 const cases=['📕会议','预算 28,000 元','降幅 ２％','不含税','2026年12月19日','e\u0301','<script>','🧑‍💻'];
 for(let i=0;i<5000;i++){
  const value=cases[i%cases.length],intro='🧾'.repeat(i%19),trail='。'.repeat(1+i%7);
  const prefix=('🌍'+i).repeat(i%8),offset=Array.from(prefix).length;
  const left=intro+value+trail,text=left+value+trail;
  const focusOffset=offset+Array.from(left).length,focusEnd=focusOffset+Array.from(value).length;
  const x={text,offset,end:offset+Array.from(text).length,pos:i,focusOffset,focusEnd};
  const card=new El('div');ctx.markExcerpt(card,x,value);
  assert.equal(card.textContent,text);assert.equal(card.children[0],left);
  assert.equal(card.children[1].textContent,value);
  const body=new El('div');ctx.renderBody({...x,text:prefix+text,traceAnchor:ctx.sourceAnchor(x)},body);
  assert.equal(body.children[0],prefix+left);assert.equal(body.children[1].textContent,value);
  assert.equal(body.textContent,prefix+text)
 }
 let resolve;ctx.reply=new Promise(r=>{resolve=r});
 const delayed=$('askForm').requestSubmit();assert(!$('askStop').hidden);
 $('askStop').onclick();resolve(data);await delayed;assert.equal(calls.at(-1).op,'cancelAnswer');assert(!$('evidence').children.length);
 ctx.inPanel=true;ctx.openTrace('设备验收');assert.equal(calls.at(-1).op,'traceSelection');
 ctx.openTrace('');assert.match(events.at(-1),/240/);
 ctx.inPanel=false;ctx.state={};ctx.openTrace('设备验收');await tick();
 assert($('askSem').disabled&&!calls.at(-1).semantic&&!('generate' in calls.at(-1)));
 const capture={busy:false,ask:ctx.ask,pick:{},fail:ctx.fail,note:m=>events.push(m)};
 vm.runInNewContext(slice(cap,'async function traceText(text)',"$('pickTrace').onclick="),capture);
 await capture.traceText('归档期限');assert.equal(calls.at(-1).op,'traceSelection');assert.equal(calls.at(-1).q,'归档期限');
 const n=calls.length;await capture.traceText('字'.repeat(241));assert.equal(n,calls.length);
 console.log('PASS. Local literal transfer, model opt-in, comparison, 5,000 repeated Unicode highlights and quote verification, navigation, stale/replaced evidence and cancellation.');
}
test().catch(e=>{console.error(e);process.exitCode=1});
