//! One low priority worker per active pass. Queue and page checkpoints are
//! independent of the normal name and text scanner. No decoding in write transactions.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch("
    CREATE TABLE IF NOT EXISTS ocr_runs(
      e INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
      stamp TEXT NOT NULL, step INTEGER NOT NULL DEFAULT 0,
      finished INTEGER NOT NULL DEFAULT 0, err TEXT NOT NULL DEFAULT ''
    );
    CREATE INDEX IF NOT EXISTS failed_ocr ON ocr_runs(e) WHERE err!='';
    CREATE TABLE IF NOT EXISTS ocr_pages(
      e INTEGER NOT NULL REFERENCES ocr_runs(e) ON DELETE CASCADE,
      page INTEGER NOT NULL, text TEXT NOT NULL, PRIMARY KEY(e,page)
    ) WITHOUT ROWID;
    CREATE TRIGGER IF NOT EXISTS invalidate_ocr AFTER UPDATE OF mt,sz ON entries
    WHEN old.mt!=new.mt OR old.sz!=new.sz BEGIN DELETE FROM ocr_runs WHERE e=new.id; END;
    CREATE TRIGGER IF NOT EXISTS deactivate_ocr AFTER DELETE ON active BEGIN
      DELETE FROM ocr_runs WHERE e IN (SELECT id FROM entries WHERE root=old.root AND kind IN ('image','pdf'));
    END;")?;
    Ok(())
}
pub(super) fn validate(engine: &str, data: &str) -> Result<()> {
    ensure!(
        matches!(engine, "auto" | "windows" | "tesseract" | "paddle"),
        "请选择 OCR 引擎"
    );
    ensure!(
        data.len() <= 8192
            && (data.is_empty() || Path::new(data).is_absolute())
            && !data.contains('\0'),
        "请选择有效的本地模型目录"
    );
    Ok(())
}
// On Windows "auto" uses only an OCR language already installed by the OS.
// A previous installation's tessdata, or an old saved path, is not consent
// to switch engines. The non-Windows adapter still uses system Tesseract.
pub(super) fn effective_engine(engine: &str) -> &str {
    if engine != "auto" {
        return engine;
    }
    if cfg!(windows) { "windows" } else { "tesseract" }
}
fn resolve(engine: &str, data: &str) -> Result<(&'static str, String)> {
    validate(engine, data)?;
    match effective_engine(engine) {
        "paddle" => Ok(("paddle", ocr::probe("paddle", data)?)),
        "windows" => Ok(("windows", ocr::probe("windows", "")?)),
        "tesseract" => {
            let explicit = if engine == "auto" { "" } else { data };
            Ok(("tesseract", ocr::probe("tesseract", explicit)?))
        }
        _ => bail!("请选择 OCR 引擎"),
    }
}
pub(super) fn probe(engine: &str, data: &str) -> Result<Value> {
    let (key, detail) = resolve(engine, data)?;
    if key == "paddle" {
        ocr::release()
    }
    Ok(json!({"engine":key,"detail":detail}))
}
pub(super) fn image_page(db: Connection, v: &Value) -> Result<Value> {
    let id = v["doc"].as_i64().context("缺少图片编号")?;
    let sql = if v["entry"] == true {
        "SELECT path,mt,sz,id FROM entries WHERE id=? AND kind='image'"
    } else {
        "SELECT d.path,d.mt,d.sz,e.id FROM docs d JOIN entries e USING(path,mt,sz) WHERE d.id=? AND e.kind='image'"
    };
    let (path, mt, sz, entry): (String, i64, i64, i64) = db
        .query_row(sql, [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .context("图片已移动，请重新搜索")?;
    let p = Path::new(&path);
    store::require_local_entry(&db, entry)?;
    scope::check_size(&db, p, sz)?;
    drop(db);
    ensure!(
        v["expectedPath"] == path && scanner::local_stat(p)? == (mt, sz),
        "图片已更新，请重新搜索"
    );
    let image = ocr::thumbnail(p, 1440)?;
    ensure!(
        scanner::local_stat(p)? == (mt, sz),
        "图片已更新，请重新搜索"
    );
    Ok(json!({"image":image,"total":1,"page":1}))
}
#[derive(Default, Serialize)]
struct Progress {
    active: bool,
    done: usize,
    processed: usize,
    reused: usize,
    waiting: usize,
    total: usize,
    page: i32,
    pages: i32,
    current: String,
    engine: String,
    error: String,
}
#[derive(Default)]
pub(super) struct Worker {
    state: Mutex<Progress>,
    flags: Mutex<(bool, bool)>,
}
impl Worker {
    pub(super) fn status(&self) -> Value {
        json!(*self.state.lock().unwrap())
    }
}
pub(super) fn kick(app: &Arc<App>) {
    let mut f = app.recognition.flags.lock().unwrap();
    if f.0 {
        f.1 = true;
        return;
    }
    f.0 = true;
    let a = app.clone();
    if let Err(err) = thread::Builder::new()
        .name("Perch-OCR".into())
        .spawn(move || {
            #[cfg(windows)]
            unsafe {
                use windows::Win32::System::Threading::*;
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            loop {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&a)))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("OCR 工作线程异常")));
                {
                    let mut s = a.recognition.state.lock().unwrap();
                    s.active = false;
                    s.waiting = 0;
                    if let Err(e) = r {
                        s.error = format!("{e:#}")
                    }
                }
                let mut f = a.recognition.flags.lock().unwrap();
                if !f.1 || a.blocked() {
                    *f = (false, false);
                    break;
                }
                f.1 = false;
            }
        })
    {
        f.0 = false;
        app.recognition.state.lock().unwrap().error = err.to_string();
    }
}
struct Item {
    id: i64,
    root: String,
    path: String,
    mt: i64,
    sz: i64,
    pdf: bool,
    step: i32,
    plan: Option<PdfPlan>,
}
struct Pass<'a> {
    a: &'a App,
    v: usize,
    s: Settings,
    engine: String,
    data: String,
    stamp: String,
    batch: ocr::Batch,
}
impl Drop for Pass<'_> {
    fn drop(&mut self) {
        if self.engine == "paddle" {
            ocr::release()
        }
    }
}
impl Pass<'_> {
    fn valid(&self) -> bool {
        !self.a.blocked()
            && self.v == self.a.version.load(SeqCst)
            && !(self.s.battery && scanner::on_battery())
    }
    fn wait(&self) -> bool {
        while self.valid() && self.a.yield_index() {
            thread::sleep(self.a.foreground.delay());
        }
        self.valid()
    }
    fn prepare(&mut self) -> Result<()> {
        if self.engine.is_empty() {
            let (engine, detail) = resolve(&self.s.ocr_engine, &self.data)?;
            self.engine = engine.to_owned();
            self.a.recognition.state.lock().unwrap().engine = detail;
        }
        Ok(())
    }
    fn read(
        &mut self,
        p: &Path,
        pdf: Option<&parser::PdfDocument>,
        n: i32,
    ) -> Result<(String, bool)> {
        self.prepare()?;
        if let Some(document) = pdf {
            self.batch.page(document, n, &self.engine, &self.data)
        } else {
            self.batch.image(p, &self.engine, &self.data)
        }
    }
}
pub(super) fn engine_stamp(s: &Settings, data: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"ocr-v1");
    hasher.update(&s.ocr_engine);
    hasher.update(data);
    if s.ocr_engine == "paddle" {
        // Both models and the dictionary are pinned by hash in ocr/paddle.rs.
        hasher.update(b"PP-OCRv5-mobile-v1");
    } else if s.ocr_engine == "tesseract" && !data.trim().is_empty() {
        let input = Path::new(data.trim());
        let root = if input.extension().is_some_and(|x| x.eq_ignore_ascii_case("traineddata")) {
            input.parent().unwrap_or(input)
        } else {
            input
        };
        for lang in ["chi_sim", "chi_tra", "eng"] {
            let path = root.join(format!("{lang}.traineddata"));
            // The stamp is computed before probing the selected language.
            // Never stat a network location supplied by an old preference.
            let Ok(_locks) = local_models::pin(&path) else { continue };
            if let Ok((mt, sz)) = stat(&path) {
                hasher.update(mt.to_le_bytes());
                hasher.update(sz.to_le_bytes());
            }
        }
    }
    format!("{:x}", hasher.finalize())
}

