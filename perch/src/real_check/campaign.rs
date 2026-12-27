//! A job traverses the authorized tree once. A batch, including its private
//! SQLite database and excerpts, is dropped before the next one is read.
use super::*;
mod catalog;
use std::cell::{Cell, RefCell};

fn ms(d: Duration) -> u64 {
    d.as_millis() as u64
}
fn us(d: Duration) -> u64 {
    d.as_micros() as u64
}
fn label(v: &str) -> String {
    if v.contains(['/', '\\', ':']) {
        return String::new();
    }
    v.chars()
        .filter(|c| {
            c.is_ascii_alphanumeric() || " .+_-()@[]".contains(*c) || ('一'..='鿿').contains(c)
        })
        .take(120)
        .collect::<String>()
        .trim()
        .to_string()
}
#[cfg(target_arch = "x86_64")]
fn cpu_brand() -> String {
    use std::arch::x86_64::__cpuid;
    let mut brand = Vec::with_capacity(48);
    // CPUID extended brand leaves contain a generic product label, not a serial.
    #[allow(unused_unsafe)]
    unsafe {
        if __cpuid(0x80000000).eax < 0x80000004 {
            return String::new();
        }
        for code in 0x80000002..=0x80000004 {
            let r = __cpuid(code);
            for x in [r.eax, r.ebx, r.ecx, r.edx] {
                brand.extend(x.to_le_bytes())
            }
        }
    }
    // Some CPU model labels include “w/ Radeon”. Normalize that token
    // before rejecting path separators, rather than losing the entire brand.
    label(&String::from_utf8_lossy(&brand).replace(" w/ ", " with "))
}
#[cfg(not(target_arch = "x86_64"))]
fn cpu_brand() -> String {
    String::new()
}
#[cfg(windows)]
fn ram() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
        m.ullTotalPhys / 1048576
    } else {
        0
    }
}
#[cfg(not(windows))]
fn ram() -> u64 {
    0
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Format {
    docs: u64,
    queries: u64,
    top1: u64,
    top5: u64,
    located: u64,
}
fn category(p: &Path) -> usize {
    match p
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
        .as_str()
    {
        "doc" | "docx" | "wps" | "wpt" | "docm" | "dotx" | "dotm" | "dot" | "rtf" => 0,
        "xls" | "xlsx" | "et" | "ett" | "xlsm" | "xltx" | "xltm" | "xlt" => 1,
        "ppt" | "pptx" | "dps" | "dpt" | "pptm" | "pps" | "ppsx" | "potx" | "potm" | "pot" | "ppsm" => 2,
        "pdf" => 3,
        "ofd" => 4,
        "txt" | "md" | "csv" | "tsv" | "markdown" => 5,
        _ => 6,
    }
}
// Closed groups only, no raw extensions, error strings or filenames.
#[derive(Default, Serialize)]
#[serde(rename_all="camelCase")]
pub(super) struct SampleCounts {
    pub(super) indexed: u64,
    pub(super) direct: u64,
    pub(super) no_quote: u64,
    pub(super) too_large: u64,
    encrypted: u64,
    timeout: u64,
    limit: u64,
    access: u64,
    no_text: u64,
    scan: u64,
    unsupported: u64,
    malformed: u64,
    changed: u64,
    other: u64,
}
impl SampleCounts {
    pub(super) fn failed(&mut self, error: &anyhow::Error) {
        match if error.to_string()==UNAVAILABLE {"changed"} else {parser::sample_failure(error)} {
            "encrypted" => self.encrypted += 1,
            "timeout" => self.timeout += 1,
            "limit" => self.limit += 1,
            "access" => self.access += 1,
            "noText" => self.no_text += 1,
            "scan" => self.scan += 1,
            "unsupported" => self.unsupported += 1,
            "malformed" => self.malformed += 1,
            "changed" => self.changed += 1,
            _ => self.other += 1,
        }
    }
}
pub(super) fn family(path: &Path) -> &'static str {
    match store::ext(path).as_str() {
        "doc"|"dot" => "doc",
        "xls"|"xlt" => "xls",
        "ppt"|"pot"|"pps" => "ppt",
        "rtf" => "rtf",
        "wps"|"wpt" => "wps",
        "et"|"ett" => "et",
        "dps"|"dpt" => "dps",
        "docx"|"docm"|"dotx"|"dotm" => "docx",
        "xlsx"|"xlsm"|"xltx"|"xltm" => "xlsx",
        "pptx"|"pptm"|"potx"|"potm"|"ppsx"|"ppsm" => "pptx",
        "pdf" => "pdf",
        "ofd" => "ofd",
        "txt"|"md"|"csv"|"tsv"|"markdown" => "text",
        _ => "other"
    }
}
#[derive(Default)]
pub(super) struct Reads {
    pub(super) by_type: std::collections::BTreeMap<&'static str, SampleCounts>,
    pub(super) indexed: u64,
    pub(super) direct: u64,
    pub(super) filtered: u64,
    pub(super) pin: u64,
    pub(super) stat: u64,
    pub(super) sample: u64,
    pub(super) text: u64,
    pub(super) large: u64,
}

