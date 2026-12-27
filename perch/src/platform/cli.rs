use super::*;
#[cfg(feature = "qa-stdio")]
fn adapter(dir: PathBuf) -> Result<()> {
    use std::io::BufRead;
    let session = Session::open(&dir)?;
    let a = &session.0;
    for line in std::io::stdin().lock().lines() {
        let v: Value = serde_json::from_str(&line?)?;
        let id = v["id"].clone();
        let r = match a.request(v) {
            Ok(x) => json!({"id":id,"result":x}),
            Err(e) => json!({"id":id,"error":format!("{e:#}")}),
        };
        println!("{r}");
    }
    Ok(())
}

const HELP: &str = concat!("Perch · 本地检索核心 · ", env!("CARGO_PKG_AUTHORS"), "
  Perch capabilities
  Perch [--data DIR] index [--full-text] FOLDER
  Perch [--data DIR] search [--full-text] QUERY
  Perch [--data DIR] status
首次收录默认只建文件名索引。--full-text 同时索引支持的正文，查询只读本地索引。
index 会刷新本资料库已添加的目录。将 --data 指向独立的资料库目录。");

fn reader(dir: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        dir.join("catalog.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
            | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .context("无法读取索引，请先执行 index")?;
    db.busy_timeout(Duration::from_secs(3))?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA cache_size=-2048;")?;
    let id: i64 = db.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        id == store::APPLICATION_ID && matches!(version, store::SCHEMA_VERSION | store::COMPACT_VERSION | store::SPAN_VERSION),
        "请选择当前版本的 Perch 资料库"
    );
    Ok(db)
}

fn info(dir: &Path) -> Result<Value> {
    let db = reader(dir)?;
    let (roots,files,indexed,failed) = db.query_row(
        "SELECT (SELECT count(*) FROM roots),(SELECT count(*) FROM entries),
        (SELECT count(*) FROM docs WHERE coalesce(err,'')=''),(SELECT count(*) FROM docs WHERE coalesce(err,'')<>'')",
        [], |r| Ok((r.get::<_,i64>(0)?, r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?)))?;
    Ok(json!({"roots":roots,"files":files,"indexed":indexed,"skippedOrFailed":failed}))
}

fn index(dir: &Path, root: &Path, full: bool) -> Result<Value> {
    let root = root.canonicalize().context("找不到资料目录")?;
    ensure!(root.is_dir(), "请选择目录");
    let path = root.to_str().context("当前资料库需要 UTF-8 路径")?;
    bootstrap::check_root(&root, true)?;
    std::fs::create_dir_all(dir)?;
    let data = dir.canonicalize()?;
    ensure!(
        !root.starts_with(&data) && !data.starts_with(&root),
        "请将索引与被收录目录分开，使用 --data 指定其他位置"
    );
    for tail in [
        "catalog.sqlite3",
        "catalog.sqlite3-wal",
        "catalog.sqlite3-shm",
    ] {
        if let Ok(m) = data.join(tail).symlink_metadata() {
            ensure!(m.is_file() && !m.is_symlink(), "资料库文件不能是链接或目录");
        }
    }
    let (a, rx) = App::open_at(data, false)?;
    let result = (|| -> Result<()> {
        ensure!(!a.paused(), "索引已暂停");
        let mut db = store::connect(&a.path)?;
        let present: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM roots WHERE path=?)",
            [path],
            |r| r.get(0),
        )?;
        if !present {
            a.add_root(&mut db, path)?;
        }
        if full
            && !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM active WHERE root=?)",
                [path],
                |r| r.get::<_, bool>(0),
            )?
        {
            store::policy(&mut db, path, 0, true)?;
        }
        drop(db);
        scanner::run::<true>(&a, &rx)?;
        // A one-shot command has no later idle cycle. Finish a bounded amount
        // of block maintenance, even if another process keeps changing rows.
        let mut db = store::connect(&a.path)?;
        if names::compact_names(&db)? {
            let budget: i64 = db.query_row("SELECT count(*) FROM entries", [], |r| r.get(0))?;
            for _ in 0..=(budget / 512 + 2) {
                if !names::maintain(&mut db)? {
                    break;
                }
            }
        }
        Ok(())
    })();
    a.shutdown();
    result?;
    let mut summary = info(dir)?;
    summary["unrepresentablePaths"] = json!(a.status.lock().unwrap().non_utf8);
    Ok(summary)
}

pub(super) fn run() -> Result<()> {
    check::maybe();
    let mut args = std::env::args_os().skip(1).peekable();
    #[cfg(feature = "qa-stdio")]
    if args.len() == 1 && args.peek().is_some_and(|a| Path::new(a).is_absolute()) {
        return adapter(PathBuf::from(args.next().unwrap()));
    }
    let dir = if args.peek().is_some_and(|a| a == "--data") {
        args.next();
        let path = PathBuf::from(args.next().context("缺少 --data 目录")?);
        ensure!(!path.as_os_str().is_empty(), "资料库目录不能为空");
        Some(path)
    } else {
        None
    };
    let Some(op) = args.next() else {
        println!("{HELP}");
        return Ok(());
    };
    let op = op.to_str().context("无效命令")?;
    let full = matches!(op, "index" | "search") && args.peek().is_some_and(|a| a == "--full-text");
    if full {
        args.next();
    }
    let value = if matches!(op, "index" | "search") {
        args.next().context("请输入目录或检索词")?
    } else {
        Default::default()
    };
    ensure!(
        args.next().is_none(),
        "多余参数，含空格的路径或关键词需加引号"
    );
    let dir = || -> Result<PathBuf> {
        match dir {
            Some(p) => Ok(p),
            None => Ok(perch_platform::profile_root()?.join("Data")),
        }
    };
    let output = match op {
        "--help" | "-h" => {
            println!("{HELP}");
            return Ok(());
        }
        "--version" | "-V" => {
            println!("Perch {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        "capabilities" => json!({"host":perch_platform::HOST,"arch":std::env::consts::ARCH,
            "version":env!("CARGO_PKG_VERSION"),"author":env!("CARGO_PKG_AUTHORS"),"desktop":false,"names":true,"fullText":true,
            "capture":false,"ntfs":false,"systemOcr":false,"globalShortcuts":false}),
        "status" => info(&dir()?)?,
        "index" => index(&dir()?, Path::new(&value), full)?,
        "search" => {
            let q = value.to_str().context("请输入 UTF-8 检索词")?.trim();
            ensure!(
                !q.is_empty() && q.chars().count() <= 512,
                "请输入 1 到 512 个字符"
            );
            let mut db = reader(&dir()?)?;
            if full {
                search::indexed_text(&mut db, q)?
            } else {
                names::Reader::new(db).find(q, "", "", 80, 0)?
            }
        }
        _ => bail!("未知命令，请运行 Perch --help"),
    };
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    if let Err(e) = writeln!(out, "{output}") {
        if e.kind() != std::io::ErrorKind::BrokenPipe {
            return Err(e.into());
        }
    }
    Ok(())
}
