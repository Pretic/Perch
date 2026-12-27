"""Validate profile SQL and Windows routing on synthetic data for v1.0.1."""
from contextlib import closing, ExitStack
import json
from pathlib import Path
import re
import sqlite3

ROOT = Path(__file__).resolve().parents[1]
APP_ID, VERSION = 0x50455243, 26
STORE = "perch/src/store.rs"
MOVE = "perch/src/data_dir/relocation.rs"


def check(ok, label):
    if not ok:
        raise AssertionError(label)


def read(root, name):
    return (root / name).read_text(encoding="utf-8-sig")


def extract(source, pattern):
    hit = re.search(pattern, source, flags=re.S)
    check(hit, "Missing source fragment " + pattern)
    return hit[1]


def sql(source, prefix):
    return extract(source, r'"\s*(' + re.escape(prefix) + r'[^"]*)"')


def routing(root):
    """Check call order without touching the machine's actual LOCALAPPDATA."""
    sections = {
        "crates/platform/src/windows.rs": (
            "fn profile_root()", 'var_os("LOCALAPPDATA")', '.join("Perch")', '.join("Local")'),
        "perch/src/platform/windows/entry.rs": (
            'base.join("Perch.installed").is_file()', "data_dir::root(installed)?",
            'root.join(".perch-profile.lock")', ".try_lock()", "data_dir::resolve(&root)?",
            "App::start_at(data, installed)?"),
        "perch/src/data_dir.rs": (
            "profile_root as desktop", "super::relocation::active(root)",
            'dir.join("catalog.sqlite3")', "id == crate::store::APPLICATION_ID",
            "matches!(version, crate::store::SCHEMA_VERSION | crate::store::COMPACT_VERSION | crate::store::SPAN_VERSION)", "if installed", "return desktop()",
            "std::env::current_exe()?", ".parent()"),
        MOVE: ('const DB: &str = "catalog.sqlite3"', 'const LOCATION: &str = ".perch-index.json"',
               'const ID: &str = "index-location-id"', 'const SUBDIR: &str = "Perch-Index"',
               "fn active(", "root.join(LOCATION)", 'return validate(root.join("Data"))',
               "check_local(&path)", "let dir = validate(dir)?", "existing(&dir.join(DB))?",
               "!loc.id.is_empty()", "store::pref::<String>(&db, ID)? == loc.id"),
        "perch/src/lib.rs": (
            'serde(default, rename_all = "camelCase")', "struct Settings", "ocr_data: String",
            "struct Model", "if !path.try_exists()?", "store::init(db)?", "bootstrap::schedule(db, true)",
            "data_dir::relocation::create_first(&dir, initialize)?",
            "store::create_new(&path)?", "store::connect(&path)?", "store::init(&db)?",
            "preferences::restore(&db)?", "appearance::Appearance::load(&db)?"),
        "perch/src/bootstrap.rs": ("fn schedule(", "if fresh &&", "arm(db)?"),
        STORE: ("let app:", "let version:", "if app == APPLICATION_ID && matches!(version, SPAN_VERSION | COMPACT_VERSION | SCHEMA_VERSION)",
                "ensure!(ready,", "db.execute_batch(AUX_SCHEMA)?", "return Ok(())", "let empty = app == 0"),
    }
    version = int(extract(read(root, STORE), r"SCHEMA_VERSION: i64 = (\d+);"))
    check(version == VERSION, "catalog format")
    sections[MOVE] += ("fn create_first(", 'root.join("Data")', "fs::File::create_new(&file)?",
                       "initialize(&db)?", "wal_checkpoint(TRUNCATE)", "db.close()", ".sync_all()?",
                       "check()?;", "publish(&draft.file, &path)?", "store::connect(&path)")
    for path, snippets in sections.items():
        rest = read(root, path)
        for token in snippets:
            _, found, rest = rest.partition(token)
            check(found, path + " needs review around " + token)
    store = read(root, STORE)
    check(int(extract(store, r"APPLICATION_ID: i64 = (\w+);"), 0) == APP_ID, "Catalog identity")


