"""Exercise Windows Recent's real SQLite reads using a temporary local index.

No Windows, live shortcuts, or personal data are needed. COM, policy checks,
path fingerprints and the final merge require separate Windows/Rust tests.
"""
import re
import sqlite3
import tempfile
from contextlib import closing
from pathlib import Path

root = Path(__file__).resolve().parents[1]
src = root / "perch" / "src"
store = (src / "store.rs").read_text(encoding="utf8")
search = (root / "crates/search/src/lib.rs").read_text(encoding="utf8")
recent = (src / "recommend/recent.rs").read_text(encoding="utf8")
native = (src / "recommend/recent/native.rs").read_text(encoding="utf8")


def extract(source, pattern):
    hits = re.findall(pattern, source, re.S)
    assert len(hits) == 1, pattern
    return hits[0]


tables = "\n".join(extract(store, rf"CREATE TABLE {name}\([^;]+;")
                   for name in ("prefs", "roots", "docs"))
entries = extract(search.split("pub fn init_entries(", 1)[1], r'db\.execute_batch\("(.*?)"\)\?;')
aux = extract(store, r'const AUX_SCHEMA: &str = "(.*?)";')
by_path = extract(native, r'"(SELECT id,kind,ext FROM entries [^"]+)"')
by_id = extract(recent, r'"(SELECT id, path, name, ext, kind, sz, mt FROM entries[^"]+)"')
pref = extract(recent, r'const PREF: &str = "([^"]+)";')
read_pref = extract(store, r'"(SELECT v FROM prefs WHERE k=\?)"')
write_pref = extract(store, r'"(INSERT OR REPLACE INTO prefs VALUES\(\?,\?\))"')
doc = r"D:\Reports\管理.docx"
folder = r"D:\Reports\资料"
cloud = r"D:\Reports\云盘.pdf"


def check(db, path):
    e = db.execute
    e("PRAGMA foreign_keys=ON")
    assert e("PRAGMA journal_mode=WAL").fetchone()[0] == "wal"
    db.executescript(tables + entries + aux)
    e("INSERT INTO roots(path) VALUES('reports')")
    old = '{"showRecent":true,"ranking":"smart"}'
    e(write_pref, ("settings", old))
    db.executemany(
        """INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials,opens,last_open)
           VALUES('reports',?,?,?,?,10,123,'','',?,?)""",
        [(doc, "管理.docx", "docx", "word", 2, 50),
         (folder, "资料", "", "folder", 0, 0),
         (cloud, "云盘.pdf", "pdf", "pdf", 0, 0)],
    )
    e("INSERT INTO cloud_names VALUES(3)")
    db.commit()
    db.executescript(aux)  # existing installation with no dismissal state
    before = db.total_changes
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as worker:
        lookup = worker.execute
        assert lookup(read_pref, (pref,)).fetchone() is None
        assert lookup(by_path, (doc,)).fetchone() == (1, "word", "docx")
        assert lookup(by_path, (folder,)).fetchone() == (2, "folder", "")
        for unavailable in (cloud, r"D:\Unindexed\其他.txt", "管理.docx", doc + "%"):
            assert lookup(by_path, (unavailable,)).fetchone() is None
        assert e(by_id, (1, 51)).fetchone() == (1, doc, "管理.docx", "docx", "word", 123, 10)
        for older in (1, 49, 50):
            assert e(by_id, (1, older)).fetchone() is None
        assert e(by_id, (2, 1)).fetchone()[0] == 2
        assert e(by_id, (3, 1)).fetchone() is None
        for sql, args in [(by_path, (doc,)), (by_id, (1, 51))]:
            plan = lookup("EXPLAIN QUERY PLAN " + sql, args).fetchall()
            assert not any("SCAN " in row[-1].upper() for row in plan), plan
        assert db.total_changes == before and worker.total_changes == 0
        assert e("SELECT sum(opens),max(last_open) FROM entries").fetchone() == (2, 50)

        # A read in progress pins its own snapshot. Recheck the current index
        # at display time so concurrent removal / cloud eviction takes effect.
        lookup("BEGIN")
        assert lookup(by_path, (folder,)).fetchone()[0] == 2
        e("INSERT INTO cloud_names VALUES(1)")
        e("DELETE FROM entries WHERE id=2")
        db.commit()
        assert lookup(by_path, (folder,)).fetchone()[0] == 2
        worker.rollback()
        for entry_id, item in [(1, doc), (2, folder)]:
            assert lookup(by_path, (item,)).fetchone() is None
            assert e(by_id, (entry_id, 100)).fetchone() is None

        # A failed clear must not leave a partial watermark.
        mask = '{"all":100,"single":{}}'
        e(write_pref, (pref, mask))
        db.rollback()
        assert lookup(read_pref, (pref,)).fetchone() is None
        e(write_pref, (pref, mask))
        e("DELETE FROM roots")
        db.commit()
        assert lookup(read_pref, (pref,)).fetchone() == (mask,)
        assert lookup(read_pref, ("settings",)).fetchone() == (old,)
        assert not lookup("SELECT 1 FROM cloud_names").fetchall()
        assert not lookup("SELECT 1 FROM entries").fetchall()
        assert not lookup("PRAGMA foreign_key_check").fetchall()
        assert lookup("PRAGMA integrity_check").fetchone() == ("ok",)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        index = Path(temp).resolve() / "test.sqlite"
        with closing(sqlite3.connect(index)) as db:
            check(db, index)
    print("PASS SQLite", sqlite3.sqlite_version,
          "Recent indexed reads, chronology, cloud filtering, WAL snapshots, deletion and clears")
