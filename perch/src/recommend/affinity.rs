//! Locally bounded, time-aware choices. These numbers can boost matching rows only.
//! A digest is not an authorization token and is never used to launch a target.
use super::*;
use sha2::{Digest, Sha256};

const DAY: i64 = 86_400_000_000_000;
const TTL: i64 = 180 * DAY;
const PER_QUERY: usize = 8;
const LIMIT: usize = 4096;

pub(super) fn normalize(q: &str) -> Option<String> {
    // Keep in sync with plainRankQuery in both windows. Skip commands,
    // filters, URLs, addresses, explicit filenames, paths and number strings.
    if q.len() > 400 {
        return None;
    }
    let q = q.trim();
    if q.chars().count() > 100
        || !q.chars().any(char::is_alphabetic)
        || !q
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
    {
        return None;
    }
    Some(
        q.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase(),
    )
}

pub(super) fn term(v: &Value) -> Option<&str> {
    let q = v["rankQuery"].as_str()?;
    if private_usage(v)
        || v["reveal"] == true
        || !v["mode"].is_null() && v["mode"] != "file"
        || days(v) > 0
        || !names::Filters::parse(v).ok()?.empty()
    {
        return None;
    }
    Some(q)
}

const BURST: i64 = 90_000_000_000;
const SWITCH: i64 = 14 * DAY;
const CONFIDENT: f64 = 1.65;
// A fortnight of regular work corresponds to roughly ten effective
// choices. Keep the fallback off for short, frequently switching sessions.
const ESTABLISHED: f64 = 10.;
const PREFIX_FANOUT: usize = 32;
type Digest32 = [u8; 32];

fn salt(db: &Connection, create: bool) -> Result<Option<Vec<u8>>> {
    let current: Option<Vec<u8>> = db
        .prepare_cached("SELECT salt FROM rank_salt WHERE singleton=1")?
        .query_row([], |r| r.get(0))
        .optional()?;
    match current {
        Some(s) if s.len() == 32 => Ok(Some(s)),
        None if create => {
            let mut bytes = vec![0u8; 32];
            getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("无法初始化本机推荐"))?;
            db.execute("INSERT INTO rank_salt VALUES(1,?)", [&bytes])?;
            Ok(Some(bytes))
        }
        _ => Ok(None),
    }
}

// Keep the previous exact key unchanged, even when upgrading a large profile.
// Prefixes have their own domain. Salted digests are not encryption.
fn digest(salt: &[u8], norm: &str, prefix: bool) -> Digest32 {
    let domain: &[u8] = if prefix {
        b"Perch/rank-prefix/v1"
    } else {
        b"Perch/rank/v1"
    };
    Sha256::new()
        .chain_update(domain)
        .chain_update(salt)
        .chain_update(norm.as_bytes())
        .finalize()
        .into()
}
fn decay(mass: f64, last: i64, stamp: i64) -> f64 {
    let age = stamp.saturating_sub(last).max(0);
    if age >= TTL {
        return 0.0;
    }
    mass * (-(age as f64) / (28 * DAY) as f64).exp2()
}

// Context is deliberately shorter lived than the 28-day exact memory.
// Office schedules and project hours change independently of file affinity.
fn context_decay(mass: f64, last: i64, stamp: i64) -> f64 {
    let age = stamp.saturating_sub(last).max(0);
    if age >= TTL {
        return 0.0;
    }
    mass * (-(age as f64) / (7 * DAY) as f64).exp2()
}
fn daytime(_stamp: i64) -> bool {
    #[cfg(windows)]
    let hour = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wHour;
    // The non-Windows test harness is deterministic across host time zones.
    #[cfg(not(windows))]
    let hour = _stamp.rem_euclid(DAY) / (DAY / 24);
    (8..18).contains(&hour)
}

fn prefix_ok(norm: &str) -> bool {
    if norm.is_ascii() {
        norm.len() >= 4
            && norm.bytes().all(|b| b.is_ascii_alphanumeric())
            && norm.bytes().any(|b| b.is_ascii_alphabetic())
    } else {
        norm.chars().count() >= 2
            && norm.chars().all(char::is_alphanumeric)
            && norm
                .chars()
                .filter(|c| ('一'..='鿿').contains(c))
                .take(2)
                .count()
                == 2
    }
}