// A PDF rejected for excessive expansion must not fall back to rendering
// every page. A changed file gets a fresh opportunity on its next scan.
const CANDIDATES: &str = " FROM entries e JOIN active a ON e.root=a.root LEFT JOIN ocr_runs r ON r.e=e.id
      WHERE e.id>?1 AND ((?2 AND e.kind='pdf') OR (?3 AND e.kind='image')) AND e.ext IN body_ext AND (e.sz<=50*1048576 OR NOT EXISTS(SELECT 1 FROM body_limits b WHERE b.ext=e.ext AND e.sz>b.max_bytes))
      AND (r.e IS NULL OR r.stamp!=?4 OR r.finished=0) AND e.id NOT IN cloud_names
      AND (e.kind!='pdf' OR NOT EXISTS(SELECT 1 FROM docs d WHERE d.path=e.path
           AND d.mt=e.mt AND d.sz=e.sz AND instr(d.err,?5)>0))";

// Independent keyset cursors prevent thousands of PDFs from hiding a new
// image, or vice versa. Do not hold a SQLite snapshot while processing a file.
struct Cursor {
    pdf: bool,
    after: i64,
    end: bool,
    pending: VecDeque<Item>,
}
impl Cursor {
    fn new(pdf: bool, enabled: bool) -> Self {
        Self {
            pdf,
            after: 0,
            end: !enabled,
            pending: VecDeque::new(),
        }
    }
    fn empty(&self) -> bool {
        self.end && self.pending.is_empty()
    }
    fn next(&mut self, db: &Connection, stamp: &str) -> Result<Option<Item>> {
        if !self.end && self.pending.is_empty() {
            let sql = format!(
                "SELECT e.id,e.root,e.path,e.mt,e.sz,CASE WHEN r.stamp=?4 THEN r.step ELSE 0 END
                {CANDIDATES} ORDER BY e.id LIMIT 64"
            );
            let mut batch = db
                .prepare_cached(&sql)?
                .query_map(
                    (
                        self.after,
                        self.pdf,
                        !self.pdf,
                        stamp,
                        parser::EXPANSION_LIMIT,
                    ),
                    |r| {
                        Ok(Item {
                            id: r.get(0)?,
                            root: r.get(1)?,
                            path: r.get(2)?,
                            mt: r.get(3)?,
                            sz: r.get(4)?,
                            pdf: self.pdf,
                            step: r.get(5)?,
                            plan: None,
                        })
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            self.end = batch.len() < 64;
            if let Some(last) = batch.last() {
                self.after = last.id;
            }
            // Only sort a bounded group. A checkpoint gets preference after a restart.
            if self.pdf {
                batch.sort_unstable_by_key(|t| (t.step == 0, t.sz, t.id));
            }
            self.pending = batch.into();
        }
        Ok(self.pending.pop_front())
    }
}

// A bounded rotating set prevents a 300-page job from monopolizing the
// worker, but never pushes its continuation to the tail of a whole drive.
const MAX_WAITING: usize = 4;
const IMAGE_TURN: usize = 3;
const PAGE_TURN: usize = 4;
#[derive(Default)]
struct Rotation {
    waiting: VecDeque<Item>,
    fresh: bool,
}
impl Rotation {
    fn next(&mut self, pdf: &mut Cursor, db: &Connection, stamp: &str) -> Result<Option<Item>> {
        if self.waiting.is_empty() || (!self.fresh && self.waiting.len() < MAX_WAITING) {
            if let Some(item) = pdf.next(db, stamp)? {
                self.fresh = !self.waiting.is_empty();
                return Ok(Some(item));
            }
        }
        self.fresh = false;
        Ok(self.waiting.pop_front())
    }
}

fn run(a: &App) -> Result<()> {
    let v = a.version.load(SeqCst);
    let s = a.settings.lock().unwrap().clone();
    if a.blocked() || !s.ocr {
        return Ok(());
    }
    let data = if matches!(s.ocr_engine.as_str(), "tesseract" | "paddle") {
        s.ocr_data.clone()
    } else {
        String::new()
    };
    let stamp = engine_stamp(&s, &data);
    let mut pass = Pass {
        a,
        v,
        s,
        engine: String::new(),
        data,
        stamp,
        batch: Default::default(),
    };
    let mut db = store::connect(&a.path)?;
    // Candidate class and active root are enforced by the database. Small
    // fetches leave no long read snapshots while the OCR engine is running.
    let (pdf, images, stamp) = (pass.s.ocr_pdf, pass.s.ocr_images, pass.stamp.clone());
    let args = |n| (n, pdf, images, &stamp, parser::EXPANSION_LIMIT);
    let total: usize = db.query_row(&format!("SELECT count(*){CANDIDATES}"), args(0i64), |r| {
        r.get(0)
    })?;
    if total == 0 {
        return Ok(());
    }
    *a.recognition.state.lock().unwrap() = Progress {
        active: true,
        total,
        ..Default::default()
    };
    let mut pictures = Cursor::new(false, images);
    let mut documents = Cursor::new(true, pdf);
    let mut rotation = Rotation::default();
    while pass.wait() {
        for _ in 0..IMAGE_TURN {
            let Some(mut item) = pictures.next(&db, &stamp)? else {
                break;
            };
            visit(&mut db, &mut pass, &mut item, false, rotation.waiting.len())?;
            if !pass.valid() {
                return Ok(());
            }
        }
        if let Some(mut item) = rotation.next(&mut documents, &db, &stamp)? {
            let others = !(documents.empty() && pictures.empty() && rotation.waiting.is_empty());
            if visit(
                &mut db,
                &mut pass,
                &mut item,
                others,
                rotation.waiting.len(),
            )? {
                rotation.waiting.push_back(item);
            }
        } else if pictures.empty() {
            break;
        }
    }
    Ok(())
}

enum Outcome {
    Finished,
    Deferred,
    Stopped,
}
fn visit(
    db: &mut Connection,
    pass: &mut Pass,
    item: &mut Item,
    others: bool,
    waiting: usize,
) -> Result<bool> {
    if !pass.wait() {
        return Ok(false);
    }
    let a = pass.a;
    let p = Path::new(&item.path);
    if a.status.lock().unwrap().offline.contains(&item.root)
        || (pass.s.skip_build && p.iter().any(|c| c == "历史构建"))
        || (pass.s.skip_system && bootstrap::system_path(p))
        || (item.sz > 50 * scope::MB && !pass.s.within_limit(&store::ext(p), item.sz))
        || scanner::local_stat(p).ok() != Some((item.mt, item.sz))
        || !current(db, item)?
    {
        return Ok(false);
    }
    {
        let mut s = a.recognition.state.lock().unwrap();
        s.current = item.path.clone();
        s.page = 0;
        s.pages = 0;
        s.waiting = waiting;
    }
    match process(db, pass, item, others) {
        Ok(Outcome::Stopped) => return Ok(false),
        Ok(Outcome::Deferred) => return Ok(true),
        Ok(Outcome::Finished) => {}
        Err(e) => {
            if !pass.valid() {
                return Ok(false);
            }
            if e.downcast_ref::<rusqlite::Error>().is_some()
                || (pass.engine.is_empty() && e.to_string().starts_with("OCR 引擎"))
            {
                return Err(e);
            }
            let msg = format!("{e:#}").chars().take(210).collect::<String>();
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if !current(&tx, item)? {
                return Ok(false);
            }
            tx.execute(
                "INSERT OR REPLACE INTO ocr_runs(e,stamp,finished,err) VALUES(?,?,1,?)",
                params![item.id, pass.stamp, msg],
            )?;
            tx.commit()?;
            a.recognition.state.lock().unwrap().error = msg;
        }
    }
    a.recognition.state.lock().unwrap().done += 1;
    Ok(false)
}

#[test]
fn oversized_pdf_is_not_mistaken_for_a_scan() -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute_batch(
        "INSERT INTO roots(path) VALUES ('d');
        INSERT INTO active VALUES ('d');
        INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
        VALUES('d','d/a.pdf','a.pdf','pdf','pdf',1,10,'','')",
    )?;
    let candidates = || {
        db.query_row(
            &format!("SELECT count(*){CANDIDATES}"),
            (0, true, false, "test", parser::EXPANSION_LIMIT),
            |r| r.get::<_, i64>(0),
        )
    };
    store::insert(
        &db,
        "d",
        "d/a.pdf",
        1,
        10,
        &[],
        "PDF 未提取到文字，可能是扫描件，需要 OCR",
    )?;
    assert_eq!(candidates()?, 1);
    store::insert(&db, "d", "d/a.pdf", 1, 10, &[], parser::EXPANSION_LIMIT)?;
    assert_eq!(candidates()?, 0);
    db.execute("UPDATE entries SET mt=2", [])?;
    assert_eq!(candidates()?, 1);
    Ok(())
}
struct PdfPlan {
    pages: i32,
    native: HashSet<i32>,
    sparse: HashMap<i32, String>,
    changed: bool,
}
fn plan(
    db: &Connection,
    pass: &Pass,
    item: &Item,
    doc: &parser::PdfDocument,
) -> Result<Option<PdfPlan>> {
    let p = Path::new(&item.path);
    let last = item.step;
    let mut native = HashSet::<i32>::new();
    let mut sparse = HashMap::<i32, String>::new();
    let mut old_ocr = false;
    {
        let mut st = db.prepare_cached(
            "SELECT c.loc,CASE WHEN length(c.body)<=512 THEN c.body END FROM readable c JOIN docs d ON d.id=c.d WHERE d.path=? AND d.mt=? AND d.sz=?",
        )?;
        let mut rows = st.query(params![item.path, item.mt, item.sz])?;
        while let Some(row) = rows.next()? {
            let loc = row.get_ref(0)?.as_str()?;
            if loc.contains("OCR") {
                old_ocr = true
            } else if let Some(n) = loc.split_whitespace().nth(1).and_then(|n| n.parse().ok()) {
                if native.insert(n)
                    && n > last
                    && !matches!(row.get_ref(1)?, rusqlite::types::ValueRef::Null)
                {
                    let text = store::decode(row.get_ref(1)?)?;
                    if text.len() <= 512
                        && text.chars().filter(|c| c.is_alphanumeric()).count() <= 64
                    {
                        sparse.insert(n, text);
                    }
                } else {
                    sparse.remove(&n);
                }
            }
        }
    }
    if !sparse.is_empty() {
        let mut candidates: Vec<i32> = sparse.keys().copied().collect();
        candidates.sort_unstable();
        for batch in candidates.chunks(32) {
            if !pass.wait() {
                return Ok(None);
            }
            if scanner::local_stat(p).ok() != Some((item.mt, item.sz)) {
                return Ok(None);
            }
            for n in doc.image_pages(batch)? {
                native.remove(&n);
            }
        }
    }
    sparse.retain(|n, _| !native.contains(n));
    Ok(Some(PdfPlan {
        pages: doc.pages(),
        native,
        sparse,
        changed: old_ocr || last > 0,
    }))
}

fn processed(pass: &Pass, reused: bool) {
    let mut s = pass.a.recognition.state.lock().unwrap();
    s.processed += 1;
    s.reused += usize::from(reused);
}

fn process(db: &mut Connection, pass: &mut Pass, item: &mut Item, others: bool) -> Result<Outcome> {
    if !item.pdf {
        return image(db, pass, item);
    }
    let p = Path::new(&item.path);
    let doc = ocr::document(p)?;
    let mut plan = match item.plan.take() {
        Some(plan) => plan,
        None => match plan(db, pass, item, &doc)? {
            Some(plan) => plan,
            None => return Ok(Outcome::Stopped),
        },
    };
    ensure!(doc.pages() == plan.pages, "PDF 页数已更改，请更新索引");
    let started = Instant::now();
    let mut rendered = 0;
    let mut end_reached = false;
    for n in item.step.saturating_add(1)..=plan.pages {
        if plan.native.contains(&n) {
            continue;
        }
        if rendered > 0
            && ((others && (rendered >= PAGE_TURN || started.elapsed() >= Duration::from_secs(2)))
                || rendered >= 64)
        {
            // Do not retain large per-page maps across other documents.
            if plan.sparse.capacity() <= 4096 && plan.native.capacity() <= 65536 {
                item.plan = Some(plan);
            }
            return Ok(Outcome::Deferred);
        }
        if !pass.wait() || scanner::local_stat(p).ok() != Some((item.mt, item.sz)) {
            return Ok(Outcome::Stopped);
        }
        {
            let mut s = pass.a.recognition.state.lock().unwrap();
            s.page = n;
            s.pages = plan.pages;
        }
        pass.prepare().context("OCR 引擎不可用，请在设置中检测")?;
        let (mut text, reused) = {
            let _io = scheduling::LowIo::enter();
            pass.read(p, Some(&doc), n)?
        };
        if let Some(existing) = plan.sparse.remove(&n) {
            // Keep the text layer intact and suppress repeated headers/footers.
            text = text
                .lines()
                .filter(|s| {
                    !existing
                        .lines()
                        .any(|line| line.trim().eq_ignore_ascii_case(s.trim()))
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        if !pass.valid() || scanner::local_stat(p).ok() != Some((item.mt, item.sz)) {
            return Ok(Outcome::Stopped);
        }
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !pass.valid() || !current(&tx, item)? {
            return Ok(Outcome::Stopped);
        }
        end_reached = n == plan.pages;
        save_step(&tx, item, &pass.stamp, n, end_reached)?;
        if !text.trim().is_empty() {
            tx.prepare_cached("INSERT OR REPLACE INTO ocr_pages VALUES(?,?,?)")?
                .execute(params![item.id, n, text])?;
        }
        if end_reached {
            finish_pdf(&tx, item)?;
        }
        tx.commit()?;
        processed(pass, reused);
        item.step = n;
        rendered += 1;
        plan.changed = true;
    }
    drop(doc);
    // Also handle a trailing run of text-only pages, or resume after a crash
    // between the last checkpoint and publication by an earlier version.
    if !end_reached {
        if !pass.valid() || scanner::local_stat(p).ok() != Some((item.mt, item.sz)) {
            return Ok(Outcome::Stopped);
        }
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !pass.valid() || !current(&tx, item)? {
            return Ok(Outcome::Stopped);
        }
        save_step(&tx, item, &pass.stamp, item.step, true)?;
        if plan.changed {
            finish_pdf(&tx, item)?
        }
        tx.commit()?;
    }
    if plan.changed {
        pass.a.send(Signal::Wake)
    }
    Ok(Outcome::Finished)
}

// On engine changes discard any stale partial rows *inside* the first
// successful transaction. For a current checkpoint the update is in place.
fn save_step(db: &Connection, item: &Item, stamp: &str, n: i32, finished: bool) -> Result<()> {
    if item.step == 0 {
        db.prepare_cached(
            "INSERT OR REPLACE INTO ocr_runs(e,stamp,step,finished) VALUES(?,?,?,?)",
        )?
        .execute(params![item.id, stamp, n, finished])?;
    } else {
        let changed = db
            .prepare_cached(
                "UPDATE ocr_runs SET step=?,finished=?,err=''
                WHERE e=? AND stamp=? AND step=? AND finished=0",
            )?
            .execute(params![n, finished, item.id, stamp, item.step])?;
        if changed != 1 {
            // A stale worker must not replace someone else's checkpoint with
            // an error marker in visit().
            return Err(rusqlite::Error::QueryReturnedNoRows).context("识别进度已更新");
        }
    }
    Ok(())
}

fn finish_pdf(db: &Connection, item: &Item) -> Result<()> {
    publish(db, item)?;
    db.prepare_cached("DELETE FROM ocr_pages WHERE e=?")?
        .execute([item.id])?;
    Ok(())
}

fn image(db: &mut Connection, pass: &mut Pass, item: &Item) -> Result<Outcome> {
    let p = Path::new(&item.path);
    pass.prepare().context("OCR 引擎不可用，请在设置中检测")?;
    let (text, reused) = {
        let _io = scheduling::LowIo::enter();
        pass.read(p, None, 1)?
    };
    if !pass.valid() || scanner::local_stat(p).ok() != Some((item.mt, item.sz)) {
        return Ok(Outcome::Stopped);
    }
    // A single image has no partial result to recover. Publish directly in
    // one atomic write, avoiding a staging row and a temporary sorting table.
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !pass.valid() || !current(&tx, item)? {
        return Ok(Outcome::Stopped);
    }
    save_step(&tx, item, &pass.stamp, 1, true)?;
    let empty = text.trim().is_empty();
    store::put(
        &mut Default::default(),
        &tx,
        &item.root,
        &item.path,
        item.mt,
        item.sz,
        if empty { "OCR 未识别到文字" } else { "" },
        |emit| {
            if empty {
                Ok(())
            } else {
                chunks(emit, "图片 · OCR", &text)
            }
        },
    )?;
    if item.step != 0 {
        tx.execute("DELETE FROM ocr_pages WHERE e=?", [item.id])?;
    }
    tx.commit()?;
    processed(pass, reused);
    pass.a.send(Signal::Wake);
    Ok(Outcome::Finished)
}
fn current(db: &Connection, i: &Item) -> Result<bool> {
    Ok(db.prepare_cached("SELECT EXISTS(SELECT 1 FROM entries e JOIN active a ON a.root=e.root WHERE e.id=? AND e.path=? AND e.root=? AND e.mt=? AND e.sz=? AND e.ext IN body_ext AND e.id NOT IN cloud_names AND (e.sz<=50*1048576 OR NOT EXISTS(SELECT 1 FROM body_limits b WHERE b.ext=e.ext AND e.sz>b.max_bytes)))")?.query_row(params![i.id,i.path,i.root,i.mt,i.sz],|r|r.get(0))?)
}
fn publish(db: &Connection, item: &Item) -> Result<()> {
    // Keep native PDF text intact. An ordered temporary table may spill to disk.
    // Never render pages while holding the writer lock.
    db.execute_batch("CREATE TEMP TABLE IF NOT EXISTS merged_pages(pg INTEGER,seq INTEGER,loc TEXT,body);DELETE FROM merged_pages;")?;
    if item.pdf {
        db.execute("INSERT INTO merged_pages SELECT CAST(substr(c.loc,3) AS INTEGER),c.pos,c.loc,c.body FROM readable c JOIN docs d ON c.d=d.id WHERE d.path=? AND d.mt=? AND d.sz=? AND instr(c.loc,'OCR')=0",params![item.path,item.mt,item.sz])?;
    }
    db.execute("INSERT INTO merged_pages SELECT page,0,CASE WHEN ?1 THEN '第 '||page||' 页 · OCR' ELSE '图片 · OCR' END,text FROM ocr_pages WHERE e=?2",params![item.pdf,item.id])?;
    let has: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM merged_pages)", [], |r| {
        r.get(0)
    })?;
    store::put(
        &mut Default::default(),
        db,
        &item.root,
        &item.path,
        item.mt,
        item.sz,
        if has { "" } else { "OCR 未识别到文字" },
        |emit| {
            let mut st = db.prepare("SELECT loc,body FROM merged_pages ORDER BY pg,seq")?;
            let mut rows = st.query([])?;
            while let Some(row) = rows.next()? {
                let loc: String = row.get(0)?;
                if !loc.contains("OCR") {
                    emit(loc, store::decode(row.get_ref(1)?)?)?;
                    continue;
                }
                let text = row.get_ref(1)?.as_str()?;
                chunks(emit, &loc, text)?;
            }
            Ok(())
        },
    )?;
    db.execute("DELETE FROM merged_pages", [])?;
    Ok(())
}

fn chunks(emit: &mut dyn FnMut(String, String) -> Result<()>, loc: &str, text: &str) -> Result<()> {
    let mut left = text;
    while !left.is_empty() {
        let mut chars = left.char_indices();
        if let Some((begin, _)) = chars.nth(696) {
            if let Some((end, _)) = chars.nth(63) {
                emit(loc.to_owned(), left[..end].into())?;
                left = &left[begin..];
                continue;
            }
        }
        emit(loc.to_owned(), left.into())?;
        break;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_uses_platform_engine_only() {
        assert_eq!(effective_engine("auto"), if cfg!(windows) { "windows" } else { "tesseract" });
        for name in ["tesseract", "paddle", "windows"] {
            assert_eq!(effective_engine(name), name);
        }
    }

    fn catalog() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        store::init(&db)?;
        db.execute_batch(
            "INSERT INTO roots(path) VALUES('d');
             INSERT INTO active VALUES('d');
             INSERT OR IGNORE INTO body_ext VALUES('jpg'),('pdf');
             WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<72)
             INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
                SELECT i,'d','d/'||i||'.pdf',i||'.pdf','pdf','pdf',1,80-i,'','' FROM ids;
             INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
                VALUES(73,'d','d/c.jpg','c.jpg','jpg','image',1,1,'',''),
                      (74,'d','d/d.jpg','d.jpg','jpg','image',1,1,'','');
             INSERT INTO cloud_names VALUES(74);",
        )?;
        Ok(db)
    }

