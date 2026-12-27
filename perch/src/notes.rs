//! One UTF-8 file per sticky note, separate from the search catalog.
//! Position records never contain a path or the note body. Losing them
//! only resets placement. Only IDs generated here can be opened.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) const DIR: &str = "Perch-Notes";
pub(crate) const LIMIT: usize = 64 * 1024;
const MAX_FILE: usize = 4 * LIMIT + 3;
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct State {
    pub rect: Option<[i32; 4]>,
    pub pin: bool,
    pub colour: u8,
    pub visible: bool,
    pub archived: bool,
}
pub(crate) struct Note {
    pub id: String,
    pub state: State,
    pub body: String,
    raw: Vec<u8>,
}
#[derive(Clone)]
pub(crate) struct Store(PathBuf);
pub(crate) struct Entry {
    pub id: String,
    pub state: State,
    modified: SystemTime,
}

fn safe_meta(path: &Path) -> Result<Option<fs::Metadata>> {
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(!m.file_type().is_symlink(), "便签目录和文件不可为链接");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            m.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) == 0,
            "请使用本机便签，不能使用链接或云端占位文件"
        );
    }
    Ok(Some(m))
}
fn folder(path: &Path) -> Result<()> {
    if safe_meta(path)?.is_none() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(path)?;
        }
        #[cfg(not(unix))]
        fs::create_dir(path)?;
    }
    ensure!(
        safe_meta(path)?.is_some_and(|m| m.is_dir()),
        "便签目录无法使用"
    );
    Ok(())
}
fn contents(path: &Path, cap: usize) -> Result<Vec<u8>> {
    let m = safe_meta(path)?.context("文件已移动或删除")?;
    ensure!(
        m.is_file() && m.len() <= cap as u64,
        "无法读取该文件，可能过大或格式不正确"
    );
    let mut bytes = Vec::with_capacity(m.len() as usize);
    File::open(path)?
        .take((cap + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= cap, "文件太大");
    Ok(bytes)
}
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.create_new(true).write(true).open(path)?;
    let written = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if written.is_err() {
        let _ = fs::remove_file(path);
    }
    written.context("写入便签失败，请检查磁盘空间与文件占用")
}
fn writable(path: &Path) -> Result<()> {
    if let Some(m) = safe_meta(path)? {
        ensure!(
            m.is_file() && !m.permissions().readonly(),
            "文件只读，无法保存"
        );
    }
    Ok(())
}

/// The profile lock serializes writes. Drop any uncommitted scratch file,
/// including when the other half of a note / backup pair cannot be staged.
struct PendingWrite {
    temp: PathBuf,
    committed: bool,
}
impl PendingWrite {
    fn stage(path: &Path, bytes: &[u8]) -> Result<Self> {
        writable(path)?;
        let mut name = path.as_os_str().to_owned();
        name.push(".saving");
        let temp = PathBuf::from(name);
        if let Some(m) = safe_meta(&temp)? {
            ensure!(m.is_file(), "便签暂存路径被占用");
            fs::remove_file(&temp)?;
        }
        write_new(&temp, bytes)?;
        Ok(Self {
            temp,
            committed: false,
        })
    }