// A shorter, unfinished query may borrow a weak signal from a few slightly
// longer successful inputs. Never infer in reverse or expand the result set.
fn prefix_match(
    db: &Connection,
    salt: &[u8],
    norm: &str,
    stamp: i64,
) -> Result<names::Preferences> {
    let mut hits = names::Preferences::default();
    if !prefix_ok(norm) {
        return Ok(hits);
    }
    let key = digest(salt, norm, true);
    let mut st = db.prepare_cached(
        "SELECT x.target,p.mass,p.last_open FROM rank_prefix x
         JOIN rank_preferences p ON p.digest=x.digest AND p.target=x.target
         WHERE x.prefix=? LIMIT ?",
    )?;
    let mut rows = st.query(params![&key[..], PREFIX_FANOUT + 1])?;
    let mut n = 0;
    let mut votes = HashMap::<i64, (f64, f64)>::new();
    let mut total = 0.;
    while let Some(row) = rows.next()? {
        n += 1;
        if n > PREFIX_FANOUT {
            return Ok(hits);
        }
        let last: i64 = row.get(2)?;
        if last > stamp { continue; }
        let score = decay(row.get(1)?, last, stamp);
        if !(0.0..=32.).contains(&score) {
            continue;
        }
        let entry = votes.entry(row.get(0)?).or_default();
        entry.0 += score;
        entry.1 = entry.1.max(score);
        total += score;
    }
    for (target, (sum, peak)) in votes {
        // Require repeated use of at least one single query. Many unique
        // unrelated suffixes under a common prefix cannot manufacture trust.
        if peak >= CONFIDENT && sum >= 0.70 * total {
            hits.insert(target, (0.25 + peak * 0.08).min(0.55));
        }
    }
    Ok(hits)
}

#[derive(Default)]
struct Choice {
    winner: Option<i64>,
    top: f64,
    next: f64,
}
impl Choice {
    fn observe(&mut self, id: i64, weight: f64) {
        if weight > self.top {
            self.winner = Some(id);
            self.next = self.top;
            self.top = weight;
        } else {
            self.next = self.next.max(weight)
        }
    }
    fn trusted(&self) -> Option<i64> {
        self.winner
            .filter(|_| self.top >= CONFIDENT && self.top >= 1.5 * self.next)
    }
}

pub(super) fn lookup(db: &Connection, q: &str, stamp: i64) -> Result<names::Preferences> {
    lookup_at(db, q, stamp, daytime(stamp))
}
fn lookup_at(db: &Connection, q: &str, stamp: i64, day: bool) -> Result<names::Preferences> {
    let mut hits = names::Preferences::default();
    let Some(norm) = normalize(q) else {
        return Ok(hits);
    };
    let Some(salt) = salt(db, false)? else {
        return Ok(hits);
    };
    let key = digest(&salt, &norm, false);
    // One bounded read for both history and context. Old databases may have
    // exact weights but no time-of-day record. Never scan other queries.
    let mut stmt = db.prepare_cached(
        "SELECT p.target,p.mass,p.last_open,m.daytime,m.evening,m.consecutive
         FROM rank_preferences p LEFT JOIN rank_memory m
         ON p.digest=m.digest AND p.target=m.target WHERE p.digest=?
         ORDER BY p.last_open DESC,p.target LIMIT ?",
    )?;
    let mut rows = stmt.query(params![&key[..], PER_QUERY])?;
    let mut context = Vec::with_capacity(PER_QUERY);
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let last = row.get(2)?;
        if last > stamp { continue; }
        let mass = decay(row.get(1)?, last, stamp);
        if mass > 0.0 && mass <= 32.0 {
            hits.insert(id, mass);
            let channel = |col: usize| -> Result<f64> {
                let m = row.get::<_, Option<f64>>(col)?.unwrap_or_default();
                Ok(context_decay(m.clamp(0., 32.), last, stamp))
            };
            let run = row.get::<_, Option<i64>>(5)?.unwrap_or_default().clamp(0,8);
            context.push((id, last, channel(3)?, channel(4)?, run));
        }
    }
    if hits.is_empty() {
        return prefix_match(db, &salt, &norm, stamp);
    }
    if hits.len() < 2 {
        return Ok(hits);
    }
    let mut recent = None;
    let mut recent_in_slot = None;
    let strongest = hits.values().copied().fold(0.0, f64::max);
    // Prefer ordinary recency across many unrelated results. Only protect
    // a project while that target and the incumbent explain most choices.
    let total: f64 = context.iter().map(|c| hits[&c.0]).sum();
    let project = |weight: f64| {
        strongest >= ESTABLISHED && weight < strongest && strongest + weight >= 0.8 * total
    };
    // A broad term with no dominant target is a poor shortcut. Do not
    // turn two accidental choices into a hard switch across many projects.
    let diffuse = hits.len() >= 3 && strongest * 2.0 < total;
    let mut daytime = Choice::default();
    let mut evening = Choice::default();
    // Preserve an established project across one reference lookup. A second
    // distinct choice ends this grace period; it never changes stored counts.
    // A trusted time-of-day choice still wins, and old observations expire.
    for (pos, &(id, last, work, off, run)) in context.iter().enumerate() {
        let mass = hits[&id];
        let slot = if day { work } else { off };
        let votes_needed = if diffuse || strongest > 2.0 * mass { 3 } else { 2 };
        let age = stamp.saturating_sub(last);
        if pos == 0 && mass >= CONFIDENT && (0..=SWITCH).contains(&age) && run >= votes_needed {
            recent = Some(id);
            if run >= 3 && slot >= CONFIDENT {
                recent_in_slot = Some(id);
            }
        } else if pos == 1 && recent.is_none() && context[0].4 == 1
            && context[0].1 > last && context[0].1 <= stamp
            // Only protect a change away from a *long* habit. In a
            // back-and-forth session the most recent action is informative.
            && project(mass)
            && run >= 4 && slot >= 2.5 && (0..=7 * DAY).contains(&age)
        {
            recent = Some(id);
        }
        daytime.observe(id, work);
        evening.observe(id, off);
    }
    let choice = match (daytime.trusted(), evening.trusted()) {
        (Some(a), Some(b)) if a != b => recent_in_slot.or(Some(if day { a } else { b })),
        _ => {
            // After a brief consultation the user can resume a recent
            // project without having to repeat the same three choices.
            let active = if day { &daytime } else { &evening };
            let last = context[0];
            let resumed = active.trusted().filter(|id| {
                *id == last.0 && project(hits[id])
                    && active.top >= 4. && last.4 >= 2
                    && (0..=7 * DAY).contains(&stamp.saturating_sub(last.1))
            });
            recent.or(resumed)
        }
    };
    if let Some(winner) = choice {
        for (id, mass) in hits.iter_mut() {
            *mass = if *id == winner {
                (*mass + 4.).min(32.)
            } else {
                mass.min(1.4)
            };
        }
    }
    Ok(hits)
}

