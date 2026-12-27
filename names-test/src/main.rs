use perch_search as names;
use anyhow::Result;
use rusqlite::{params,Connection};
use std::time::{Instant,SystemTime,UNIX_EPOCH};
fn main()->Result<()>{
 let db=Connection::open_in_memory()?;
 db.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY,root TEXT,path TEXT UNIQUE,name TEXT,ext TEXT,kind TEXT,mt INTEGER,sz INTEGER,pinyin TEXT,initials TEXT,opens INTEGER DEFAULT 0,last_open INTEGER DEFAULT 0); CREATE INDEX byroot ON entries(root);")?;
 let now=SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos() as i64;
 let day=86400_000_000_000i64;
 let sample=[
 ("D:","验收项目","年度报告.docx","word","docx",1,0,0,10),
 ("D:","验收项目","年度报告 2026.PDF","pdf","PDF",5,8,1,5000),
 ("D:","验收项目","2026 年度报告 草稿.docx","word","docx",3,0,0,150*1024*1024),
 ("D:","历史项目","技术方案.docx","word","docx",2,0,0,99),
 ("D:","历史项目","技术方案","folder","",0,0,0,0),
 ("C:","科研课题","重庆光点样例报告.docx","word","docx",8,0,0,100),
 ("D:","年度报告","汇总.xls","excel","xls",1,2,3,120),
 ("D:","历史项目","AbC 123 项目交流.docx","word","docx",2,0,0,15),
 ];
 let insert=|root:&str,dir:&str,name:&str,kind:&str,ext:&str,delay:i64,opens:i64,last:i64,sz:i64|->Result<()>{
 let (full,initials)=names::reading(name);
 let path=format!("{root}\\{dir}\\{name}");
 let mut st=db.prepare_cached("INSERT INTO entries(root,path,name,kind,ext,mt,sz,pinyin,initials,opens,last_open) VALUES(?,?,?,?,?,?,?,?,?,?,?)")?;
 st.execute(params![root,path,name,kind,ext,now-day*delay,sz,full,initials,opens,if opens>0{now-day*last}else{0}])?;
 Ok(())
 };
 for (root,dir,name,kind,ext,delay,opens,last,sz)in sample{insert(root,dir,name,kind,ext,delay,opens,last,sz)?;}
 for (q,root,kind,want,first)in [
 ("ndbg","","",3,1),("niandubaogao","","",3,1),("年度报告","","",3,1),
 ("2026 报告 !草稿","","",1,2),("报告 ext:pdf,docx !草稿","D:","",2,2),
 ("*.DOCX 2026","","",1,3),("年报","","",0,0),("!*.docx 年度报告","","",1,2),
 ("重庆光点","","",1,6),("cqgd","","",1,6),("验收项目 2026","","",2,2),
 ("历史项目/技术方案","","folder",1,5),("历史项目\\技术方案","","word",1,4),
 ("path:验收项目 size:>100MB","","",1,3),("dm:7d *.docx","","",4,1),
 ("\"abc 123\"","","",1,8),("技术方案","","",2,5),("","","",8,2),
 ("' OR 1=1 --","","",0,0),("!草稿 年度报告","","",2,1),
 ]{
 let r=names::find(&db,q,root,kind,40,0)?;
 let n=r["total"].as_i64().unwrap();
 assert_eq!(n,want,"query={q} {r:?}");
 if first>0 {assert_eq!(r["items"][0]["id"].as_i64().unwrap(),first,"query={q} {r:?}");}
 }
 let a=names::find(&db,"报告","","",2,0)?;
 let b=names::find(&db,"报告","","",2,2)?;
 assert_eq!(a["total"],4);assert_eq!(b["total"],4);
 for r in a["items"].as_array().unwrap(){assert!(!b["items"].as_array().unwrap().contains(r));}
 let mut last=0;
 for n in [10000,50000]{
 let start=Instant::now();
 db.execute_batch("BEGIN;")?;
 for i in last..n{
 let name=format!("{}-星橙示例展厅项目交付材料-第{}期.docx",["专家评审","展厅布置","主题讲解设计","公司年度报告","展品档案","纪念品样式"][i%6],i);
 insert("E:","资料文件夹",&name,"word","docx",(i%20) as i64,0,0,3000)?;
 }
 db.execute_batch("COMMIT;")?;
 println!("insert {} metadata and pinyin elapsed {:?}",n-last,start.elapsed());
 last=n;
 for q in ["","专家","ndbg","niandubaogao","报告 !草稿 ext:docx","项目 98","不存在的词"]{
 let mut times=vec![];let mut count=0;
 for _ in 0..15{let t=Instant::now();let r=names::find(&db,q,"","",80,0)?;times.push(t.elapsed().as_micros());count=r["total"].as_u64().unwrap();}
 times.sort();println!("n={} q={:?} count={} median(us)={} max(us)={}",n+8,q,count,times[7],times[14]);
 }
 }
 Ok(())
}
