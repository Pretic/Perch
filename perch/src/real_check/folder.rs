//! The native picker is the sole source of scope. Walk the actual directory,
//! without adding a root or depending on the catalog to discover files.
use super::*;
pub(super) const RAW_LIMIT: i64 = 32 * 1024 * 1024;

fn eligible(name: &std::ffi::OsStr) -> bool {
    let Some(s) = name.to_str() else { return false };
    !s.starts_with('.') && !s.starts_with("~$") && !s.ends_with([' ', '.']) && !s.contains(':')
}

// Read only a small number of entries with ancestor handles pinned. Directory
// iterators are kept only for the current DFS branch. Neither the OS pin handles
// nor DirEntry objects survive a pause or a potentially slow search.
const SLICE: usize = 64;
struct Frame {
    dir: PathBuf,
    list: Option<fs::ReadDir>,
}
enum Next {
    Child(PathBuf),
    Continue,
    Done,
}

impl Frame {
    fn slice(
        &mut self,
        root: &Path,
        rules: &scanner::Rules,
        session: &Session,
        files: &mut Vec<PathBuf>,
    ) -> Result<Next> {
        // An intervening pause, file visit or descent may have outlived this
        // directory. Re-check the whole chain before resuming its iterator.
        let _pin = local_models::pin(&self.dir)?;
        let meta = fs::symlink_metadata(&self.dir)?;
        ensure!(meta.is_dir() && !scanner::hidden(&meta), UNAVAILABLE);
        if self.list.is_none() {
            self.list = Some(fs::read_dir(&self.dir)?);
            session.folders.fetch_add(1, SeqCst);
        }
        let list = self.list.as_mut().context(UNAVAILABLE)?;
        for _ in 0..SLICE {
            let Some(item) = list.next() else {
                return Ok(Next::Done);
            };
            let entry = item?;
            let name = entry.file_name();
            if !eligible(&name) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_symlink() || !(kind.is_dir() || kind.is_file() && direct::supported(&path)) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if scanner::hidden(&meta) {
                continue;
            }
            if kind.is_dir() && meta.is_dir() {
                if !name.eq_ignore_ascii_case("QA-Reports")
                    && !rules.ignore_dir(&name.to_string_lossy())
                    && !rules.blocked_path(&path)
                {
                    return Ok(Next::Child(path));
                }
            } else if kind.is_file()
                && meta.is_file()
                && meta.len() != 0
                && rules.accept(root, &path)
            {
                files.push(path);
            }
        }
        Ok(Next::Continue)
    }
}

// Stream every eligible file in a single pass. The caller must re-pin each
// candidate immediately before reading it, even if the current batch is small.
pub(super) fn walk(
    root: &Path,
    rules: &scanner::Rules,
    session: &Session,
    tick: &mut dyn FnMut() -> Result<()>,
    visit: &mut dyn FnMut(PathBuf) -> Result<()>,
) -> Result<()> {
    ensure!(
        root.is_absolute()
            && root.file_name().is_some()
            && rules.accept(root, root)
            && !rules.ignore_dir(&root.file_name().unwrap_or_default().to_string_lossy()),
        "此目录不可用于本机测试。请选择普通资料文件夹。"
    );
    let mut stack = vec![Frame {
        dir: root.to_owned(),
        list: None,
    }];
    let mut files = Vec::with_capacity(SLICE);
    while let Some(frame) = stack.last_mut() {
        tick()?;
        let next = frame.slice(root, rules, session, &mut files);
        for file in files.drain(..) {
            session.found.fetch_add(1, SeqCst);
            visit(file)?;
        }
        match next {
            Ok(Next::Child(dir)) => stack.push(Frame { dir, list: None }),
            Ok(Next::Continue) => (),
            Ok(Next::Done) => {
                stack.pop();
            }
            Err(_) => {
                // A disappearing or inaccessible branch must not terminate
                // the scan of its siblings. Never propagate its path.
                session.denied.fetch_add(1, SeqCst);
                stack.pop();
            }
        }
    }
    Ok(())
}

