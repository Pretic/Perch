"""Exercise the host's actual SQLite source, not any user data or model."""
from pathlib import Path
import hashlib, re, sqlite3

root = Path(__file__).resolve().parents[1]
src = root / "perch" / "src"

def read(file):
    return file.read_text(encoding='utf8')
store,trace,search = [read(src / name) for name in ['store.rs','trace.rs','search.rs']]
tables = read(root / 'crates/search/src/lib.rs')
patches = read(root / 'crates/index/src/templates.rs')
def query(text, prefix):
    return re.search(r'"(' + re.escape(prefix) + r'[^"]*)"',text,re.S)[1]
base = re.search(r'const PIECE: &str = "([^"]+)";',trace,re.S)[1]
get = query(trace, "{PIECE} AND c.id=").replace("{PIECE}",base)
neighbor = query(trace, "{PIECE} AND c.d=? AND").replace("{PIECE}",base)
scoped = query(trace, "{PIECE} AND c.d=?1").replace("{PIECE}",base)
candidate = query(trace,"SELECT ft.rowid")
validate = query(trace,"SELECT d.mt,d.sz")
sample = query(trace,"SELECT pos,loc,body FROM readable")
semantic = query(search,"SELECT d.name,d.path,d.ext,d.n")
with sqlite3.connect(':memory:') as db:
    e=db.execute
    db.executescript(query(tables.split("pub fn init_entries")[1],"\n CREATE TABLE entries"))
    db.executescript(query(store,"\n CREATE TABLE prefs"))
    db.executescript(query(store,"CREATE TABLE IF NOT EXISTS cloud_names"))
    db.executescript(query(patches,"\n        CREATE TABLE IF NOT EXISTS form_base"))
    db.executescript(query(patches,"CREATE VIEW readable"))
    db.executescript("INSERT INTO body_ext VALUES('pdf'); INSERT INTO roots(path,sem) VALUES('r',2),('private',1);")
    for i,scope in enumerate(['r','r','private'],1):
        name = f'{i}.pdf'
        path = scope+'/'+name
        e("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,?, 'pdf','pdf',9,90,'','')",[scope,path,name])
        e("INSERT INTO docs(root,path,name,ext,kind,mt,sz,n,err) VALUES(?,?,?,'pdf','pdf',9,90,6,'')",[scope,path,name])
        for n in range(6):
            body=['封面','前言','书名','作品','小结','归档期限为15个工作日'][n]
            j=e('INSERT INTO c(d,pos,loc,body,h) VALUES(?,?,?,?,?)',[i,n,f'第 {n+1} 页',body,hashlib.sha256(body.encode()).digest()[:16]]).lastrowid
            parts = [body[x:x+2] for x in range(len(body)-1)]
            e("INSERT INTO ft(rowid,terms) VALUES(?,?)",[j," ".join(parts)])
    assert e(candidate,['"归档" AND "期限"','r','','',128]).fetchall() == [(12,),(6,)]
    assert not e(candidate,['"归档"','r','word','',128]).fetchall()
    assert not e(candidate,['"归档"','r','','txt',128]).fetchall()
    assert e(semantic,[1,1,False]).fetchone()[6]==""
    assert e(semantic,[1,1,True]).fetchone()[6]=="封面"
    assert e(semantic,[3,13,False]).fetchone()[6]=="封面"
    assert [r[0] for r in e(sample,[1,2,4,5])] == [0,2,4,5]
    hit = e(get,[6]).fetchone()
    assert hit[7]=="第 6 页" and hit[8].endswith("个工作日")
    assert hit == e(neighbor,[1,5]).fetchone() == e(scoped,[1,5,'r','pdf','pdf']).fetchone()
    assert not e(scoped,[1,5,'private','pdf','pdf']).fetchone()
    args=[1,5,'r/1.pdf',hit[9]]
    assert e(validate,args).fetchone() == (9,90)
    assert not e(validate,args[:3]+["stale"]).fetchone()
    assert not e(validate,[1,0]+args[2:]).fetchone()
    e("INSERT INTO cloud_names VALUES(1)")
    assert not e(validate,args).fetchone() and not e(get,[6]).fetchone()
    e("DELETE FROM cloud_names")
    e("UPDATE entries SET mt=10 WHERE id=1")
    assert not e(validate,args).fetchone() and not e(get,[6]).fetchone()
    assert e(candidate,['"归档"','r','','',128]).fetchall() == [(12,)]
print("PASS SQLite",sqlite3.sqlite_version,"trace queries: filters, copies, summary lane, page locations, semantic evidence, stale versions, cloud placeholders")
