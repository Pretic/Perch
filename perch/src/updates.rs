//! Only the main Windows window can request an update. Search, the renderer,
//! CLI and document import never perform an update request.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
#[cfg(windows)]
use std::sync::Mutex;

mod stage;
mod transport;
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const API: &str = "https://api.github.com/repos/Pretic/Perch/releases/latest";
const BAD: &str = "发布信息不完整或校验值有误，请稍后重新检查";
const CHANGE: &str = "发布内容已变更，请重新检查更新并确认版本";
const DAY: u64 = 86400;
const MAX_PACKAGE: usize = 192 * 1024 * 1024;

fn numbers(s: &str) -> Option<(u8, u8, u16)> {
    let mut it = s.split('.');
    let version = (
        it.next()?.parse::<u8>().ok()?,
        it.next()?.parse::<u8>().ok()?,
        it.next()?.parse::<u16>().ok()?,
    );
    (format!("{}.{}.{}", version.0, version.1, version.2) == s).then_some(version)
}

#[derive(Debug, PartialEq, Eq)]
struct Asset {
    name: String,
    url: String,
    size: usize,
    digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Offer {
    version: String,
    size: usize,
    digest: String,
}

impl Offer {
    fn valid(&self) -> bool {
        numbers(&self.version).is_some_and(|x| x > numbers(CURRENT).unwrap())
            && (1..=MAX_PACKAGE).contains(&self.size)
            && self.digest.len() == 64
            && self
                .digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }
    fn asset(&self, installed: bool) -> Asset {
        let v = &self.version;
        let kind = if installed {
            "Setup-x64.exe"
        } else {
            "Portable-x64.zip"
        };
        let name = format!("Perch-{v}-{kind}");
        let url = format!("https://github.com/Pretic/Perch/releases/download/v{v}/{name}");
        Asset {
            name,
            url,
            size: self.size,
            digest: self.digest.clone(),
        }
    }
}

fn parse(raw: &[u8], installed: bool) -> Result<Option<Offer>> {
    let doc: Value = serde_json::from_slice(raw).context(BAD)?;
    ensure!(doc["draft"] == false && doc["prerelease"] == false, BAD);
    let tag = doc["tag_name"].as_str().context(BAD)?;
    let version = tag.strip_prefix('v').context(BAD)?;
    let n = numbers(version).context(BAD)?;
    ensure!(
        doc["html_url"] == format!("https://github.com/Pretic/Perch/releases/tag/{tag}"),
        BAD
    );
    if n <= numbers(CURRENT).context(BAD)? {
        return Ok(None);
    }
    let mut offer = Offer {
        version: version.into(),
        size: 0,
        digest: String::new(),
    };
    let asset = offer.asset(installed);
    let mut matching = doc["assets"]
        .as_array()
        .context(BAD)?
        .iter()
        .filter(|x| x["name"] == asset.name);
    let item = matching.next().context(BAD)?;
    ensure!(
        matching.next().is_none()
            && item["state"] == "uploaded"
            && item["browser_download_url"] == asset.url,
        BAD
    );
    offer.size = item["size"]
        .as_u64()
        .and_then(|x| usize::try_from(x).ok())
        .context(BAD)?;
    offer.digest = item["digest"]
        .as_str()
        .and_then(|v| v.strip_prefix("sha256:"))
        .context(BAD)?
        .into();
    ensure!(offer.valid(), BAD);
    Ok(Some(offer))
}

// No path, URL, command or release text is read from the local history.
// A cached offer must be confirmed, then rechecked online before download.
#[derive(Default, Deserialize, Serialize)]
struct Record {
    checked: u64,
    installed: bool,
    offer: Option<Offer>,
}
#[derive(Default, PartialEq, Debug)]
enum State {
    #[default]
    Idle,
    Checking,
    Current,
    Ready(Offer),
    Downloading,
    Launched,
    Error(String),
}
impl State {
    fn busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading)
    }
    fn ui(&self, installed: bool) -> Value {
        let (state, message) = match self {
            Self::Idle => ("idle", ""),
            Self::Checking => ("checking", "正在检查 GitHub 正式版…"),
            Self::Current => ("current", "当前已是最新正式版"),
            Self::Ready(_) => ("ready", ""),
            Self::Downloading => ("downloading", "正在下载并校验更新…"),
            Self::Launched if installed => ("launched", "已打开安装向导，请在向导中确认升级"),
            Self::Launched => ("launched", "已定位校验通过的便携包，请完整解压后使用"),
            Self::Error(s) => ("error", s.as_str()),
        };
        let (v, size) = if let Self::Ready(x) = self {
            (x.version.as_str(), x.size)
        } else {
            ("", 0)
        };
        json!({"ok":true,"update":{"state":state,"message":message,"version":v,"size":size,"installed":installed}})
    }
    fn start(&mut self, version: Option<&str>) -> Result<Option<Offer>> {
        ensure!(!self.busy(), "已有更新任务正在进行");
        if let Some(v) = version {
            let Self::Ready(offer) = self else {
                anyhow::bail!(CHANGE)
            };
            ensure!(v == offer.version && offer.valid(), CHANGE);
            let pending = offer.clone();
            *self = Self::Downloading;
            Ok(Some(pending))
        } else {
            *self = Self::Checking;
            Ok(None)
        }
    }
}

