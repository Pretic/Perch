//! Perch application engine and native host composition. This crate is internal.
//! The small launcher links only code reachable from the selected host.
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
mod answers;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod engine_import;
#[cfg(any(windows, test))]
mod real_check;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod check_report;
mod finding;
mod trace;
#[cfg(any(windows, test))]
mod web_policy;
mod appearance;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod updates;
#[cfg_attr(not(windows), allow(dead_code))]
mod assistant;
mod bootstrap;
mod care;
mod local_models;
mod check;
#[cfg(windows)]
mod convert;
mod competition;
#[cfg(any(windows,test))]
mod shot_focus;
mod duplicates;
mod extensions;
mod data_dir;
mod fileops;
#[cfg(windows)]
#[path = "platform/windows/follow.rs"]
mod follow;
mod issues;
mod launcher;
#[cfg(any(windows, test))]
mod launch_health;
#[cfg(feature = "field-qa")]
pub mod field;
#[cfg(any(windows, test))]
#[path = "platform/windows/layout.rs"]
mod layout;
mod math;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod media;
use perch_embedding::{model, vectors};
use perch_search as names;
mod ntfs;
mod ocr;
mod ondemand;
use perch_document as parser;
mod pdf_preview;
mod portal;
mod preferences;
mod recognition;
mod recommend;
mod resume;
#[cfg(any(windows, test))]
mod return_trip;
mod scanner;
mod scheduling;
use perch_index::templates;
mod scope;
mod office_refresh;
#[cfg(all(test, not(windows)))]
#[path = "platform/windows/frame_watch.rs"]
mod frame_watch_tests;
mod search;
#[cfg(windows)]
#[path = "platform/windows/shell.rs"]
mod shell;
mod store;
#[cfg(test)]
mod tests;
mod tools;
#[cfg(any(windows, test))]
mod notes;
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    #[serde(default)]
    adaptive_threads: bool,
    threads: usize,
    idle: u64,
    word_max_mb: u32,
    excel_max_mb: u32,
    ppt_max_mb: u32,
    pdf_max_mb: u32,
    text_max_mb: u32,
    other_max_mb: u32,
    image_max_mb: u32,
    battery: bool,
    startup: bool,
    auto_update_check: bool,
    skip_build: bool,
    skip_system: bool,
    ntfs: bool,
    squash_duplicates: bool,
    auto_care: bool,
    p_enabled: bool,
    p_ctrl_taps: u8,
    p_mode: bool,
    show_recent: bool,
    windows_recent: bool,
    learn_choices: bool,
    measure_choices: bool,
    home_results: bool,
    calc: bool,
    convert: bool,
    dates: bool,
    ocr: bool,
    ocr_pdf: bool,
    ocr_images: bool,
    ocr_engine: String,
    ocr_data: String,
    body_types: scope::BodyTypes,
    auto_follow: bool,
    resume_minutes: u64,
    glass: bool,
    excluded: String,
    hotkey: String,
    ocr_hotkey: String,
    tool_ocr: bool,
    tool_format: bool,
    websites: Vec<portal::Site>,
    browser: String,
    capture_hotkey: String,
    follow_key: String,
    find_key: String,
    file_key: String,
    tool_shutdown: bool,
    tool_capture: bool,
    tool_notes: bool,
    follow: bool,
    remember_folders: bool,
    density: String,
    ranking: String,
    launcher: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            threads: 3,
            adaptive_threads: true,
            idle: 5,
            word_max_mb: 300,
            excel_max_mb: 100,
            ppt_max_mb: 300,
            pdf_max_mb: 200,
            text_max_mb: 50,
            other_max_mb: 50,
            image_max_mb: 50,
            battery: true,
            startup: false,
            auto_update_check: false,
            skip_build: true,
            skip_system: true,
            ntfs: false,
            squash_duplicates: true,
            auto_care: true,
            p_enabled: true,
            p_ctrl_taps: 4,
            p_mode: false,
            show_recent: true,
            windows_recent: true,
            learn_choices: true,
            measure_choices: false,
            home_results: false,
            calc: true,
            convert: true,
            dates: true,
            ocr: false,
            ocr_pdf: true,
            ocr_images: true,
            ocr_engine: "auto".into(),
            ocr_data: String::new(),
            body_types: Default::default(),
            auto_follow: true,
            resume_minutes: 10,
            glass: true,
            excluded: String::new(),
            hotkey: "DoubleCtrl".into(),
            ocr_hotkey: "Off".into(),
            tool_ocr: true,
            tool_format: true,
            websites: portal::defaults(),
            browser: String::new(),
            capture_hotkey: "Off".into(),
            follow_key: "Ctrl+G".into(),
            file_key: "Ctrl+K".into(),
            find_key: "Ctrl+F".into(),
            tool_shutdown: true,
            tool_capture: true,
            tool_notes: true,
            follow: true,
            remember_folders: true,
            density: "compact".into(),
            ranking: "smart".into(),
            launcher: true,
        }
    }
}
#[derive(Serialize, Deserialize, Default, Clone)]
struct Model {
    name: String,
    path: String,
    hash: String,
    mt: i64,
    bytes: i64,
}
// Compare data_version only on the same, query-only connection. A writer
// commits through a different connection and invalidates the cached counts.
// Neither a WAL read transaction nor a progress lock survives a response.
struct StatusReader {
    db: Connection,
    snapshot: Option<(i64, Value)>,
}
impl StatusReader {
    fn new(path: &Path) -> Result<Self> {
        let db = store::connect(path)?;
        db.execute_batch("PRAGMA query_only=ON; PRAGMA cache_size=-256;")?;
        Ok(Self { db, snapshot: None })
    }
    fn read(&mut self) -> Result<Value> {
        let tx = self.db.transaction()?;
        let version: i64 = tx.query_row("PRAGMA main.data_version", [], |r| r.get(0))?;
        if let Some((old, value)) = &self.snapshot {
            if *old == version {
                tx.commit()?;
                return Ok(value.clone());
            }
        }
        let summary = Self::aggregate(&tx)?;
        tx.commit()?;
        self.snapshot = Some((version, summary.clone()));
        Ok(summary)
    }
    fn aggregate(db: &Connection) -> Result<Value> {
        let model: Model = store::pref(db, "model")?;
        let mut rows = Vec::new();
        let (mut files, mut chunks, mut target, mut stored_vecs, mut issues) = (0, 0, 0, 0, 0);
        let (mut folders, mut indexed) = (0i64, 0i64);
        let mut st=db.prepare("SELECT r.path,r.sem,r.nv,(SELECT count(*) FROM entries WHERE root=r.path),coalesce(sum(d.n),0),coalesce(sum(d.err!=''),0),coalesce(sum(d.n>0),0),(SELECT count(*) FROM entries WHERE root=r.path AND kind='folder'),EXISTS(SELECT 1 FROM active WHERE root=r.path) FROM roots r LEFT JOIN selected_docs d ON d.root=r.path GROUP BY r.path")?;
        let mut it = st.query([])?;
        while let Some(row) = it.next()? {
            let path: String = row.get(0)?;
            let mode: i64 = row.get(1)?;
            let sem = mode != 0;
            let entries: i64 = row.get(3)?;
            let c: i64 = row.get(4)?;
            let nf: i64 = row.get(7)?;
            let n = entries - nf;
            let has: bool = row.get(8)?;
            let ni: i64 = row.get(6)?;
            indexed += ni;
            folders += nf;
            files += n;
            chunks += c;
            issues += row.get::<_, i64>(5)?;
            stored_vecs += row.get::<_, i64>(2)?;
            if sem {
                target += if mode == 1 { c } else { row.get::<_, i64>(6)? };
            }
            rows.push(json!({"path":path,"semantic":sem,"deep":mode==1,"full":has,"indexed":ni,"folders":nf,"files":n}));
        }
        // The visible target and the pending queue are from the same snapshot.
        // Disabled documents keep their cached vectors but have no pending jobs.
        let vecs = if target > 0 && stored_vecs > 0 {
            let pending: i64 = db.query_row("SELECT count(*) FROM jobs", [], |r| r.get(0))?;
            (target - pending).clamp(0, stored_vecs)
        } else {
            0
        };
        issues += issues::ocr_count(db)?;
        Ok(json!({
            "guide":bootstrap::guide(db)?,
            "roots":rows,"folders":folders,"indexed":indexed,"files":files,
            "chunks":chunks,"vectors":vecs,"target":target,"issues":issues,
            "model":model.name,"modelPath":model.path
        }))
    }
}
#[derive(Default, Clone)]
struct Status {
    speed: f64,
    phase: String,
    current: String,
    done: usize,
    total: usize,
    error: String,
    offline: HashSet<String>,
    battery: bool,
    non_utf8: usize,
    pending_text: HashMap<Arc<str>, usize>,
    online_only: HashMap<String, usize>,
}
// A tiny in-memory cache scoped to a validated, loaded model. Keys are
// hashes of the full instruction + query, never text or document contents.
// Filtering, grouping and ranking always use a new SQLite snapshot.
#[derive(Default)]
struct QueryMemo {
    epoch: u64,
    values: Vec<([u8; 32], Vec<f32>)>,
}
impl QueryMemo {
    fn find(&mut self, epoch: u64, key: &[u8; 32]) -> Option<Vec<f32>> {
        if epoch != self.epoch {
            self.values.clear();
            self.epoch = epoch;
        }
        let i = self.values.iter().position(|(k, _)| k == key)?;
        self.values[..=i].rotate_right(1);
        Some(self.values[0].1.clone())
    }
    fn remember(&mut self, key: [u8; 32], vector: &[f32]) {
        if vector.len() != 1024 {
            return;
        }
        self.values.truncate(7);
        self.values.insert(0, (key, vector.to_vec()));
    }
}
struct Runtime {
    engine: model::Engine,
    last: Instant,
    validated: String,
    queries: QueryMemo,
}
impl Runtime {
    fn unload(&mut self) {
        self.engine.unload();
        self.queries = QueryMemo::default();
        self.validated.clear()
    }
}
enum Signal {
    Full,
    Dirty(PathBuf),
    Wake,
}
struct App {
    path: PathBuf,
    installed: bool,
    appearance: appearance::Appearance,
    tx: mpsc::SyncSender<Signal>,
    stop: AtomicBool,
    pause: AtomicBool,
    missed: AtomicBool,
    spill: Mutex<scanner::Hints>,
    status: Mutex<Status>,
    status_reader: Mutex<Option<(Instant, StatusReader)>>,
    recognition: recognition::Worker,
    care: care::State,
    answers: answers::State,
    tools: tools::State,
    runtime: Mutex<Runtime>,
    loaded: AtomicBool,
    searching: AtomicUsize,
    governor: scheduling::Governor,
    foreground: Arc<scheduling::Foreground>,
    version: AtomicUsize,
    // Drop responses that raced an atomic scope change, including visible
    // read-only previews that may have been produced under an older WAL snapshot.
    scope_epoch: Arc<AtomicUsize>,
    #[cfg(windows)]
    updater: updates::Updater,
    settings: Mutex<Settings>,
    recommendations: Mutex<recommend::Recommendations>,
    config_lock: Mutex<()>,
    pending_settings: AtomicBool,
    resume: resume::Memory,
    scans: ondemand::Scans,
    quick_scans: ondemand::Scans,
    names_reader: search::Readers,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}
