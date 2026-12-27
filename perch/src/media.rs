//! One revocable local file per preview window. No directory mapping, external
//! player, loopback server, transcoder or file-sized transfer to JavaScript.
use crate::{local_models, scanner, store, App};
use anyhow::{ensure, Context, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        Arc, Mutex,
    },
};

#[cfg(windows)]
mod view;
#[cfg(windows)]
pub(crate) use view::attach;

const HOST: &str = "https://perch-media.invalid/";
pub(crate) fn mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" | "opus" => "audio/ogg",
        "aac" => "audio/aac",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        _ => return None,
    })
}

// A range is relative to the original file. Store a half-open window so zero
// bytes, suffix ranges, end clamping and seeks beyond 4 GiB are unambiguous.
fn byte_range(header: &str, size: u64) -> Option<Range<u64>> {
    if size == 0 {
        return None;
    }
    if header.is_empty() {
        return Some(0..size);
    }
    let (unit, range) = header.trim().split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (from, to) = range.trim().split_once('-')?;
    let number = |s: &str| {
        if s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<u64>().ok()
        } else {
            None
        }
    };
    let start = if from.is_empty() {
        size.saturating_sub(number(to)?)
    } else {
        number(from)?
    };
    let end = if to.is_empty() || from.is_empty() {
        size
    } else {
        number(to)?.saturating_add(1).min(size)
    };
    (start < end).then_some(start..end)
}

struct Source {
    url: String,
    mime: &'static str,
    size: u64,
    file: Mutex<File>,
    scope: Arc<AtomicUsize>,
    epoch: usize,
}
impl Source {
    fn open(db: &Connection, v: &Value, scope: &Arc<AtomicUsize>) -> Result<Self> {
        let epoch = scope.load(SeqCst);
        let id = v["doc"]
            .as_i64()
            .filter(|&n| n > 0)
            .context("请选择已收录的媒体文件")?;
        ensure!(v["entry"] == true, "请在速搜中选择本地媒体文件");
        let (path, mt, size): (String, i64, i64) = db
            .query_row(
                "SELECT path,mt,sz FROM entries WHERE id=? AND kind!='folder'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .context("文件已移除，请重新搜索")?;
        ensure!(
            v["expectedPath"].as_str() == Some(&path),
            "文件位置已变，请重新搜索"
        );
        let path = Path::new(&path);
        let mime = mime(&store::ext(path)).context("此类型暂不支持预览")?;
        ensure!(size > 0, "文件为空，无法播放");
        store::require_local_entry(db, id)?;
        // Reuse the model loader's fixed-drive and no-reparse checks. Keep
        // ancestor handles pinned until the actual read handle is acquired.
        let _locks = local_models::pin(path)
            .context("请先将媒体保存到本机普通文件夹，避开网络盘、占位文件和链接")?;
        ensure!(
            scanner::local_stat(path)? == (mt, size),
            "文件已变化，请刷新索引"
        );
        let mut opts = File::options();
        opts.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_OPEN_REPARSE_POINT
            opts.custom_flags(0x0030_0000);
        }
        let file = opts.open(path).context("无法读取此媒体文件")?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() == size as u64 && scanner::local_stat(path)? == (mt, size),
            "文件已变化，请刷新索引"
        );
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| anyhow::anyhow!("无法创建播放会话"))?;
        let url = format!("{HOST}{:032x}", u128::from_ne_bytes(random));
        Ok(Self {
            url,
            mime,
            size: size as u64,
            file: Mutex::new(file),
            scope: scope.clone(),
            epoch,
        })
    }

    fn in_scope(&self) -> bool {
        self.scope.load(SeqCst) == self.epoch
    }

    fn read_at(&self, offset: u64, dst: &mut [u8]) -> std::io::Result<()> {
        let mut file = self
            .file
            .lock()
            .map_err(|_| std::io::Error::other("播放已中止"))?;
        if !self.in_scope() {
            return Err(std::io::Error::other("收录范围已变，请重新播放"));
        }
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(dst)
    }
}

