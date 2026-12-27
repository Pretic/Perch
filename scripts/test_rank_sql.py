"""Exercise SQL extracted from the Rust sources. No user database required."""
from pathlib import Path
import re
import sqlite3

root = Path(__file__).resolve().parents[1] / "perch" / "src"
store = (root / "store.rs").read_text(encoding="utf8")
affinity = (root / "recommend" / "affinity.rs").read_text(encoding="utf8").split("#[cfg(test)]")[0]
schema = re.search(r'const AUX_SCHEMA: &str = "(.*?)";', store, re.S)[1]
sql = [" ".join(s.split()) for s in re.findall(r'"([^"]+)"', affinity)]
def statement(prefix):
    found = [q for q in sql if q.startswith(prefix)]
    assert len(found) == 1, (prefix, found)
    return found[0]

with sqlite3.connect(":memory:") as conn:
    e = conn.execute
    conn.executescript("""
        PRAGMA foreign_keys=ON;
        CREATE TABLE entries(id INTEGER PRIMARY KEY, opens INTEGER, last_open INTEGER);
        CREATE TABLE docs(id INTEGER PRIMARY KEY, ext TEXT, sz INTEGER, err TEXT);
        CREATE TABLE launch_usage(id TEXT PRIMARY KEY, opens INTEGER NOT NULL, last_open INTEGER NOT NULL) WITHOUT ROWID;
        INSERT INTO launch_usage VALUES('token',8,999);
    """)
    conn.executemany("INSERT INTO entries VALUES(?,2,12)", [(i,) for i in range(1,11)])
    conn.executescript(schema)
    conn.executescript(schema)
    assert e("SELECT opens FROM launch_usage").fetchone()[0] == 8
    assert e("SELECT count(*) FROM entries WHERE opens=2").fetchone()[0] == 10
    e(statement("INSERT INTO rank_salt"), [bytes(range(32))])
    assert e(statement("SELECT salt")).fetchone()[0] == bytes(range(32))
    put = statement("INSERT INTO rank_preferences")
    get = statement("SELECT p.target,p.mass,p.last_open,m.daytime")
    per_query = statement("DELETE FROM rank_preferences WHERE digest")
    expire = statement("DELETE FROM rank_preferences WHERE last_open")
    trim = statement("DELETE FROM rank_preferences WHERE (digest")
    count = lambda: e(statement("SELECT count(*)")).fetchone()[0]
    key = bytes(32)
    for i in range(1,11):
        e(put, (key,i,i,None,1.0,i))
        e(per_query, (key,8))
    assert [r[0] for r in e(get,(key,8))] == list(range(10,2,-1)) and count()==8
    e(put,(key,4,4,None,2.0,13))
    assert e(get,(key,8)).fetchone()==(4,2.0,13,None,None,None)
    e(statement("INSERT INTO rank_memory"),(key,4,1.5,0.5,2))
    assert e(get,(key,8)).fetchone()==(4,2.0,13,1.5,0.5,2)
    e("DELETE FROM entries WHERE id=4")
    assert count()==7
    e(put,(key,-1,None,'token',1.0,123))
    assert count()==8
    e("DELETE FROM launch_usage WHERE id='token'")
    assert count()==7
    e(expire,(10,))
    assert count()==0
    conn.executemany(put, ((n.to_bytes(32,'big'),1,1,None,1.0,n) for n in range(4101)))
    e(trim,(4096,))
    assert count()==4096
    assert not e(get,(key,8)).fetchall()
    assert not e("PRAGMA foreign_key_check").fetchall()
    assert e("PRAGMA integrity_check").fetchone()[0]=='ok'
print("PASS SQLite",sqlite3.sqlite_version,"upgrade, bounded terms, upsert, lifetime, expiry and global cap")
