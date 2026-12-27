//! Main window and quick-window operations. Indexed objects use typed IDs and an exact path
//! match. A destructive action is a proposal until the UI accepts a single-use
//! ticket. The commit request never supplies source or destination paths.
use super::*;
#[cfg(any(windows, test))]
pub(crate) mod receipt;
#[cfg(any(windows, test))]
mod transfer;
#[cfg(windows)]
mod windows;
#[cfg(not(windows))]
mod windows {
    use super::*;
    pub(super) fn owner(_: &Value) -> Result<isize> {
        Ok(0)
    }
    pub(super) fn put(_: isize, _: &[PathBuf]) -> Result<()> {
        bail!("文件剪贴板需要 Windows")
    }
    pub(super) fn clipboard(_: isize) -> Result<Clip> {
        bail!("文件剪贴板需要 Windows")
    }
    pub(super) fn run(_: isize, _: &Job) -> Result<()> {
        bail!("文件操作需要 Windows")
    }
}

fn text(p: &Path) -> Result<&str> {
    p.to_str().context("文件名无法显示，请在资源管理器中操作")
}
fn key(p: &Path) -> PathBuf {
    perch_platform::path_key(p)
}
fn below_or_equal(p: &Path, parent: &Path) -> bool {
    key(p).starts_with(key(parent))
}
fn stamp(m: &fs::Metadata) -> Result<i64> {
    Ok(m.modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as i64)
}

// Check all parents *before* accessing the selected node. The pathname
// from CF_HDROP may have originated in another program, not in Perch.
fn inspect(p: &Path) -> Result<fs::Metadata> {
    use std::path::Component;
    let raw = text(p)?;
    ensure!(
        p.is_absolute()
            && !raw.contains('\0')
            && !p
                .components()
                .any(|c| matches!(c, Component::CurDir | Component::ParentDir)),
        "请选择有效的本地绝对路径"
    );
    #[cfg(windows)]
    {
        ensure!(
            launcher::local_disk(p) && !bootstrap::system_path(p),
            "仅支持本地固定磁盘的普通文件和文件夹。网络盘、移动盘或系统目录请在资源管理器中操作"
        );
        for part in p.components() {
            if let Component::Normal(name) = part {
                let n = name.to_string_lossy();
                ensure!(
                    !n.ends_with([' ', '.']) && !n.contains([':', '*', '?', '"', '<', '>', '|']),
                    "不支持此路径，请在资源管理器中处理"
                );
            }
        }
    }
    let chain: Vec<_> = p.ancestors().collect();
    let mut leaf = None;
    for node in chain.into_iter().rev() {
        if node.parent().is_none() && node != p {
            continue;
        }
        let m = node
            .symlink_metadata()
            .context("文件已移动或无法访问，请刷新后重试")?;
        ensure!(
            if node.parent().is_none() {
                m.is_dir()
            } else {
                !scanner::hidden(&m) && !m.is_symlink()
            },
            "不支持隐藏项、链接、系统项或脱机文件，请在资源管理器中处理"
        );
        ensure!(
            m.is_dir() || node == p && m.is_file(),
            "仅支持普通文件和文件夹"
        );
        if node == p {
            leaf = Some(m);
        }
    }
    leaf.context("无效的文件路径")
}
#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    path: PathBuf,
    folder: bool,
    mt: i64,
    size: u64,
    identity: (u64, u64),
}
impl Snapshot {
    fn read(p: &Path) -> Result<Self> {
        Self::with_metadata(p, inspect(p)?)
    }
    fn with_metadata(p: &Path, m: fs::Metadata) -> Result<Self> {
        #[cfg(windows)]
        let identity = windows::identity(p)?;
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            (m.dev(), m.ino())
        };
        #[cfg(not(any(windows, unix)))]
        let identity = (0, 0);
        Ok(Self {
            path: p.to_owned(),
            folder: m.is_dir(),
            mt: stamp(&m)?,
            size: if m.is_dir() { 0 } else { m.len() },
            identity,
        })
    }
    fn unchanged(&self, container: bool) -> Result<()> {
        let mut current = Self::read(&self.path)?;
        if container && current.folder {
            // Creating an unrelated sibling does not change which directory
            // receives a paste. Its ID, path and type still need to match.
            current.mt = self.mt;
        }
        ensure!(
            &current == self,
            "文件或文件夹已变化，已取消操作。请重新选择"
        );
        Ok(())
    }
}

