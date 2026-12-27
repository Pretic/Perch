//! A native file picker creates an in-process capability. Web messages cannot
//! supply a scope, payload, executable or output directory.
use super::*;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::sync::atomic::AtomicU8;
const IDLE: u8 = 0;
const RUN: u8 = 1;
const STOP: u8 = 2;
static ERROR: Mutex<Option<String>> = Mutex::new(None);
#[cfg(windows)]
static WORKER: Mutex<Option<thread::JoinHandle<()>>> = Mutex::new(None);
static PHASE: AtomicU8 = AtomicU8::new(IDLE);
static LAST: Mutex<Option<Value>> = Mutex::new(None);

pub(super) struct Visit {
    folder: PathBuf,
}
impl Drop for Visit {
    fn drop(&mut self) {
        PHASE.store(IDLE, SeqCst);
    }
}
pub(super) fn cancel() -> bool {
    if PHASE.compare_exchange(RUN, STOP, SeqCst, SeqCst).is_err() {
        return false;
    }
    real_check::cancel();
    true
}
pub(super) fn cancelled() -> bool {
    PHASE.load(SeqCst) == STOP
}
pub(super) fn running() -> bool {
    PHASE.load(SeqCst) != IDLE
}
pub(super) fn progress() -> Value {
    let mut state = real_check::progress();
    state["running"] = json!(running());
    state["finishing"] = json!(cancelled());
    state["latest"] = LAST
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .unwrap_or_default();
    state["error"] = json!(ERROR.lock().unwrap_or_else(|p| p.into_inner()).as_deref());
    state
}
fn safe_plan(p: &Value) -> Value {
    fn bounded(x: &Value, hi: u64) -> Option<u64> {
        x.as_u64().filter(|&n| n <= hi)
    }
    json!({"adaptive":p["adaptive"].as_bool(),"cpu":bounded(&p["cpu"],100),
        "availableGiB":bounded(&p["availableMb"],4_194_304).map(|n|n/1024),
        "battery":p["battery"].as_bool(),"batch":bounded(&p["batch"],64),
        "delayMs":bounded(&p["delayMs"],40),"embed":bounded(&p["embedding"],8)})
}
const FIELDS: &[&str] = &[
    "schema",
    "docs",
    "chunks",
    "queries",
    "top1",
    "top5",
    "p50Us",
    "p95Us",
    "buildMs",
    "elapsedMs",
];
const BAD: &str = "统计字段异常，未写入报告。";
#[cfg(test)]
pub(super) fn sanitized(
    metrics: &Value,
    start: &Value,
    end: &Value,
    logical: usize,
) -> Result<Value> {
    let obj = metrics.as_object().context(BAD)?;
    ensure!(obj.len() == FIELDS.len(), BAD);
    for &k in FIELDS {
        ensure!(
            obj.get(k)
                .and_then(Value::as_u64)
                .is_some_and(|n| n <= u32::MAX as u64),
            BAD
        );
    }
    let v = |k: &str| metrics[k].as_u64().unwrap();
    ensure!(
        v("schema") == 1
            && (1..=96).contains(&v("docs"))
            && v("chunks") <= v("docs") * 3
            && v("top1") <= v("top5")
            && v("top5") <= v("queries")
            && v("queries") <= v("docs")
            && v("p50Us") <= v("p95Us"),
        BAD
    );
    Ok(
        json!({"perchVersion":env!("CARGO_PKG_VERSION"),"logicalThreads":logical.min(4096),"metrics":metrics,
        "before":safe_plan(start),"after":safe_plan(end)}),
    )
}
const CUMULATIVE:&str="batches ambiguous anyTop5 found folders denied waitMs complete";
const LABELS: &str = "cpuName";
const COUNTS:&str="ramMiB cpuSamples cpuMin cpuMax cpuMean minFreeMiB batterySamples pausedMs yieldMs queryUs indexed direct skippedRead skippedText skippedLarge matchOther noLiteral readFiltered readPin readStat readSample runId checkpoint phase endReason pendingFiles pendingPhrases";
const PROBE:&str="shortQueries shortTop1 shortTop5 shortUs shortP50Us shortP95Us reciprocalMicros ambiguousMiss uniqueMiss located shortLocated";
const FORMATS: &str = "word excel slides pdf ofd text other";
const COLUMNS: &str = "docs queries top1 top5 located";