def create_fixture(db, root, moved):
    """Extract the actual CREATE TABLE, view, trigger and preference statements."""
    store = read(root, STORE)
    ddl = (
        ("crates/search/src/lib.rs", "CREATE TABLE entries(id INTEGER PRIMARY KEY AUTOINCREMENT"),
        (STORE, "CREATE TABLE prefs("), (STORE, "CREATE TABLE IF NOT EXISTS cloud_names"),
        ("perch/src/recognition.rs", "CREATE TABLE IF NOT EXISTS ocr_runs"),
        ("perch/src/duplicates.rs", "CREATE INDEX IF NOT EXISTS dup_by_size"),
        ("crates/search/src/blocks.rs", "CREATE TABLE IF NOT EXISTS palette_v1"),
        ("crates/index/src/templates.rs", "CREATE TABLE IF NOT EXISTS form_base"),
        ("crates/index/src/templates.rs", "CREATE VIEW readable"),
    )
    for source, prefix in ddl:
        db.executescript(sql(read(root, source), prefix))
    db.execute(f"PRAGMA application_id={APP_ID}")
    db.execute("PRAGMA user_version=%d" % int(extract(store, r"SCHEMA_VERSION: i64 = (\d+);")))
    model = {"name": "fixture", "path": r"E:\本地模型\demo.gguf", "hash": "ab" * 32,
             "mt": 42, "bytes": 42}
    prefs = {"settings": {"ocrEngine": "paddle", "ocrData": r"D:\模型\OCR", "windowsRecent": True,
                          "threads": 3, "excluded": "cache"}, "theme": "neon", "model": model,
             "paused": True, "settings-revision": 12, "windowsRecentCutoff": 200}
    if moved:
        prefs["index-location-id"] = "0123456789abcdef"
    db.executemany(sql(store, "INSERT OR REPLACE INTO prefs VALUES(?,?)"),
                   [(k, json.dumps(v)) for k, v in prefs.items()])
    db.executescript("""
        INSERT INTO roots(path,sem) VALUES('reports',2);
        INSERT INTO active VALUES('reports');
        INSERT INTO body_ext VALUES('pdf');
        INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials,opens,last_open)
        VALUES('reports','reports/检查.pdf','检查.pdf','pdf','pdf',10,42,'jiancha','jc',7,123);
        INSERT INTO docs(root,path,name,ext,kind,mt,sz,n,err)
        VALUES('reports','reports/检查.pdf','检查.pdf','pdf','pdf',10,42,1,'');
        INSERT INTO c(d,pos,loc,body,h) VALUES(1,0,'第 2 页','设备检查记录',zeroblob(16));
        INSERT INTO ft(rowid,terms) VALUES(1,'设备 检查 记录');
        INSERT INTO tri(rowid,grams) VALUES(1,'PD- D-1 -12 123');
        INSERT INTO vec VALUES(1,1,X'01234567');
        INSERT INTO ocr_runs VALUES(1,'demo',2,0,'');
        INSERT INTO ocr_pages VALUES(1,2,'设备检查记录');
        INSERT INTO launch_usage VALUES('app',6,123);
        INSERT INTO rank_preferences VALUES(zeroblob(32),1,1,NULL,1.5,123);
    """)
    return prefs


def exercise(root, moved):
    with ExitStack() as resources:
        def open_memory():
            db = resources.enter_context(closing(sqlite3.connect(":memory:")))
            db.executescript("PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;")
            db.set_authorizer(lambda op, *_: sqlite3.SQLITE_DENY if op in
                              (sqlite3.SQLITE_ATTACH, sqlite3.SQLITE_DETACH) else sqlite3.SQLITE_OK)
            return db

        db = open_memory()
        prefs = create_fixture(db, root, moved)
        current = read(ROOT, STORE)
        ready = sql(current, "SELECT count(*)=11 FROM sqlite_schema")
        aux = sql(current, "CREATE TABLE IF NOT EXISTS cloud_names")
        lookup = sql(current, "SELECT v FROM prefs WHERE k=?")
        for _ in range(2):
            # Open the previous catalog snapshot through an independent SQLite connection.
            next_db = open_memory()
            db.commit()
            db.backup(next_db)
            db = next_db
            before = db.total_changes
            check(db.execute("PRAGMA application_id").fetchone() == (APP_ID,), "application_id")
            check(db.execute("PRAGMA user_version").fetchone() == (int(extract(read(root, STORE), r"SCHEMA_VERSION: i64 = (\d+);")),), "schema")
            check(db.execute(ready).fetchone() == (1,), "existing catalog not recognized")
            db.executescript(aux)
            for key, val in prefs.items():
                check(json.loads(db.execute(lookup, [key]).fetchone()[0]) == val, key)
            if not moved:
                check(db.execute(lookup, ["index-location-id"]).fetchone() is None, "unexpected pointer")
            check(db.execute("SELECT rowid FROM ft WHERE ft MATCH '检查'").fetchall() == [(1,)], "FTS")
            check(db.execute("SELECT rowid FROM tri WHERE tri MATCH '123'").fetchall() == [(1,)], "trigram")
            check(db.execute("SELECT loc,body FROM readable JOIN current_docs ON readable.d=current_docs.id")
                  .fetchall() == [("第 2 页", "设备检查记录")], "original evidence")
            check(db.execute("SELECT hex(q) FROM vec").fetchall() == [("01234567",)], "semantic vector")
            check(db.execute("SELECT path,sem,nv FROM roots").fetchall() == [("reports", 2, 1)], "root")
            check(db.execute("SELECT step,page,text FROM ocr_runs JOIN ocr_pages USING(e)").fetchall()
                  == [(2, 2, "设备检查记录")], "OCR checkpoint")
            check(db.execute("SELECT opens,last_open FROM entries").fetchall() == [(7, 123)], "history")
            check(db.execute("SELECT mass FROM rank_preferences").fetchall() == [(1.5,)], "ranking")
            check(db.execute("PRAGMA foreign_key_check").fetchall() == [], "foreign keys")
            check(db.total_changes == before, "opening an existing profile changed data")
        # Old exact preferences survive; a reset cascades through both new tables.
        db.execute("INSERT INTO rank_memory VALUES(zeroblob(32),1,1,0,1)")
        db.execute("INSERT INTO rank_prefix VALUES(zeroblob(32),zeroblob(32),1)")
        db.execute("DELETE FROM rank_preferences")
        for t in ["rank_memory","rank_prefix"]:
            check(db.execute("SELECT count(*) FROM "+t).fetchone()==(0,), "orphaned choices in "+t)
        check(db.execute("SELECT opens,last_open FROM entries").fetchall()==[(7,123)], "history after choices reset")
        db.execute("DROP VIEW readable")
        check(db.execute(ready).fetchone() == (0,), "incomplete catalog accepted")