    #[test]
    fn separate_cursors_are_bounded_and_visit_each_candidate_once() -> Result<()> {
        let db = catalog()?;
        let mut images = Cursor::new(false, true);
        assert_eq!(images.next(&db, "e")?.unwrap().id, 73);
        assert!(images.empty());
        assert!(Cursor::new(false, false).next(&db, "e")?.is_none());
        let mut docs = Cursor::new(true, true);
        let mut seen = HashSet::new();
        while let Some(item) = docs.next(&db, "e")? {
            if seen.is_empty() {
                assert_eq!(item.id, 64);
            }
            assert!(docs.pending.len() < 64 && item.pdf && current(&db, &item)?);
            assert!(seen.insert(item.id));
        }
        assert_eq!(seen.len(), 72);
        assert!(docs.empty());
        Ok(())
    }

    #[test]
    fn suspended_jobs_and_new_pdfs_both_get_turns() -> Result<()> {
        let db = catalog()?;
        let mut q = Rotation::default();
        let mut docs = Cursor::new(true, true);
        let mut order = Vec::new();
        for _ in 0..12 {
            let item = q.next(&mut docs, &db, "e")?.unwrap();
            order.push(item.id);
            q.waiting.push_back(item);
            assert!(q.waiting.len() <= MAX_WAITING);
        }
        assert_eq!(&order[..3], &[64, 63, 64]);
        assert_eq!(order[8..].iter().collect::<HashSet<_>>().len(), MAX_WAITING);
        Ok(())
    }