#[derive(Default)]
struct Load {
    last: Option<Instant>,
    samples: u64,
    min: u64,
    max: u64,
    sum: u64,
    free: Option<u64>,
    battery: u64,
    high: bool,
    slow: bool,
}
impl Load {
    fn update(&mut self, v: &Value) {
        let cpu = v["cpu"].as_u64();
        if let Some(x) = cpu {
            if self.samples == 0 || x < self.min {
                self.min = x
            }
            self.max = self.max.max(x);
            self.samples += 1;
            self.sum += x;
        }
        let mem = v["availableMb"].as_u64();
        if let Some(x) = mem {
            self.free = Some(self.free.unwrap_or(x).min(x))
        }
        let battery = v["battery"] == true;
        self.battery += u64::from(battery);
        let (c, m) = if self.high { (72, 2048) } else { (88, 1280) };
        self.high = cpu.is_some_and(|x| x >= c) || mem.is_some_and(|x| x < m);
        self.slow = battery || cpu.is_some_and(|x| x >= 60) || mem.is_some_and(|x| x < 3072);
        self.last = Some(Instant::now());
    }
}
struct Gate<'a> {
    a: &'a App,
    s: &'a Arc<Session>,
    epoch: usize,
    load: RefCell<Load>,
    paused: Cell<Duration>,
    yielded: Cell<Duration>,
}
impl Gate<'_> {
    fn stop(&self) -> bool {
        self.s.cancel.load(SeqCst)
            || self.a.stop.load(SeqCst)
            || self.a.scope_epoch.load(SeqCst) != self.epoch
            || crate::check_report::cancelled()
    }
    fn sample(&self) {
        if self
            .load
            .borrow()
            .last
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.load.borrow_mut().update(&self.a.load_snapshot());
        }
    }
    fn yield_for(&self, d: Duration, paused: bool) {
        let t = Instant::now();
        self.s.waiting.store(!paused, SeqCst);
        thread::sleep(d);
        self.s.waiting.store(false, SeqCst);
        let c = if paused { &self.paused } else { &self.yielded };
        c.set(c.get() + t.elapsed());
    }
    fn admit(&self) -> Result<()> {
        loop {
            ensure!(!self.stop(), STOPPED);
            if self.s.paused.load(SeqCst) {
                self.yield_for(Duration::from_millis(120), true);
                continue;
            }
            self.sample();
            if self.a.yield_index() {
                self.yield_for(Duration::from_millis(75), false);
                continue;
            }
            if self.load.borrow().high {
                self.yield_for(Duration::from_millis(240), false);
                continue;
            }
            return Ok(());
        }
    }
}

// Fixed-size log histogram. 64 sub-buckets per power of two keep the
// relative quantization below 1.6% without retaining per-query measurements.
struct Histogram {
    bins: Box<[u64]>,
    n: u64,
}
impl Default for Histogram {
    fn default() -> Self {
        Self {
            bins: vec![0;4096].into_boxed_slice(),
            n: 0,
        }
    }
}
impl Histogram {
    fn record(&mut self, x: u64) {
        let shift = (64 - x.leading_zeros() as usize).saturating_sub(7);
        self.bins[shift * 64 + (x >> shift) as usize] += 1;
        self.n += 1;
    }
    fn pct(&self, p: u64) -> u64 {
        let mut rank = (self.n * p).div_ceil(100);
        if rank == 0 {
            return 0;
        }
        for (i, &v) in self.bins.iter().enumerate() {
            if rank <= v {
                let shift = (i / 64).saturating_sub(1);
                return ((i - shift * 64) as u64) << shift;
            }
            rank -= v;
        }
        0
    }
}

