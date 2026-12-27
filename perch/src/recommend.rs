//! Only successful Perch actions train recommendations. File history stays
//! on entries (and inherits root deletion). The small launcher table stores
//! opaque IDs only. It is never a source of shell targets or executable paths.
//! The Windows Recent overlay is temporary and never trains the ranking.
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

mod affinity;
pub(crate) mod comparison;
mod recent;

pub(crate) fn private_usage(v: &Value) -> bool {
    ["private", "_private", "privateMode", "incognito", "privateUsage"]
        .iter()
        .any(|key| v[*key] == true)
}

const HISTORY: usize = 256;
pub(crate) struct Recommendations {
    mode: names::Ranking,
    show_recent: bool,
    windows_recent: Option<recent::Feed>,
    history_epoch: u64,
    learn_choices: bool,
    measure_choices: bool,
    catalog: Option<Arc<launcher::Launcher>>,
}
impl Recommendations {
    pub(crate) fn new(s: &Settings) -> Self {
        Self {
            mode: names::Ranking::parse(&s.ranking).unwrap_or_default(),
            show_recent: s.show_recent,
            windows_recent: (cfg!(windows) && s.show_recent && s.windows_recent)
                .then(recent::Feed::default),
            history_epoch: 0,
            learn_choices: s.learn_choices,
            measure_choices: s.measure_choices,
            catalog: s.launcher.then(|| Arc::new(launcher::Launcher::new())),
        }
    }
    pub(crate) fn apply(&mut self, s: &Settings) {
        self.mode = names::Ranking::parse(&s.ranking).unwrap_or_default();
        self.show_recent = s.show_recent;
        if self.learn_choices != s.learn_choices || self.measure_choices != s.measure_choices {
            self.measure_choices = s.measure_choices;
            self.learn_choices = s.learn_choices;
            self.history_epoch = self.history_epoch.wrapping_add(1);
        }
        if cfg!(windows) && s.show_recent && s.windows_recent {
            self.windows_recent.get_or_insert_with(recent::Feed::default);
        } else if let Some(feed) = self.windows_recent.take() {
            feed.close();
        }
        if !s.launcher {
            self.catalog = None;
        } else if self.catalog.is_none() {
            self.catalog = Some(Arc::new(launcher::Launcher::new()));
        }
    }
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as i64
}
fn days(v: &Value) -> u64 {
    v["days"]
        .as_u64()
        .or_else(|| v["days"].as_str()?.parse().ok())
        .unwrap_or(0)
}
fn launch_candidates(
    db: &Connection,
    catalog: &launcher::Launcher,
    q: &str,
    kind: &str,
    recent_only: bool,
    pending: &mut bool,
) -> Result<Vec<names::LaunchHit>> {
    let loading = catalog.loading();
    // On quick-window home, resolve only tokens that have actually been
    // used. Avoid enumerating the entire launcher catalog on every invocation.
    let mut list = if recent_only {
        vec![]
    } else {
        catalog.search(q, kind)
    };
    if !recent_only {
        *pending |= loading || catalog.loading();
    }
    if list.is_empty() && !q.is_empty() {
        return Ok(vec![]);
    }
    // One bounded read instead of one history lookup per candidate.
    let mut users = HashMap::new();
    let mut st = db.prepare_cached(
        "SELECT id,last_open,opens FROM launch_usage ORDER BY last_open DESC LIMIT ?",
    )?;
    let mut rows = st.query([HISTORY])?;
    while let Some(r) = rows.next()? {
        users.insert(
            r.get::<_, String>(0)?,
            (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?),
        );
    }
    if q.is_empty() {
        // Empty input is intentionally a shortlist. Restore additional used
        // apps only when they still exist in the current OS catalog.
        let known: HashSet<String> = list
            .iter()
            .filter_map(|(_, v)| v["launchId"].as_str().map(str::to_owned))
            .collect();
        for key in users.keys() {
            if known.contains(key) {
                continue;
            }
            if let Some(item) = catalog.lookup(key) {
                if kind.is_empty() || item["kind"] == kind {
                    list.push((0, item));
                }
            } else if recent_only {
                // No reason to hold a usable home page while unrelated apps
                // are being discovered, especially with an empty history.
                *pending |= loading || catalog.loading();
            }
        }
    }
    // Deterministic tie-breaks keep page boundaries stable across re-searches.
    list.sort_by(|a, b| {
        b.1["defaultRank"]
            .as_i64()
            .cmp(&a.1["defaultRank"].as_i64())
            .then_with(|| a.1["name"].as_str().cmp(&b.1["name"].as_str()))
            .then_with(|| a.1["launchId"].as_str().cmp(&b.1["launchId"].as_str()))
    });
    Ok(list
        .into_iter()
        .map(|(score, item)| {
            let (last, opens) = users
                .get(item["launchId"].as_str().unwrap_or(""))
                .copied()
                .unwrap_or_default();
            (score, item, last, opens)
        })
        .collect())
}