    #[test]
    fn page_commit_and_publication_are_atomic_and_preserve_text() -> Result<()> {
        let mut db = catalog()?;
        store::insert(
            &db,
            "d",
            "d/1.pdf",
            1,
            79,
            &[("第 1 页".into(), "原始文字".into())],
            "",
        )?;
        db.execute_batch(
            "INSERT INTO ocr_runs(e,step,stamp) VALUES(1,2,'e');
            INSERT INTO ocr_pages VALUES(1,2,'识别文字')",
        )?;
        let item = Cursor::new(true, true).next(&db, "e")?.unwrap();
        assert_eq!((item.id, item.step), (1, 2));
        for commit in [false, true] {
            let tx = db.transaction()?;
            save_step(&tx, &item, "e", 3, true)?;
            tx.execute("INSERT INTO ocr_pages VALUES(1,3,'第三页')", [])?;
            finish_pdf(&tx, &item)?;
            if !commit {
                tx.rollback()?;
                assert_eq!(Cursor::new(true, true).next(&db, "e")?.unwrap().step, 2);
                assert_eq!(
                    db.query_row("SELECT count(*) FROM ocr_pages", [], |r| r
                        .get::<_, usize>(0))?,
                    1
                );
            } else {
                tx.commit()?;
                assert_eq!(
                    db.query_row("SELECT count(*) FROM ocr_pages", [], |r| r
                        .get::<_, usize>(0))?,
                    0
                );
                let mut stmt = db.prepare("SELECT body FROM readable ORDER BY pos")?;
                let mut rows = stmt.query([])?;
                for expected in ["原始文字", "识别文字", "第三页"] {
                    assert_eq!(store::decode(rows.next()?.unwrap().get_ref(0)?)?, expected);
                }
                assert!(rows.next()?.is_none());
                assert!(save_step(&db, &item, "e", 4, false).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn new_engine_and_modified_files_discard_stale_partial_text() -> Result<()> {
        let db = catalog()?;
        db.execute_batch(
            "INSERT INTO ocr_runs(e,step,stamp) VALUES(64,2,'a');
            INSERT INTO ocr_pages VALUES(64,2,'旧文字')",
        )?;
        let item = Cursor::new(true, true).next(&db, "b")?.unwrap();
        assert_eq!((item.id, item.step), (64, 0));
        save_step(&db, &item, "b", 1, false)?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM ocr_pages", [], |r| r
                .get::<_, usize>(0))?,
            0
        );
        db.execute("UPDATE entries SET mt=2 WHERE id=64", [])?;
        assert!(!current(&db, &item)?);
        assert_eq!(
            db.query_row("SELECT count(*) FROM ocr_runs", [], |r| r
                .get::<_, usize>(0))?,
            0
        );
        Ok(())
    }

    #[test]
    fn image_and_pdf_chunks_use_the_same_unicode_overlap() -> Result<()> {
        let mut pieces = Vec::new();
        chunks(
            &mut |_, text| {
                pieces.push(text);
                Ok(())
            },
            "图片 · OCR",
            &"图".repeat(761),
        )?;
        assert_eq!(pieces, ["图".repeat(760), "图".repeat(65)]);
        Ok(())
    }
}