fn stat(p: &Path) -> Result<(i64, i64)> {
    let m = p.metadata()?;
    let mt = m
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as i64;
    Ok((mt, m.len() as i64))
}
fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().context("参数格式错误")
}
#[cfg(windows)]
use perch_platform::startup;
impl App {
    #[cfg(any(not(windows), test))]
    fn start(dir: PathBuf) -> Result<Arc<Self>> {
        Self::start_at(dir, false)
    }
    fn open_at(dir: PathBuf, installed: bool) -> Result<(Arc<Self>, mpsc::Receiver<Signal>)> {
        fs::create_dir_all(&dir).with_context(|| format!("无法创建数据目录 {}", dir.display()))?;
        let path = dir.join("catalog.sqlite3");
        let db = if !path.try_exists()? {
            let initialize = |db: &Connection| -> Result<()> {
                store::init(db)?;
                bootstrap::schedule(db, true)
            };
            // Only the Windows desktop has a locked, reserved Data directory.
            #[cfg(all(windows, not(test), not(feature = "field-qa")))]
            {
                data_dir::relocation::create_first(&dir, initialize)?
            }
            #[cfg(any(not(windows), test, feature = "field-qa"))]
            {
                let db = store::create_new(&path)?;
                initialize(&db)?;
                db
            }
        } else {
            let db = store::connect(&path)?;
            store::init(&db)?;
            db
        };
        let (settings, pending_settings) = preferences::restore(&db)?;
        settings.upgrade_ofd(&db)?;
        settings.upgrade_office(&db)?;
        office_refresh::upgrade(&db)?;
        #[cfg(windows)]
        let settings = Settings {
            startup: perch_platform::startup_enabled(installed),
            ..settings
        };
        let (tx, rx) = mpsc::sync_channel(2048);
        let a = Arc::new(Self {
            path,
            installed,
            appearance: appearance::Appearance::load(&db)?,
            tx,
            stop: false.into(),
            pause: AtomicBool::new(store::pref(&db, "paused")?),
            missed: false.into(),
            spill: Mutex::default(),
            status: Mutex::new(Status::default()),
            status_reader: Mutex::new(None),
            recognition: Default::default(),
            care: Default::default(),
            answers: Default::default(),
            tools: Default::default(),
            loaded: false.into(),
            runtime: Mutex::new(Runtime {
                engine: model::Engine::new(),
                last: Instant::now(),
                validated: String::new(),
                queries: QueryMemo::default(),
            }),
            recommendations: Mutex::new(recommend::Recommendations::new(&settings)),
            #[cfg(windows)]
            updater: updates::Updater::init(&db, installed, settings.auto_update_check),
            settings: Mutex::new(settings),
            searching: 0.into(),
            governor: Default::default(),
            foreground: Default::default(),
            version: 0.into(),
            scope_epoch: Arc::default(),
            config_lock: Mutex::new(()),
            pending_settings: pending_settings.into(),
            resume: Default::default(),
            scans: Default::default(),
            quick_scans: Default::default(),
            names_reader: Default::default(),
            worker: Mutex::new(None),
        });
        Ok((a, rx))
    }
    fn start_at(dir: PathBuf, installed: bool) -> Result<Arc<Self>> {
        let (a, rx) = Self::open_at(dir, installed)?;
        let app = a.clone();
        *a.worker.lock().unwrap() = Some(
            thread::Builder::new()
                .name("DocumentIndex".into())
                .spawn(move || {
                    let mut failures = 0usize;
                    while !app.stop.load(SeqCst) {
                        let since = Instant::now();
                        let Err(e) = scanner::run::<false>(&app, &rx) else {
                            break;
                        };
                        if since.elapsed() > Duration::from_secs(300) {
                            failures = 0
                        }
                        failures += 1;
                        let delay = match failures {
                            1 => 2,
                            2 => 8,
                            3 => 30,
                            _ => 120,
                        };
                        app.status.lock().unwrap().error =
                            format!("索引任务中断，{delay} 秒后重新连接。{e:#}");
                        // Drop the failed worker's connection. Retry from a fresh
                        // SQLite snapshot and reconcile events missed during retry.
                        for _ in 0..(delay * 5) {
                            if app.stop.load(SeqCst) {
                                return;
                            }
                            thread::sleep(Duration::from_millis(200));
                        }
                        app.missed.store(true, SeqCst);
                    }
                })?,
        );
        Ok(a)
    }
    fn send(&self, s: Signal) {
        if let Err(e) = self.tx.try_send(s) {
            if let mpsc::TrySendError::Full(Signal::Dirty(p)) = e {
                self.spill.lock().unwrap().mark(&p);
            }
            self.missed.store(true, SeqCst)
        }
    }
    pub fn paused(&self) -> bool {
        self.pause.load(SeqCst)
    }
    #[cfg(windows)]
    pub fn toggle(&self) {
        let _ = self.request(json!({"op":"pause","enabled":!self.paused()}));
    }
    fn blocked(&self) -> bool {
        self.paused() || self.stop.load(SeqCst)
    }
    fn unload(&self) {
        self.runtime.lock().unwrap().unload();
        self.loaded.store(false, SeqCst)
    }
    pub fn shutdown(&self) {
        self.stop.store(true, SeqCst);
        self.answers.cancel();
        #[cfg(windows)]
        crate::check_report::shutdown();
        self.tools.stop();
        self.resume.clear();
        self.names_reader.lock().unwrap().take();
        self.status_reader.lock().unwrap().take();
        self.scans.clear();
        self.quick_scans.clear();
        self.send(Signal::Wake);
        if let Some(h) = self.worker.lock().unwrap().take() {
            let _ = h.join();
        }
        self.flush_preferences();
        self.unload();
    }
    fn embed(
        &self,
        m: &Model,
        texts: &[String],
        ticket: Option<&ondemand::Ticket>,
    ) -> Result<Vec<Vec<f32>>> {
        let mut rt = self.runtime.lock().unwrap();
        // Skip a typed query superseded while it waited for the model.
        if let Some(ticket) = ticket {
            ticket.check()?;
        }
        let background = ticket.is_none();
        ensure!(
            !self.stop.load(SeqCst) && (!background || !self.paused()),
            "索引已暂停"
        );
        let path = Path::new(&m.path);
        ensure!(!m.path.is_empty(), "请先在设置中选择模型");
        // Also reject legacy paths and replaced parent directories on reopen.
        let _locks = local_models::pin(path)?;
        if stat(path).context("模型文件已移动，请重新选择")? != (m.mt, m.bytes) {
            rt.unload();
            self.loaded.store(false, SeqCst);
            bail!("模型文件已变化，请重新导入")
        }
        if rt.validated != m.hash {
            rt.unload();
            rt.validated = m.hash.clone()
        }
        let n = self.embedding_threads();
        use sha2::{Digest, Sha256};
        let key = (!background && texts.len() == 1)
            .then(|| <[u8; 32]>::from(Sha256::digest(texts[0].as_bytes())));
        if let Some(k) = key {
            if let Some(vector) = rt.queries.find(self.usage_ticket(), &k) {
                rt.last = Instant::now();
                return Ok(vec![vector]);
            }
        }
        let res = rt.engine.embed(path, n, texts);
        if !rt.engine.loaded() {
            rt.queries = QueryMemo::default();
        } else if let (Some(k), Ok(v)) = (key, &res) {
            if let Some(vector) = v.first() {
                rt.queries.remember(k, vector);
            }
        }
        rt.last = Instant::now();
        self.loaded.store(rt.engine.loaded(), SeqCst);
        if !background {
            self.send(Signal::Wake);
        }
        res
    }
    fn snapshot(&self) -> Result<Value> {
        let cached = self.status_reader.lock().unwrap().take();
        let mut reader = match cached {
            Some((_, reader)) => reader,
            None => StatusReader::new(&self.path)?,
        };
        let summary = reader.read()?;
        // Never hold the cache mutex during a query or connection close.
        let prior = self
            .status_reader
            .lock()
            .unwrap()
            .replace((Instant::now(), reader));
        drop(prior);
        Ok(summary)
    }
    fn expire_status_reader(&self) {
        if let Ok(mut slot) = self.status_reader.try_lock() {
            if slot
                .as_ref()
                .is_some_and(|(used, _)| used.elapsed() >= Duration::from_secs(30))
            {
                let expired = slot.take();
                drop(slot);
                drop(expired);
            }
        }
    }
    fn status(&self) -> Result<Value> {
        let mut result = self.snapshot()?;
        let target = result["target"].as_i64().unwrap_or_default();
        let vecs = result["vectors"].as_i64().unwrap_or_default();
        let mut volumes = self.path.as_os_str().to_os_string();
        volumes.push("-wal");
        let bytes = fs::metadata(&self.path).map_or(0, |m| m.len())
            + fs::metadata(volumes).map_or(0, |m| m.len());
        // Runtime fields may change with no commit. The indexer can update
        // progress while the database aggregation above is running.
        let state = self.status.lock().unwrap().clone();
        if let Some(rows) = result["roots"].as_array_mut() {
            // A single queue is shared by nested scopes. Show activity only
            // beside the most specific root that owns the current path.
            let scanning = (!self.paused() && !state.current.is_empty()).then(|| {
                rows.iter().enumerate().filter_map(|(i, row)| {
                    let path = row["path"].as_str()?;
                    Path::new(&state.current).starts_with(path).then_some((path.len(), i))
                }).max().map(|(_, i)| i)
            }).flatten();
            for (i, row) in rows.iter_mut().enumerate() {
                let path = row["path"].as_str().unwrap_or("");
                let pending = state.pending_text.get(path).copied().unwrap_or_default();
                let online = state.online_only.get(path).copied().unwrap_or_default();
                row["offline"] = json!(state.offline.contains(path));
                row["scanning"] = json!(scanning == Some(i));
                row["pendingText"] = json!(pending);
                row["onlineOnly"] = json!(online);
            }
        }
        let phase = if self.paused() {
            "已暂停"
        } else if state.battery && state.phase.is_empty() {
            "电池供电，仅更新文件名"
        } else if state.phase.is_empty() {
            "就绪"
        } else {
            state.phase.as_str()
        };
        result["ntfs"] = ntfs::status();
        result["loadPlan"] = self.load_snapshot();
        result["maintenance"] = json!(self.care.last());
        result["shutdown"] = self.tools.status();
        result["recognition"] = self.recognition.status();
        result["bytes"] = json!(bytes);
        result["speed"] = json!((state.speed * 10.).round() / 10.);
        result["eta"] = json!(if state.speed > 0. {
            ((target - vecs) as f64 / state.speed).ceil() as i64
        } else {
            0
        });
        result["paused"] = json!(self.paused());
        result["battery"] = json!(state.battery);
        result["eco"] = json!(state.battery || perch_platform::on_battery());
        result["phase"] = json!(phase);
        result["unrepresentablePaths"] = json!(state.non_utf8);
        result["current"] = json!(state.current);
        result["done"] = json!(state.done);
        result["total"] = json!(state.total);
        result["error"] = json!(state.error);
        result["loaded"] = json!(self.loaded.load(SeqCst));
        result["settings"] = json!(self.settings.lock().unwrap().clone());
        Ok(result)
    }
    pub fn request(&self, v: Value) -> Result<Value> {
        let guarded = matches!(
            v["op"].as_str(),
            Some(
                "search"
                    | "scanResults"
                    | "appIcons"
                    | "preview"
                    | "imagePage"
                    | "pdfPage"
                    | "chunk"
                    | "askDocs"
                    | "issues"
            )
        );
        let _user = match v["op"].as_str() {
            Some("search") if v["mode"] == "file" => Some(self.foreground.enter(170)),
            Some("search" | "askDocs") => Some(self.foreground.enter(240)),
            Some("preview" | "chunk" | "pdfPage" | "imagePage") => Some(self.foreground.enter(95)),
            _ => None,
        };
        let before = self.scope_epoch.load(SeqCst);
        let result = self.request_inner(v);
        if guarded {
            ensure!(
                before == self.scope_epoch.load(SeqCst),
                "检索范围已更新，请重新搜索"
            );
        }
        result
    }
    fn add_root(&self, db: &mut Connection, path: &str) -> Result<()> {
        let p = Path::new(path);
        ensure!(p.is_absolute() && p.is_dir(), "无法访问所选资料文件夹");
        bootstrap::check_root(p, self.settings.lock().unwrap().skip_system)?;
        let key = perch_platform::path_key(Path::new(path));
        let mut owner = None;
        let mut depth = 0;
        for (root, mode) in scanner::roots(&db)? {
            let old = perch_platform::path_key(Path::new(&root));
            ensure!(key != old, "已添加此文件夹");
            if key.starts_with(&old) && old.components().count() > depth {
                depth = old.components().count();
                owner = Some((root, mode));
            }
        }
        ensure!(
            !scanner::Rules::new(self).blocked_path(p),
            "请勿添加程序数据目录、采样目录或受排除的系统目录"
        );
        // Assign each item to the most specific root. Splitting an indexed
        // tree inherits that policy and transfers its vectors atomically.
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO roots(path) VALUES(?)", [path])?;
        if let Some((parent, mode)) = owner {
            let slash = std::path::MAIN_SEPARATOR;
            let base = path.trim_end_matches(slash);
            let low = format!("{base}{slash}");
            let high = format!("{base}{}", (slash as u8 + 1) as char);
            tx.execute(
                "UPDATE entries SET root=? WHERE root=? AND path>=? AND path<?",
                params![path, parent, low, high],
            )?;
            if tx.execute(
                "INSERT INTO active(root) SELECT ? FROM active WHERE root=?",
                params![path, parent],
            )? > 0
            {
                tx.execute(
                    "UPDATE docs SET root=? WHERE root=? AND path>=? AND path<?",
                    params![path, parent, low, high],
                )?;
                tx.execute("UPDATE roots SET sem=? WHERE path=?", params![mode, path])?;
                if mode != 0 {
                    let n:i64=tx.query_row("SELECT count(*) FROM vec JOIN docs ON docs.id=vec.d WHERE docs.root=?",[path],|r|r.get(0))?;
                    tx.execute(
                        "UPDATE roots SET nv=nv-? WHERE path=?",
                        params![n, parent],
                    )?;
                    tx.execute("UPDATE roots SET nv=? WHERE path=?", params![n, path])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
    fn request_inner(&self, mut v: Value) -> Result<Value> {
        extensions::normalize(&mut v);
        let op = string(&v, "op")?;
        if matches!(
            op,
            "search"
                | "fileAction"
                | "askDocs"
                | "preview"
                | "open"
                | "scan"
                | "settings"
                | "compact"
                | "infoSpace"
        ) {
            self.care.touch();
        }
        #[cfg(windows)]
        if op == "installEngine" {
            let path = Path::new(string(&v, "path")?);
            ensure!(store::ext(path) == "zip", "请选择官方语义引擎 ZIP");
            let root = model::engine_root()?;
            let _parent = local_models::pin(root.parent().context("找不到引擎父目录")?)?;
            if let Err(e) = fs::create_dir(&root) {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(e).context("无法创建语义引擎目录");
                }
            }
            engine_import::install(path, &root)?;
            return Ok(json!(true));
        }
        if op == "cancelAnswer" {
            self.answers.cancel();
            return Ok(json!(true));
        }
        if op == "webSearch" {
            // Do not hold the settings mutex while the shell dispatches a URL.
            let settings = self.settings.lock().unwrap().clone();
            return portal::open(&settings, &v);
        }
        if op == "webConfig" {
            let s = self.settings.lock().unwrap();
            return Ok(json!({"sites":s.websites,"browser":s.browser}));
        }
        #[cfg(windows)]
        if op == "convertWindow" {
            ensure!(
                self.settings.lock().unwrap().tool_format,
                "格式转换工具已关闭"
            );
            return convert::request(&v, self.appearance.current());
        }
        if op == "tool" {
            return tools::request(self, &v);
        }
        #[cfg(windows)]
        if op == "appIcons" {
            return self.application_icons(&v);
        }
        if op == "drives" {
            return Ok(json!(bootstrap::drives()));
        }
        if op == "ocrProbe" {
            return recognition::probe(string(&v, "engine")?, v["data"].as_str().unwrap_or(""));
        }
        if op == "appearance" {
            return self.appearance_request(&v);
        }
        if op == "installation" {
            return Ok(json!({
                "version": env!("CARGO_PKG_VERSION"),
                "installed": self.installed,
                "dataDir": self.path.parent(),
                "relocated": self.path.parent().and_then(|p|p.file_name()).is_some_and(|s|s=="Perch-Index"),
                "dbBytes": self.path.metadata().map_or(0,|m|m.len()).saturating_add(self.path.with_file_name("catalog.sqlite3-wal").metadata().map_or(0,|m|m.len()))
            }));
        }
        let scans = if v["_popup"].as_bool() == Some(true) {
            &self.quick_scans
        } else {
            &self.scans
        };
        if op == "scanResults" || op == "cancelScan" {
            return scans.get(&v, op == "cancelScan");
        }
        let filters = if op == "search" {
            names::Filters::parse(&v)?
        } else {
            names::Filters::default()
        };
        let extension_only = !filters.ext.is_empty() && string(&v, "q")?.trim().is_empty();
        if op == "search" {
            let token = v["_token"]
                .as_u64()
                .map(|x| x as usize)
                .unwrap_or_else(|| scans.reserve());
            ensure!(scans.valid(token), "已被新查询替代");
            if v["mode"] != "file" && !extension_only {
                ensure!(
                    !self.settings.lock().unwrap().effective().empty(),
                    "请先在设置的收录范围中勾选正文文档类型"
                );
                if v["mode"] == "keyword" && v["persistent"].as_bool() != Some(true) {
                    return scans.start(self, &v, token, filters);
                }
                ensure!(
                    matches!(v["mode"].as_str(), Some("keyword" | "hybrid" | "semantic")),
                    "未知的检索方式"
                );
                return search::with_reader(&self.path, &self.names_reader, |reader| {
                    search::run_live(self, reader.names.connection(), &v, scans.ticket(token))
                });
            }
            let t = Instant::now();
            if let Some(mut result) = self.calculator(&v, filters) {
                result["ms"] = json!(t.elapsed().as_millis());
                return Ok(result);
            }
            let mut result = search::with_reader(&self.path, &self.names_reader, |reader| {
                let ticket = scans.ticket(token);
                reader.names.cancellable(
                    move || ticket.check().is_err(),
                    |names| self.palette(names, &v, filters),
                )
            })?;
            if extension_only {
                result["extensionOnly"] = json!(true);
                result["mode"] = json!("file");
            }
            result["ms"] = json!(t.elapsed().as_millis());
            result["note"] = json!("");
            return Ok(result);
        }
        if op == "status" {
            return self.status();
        }
        let mut db = store::connect(&self.path)?;
        let path = v["path"].as_str().unwrap_or("");
        let doc = v["doc"].as_i64().unwrap_or(-1);
        match op {
            "fileAction" => return fileops::request(self, &db, &v),
            "askDocs" => return answers::run(self, &mut db, &v),
            "infoSpace" => return care::inspect(self, &db),
            "issues" => return issues::page(&mut db, &v),
            "imagePage" => return recognition::image_page(db, &v),
            "pdfPage" => return pdf_preview::page(db, &v),
            "preview" => return ondemand::preview(&db, &v),
            "chunk" => {
                let snapshot = v["snapshot"].as_str();
                let tx = db.transaction()?;
                if let Some(expected) = v["expectedPath"].as_str() {
                    let valid: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM current_docs WHERE id=? AND path=?)",
                        params![doc, expected],
                        |row| row.get(0),
                    )?;
                    ensure!(valid, "文件位置已更新，请重新搜索");
                }
                let pos = v["pos"].as_i64().context("缺少片段号")?;
                if let Some(snapshot) = snapshot {
                    let path = v["expectedPath"].as_str().context("需要原文位置")?;
                    let anchor = v["snapshotPos"].as_i64().unwrap_or(pos);
                    trace::validate(&tx, doc, anchor, path, snapshot)?;
                }
                return Ok(tx
                    .query_row(
                        "SELECT c.loc,c.body FROM readable c JOIN current_docs x ON x.id=c.d WHERE c.d=? AND c.pos=?",
                        params![doc, pos],
                        |r| Ok(json!({"loc":r.get::<_,String>(0)?,"text":store::decode(r.get_ref(1)?)?})),
                    )
                    .context("资料已更新，请重新搜索")?);
            }
            "open" if v.get("launchId").is_some() => return self.open_application(&v, &mut db),
            "open" => {
                let sql = if v["entry"].as_bool() == Some(true) {
                    "SELECT path FROM entries WHERE id=?"
                } else {
                    "SELECT path FROM docs WHERE id=?"
                };
                let path: String = db
                    .query_row(sql, [doc], |r| r.get(0))
                    .context("资料已更新，请重新搜索")?;
                if let Some(expected) = v["expectedPath"].as_str() {
                    ensure!(expected == path, "搜索结果已过期，按 F5 刷新后重试");
                }
                let usage_ticket = v["_historyEpoch"]
                    .as_u64()
                    .unwrap_or_else(|| self.usage_ticket());
                let private = recommend::private_usage(&v);
                let ticket = (!private && v["_popup"] == true && v["resume"].is_object()).then(|| {
                    v["_remember"]
                        .as_u64()
                        .unwrap_or_else(|| self.resume.reserve())
                });
                let p = Path::new(&path);
                // Only explicit launches use this branch. A plain open request
                // for an indexed executable remains reveal-only on Windows.
                let run_exe = v["runExe"] == true;
                if run_exe {
                    self.check_exe(&db, p, &v)?;
                }
                ensure!(p.is_absolute() && p.exists(), "文件已移动或不可访问");
                let reveal = v["reveal"].as_bool().unwrap_or(false);
                #[cfg(windows)]
                let reveal = {
                    let e = store::ext(p);
                    let regular = store::openable(&e)
                        || media::mime(&e).is_some()
                        || matches!(store::kind(&e), "image" | "archive")
                        || matches!(
                            e.as_str(),
                            "mp4"
                                | "mp3"
                                | "wav"
                                | "mkv"
                                | "avi"
                                | "mov"
                                | "flac"
                                | "odt"
                                | "ods"
                                | "odp"
                        );
                    let reveal = reveal || (!p.is_dir() && !regular && !run_exe);
                    shell::open_path(p, reveal)?;
                    reveal
                };
                if let Some(t) = ticket {
                    let minutes = self.settings.lock().unwrap().resume_minutes;
                    self.resume.commit(t, &v["resume"], &path, minutes);
                }
                if reveal || private {
                    return Ok(json!(true));
                }
                let _ = self.remember_file(&mut db, &path, usage_ticket, &v);
                return Ok(json!(true));
            }
            _ => {}
        }
        let _guard = self.config_lock.lock().unwrap();
        let mut full = false;
        match op {
            "guide" => {
                full = bootstrap::choose(&mut db, string(&v, "action")?)?;
                self.resume.clear();
            }
            "recheckOffice" => {
                let queued=office_refresh::request(&mut db, path)?;
                if queued>0 {
                    self.resume.clear();
                    self.answers.cancel();
                    self.scans.clear();
                    self.quick_scans.clear();
                    self.scope_epoch.fetch_add(1,SeqCst);
                    self.version.fetch_add(1,SeqCst);
                    self.send(Signal::Full);
                }
                return Ok(json!({"queued":queued}));
            }
            "ocrRetry" => {
                db.execute("DELETE FROM ocr_runs WHERE err!=''", [])?;
                full = true;
            }
            "add" => {
                self.add_root(&mut db, path)?;
                full = true;
            }
            "remove" => {
                db.execute("DELETE FROM roots WHERE path=?", [path])?;
                full = true;
            }
            "semantic" => {
                let on = v["enabled"].as_bool().context("缺少设置")?;
                ensure!(
                    !on || !store::pref::<Model>(&db, "model")?.hash.is_empty(),
                    "请先在设置中导入模型"
                );
                store::policy(
                    &mut db,
                    path,
                    if !on {
                        0
                    } else if v["deep"].as_bool() == Some(true) {
                        1
                    } else {
                        2
                    },
                    on || v["full"].as_bool() != Some(false),
                )?;
                full = true;
            }
            "compact" => {
                ensure!(self.paused(), "请先暂停索引，再整理空间");
                self.scans.clear();
                self.quick_scans.clear();
                db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL;")?;
                store::compact(&mut db, &self.stop)?;
            }
            "clearText" => {
                self.scans.clear();
                self.quick_scans.clear();
                self.pause.store(true, SeqCst);
                self.unload();
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                store::set(&tx, "paused", &true)?;
                store::clear_text(&tx)?;
                tx.commit()?;
                full = true;
            }
            "import" => {
                #[cfg(windows)]
                {
                    let dir = model::engine_root()?.join(model::ENGINE_DIRECTORY);
                    local_models::check(&dir)
                        .context("请先在「设置 → 增强 → 语义模型」导入引擎 ZIP，点击问号可复制下载地址")?;
                }
                let p = Path::new(path);
                ensure!(
                    p.is_absolute() && store::ext(p) == "gguf",
                    "请选择 Qwen3-Embedding-0.6B 的 GGUF 文件"
                );
                let _locks = local_models::pin(p)?;
                ensure!(p.is_file(), "请选择本机已有的 GGUF 文件");
                let (mt, bytes) = stat(p)?;
                let (name, hash) = model::inspect(p)?;
                ensure!(stat(p)? == (mt, bytes), "文件正在变化，请等待写入完成");
                if store::pref::<Model>(&db, "model")?.hash != hash {
                    let mut trial = model::Engine::new();
                    let n = self.embedding_threads();
                    let vector = trial
                        .embed(p, n, &["Perch 语义检索验证".into()])
                        .context("试推理失败，原模型与向量未更改")?;
                    ensure!(
                        vector.len() == 1
                            && vector[0].len() == 1024
                            && vector[0].iter().all(|x| x.is_finite())
                            && stat(p)? == (mt, bytes),
                        "语义模型自检失败，原索引已保留"
                    );
                } else {
                    // Same model hash skips the trial worker and its launch check.
                    #[cfg(windows)]
                    engine_import::verify(&model::engine_root()?.join(model::ENGINE_DIRECTORY))?;
                }
                let m = Model {
                    path: path.into(),
                    mt,
                    bytes,
                    name,
                    hash,
                };
                self.unload();
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                if store::pref::<Model>(&tx, "model")?.hash != m.hash {
                    tx.execute_batch("DELETE FROM vec; UPDATE roots SET nv=0; DELETE FROM jobs; INSERT INTO jobs SELECT c.id FROM c JOIN selected_docs d ON d.id=c.d JOIN roots r ON r.path=d.root WHERE r.sem=1 OR (r.sem=2 AND c.pos=0); INSERT INTO fast_queue SELECT c.id FROM roots r JOIN selected_docs d ON r.path=d.root JOIN c ON c.d=d.id AND c.pos=0 WHERE r.sem=2;")?;
                }
                store::set(&tx, "model", &m)?;
                tx.commit()?;
            }
            "choiceStats" => return recommend::comparison::get(&db),
            "clearUsage" | "clearChoices" | "forgetUsage" => return self.forget_usage(&mut db, &v),
            "clearRecentFolders" => {
                db.execute("DELETE FROM prefs WHERE k='folderRecent'", [])?;
            }
            "settings" => {
                let mut s: Settings = serde_json::from_value(v["settings"].clone())?;
                s.p_mode &= s.p_enabled;
                preferences::validate(&s)?;
                let old = self.settings.lock().unwrap().clone();
                #[cfg(windows)]
                if old.startup != s.startup {
                    startup(s.startup, self.installed).context("无法更新当前用户的登录启动项")?
                }
                full = old.ntfs != s.ntfs
                    || old.excluded != s.excluded
                    || old.body_types != s.body_types
                    || old.size_caps() != s.size_caps()
                    || old.skip_build != s.skip_build
                    || old.skip_system != s.skip_system
                    || old.ocr != s.ocr
                    || old.ocr_pdf != s.ocr_pdf
                    || old.ocr_images != s.ocr_images
                    || old.ocr_engine != s.ocr_engine
                    || old.ocr_data != s.ocr_data;
                let scope_changed = old.scope_changed(&s);
                if let Err(err) = self.save_preferences(&mut db, &old, &s) {
                    #[cfg(windows)]
                    if old.startup != s.startup {
                        startup(old.startup, self.installed).context("设置未保存，无法恢复登录启动项")?;
                    }
                    return Err(err);
                }
                self.appearance.flush(&self.path);
                let retention_changed = old.resume_minutes != s.resume_minutes
                    || old.show_recent != s.show_recent
                    || old.windows_recent != s.windows_recent
                    || old.learn_choices != s.learn_choices
                    || old.measure_choices != s.measure_choices
                    || old.p_enabled != s.p_enabled
                    || old.p_mode != s.p_mode
                    || old.ranking != s.ranking
                    || old.launcher != s.launcher
                    || old.calc != s.calc
                    || old.dates != s.dates
                    || old.convert != s.convert
                    || old.squash_duplicates != s.squash_duplicates
                    || old.tool_ocr != s.tool_ocr
                    || old.tool_format != s.tool_format
                    || old.websites != s.websites
                    || old.browser != s.browser
                    || old.tool_capture != s.tool_capture
                    || old.tool_notes != s.tool_notes
                    || old.tool_shutdown != s.tool_shutdown;
                self.recommendations.lock().unwrap().apply(&s);
                let disable_timer = !s.tool_shutdown;
                if disable_timer {
                    self.tools.stop();
                }
                if retention_changed || full {
                    self.resume.clear();
                }
                if scope_changed {
                    self.scans.clear();
                    self.quick_scans.clear();
                    self.answers.cancel();
                    self.scope_epoch.fetch_add(1, SeqCst);
                }
            }
            "unload" | "pause" => {
                let on = op == "unload" || v["enabled"].as_bool().context("缺少暂停选项")?;
                let before = self.pause.swap(on, SeqCst);
                if let Err(e) = store::set(&db, "paused", &on) {
                    self.pause.store(before, SeqCst);
                    return Err(e);
                }
                if on {
                    self.unload()
                } else {
                    full = true
                }
            }
            "scan" => full = true,
            _ => bail!("不支持的操作"),
        }
        if matches!(op, "add" | "remove" | "semantic" | "clearText" | "compact") {
            self.resume.clear();
            self.answers.cancel();
            self.scans.clear();
            self.quick_scans.clear();
            self.scope_epoch.fetch_add(1, SeqCst);
        }
        self.status.lock().unwrap().error.clear();
        if full {
            self.version.fetch_add(1, SeqCst);
            self.send(Signal::Full)
        } else {
            self.send(Signal::Wake)
        }
        Ok(json!(true))
    }
}
#[cfg(windows)]
#[path = "platform/windows/entry.rs"]
mod entry;
#[cfg(not(windows))]
#[path = "platform/cli.rs"]
mod entry;

#[cfg(windows)]
pub fn run_host() {
    model::register_engine_verifier(engine_import::verify);
    entry::run()
}
#[cfg(not(windows))]
pub fn run_host() -> Result<()> {
    entry::run()
}

/// An in-process session for trusted Rust hosts. One owner per private directory.
/// The adapter owns the worker lifetime; one-shot CLI commands do not create it.
/// This is not a network or untrusted IPC endpoint.
#[cfg(not(windows))]
pub struct Session(Arc<App>);
#[cfg(not(windows))]
impl Session {
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(Self(App::start(dir.canonicalize()?)?))
    }
    /// Only data operations are currently supported by portable hosts.
    pub fn query(&self, request: Value) -> Result<Value> {
        ensure!(matches!(request["op"].as_str(), Some("status" | "search" | "preview" | "chunk" | "issues")),
            "此平台暂不支持该操作");
        self.0.request(request)
    }
}
#[cfg(not(windows))]
impl Drop for Session {
    fn drop(&mut self) { self.0.shutdown() }
}

#[cfg(test)]
mod rapid36;