impl App {
    /// A complete arithmetic expression is a direct action. Resolve it before
    /// acquiring a catalog reader so a cold index, a busy scan or a different
    /// ranking preference cannot outrank or delay the answer.
    pub(crate) fn calculator(&self, v: &Value, filters: names::Filters<'_>) -> Option<Value> {
        if !filters.empty() || days(v) > 0 {
            return None;
        }
        let q = v["q"].as_str()?.trim();
        if q.is_empty()
            || q.len() > 180
            || !q
                .chars()
                .any(|c| c.is_ascii_digit() || matches!(c, '０'..='９'))
        {
            return None;
        }
        let mut answer = math::item(q, &self.settings.lock().unwrap())?;
        if answer["category"] != "计算器" {
            return None;
        }
        answer["opens"] = json!(0);
        answer["lastOpen"] = json!(0);
        let state = self.recommendations.lock().unwrap();
        let (_, offset) = ondemand::page(v);
        let items = if offset == 0 { vec![answer] } else { vec![] };
        Some(
            json!({"items":items,"total":1,"ranking":state.mode.key(),"launcher":state.catalog.is_some(),"pendingApps":false,"note":""}),
        )
    }
    pub(crate) fn palette(
        &self,
        reader: &mut names::Reader,
        v: &Value,
        filters: names::Filters<'_>,
    ) -> Result<Value> {
        let (mode, catalog, show_recent, windows_recent, learn_choices, compare) = {
            let state = self.recommendations.lock().unwrap();
            (
                state.mode,
                state.catalog.clone(),
                state.show_recent,
                state.windows_recent.clone(),
                state.learn_choices && !private_usage(v),
                state.measure_choices,
            )
        };
        let (limit, offset) = ondemand::page(v);
        let mut query = string(v, "q")?.trim().to_string();
        let days = days(v);
        if days > 0 {
            query.push_str(&format!(" dm:{days}d"));
        }
        let kind = filters.kind;
        let mut pending = false;
        let mut pending_recent = false;
        let home = query.is_empty() && filters.empty();
        let recent_only = home && (v["_popup"] == true || v["recentOnly"] == true);
        let hidden = home && (private_usage(v) || recent_only && !show_recent);
        let mut response = if hidden {
            json!({"items":[],"total":0})
        } else if home {
            // Both windows resolve used targets only. Explicit root/date/type
            // browsing below still searches all entries, including unopened ones.
            let history = |db: &Connection| {
                let mut hits = if let Some(catalog) = catalog.as_ref() {
                    launch_candidates(db, catalog, "", "", true, &mut pending)?
                } else {
                    Vec::new()
                };
                if let Some(feed) = windows_recent.as_ref().filter(|_| recent_only) {
                    pending_recent = feed.read(db, &self.path, &mut hits);
                }
                Ok(hits)
            };
            if recent_only {
                reader.recent(limit, offset, mode, history)?
            } else {
                reader.recommended(limit, offset, mode, history)?
            }
        } else {
            reader.ranked_with_comparison(
                &query,
                filters,
                limit,
                offset,
                mode,
                catalog.is_some(),
                learn_choices,
                compare && days == 0 && affinity::normalize(&query).is_some(),
                |db, q| {
                    // A stale or unavailable auxiliary table must not break search.
                    if !learn_choices {
                        return Ok(names::Preferences::default());
                    }
                    Ok(affinity::lookup(db, q, now()).unwrap_or_default())
                },
                |db, q| {
                    let mut items = Vec::new();
                    if kind != "setting" && !q.is_empty() {
                        let s = self.settings.lock().unwrap();
                        if let Some(answer) = math::item(q, &s) {
                            items.push((2400, answer, 0, 0));
                        }
                        if q.contains(['/', '／']) {
                            return Ok(items);
                        }
                        items.extend(tools::items(q, &s).into_iter().map(|x| (1900, x, 0, 0)));
                    }
                    if let Some(catalog) = catalog.as_ref() {
                        let mut apps = launch_candidates(db, catalog, q, kind, false, &mut pending)?;
                        if items.iter().any(|(_, x, _, _)| x["toolId"] == "capture") {
                            apps.retain(|(_, x, _, _)| x["name"] != "截图工具");
                        }
                        items.extend(apps);
                    }
                    Ok(items)
                },
            )?
        };
        if recent_only {
            response["recentOnly"] = json!(true);
            response["recentHidden"] = json!(hidden);
            response["pendingWindowsRecent"] = json!(pending_recent);
        }
        if catalog.is_some() {
            for item in response["items"].as_array_mut().into_iter().flatten() {
                if item.get("launchId").is_none()
                    && item["ext"] == "exe"
                    && item["kind"] != "folder"
                {
                    // Never touch the filesystem on the type-ahead path. The
                    // open handler re-checks the actual file at launch time.
                    item["canRunExe"] = json!(true);
                }
            }
        }
        response["ranking"] = json!(mode.key());
        response["launcher"] = json!(catalog.is_some());
        response["pendingApps"] = json!(pending || pending_recent);
        Ok(response)
    }
    #[cfg(windows)]
    pub(crate) fn application_icons(&self, request: &Value) -> Result<Value> {
        let launcher = self.recommendations.lock().unwrap().catalog.clone();
        let Some(launcher) = launcher else { return Ok(json!([])); };
        launcher.pictures(&self.path, request)
    }
    pub(crate) fn open_application(&self, v: &Value, db: &mut Connection) -> Result<Value> {
        let id = string(v, "launchId")?;
        ensure!(!id.is_empty() && id.len() <= 256, "无效的应用标识");
        ensure!(
            v.get("args").is_none() && v.get("arguments").is_none() && v.get("command").is_none(),
            "仅支持打开应用，不支持命令参数"
        );
        let catalog = self
            .recommendations
            .lock()
            .unwrap()
            .catalog
            .clone()
            .context("已关闭应用与系统设置搜索")?;
        let current = catalog.lookup(id).context("应用已变更，请重新搜索")?;
        if let Some(want) = v.get("expectedPath") {
            ensure!(want == &current["path"], "应用位置已更改，请重新搜索");
        }
        let reveal = v["reveal"].as_bool().unwrap_or(false);
        let ticket = v["_historyEpoch"]
            .as_u64()
            .unwrap_or_else(|| self.usage_ticket());
        catalog.open(id, reveal)?;
        // Showing the enclosing folder does not launch this app. A busy
        // index must never cause a successful shell launch to report failure.
        if !reveal && !private_usage(v) {
            let _ = self.record_launch(db, &current, ticket, affinity::term(v));
        }
        Ok(json!(true))
    }
    pub(crate) fn check_exe(&self, db: &Connection, p: &Path, v: &Value) -> Result<()> {
        ensure!(
            self.recommendations.lock().unwrap().catalog.is_some(),
            "已关闭应用与系统设置搜索"
        );
        ensure!(
            v["entry"] == true
                && v["reveal"] == false
                && v["runExe"] == true
                && v.get("args").is_none()
                && v.get("arguments").is_none()
                && v.get("command").is_none()
                && store::ext(p) == "exe"
                && p.is_absolute()
                && v["expectedPath"].as_str() == p.to_str()
                && p.to_str().is_some(),
            "无法核对程序路径或打开方式，请重新搜索"
        );
        #[cfg(windows)]
        {
            ensure!(
                launcher::local_disk(p)
                    && !p.to_string_lossy().get(2..).unwrap_or(":").contains(':'),
                "仅支持运行本地固定磁盘上的程序"
            );
        }
        // Reject redirections anywhere along the path before walking deeper.
        let parents: Vec<_> = p.ancestors().collect();
        for part in parents.into_iter().rev() {
            let m = fs::symlink_metadata(part).context("无法检查程序路径")?;
            ensure!(!m.file_type().is_symlink(), "不支持运行链接指向的程序");
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    m.file_attributes() & 0x400 == 0,
                    "不支持运行重解析路径下的程序"
                );
            }
            if part == p {
                ensure!(m.is_file(), "请选择有效的 EXE 程序文件")
            }
        }
        let (root,mt,sz):(String,i64,i64)=db.query_row("SELECT root,mt,sz FROM entries WHERE id=? AND path=? AND kind!='folder' AND ext='exe'",
            params![v["doc"].as_i64(),string(v,"expectedPath")?],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
            .context("程序不在已收录的目录内，请重新搜索")?;
        ensure!(
            p.starts_with(&root)
                && !p
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir))
                && stat(p)? == (mt, sz),
            "程序已更改，请刷新索引后再试"
        );
        Ok(())
    }
}

