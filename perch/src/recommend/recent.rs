//! Windows recent documents are an optional, read-only source for the ordinary
//! popup's empty query. They never populate opens, affinity, or a shell action.
//! Only indexed entry ids, timestamps and opaque path fingerprints are cached.
use super::*;

#[cfg(windows)]
mod native;

const PREF: &str = "windowsRecentCutoff";
const SUPPRESSED: usize = 512;

#[derive(Default, Serialize, Deserialize)]
struct Cutoff {
    all: i64,
    single: HashMap<String, i64>,
}
impl Cutoff {
    fn clear(&mut self, token: Option<String>, stamp: i64) {
        if let Some(key) = token {
            let prev = self.single.entry(key).or_default();
            *prev = stamp.max(self.all).max(*prev);
            if self.single.len() > SUPPRESSED {
                // Never make an old link visible again just to evict its mask.
                let oldest = self.single.values().min().copied().unwrap_or(0);
                self.all = self.all.max(oldest);
                self.single.retain(|_, t| *t > self.all);
            }
        } else {
            self.all = stamp.max(self.all);
            // A clock correction must not revive a newer per-item dismissal.
            self.single.retain(|_, t| *t > self.all);
        }
    }
}

pub(super) fn forget(db: &Connection, token: Option<String>) -> Result<()> {
    let mut cutoff: Cutoff = store::pref(db, PREF)?;
    cutoff.clear(token, now());
    store::set(db, PREF, &cutoff)
}

#[cfg(any(windows, test))]
#[derive(Clone)]
struct Observation {
    id: i64,
    token: String,
    stamp: i64,
}

// Called inside Reader::recent's read transaction. Borrow the existing merger
// to deduplicate absolute paths and combine timestamps before pagination. These
// rows carry positive entry ids and no launchId, so open still goes through the
// normal expectedPath + entry-id checks. Only Perch's own opens count.
#[cfg(any(windows, test))]
fn merge(
    db: &Connection,
    items: &mut Vec<names::LaunchHit>,
    snapshot: &[Observation],
) -> Result<()> {
    if snapshot.is_empty() { return Ok(()); }
    let cutoff: Cutoff = store::pref(db, PREF)?;
    let mut seen: HashSet<_> = items.iter().filter_map(|(_, x, _, _)| {
        x["path"].as_str().map(|s| launcher::identity(s).0)
    }).collect();
    let mut get = db.prepare_cached(
        "SELECT id, path, name, ext, kind, sz, mt FROM entries
         WHERE id=? AND last_open<? AND NOT EXISTS(SELECT 1 FROM cloud_names WHERE e=entries.id)",
    )?;
    for record in snapshot {
        if record.stamp <= cutoff.all || record.stamp <= *cutoff.single.get(&record.token).unwrap_or(&0)
            || seen.contains(&record.token) {
            continue;
        }
        let mut rows = get.query(params![record.id, record.stamp])?;
        let Some(row) = rows.next()? else { continue };
        let path = row.get_ref(1)?.as_str()?;
        if !Path::new(path).is_absolute() || launcher::identity(path).0 != record.token {
            continue;
        }
        let item = json!({
            "id":row.get::<_,i64>(0)?, "path":path, "name":row.get_ref(2)?.as_str()?,
            "ext":row.get_ref(3)?.as_str()?, "kind":row.get_ref(4)?.as_str()?,
            "sz":row.get::<_,i64>(5)?, "mt":row.get::<_,i64>(6)?,
            "source":"Windows 最近使用", "windowsRecent":true
        });
        items.push((0, item, record.stamp, 0));
        seen.insert(record.token.clone());
    }
    Ok(())
}

#[cfg(windows)]
#[derive(Default)]
struct State {
    busy: bool,
    closed: bool,
    discard: bool,
    updated: Option<Instant>,
    rows: Vec<Observation>,
}

#[derive(Clone, Default)]
pub(super) struct Feed {
    #[cfg(windows)]
    state: Arc<Mutex<State>>,
}

impl Feed {
    // Other search requests can hold a cloned feed when settings change.
    // Invalidate those clones and tell the scanner to stop between shortcuts.
    pub(super) fn close(&self) {
        #[cfg(windows)]
        {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.discard = true;
            state.rows.clear();
        }
    }