#[derive(Default)]
struct Totals {
    run_id:u64,
    checkpoint:u64,
    // 0 active snapshot, 1 finished, 2 user, 3 scope, 4 shutdown, 5 interrupted.
    end_reason:u64,
    catalog: catalog::Catalog,
    r: Report,
    extra: Comparison,
    fmt: [Format; 7],
    read: Reads,
    query: Histogram,
    short: Histogram,
    query_us: u64,
    ambiguous: u64,
    any: u64,
}
impl Totals {
    fn output(
        &mut self,
        gate: &Gate<'_>,
        start: Instant,
        complete: bool,
    ) -> Result<Value> {
        let r = &mut self.r;
        let s = gate.s;
        let pause_ms = ms(gate.paused.get());
        let yield_ms = ms(gate.yielded.get());
        r.p50_us = self.query.pct(50);
        r.p95_us = self.query.pct(95);
        r.elapsed_ms = ms(start.elapsed());
        self.extra.short_p50_us = self.short.pct(50);
        self.extra.short_p95_us = self.short.pct(95);
        let mut metrics = serde_json::to_value(&*r)?;
        let mut add = |k: &str, v: u64| metrics[k] = json!(v);
        add("batches", s.batches.load(SeqCst) as u64);
        add("folders", s.folders.load(SeqCst) as u64);
        add("found", s.found.load(SeqCst) as u64);
        add("denied", s.denied.load(SeqCst) as u64);
        add("ambiguous", self.ambiguous);
        add("anyTop5", self.any);
        add("waitMs", pause_ms + yield_ms);
        add("complete", u64::from(complete));
        let load = gate.load.borrow();
        let skipped_read=self.read.filtered+self.read.pin+self.read.stat+self.read.sample;
        let pending_files=(s.found.load(SeqCst) as u64)
            .saturating_sub(r.docs+skipped_read+self.read.text+self.read.large);
        let details = json!({
            "runId":self.run_id,"checkpoint":self.checkpoint,
            "phase":s.phase.load(SeqCst),"endReason":self.end_reason,
            "pendingFiles":pending_files,"pendingPhrases":r.docs.saturating_sub(r.queries),
            "cpuName":cpu_brand(),"ramMiB":ram(),
            "cpuSamples":load.samples,"cpuMin":load.min,"cpuMax":load.max,
            "cpuMean":load.sum.checked_div(load.samples).unwrap_or(0),
            "minFreeMiB":load.free.unwrap_or(0),"batterySamples":load.battery,
            "pausedMs":pause_ms,"yieldMs":yield_ms,
            "queryUs":self.query_us,"indexed":self.read.indexed,"direct":self.read.direct,
            "readFiltered":self.read.filtered, "readPin":self.read.pin,
            "readStat":self.read.stat, "readSample":self.read.sample,
            "skippedRead":skipped_read,"skippedText":self.read.text,"skippedLarge":self.read.large,
            "matchOther":self.any-r.top5,"noLiteral":r.queries-self.any
        });
        let [word, excel, slides, pdf, ofd, text, other] = &self.fmt;
        Ok(
            json!({"samples":self.read.by_type,"metrics":metrics,"detail":details,"catalog":self.catalog.snapshot(),"probe":self.extra,"formats":{"word":word,"excel":excel,
            "slides":slides,"pdf":pdf,"ofd":ofd,"text":text,"other":other}}),
        )
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Comparison {
    located: u64,
    short_located: u64,
    short_p50_us: u64,
    short_p95_us: u64,
    short_queries: u64,
    short_top1: u64,
    short_top5: u64,
    short_us: u64,
    reciprocal_micros: u64,
    ambiguous_miss: u64,
    unique_miss: u64,
}

// Compare the displayed citation against the original in-memory excerpt.
// Byte offsets fail on Chinese text. Reject truncated ranges even when the
// requested phrase remains visible in the snippet.
fn verified(hit: &Value, parts: &[String]) -> bool {
    let index = |k: &str| hit[k].as_u64().and_then(|v| usize::try_from(v).ok());
    let (Some(pos), Some(start), Some(end), Some(text)) =
        (index("pos"), index("offset"), index("end"), hit["text"].as_str())
        else {return false};
    if start >= end || end - start != text.chars().count() {return false}
    parts.get(pos).is_some_and(|s| s.chars().skip(start).take(end-start).eq(text.chars()))
}


struct Job<'a> {
    gate: &'a Gate<'a>,
    folder: &'a Path,
    db: Connection,
    rules: scanner::Rules,
    totals: Totals,
    start: Instant,
    last: Option<Instant>,
    publish: &'a mut dyn FnMut(Value) -> Result<()>,
}
impl Job<'_> {
    fn checkpoint(&mut self, complete: bool, force: bool) -> Result<()> {
        if self.totals.r.queries == 0 && (!complete || self.gate.s.found.load(SeqCst) == 0) {
            return Ok(());
        }
        if !force
            && self
                .last
                .is_some_and(|at| at.elapsed() < Duration::from_secs(45))
        {
            return Ok(());
        }
        self.totals.checkpoint+=1;
        let payload = self
            .totals
            .output(self.gate, self.start, complete)?;
        (self.publish)(payload)?;
        self.last = Some(Instant::now());
        Ok(())
    }

