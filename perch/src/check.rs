//! A no-UI, no-profile self test used by Check-Perch. No launcher, shell,
//! watchers, registry, model or user document paths are acquired here.
use super::*;
fn run(checks: &mut Vec<Value>) -> Result<()> {
    let db = Connection::open_in_memory()?;
    store::init(&db)?;
    db.execute("INSERT INTO roots(path) VALUES('sample')", [])?;
    store::put(
        &mut store::Prepared::default(),
        &db,
        "sample",
        "sample/report.txt",
        1,
        64,
        "",
        |sink| sink("第 1 行".into(), "本轮测试使用临时索引".into()),
    )?;
    let health: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    ensure!(health == "ok", "index");
    checks.push(json!({"id":"catalog","ok":true}));
    let body = db.query_row(
        "SELECT c.body FROM ft JOIN readable c ON c.id=ft.rowid WHERE ft MATCH '临时' LIMIT 1",
        [],
        |r| store::decode(r.get_ref(0)?),
    )?;
    ensure!(body.contains("临时索引"), "search");
    checks.push(json!({"id":"search","ok":true}));
    ensure!(
        math::item("12*3", &Settings::default()).is_some_and(|v| v["name"] == "36"),
        "calc"
    );
    checks.push(json!({"id":"calc","ok":true}));
    Ok(())
}
fn report(p: &Path) -> Result<bool> {
    ensure!(
        p.is_absolute() && p.file_name() == Some(std::ffi::OsStr::new("result.json")),
        "test output"
    );
    let parent = p.parent().context("temp")?.canonicalize()?;
    ensure!(
        parent.starts_with(std::env::temp_dir().canonicalize()?),
        "temp"
    );
    let mut checks = vec![];
    let ok = run(&mut checks).is_ok();
    let data = json!({"protocol":1,"ok":ok,"checks":checks});
    let mut f = fs::File::create_new(parent.join("result.json"))?;
    serde_json::to_writer(&mut f, &data)?;
    Ok(ok)
}
pub(super) fn maybe() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--self-test")) {
        return;
    }
    let ok = args
        .next()
        .is_some_and(|p| args.next().is_none() && matches!(report(Path::new(&p)), Ok(true)));
    std::process::exit(if ok { 0 } else { 2 })
}
#[test]
fn smoke() -> Result<()> {
    let mut v = vec![];
    run(&mut v)?;
    assert_eq!(v.len(), 3);
    Ok(())
}
