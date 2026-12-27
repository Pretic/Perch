//! Optional NTFS directory identity and change-journal accelerator.
//!
//! No volume writes, raw disk reads, background service or privilege changes.
//! The MFT enumerator supplies identities only. A USN record does not give
//! file size, last-write time, a complete hard-link list or an ACL check.
//! Only names observed through the policy-filtered user walk enter our DB.
//! One full verification per day also covers open handles, missed notifications
//! and permission changes which are not reliably represented by a file event.
#![cfg_attr(not(windows), allow(dead_code))]
use super::*;
use std::{
    collections::hash_map::RandomState,
    hash::BuildHasher,
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};
#[cfg(windows)]
#[path = "ntfs/windows.rs"]
mod native;
#[cfg(all(windows, feature = "field-qa"))]
pub(crate) mod probe38;

#[derive(Default)]
struct Report {
    mft: usize,
    usn: usize,
    fallback: usize,
    reason: String,
}
static REPORT: LazyLock<Mutex<Report>> = LazyLock::new(Default::default);

pub(crate) fn status() -> Value {
    let report = REPORT.lock().unwrap();
    let r = &*report;
    let mode = match (r.mft > 0, r.usn > 0, r.fallback > 0) {
        (false, false, false) => "idle",
        (true, false, false) => "mft",
        (false, true, false) => "usn",
        (false, false, true) => "fallback",
        _ => "mixed",
    };
    let mut parts = Vec::new();
    if r.mft > 0 {
        parts.push(format!("MFT 核验 {} 个目录", r.mft))
    }
    if r.usn > 0 {
        parts.push(format!("USN 增量核对 {} 个目录", r.usn))
    }
    if r.fallback > 0 {
        parts.push(format!("常规扫描 {} 个目录（{}）", r.fallback, r.reason))
    }
    if parts.is_empty() {
        parts.push("等待下一次目录检查".into())
    }
    json!({"mode":mode,"mft":r.mft,"usn":r.usn,"fallback":r.fallback,"detail":parts.join("，")})
}
fn fallback(why: &str) {
    let mut r = REPORT.lock().unwrap();
    r.fallback += 1;
    // Errors are our own fixed labels, never record names or OS messages.
    if r.reason.is_empty() {
        r.reason = why.to_string()
    }
}