def exercise_office_refresh(root):
    """Replay the exact SQL from store.rs, including an interrupted first open."""
    current = read(ROOT, STORE)
    present = sql(current, "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='office_cdata_refresh'")
    create = sql(current, "CREATE TABLE office_cdata_refresh(")
    seed = sql(current, "INSERT INTO office_cdata_refresh(d)")
    acknowledge = sql(current, "DELETE FROM office_cdata_refresh WHERE d=?")

    with closing(sqlite3.connect(":memory:")) as db:
        db.executescript("PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;")
        db.set_authorizer(lambda op, *_: sqlite3.SQLITE_DENY if op in
                          (sqlite3.SQLITE_ATTACH, sqlite3.SQLITE_DETACH) else sqlite3.SQLITE_OK)
        create_fixture(db, root, False)
        # Existing scope is PDF only. Pending work for disabled Office types
        # must remain dormant, without changing any pre-existing scope.
        db.executemany(
            "INSERT INTO docs(id,root,path,name,ext,kind,mt,sz,n,err) "
            "VALUES(?1,'reports','reports/'||?2,?2,?3,?4,20,50,?5,?6)",
            [(2, "账册.xlsx", "xlsx", "excel", 1, ""),
             (3, "说明.pptm", "pptm", "ppt", 0, "文档没有可提取的文字"),
             (4, "记录.docx", "docx", "word", 1, ""),
             (5, "加密.pptx", "pptx", "ppt", 0, "Office 文件已加密，需要密码"),
             (6, "台账.et", "et", "excel", 1, "")],
        )
        db.commit()
        before = db.execute("SELECT * FROM docs ORDER BY id").fetchall()

        def refresh():
            if not db.execute(present).fetchone():
                db.execute(create)
                db.execute(seed)

        db.execute("BEGIN IMMEDIATE")
        refresh()
        db.rollback()
        check(not db.execute(present).fetchone(), "incomplete migration survived rollback")
        db.execute("BEGIN IMMEDIATE")
        refresh()
        db.commit()
        check(db.execute("SELECT d,retry_after FROM office_cdata_refresh ORDER BY d").fetchall()
              == [(2, 0), (3, 0), (6, 0)], "incorrect Office refresh scope")
        check(db.execute("SELECT * FROM docs ORDER BY id").fetchall() == before, "changed original documents")
        check(db.execute("SELECT id FROM selected_docs").fetchall() == [(1,)], "expanded indexing scope")
        db.execute(acknowledge, (2,))
        db.execute("DELETE FROM docs WHERE id=6")
        db.commit()
        writes = db.total_changes
        refresh()
        check(db.total_changes == writes, "duplicate Office refresh work")
        check(db.execute("SELECT d FROM office_cdata_refresh").fetchall() == [(3,)], "incorrect queue cleanup")
        check(not db.execute("PRAGMA foreign_key_check").fetchall(), "Office refresh FK")
        check(db.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "Office migration integrity")


def main():
    routing(ROOT)
    for moved in (False, True):
        exercise(ROOT, moved)
    exercise_office_refresh(ROOT)
    print("PASS local profile routing, reopen, relocation and document refresh")


if __name__ == "__main__":
    main()