// Reference sampler for the reservoir tests.
#[cfg(test)]
pub(super) fn sample(
    root: &Path,
    rules: &scanner::Rules,
    session: &Session,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<PathBuf>> {
    use std::collections::{BinaryHeap, VecDeque};
    use std::hash::{DefaultHasher, Hash, Hasher};
    const ENTRY_LIMIT: usize = 150_000;
    const MAX_QUEUE: usize = 8_192;
    const MAX_QUEUE_BYTES: usize = 8 * 1024 * 1024;
    const DISCOVERY: Duration = Duration::from_secs(20);
    let start = Instant::now();
    let mut queue = VecDeque::from([root.to_owned()]);
    let mut queued_bytes = root.as_os_str().len();
    let mut heap = BinaryHeap::<(u64, PathBuf)>::new();
    let mut visited = 0;
    let mut count = 0;
    'dirs: while let Some(dir) = queue.pop_front() {
        ensure!(!stop(), STOPPED);
        queued_bytes -= dir.as_os_str().len();
        // Keep every ancestor pinned for the entire directory enumeration.
        let Ok(_pin) = local_models::pin(&dir) else {
            session.denied.fetch_add(1, SeqCst);
            continue;
        };
        let Ok(list) = fs::read_dir(&dir) else {
            session.denied.fetch_add(1, SeqCst);
            continue;
        };
        session.folders.fetch_add(1, SeqCst);
        for entry in list {
            ensure!(!stop(), STOPPED);
            if visited >= ENTRY_LIMIT || start.elapsed() >= DISCOVERY {
                session.limited.store(true, SeqCst);
                break 'dirs;
            }
            visited += 1;
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            if !eligible(&name) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_symlink()
                || (!kind.is_dir() && !(kind.is_file() && direct::supported(&path)))
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if scanner::hidden(&meta) {
                continue;
            }
            if kind.is_dir() {
                if rules.ignore_dir(&name.to_string_lossy()) || rules.blocked_path(&path) {
                    continue;
                }
                let size = path.as_os_str().len();
                if queue.len() >= MAX_QUEUE || queued_bytes + size > MAX_QUEUE_BYTES {
                    session.limited.store(true, SeqCst);
                    continue;
                }
                queued_bytes += size;
                queue.push_back(path);
            } else if meta.is_file() && meta.len() > 0 && rules.accept(root, &path) {
                count += 1;
                session.found.store(count, SeqCst);
                // Bottom-k sampling over relative paths. The same tree on two
                // PCs yields the same candidates irrespective of enumeration
                // order. Neither paths nor these priorities leave this call.
                let mut h = DefaultHasher::new();
                path.strip_prefix(root)?.hash(&mut h);
                heap.push((h.finish(), path));
                if heap.len() > CANDIDATES {
                    heap.pop();
                }
            }
        }
    }
    Ok(heap.into_sorted_vec().into_iter().map(|(_, p)| p).collect())
}