const MAX_MFT: usize = 2_000_000;
const MAX_DIRS: usize = 160_000;
const MAX_CHANGES: usize = 2048;
const MAX_RAW: usize = 48 * 1024 * 1024;
const DIR: u32 = 0x10;
const REPARSE: u32 = 0x400;
const LINK_CHANGE: u32 = 0x1_0000;
const REPARSE_CHANGE: u32 = 0x10_0000;
const DIRECTORY_STRUCTURE: u32 = 0x100 | 0x200 | 0x1000 | 0x2000 | 0x800 | 0x8000 | REPARSE_CHANGE;
const VERIFY_AFTER: u64 = 86_400;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn component(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(['\\', '/', ':', '\0'])
        && name != "."
        && name != ".."
        && name.encode_utf16().count() <= 255
}
#[derive(Debug)]
struct Record {
    id: u64,
    parent: u64,
    usn: i64,
    reason: u32,
    attr: u32,
    name: String,
}
// Parse only documented V2 records using their actual record lengths and
// filename offsets. Unknown V3/V4 IDs must not be truncated to 64 bits.
fn records(mut input: &[u8], mut each: impl FnMut(Record) -> Result<()>) -> Result<()> {
    while !input.is_empty() {
        ensure!(input.len() >= 60, "记录头不完整");
        let n = u32::from_le_bytes(input[0..4].try_into()?) as usize;
        ensure!(
            (60..=input.len()).contains(&n) && n % 8 == 0,
            "记录长度无效"
        );
        ensure!(input[4..6] == [2, 0], "需要 USN V2 记录");
        let bytes = u16::from_le_bytes(input[56..58].try_into()?) as usize;
        let start = u16::from_le_bytes(input[58..60].try_into()?) as usize;
        ensure!(
            start >= 60 && start % 2 == 0 && bytes % 2 == 0 && bytes <= 510 && start + bytes <= n,
            "名称长度无效"
        );
        let name = char::decode_utf16(
            input[start..start + bytes]
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]])),
        )
        .collect::<std::result::Result<String, _>>()?;
        each(Record {
            id: u64::from_le_bytes(input[8..16].try_into()?),
            parent: u64::from_le_bytes(input[16..24].try_into()?),
            usn: i64::from_le_bytes(input[24..32].try_into()?),
            reason: u32::from_le_bytes(input[40..44].try_into()?),
            attr: u32::from_le_bytes(input[52..56].try_into()?),
            name,
        })?;
        input = &input[n..];
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct Journal {
    journal: u64,
    first: i64,
    next: i64,
}
#[derive(Default, Serialize, Deserialize)]
struct Checkpoint {
    volume: u32,
    root_id: u64,
    journal: u64,
    next: i64,
    verified: u64,
    policy: Vec<u8>,
    // Restricted to already indexed directories. Never persist the rest of
    // the volume, journal contents, or another user's paths.
    dirs: HashMap<u64, PathBuf>,
    #[serde(skip)]
    files: Vec<u64>,
}
impl Checkpoint {
    fn current(&self, j: Journal, volume: u32, root_id: u64, policy: &[u8], at: u64) -> bool {
        self.volume == volume
            && self.root_id == root_id
            && self.policy == policy
            && self.journal == j.journal
            && self.next >= j.first
            && self.next <= j.next
            && at
                .checked_sub(self.verified)
                .is_some_and(|age| age < VERIFY_AFTER)
            && self.dirs.len() <= MAX_DIRS
            && self.files.len() <= MAX_MFT
            && self
                .dirs
                .get(&root_id)
                .is_some_and(|s| s.as_os_str().is_empty())
            && self.files.windows(2).all(|p| p[0] < p[1])
    }
    fn encode(&self) -> Result<Vec<u8>> {
        // Encode sorted file IDs as deltas, avoiding one decimal string per
        // file. Contiguous MFT records normally compress to a few bytes.
        let mut buf = vec![0; 4];
        serde_json::to_writer(&mut buf, self)?;
        let n = buf.len();
        ensure!(
            n + self.files.len() * 8 <= MAX_RAW && self.files.len() <= MAX_MFT,
            "目录过大"
        );
        buf[..4].copy_from_slice(&(n as u32).to_le_bytes());
        buf.reserve_exact(self.files.len() * 8);
        let mut previous = 0u64;
        for &id in &self.files {
            buf.extend_from_slice(
                &id.checked_sub(previous)
                    .context("标识顺序错误")?
                    .to_le_bytes(),
            );
            previous = id;
        }
        let mut out = crc32fast::hash(&buf).to_le_bytes().to_vec();
        out.extend(zstd::bulk::compress(&buf, 1)?);
        Ok(out)
    }
    fn decode(data: &[u8]) -> Result<Self> {
        ensure!(data.len() > 4 && data.len() <= MAX_RAW, "快照长度无效");
        let buf = zstd::bulk::decompress(&data[4..], MAX_RAW)?;
        ensure!(
            data[..4] == crc32fast::hash(&buf).to_le_bytes(),
            "快照校验失败"
        );
        ensure!(buf.len() >= 4, "快照截断");
        let n = u32::from_le_bytes(buf[..4].try_into()?) as usize;
        ensure!(
            (4..=buf.len()).contains(&n)
                && (buf.len() - n) % 8 == 0
                && (buf.len() - n) / 8 <= MAX_MFT,
            "标识长度无效"
        );
        let mut cp: Self = serde_json::from_slice(&buf[4..n])?;
        let mut id = 0u64;
        cp.files.reserve_exact((buf.len() - n) / 8);
        for bytes in buf[n..].chunks_exact(8) {
            id = id
                .checked_add(u64::from_le_bytes(bytes.try_into()?))
                .context("标识越界")?;
            cp.files.push(id);
        }
        for path in cp.dirs.values() {
            ensure!(path.components().all(|c|matches!(c,std::path::Component::Normal(n) if n.to_str().is_some_and(component))),"目录记录无效")
        }
        Ok(cp)
    }
}

