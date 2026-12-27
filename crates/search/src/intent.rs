//! Lightweight, query-local signals for the filename palette. No shell calls,
//! allocation per ordinary file, or filesystem checks while a user is typing.
use super::DAY;

/// Keyed by a stable positive entry id or the negative id of a catalog item.
/// Values are same-query, time-decayed successful selections from the host.
pub type Preferences = std::collections::HashMap<i64, f64>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Program {
    #[default]
    None,
    Unconfirmed,
    InstalledLayout,
    Auxiliary,
}

impl Program {
    pub(super) fn executable(name: &str) -> bool {
        name.as_bytes().last_chunk::<4>().is_some_and(|ext| ext.eq_ignore_ascii_case(b".exe"))
    }

    pub(super) fn auxiliary_path(path: &str) -> bool {
        let (dir, name) = path.rsplit_once(['/', '\\']).unwrap_or(("", path));
        Self::from_parent(name, dir, true) == Self::Auxiliary
    }

    // 'dir' ends at the parent, never contains the filename. Projected name
    // blocks, SQL and the two memory caches use the same classification.
    pub(super) fn from_parent(name: &str, dir: &str, is_exe: bool) -> Self {
        if !is_exe || !Self::executable(name) || name.len() <= 4 {
            return Self::None;
        }
        let mut lowered = String::new();
        let name = super::lower(name, &mut lowered, false);
        let stem = &name[..name.len() - 4];
        if dir.starts_with("//") || dir.starts_with(r"\\")
            || name.contains(['\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}'])
            || ["setup", "updater", "installer", "helper", "uninstall", "crashreporter",
                ".pdf", ".ofd", ".doc", ".docx", ".xlsx", ".txt", ".png", ".jpg", ".zip"]
                .iter().any(|s| stem.ends_with(*s))
            || stem.starts_with("unins0")
        {
            return Self::Auxiliary;
        }
        let mut known = false;
        let mut parent = "";
        for component in dir.split(['/', '\\']).filter(|s| !s.is_empty()) {
            if ["downloads","download","tmp","temp","cache","package cache","windows.old",
                "node_modules","backup","$recycle.bin","下载","缓存","安装包","备份"]
                .iter().any(|p| component.eq_ignore_ascii_case(p))
            {
                return Self::Auxiliary;
            }
            known |= ["program files", "program files (x86)", "programs", "portableapps"]
                .iter().any(|p| component.eq_ignore_ascii_case(p));
            parent = component;
        }
        if known || parent.eq_ignore_ascii_case(stem) || Self::portable_parent(parent, stem) {
            Self::InstalledLayout
        } else {
            Self::Unconfirmed
        }
    }

    // Match e.g. "Telegram Portable-x64.1.0.0/Telegram.exe". Require the
    // whole stem and marker, then only architecture or numeric version parts.
    // This runs after the exclusions above and affects ordering only.
    fn portable_parent(parent: &str, stem: &str) -> bool {
        let Some((base, suffix)) = parent.split_at_checked(stem.len()) else {
            return false;
        };
        if !base.eq_ignore_ascii_case(stem) || !suffix.starts_with([' ', '-', '_']) {
            return false;
        }
        let mut tokens = suffix.split([' ', '-', '_', '.']).filter(|s| !s.is_empty());
        tokens.next().is_some_and(|s| s.eq_ignore_ascii_case("portable"))
            && tokens.all(|s| {
                ["x86", "x64", "arm64"].iter().any(|a| s.eq_ignore_ascii_case(a))
                    || s.bytes().all(|b| b.is_ascii_digit())
            })
    }

    // A path is evidence for ordering only. It can never authorize execution.
    pub(super) fn bonus(self, exact: bool, long_prefix: bool, launched: bool) -> i64 {
        match self {
            Self::Auxiliary => -190,
            Self::None => 0,
            Self::Unconfirmed if !launched => 0,
            _ if exact => 232,
            _ if long_prefix => 42,
            _ => 0,
        }
    }
}

// Shortcuts are eligible only on unfinished, unqualified names. Digits,
// project identifiers, quoted terms and extension searches keep normal order.
pub(super) fn launch_prefix(s: &str) -> bool {
    if s.is_ascii() {
        (1..=4).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphabetic())
    } else {
        (1..=2).contains(&s.chars().count()) && s.chars().all(|c| ('一'..='鿿').contains(&c))
    }
}

pub(super) const RELAUNCH_WINDOW: i64 = 30 * DAY;

// Give a single successful launch a short window. Only repeated use
// earns a longer window, and even a heavily used app eventually ages out.
// The usual time / log-frequency score still orders competing programs.
pub(super) fn recent_launch(now: i64, last: i64, opens: i64) -> bool {
    let ttl = match opens {
        ..=0 => return false,
        1 => 2 * DAY,
        2..=4 => 7 * DAY,
        _ => RELAUNCH_WINDOW,
    };
    last > 0 && last <= now && now.saturating_sub(last) < ttl
}

