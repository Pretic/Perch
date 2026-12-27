//! One scope shared by the file scanner, read-on-demand and stored queries.
//! An empty list is deliberate.
use super::*;

const GROUPS: [(&str, &[&str]); 8] = [
    ("word", &["wps", "wpt", "doc", "dot", "rtf", "docx", "docm", "dotx", "dotm"]),
    ("excel", &["et", "ett", "xls", "xlt", "xlsx", "xlsm", "xltx", "xltm"]),
    (
        "ppt",
        &["dps", "dpt", "ppt", "pot", "pps", "pptx", "pptm", "potx", "potm", "ppsx", "ppsm"],
    ),
    ("pdf", &["pdf"]),
    ("text", &["txt", "md", "markdown", "csv", "tsv"]),
    (
        "other",
        &["log", "json", "xml", "html", "htm", "yaml", "yml"],
    ),
    ("image", &["png", "jpg", "jpeg", "bmp", "tif", "tiff"]),
    ("ofd", &["ofd"]),
];
pub(crate) const MB: i64 = 1024 * 1024;
pub(crate) fn check_size(db: &Connection, p: &Path, size: i64) -> Result<()> {
    if size > 50 * MB {
        let cap: Option<i64> = db
            .prepare_cached("SELECT max_bytes FROM body_limits WHERE ext=?")?
            .query_row([store::ext(p)], |r| r.get(0))
            .optional()?;
        if let Some(cap) = cap {
            ensure!(
                size <= cap,
                "文件超过 {} MB，仅收录文件名。可在「设置 → 索引」调整上限。",
                cap / MB
            );
        }
    }
    Ok(())
}
impl Settings {
    // The old catalog already knows the filenames. Retag them in place once,
    // without parsing invoices, changing body_ext or disturbing entry IDs.
    pub(crate) fn upgrade_ofd(&self, db: &Connection) -> Result<()> {
        if db
            .prepare_cached("SELECT 1 FROM body_limits WHERE ext='ofd'")?
            .exists([])?
        {
            return Ok(());
        }
        let tx = db.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO body_limits(ext,max_bytes) VALUES('ofd',?)",
            [i64::from(self.pdf_max_mb) * MB],
        )?;
        tx.execute(
            "UPDATE entries SET kind='ofd' WHERE ext='ofd' AND kind='other'",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    // The .dot limit marks the legacy migration, template limits mark the
    // template migration. The normal scan (including its versioned NTFS policy)
    // discovers document bodies after retagging. Do not rerun the old repair
    // queue just because a template category was added.
    pub(crate) fn upgrade_office(&self, db: &Connection) -> Result<()> {
        const LEGACY: &str = "SELECT 1 FROM body_limits WHERE ext='dot'";
        const TEMPLATES: &str = "SELECT 1 WHERE
            (SELECT count(*) FROM body_limits WHERE ext IN ('wpt','ett','dpt'))=3";
        if db.prepare_cached(LEGACY)?.exists([])? && db.prepare_cached(TEMPLATES)?.exists([])? {
            return Ok(());
        }
        let tx = rusqlite::Transaction::new_unchecked(
            db, rusqlite::TransactionBehavior::Immediate
        )?;
        let legacy = !tx.prepare(LEGACY)?.exists([])?;
        let templates = !tx.prepare(TEMPLATES)?.exists([])?;
        if legacy || templates {
            self.apply_scope(&tx)?;
        }
        if templates {
            tx.execute_batch(
                "UPDATE entries SET kind=CASE ext WHEN 'wpt' THEN 'word'
                   WHEN 'ett' THEN 'excel' ELSE 'ppt' END
                 WHERE kind='other' AND ext IN ('wpt','ett','dpt');"
            )?;
        }
        if legacy {
            tx.execute_batch(
                "UPDATE entries SET kind=CASE ext WHEN 'dot' THEN 'word'
                   WHEN 'xlt' THEN 'excel' ELSE 'ppt' END
                 WHERE kind='other' AND ext IN ('dot','xlt','pot','pps');
                 INSERT OR IGNORE INTO office_cdata_refresh(d)
                 SELECT id FROM docs WHERE err!='' AND ext IN
                   ('doc','dot','rtf','docx','docm','dotx','dotm','xls','xlt',
                    'xlsx','xlsm','xltx','xltm','ppt','pot','pps','pptx','pptm',
                    'potx','potm','ppsx','ppsm','wps','dps','et');"
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    // OFD shares the PDF byte limit but has its own opt-in switch.
    // Preserve the original seven-value fingerprint for unchanged scopes.
    // Keep a single policy for rule
    // fingerprints, rescan detection, preview limits and scheduled work.
    pub(crate) fn size_caps(&self) -> [u32; 7] {
        [
            self.word_max_mb,
            self.excel_max_mb,
            self.ppt_max_mb,
            self.pdf_max_mb,
            self.text_max_mb,
            self.other_max_mb,
            self.image_max_mb,
        ]
    }
    fn limits(&self) -> impl Iterator<Item = (&'static [&'static str], i64)> {
        GROUPS
            .into_iter()
            .zip(self.size_caps().into_iter().chain([self.pdf_max_mb]))
            .map(|((_, exts), mb)| (exts, i64::from(mb) * MB))
    }
    pub(crate) fn within_limit(&self, ext: &str, size: i64) -> bool {
        size <= 50 * MB
            || self
                .limits()
                .all(|(exts, cap)| size <= cap || !exts.contains(&ext))
    }
    pub(crate) fn apply_scope(&self, db: &Connection) -> Result<()> {
        let prior = db
            .prepare_cached("SELECT ext,max_bytes FROM body_limits")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        let mut changed = HashMap::new();
        for (exts, cap) in self.limits() {
            for &ext in exts {
                let old = prior.get(ext).copied().unwrap_or(i64::MAX);
                if old != cap {
                    db.prepare_cached(
                        "INSERT INTO body_limits(ext,max_bytes) VALUES(?,?)
                         ON CONFLICT(ext) DO UPDATE SET max_bytes=excluded.max_bytes",
                    )?
                    .execute(params![ext, cap])?;
                    changed.insert(ext, (old, cap));
                }
            }
        }
        self.effective().apply(db)?;
        if changed.is_empty()
            || !db.query_row("SELECT EXISTS(SELECT 1 FROM roots WHERE sem!=0)", [], |r| {
                r.get::<_, bool>(0)
            })?
        {
            return Ok(());
        }

        // Only visit chunk lists of documents crossing a limit. Avoid scanning
        // every chunk and vector when a user adjusts a single setting.
        let smallest = changed.values().map(|&(a, b)| a.min(b)).min().unwrap();
        let mut docs = db.prepare_cached(
            "SELECT d.id,d.ext,d.sz,r.sem FROM docs d
            JOIN roots r ON d.root=r.path WHERE d.sz>? AND r.sem!=0",
        )?;
        let mut rows = docs.query([smallest])?;
        while let Some(row) = rows.next()? {
            let ext = row.get_ref(1)?.as_str()?;
            let Some(&(old, new)) = changed.get(ext) else {
                continue;
            };
            let size = row.get::<_, i64>(2)?;
            if (size <= old) == (size <= new) {
                continue;
            }
            let id = row.get::<_, i64>(0)?;
            if size > new {
                db.prepare_cached("DELETE FROM jobs WHERE id IN (SELECT id FROM c WHERE d=?)")?
                    .execute([id])?;
            } else if self.effective().includes(ext) {
                let mode = row.get::<_, i64>(3)?;
                db.prepare_cached(
                    "INSERT OR IGNORE INTO jobs(id)
                    SELECT c.id FROM c LEFT JOIN vec v ON v.id=c.id
                    WHERE c.d=? AND (?=1 OR c.pos=0) AND v.id IS NULL",
                )?
                .execute([id, mode])?;
                if mode == 2 {
                    db.prepare_cached(
                        "INSERT OR IGNORE INTO fast_queue(id)
                        SELECT c.id FROM c JOIN jobs j ON j.id=c.id
                        WHERE c.d=? AND c.pos=0",
                    )?
                    .execute([id])?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn effective(&self) -> BodyTypes {
        BodyTypes((self.body_types.0 & !64) | if self.ocr && self.ocr_images { 64 } else { 0 })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BodyTypes(u8);
impl Default for BodyTypes {
    fn default() -> Self {
        Self(31)
    }
}
impl BodyTypes {
    fn groups(self) -> impl Iterator<Item = (&'static str, &'static [&'static str])> {
        GROUPS
            .into_iter()
            .enumerate()
            .filter_map(move |(i, g)| (self.0 & (1 << i) != 0).then_some(g))
    }
    pub fn includes(self, ext: &str) -> bool {
        self.groups()
            .any(|(_, extensions)| extensions.contains(&ext))
    }
    pub fn empty(self) -> bool {
        self.0 == 0
    }
    // Run within the transaction that writes settings. Park cached text and
    // vectors for disabled types. Only unfinished embedding jobs are removed.
    pub fn apply(self, db: &Connection) -> Result<()> {
        let mut st = db.prepare("SELECT ext FROM body_ext")?;
        let db_ext = st
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        let wanted: HashSet<&str> = self
            .groups()
            .flat_map(|(_, exts)| exts.iter().copied())
            .collect();
        if db_ext.len() == wanted.len() && wanted.iter().all(|s| db_ext.contains(*s)) {
            return Ok(());
        }
        db.execute("DELETE FROM body_ext", [])?;
        for ext in &wanted {
            db.execute("INSERT INTO body_ext VALUES(?)", [ext])?;
        }
        if !db.query_row("SELECT EXISTS(SELECT 1 FROM roots WHERE sem!=0)", [], |r| {
            r.get::<_, bool>(0)
        })? {
            return Ok(());
        }
        if db.query_row("SELECT EXISTS(SELECT 1 FROM jobs)", [], |r| {
            r.get::<_, bool>(0)
        })? {
            db.execute("DELETE FROM jobs WHERE id IN (SELECT c.id FROM docs d JOIN c ON c.d=d.id WHERE d.ext NOT IN body_ext)",[])?;
        }
        for ext in wanted.into_iter().filter(|e| !db_ext.contains(*e)) {
            db.execute("INSERT OR IGNORE INTO jobs(id) SELECT c.id FROM selected_docs d JOIN roots r ON r.path=d.root JOIN c ON c.d=d.id LEFT JOIN vec v ON v.id=c.id WHERE d.ext=? AND (r.sem=1 OR (r.sem=2 AND c.pos=0)) AND v.id IS NULL",[ext])?;
            db.execute("INSERT OR IGNORE INTO fast_queue(id) SELECT c.id FROM selected_docs d JOIN roots r ON r.path=d.root JOIN c ON c.d=d.id AND c.pos=0 JOIN jobs j ON j.id=c.id WHERE d.ext=? AND r.sem=2",[ext])?;
        }
        Ok(())
    }
}
impl Serialize for BodyTypes {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_seq(self.groups().map(|(name, _)| name))
    }
}
impl<'de> Deserialize<'de> for BodyTypes {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let items = Vec::<String>::deserialize(d)?;
        let mut mask = 0;
        for s in items {
            let pos = GROUPS
                .iter()
                .position(|(key, _)| *key == s)
                .ok_or_else(|| serde::de::Error::custom("无法识别的正文文档类型"))?;
            mask |= 1 << pos;
        }
        Ok(Self(mask))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn template_upgrade_preserves_selection_and_avoids_old_retry_queue() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute_batch("DELETE FROM body_limits WHERE ext IN ('wpt','ett','dpt');
            DELETE FROM body_ext WHERE ext IN ('wpt','ett','dpt');
            INSERT INTO roots(path) VALUES('office');
            INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials,opens) VALUES
              (10,'office','office/a.WPT','a.WPT','wpt','other',1,1,'','',6),
              (11,'office','office/b.ett','b.ett','ett','other',1,1,'','',7),
              (12,'office','office/c.dpt','c.dpt','dpt','other',1,1,'','',8),
              (13,'office','office/z.ett','z.ett','ett','folder',1,1,'','',0);
            INSERT INTO docs(id,root,path,name,kind,ext,sz,n,err) VALUES
              (4,'office','office/a.doc','a.doc','word','doc',30,0,'unsupported');")?;
        let s = Settings {
            body_types: BodyTypes(5), word_max_mb: 52, excel_max_mb: 53,
            ppt_max_mb: 54, ..Default::default()
        };
        s.upgrade_office(&db)?;
        s.upgrade_office(&db)?;
        for (i,(ext,kind)) in [("wpt","word"),("ett","excel"),("dpt","ppt")].into_iter().enumerate() {
            let i = i as i64;
            assert_eq!(store::kind(ext),kind);
            assert!(db.prepare("SELECT 1 FROM entries WHERE id=? AND kind=? AND opens=?")?
                .exists(params![10+i,kind,6+i])?);
            assert_eq!(db.prepare("SELECT 1 FROM body_ext WHERE ext=?")?.exists([ext])?,kind!="excel");
            let cap = (52+i)*MB;
            let path = PathBuf::from(format!("template.{ext}"));
            check_size(&db,&path,cap)?;
            assert!(check_size(&db,&path,cap+1).is_err());
        }
        assert!(db.prepare("SELECT 1 FROM entries WHERE id=13 AND kind='folder'")?.exists([])?);
        assert!(!db.prepare("SELECT 1 FROM office_cdata_refresh")?.exists([])?);
        Ok(())
    }

    #[test]
    fn old_office_upgrade_keeps_ids_limits_and_disabled_groups() -> Result<()> {
        let db=Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute_batch("DELETE FROM body_limits WHERE ext IN ('doc','dot','rtf','xls','xlt','ppt','pot','pps');
            DELETE FROM body_ext WHERE ext IN ('doc','dot','rtf','xls','xlt','ppt','pot','pps');
            INSERT INTO roots(path) VALUES('office');
            INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials,opens)
              VALUES('office','office/a.dot','a.dot','dot','other',1,3,'','',7);
            INSERT INTO docs(id,root,path,name,kind,ext,sz,n,err) VALUES
              (10,'office','office/a.docx','a.docx','word','docx',30,0,'broken ZIP'),
              (11,'office','office/a.xls','a.xls','excel','xls',30,1,''),
              (12,'office','office/a.pdf','a.pdf','pdf','pdf',30,0,'scan');")?;
        let s=Settings{body_types:BodyTypes(5),word_max_mb:65, ..Default::default()};
        s.upgrade_office(&db)?;
        assert!(db.prepare("SELECT 1 FROM entries WHERE id=1 AND opens=7 AND kind='word'")?.exists([])?);
        assert!(check_size(&db,Path::new("a.DoC"),66*MB).is_err());
        for ext in ["doc","rtf","dot","pps","ppt","pot","xls","xlt","xlsx","ofd"] {
            assert_eq!(db.prepare("SELECT 1 FROM body_ext WHERE ext=?")?.exists([ext])?,s.body_types.includes(ext));
        }
        assert_eq!(db.query_row("SELECT group_concat(d) FROM office_cdata_refresh",[],|r|r.get::<_,String>(0))?,"10");
        db.execute("DELETE FROM office_cdata_refresh",[])?;
        s.upgrade_office(&db)?;
        assert!(!db.prepare("SELECT 1 FROM office_cdata_refresh")?.exists([])?);
        Ok(())
    }

    #[test]
    fn ofd_upgrade_preserves_scope_and_history() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute_batch(
            "DELETE FROM body_limits WHERE ext='ofd';
            INSERT INTO roots(path) VALUES('office');
            INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials,opens)
            VALUES('office','office/a.OFD','a.OFD','ofd','other',1,3,'','',7);
            INSERT INTO cloud_names VALUES(last_insert_rowid());",
        )?;
        let mut s = Settings::default();
        s.pdf_max_mb = 157;
        assert!(!s.effective().includes("ofd"));
        s.upgrade_ofd(&db)?;
        s.upgrade_ofd(&db)?;
        assert!(db
            .prepare("SELECT 1 FROM entries JOIN cloud_names ON id=e WHERE kind='ofd' AND opens=7")?
            .exists([])?);
        assert!(!db
            .prepare("SELECT 1 FROM body_ext WHERE ext='ofd'")?
            .exists([])?);
        assert!(!db.prepare("SELECT 1 FROM docs")?.exists([])?);
        assert!(check_size(&db, Path::new("a.OFD"), 158 * MB).is_err());
        s.body_types = BodyTypes(128);
        s.apply_scope(&db)?;
        assert!(db
            .prepare("SELECT 1 FROM body_ext WHERE ext='ofd'")?
            .exists([])?);
        assert!(!s.effective().includes("pdf"));
        Ok(())
    }

    #[test]
    fn all_scopes_and_default_settings() -> Result<()> {
        for mask in 0..=u8::MAX {
            let set = BodyTypes(mask);
            assert_eq!(set, serde_json::from_value(serde_json::to_value(set)?)?);
            for (i, (_, exts)) in GROUPS.iter().enumerate() {
                for ext in *exts {
                    assert!(parser::supported(ext) || ocr::supported(ext));
                    assert_eq!(set.includes(ext), mask & (1 << i) != 0);
                }
            }
        }
        let default = Settings::default();
        assert_eq!(default.body_types, BodyTypes(31));
        assert!(default.auto_follow);
        assert!(serde_json::from_value::<Settings>(json!({"bodyTypes":true})).is_err());
        assert!(serde_json::from_value::<Settings>(json!({"bodyTypes":["bad"]})).is_err());
        Ok(())
    }
    #[test]
    fn all_file_limits_are_applied() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        let mut settings: Settings =
            serde_json::from_value(json!({"wordMaxMb":116,"excelMaxMb":231}))?;
        assert_eq!(settings.size_caps(), [116, 231, 300, 200, 50, 50, 50]);
        settings.ocr = true;
        settings.ocr_images = true;
        settings.body_types = BodyTypes(63);
        store::set(&db, "settings", &settings)?;
        settings.apply_scope(&db)?;
        for (extensions, cap) in settings.limits() {
            for ext in extensions {
                assert!(settings.within_limit(ext, cap));
                assert!(!settings.within_limit(ext, cap + 1));
                let name = format!("test.{ext}");
                check_size(&db, Path::new(&name), cap)?;
                assert!(check_size(&db, Path::new(&name), cap + 1).is_err());
            }
        }
        Ok(())
    }
    #[test]
    fn size_crossings_only_requeue_affected_jobs() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute_batch("INSERT INTO roots(path,sem) VALUES('deck',1),('pdfs',2)")?;
        for (r, e, cap) in [("deck", "pptx", 300), ("pdfs", "pdf", 200)] {
            store::insert(
                &db,
                r,
                &format!("{r}/item.{e}"),
                1,
                cap * MB,
                &[
                    ("p".into(), "审查意见".into()),
                    ("q".into(), "复核资料".into()),
                ],
                "",
            )?;
        }
        let count = |t: &str| {
            db.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| {
                r.get::<_, usize>(0)
            })
        };
        let mut s = Settings::default();
        assert_eq!(count("jobs")?, 3);
        s.ppt_max_mb = 299;
        s.apply_scope(&db)?;
        assert_eq!(count("jobs")?, 1);
        s.pdf_max_mb = 199;
        s.apply_scope(&db)?;
        assert_eq!((count("jobs")?, count("fast_queue")?), (0, 0));
        s.ppt_max_mb = 300;
        s.pdf_max_mb = 200;
        s.apply_scope(&db)?;
        assert_eq!((count("jobs")?, count("fast_queue")?), (3, 1));
        Ok(())
    }
    #[test]
    fn pending_jobs_obey_scope_and_cache_survives() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute_batch("INSERT INTO roots(path,sem) VALUES('report',1),('table',2)")?;
        for (r, e) in [("report", "docx"), ("table", "xlsx")] {
            store::insert(
                &db,
                r,
                &format!("{r}/x.{e}"),
                1,
                1,
                &[("p".into(), "相同的测试内容".into())],
                "",
            )?;
        }
        let old = store::next_batch(&mut db)?;
        BodyTypes(1).apply(&db)?;
        store::write_batch(&mut db, &old, vec![vec![0.2; 1024]], &Model::default())?;
        let active = store::next_batch(&mut db)?;
        assert_eq!(active[0].1, 1);
        store::write_batch(&mut db, &active, vec![vec![0.2; 1024]], &Model::default())?;
        BodyTypes(0).apply(&db)?;
        assert!(store::next_batch(&mut db)?.is_empty());
        BodyTypes(3).apply(&db)?;
        assert_eq!(store::next_batch(&mut db)?[0].1, 2);
        assert_eq!(
            db.query_row("SELECT count(*) FROM vec", [], |r| r.get::<_, usize>(0))?,
            1
        );
        Ok(())
    }
}