    pub(super) fn read(&self, db: &Connection, database: &Path, items: &mut Vec<names::LaunchHit>) -> bool {
        #[cfg(not(windows))]
        {
            let _ = (db, database, items);
            false
        }
        #[cfg(windows)]
        {
            // Respect OS changes immediately, including when a cache is warm.
            if !native::enabled() {
                let mut state = self.state.lock().unwrap();
                state.rows.clear();
                state.updated = None;
                state.discard = true;
                return false;
            }
            let mut state = self.state.lock().unwrap();
            if state.closed { return false; }
            if state.busy { return true; }
            if state.updated.is_some_and(|stamp| stamp.elapsed() < Duration::from_secs(3)) {
                let rows = state.rows.clone();
                drop(state);
                // A corrupt preference must not leak a dismissed record or
                // prevent Perch-only recent history from being displayed.
                let n = items.len();
                if merge(db, items, &rows).is_err() || self.state.lock().unwrap().discard {
                    items.truncate(n);
                }
                return false;
            }
            let path = database.to_path_buf();
            state.rows.clear();
            state.busy = true;
            state.discard = false;
            // Do not keep a feed alive after App teardown. The worker owns
            // its read-only connection and COM apartment, never a UI handle.
            let shared = Arc::downgrade(&self.state);
            let worker = thread::Builder::new().name("perch-local-recents".into()).spawn(move || {
                let cancelled = || shared.upgrade().is_none_or(|s| s.lock().unwrap().discard);
                let rows = std::panic::catch_unwind(|| native::snapshot(&path, cancelled))
                    .ok().and_then(|result| result.ok()).unwrap_or_default();
                let Some(shared) = shared.upgrade() else { return };
                let mut state = shared.lock().unwrap();
                if !state.discard {
                    state.rows = rows;
                    state.updated = Some(Instant::now());
                }
                state.busy = false;
            });
            if worker.is_err() {
                state.busy = false;
                state.updated = Some(Instant::now());
            }
            state.busy
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_respect_hidden_history_and_new_opt_out_is_durable() -> Result<()> {
        let mut settings: Settings = serde_json::from_value(json!({
            "showRecent": false, "launcher": false, "ranking": "smart"
        }))?;
        assert!(settings.windows_recent);
        let mut state = Recommendations::new(&settings);
        assert!(state.windows_recent.is_none());
        settings.show_recent = true;
        state.apply(&settings);
        assert_eq!(state.windows_recent.is_some(), cfg!(windows));
        #[cfg(windows)]
        let old = state.windows_recent.clone().unwrap();
        settings.windows_recent = false;
        let saved = serde_json::to_value(&settings)?;
        assert_eq!(saved["windowsRecent"], false);
        let restored: Settings = serde_json::from_value(saved)?;
        state.apply(&restored);
        assert!(state.show_recent && state.windows_recent.is_none());
        #[cfg(windows)]
        assert!(old.state.lock().unwrap().closed);
        Ok(())
    }

    #[test]
    fn os_recents_are_merged_without_persisting_or_counting_them() -> Result<()> {
        let db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path) VALUES('docs')", [])?;
        let base = if cfg!(windows) { r"C:\docs" } else { "/docs" };
        let mut observations = Vec::new();
        for i in 1..=3i64 {
            let path = Path::new(base).join(format!("{i}.txt"));
            let path = path.to_str().unwrap();
            db.execute(
                "INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials,opens,last_open)
                 VALUES(?1,'docs',?2,'a.txt','txt','text',1,1,'','',?3,?4)",
                params![i, path, if i == 2 { 0 } else { 1 }, if i == 2 { 0 } else { 10 * i }],
            )?;
            observations.push(Observation {
                id: i,
                token: launcher::identity(path).0,
                stamp: (4 - i) * 1_000_000_000,
            });
        }
        db.execute("INSERT INTO cloud_names VALUES(3)", [])?;
        observations.push(observations[0].clone());
        let reader = names::Reader::new(db);
        let query = |obs: &[Observation]| reader.recent(5, 0, names::Ranking::Smart, |db| {
            let mut items = Vec::new();
            merge(db, &mut items, obs)?;
            Ok(items)
        });
        let page = query(&observations)?;
        assert_eq!(page["total"], 3);
        assert_eq!(page["items"][0]["id"], 1);
        assert_eq!(page["items"][0]["opens"], 1);
        assert_eq!(page["items"][0]["lastOpen"], 3);
        assert!(page["items"][0].get("launchId").is_none());
        assert_eq!(page["items"][1]["opens"], 0);
        assert_eq!(page["items"][1]["windowsRecent"], true);
        assert!(page["items"][2].get("windowsRecent").is_none());
        let db = reader.connection();
        assert_eq!(db.query_row("SELECT sum(opens) FROM entries", [], |r| r.get::<_,i64>(0))?, 2);
        forget(db, Some(observations[1].token.clone()))?;
        assert_eq!(query(&observations)?["total"], 2);
        db.execute("UPDATE entries SET opens=0,last_open=0", [])?;
        forget(db, None)?;
        assert_eq!(query(&observations)?["total"], 0);
        observations[1].stamp = now() + 1;
        assert_eq!(query(&observations)?["total"], 1);
        db.execute("DELETE FROM entries WHERE id=2", [])?;
        assert_eq!(query(&observations)?["total"], 0);
        Ok(())
    }

    #[test]
    fn dismissal_storage_is_bounded_and_does_not_expose_old_links() {
        let mut mask = Cutoff::default();
        for n in 1..=SUPPRESSED + 2 {
            mask.clear(Some(n.to_string()), n as i64);
        }
        assert!(mask.single.len() <= SUPPRESSED);
        assert_eq!(mask.all, 2);
        assert!(!mask.single.contains_key("1"));
        mask.clear(Some("clock".into()), 900);
        mask.clear(Some("clock".into()), 600);
        mask.clear(None, 610);
        assert_eq!(mask.single.get("clock"), Some(&900));
        mask.clear(None, 950);
        assert!(mask.single.is_empty());
    }
}