    fn retrieve(&mut self, db: &Connection, probes: &[Probe]) -> Result<()> {
        let gate = self.gate;
        let stop = || gate.stop();
        for p in probes {
            gate.s.phase.store(3,SeqCst);
            gate.admit()?;
            let start = Instant::now();
            let hits = lookup(db, &p.quote, &stop)?;
            ensure!(!stop(), STOPPED);
            let elapsed = us(start.elapsed());
            let t = &mut self.totals;
            t.query.record(elapsed);
            t.query_us += elapsed;
            let class = &mut t.fmt[category(&p.source.path)];
            let literal = |h: &Value| h["text"].as_str().is_some_and(|v| v.contains(&p.quote));
            let rank = hits
                .iter()
                .take(5)
                .position(|h| h["id"] == p.local_id && literal(h));
            let shared = probes.iter().any(|other| {
                other.local_id != p.local_id
                    && other.excerpts.iter().any(|part| part.contains(&p.quote))
            });
            t.ambiguous += u64::from(shared);
            t.any += u64::from(hits.iter().take(5).any(literal));
            if let Some(k) = rank {
                let located = u64::from(verified(&hits[k], &p.excerpts));
                t.extra.located += located;
                class.located += located;
                t.r.top5 += 1;
                class.top5 += 1;
                t.extra.reciprocal_micros += 1_000_000 / (k + 1) as u64;
                if k == 0 {
                    t.r.top1 += 1;
                    class.top1 += 1;
                }
            } else if shared {
                t.extra.ambiguous_miss += 1
            } else {
                t.extra.unique_miss += 1
            }
            t.r.queries += 1;
            class.queries += 1;
            gate.s.queries.store(t.r.queries as usize, SeqCst);
            if p.from_index {gate.s.phase.store(4,SeqCst);}
            t.catalog.check(gate,&self.db,self.folder,p,&p.quote,catalog::Kind::Phrase,rank.is_some())?;
            // A paired harder search: use a short central fragment only,
            // still require the same source among the five returned hits.
            let n = p.quote.chars().count();
            let short = p
                .quote
                .chars()
                .skip((n - 4) / 2)
                .take(4)
                .collect::<String>();
            if !store::terms(&short, true).is_empty() {
                gate.s.phase.store(3,SeqCst);
                gate.admit()?;
                let start = Instant::now();
                let hits = lookup(db, &short, &stop)?;
                ensure!(!stop(), STOPPED);
                let elapsed = us(start.elapsed());
                t.short.record(elapsed);
                t.extra.short_us += elapsed;
                t.extra.short_queries += 1;
                let short_rank = hits.iter().take(5).position(|h| {
                    h["id"] == p.local_id && h["text"].as_str().is_some_and(|v| v.contains(&short))
                });
                if let Some(i)=short_rank {
                    t.extra.short_located += u64::from(verified(&hits[i], &p.excerpts));
                    t.extra.short_top5 += 1;
                    t.extra.short_top1 += u64::from(i == 0);
                }
                // Finish local accounting before an interruptible index comparison.
                if p.from_index {gate.s.phase.store(5,SeqCst);}
                t.catalog.check(gate,&self.db,self.folder,p,&short,catalog::Kind::Short,short_rank.is_some())?;
            }
            // Independent pair strata never enter either historical denominator.
            // Catalog::check creates a separate reader budget for each question.
            if p.from_index {
                for (kind,pair) in t.catalog.sample_pairs(&p.excerpts) {
                    gate.s.phase.store(7,SeqCst);
                    gate.admit()?;
                    let hits=lookup(db,&pair,&stop)?;
                    ensure!(!stop(), STOPPED);
                    let local=hits.iter().take(5).any(|h|h["id"]==p.local_id
                        && h["text"].as_str().is_some_and(|v|v.contains(&pair)));
                    t.catalog.check(gate,&self.db,self.folder,p,&pair,kind,local)?;
                }
            }
            self.checkpoint(false,false)?;
        }
        Ok(())
    }