#[derive(Default)]
struct Session {
    state: State,
    last: u64,
}
impl Session {
    fn restore(record: Record, installed: bool, now: u64) -> Self {
        if record.installed != installed || record.checked > now || now - record.checked >= DAY {
            return Self::default();
        }
        let state = record
            .offer
            .filter(Offer::valid)
            .map(State::Ready)
            .unwrap_or(State::Idle);
        Self {
            state,
            last: record.checked,
        }
    }
    fn due(&self, enabled: bool, now: u64) -> bool {
        enabled
            && !self.state.busy()
            && (self.last == 0 || self.last > now || now - self.last >= DAY)
    }
}

fn install_checked(
    confirmed: &Offer,
    installed: bool,
    latest: Option<Offer>,
    download: impl FnOnce(&Asset, bool) -> Result<()>,
) -> Result<State> {
    ensure!(
        confirmed.valid() && latest.as_ref() == Some(confirmed),
        CHANGE
    );
    download(&confirmed.asset(installed), installed)?;
    Ok(State::Launched)
}

#[cfg(windows)]
mod desktop {
    use super::*;
    use crate::{store, App};
    use std::{
        sync::Arc,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    const KEY: &str = "releaseCheck";
    #[derive(Default)]
    pub(crate) struct Updater(Mutex<Session>);
    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }
    fn fetch(installed: bool) -> Result<Option<Offer>> {
        let mut buf = Vec::new();
        transport::get(API, 512 * 1024, &mut buf)?;
        parse(&buf, installed)
    }
    impl Updater {
        pub(crate) fn init(db: &rusqlite::Connection, installed: bool, enabled: bool) -> Self {
            if !enabled {
                return Self::default();
            }
            let record = store::pref::<Record>(db, KEY).unwrap_or_default();
            Self(Mutex::new(Session::restore(record, installed, now())))
        }
        fn lock(&self) -> std::sync::MutexGuard<'_, Session> {
            self.0.lock().unwrap_or_else(|e| e.into_inner())
        }
    }
    pub(crate) fn enabled(app: &App) -> bool {
        app.settings.lock().is_ok_and(|s| s.auto_update_check)
    }
    fn work(app: &App, confirm: Option<Offer>, automatic: bool) -> Result<State> {
        if automatic && !enabled(app) {
            return Ok(State::Idle);
        }
        let latest = fetch(app.installed)?;
        if let Some(offer) = confirm {
            return install_checked(&offer, app.installed, latest, stage::download);
        }
        if enabled(app) {
            let record = Record {
                checked: now(),
                installed: app.installed,
                offer: latest.clone(),
            };
            // A locked or read-only preferences table cannot invalidate a good check.
            if let Ok(db) = store::connect(&app.path) {
                let _ = db.busy_timeout(Duration::from_millis(200));
                let _ = store::set(&db, KEY, &record);
            }
        }
        Ok(latest.map(State::Ready).unwrap_or(State::Current))
    }
    pub(crate) fn request(app: &Arc<App>, op: &str, req: &Value) -> Result<Value> {
        let mut session = app.updater.lock();
        let automatic = op == "auto";
        if op == "updateStatus"
            || session.state.busy()
            || (automatic && !session.due(enabled(app), now()))
        {
            return Ok(session.state.ui(app.installed));
        }
        ensure!(
            matches!(op, "auto" | "checkUpdate" | "installUpdate"),
            "未知更新操作"
        );
        let version = if op == "installUpdate" {
            Some(req["version"].as_str().context(CHANGE)?)
        } else {
            None
        };
        let confirmed = session.state.start(version)?;
        if version.is_none() {
            session.last = now()
        }
        let owner = app.clone();
        let start = std::thread::Builder::new()
            .name("perch-update".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    work(&owner, confirmed, automatic)
                }));
                owner.updater.lock().state = match result {
                    Ok(Ok(next)) => next,
                    Ok(Err(err)) => State::Error(err.to_string()),
                    Err(_) => State::Error("更新任务中断，请重试".into()),
                };
            });
        if start.is_err() {
            session.state = State::Error("无法启动更新任务，请稍后重试".into());
        }
        Ok(session.state.ui(app.installed))
    }
}
#[cfg(windows)]
pub(crate) use desktop::{enabled, request, Updater};

#[cfg(test)]
mod tests;