    fn commit(mut self, path: &Path) -> Result<()> {
        writable(path)?;
        fs::rename(&self.temp, path).context("写入便签失败，请检查磁盘空间与文件占用")?;
        self.committed = true;
        Ok(())
    }
}
impl Drop for PendingWrite {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.temp);
        }
    }
}
fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    PendingWrite::stage(path, bytes)?.commit(path)
}
fn valid(id: &str) -> bool {
    let Some(s) = id
        .strip_prefix("note-")
        .and_then(|s| s.strip_suffix(".txt").or_else(|| s.strip_suffix(".md")))
    else {
        return false;
    };
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn editor_text(raw: &[u8]) -> Result<String> {
    let text = std::str::from_utf8(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(raw))
        .context("请用 UTF-8 保存便签")?;
    ensure!(!text.contains('\0'), "不支持二进制文件");
    let value = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n");
    ensure!(
        value.encode_utf16().count() <= LIMIT,
        "便签过长，请直接打开原文件"
    );
    Ok(value)
}
impl Store {
    pub fn at(root: &Path) -> Self {
        Self(root.join(DIR))
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
    fn meta(&self, id: &str, ext: &str) -> PathBuf {
        self.0.join(".state").join(format!("{id}.{ext}"))
    }
    fn check(&self) -> Result<()> {
        folder(&self.0)?;
        folder(&self.0.join(".state"))
    }
    fn state(&self, id: &str) -> State {
        contents(&self.meta(id, "json"), 2048)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
    pub fn remember(&self, id: &str, state: State) -> Result<()> {
        ensure!(valid(id), "无效的便签");
        self.check()?;
        if self.state(id) != state {
            atomic(&self.meta(id, "json"), &serde_json::to_vec(&state)?)?;
        }
        Ok(())
    }
    pub fn list(&self) -> Result<Vec<Entry>> {
        if safe_meta(&self.0)?.is_none() {
            return Ok(Vec::new());
        }
        self.check()?;
        let mut rows = Vec::new();
        for f in fs::read_dir(&self.0)? {
            let f = f?;
            let Some(id) = f
                .file_name()
                .to_str()
                .filter(|s| valid(s))
                .map(str::to_owned)
            else {
                continue;
            };
            let Ok(Some(m)) = safe_meta(&f.path()) else {
                continue;
            };
            if m.is_file() {
                rows.push(Entry {
                    state: self.state(&id),
                    id,
                    modified: m.modified().unwrap_or(UNIX_EPOCH),
                });
            }
        }
        rows.sort_unstable_by(|a, b| b.modified.cmp(&a.modified).then(b.id.cmp(&a.id)));
        Ok(rows)
    }
    pub fn title(&self, id: &str) -> Result<String> {
        ensure!(valid(id), "无效的便签");
        self.check()?;
        let path = self.0.join(id);
        ensure!(safe_meta(&path)?.is_some_and(|m| m.is_file()), "文件已移动");
        let mut prefix = Vec::new();
        File::open(path)?.take(512).read_to_end(&mut prefix)?;
        let raw = String::from_utf8_lossy(&prefix);
        let line = raw
            .trim_start_matches('\u{feff}')
            .trim()
            .lines()
            .next()
            .unwrap_or("");
        let summary: String = line.chars().filter(|x| !x.is_control()).take(28).collect();
        Ok(if summary.is_empty() {
            "空白便签".to_string()
        } else {
            summary.replace('&', "&&")
        })
    }
    pub fn create(&self, markdown: bool, text: &str) -> Result<Note> {
        self.check()?;
        let body = editor_text(text.as_bytes())?;
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let token = getrandom::u64().ok().context("无法创建便签编号")?;
        let ext = if markdown { "md" } else { "txt" };
        let id = format!("note-{millis:016x}{token:016x}.{ext}");
        let raw = body.as_bytes().to_vec();
        write_new(&self.0.join(&id), &raw)?;
        Ok(Note {
            id,
            state: State::default(),
            body,
            raw,
        })
    }
    pub fn load(&self, id: &str) -> Result<Note> {
        ensure!(valid(id), "无效的便签");
        self.check()?;
        let raw = contents(&self.0.join(id), MAX_FILE)?;
        let body = editor_text(&raw)?;
        Ok(Note {
            id: id.to_owned(),
            state: self.state(id),
            raw,
            body,
        })
    }
    pub fn previous(&self, id: &str) -> Result<String> {
        ensure!(valid(id), "无效的便签");
        self.check()?;
        editor_text(&contents(&self.meta(id, "bak"), MAX_FILE).context("没有可恢复的上一版")?)
    }
    fn save_conflict(&self, note: &mut Note, fresh: &str) -> Result<bool> {
        let mut other = self.create(note.id.ends_with(".md"), fresh)?;
        other.state = note.state;
        // On restart there must be a visible replacement before hiding the original.
        let placed = self.remember(&other.id, other.state);
        if placed.is_ok() && note.state.visible {
            let _ = self.remember(
                &note.id,
                State {
                    visible: false,
                    ..note.state
                },
            );
        }
        *note = other;
        placed.context("已另存便签，窗口位置未保存")?;
        Ok(true)
    }
    /// Save only text that changed. External edits are preserved as-is;
    /// conflicting contents go into a new note instead of being discarded.
    pub fn save(&self, note: &mut Note, text: &str) -> Result<bool> {
        ensure!(valid(&note.id), "无效的便签");
        let fresh = editor_text(text.as_bytes())?;
        if fresh == note.body {
            return Ok(false);
        }
        self.check()?;
        let dest = self.0.join(&note.id);
        let changed = || !matches!(contents(&dest, MAX_FILE), Ok(data) if data == note.raw);
        if changed() {
            return self.save_conflict(note, &fresh);
        }
        let body = PendingWrite::stage(&dest, fresh.as_bytes())?;
        let backup = self.meta(&note.id, "bak");
        let staged_backup = if note.body.is_empty() {
            None
        } else {
            Some(PendingWrite::stage(&backup, &note.raw)?)
        };
        let prior = if staged_backup.is_some() && safe_meta(&backup)?.is_some() {
            Some(contents(&backup, MAX_FILE)?)
        } else {
            None
        };
        // The original can change externally while the two files are being synced.
        if changed() {
            return self.save_conflict(note, &fresh);
        }
        if let Some(staged) = staged_backup {
            staged.commit(&backup)?;
        }
        if let Err(err) = body.commit(&dest) {
            if let Some(old) = prior {
                atomic(&backup, &old).context("便签未写入，上一版备份未能还原")?;
            }
            return Err(err);
        }
        note.raw = fresh.as_bytes().to_vec();
        note.body = fresh;
        Ok(false)
    }
}
#[cfg(test)]
mod tests {
    mod reliability;
    use super::*;
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn tmp() -> Result<Temp> {
        let dir =
            std::env::temp_dir().join(format!("perch-note-{:016x}", getrandom::u64().unwrap()));
        fs::create_dir(&dir)?;
        Ok(Temp(dir))
    }
    #[test]
    fn restore_separate_notes_and_placement() -> Result<()> {
        let tmp = tmp()?;
        let s = Store::at(&tmp.0);
        assert!(s.list()?.is_empty() && !s.path().exists());
        let mut a = s.create(false, "第一行 & 计划\n2026")?;
        let b = s.create(true, "# 清单\n- [ ] 完成")?;
        assert!(b.id.ends_with(".md") && a.id.ends_with(".txt"));
        let placement = State {
            pin: true,
            visible: true,
            rect: Some([-122, 234, 333, 222]),
            colour: 2,
            ..Default::default()
        };
        s.remember(&a.id, placement)?;
        assert!(!s.save(&mut a, "修改版本")?);
        let s = Store::at(&tmp.0);
        let restored = s.list()?;
        assert_eq!(restored.len(), 2);
        assert_eq!(
            restored.iter().find(|e| e.id == a.id).unwrap().state,
            placement
        );
        assert_eq!(s.load(&a.id)?.state, placement);
        assert_eq!(s.previous(&a.id)?, "第一行 & 计划\r\n2026");
        assert_eq!(s.load(&a.id)?.body, "修改版本");
        assert_eq!(s.title(&b.id)?, "# 清单");
        assert!(s.load("../bad.txt").is_err());
        Ok(())
    }
    #[test]
    fn external_changes_do_not_get_overwritten() -> Result<()> {
        let tmp = tmp()?;
        let s = Store::at(&tmp.0);
        let mut a = s.create(false, "原文")?;
        let old = a.id.clone();
        fs::write(s.path().join(&old), "外部修改")?;
        assert!(s.save(&mut a, "待保存的内容")?);
        assert_ne!(old, a.id);
        assert_eq!(s.load(&old)?.body, "外部修改");
        assert_eq!(s.load(&a.id)?.body, "待保存的内容");
        assert!(s.save(&mut a, &"X".repeat(LIMIT + 1)).is_err());
        assert_eq!(s.load(&a.id)?.body, "待保存的内容");
        Ok(())
    }
    #[test]
    fn interrupted_writes_and_bounded_backups() -> Result<()> {
        let tmp = tmp()?;
        let s = Store::at(&tmp.0);
        let mut a = s.create(false, "安全原文")?;
        fs::write(s.path().join(format!("{}.saving", a.id)), "incomplete")?;
        assert_eq!(s.load(&a.id)?.body, "安全原文");
        for i in 0..32 {
            assert!(!s.save(&mut a, &format!("步骤{i}"))?)
        }
        assert_eq!(s.previous(&a.id)?, "步骤30");
        assert_eq!(fs::read_dir(s.path().join(".state"))?.count(), 1);
        assert_eq!(fs::read_dir(s.path())?.count(), 2);
        Ok(())
    }
    #[test]
    fn existing_profile_and_index_moves_preserve_note_files() -> Result<()> {
        let old: crate::Settings = serde_json::from_str(r#"{"toolCapture":false,"startup":true}"#)?;
        assert!(old.tool_notes && old.startup && !old.tool_capture);
        let tmp = tmp()?;
        let catalog = tmp.0.join("Data");
        let backup = tmp.0.join("索引盘");
        fs::create_dir(&catalog)?;
        fs::create_dir(&backup)?;
        let db = crate::store::create_new(&catalog.join("catalog.sqlite3"))?;
        crate::store::init(&db)?;
        drop(db);
        let store = Store::at(&tmp.0);
        let mut first = store.create(false, "计划")?;
        let second = store.create(true, "# 备忘")?;
        let pinned = State {
            visible: true,
            pin: true,
            rect: Some([-700, 20, 360, 216]),
            ..Default::default()
        };
        store.remember(&first.id, pinned)?;
        store.remember(
            &second.id,
            State {
                archived: true,
                ..Default::default()
            },
        )?;
        store.save(&mut first, "完成🚀")?;
        drop(store);
        for dest in [Some(backup.as_path()), None] {
            crate::data_dir::relocation::relocate(&tmp.0, dest, |_, _, _| true)?;
            let db = Store::at(&tmp.0);
            let resumed = db.load(&first.id)?;
            assert_eq!(resumed.body, "完成🚀");
            assert_eq!(resumed.state, pinned);
            assert_eq!(db.previous(&first.id)?, "计划");
            assert!(db.load(&second.id)?.state.archived);
        }
        Ok(())
    }
    #[test]
    fn damaged_placement_and_failed_commit_preserve_text() -> Result<()> {
        let tmp = tmp()?;
        let store = Store::at(&tmp.0);
        let mut original = store.create(false, "可靠版本")?;
        let path = store.meta(&original.id, "json");
        fs::write(path, "{")?;
        let loaded = store.load(&original.id)?;
        assert_eq!(loaded.body, "可靠版本");
        assert_eq!(loaded.state, State::default());
        let temp = store.path().join(format!("{}.saving", original.id));
        fs::create_dir(&temp)?;
        assert!(store.save(&mut original, "尚未写入").is_err());
        assert_eq!(store.load(&original.id)?.body, "可靠版本");
        fs::remove_dir(temp)?;
        store.save(&mut original, "重试成功")?;
        assert_eq!(store.load(&original.id)?.body, "重试成功");
        assert_eq!(store.previous(&original.id)?, "可靠版本");
        Ok(())
    }
    #[cfg(unix)]
    #[test]
    fn reject_linked_notes() -> Result<()> {
        use std::os::unix::fs::symlink;
        let tmp = tmp()?;
        let s = Store::at(&tmp.0);
        let note = s.create(false, "原文")?;
        let path = s.path().join(&note.id);
        fs::remove_file(&path)?;
        symlink(tmp.0.join("missing"), &path)?;
        assert!(s.load(&note.id).is_err() && s.list()?.is_empty());
        Ok(())
    }
}
