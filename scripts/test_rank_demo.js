/* Offline smoke checks for the two real script blocks, without a browser. */
const vm=require('node:vm');
const fs=require('node:fs');
const path=require('node:path');
const assert=require('node:assert/strict');
const read=p=>fs.readFileSync(path.join(__dirname,p),'utf8');
const page=read('../docs/Perch-Ranking-Lab.html');
class Element {
 constructor(){this.listeners={};this.children=[];this.dataset={};this.value='';this.hidden=false;this.attributes={};}
 append(...items){this.children.push(...items)}
 replaceChildren(...items){this.children=items}
 setAttribute(name,v){this.attributes[name]=v}
 removeAttribute(name){delete this.attributes[name]}
 addEventListener(name,handler){this.listeners[name]=handler}
 setSelectionRange(){}
 focus(){}
 scrollIntoView(){}
 getBoundingClientRect(){return {top:0,bottom:12}}
 trigger(event,args={}){return (this.listeners[event]||this['on'+event])({preventDefault(){},...args})}
}
const table=Object.fromEntries([...page.matchAll(/ id="([^"]+)"/g)].map(m=>[m[1],new Element()]));
const choices=[...page.matchAll(/ data-q="([^"]*)"/g)].map(m=>{let e=new Element();e.dataset.q=m[1];return e});
const env=vm.createContext({window:null,document:{getElementById:id=>table[id],querySelectorAll:()=>choices,createElement:()=>new Element()},matchMedia:()=>({matches:true})});
env.window=env;
for(const [,script] of page.matchAll(/<script>([\s\S]*?)<\/script>/g)) vm.runInContext(script,env);
const active=()=>table['reason-title'].textContent;
const key=key=>table.q.trigger('keydown',{key});
const example=val=>choices.find(c=>c.dataset.q===val).trigger('click');
const change=value=>{table.scope.value=value;table.scope.trigger('change')};
assert.equal(active(),'Telegram.exe');
key('Enter');assert.match(table.message.textContent,/已模拟打开「Telegram\.exe」/);
assert.equal(table.count.textContent,'15 次');
table.reset.trigger('click');
key('ArrowUp');assert.equal(table.pos.textContent,'第 9 位');
key('ArrowDown');assert.equal(table.pos.textContent,'第 1 位');
key('ArrowDown');assert.equal(active(),'Telegram');key('ArrowDown');assert.equal(active(),'Telegram.pdf');
key('Enter');assert.match(table.message.textContent,/已模拟打开/);
assert.equal(table.matches.textContent,'1 次');
assert.equal(table.count.textContent,'39 次');
example('');assert.equal(active(),'Telegram.pdf');
example('telegr');assert.equal(active(),'Telegram');
change('apps');assert.equal(active(),'Telegram.exe');
example('管理');assert.match(active(),/修订稿/);
table.results.children[1].trigger('click');
assert.equal(active(),'项目管理工作计划.xlsx');
assert.equal(table.matches.textContent,'2 次');
example('telegram.pdf');assert.equal(active(),'Telegram.pdf');
change('apps');assert.ok(!table.empty.hidden&&table.open.disabled);
table.reset.trigger('click');assert.equal(active(),'Telegram.exe');
key('Escape');assert.equal(table.q.value,'');assert.equal(active(),'Telegram.exe');
table.q.trigger('compositionstart');table.q.value='管理';table.q.trigger('input');key('Enter');assert.equal(active(),'Telegram.exe');
table.q.trigger('compositionend');assert.match(active(),/修订稿/);
table.q.value='管理 ext:pdf';table.q.trigger('input');assert.match(active(),/\.pdf$/);
table.q.value='code';table.q.trigger('input');assert.equal(active(),'Visual Studio Code');
table.open.trigger('click');table.clear.trigger('click');assert.equal(active(),'Visual Studio Code');
console.log('PASS. Engine + demo UI in mock DOM.');

const engine=env.Perch.createDemo();
for(const [q,prev,expect] of [['','tg','tg'],['管理','mn','rules'],['telegr','tg','tg_folder'],['telegram','tg_folder','tg'],['telegram.pdf','pdf','pdf']]){
  assert.equal(engine.rank(q,'all',true)[0].id,prev);
  assert.equal(engine.rank(q)[0].id,expect);
}
for(let i=0;i<4;i++)engine.open('telegram','pdf','documents');
assert.equal(engine.rank('telegram')[0].id,'tg');
assert.equal(engine.rank('telegram').find(x=>x.id==='pdf').query_opens,0);
for(let i=0;i<3;i++)engine.open('telegram','pdf');
assert.equal(engine.rank('telegram')[0].id,'pdf');
assert.equal(engine.rank('telegr')[0].id,'tg_folder');
assert.equal(engine.rank('')[0].id,'pdf');
engine.reset();
assert.equal(engine.rank('telegram')[0].id,'tg');
const row=(name,kind,dir,extra)=>({name,kind,path:dir+'\\'+name,...extra});
const clash=[row('Orbit.pdf','doc','D:\\Files',{days:0,opens:99,latest:true}),
    row('Orbit.exe','exe','D:\\Apps\\Orbit',{verified:true}),
    row('Orbit.exe','exe','D:\\Downloads\\Orbit',{}),row('Orbit','folder','D:\\Apps',{})];
assert.equal(env.Perch.rank(clash,'orbit',{mode:'legacy'})[0].name,'Orbit.pdf');
assert.equal(env.Perch.rank(clash,'orbit')[0].path,'D:\\Apps\\Orbit\\Orbit.exe');
assert.equal(env.Perch.rank(clash,'orbit.pdf')[0].name,'Orbit.pdf');
console.log('PASS. Five fixed scenarios, filtered opens, preference correction, reset, cold program vs. recent PDF (simulation only).');