#[derive(Default)]
struct Delta {
    walk: bool,
    hints: scanner::Hints,
    paths: HashSet<PathBuf>,
    verify_names: HashSet<PathBuf>,
    added: HashSet<u64>,
    removed: HashSet<u64>,
}
impl Delta {
    // A directory move, link ambiguity or too many paths invalidates the
    // incremental plan. Still retain bounded *positive* hints for files whose
    // length and mtime would otherwise look unchanged in the fallback walk.
    fn require_walk(&mut self) {
        if !self.walk {
            self.walk = true;
            for p in self.paths.drain() {
                self.hints.mark(&p);
            }
            self.verify_names.clear();
            self.added.clear();
            self.removed.clear();
        }
    }
    fn observe(&mut self, root: &Path, cp: &Checkpoint, rec: Record) {
        if !self.walk && self.change(root, cp, &rec).is_ok() {
            return;
        }
        self.require_walk();
        if rec.attr & (DIR | REPARSE) == 0 {
            if let Some(parent) = cp.dirs.get(&rec.parent) {
                if component(&rec.name) {
                    let path = root.join(parent).join(&rec.name);
                    if path.starts_with(root) {
                        self.hints.mark(&path);
                    }
                }
            }
        }
    }
    fn change(&mut self, root: &Path, cp: &Checkpoint, rec: &Record) -> Result<()> {
        // A link outside this subtree can modify an indexed file. Any change
        // in link topology requires a fresh baseline, even for an unknown parent.
        ensure!(rec.reason & LINK_CHANGE == 0, "硬链接关系改变");
        if cp.dirs.contains_key(&rec.id) {
            ensure!(
                rec.reason & DIRECTORY_STRUCTURE == 0 && rec.attr & REPARSE == 0,
                "目录结构变化"
            );
        }
        let Some(parent) = cp.dirs.get(&rec.parent) else {
            ensure!(
                cp.files.binary_search(&rec.id).is_err() && !self.added.contains(&rec.id),
                "文件已跨目录移动"
            );
            return Ok(());
        };
        ensure!(
            rec.attr & REPARSE == 0 && rec.reason & REPARSE_CHANGE == 0,
            "重解析点变化"
        );
        if rec.attr & DIR != 0 || cp.dirs.contains_key(&rec.id) {
            ensure!(rec.reason & DIRECTORY_STRUCTURE == 0, "目录移动或权限改变");
            return Ok(());
        }
        ensure!(component(&rec.name), "变更名称无效");
        let path = root.join(parent).join(&rec.name);
        ensure!(path.starts_with(root), "目录记录越界");
        // Even within a known parent a hidden alias may share a file's
        // identity. Do not discard its event as an unrelated excluded name.
        if cp.files.binary_search(&rec.id).is_ok()
            && rec.reason & (0x100 | 0x200 | 0x1000 | 0x2000) == 0
        {
            self.verify_names.insert(path.clone());
        }
        self.paths.insert(path);
        ensure!(self.paths.len() <= MAX_CHANGES, "变更较多");
        if rec.reason & 0x200 != 0 {
            self.added.remove(&rec.id);
            self.removed.insert(rec.id);
        } else {
            self.removed.remove(&rec.id);
            if cp.files.binary_search(&rec.id).is_err() {
                self.added.insert(rec.id);
            }
        }
        Ok(())
    }
    fn verify_names(&self, db: &Connection, root: &str) -> Result<()> {
        let mut st =
            db.prepare_cached("SELECT EXISTS(SELECT 1 FROM entries WHERE root=? AND path=?)")?;
        for path in &self.verify_names {
            ensure!(
                st.query_row(
                    params![root, path.to_str().context("目录编码异常")?],
                    |row| row.get::<_, bool>(0)
                )?,
                "检测到文件别名或目录移动"
            );
        }
        Ok(())
    }
    // A completed name pass is allowed to precede extraction. A crash, pause
    // or settings change between them must not strand pending body work.
    fn unfinished(&mut self, db: &Connection, root: &str, cancel: &dyn Fn() -> bool) -> Result<()> {
        let mut st=db.prepare_cached("SELECT e.path,e.ext FROM entries e LEFT JOIN docs d ON d.path=e.path AND d.root=e.root
        WHERE e.root=? AND e.kind!='folder' AND e.ext IN body_ext AND e.id NOT IN cloud_names AND NOT EXISTS(SELECT 1 FROM body_limits b WHERE b.ext=e.ext AND e.sz>b.max_bytes)
        AND (d.path IS NULL OR d.mt!=e.mt OR d.sz!=e.sz OR d.err LIKE '读取失败%' OR d.err LIKE '%超过%' OR d.err LIKE '%300万%' OR d.err LIKE '%300 万%'
             OR EXISTS(SELECT 1 FROM office_cdata_refresh f WHERE f.d=d.id AND f.retry_after<=unixepoch()))")?;
        let mut q = st.query([root])?;
        while let Some(row) = q.next()? {
            ensure!(!cancel(), "已暂停");
            let ext = row.get_ref(1)?.as_str()?;
            if !ocr::supported(ext) {
                let path = PathBuf::from(row.get::<_, String>(0)?);
                ensure!(path.starts_with(root), "记录越界");
                self.paths.insert(path);
                ensure!(self.paths.len() <= MAX_CHANGES, "待处理文档较多")
            }
        }
        Ok(())
    }
    fn apply(self, cp: &mut Checkpoint) -> HashSet<PathBuf> {
        if !self.removed.is_empty() {
            cp.files.retain(|id| !self.removed.contains(id));
        }
        if !self.added.is_empty() {
            cp.files.extend(self.added);
            cp.files.sort_unstable();
            cp.files.dedup();
        }
        self.paths
    }
}

// Ephemeral per-volume MFT index. Only salted keys and file references
// survive a buffer. No disk cache of names outside selected roots.
#[derive(Default)]
struct Inventory {
    hash: RandomState,
    rows: Vec<(u64, u64)>,
}
impl Inventory {
    fn signature(&self, parent: u64, name: &str, dir: bool) -> u64 {
        self.hash.hash_one((parent, name, dir))
    }
    fn push(&mut self, r: Record) -> Result<()> {
        ensure!(self.rows.len() < MAX_MFT, "卷记录较多");
        self.rows
            .push((self.signature(r.parent, &r.name, r.attr & DIR != 0), r.id));
        Ok(())
    }
    fn sort(&mut self) -> Result<()> {
        self.rows.sort_unstable();
        ensure!(
            self.rows.windows(2).all(|x| x[0].0 != x[1].0),
            "目录记录存在歧义"
        );
        Ok(())
    }
    fn identity(&self, parent: u64, name: &str, dir: bool) -> Option<u64> {
        let key = self.signature(parent, name, dir);
        self.rows
            .binary_search_by_key(&key, |r| r.0)
            .ok()
            .map(|idx| self.rows[idx].1)
    }
}

#[derive(Default)]
pub(super) struct Plan {
    pub(super) paths: Option<HashSet<PathBuf>>,
    pub(super) hints: scanner::Hints,
    state: Option<Checkpoint>,
    ids: HashMap<PathBuf, u64>,
    cursor_only: bool,
    reset_after_walk: bool,
}
impl Plan {
    fn baseline(cp: Checkpoint) -> Self {
        let ids = HashMap::from([(PathBuf::new(), cp.root_id)]);
        Self {
            paths: None,
            hints: scanner::Hints::default(),
            state: Some(cp),
            ids,
            cursor_only: false,
            reset_after_walk: false,
        }
    }
    /// Resolve the parent via the already-authorized directory chain. A
    /// filename missing from MFT (e.g. a second hard link) disables replay.
    pub(super) fn observe(&mut self, pass: &Pass, root: &Path, p: &Path, is_dir: bool) {
        if self.paths.is_some() || self.state.is_none() {
            return;
        }
        let Some(inv) = &pass.inventory else { return };
        let id = (|| {
            let rel = p.strip_prefix(root).ok()?;
            let parent = self.ids.get(rel.parent()?)?;
            inv.identity(*parent, rel.file_name()?.to_str()?, is_dir)
        })();
        let Some(id) = id else {
            self.state = None;
            return;
        };
        let cp = self.state.as_mut().unwrap();
        if is_dir {
            let relative = p.strip_prefix(root).unwrap().to_path_buf();
            if cp.dirs.len() >= MAX_DIRS || cp.dirs.insert(id, relative.clone()).is_some() {
                self.state = None;
                return;
            }
            self.ids.insert(relative, id);
        } else {
            cp.files.push(id);
            if cp.files.len() > MAX_MFT {
                self.state = None
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Pass {
    enabled: bool,
    drive: Option<u8>,
    inventory: Option<Inventory>,
}
impl Pass {
    pub(super) fn begin(db: &Connection, enabled: bool) -> Self {
        *REPORT.lock().unwrap() = Report::default();
        let enabled = if enabled {
            let ok=db.execute_batch("CREATE TABLE IF NOT EXISTS ntfs_checkpoint(root TEXT PRIMARY KEY REFERENCES roots(path) ON DELETE CASCADE, state BLOB NOT NULL) WITHOUT ROWID;
              CREATE TABLE IF NOT EXISTS ntfs_cursor(root TEXT PRIMARY KEY REFERENCES ntfs_checkpoint(root) ON DELETE CASCADE, next INTEGER NOT NULL) WITHOUT ROWID;").is_ok();
            if !ok {
                fallback("无法保存校验点")
            }
            ok
        } else {
            if db.table_exists(None, "ntfs_checkpoint").unwrap_or(false) {
                let _ = db.execute("DELETE FROM ntfs_checkpoint", []);
            }
            false
        };
        Self {
            enabled,
            ..Default::default()
        }
    }
    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }
    pub(super) fn invalidate(&self, db: &Connection, root: &str) {
        if self.enabled {
            let _ = db.execute("DELETE FROM ntfs_checkpoint WHERE root=?", [root]);
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        db: &Connection,
        root: &str,
        active: bool,
        policy: &Value,
        cancel: &dyn Fn() -> bool,
    ) -> Plan {
        if !self.enabled {
            return Plan::default();
        }
        #[cfg(windows)]
        match self.plan(db, root, active, policy, cancel) {
            Ok(p) => return p,
            Err(err) => {
                if !cancel() {
                    fallback(&err.to_string())
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (active, policy, cancel);
            fallback("仅适用于 Windows 本地 NTFS 磁盘");
        }
        self.invalidate(db, root);
        Plan::default()
    }

    #[cfg(windows)]
    fn plan(
        &mut self,
        db: &Connection,
        root: &str,
        active: bool,
        policy: &Value,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Plan> {
        use sha2::{Digest, Sha256};
        let policy = Sha256::digest(serde_json::to_vec(policy)?).to_vec();
        let r = Path::new(root);
        let volume = native::Volume::open(r)?;
        let j = volume.query()?;
        let saved: Option<(Vec<u8>,i64)> = db
            .query_row(
                "SELECT state,next FROM ntfs_checkpoint JOIN ntfs_cursor USING(root) WHERE root=? AND length(state)<=?",
                params![root, MAX_RAW],
                |r| Ok((r.get(0)?,r.get(1)?)),
            )
            .optional()?;
        if let Some(mut cp) = saved
            .and_then(|(v, next)| {
                let mut cp = Checkpoint::decode(&v).ok()?;
                if cp.next > next {
                    return None;
                }
                cp.next = next;
                Some(cp)
            })
            .filter(|cp| cp.current(j, volume.serial, volume.root, &policy, now()))
        {
            if let Ok(mut delta) = volume.changes(r, &cp, j, cancel) {
                if delta.walk || delta.verify_names(db, root).is_err()
                    || active && delta.unfinished(db, root, cancel).is_err()
                {
                    ensure!(!cancel(), "已暂停");
                    delta.require_walk();
                    // Do not commit a cursor for an incomplete delta. Retain
                    // the old interval until the walker commits its own work.
                    fallback("变更较多或目录结构变化");
                    return Ok(Plan {
                        hints: delta.hints,
                        reset_after_walk: true,
                        ..Default::default()
                    });
                }
                // Validate all candidate directories before the scanner consumes
                // any scope. No deletion decisions based on unresolved paths.
                let cursor_only = delta.added.is_empty() && delta.removed.is_empty();
                let paths = delta.apply(&mut cp);
                // Adjacent events often share an Office or extraction folder.
                // Check every distinct parent once per frozen USN interval.
                let mut parents = HashSet::new();
                for path in &paths {
                    ensure!(!cancel(), "已暂停");
                    let parent = path.parent().context("目录记录无效")?;
                    if parents.insert(parent) {
                        ensure!(bootstrap::valid_root(parent), "路径已移动或包含重解析点");
                    }
                }
                cp.next = j.next;
                return Ok(Plan {
                    state: Some(cp),
                    paths: Some(paths),
                    cursor_only,
                    ..Default::default()
                });
            }
        }
        self.invalidate(db, root);
        ensure!(!cancel(), "已暂停");
        if self.drive != Some(volume.drive) {
            self.drive = Some(volume.drive);
            self.inventory = None;
            self.inventory = Some(volume.inventory(cancel)?);
        }
        ensure!(self.inventory.is_some(), "无法完整枚举目录");
        Ok(Plan::baseline(Checkpoint {
            volume: volume.serial,
            root_id: volume.root,
            journal: j.journal,
            next: j.next,
            verified: now(),
            policy,
            dirs: HashMap::from([(volume.root, PathBuf::new())]),
            files: vec![],
        }))
    }
    pub(super) fn finish(
        &self,
        db: &Connection,
        root: &str,
        mut plan: Plan,
        safe: bool,
        cancel: &dyn Fn() -> bool,
    ) {
        if !self.enabled || cancel() {
            return;
        }
        if plan.reset_after_walk {
            self.invalidate(db, root);
            return;
        }
        let Some(mut cp) = plan.state.take() else {
            if plan.paths.is_none() && !plan.ids.is_empty() {
                fallback("存在多路径文件或目录发生变化")
            }
            return;
        };
        if plan.paths.is_none() {
            cp.files.sort_unstable()
        }
        if !safe || (!plan.cursor_only && cp.files.windows(2).any(|p| p[0] == p[1])) {
            self.invalidate(db, root);
            fallback("目录读取不完整或存在硬链接");
            return;
        }
        let save = (|| -> Result<()> {
            // Updating unrelated files on this volume must not rewrite the
            // entire compressed identity set or cause a large WAL spike.
            let value = if plan.cursor_only {
                None
            } else {
                Some(cp.encode()?)
            };
            let tx = db.unchecked_transaction()?;
            if !cancel() {
                if let Some(blob) = value {
                    tx.execute("INSERT OR REPLACE INTO ntfs_checkpoint(root,state) SELECT path,?2 FROM roots WHERE path=?1",params![root,blob])?;
                }
                tx.execute("INSERT INTO ntfs_cursor(root,next) VALUES(?1,?2) ON CONFLICT(root) DO UPDATE SET next=excluded.next WHERE next<>excluded.next",params![root,cp.next])?;
                tx.commit()?;
            }
            Ok(())
        })();
        if save.is_err() {
            self.invalidate(db, root);
            fallback("未能保留校验点")
        } else if !cancel() {
            let mut r = REPORT.lock().unwrap();
            if plan.paths.is_some() {
                r.usn += 1
            } else {
                r.mft += 1
            }
        }
    }
}

#[cfg(test)]
#[path = "ntfs/tests.rs"]
mod tests;