fn checked(payload: &Value, start: &Value, end: &Value, logical: usize) -> Result<Value> {
    fn numbers(v: &Value, names: &str, other: usize) -> Result<()> {
        ensure!(
            v.as_object().context(BAD)?.len() == names.split_whitespace().count() + other,
            BAD
        );
        for k in names.split_whitespace() {
            ensure!(
                v[k].as_u64().is_some_and(|x| x <= 9_007_199_254_740_991),
                BAD
            );
        }
        Ok(())
    }
    let m = &payload["metrics"];
    let detail = &payload["detail"];
    let probe = &payload["probe"];
    let formats = &payload["formats"];
    let catalog=&payload["catalog"];
    numbers(m, &format!("{} {CUMULATIVE}", FIELDS.join(" ")), 0)?;
    numbers(detail, COUNTS, 1)?;
    let d=|k:&str| detail[k].as_u64().unwrap();
    ensure!(d("skippedRead")==d("readFiltered")+d("readPin")+d("readStat")+d("readSample")
        , BAD);
    let samples = &payload["samples"];
    const PARTS: &str = "indexed direct noQuote tooLarge encrypted timeout limit access noText scan unsupported malformed changed other";
    let mut totals = [0u64; 5];
    for (key, group) in samples.as_object().context(BAD)? {
        ensure!("doc xls ppt rtf wps et dps docx xlsx pptx pdf ofd text other".split_whitespace().any(|g| g==key), BAD);
        numbers(group, PARTS, 0)?;
        for (i,k) in PARTS.split_whitespace().enumerate() {
            totals[i.min(4)] += group[k].as_u64().unwrap();
        }
    }
    ensure!(totals == [d("indexed"),d("direct"),d("skippedText"),d("skippedLarge"),d("readSample")],BAD);
    numbers(probe, PROBE, 0)?;
    numbers(catalog,"docs countStatus countAttempts indexVersion hanEligible asciiEligible codeEligible",5)?;
    ensure!(matches!(catalog["indexVersion"].as_u64(),Some(0|24..=26)),BAD);
    let status=catalog["countStatus"].as_u64().unwrap();
    let attempts=catalog["countAttempts"].as_u64().unwrap();
    ensure!(status<=4 && attempts<=2 && (attempts==0)==(status==0)
        && (status==1 || catalog["docs"]==0), BAD);
    for (key,total) in [("phrase",&m["queries"]),("short",&probe["shortQueries"]),
        ("pairHan",&catalog["hanEligible"]),("pairAscii",&catalog["asciiEligible"]),("pairCode",&catalog["codeEligible"])] {
        let lane=&catalog[key];
        numbers(lane,"queries top1 top5 top10 top20 top50 top80 folded outside cutoff batchTop5 displaced improved stale timeouts errors preempted p50Us p95Us scanQueries scanTimeouts over100 over500 over1000 timeoutBeforeSearch asciiTimeouts mixedTimeouts unicodeTimeouts asciiTrials unicodeTrials mixedTrials scanTrials groupTop5 outsideUnderLimit p99Us queryUs validationUs timeoutUs retries candidateUs",0)?;
        let v=|k:&str|lane[k].as_u64().unwrap();
        let q=v("queries");
        let trials=q+v("timeouts");
        let attempts=trials+v("stale")+v("errors")+v("preempted");
        ensure!(attempts<=d("indexed"),BAD);
        if key.starts_with("pair") {
            let eligible=total.as_u64().context(BAD)?;
            let expected=eligible.div_ceil(16);
            ensure!(eligible<=d("indexed") && attempts<=expected
                && (m["complete"]!=1||attempts==expected)
                && if key=="pairHan" { v("unicodeTrials")==trials } else {v("asciiTrials")==trials}, BAD);
        }
        ensure!(v("asciiTrials")+v("mixedTrials")+v("unicodeTrials")==trials
            && v("asciiTimeouts")<=v("asciiTrials") && v("mixedTimeouts")<=v("mixedTrials")
            && v("unicodeTimeouts")<=v("unicodeTrials")
            && v("scanTrials")==v("scanQueries")+v("scanTimeouts")
            && v("groupTop5")>=v("top5") && v("groupTop5")<=q
            && v("outsideUnderLimit")+v("cutoff")==v("outside")
            && v("candidateUs")<=v("queryUs") && v("p95Us")<=v("p99Us"), BAD);
        ensure!(v("over1000")<=v("over500") && v("over500")<=v("over100") && v("over100")<=q
            && v("timeoutBeforeSearch")<=v("timeouts")
            && v("asciiTimeouts")+v("mixedTimeouts")+v("unicodeTimeouts")==v("timeouts"), BAD);
        ensure!(v("scanQueries")<=q && v("scanTimeouts")<=v("timeouts") && q+v("stale")+v("timeouts")+v("errors")+v("preempted")<=total.as_u64().context(BAD)?
            && q<=detail["indexed"].as_u64().context(BAD)?
            && v("top1")<=v("top5") && v("top5")<=v("top10") && v("top10")<=v("top20")
            && v("top20")<=v("top50") && v("top50")<=v("top80")
            && v("top80")+v("folded")+v("outside")==q && v("cutoff")<=v("outside")
            && v("batchTop5")<=q && v("displaced")<=v("batchTop5") && v("improved")<=q-v("batchTop5")
            && v("batchTop5")-v("displaced")+v("improved")==v("top5") && v("p50Us")<=v("p95Us"),BAD);
    }
    for field in LABELS.split_whitespace() {
        let s = detail[field].as_str().context(BAD)?;
        ensure!(
            s.chars().count() <= 120
                && s.chars().all(|c| c.is_ascii_alphanumeric()
                    || " .+_-()@[]".contains(c)
                    || ('一'..='鿿').contains(&c)),
            BAD
        );
    }
    ensure!(formats.as_object().context(BAD)?.len() == 7, BAD);
    for f in FORMATS.split_whitespace() {
        let row = &formats[f];
        numbers(row, COLUMNS, 0)?;
        let n = |k: &str| row[k].as_u64().unwrap();
        ensure!(
            n("top1") <= n("top5")
                && n("top5") <= n("queries")
                && n("queries") <= n("docs")
                && n("located") <= n("top5"),
            BAD
        );
    }
    let n = |k: &str| m[k].as_u64().unwrap();
    let calls=|k:&str|probe[k].as_u64().unwrap();
    ensure!(d("runId")>0 && d("checkpoint")>0 && d("phase")<=7 && d("endReason")<=5
        && (d("endReason")==1)==(n("complete")==1)
        && (d("phase")==6)==(n("complete")==1)
        && d("pendingPhrases")+n("queries")==n("docs")
        && d("pendingFiles")+n("docs")+d("skippedRead")+d("skippedText")+d("skippedLarge")==n("found"), BAD);
    // Read errors before classification are separate. Published documents
    // must still agree with all seven user-facing format totals.
    for (format, groups) in [("word","doc docx rtf wps"),("excel","xls xlsx et"),
        ("slides","ppt pptx dps"),("pdf","pdf"),("ofd","ofd"),("text","text"),("other","other")] {
        let count=groups.split_whitespace().map(|family|{
            samples[family]["indexed"].as_u64().unwrap_or(0)+samples[family]["direct"].as_u64().unwrap_or(0)
        }).sum::<u64>();
        ensure!(formats[format]["docs"]==count,BAD);
    }
    ensure!(calls("shortQueries") <= n("queries")
        && calls("shortTop1") <= calls("shortTop5") && calls("shortTop5") <= calls("shortQueries")
        && calls("shortLocated") <= calls("shortTop5") && calls("shortP50Us") <= calls("shortP95Us")
        && calls("ambiguousMiss") <= n("ambiguous")
        && calls("ambiguousMiss")+calls("uniqueMiss")+n("top5")==n("queries")
        && calls("reciprocalMicros") <= n("top5").saturating_mul(1_000_000)
        && d("indexed")+d("direct")==n("docs") && d("matchOther")+n("top5")==n("anyTop5")
        && d("noLiteral")+n("anyTop5")==n("queries") && d("yieldMs")+d("pausedMs")==n("waitMs"),BAD);
    for k in COLUMNS.split_whitespace() {
        ensure!(
            (if k=="located" { calls(k) } else { n(k) }) == FORMATS
                .split_whitespace()
                .map(|f| formats[f][k].as_u64().unwrap())
                .sum::<u64>(),
            BAD
        );
    }
    ensure!(
        n("schema") == 3
            && n("found") > 0
            && n("found") >= n("docs")
            && (n("complete")==0 || n("found")==n("docs")+d("skippedLarge")+d("skippedText")+d("skippedRead"))
            && n("chunks") <= 3 * n("docs")
            && n("anyTop5") >= n("top5")
            && n("anyTop5") <= n("queries")
            && n("ambiguous") <= n("queries")
            && n("complete") <= 1
            && (n("batches") > 0 || n("docs")==0)
            && n("p50Us") <= n("p95Us") && (n("complete")==0 || n("queries")==n("docs")),
        BAD
    );
    Ok(
        json!({"perchVersion":env!("CARGO_PKG_VERSION"),"samples":samples,"catalog":catalog,"logicalThreads":logical.min(4096),"metrics":m,"detail":detail,
        "formats":formats,"probe":probe,"before":safe_plan(start),"after":safe_plan(end)}),
    )
}
fn persist(base: &Path, report: &Value) -> Result<String> {
    let _parent = local_models::pin(base)?;
    let dir = base.join("QA-Reports");
    if !dir.try_exists()? {
        fs::create_dir(&dir)?;
    }
    let _guard = local_models::pin(&dir)?;
    ensure!(dir.is_dir(), BAD);
    let bytes = serde_json::to_vec_pretty(report)?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let mut last = None;
    for _ in 0..3 {
        let id = getrandom::u64().map_err(|_| anyhow::anyhow!(BAD))?;
        let name = format!("Perch-QA-v1.0.1-{id:016x}-{}.json", &digest[..16]);
        let dest = dir.join(&name);
        let tmp = dir.join(format!(".partial-{id:016x}"));
        let mut f = match fs::File::create_new(&tmp) {
            Ok(f) => f,
            Err(e) => {
                last = Some(e);
                continue;
            }
        };
        let saved = (|| -> Result<()> {
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            ensure!(fs::read(&tmp)? == bytes && !dest.try_exists()?, BAD);
            fs::rename(&tmp, &dest)?;
            Ok(())
        })();
        if saved.is_ok() {
            for _ in 0..3 {
                if let Ok(readback) = fs::read(&dest) {
                    ensure!(readback == bytes, BAD);
                    return Ok(name);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            // The bytes were verified and the rename succeeded. A transient
            // lock on the new file must never create a second report.
            return Ok(name);
        }
        let _ = fs::remove_file(&tmp);
        std::thread::sleep(Duration::from_millis(60));
    }
    drop(last);
    bail!("无法写入本地报告，请检查可用空间和目录权限。")
}
impl Visit {
    pub(super) fn new(folder: PathBuf) -> Result<Self> {
        ensure!(
            PHASE.compare_exchange(IDLE, RUN, SeqCst, SeqCst).is_ok(),
            "本机测试正在进行。"
        );
        LAST.lock().unwrap_or_else(|p| p.into_inner()).take();
        ERROR.lock().unwrap_or_else(|p| p.into_inner()).take();
        Ok(Self { folder })
    }
    #[cfg(windows)]
    pub(super) fn launch(self, app: Arc<App>) -> Result<Value> {
        let mut slot = WORKER.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(old) = slot.take() {
            let _ = old.join();
        }
        let worker = thread::Builder::new()
            .name("perch-background-check".into())
            .stack_size(6 * 1024 * 1024)
            .spawn(move || {
                // Retain the phase guard until even the final status has been published.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    perch_platform::background_thread();
                    let _io = scheduling::LowIo::enter();
                    self.process(&app, data_dir::root(app.installed))
                }));
                if let Err(e) = result
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("测试中断，可查看已保存的阶段统计。")))
                {
                    *ERROR.lock().unwrap_or_else(|p| p.into_inner()) = Some(e.to_string());
                }
            })
            .map_err(|_| anyhow::anyhow!("无法启动后台测试线程。"))?;
        *slot = Some(worker);
        Ok(json!({"started":true}))
    }
    #[cfg(test)]
    pub(super) fn run_in_profile(self, app: &App, profile: Result<PathBuf>) -> Result<Value> {
        self.process(app, profile)
    }
    fn process(&self, app: &App, profile: Result<PathBuf>) -> Result<Value> {
        ensure!(!cancelled() && !app.stop.load(SeqCst), "本机测试已停止。");
        let before = app.load_snapshot();
        let profile = profile.ok();
        let logical = thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(0);
        let mut old: Option<(String, Vec<u8>)> = None;
        let mut latest = None;
        real_check::background(app, &self.folder, &mut |snapshot| {
            let report = checked(&snapshot, &before, &app.load_snapshot(), logical)?;
            let name = profile.as_ref().and_then(|p| persist(p, &report).ok());
            // Publish a fresh, independently readable file before retiring
            // our previous checkpoint. Never append or overwrite an edited one.
            let public = json!({"report":report,"file":name,
                "partial":report["metrics"]["complete"]==0});
            *LAST.lock().unwrap_or_else(|p| p.into_inner()) = Some(public.clone());
            latest = Some(public);
            if let (Some(base), Some(filename)) = (&profile, name) {
                if let Some((previous, bytes)) = old.take() {
                    let dir = base.join("QA-Reports");
                    if let Ok(_pin) = local_models::pin(&dir) {
                        let path = dir.join(previous);
                        if let Ok(_held) = local_models::pin(&path) {
                            let unchanged = fs::symlink_metadata(&path)
                                .is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
                                && fs::read(&path).is_ok_and(|v| v == bytes);
                            drop(_held);
                            if unchanged {
                                let _ = fs::remove_file(path);
                            }
                        }
                    }
                }
                old = Some((filename, serde_json::to_vec_pretty(&report)?));
            }
            Ok(())
        })?;
        latest.context("没有生成可用的测试结果。")
    }
}
#[cfg(windows)]
pub(super) fn shutdown() {
    cancel();
    let worker = WORKER.lock().unwrap_or_else(|p| p.into_inner()).take();
    if let Some(worker) = worker {
        let _ = worker.join();
    }
}
#[cfg(windows)]
pub(super) fn reveal(app: &App) -> Result<Value> {
    let folder = data_dir::root(app.installed)?.join("QA-Reports");
    let _pin = local_models::pin(&folder)?;
    ensure!(folder.is_dir(), "还没有本地报告。");
    let file = LAST
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .and_then(|r| r["file"].as_str())
        .map(|n| folder.join(n));
    if let Some(file) = file.filter(|p| p.is_file()) {
        let _pin = local_models::pin(&file)?;
        shell::open_path(&file, true)?;
    } else {
        shell::open_path(&folder, false)?;
    }
    Ok(Value::Bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn metrics() -> Value {
        json!({"schema":1,"docs":2,"chunks":6,"queries":2,"top1":1,"top5":2,"p50Us":10,
            "p95Us":25,"buildMs":12,"elapsedMs":78})
    }
    #[test]
    fn closed_numeric_schema_and_load_privacy() {
        let trap = json!({"folder":"secret-user","battery":"secret-user","cpu":["hidden"],"threads":1234567890});
        for i in 0..4096 {
            let mut v = metrics();
            let k = FIELDS[i % FIELDS.len()];
            v[k] = match (i / FIELDS.len()) % 6 {
                0 => json!({"value":"secret-user"}),
                1 => json!(["secret-user"]),
                2 => json!(u64::MAX),
                3 => json!("secret-user"),
                4 => json!(-1),
                _ => Value::Null,
            };
            assert!(sanitized(&v, &trap, &trap, 16).is_err());
        }
        let mut v = metrics();
        v["path"] = json!("secret-user");
        assert!(sanitized(&v, &trap, &trap, 16).is_err());
        let body = sanitized(&metrics(), &trap, &trap, 16).unwrap().to_string();
        for key in ["folder", "secret-user", "hidden", "1234567890"] {
            assert!(!body.contains(key))
        }
    }
    #[test]
    fn separate_byte_checked_reports() -> Result<()> {
        let folder = std::env::temp_dir().join(format!("qa41-{}", getrandom::u64().unwrap()));
        fs::create_dir(&folder)?;
        let dir = folder.join("QA-Reports");
        let sample = sanitized(&metrics(), &Value::Null, &Value::Null, 20)?;
        let first = dir.join(persist(&folder, &sample)?);
        let lock = fs::File::open(&first)?;
        let old = fs::read(&first)?;
        for _ in 0..32 {
            let next = persist(&folder, &sample)?;
            let bytes = fs::read(dir.join(&next))?;
            assert_eq!(bytes, old);
            assert!(next.ends_with(&format!(
                "-{}.json",
                &format!("{:x}", Sha256::digest(&bytes))[..16]
            )));
        }
        assert_eq!(fs::read_dir(&dir)?.count(), 33);
        drop(lock);
        assert_eq!(fs::read(&first)?, old);
        fs::remove_dir_all(&folder)?;
        Ok(())
    }
    #[cfg(unix)]
    #[test]
    fn linked_report_folder_refused() -> Result<()> {
        let base = std::env::temp_dir().join(format!("qa-link-{}", getrandom::u64().unwrap()));
        fs::create_dir(&base)?;
        std::os::unix::fs::symlink(&base, base.join("QA-Reports"))?;
        assert!(persist(&base, &json!({})).is_err());
        fs::remove_dir_all(&base)?;
        Ok(())
    }
}