impl App {
    // The UI reserves a ticket before dispatching potentially slow shell
    // operations. Compare after obtaining the SQLite writer lock so a stale
    // callback cannot restore a record the user just removed.
    pub(crate) fn usage_ticket(&self) -> u64 {
        self.recommendations.lock().unwrap().history_epoch
    }
    fn learn_on_open(&self, ticket: u64) -> bool {
        let state = self.recommendations.lock().unwrap();
        state.history_epoch == ticket && state.learn_choices && state.mode == names::Ranking::Smart
    }
    pub(crate) fn remember_file(
        &self,
        db: &mut Connection,
        path: &str,
        ticket: u64,
        v: &Value,
    ) -> Result<()> {
        db.busy_timeout(Duration::from_millis(90))?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if ticket == self.usage_ticket() && !private_usage(v) {
            let stamp = now();
            // Revalidate the same entry after the shell call. A rescan may
            // have removed and recreated the path with a different row ID.
            let expected = if v["entry"] == true {
                v["doc"].as_i64()
            } else {
                None
            };
            let actual: Option<i64> = tx
                .query_row(
                    "UPDATE entries SET opens=opens+1,last_open=?1
                     WHERE path=?2 AND (?3 IS NULL OR id=?3) RETURNING id",
                    params![stamp, path, expected],
                    |r| r.get(0),
                )
                .optional()?;
            if let (Some(id), Some(q)) = (actual, affinity::term(v)) {
                if expected == Some(id) && self.learn_on_open(ticket) {
                    if self.recommendations.lock().unwrap().measure_choices && affinity::normalize(q).is_some() {
                        let _ = comparison::opened(&tx, v);
                    }
                    let _ = affinity::record(&tx, q, id, None, stamp);
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn forget_usage(&self, db: &mut Connection, v: &Value) -> Result<Value> {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        match string(v, "op")? {
            "forgetUsage" => {
                let path = string(v, "expectedPath")?;
                ensure!(
                    !path.is_empty() && path.len() <= 131072 && !path.contains('\0'),
                    "缺少有效的历史项目路径"
                );
                let (token, app_id) = launcher::identity(path);
                if let Some(id) = v.get("launchId").filter(|id| !id.is_null()) {
                    // No launch or filesystem action. Check both stable opaque
                    // IDs, including in the short window after an app is removed.
                    ensure!(
                        id == &token && v.get("doc").is_none_or(|d| d.as_i64() == Some(app_id)),
                        "应用记录已变更，请刷新列表"
                    );
                } else {
                    let id = v["doc"]
                        .as_i64()
                        .filter(|x| *x > 0)
                        .context("缺少记录标识")?;
                    let exists: bool = tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM entries WHERE id=? AND path=?)",
                        params![id, path],
                        |r| r.get(0),
                    )?;
                    ensure!(exists, "文件记录已变更，请刷新列表");
                }
                // A desktop shortcut may also be in the file index. Clear
                // both sides of the same displayed item, not its namesakes.
                tx.execute(
                    "UPDATE entries SET opens=0,last_open=0 WHERE path=?",
                    [path],
                )?;
                tx.execute(
                    "DELETE FROM rank_preferences WHERE entry=(SELECT id FROM entries WHERE path=?)",
                    [path],
                )?;
                // The launcher foreign key also removes any learned choices.
                tx.execute("DELETE FROM launch_usage WHERE id=?", [&token])?;
                if cfg!(windows) {
                    recent::forget(&tx, Some(token))?;
                }
            }
            "clearChoices" => {
                comparison::clear(&tx)?;
                // Composite foreign keys remove the matching slot counters
                // and all of the derived prefix digests with their owners.
                tx.execute("DELETE FROM rank_preferences", [])?;
                tx.execute("DELETE FROM rank_salt", [])?;
            }
            "clearUsage" => {
                comparison::clear(&tx)?;
                ensure!(
                    ["doc", "launchId", "expectedPath"]
                        .iter()
                        .all(|k| v.get(*k).is_none()),
                    "单条历史请使用移除操作"
                );
                tx.execute(
                    "UPDATE entries SET opens=0,last_open=0 WHERE last_open>0 OR opens>0",
                    [],
                )?;
                tx.execute("DELETE FROM rank_preferences", [])?;
                tx.execute("DELETE FROM rank_salt", [])?;
                tx.execute("DELETE FROM launch_usage", [])?;
                if cfg!(windows) {
                    recent::forget(&tx, None)?;
                }
            }
            _ => bail!("不支持的记录操作"),
        }
        {
            let mut rec = self.recommendations.lock().unwrap();
            rec.history_epoch = rec.history_epoch.wrapping_add(1);
        }
        tx.commit()?;
        self.resume.clear();
        // Never block a history edit on model inference. A busy runtime
        // observes the changed history epoch at its next foreground lookup.
        if let Ok(mut rt) = self.runtime.try_lock() {
            rt.queries = QueryMemo::default();
        }
        self.names_reader.lock().unwrap().take();
        Ok(json!(true))
    }
    fn record_launch(
        &self,
        db: &mut Connection,
        current: &Value,
        ticket: u64,
        term: Option<&str>,
    ) -> Result<()> {
        let id = string(current, "launchId")?;
        db.busy_timeout(Duration::from_millis(90))?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if ticket != self.usage_ticket() {
            return Ok(());
        }
        let stamp = now();
        tx.execute("INSERT INTO launch_usage(id,opens,last_open) VALUES(?,1,?) ON CONFLICT(id) DO UPDATE SET opens=opens+1,last_open=excluded.last_open",params![id,stamp])?;
        // Both keys are from the current catalog, never the caller's row.
        if current["kind"] == "app" && self.learn_on_open(ticket) {
            if let (Some(target), Some(q)) = (current["id"].as_i64(), term) {
                let _ = affinity::record(&tx, q, target, Some(id), stamp);
            }
        }
        tx.execute("DELETE FROM launch_usage WHERE id IN (SELECT id FROM launch_usage ORDER BY last_open DESC LIMIT -1 OFFSET ?)",[HISTORY])?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    struct Sandboxed {
        root: PathBuf,
        app: Arc<App>,
    }
    impl Sandboxed {
        fn create() -> Result<Self> {
            let root =
                std::env::temp_dir().join(format!("perch-palette-{}", getrandom::u64().unwrap()));
            fs::create_dir(&root)?;
            let app = App::start(root.join("index"))?;
            Ok(Self { root, app })
        }
    }
    impl Drop for Sandboxed {
        fn drop(&mut self) {
            self.app.shutdown();
            let _ = fs::remove_dir_all(&self.root);
        }
    }
    #[test]
    fn tool_suggestions_do_not_arm_a_timer() -> Result<()> {
        let test = Sandboxed::create()?;
        let app = &test.app;
        let search = |q: &str| app.request(json!({"op":"search","mode":"file","q":q}));
        let mut cfg = app.request(json!({"op":"status"}))?["settings"].clone();
        assert_eq!(cfg["threads"], 3);
        assert_eq!(cfg["ocr"], false);
        assert_eq!(cfg["skipSystem"], true);
        for enabled in [true, false] {
            cfg["launcher"] = json!(enabled);
            app.request(json!({"op":"settings","settings":cfg}))?;
            for (q, id) in [
                ("截图", "capture"),
                ("便签", "notes"),
                ("新建便签", "noteNew"),
                ("关机", "shutdown"),
                ("取消关机", "cancel"),
                ("30 分钟后关机", "shutdown"),
            ] {
                let rows = search(q)?;
                assert_eq!(rows["items"][0]["toolId"], id, "{q} {rows}");
                assert_eq!(
                    app.request(json!({"op":"tool","action":"status"}))?["active"],
                    false
                );
            }
        }
        cfg["toolCapture"] = json!(false);
        cfg["toolNotes"] = json!(false);
        cfg["toolShutdown"] = json!(false);
        app.request(json!({"op":"settings","settings":cfg}))?;
        for q in ["截图", "关机", "取消关机", "便签","新建便签"] {
            assert!(search(q)?["items"].as_array().unwrap().is_empty());
        }
        Ok(())
    }
    #[test]
    fn global_tools_without_roots_opaque_ids_and_opt_out() -> Result<()> {
        let test = Sandboxed::create()?;
        let app = &test.app;
        let search = |q: &str, kind: &str| {
            app.request(json!({"op":"search","mode":"file","q":q,"kind":kind}))
        };
        let mut config = app.request(json!({"op":"status"}))?["settings"].clone();
        assert_eq!(config["ranking"], "smart");
        assert_eq!(config["launcher"], true);
        for (q, kind) in [
            ("cmd", "app"),
            ("powershell", "app"),
            ("设置", "setting"),
            ("蓝牙", "setting"),
        ] {
            let list = search(q, kind)?;
            assert_eq!(list["items"][0]["kind"], kind);
            assert_eq!(list["pendingApps"], false);
        }
        let cmd = search("cmd", "")?["items"][0].clone();
        assert!(cmd["launchId"].is_string());
        let open = json!({"op":"open","launchId":cmd["launchId"],"expectedPath":cmd["path"]});
        for (key, val) in [
            ("launchId", "C:/tools/fake.exe"),
            ("expectedPath", "stale"),
            ("args", "unwanted"),
        ] {
            let mut invalid = open.clone();
            invalid[key] = json!(val);
            assert!(app.request(invalid).is_err());
        }
        assert_eq!(search("cmd", "")?["items"][0]["opens"], 0);
        app.request(open.clone())?;
        app.request(open.clone())?;
        let mru = search("", "")?;
        assert_eq!(mru["items"][0]["launchId"], cmd["launchId"]);
        assert_eq!(mru["items"][0]["opens"], 2);
        assert!(mru["items"][0]["lastOpen"].as_i64().unwrap() > 0);
        config["launcher"] = json!(false);
        config["ranking"] = json!("recent");
        app.request(json!({"op":"settings","settings":config}))?;
        assert!(app.request(open.clone()).is_err());
        assert_eq!(search("cmd", "")?["total"], 0);
        assert_eq!(search("", "")?["total"], 0);
        app.request(json!({"op":"clearUsage"}))?;
        config["launcher"] = json!(true);
        app.request(json!({"op":"settings","settings":config}))?;
        assert_eq!(search("cmd", "")?["items"][0]["opens"], 0);
        config["ranking"] = json!("unknown");
        assert!(app
            .request(json!({"op":"settings","settings":config}))
            .is_err());
        assert_eq!(search("cmd", "")?["ranking"], "recent");
        Ok(())
    }

    #[test]
    fn direct_local_exe_requires_an_explicit_unchanged_indexed_target() -> Result<()> {
        let test = Sandboxed::create()?;
        let app = &test.app;
        let root = test.root.join("本地软件 Telegram Portable-x64.1.0.0");
        fs::create_dir(&root)?;
        let path = root.join("Telegram.EXE");
        let twin = root.join("linked.exe");
        fs::write(&path, b"non-executable data")?;
        symlink(&path, &twin)?;
        let db = store::connect(&app.path)?;
        app.request(json!({"op":"pause","enabled":true}))?;
        db.execute(
            "INSERT INTO roots(path) VALUES(?)",
            [root.to_str().unwrap()],
        )?;
        let mut action = json!({"op":"open","entry":true,"reveal":false,"runExe":true});
        for candidate in [&twin, &path] {
            let (mt, sz) = stat(candidate)?;
            db.execute("INSERT INTO entries(root,path,name,kind,ext,mt,sz,pinyin,initials) VALUES(?,?,?,'other','exe',?,?,'','')",params![root.to_str(),candidate.to_str(),candidate.file_name().unwrap().to_str(),mt,sz])?;
            action["doc"] = json!(db.last_insert_rowid());
            action["expectedPath"] = json!(candidate);
            if candidate == &twin {
                assert!(app.request(action.clone()).is_err())
            }
        }
        for key in ["args", "arguments", "command", "expectedPath"] {
            let mut invalid = action.clone();
            invalid[key] = json!("extra");
            assert!(app.request(invalid).is_err(), "{key}");
        }
        let mut invalid = action.clone();
        invalid.as_object_mut().unwrap().remove("expectedPath");
        assert!(app.request(invalid).is_err());
        let mut invalid = action.clone();
        invalid["reveal"] = json!(true);
        assert!(app.request(invalid).is_err());
        let mut invalid = action.clone();
        invalid["runExe"] = json!(false);
        assert!(app.check_exe(&db, &path, &invalid).is_err());
        for ext in ["cmd", "bat", "ps1", "lnk", "exe.txt"] {
            let script = root.join(format!("Telegram.{ext}"));
            fs::write(&script, b"non-executable data")?;
            let mut invalid = action.clone();
            invalid["expectedPath"] = json!(script);
            assert!(app.check_exe(&db, &script, &invalid).is_err());
        }
        app.request(action.clone())?;
        fs::write(&path, b"changed")?;
        assert!(app.request(action.clone()).is_err());
        assert_eq!(
            db.query_row("SELECT sum(opens) FROM entries", [], |r| r.get::<_, i64>(0))?,
            1
        );
        app.request(json!({"op":"clearUsage"}))?;
        assert_eq!(
            db.query_row("SELECT sum(opens+last_open) FROM entries", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        Ok(())
    }
    #[test]
    fn exact_query_choice_can_differ_from_the_latest_open() -> Result<()> {
        let test = Sandboxed::create()?;
        let app = &test.app;
        app.request(json!({"op":"pause","enabled":true}))?;
        let db = store::connect(&app.path)?;
        let root = test.root.join("docs");
        fs::create_dir(&root)?;
        db.execute("INSERT INTO roots(path) VALUES(?)", [root.to_str().unwrap()])?;
        let mut ids = vec![];
        for (folder, q) in [("甲", "户表"), ("乙", "户表归档")] {
            let path = root.join(folder).join("户表归档.txt");
            fs::create_dir(path.parent().unwrap())?;
            fs::write(&path, "资料")?;
            let (mt, sz) = stat(&path)?;
            db.execute(
                "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
                 VALUES(?,?,'户表归档.txt','txt','text',?,?,'','')",
                params![root.to_str(), path.to_str(), mt, sz],
            )?;
            let id = db.last_insert_rowid();
            app.request(json!({"op":"open","doc":id,"entry":true,
                               "expectedPath":path,"rankQuery":q}))?;
            ids.push(id);
        }
        let first = |q: &str| -> Result<i64> {
            let rows = app.request(json!({"op":"search","mode":"file","q":q,"_popup":true}))?;
            rows["items"][0]["id"].as_i64().context("无速搜首项")
        };
        assert_eq!(first("")?, ids[1]);
        assert_eq!(first("户表")?, ids[0]);
        assert_eq!(first("户表归档")?, ids[1]);
        assert_eq!(first("户表")?, ids[0]);
        Ok(())
    }

    #[test]
    fn popup_recents_track_real_opens_and_forget_single_or_all() -> Result<()> {
        let test = Sandboxed::create()?;
        let app = &test.app;
        app.request(json!({"op":"pause","enabled":true}))?;
        let mut db = store::connect(&app.path)?;
        let root = test.root.join("docs");
        fs::create_dir(&root)?;
        db.execute(
            "INSERT INTO roots(path) VALUES(?)",
            [root.to_str().unwrap()],
        )?;
        let mut files = vec![];
        for folder in ["甲", "乙", "丙"] {
            let path = root.join(folder).join("报告.txt");
            fs::create_dir(path.parent().unwrap())?;
            fs::write(&path, "报告")?;
            let (mt, sz) = stat(&path)?;
            db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,'报告.txt','txt','text',?,?,'','')",params![root.to_str(),path.to_str(),mt,sz])?;
            files.push((db.last_insert_rowid(), path));
        }
        let home = || app.request(json!({"op":"search","mode":"file","q":"","_popup":true}));
        let search = |q: &str| app.request(json!({"op":"search","mode":"file","q":q}));
        let open = |i: usize, reveal: bool| {
            app.request(json!({"op":"open","doc":files[i].0,"expectedPath":files[i].1,"entry":true,"reveal":reveal,"rankQuery":"报告"}))
        };
        assert_eq!(search("")?["total"], 0);
        assert_eq!(app.request(json!({"op":"search","mode":"file","q":"","kind":"text"}))?["total"], 3);
        assert_eq!(home()?["total"], 0);
        assert_eq!(home()?["recentOnly"], true);
        open(2, true)?;
        app.request(json!({"op":"open","doc":files[2].0,"entry":true,"private":true,"rankQuery":"报告"}))?;
        assert!(app.request(json!({"op":"open","doc":files[2].0,"entry":true,"expectedPath":"stale","rankQuery":"报告"})).is_err());
        assert!(affinity::lookup(&db, "报告", now())?.is_empty());
        assert_eq!(home()?["total"], 0);
        open(0, false)?;
        open(1, false)?;
        let cmd = search("cmd")?["items"][0].clone();
        let launch = || {
            app.request(json!({"op":"open","launchId":cmd["launchId"],"expectedPath":cmd["path"],"doc":123456,"rankQuery":"CMD"}))
        };
        launch()?;
        let docs = affinity::lookup(&db, "报告", now())?;
        assert_eq!(docs.len(), 2);
        assert!(docs.contains_key(&files[0].0) && docs.contains_key(&files[1].0));
        let apps = affinity::lookup(&db, "cmd", now())?;
        assert_eq!(apps.len(), 1);
        assert!(apps.contains_key(&cmd["id"].as_i64().unwrap()));
        let mut config = app.request(json!({"op":"status"}))?["settings"].clone();
        for ranking in ["smart", "apps", "docs", "recent", "rare", "frequent"] {
            config["ranking"] = json!(ranking);
            app.request(json!({"op":"settings","settings":config}))?;
            let actual = home()?;
            assert_eq!(actual["total"], 3, "{ranking}: {actual}");
            let main = search("")?;
            assert_eq!(main["total"], 3, "{ranking}: {main}");
            assert!(main["items"].as_array().unwrap().iter().all(|item| item["opens"] == 1));
            assert!(actual["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["opens"] == 1));
        }
        assert!(app.request(json!({"op":"forgetUsage","doc":cmd["id"],"launchId":cmd["launchId"],"expectedPath":"stale"})).is_err());
        assert!(app
            .request(json!({"op":"forgetUsage","doc":files[0].0,"expectedPath":files[1].1}))
            .is_err());
        assert!(app
            .request(json!({"op":"clearUsage","doc":files[0].0}))
            .is_err());
        assert_eq!(home()?["total"], 3);
        app.request(json!({"op":"forgetUsage","doc":cmd["id"],"launchId":cmd["launchId"],"expectedPath":cmd["path"]}))?;
        assert_eq!(search("cmd")?["items"][0]["opens"], 0);
        assert_eq!(home()?["total"], 2);
        assert_eq!(search("")?["total"], 2);
        for popup in [true, false] {
            let hidden = app.request(json!({"op":"search","mode":"file","q":"","_popup":popup,"private":true}))?;
            assert_eq!(hidden["total"], 0);
        }
        assert!(affinity::lookup(&db, "cmd", now())?.is_empty());
        let path = files[0].1.to_str().unwrap();
        let page = json!({"q":"报告","mode":"file","items":[{"name":"报告.txt","path":path,"id":files[0].0}],"chosen":0,"offset":0,"total":1,"scrollTop":0,"opened":[]});
        app.resume.commit(app.resume.reserve(), &page, path, 10);
        assert!(app.resume.restore().is_some());
        app.request(json!({"op":"forgetUsage","doc":files[0].0,"expectedPath":path}))?;
        assert!(app.resume.restore().is_none());
        assert_eq!(home()?["total"], 1);
        assert_eq!(home()?["items"][0]["path"], json!(files[1].1));
        assert!(files[0].1.exists());
        let docs = affinity::lookup(&db, "报告", now())?;
        assert_eq!(docs.len(), 1);
        assert!(docs.contains_key(&files[1].0));
        open(0, false)?;
        launch()?;
        let ticket = app.usage_ticket();
        app.resume.commit(app.resume.reserve(), &page, path, 10);
        let late = app.resume.reserve();
        app.request(json!({"op":"clearUsage"}))?;
        app.resume.commit(late, &page, path, 10);
        app.remember_file(
            &mut db,
            path,
            ticket,
            &json!({"rankQuery":"报告","entry":true,"doc":files[0].0}),
        )?;
        app.record_launch(&mut db, &cmd, ticket, Some("cmd"))?;
        assert!(!db.prepare("SELECT 1 FROM rank_preferences")?.exists([])?);
        assert!(!db.prepare("SELECT 1 FROM rank_salt")?.exists([])?);
        assert!(app.resume.restore().is_none());
        assert_eq!(home()?["total"], 0);
        assert_eq!(search("")?["total"], 0);
        assert_eq!(search("报告")?["total"], 3);
        assert_eq!(search("cmd")?["items"][0]["opens"], 0);
        open(1, false)?;
        config["showRecent"] = json!(false);
        app.request(json!({"op":"settings","settings":config}))?;
        assert_eq!(home()?["recentHidden"], true);
        assert_eq!(home()?["total"], 0);
        assert_eq!(search("报告")?["total"], 3);
        config["showRecent"] = json!(true);
        app.request(json!({"op":"settings","settings":config}))?;
        assert_eq!(home()?["total"], 1);
        Ok(())
    }
    #[test]
    fn comparison_is_opt_in_success_only_and_cleared_with_preferences() -> Result<()> {
        let test = Sandboxed::create()?;
        let app = &test.app;
        app.request(json!({"op":"pause","enabled":true}))?;
        let db = store::connect(&app.path)?;
        let root=test.root.join("资料");
        fs::create_dir_all(&root)?;
        db.execute("INSERT INTO roots(path) VALUES(?)", [root.to_str()])?;
        for n in 0..3 {
            let name=format!("账目清单{n}.txt");
            let path=root.join(&name);
            fs::write(&path, "ok")?;
            let (mt,sz)=stat(&path)?;
            db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
                VALUES(?,?,?,'txt','text',?,?,'','')",params![root.to_str(),path.to_str(),name,mt,sz])?;
        }
        let stats=||app.request(json!({"op":"choiceStats"}));
        let search=|private|app.request(json!({"op":"search","mode":"file","q":"账目","private":private}));
        assert!(search(false)?["items"][0].get("choiceSeen").is_none());
        let mut s=app.request(json!({"op":"status"}))?["settings"].clone();
        assert_eq!(s["measureChoices"],false);
        s["measureChoices"]=json!(true);
        app.request(json!({"op":"settings","settings":s}))?;
        let found=search(false)?;
        let hit=&found["items"][1];
        assert_eq!(hit["choiceSeen"],2);
        assert!(search(true)?["items"][0].get("choiceBase").is_none());
        let mut open=json!({"op":"open","entry":true,"doc":hit["id"],"expectedPath":hit["path"],
            "mode":"file","rankQuery":"账目","choiceBase":hit["choiceBase"],"choiceSeen":hit["choiceSeen"]});
        assert_eq!(stats()?["opens"],0);
        open["private"]=json!(true);
        app.request(open.clone())?;
        assert_eq!(stats()?["opens"],0);
        open["private"]=json!(false);
        app.request(open.clone())?;
        assert_eq!(stats()?["opens"],1);
        assert_eq!(stats()?["top5"],1);
        assert!(stats()?.as_object().unwrap().values().all(Value::is_u64));
        open["choiceBase"]=json!(33);
        app.request(open)?;
        assert_eq!(stats()?["opens"],1);
        app.request(json!({"op":"clearChoices"}))?;
        assert_eq!(stats()?["opens"],0);
        Ok(())
    }

    #[test]
    fn choices_opt_out_private_manual_and_launch_history_lifetimes() -> Result<()> {
        let test = Sandboxed::create()?;
        let app = &test.app;
        app.request(json!({"op":"pause","enabled":true}))?;
        let mut db = store::connect(&app.path)?;
        let root = test.root.join("docs");
        fs::create_dir(&root)?;
        db.execute(
            "INSERT INTO roots(path) VALUES(?)",
            [root.to_str().unwrap()],
        )?;
        let mut docs = Vec::new();
        for folder in ["甲", "乙"] {
            let path = root.join(folder).join("验收计划表.txt");
            fs::create_dir(path.parent().unwrap())?;
            fs::write(&path, "测试")?;
            let (mt, sz) = stat(&path)?;
            db.execute(
                "INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
                    VALUES(?,?,'验收计划表.txt','txt','text',?,?,'','')",
                params![root.to_str(), path.to_str(), mt, sz],
            )?;
            docs.push((db.last_insert_rowid(), path));
        }
        let cmd = app.request(json!({"op":"search","mode":"file","q":"cmd"}))?["items"][0].clone();
        let cmd_open = json!({"op":"open","launchId":cmd["launchId"],"expectedPath":cmd["path"],"rankQuery":"command"});
        let first = |private: bool| -> Result<i64> {
            let reply = app
                .request(json!({"op":"search","mode":"file","q":"验收计划","privateUsage":private}))?;
            Ok(reply["items"][0]["id"].as_i64().unwrap())
        };
        let open = |i: usize, q: &str| {
            json!({"op":"open","entry":true,"doc":docs[i].0,
                "expectedPath":docs[i].1,"mode":"file","rankQuery":q})
        };
        let mut cfg = app.request(json!({"op":"status"}))?["settings"].clone();
        assert_eq!(cfg["learnChoices"], true);
        let toggle = |cfg: &mut Value, on: bool, ranking: &str| -> Result<()> {
            cfg["learnChoices"] = json!(on);
            cfg["ranking"] = json!(ranking);
            app.request(json!({"op":"settings","settings":cfg}))?;
            Ok(())
        };
        let learned = |db: &Connection| -> Result<(i64, i64, i64, i64)> {
            Ok(db.query_row(
                "SELECT (SELECT count(*) FROM rank_salt),
                    (SELECT count(*) FROM rank_preferences), (SELECT count(*) FROM rank_memory),
                    (SELECT count(*) FROM rank_prefix)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?)
        };
        for private in [
            "private",
            "privateMode",
            "_private",
            "incognito",
            "privateUsage",
        ] {
            for mut action in [open(0, "验收计划"), cmd_open.clone()] {
                action[private] = json!(true);
                app.request(action)?;
            }
        }
        assert_eq!(learned(&db)?, (0, 0, 0, 0));
        assert!(!db.prepare("SELECT 1 FROM launch_usage")?.exists([])?);
        assert!(!db
            .prepare("SELECT 1 FROM entries WHERE opens>0")?
            .exists([])?);
        app.request(open(0, "验收计划"))?;
        app.request(open(1, "验收计划表"))?;
        app.request(cmd_open.clone())?;
        assert_eq!(learned(&db)?, (1, 3, 3, 8));
        assert_eq!(first(false)?, docs[0].0);
        assert_eq!(first(true)?, docs[1].0);
        let ticket = app.usage_ticket();
        toggle(&mut cfg, false, "smart")?;
        assert_eq!(first(false)?, docs[1].0);
        app.request(open(1, "验收"))?;
        let mut alt = cmd_open.clone();
        alt["rankQuery"] = json!("cmd");
        app.request(alt.clone())?;
        toggle(&mut cfg, true, "frequent")?;
        app.request(open(1, "计划表"))?;
        app.request(alt)?;
        assert_eq!(learned(&db)?, (1, 3, 3, 8));
        toggle(&mut cfg, true, "smart")?;
        app.record_launch(&mut db, &cmd, ticket, Some("late"))?;
        assert_eq!(learned(&db)?, (1, 3, 3, 8));
        assert_eq!(first(false)?, docs[0].0);
        app.request(json!({"op":"forgetUsage","doc":docs[1].0,"expectedPath":docs[1].1}))?;
        assert_eq!(learned(&db)?, (1, 2, 2, 5));
        app.request(json!({"op":"forgetUsage","doc":cmd["id"],"launchId":cmd["launchId"],"expectedPath":cmd["path"]}))?;
        assert_eq!(learned(&db)?, (1, 1, 1, 2));
        app.request(cmd_open)?;
        let ticket = app.usage_ticket();
        app.request(json!({"op":"clearChoices"}))?;
        app.record_launch(&mut db, &cmd, ticket, Some("late"))?;
        app.remember_file(
            &mut db,
            docs[0].1.to_str().unwrap(),
            ticket,
            &open(0, "验收计划"),
        )?;
        assert_eq!(learned(&db)?, (0, 0, 0, 0));
        assert_eq!(
            db.query_row("SELECT sum(opens) FROM entries", [], |r| r.get::<_, i64>(0))?,
            1
        );
        assert_eq!(
            db.query_row("SELECT sum(opens) FROM launch_usage", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        Ok(())
    }

    #[test]
    fn calculator_shortcuts_the_catalog_but_respects_filters_and_opt_out() -> Result<()> {
        let test = Sandboxed::create()?;
        let app = &test.app;
        app.request(json!({"op":"pause","enabled":true}))?;
        let mut config = app.request(json!({"op":"status"}))?["settings"].clone();
        let quick = |q: &str| app.request(json!({"op":"search","mode":"file","q":q,"_popup":true}));
        // No roots and no prior read-through catalog. A direct answer must
        // never construct the names reader, even before the first scan.
        assert!(app.names_reader.lock().unwrap().is_none());
        assert_eq!(quick("25+31")?["items"][0]["name"], "56");
        assert!(app.names_reader.lock().unwrap().is_none());
        let db = store::connect(&app.path)?;
        db.execute("INSERT INTO roots(path) VALUES('demo')", [])?;
        db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials,opens,last_open) VALUES('demo','demo/25+31.txt','25+31.txt','txt','text',1,10,'','',6000,1000)",[])?;
        for rank in ["smart", "recent", "rare", "frequent", "docs", "apps"] {
            config["ranking"] = json!(rank);
            app.request(json!({"op":"settings","settings":config}))?;
            for (q, result) in [
                ("25+31", "56"),
                (" 25 ＋ 31 ", "56"),
                ("（１２＋６）×２", "36"),
                ("1/2", "0.5"),
            ] {
                let res = quick(q)?;
                assert_eq!(res["total"], 1);
                assert_eq!(res["items"][0]["name"], result);
                assert_eq!(res["items"][0]["category"], "计算器");
                assert_eq!(res["pendingApps"], false);
            }
        }
        for (field, value) in [("kind", "text"), ("ext", "txt"), ("root", "demo")] {
            let mut req = json!({"op":"search","mode":"file","q":"25+31"});
            req[field] = json!(value);
            let res = app.request(req)?;
            assert_eq!(res["total"], 1);
            assert_eq!(res["items"][0]["name"], "25+31.txt");
        }
        config["calc"] = json!(false);
        app.request(json!({"op":"settings","settings":config}))?;
        assert_eq!(quick("25+31")?["items"][0]["name"], "25+31.txt");
        Ok(())
    }

    #[test]
    fn extension_only_lists_final_suffix_before_paging_even_on_popup() -> Result<()> {
        let test = Sandboxed::create()?;
        let app = &test.app;
        app.request(json!({"op":"pause","enabled":true}))?;
        let db = store::connect(&app.path)?;
        db.execute("INSERT INTO roots(path) VALUES('music'),('elsewhere')", [])?;
        for (i, (root, name, kind)) in [
            ("music", "cmd.mp3", "other"),
            ("music", "cmd.MP3.zip", "archive"),
            ("music", "cmd.mp30", "other"),
            ("music", "cmd.mp3", "folder"),
            ("music", "cmd.MP3", "other"),
            ("elsewhere", "另一首.mp3", "other"),
        ]
        .into_iter()
        .enumerate()
        {
            let ext = store::ext(Path::new(name));
            db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,?,?,?,?,1,'','')",
                params![root,format!("{root}/{i}/{name}"),name,ext,kind,i])?;
        }
        for mode in ["file", "keyword", "hybrid", "semantic"] {
            let mut seen = HashSet::new();
            for offset in 0..3 {
                let reply=app.request(json!({"op":"search","_popup":true,"q":"","mode":mode,"ext":"mp3","limit":1,"offset":offset}))?;
                assert_eq!(reply["total"], 3);
                assert_eq!(reply["mode"], "file");
                assert_eq!(reply["extensionOnly"], true);
                assert_eq!(reply["items"][0]["kind"], "other");
                assert!(seen.insert(reply["items"][0]["id"].as_i64().unwrap()));
            }
        }
        let q = |term: &str, ext: Value, root: &str| {
            app.request(json!({"op":"search","mode":"file","q":term,"ext":ext,"root":root}))
        };
        assert_eq!(q("cmd", json!("mp3"), "")?["total"], 2);
        assert_eq!(q("cmd", json!("mp3"), "elsewhere")?["total"], 0);
        assert_eq!(q("ext:zip", json!("mp3"), "")?["total"], 0);
        assert_eq!(q("cmd", json!("exe"), "")?["total"], 0);
        assert_eq!(q("", json!("mp3"), "elsewhere")?["total"], 1);
        for bad in [
            json!(1),
            json!(null),
            json!("*.mp3"),
            json!(".mp3"),
            json!("mp3;zip"),
            json!("MP3"),
            json!("x".repeat(21)),
            json!("mp3' OR 1=1"),
        ] {
            assert!(q("", bad, "").is_err());
        }
        Ok(())
    }

    #[test]
    fn extension_applies_to_indexed_and_live_text_and_hybrid_titles() -> Result<()> {
        let test = Sandboxed::create()?;
        let app = &test.app;
        app.request(json!({"op":"pause","enabled":true}))?;
        let db = store::connect(&app.path)?;
        let root = test.root.join("mixed");
        fs::create_dir(&root)?;
        let root = root.to_str().unwrap();
        db.execute("INSERT INTO roots(path) VALUES(?)", [root])?;
        for ext in ["txt", "md"] {
            for indexed in [true, false] {
                let name = format!("标题{indexed}.{ext}");
                let path = Path::new(root).join(&name);
                fs::write(&path, "一段样本正文")?;
                let (mt, sz) = stat(&path)?;
                let path = path.to_str().unwrap();
                db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES(?,?,?,?,'text',?,?,'','')",params![root,path,name,ext,mt,sz])?;
                if indexed {
                    store::insert(
                        &db,
                        root,
                        path,
                        mt,
                        sz,
                        &[("第一行".to_string(), "一段样本正文".to_string())],
                        "",
                    )?;
                }
            }
        }
        for ext in ["txt", "md"] {
            for semantic in [true, false] {
                let answer = app.request(
                    json!({"op":"askDocs","q":"样本正文","ext":ext,"semantic":semantic}),
                )?;
                assert_eq!(answer["items"].as_array().unwrap().len(), 1, "{answer}");
                assert!(answer["items"][0]["path"]
                    .as_str()
                    .unwrap()
                    .ends_with(&format!(".{ext}")));
            }

            for (q, mode, persistent, count) in [
                ("正文", "keyword", true, 1),
                ("正文", "keyword", false, 2),
                ("标题", "hybrid", false, 1),
                ("样本", "hybrid", false, 1),
            ] {
                let mut page = app.request(
                    json!({"op":"search","mode":mode,"q":q,"ext":ext,"persistent":persistent}),
                )?;
                let deadline = Instant::now() + Duration::from_secs(5);
                while page["finished"] == false {
                    ensure!(Instant::now() < deadline, "temporary search timed out");
                    thread::sleep(Duration::from_millis(5));
                    page = app.request(json!({"op":"scanResults","scan":page["scan"]}))?;
                }
                let items = page["items"].as_array().unwrap();
                assert_eq!(items.len(), count, "{mode} {q} {ext}: {page}");
                assert!(items.iter().all(|x| x["ext"] == ext));
                if page["finished"] == true {
                    assert_eq!(page["planned"], 1);
                }
            }
        }
        Ok(())
    }
}