/// Converter inputs are chosen independently of indexed results. Apply
/// their own eligibility policy, but use the same stable file identity.
#[cfg(any(windows, test))]
pub(crate) struct ConversionInput(Snapshot);
#[cfg(any(windows, test))]
impl ConversionInput {
    pub(crate) fn capture(path: &Path) -> Result<Self> {
        let m = path.symlink_metadata().context("无法读取转换文件")?;
        ensure!(m.is_file() && !m.is_symlink(), "仅支持普通文件");
        Ok(Self(Snapshot::with_metadata(path, m)?))
    }
    pub(crate) fn verify(&self) -> Result<()> {
        let path = &self.0.path;
        let current = Self::capture(path)
            .with_context(|| format!("源文件不可用，请重新选择「{}」", path.display()))?;
        ensure!(
            self.0 == current.0,
            "源文件已被替换或修改，已停止转换。请核对「{}」后重新添加",
            path.display()
        );
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct Selection {
    id: i64,
    entry: bool,
    path: PathBuf,
}
impl Selection {
    fn parse(v: &Value) -> Result<Self> {
        let id = v["doc"]
            .as_i64()
            .filter(|n| *n > 0)
            .context("请先选择一个文件或文件夹")?;
        let entry = v["entry"].as_bool().context("请选择文件搜索结果")?;
        Ok(Self {
            id,
            entry,
            path: PathBuf::from(string(v, "expectedPath")?),
        })
    }
    fn current(&self, db: &Connection, rules: &scanner::Rules) -> Result<Snapshot> {
        let sql = if self.entry {
            "SELECT e.root,e.mt,e.sz,e.kind='folder' FROM entries e JOIN roots r ON r.path=e.root WHERE e.id=? AND e.path=?"
        } else {
            "SELECT e.root,e.mt,e.sz,0 FROM selected_docs d JOIN entries e ON e.path=d.path AND e.mt=d.mt AND e.sz=d.sz JOIN roots r ON r.path=e.root WHERE d.id=? AND d.path=?"
        };
        let (root, mt, sz, folder): (String, i64, i64, bool) = db
            .query_row(sql, params![self.id, text(&self.path)?], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .context("此结果已变化或移出收录范围，请重新搜索")?;
        let p = &self.path;
        ensure!(
            p != Path::new(&root)
                && rules.accept(Path::new(&root), p)
                && !(folder
                    && rules.ignore_dir(&p.file_name().unwrap_or_default().to_string_lossy())),
            "此位置不在当前收录范围内"
        );
        let node = Snapshot::read(p)?;
        ensure!(
            node.folder == folder && (folder || node.mt == mt && node.size == sz as u64),
            "文件已更新，请刷新索引后再操作"
        );
        Ok(node)
    }
}

// Indexed direct children only. Bound memory and filesystem probes to one
// visible page. Inclusive/exclusive binary prefix bounds preserve % and _.
fn browse(a: &App, db: &Connection, rules: &scanner::Rules, p: &Path, v: &Value) -> Result<Value> {
    let limit = v["limit"].as_u64().unwrap_or(36).clamp(1, 36) as usize;
    let offset = v["offset"].as_u64().unwrap_or(0).min(i32::MAX as u64) as usize;
    let q = v["q"].as_str().unwrap_or_default();
    let filter = names::extension_filter(v)?;
    ensure!(q.len() <= 2048, "请缩短筛选条件");
    let words: Vec<_> = q.split_whitespace().map(str::to_lowercase).collect();
    ensure!(words.len() <= 48, "请减少筛选词");
    let base = text(p)?;
    let sep = std::path::MAIN_SEPARATOR;
    let lower = format!("{base}{sep}");
    let upper = format!("{base}{}", (sep as u8 + 1) as char);
    let start = lower.chars().count() + 1;
    let can_run = a.settings.lock().unwrap().launcher;
    let mut st = db.prepare_cached(
        "SELECT id,name,path,kind,ext,sz,mt,opens,last_open,pinyin,initials
        FROM entries WHERE path>=?1 AND path<?2 AND instr(substr(path,?3),?4)=0
        AND (?5='' OR (ext=?5 AND kind!='folder'))
        ORDER BY kind='folder' DESC,name COLLATE NOCASE,id",
    )?;
    let mut rows = st.query(params![lower, upper, start as i64, sep.to_string(), filter])?;
    let mut out = Vec::with_capacity(limit);
    let mut total = 0usize;
    while let Some(row) = rows.next()? {
        let s = |i: usize| -> Result<&str> { Ok(row.get_ref(i)?.as_str()?) };
        let name = s(1)?;
        if !words.is_empty() {
            let mut buf = Default::default();
            let (py, initials) = names::spells(name, s(9)?, s(10)?, &mut buf);
            let name = name.to_lowercase();
            if !words
                .iter()
                .all(|w| name.contains(w) || py.contains(w) || initials.contains(w))
            {
                continue;
            }
        }
        let path = Path::new(s(2)?);
        let kind = s(3)?;
        if path.parent() != Some(p)
            || path.file_name().and_then(|n| n.to_str()) != Some(name)
            || !rules.accept(p, path)
            || bootstrap::system_path(path)
            || kind == "folder" && rules.ignore_dir(name)
        {
            continue;
        }
        if total >= offset && out.len() < limit {
            let Ok(m) = path.symlink_metadata() else {
                continue;
            };
            if scanner::hidden(&m)
                || m.is_symlink()
                || m.is_dir() != (kind == "folder")
                || !m.is_dir() && !m.is_file()
            {
                continue;
            }
            let ext = s(4)?;
            out.push(
                json!({"id":row.get::<_,i64>(0)?,"name":name,"path":path,"kind":kind,
                "ext":ext,"sz":row.get::<_,i64>(5)?,"mt":row.get::<_,i64>(6)?,
                "opens":row.get::<_,i64>(7)?,"lastOpen":row.get::<_,i64>(8)?/1_000_000_000,
                "source":"文件夹内","canRunExe":can_run&&ext=="exe"&&kind!="folder"}),
            );
        }
        total += 1;
    }
    Ok(json!({"offset":offset,"total":total,"more":total>offset+out.len(),"items":out}))
}

const BATCH_LIMIT: usize = 128;
#[cfg(any(windows, all(test, unix)))]
const MAX_UNITS: usize = 262144;
#[derive(PartialEq, Debug)]
struct Clip {
    paths: Vec<PathBuf>,
    seq: u32,
}
// DROPFILES, then NUL-terminated UTF-16 file names followed by one extra NUL.
#[cfg(any(windows, all(test, unix)))]
fn file_drop(paths: &[PathBuf]) -> Result<Vec<u16>> {
    ensure!(
        (1..=BATCH_LIMIT).contains(&paths.len()),
        "请选择 1 至 {BATCH_LIMIT} 项"
    );
    let mut payload = vec![20, 0, 0, 0, 0, 0, 0, 0, 1, 0];
    for path in paths {
        let name = text(path)?;
        ensure!(!name.is_empty() && !name.contains('\0'), "文件名无效");
        let start = payload.len();
        payload.extend(name.encode_utf16().take(32768));
        ensure!(
            payload.len() - start <= 32767,
            "文件路径过长，请在资源管理器中复制"
        );
        payload.push(0);
        ensure!(
            payload.len() <= MAX_UNITS + 10,
            "路径总长度过大，请分批复制"
        );
    }
    payload.push(0);
    Ok(payload)
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Trash,
    Paste,
    Move,
}

struct Job {
    // A destination from the native picker is not necessarily indexed.
    selected: Option<Selection>,
    action: Action,
    source: Snapshot,
    dest: Option<Snapshot>,
    target: Option<PathBuf>,
}
struct Batch {
    token: String,
    created: Instant,
    catalog: PathBuf,
    popup: bool,
    jobs: Vec<Job>,
    clip: Option<Clip>,
}
// A pending confirmation in one window cannot replace the other window's.
static PENDING: Mutex<Vec<Batch>> = Mutex::new(Vec::new());
static EXECUTING: Mutex<()> = Mutex::new(());

fn vacant(target: &Path) -> Result<()> {
    match target.symlink_metadata() {
        Ok(_) => bail!("目标文件夹已有同名项目。为防覆盖，请先更名或另选位置"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => bail!("无法确认目标是否存在，已取消操作"),
    }
}
fn target_for(source: &Snapshot, dest: &Snapshot) -> Result<PathBuf> {
    ensure!(dest.folder, "请先选中目标文件夹");
    ensure!(
        !source.folder
            || (source.identity != dest.identity && !below_or_equal(&dest.path, &source.path)),
        "不能把文件夹复制或移动到它自己或其下级目录"
    );
    let target = dest
        .path
        .join(source.path.file_name().context("不支持整个磁盘操作")?);
    ensure!(
        key(&target) != key(&source.path),
        "已在同一个文件夹，请选择其他位置"
    );
    vacant(&target)?;
    Ok(target)
}
fn protected(a: &App, db: &Connection, source: &Snapshot) -> Result<()> {
    let p = &source.path;
    ensure!(
        p.parent().is_some() && !bootstrap::system_path(p),
        "不允许操作磁盘根目录或系统目录"
    );
    ensure!(
        !below_or_equal(&a.path, p)
            && !below_or_equal(p, a.path.parent().context("无效的数据目录")?),
        "不能移动或删除 Perch 的数据目录及其内容"
    );
    #[cfg(windows)]
    {
        if source.folder {
            windows::check_known_folders(p)?;
        }
        let exe = std::env::current_exe()?;
        ensure!(!below_or_equal(&exe, p), "不能移动或删除正在运行的 Perch");
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let dir = Path::new(&home);
            ensure!(
                !below_or_equal(dir, p)
                    && !(source.folder
                        && p.parent().is_some_and(|x| key(x) == key(dir))
                        && matches!(
                            p.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_ascii_lowercase()
                                .as_str(),
                            "documents" | "desktop" | "downloads" | "pictures" | "videos" | "music"
                        )),
                "请在资源管理器中管理系统用户文件夹"
            );
        }
    }
    if source.folder {
        for (r, _) in scanner::roots(db)? {
            ensure!(
                !below_or_equal(Path::new(&r), p),
                "此目录包含已设置的资料目录，请先在主窗口调整收录范围"
            );
        }
    }
    Ok(())
}
impl Job {
    fn recheck(&self, a: &App, db: &Connection, rules: &scanner::Rules) -> Result<()> {
        if let Some(selection) = &self.selected {
            let selected = selection.current(db, rules)?;
            if self.action == Action::Paste {
                ensure!(
                    self.dest.as_ref().is_some_and(|d| selected.path == d.path),
                    "粘贴目录已变化"
                );
            } else {
                ensure!(selected == self.source, "所选项目已变化，请重新选择");
                protected(a, db, &selected)?;
            }
        } else {
            ensure!(
                self.action == Action::Paste && self.dest.is_some(),
                "缺少文件身份信息"
            );
        }
        self.source.unchanged(false)?;
        if let (Some(dest), Some(target)) = (&self.dest, &self.target) {
            dest.unchanged(true)?;
            ensure!(target_for(&self.source, dest)? == *target, "目标位置已变化");
        }
        Ok(())
    }
}

fn propose(
    a: &App,
    db: &Connection,
    selected: Option<Selection>,
    mut source: Snapshot,
    action: Action,
    destination: Option<&str>,
    incoming: Option<&Path>,
) -> Result<Job> {
    let dest = if action == Action::Paste {
        let incoming = incoming.context("请先复制要粘贴的文件或文件夹")?;
        ensure!(source.folder, "请先选中目标文件夹");
        let from = Snapshot::read(incoming)
            .context("无法读取剪贴板里的文件，请使用本地普通文件或文件夹")?;
        ensure!(from.path.parent().is_some(), "无法复制整个磁盘");
        ensure!(
            !below_or_equal(&a.path, &from.path)
                && !below_or_equal(&from.path, a.path.parent().context("无效的数据目录")?),
            "不支持复制 Perch 的资料库"
        );
        Some(std::mem::replace(&mut source, from))
    } else {
        protected(a, db, &source)?;
        if action == Action::Move {
            let path = Path::new(destination.context("请选择移动到的文件夹")?);
            Some(Snapshot::read(path).context("无法访问目标文件夹，请选择本地普通文件夹")?)
        } else {
            None
        }
    };
    if let Some(d) = &dest {
        ensure!(
            !below_or_equal(&d.path, a.path.parent().context("无效的数据目录")?),
            "请另选目标位置"
        );
    }
    let target = dest.as_ref().map(|d| target_for(&source, d)).transpose()?;
    Ok(Job {
        action,
        selected,
        source,
        dest,
        target,
    })
}

fn distinct(paths: &[PathBuf]) -> Result<()> {
    ensure!(
        (1..=BATCH_LIMIT).contains(&paths.len()),
        "一次请选择 1 至 {BATCH_LIMIT} 项"
    );
    let keys: HashSet<_> = paths.iter().map(|p| key(p)).collect();
    ensure!(keys.len() == paths.len(), "所选文件重复，请重新选择");
    for path in &keys {
        ensure!(
            !path.ancestors().skip(1).any(|p| keys.contains(p)),
            "不能同时选择文件夹和其中的项目"
        );
    }
    Ok(())
}

impl Batch {
    fn new(a: &App, popup: bool, jobs: Vec<Job>, clip: Option<Clip>) -> Result<Self> {
        let sources: Vec<_> = jobs.iter().map(|j| j.source.path.clone()).collect();
        distinct(&sources)?;
        let mut targets = HashSet::new();
        for j in &jobs {
            if let Some(t) = &j.target {
                ensure!(
                    targets.insert(key(t)),
                    "所选项目在目标文件夹会重名，请分批操作"
                );
            }
        }
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("无法建立确认凭证，请重试"))?;
        Ok(Self {
            token: format!("{:032x}", u128::from_le_bytes(nonce)),
            created: Instant::now(),
            catalog: a.path.clone(),
            popup,
            jobs,
            clip,
        })
    }
    fn proposal(&self) -> Value {
        let first = &self.jobs[0];
        let (title, confirm, verb) = match first.action {
            Action::Trash => (
                "移到回收站？",
                "移到回收站",
                "若 Windows 提示永久删除，请取消。",
            ),
            Action::Move => ("确认移动？", "移动", "移动后，原位置将不再保留所选项目。"),
            Action::Paste => ("确认粘贴？", "粘贴", "复制一份，原位置的项目保持不变。"),
        };
        let count = self.jobs.len();
        let title = if count > 1 {
            format!("{title}（{count} 项）")
        } else {
            title.to_string()
        };
        let mut detail = self
            .jobs
            .iter()
            .map(|j| j.source.path.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(d) = &first.dest {
            detail.push_str(&format!("\n→ {}", d.path.display()));
        }
        if self.jobs.iter().any(|j| j.source.folder) {
            detail.push_str("\n包括所选文件夹及其中的全部内容。");
        }
        if count > 1 {
            detail.push_str("\n逐项执行，遇到错误会停止，已完成的项目不会撤销。");
        }
        detail.push_str(&format!("\n{verb}"));
        json!({"ticket":self.token,"title":title,"detail":detail,"confirmLabel":confirm,"count":count})
    }
    fn recheck(&self, a: &App, db: &Connection, rules: &scanner::Rules) -> Result<()> {
        ensure!(
            a.path == self.catalog && self.created.elapsed() <= Duration::from_secs(90),
            "操作确认已过期，请重新选择"
        );
        for j in &self.jobs {
            j.recheck(a, db, rules).with_context(|| {
                format!("{} 已变化或不可用，本次未执行", j.source.path.display())
            })?;
        }
        Ok(())
    }
}
fn release(token: &str, popup: bool) -> Result<Batch> {
    let mut pending = PENDING.lock().unwrap();
    let index = pending
        .iter()
        .position(|b| b.token == token && b.popup == popup)
        .context("确认已失效，请重新选择")?;
    Ok(pending.swap_remove(index))
}
fn changed(a: &App, job: &Job) {
    a.resume.clear();
    if job.action != Action::Paste {
        a.send(Signal::Dirty(job.source.path.clone()));
    }
    if let Some(p) = &job.target {
        a.send(Signal::Dirty(p.clone()))
    }
}
fn execute(
    a: &App,
    db: &Connection,
    rules: &scanner::Rules,
    owner: isize,
    batch: Batch,
) -> Result<Value> {
    if let Some(c) = &batch.clip {
        ensure!(
            &windows::clipboard(owner)? == c,
            "剪贴板内容已变化，请重新粘贴"
        );
    }
    // Validate the entire set before the first I/O. Recheck each endpoint
    // again immediately before use because a preceding copy may be lengthy.
    batch.recheck(a, db, rules)?;
    let count = batch.jobs.len();
    for (i, j) in batch.jobs.iter().enumerate() {
        let result = j.recheck(a, db, rules).and_then(|_| windows::run(owner, j));
        changed(a, j);
        if let Err(err) = result {
            let dest = j
                .target
                .as_ref()
                .map(|p| format!(" → {}", p.display()))
                .unwrap_or_default();
            bail!(
                "已确认完成 {i}/{count} 项，后续已停止。请核对 {}{dest}。{err:#}",
                j.source.path.display()
            );
        }
    }
    let first = &batch.jobs[0];
    let msg = match first.action {
        Action::Paste => "已复制到目标文件夹",
        Action::Move => "已移动到目标文件夹",
        Action::Trash => "已移入回收站",
    };
    let message = if count > 1 {
        format!("{msg} · {count} 项")
    } else {
        msg.to_string()
    };
    Ok(json!({"message":message,"path":first.target,"count":count,
        "destination":first.dest.as_ref().map(|s|&s.path)}))
}

pub(super) fn request(a: &App, db: &Connection, v: &Value) -> Result<Value> {
    let action = string(v, "action")?;
    let popup = v["_popup"] == true;
    if action == "cancel" {
        release(string(v, "ticket")?, popup)?;
        return Ok(json!(true));
    }
    let rules = scanner::Rules::new(a);
    if action == "commit" {
        let _single = EXECUTING
            .try_lock()
            .map_err(|_| anyhow::anyhow!("请等待当前文件操作完成"))?;
        let batch = release(string(v, "ticket")?, popup)?;
        return execute(a, db, &rules, windows::owner(v)?, batch);
    }
    if action == "browse" {
        let source = Selection::parse(v)?.current(db, &rules)?;
        ensure!(source.folder, "请先选中一个文件夹");
        return browse(a, db, &rules, &source.path, v);
    }
    let owner = windows::owner(v)?;
    let mut jobs = Vec::new();
    let mut clip = None;
    if action == "paste" {
        let (selection, destination) = if let Some(p) = v["_pickedDestination"].as_str() {
            ensure!(!popup, "请先选中目标文件夹");
            (None, Snapshot::read(Path::new(p))?)
        } else {
            let s = Selection::parse(v)?;
            let dest = s.current(db, &rules)?;
            (Some(s), dest)
        };
        let incoming = windows::clipboard(owner)?;
        distinct(&incoming.paths)?;
        for path in &incoming.paths {
            jobs.push(propose(
                a,
                db,
                selection.clone(),
                destination.clone(),
                Action::Paste,
                None,
                Some(path),
            )?);
        }
        clip = Some(incoming);
    } else {
        ensure!(
            matches!(action, "copy" | "move" | "trash"),
            "没有这项文件操作"
        );
        let requested = match v.get("targets") {
            None => std::slice::from_ref(v),
            Some(list) => list.as_array().context("无效的文件选择")?.as_slice(),
        };
        ensure!(
            (1..=BATCH_LIMIT).contains(&requested.len()),
            "一次请选择 1 至 {BATCH_LIMIT} 项"
        );
        let mut sources = Vec::with_capacity(requested.len());
        for item in requested {
            let s = Selection::parse(item)?;
            let node = s.current(db, &rules)?;
            sources.push((s, node));
        }
        if action == "copy" {
            let paths: Vec<_> = sources.into_iter().map(|(_, node)| node.path).collect();
            distinct(&paths)?;
            windows::put(owner, &paths)?;
            return Ok(
                json!({"message":format!("已复制 {} 项，可在文件夹或资源管理器中粘贴",paths.len())}),
            );
        }
        let (method, destination) = if action == "move" {
            (Action::Move, Some(string(v, "destination")?))
        } else {
            (Action::Trash, None)
        };
        for (s, node) in sources {
            jobs.push(propose(a, db, Some(s), node, method, destination, None)?);
        }
    }
    let batch = Batch::new(a, popup, jobs, clip)?;
    let result = batch.proposal();
    let mut pending = PENDING.lock().unwrap();
    pending.retain(|b| b.popup != popup && b.created.elapsed() <= Duration::from_secs(90));
    pending.push(batch);
    Ok(result)
}
#[cfg(all(test, unix))]
mod tests;