#[derive(Default)]
pub(crate) struct Session {
    ready: AtomicBool,
    current: Mutex<(u64, Option<Arc<Source>>)>,
}
impl Session {
    pub(crate) fn reset(&self) -> u64 {
        let mut slot = self.current.lock().unwrap_or_else(|e| e.into_inner());
        slot.0 = slot.0.wrapping_add(1);
        slot.1 = None;
        slot.0
    }
    pub(crate) fn prepare(&self, app: &App, v: &Value, ticket: u64) -> Result<Value> {
        ensure!(
            self.ready.load(SeqCst),
            "本机 WebView2 无法预览，请打开原文件"
        );
        let epoch = app.scope_epoch.load(SeqCst);
        let source = Source::open(&store::connect(&app.path)?, v, &app.scope_epoch)?;
        let result = json!({"url":source.url, "mime":source.mime});
        let mut slot = self.current.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            slot.0 == ticket && app.scope_epoch.load(SeqCst) == epoch,
            "已取消播放"
        );
        slot.1 = Some(Arc::new(source));
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_ranges() {
        let size = 9_000_000_000;
        for (h, expected) in [
            ("", Some(0..size)),
            ("bytes=0-0", Some(0..1)),
            ("bytes=-128", Some(size - 128..size)),
            ("bytes=8500000000-", Some(8_500_000_000..size)),
            ("bytes=7000000000-9999999999", Some(7_000_000_000..size)),
            ("bytes=0-18446744073709551615", Some(0..size)),
            ("bytes=1-0", None),
            ("bytes=-0", None),
            ("bytes=-", None),
            ("bytes=0-1,3-8", None),
            ("bytes=9000000000-", None),
            ("other=5-", None),
        ] {
            assert_eq!(byte_range(h, size), expected, "{h}");
        }
        assert_eq!(byte_range("", 0), None);
    }

    #[test]
    fn local_file_only_and_revocation() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY,path TEXT,mt INTEGER,sz INTEGER,kind TEXT);
                          CREATE TABLE cloud_names(e INTEGER PRIMARY KEY)")?;
        let path = std::env::temp_dir()
            .canonicalize()?
            .join(format!("perch-{:x}.MP4", getrandom::u64().unwrap()));
        #[cfg(windows)]
        let path = std::env::temp_dir().join(path.file_name().unwrap());
        std::fs::write(&path, b"abcdefg")?;
        let (mt, sz) = scanner::local_stat(&path)?;
        db.execute(
            "INSERT INTO entries VALUES (1,?,?,?,'other')",
            rusqlite::params![path.to_str(), mt, sz],
        )?;
        let request = json!({"entry":true,"doc":1,"expectedPath":path});
        let scope = Arc::new(AtomicUsize::new(0));
        let file = Arc::new(Source::open(&db, &request, &scope)?);
        assert!(!file.url.contains("MP4") && file.url.starts_with(HOST));
        assert_eq!(file.mime, "video/mp4");
        let mut bytes = [0; 3];
        file.read_at(3, &mut bytes)?;
        assert_eq!(&bytes, b"def");
        file.read_at(0, &mut bytes)?;
        assert_eq!(&bytes, b"abc");
        scope.fetch_add(1, SeqCst);
        assert!(file.read_at(0, &mut bytes).is_err());
        let weak = Arc::downgrade(&file);
        let slot = Session::default();
        slot.current.lock().unwrap().1 = Some(file);
        slot.reset();
        assert!(weak.upgrade().is_none());
        assert!(Source::open(
            &db,
            &json!({"doc":1,"entry":true,"expectedPath":"another.mp4"}),
            &scope
        )
        .is_err());
        db.execute("INSERT INTO cloud_names VALUES (1)", [])?;
        assert!(Source::open(&db, &request, &scope).is_err());
        db.execute("DELETE FROM cloud_names", [])?;
        std::fs::write(&path, b"changed size")?;
        assert!(Source::open(&db, &request, &scope).is_err());
        std::fs::remove_file(path)?;
        for ext in ["exe", "m3u", "m3u8", "asx", "lnk", "url", "html", "avi"] {
            assert!(mime(ext).is_none());
        }
        Ok(())
    }
}