/// Use the existing opens/last_open counters. One old launch should not
/// permanently beat a new document. Avoid exponential math for unseen rows.
pub(super) fn usage(now: i64, latest: i64, last: i64, opens: i64) -> i64 {
    if last <= 0 {
        return 0;
    }
    let hours = now.saturating_sub(last).max(0) / (DAY / 24);
    let recency = match hours {
        0 => 60,
        1..=5 => 52,
        6..=23 => 44,
        24..=71 => 36,
        72..=167 => 27,
        168..=719 => 16,
        720..=2159 => 8,
        _ => 1,
    };
    let days = hours / 24;
    let frequency = (opens.max(0) as u64 + 1).ilog2().min(7) as i64 * 8;
    let recent_pick = if last == latest { 52 } else { 0 };
    recency + (frequency + recent_pick) * 21 / (21 + days)
}

/// A bounded vote for an actual choice of this exact input. Do not transfer
/// a successful choice of "telegr" to "telegram" or to a different scope.
pub(super) fn preference(mass: f64) -> i64 {
    if !mass.is_finite() || mass <= 0.0 {
        return 0;
    }
    let m = mass.min(32.0);
    (340.0 * m / (m + 2.25)).round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Filters, Ranking, Reader};
    use anyhow::Result;
    use rusqlite::{params, Connection};
    use serde_json::{json, Value};

    fn catalog() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE roots(path TEXT PRIMARY KEY);
            INSERT INTO roots VALUES('E:/');")?;
        crate::init_entries(&db)?;
        crate::schema(&db)?;
        db.execute_batch("INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES
            (1,'E:/','E:/Soft/Telegram/Telegram.exe','Telegram.exe','exe','other',10,1,'',''),
            (2,'E:/','E:/Manual/Telegram.pdf','Telegram.pdf','pdf','pdf',950,1,'',''),
            (3,'E:/','E:/Soft/Telegram','Telegram','','folder',50,1,'',''),
            (4,'E:/','E:/Downloads/Telegram.exe','Telegram.exe','exe','other',980,1,'',''),
            (5,'E:/','E:/管理制度.docx','管理制度.docx','docx','word',20,1,'',''),
            (6,'E:/','E:/项目管理办法.pdf','项目管理办法.pdf','pdf','pdf',10,1,'',''),
            (7,'E:/','E:/软件/微信/微信.EXE','微信.EXE','exe','other',10,1,'',''),
            (8,'E:/','E:/微信.pdf','微信.pdf','pdf','pdf',50,1,'',''),
            (9,'E:/','E:/微信','微信','','folder',60,1,'','');")?;
        db.execute("UPDATE entries SET opens=99,last_open=? WHERE id=2",
            [crate::Query::parse("")?.now])?;
        Ok(db)
    }

    fn rank(r: &mut Reader, q: &str, votes: Preferences, apps: bool) -> Result<Value> {
        r.ranked_with_preferences(q, Filters::default(), 9, 0, Ranking::Smart, apps,
            |_, _| Ok(votes), |_, _| Ok(vec![]))
    }

    #[test]
    fn paired_comparison_matches_plain_ranking_without_changing_results() -> Result<()> {
        let mut r=Reader::new(catalog()?);
        let plain=rank(&mut r,"管理",Preferences::new(),false)?;
        let id=plain["items"][1]["id"].as_i64().unwrap();
        let votes=Preferences::from([(id,20.)]);
        let active=rank(&mut r,"管理",votes.clone(),false)?;
        let measured=r.ranked_with_comparison("管理",Filters::default(),9,0,Ranking::Smart,
            false,true,true,|_,_| Ok(votes),|_,_| Ok(vec![]))?;
        assert_eq!(measured["items"][0]["id"],id);
        assert_eq!(measured["items"][0]["choiceBase"],2);
        assert_eq!(measured["items"][0]["choiceSeen"],1);
        for i in 0..2 {
            assert_eq!(active["items"][i]["id"],measured["items"][i]["id"]);
            assert!(active["items"][i].get("choiceBase").is_none());
        }
        Ok(())
    }

    #[test]
    fn portable_layout_ranks_the_main_program_without_overriding_file_intent() -> Result<()> {
        let db = catalog()?;
        db.execute_batch("DELETE FROM entries;
            INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials) VALUES
            (1,'E:/','E:/DemoApps/Telegram Portable-x64.1.0.0/Telegram.exe','Telegram.exe','exe','other',10,1,'',''),
            (2,'E:/','E:/Manual/Telegram.docx','Telegram.docx','docx','word',950,1,'',''),
            (3,'E:/','E:/Windows/Telegram.cmd','Telegram.cmd','cmd','other',980,1,'','');")?;
        let mut r = Reader::new(db);
        for q in ["tele", "telegram"] {
            assert_eq!(rank(&mut r, q, Preferences::new(), true)?["items"][0]["id"], 1);
        }
        assert_eq!(rank(&mut r, "telegram.docx", Preferences::new(), true)?["items"][0]["id"], 2);
        assert_eq!(rank(&mut r, "tele", Preferences::from([(2, 4.0)]), true)?["items"][0]["id"], 2);
        for dir in ["Telegram Portable Backup", "Telegram Portable-setup", "Telegram2 Portable", "Telegram Portable Tools"] {
            assert_eq!(Program::from_parent("Telegram.exe", dir, true), Program::Unconfirmed);
        }
        for dir in ["Downloads/Telegram Portable", "backup/Telegram Portable-x64"] {
            assert_eq!(Program::from_parent("Telegram.exe", dir, true), Program::Auxiliary);
        }
        Ok(())
    }

    #[test]
    fn distinguish_application_name_explicit_filename_and_learned_prefix() -> Result<()> {
        let mut r = Reader::new(catalog()?);
        let empty = Preferences::new;
        let first = rank(&mut r, "telegram", empty(), true)?;
        assert_eq!(first["total"], 4);
        assert_eq!(first["items"][0]["id"], 1);
        assert_eq!(rank(&mut r, "telegram.pdf", empty(), true)?["items"][0]["id"], 2);
        assert_eq!(rank(&mut r, "telegram", empty(), false)?["items"][0]["id"], 2);
        assert_eq!(rank(&mut r, "telegr", Preferences::from([(3, 4.0)]), true)?["items"][0]["id"], 3);
        assert_eq!(rank(&mut r, "telegram", Preferences::from([(2, 8.0)]), true)?["items"][0]["id"], 2);
        assert_eq!(rank(&mut r, "管理", empty(), true)?["items"][0]["id"], 5);
        assert_eq!(rank(&mut r, "管理", Preferences::from([(6, 6.0)]), true)?["items"][0]["id"], 6);
        let limited = r.ranked_with_preferences("telegram", Filters {ext:"pdf", ..Filters::default()},
            5,0,Ranking::Smart,true,|_,_| panic!("filtered history"), |_,_| panic!("filtered apps"))?;
        assert_eq!(limited["total"], 1);
        assert_eq!(limited["items"][0]["id"], 2);
        Ok(())
    }

    #[test]
    fn recent_is_chronological_even_for_other_rankings() -> Result<()> {
        let db = catalog()?;
        let now = crate::Query::parse("")?.now;
        db.execute("UPDATE entries SET opens=1,last_open=? WHERE id=3",[now+1])?;
        let r = Reader::new(db);
        for mode in [Ranking::Smart,Ranking::Docs,Ranking::Apps,Ranking::Frequent,Ranking::Rare] {
            let recent = r.recent(4, 0, mode, |_| Ok(vec![]))?;
            assert_eq!(recent["total"], 2);
            assert_eq!(recent["items"][0]["id"], 3);
        }
        Ok(())
    }

    #[test]
    fn app_preference_follows_stable_id_across_reordering() -> Result<()> {
        let mut r = Reader::new(catalog()?);
        let row = |id: i64| (990, json!({"id":id,"launchId":id.to_string(),
            "path":format!("C:/Program Files/{id}/work.exe"),"name":"work","kind":"app"}),0,0);
        for pair in [vec![row(-310),row(-11)],vec![row(-11),row(-310)]] {
            let result = r.ranked_with_preferences("work",Filters::default(),2,0,Ranking::Smart,true,
                |_,_| Ok(Preferences::from([(-11, 3.0)])),|_,_| Ok(pair))?;
            assert_eq!(result["items"][0]["id"],-11);
        }
        Ok(())
    }

    #[test]
    fn direct_refinement_compact_and_packed_paths_agree() -> Result<()> {
        let mut db = catalog()?;
        let expected = crate::find(&db, "微信", "", "", 9, 0)?;
        assert_eq!(expected["items"][0]["id"],7);
        for i in 0..140 {
            db.execute("INSERT INTO entries(root,path,name,ext,kind,mt,sz,pinyin,initials)
                VALUES('E:/',?1,?1,'txt','text',0,1,'','')",params![format!("other{i}.txt")])?;
        }
        let mut r = Reader::new(db);
        for q in ["微信","微信","other","微信"] {
            let page = r.find(q,"","",9,0)?;
            if q == "微信" { assert_eq!(page,expected); }
        }
        db = r.db;
        db.execute_batch("INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
            VALUES(18000,'E:/','E:/end.txt','end.txt','txt','text',1,1,'','')")?;
        crate::compact(&mut db, &std::sync::atomic::AtomicBool::new(false))?;
        let mut r = Reader::new(db);
        assert_eq!(r.find("微信","","",9,0)?,expected);
        assert_eq!(r.find("telegram","","",9,0)?["items"][0]["id"],1);
        Ok(())
    }
}

#[cfg(test)]
mod shortcuts;