pub(super) fn record(
    tx: &rusqlite::Transaction<'_>,
    q: &str,
    target: i64,
    launch: Option<&str>,
    stamp: i64,
) -> Result<()> {
    // Recommendation training is optional. A failure must not leave half
    // a learned record or make an already successful launch look unsuccessful.
    tx.execute_batch("SAVEPOINT remember_choice")?;
    let update = record_at(tx, q, target, launch, stamp, daytime(stamp));
    if update.is_err() {
        tx.execute_batch("ROLLBACK TO remember_choice")?;
    }
    tx.execute_batch("RELEASE remember_choice")?;
    update
}

fn record_at(
    tx: &rusqlite::Transaction<'_>,
    q: &str,
    target: i64,
    launch: Option<&str>,
    stamp: i64,
    day: bool,
) -> Result<()> {
    let Some(norm) = normalize(q) else {
        return Ok(());
    };
    let Some(salt) = salt(tx, true)? else {
        return Ok(());
    };
    let key = digest(&salt, &norm, false);
    let previous: Option<(f64,i64,f64,f64,i64)>=tx.query_row(
        "SELECT p.mass,p.last_open,coalesce(m.daytime,0),coalesce(m.evening,0),coalesce(m.consecutive,0)
         FROM rank_preferences p LEFT JOIN rank_memory m ON p.digest=m.digest AND p.target=m.target
         WHERE p.digest=? AND p.target=?",
         params![&key[..],target],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))
    ).optional()?;
    let (mut mass, last, mut days, mut nights, run) = previous.unwrap_or_default();
    let age = stamp.saturating_sub(last);
    if previous.is_some() && age < BURST {
        return Ok(());
    }
    let repeat = if run > 0 && (BURST..=SWITCH).contains(&age) {
        tx.query_row("SELECT target FROM rank_preferences WHERE digest=? ORDER BY last_open DESC,target LIMIT 1",
            [&key[..]],|r|r.get::<_,i64>(0))?==target
    } else {
        false
    };
    let run = if repeat { run.saturating_add(1).min(8) } else { 1 };
    mass = decay(mass, last, stamp);
    days = (context_decay(days, last, stamp) + f64::from(day)).min(32.);
    nights = (context_decay(nights, last, stamp) + f64::from(!day)).min(32.);
    let entry = (target > 0).then_some(target);
    tx.execute(
        "INSERT INTO rank_preferences(digest,target,entry,launch,mass,last_open)
         VALUES(?,?,?,?,?,?)
         ON CONFLICT(digest,target) DO UPDATE SET
         mass=excluded.mass,last_open=excluded.last_open,launch=excluded.launch",
        params![
            &key[..],
            target,
            entry,
            launch,
            (mass + 1.0).min(32.0),
            stamp
        ],
    )?;
    tx.execute(
        "INSERT INTO rank_memory(digest,target,daytime,evening,consecutive)
         VALUES(?,?,?,?,?) ON CONFLICT(digest,target) DO UPDATE SET
         daytime=excluded.daytime,evening=excluded.evening,consecutive=excluded.consecutive",
        params![&key[..], target, days, nights, run],
    )?;
    if prefix_ok(&norm) {
        for (end, _) in norm.char_indices().rev().take(3) {
            let short = &norm[..end];
            if !prefix_ok(short) {
                break;
            }
            let prefix = digest(&salt, short, true);
            tx.execute(
                "INSERT OR IGNORE INTO rank_prefix(prefix,digest,target) VALUES(?,?,?)",
                params![&prefix[..], &key[..], target],
            )?;
        }
    }
    tx.execute(
        "DELETE FROM rank_preferences WHERE digest=?1 AND target IN (
           SELECT target FROM rank_preferences WHERE digest=?1
           ORDER BY last_open DESC,target LIMIT -1 OFFSET ?2)",
        params![&key[..], PER_QUERY],
    )?;
    tx.execute(
        "DELETE FROM rank_preferences WHERE last_open<=?",
        [stamp.saturating_sub(TTL)],
    )?;
    let count: usize = tx.query_row("SELECT count(*) FROM rank_preferences", [], |r| r.get(0))?;
    if count > LIMIT {
        tx.execute(
            "DELETE FROM rank_preferences WHERE (digest,target) IN (
             SELECT digest,target FROM rank_preferences ORDER BY last_open DESC LIMIT -1 OFFSET ?)",
            [LIMIT],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_terms_only() {
        assert_eq!(
            normalize("  报告  Q4-2025 ").as_deref(),
            Some("报告 q4-2025")
        );
        for q in [
            "",
            "12345",
            "report.docx",
            "ext:txt",
            "a@b",
            "a/b",
            "x\ny",
            r"C:\Users",
        ] {
            assert!(normalize(q).is_none(), "{q}");
        }
        assert!(normalize(&"财".repeat(101)).is_none());
        for v in [
            json!({"rankQuery":"a","root":"docs"}),
            json!({"rankQuery":"a","ext":"md"}),
            json!({"rankQuery":"a","mode":"keyword"}),
            json!({"rankQuery":"a","reveal":true}),
            json!({"rankQuery":42}),
        ] {
            assert!(term(&v).is_none());
        }
    }

    #[test]
    fn upgrade_bounded_memory_and_root_lifetime() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        store::init(&db)?;
        db.execute_batch(
            "INSERT INTO roots(path) VALUES('docs');
             DROP TABLE rank_preferences;
             DROP TABLE rank_salt;",
        )?;
        for id in 1..=9 {
            db.execute(
                "INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
                 VALUES(?1,'docs','docs/'||?1,'test','txt','text',1,1,'','')",
                [id],
            )?;
        }
        // A profile created before affinity tracking needs no rebuild.
        store::init(&db)?;
        assert!(lookup(&db, "draft", DAY)?.is_empty());
        assert!(!db.prepare("SELECT 1 FROM rank_salt")?.exists([])?);
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for id in 1..=9 {
            record(&tx, "draft", id, None, DAY + id)?;
        }
        tx.commit()?;
        let hits = lookup(&db, "DRAFT", DAY + 9)?;
        assert_eq!(hits.len(), 8);
        assert!(!hits.contains_key(&1));
        assert_eq!(hits[&9], 1.0);
        assert_eq!(lookup(&db, "draft", 29 * DAY + 9)?[&9], 0.5);
        assert!(lookup(&db, "draft", DAY + 9 + TTL)?.is_empty());
        assert!(lookup(&db, "draf", DAY + 9)?.is_empty());
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        record(&tx, "draft", 9, None, 29 * DAY + 9)?;
        tx.commit()?;
        assert_eq!(lookup(&db, "draft", 29 * DAY + 9)?[&9], 1.5);
        db.execute("DELETE FROM roots WHERE path='docs'", [])?;
        assert!(!db.prepare("SELECT 1 FROM rank_preferences")?.exists([])?);
        Ok(())
    }
}

#[cfg(test)]
mod replay;

#[cfg(test)]
mod memory_tests;

#[cfg(test)]
mod scene51;