    fn batch(&mut self, paths: Vec<PathBuf>) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let gate = self.gate;
        gate.s.phase.store(2,SeqCst);
        gate.admit()?;
        let start = Instant::now();
        let waited = gate.paused.get() + gate.yielded.get();
        let mut memory = sandbox()?;
        let mut r = Report::default();
        let probes = collect_paths(
            &self.db,
            &mut memory,
            self.folder,
            &self.rules,
            gate.s,
            &|| gate.stop(),
            &mut r,
            paths,
            &|| gate.admit(),
            &mut self.totals.read,
        )?;
        self.totals.r.build_ms += ms(start
            .elapsed()
            .saturating_sub(gate.paused.get() + gate.yielded.get() - waited));
        if probes.is_empty() {
            return Ok(());
        }
        self.totals.r.docs += r.docs;
        self.totals.r.chunks += r.chunks;
        gate.s.batches.fetch_add(1, SeqCst);
        for p in &probes {
            self.totals.fmt[category(&p.source.path)].docs += 1;
        }
        self.retrieve(&memory, &probes)?;
        self.checkpoint(false, true)?;
        let nap = if gate.load.borrow().slow { 200 } else { 20 };
        gate.yield_for(Duration::from_millis(nap), false);
        Ok(())
    }
}

pub(super) fn run(
    app: &App,
    folder: &Path,
    session: &Arc<Session>,
    publish: &mut dyn FnMut(Value) -> Result<()>,
) -> Result<()> {
    let start = Instant::now();
    let gate = Gate {
        a: app,
        s: session,
        epoch: app.scope_epoch.load(SeqCst),
        load: Default::default(),
        paused: Default::default(),
        yielded: Default::default(),
    };
    gate.admit()?;
    ensure!(
        folder.file_name().is_some(),
        "请选择资料文件夹，不能选择整块磁盘。"
    );
    local_models::check(folder).map_err(|_| {
        anyhow::anyhow!("请在本机固定磁盘选择可读取的资料文件夹，避开链接、网络盘和云端目录。")
    })?;
    ensure!(folder.is_dir(), "请选择可访问的资料文件夹。");
    let rules = scanner::Rules::new(app);
    ensure!(
        !folder
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("QA-Reports"))
            && rules.accept(folder, folder)
            && !rules.ignore_dir(&folder.file_name().unwrap_or_default().to_string_lossy()),
        "此目录已被排除。请选择普通资料文件夹。"
    );
    let reader=reader(&app.path);
    let index_version=reader.as_ref().ok().and_then(|db|db
        .pragma_query_value(None,"user_version",|row|row.get::<_,u64>(0)).ok())
        .filter(|v|matches!(v,24..=26)).unwrap_or(0);
    let db = reader
        .or_else(|_| sandbox())
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    let mut totals = Totals::default();
    totals.r.schema = 3;
    totals.catalog.index_version=index_version;
    // Generate a new, JSON-exact random identifier for this authorization only.
    // Never derive it from the selected folder, user or machine.
    totals.run_id=1+(getrandom::u64().map_err(|_| anyhow::anyhow!(UNAVAILABLE))? & ((1u64<<52)-1));
    let mut job = Job {
        gate: &gate,
        folder,
        db,
        rules: scanner::Rules::new(app),
        totals,
        start,
        last: None,
        publish,
    };
    let mut buffer = Vec::with_capacity(DOCUMENTS);
    let result = folder::walk(folder, &rules, session, &mut || {
        session.phase.store(1,SeqCst);
        gate.admit()
    }, &mut |path| {
        buffer.push(path);
        if buffer.len() == DOCUMENTS {
            job.batch(std::mem::replace(
                &mut buffer,
                Vec::with_capacity(DOCUMENTS),
            ))?
        }
        Ok(())
    })
    .and_then(|_| job.batch(buffer));
    let stopped = gate.stop();
    if job.totals.r.queries > 0 || (!stopped && result.is_ok() && session.found.load(SeqCst) > 0) {
        let complete=!stopped && result.is_ok();
        job.totals.end_reason=if complete {
            session.phase.store(6,SeqCst);
            1
        } else if app.stop.load(SeqCst) {4}
        else if app.scope_epoch.load(SeqCst)!=gate.epoch {3}
        else if stopped {2} else {5};
        job.checkpoint(complete, true)?;
        ensure!(result.is_ok() || stopped, "后台测试中断。已保留阶段统计。");
        return Ok(());
    }
    if stopped {
        bail!(STOPPED)
    }
    if result.is_err() {
        bail!(UNAVAILABLE)
    }
    bail!("{}", folder::none(session))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wps_template_families_match_their_format_groups() {
        for (i, file) in ["A.WpT", "B.ETT", "C.dpt"].into_iter().enumerate() {
            let path = Path::new(file);
            assert_eq!(category(path), i);
            assert_eq!(family(path), ["wps","et","dps"][i]);
        }
    }

    #[test]
    fn metadata_is_bounded_and_path_free() {
        assert_eq!(label(r"E:\Private\Document.txt"), "");
        assert_eq!(label("/tmp/private"), "");
        assert_eq!(label("Example(R) CPU 12-Core"), "Example(R) CPU 12-Core");
        assert_eq!(label(&"样".repeat(300)).chars().count(),120);
    }

    #[test]
    fn verifies_character_offsets_and_rejects_bad_ranges() {
        let parts = vec![String::new(), "开📚书目合计7份".into()];
        let hit = json!({"pos":1,"offset":2,"end":6,"text":"书目合计"});
        assert!(verified(&hit,&parts));
        for (k,v) in [("pos",0),("pos",2),("offset",7),("offset",-1),("end",99),("end",2)] {
            let mut broken=hit.clone(); broken[k]=json!(v);
            assert!(!verified(&broken,&parts));
        }
    }

    #[test]
    fn admissions_hysteresis_and_battery() {
        let mut load=Load::default();
        for (cpu,mb,battery,high,slow) in [
            (90,8192,false,true,true),(80,8192,false,true,true),
            (71,8192,false,false,true),(22,8192,false,false,false),
            (22,8192,true,false,true),(22,920,false,true,true),
            (22,1600,false,true,true),(22,6000,false,false,false)
        ] {
            load.update(&json!({"cpu":cpu,"availableMb":mb,"battery":battery}));
            assert_eq!((load.high,load.slow),(high,slow));
        }
        assert_eq!((load.samples,load.battery,load.free),(8,1,Some(920)))
    }

    #[test]
    fn quantile_bounds_and_long_run_storage() {
        let mut h=Histogram::default();
        for x in 1..=1_000_000 {h.record(x);}
        assert!((492_000..=500_000).contains(&h.pct(50)));
        assert!((935_000..=950_000).contains(&h.pct(95)));
        assert!(std::mem::size_of_val(&h)<34_000);
    }
}