pub(super) fn none(session: &Session) -> String {
    let count = session.found.load(SeqCst);
    let dirs = session.folders.load(SeqCst);
    if dirs == 0 {
        return "没有读取文件夹的权限。请选择可在本机打开的资料文件夹。".into();
    }
    let partial = if session.limited.load(SeqCst) {
        "本轮未遍历完所有目录。"
    } else if session.denied.load(SeqCst) > 0 {
        "部分子目录无法读取。"
    } else {
        ""
    };
    if count == 0 {
        return format!("已检查 {dirs} 个文件夹，没有找到可用文档。{partial}请检查是否有本地 Word、Excel、PDF 或文本文件。");
    }
    format!("找到 {count} 份候选文档，没有可回查的文字。{partial}仅图片、加密、过大或文字过短的文档会跳过。")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tree(PathBuf);
    impl Tree {
        fn new() -> Result<Self> {
            let dir =
                std::env::temp_dir().join(format!("perch-walk-{:016x}", getrandom::u64().unwrap()));
            fs::create_dir(&dir)?;
            Ok(Self(dir))
        }

        fn rules(&self) -> scanner::Rules {
            let settings = Settings {
                skip_system: false,
                excluded: "自定义排除".into(),
                ..Default::default()
            };
            scanner::Rules::build(settings, &self.0.join("index/db"), false)
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn visits_every_candidate_once_and_yields_between_slices() -> Result<()> {
        let tree = Tree::new()?;
        let root = tree.0.join("资料");
        let nested = root.join("子目录").join("档案");
        fs::create_dir_all(&nested)?;
        for i in 0..1025 {
            fs::write(nested.join(format!("{i}.txt")), b"sample")?;
        }
        for name in ["自定义排除", "indexEdDb", ".hidden"] {
            fs::create_dir(root.join(name))?;
            fs::write(root.join(name).join("跳过.txt"), b"excluded")?;
        }
        for name in ["~$owner.txt", "其他.png", "视频.mp4"] {
            fs::write(root.join(name), b"ignored")?;
        }
        fs::write(root.join("空白.txt"), b"")?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&tree.0, nested.join("上级"))?;
            fs::write(tree.0.join("外部.txt"), b"not in scope")?;
            std::os::unix::fs::symlink(tree.0.join("外部.txt"), root.join("链接.txt"))?;
        }

        let session = Session::default();
        let mut count = 0;
        let mut seen = vec![false; 1025];
        let mut prev = 0;
        walk(
            &root,
            &tree.rules(),
            &session,
            &mut || {
                let now = session.found.load(SeqCst);
                assert!(now - prev <= SLICE);
                prev = now;
                Ok(())
            },
            &mut |file| {
                assert_eq!(file.parent(), Some(nested.as_path()));
                let i: usize = file.file_stem().unwrap().to_str().unwrap().parse()?;
                assert!(!seen[i]);
                seen[i] = true;
                count += 1;
                assert_eq!(session.found.load(SeqCst), count);
                Ok(())
            },
        )?;
        assert_eq!(count, 1025);
        assert_eq!(session.folders.load(SeqCst), 3);
        assert_eq!(session.denied.load(SeqCst), 0);
        assert!(!session.limited.load(SeqCst));

        let stop = Session::default();
        let err = walk(
            &root,
            &tree.rules(),
            &stop,
            &mut || {
                ensure!(stop.found.load(SeqCst) == 0, STOPPED);
                Ok(())
            },
            &mut |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(err.to_string(), STOPPED);
        assert!((1..=SLICE).contains(&stop.found.load(SeqCst)));

        let failed = Session::default();
        let err = walk(&root, &tree.rules(), &failed, &mut || Ok(()), &mut |_| {
            ensure!(failed.found.load(SeqCst) != 7, STOPPED);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err.to_string(), STOPPED);
        assert_eq!(failed.found.load(SeqCst), 7);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rechecks_directory_after_a_pause_and_continues_with_siblings() -> Result<()> {
        let tree = Tree::new()?;
        let root = tree.0.join("资料");
        let dir = root.join("移走");
        let spare = tree.0.join("其他");
        fs::create_dir_all(&dir)?;
        fs::create_dir(&spare)?;
        fs::write(spare.join("外部.txt"), b"external")?;
        fs::create_dir(root.join("不变"))?;
        fs::write(root.join("不变/有效.txt"), b"still valid")?;
        for i in 0..2 * SLICE {
            fs::write(dir.join(format!("{i}.txt")), b"sample")?;
        }
        let session = Session::default();
        let changed = std::cell::Cell::new(0);
        let mut sibling = 0;
        walk(
            &root,
            &tree.rules(),
            &session,
            &mut || {
                if changed.get() == SLICE && !dir.is_symlink() {
                    fs::rename(&dir, tree.0.join("原目录"))?;
                    std::os::unix::fs::symlink(&spare, &dir)?;
                }
                Ok(())
            },
            &mut |p| {
                assert_ne!(p.file_name().unwrap(), "外部.txt");
                if p.starts_with(&dir) {
                    changed.set(changed.get() + 1);
                } else {
                    sibling += 1;
                }
                Ok(())
            },
        )?;
        assert_eq!(session.denied.load(SeqCst), 1);
        assert_eq!(changed.get(), SLICE);
        assert_eq!(sibling, 1);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "bulk filesystem test, creates 155667 temporary files in 8193 subdirectories"]
    fn beyond_old_directory_entry_and_sampling_limits() -> Result<()> {
        let tree = Tree::new()?;
        let root = tree.0.join("资料");
        fs::create_dir(&root)?;
        // Use links to small synthetic file bodies inside the authorized tree
        // for this traversal-only benchmark. No document parsing or index I/O.
        const DIRS: usize = 8192;
        const EACH: usize = 19;
        for i in 0..=DIRS {
            let child = root.join(format!("项目{i}"));
            fs::create_dir(&child)?;
            let seed = child.join("0.txt");
            fs::write(&seed, b"sample")?;
            for j in 1..EACH {
                fs::hard_link(&seed, child.join(format!("{j}.txt")))?;
            }
        }
        let session = Session::default();
        let mut count = 0;
        walk(&root, &tree.rules(), &session, &mut || Ok(()), &mut |_| {
            count += 1;
            if count == 1 {
                assert_eq!(session.folders.load(SeqCst), 2);
            }
            Ok(())
        })?;
        assert_eq!(count, (DIRS + 1) * EACH);
        assert_eq!(session.folders.load(SeqCst), DIRS + 2);
        assert_eq!(session.found.load(SeqCst), count);
        assert_eq!(session.denied.load(SeqCst), 0);
        assert!(!session.limited.load(SeqCst));
        Ok(())
    }
}
