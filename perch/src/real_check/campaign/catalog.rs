//! Run paired phrase, short and two-character probes against the user's current keyword index.
//! Never issue on-demand reads outside the picker, write history, use embeddings
//! or save competing content. Record ranks only, never row IDs or tokens.
use super::*;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Lane {
    queries: u64,
    top1: u64,
    top5: u64,
    top10: u64,
    top20: u64,
    top50: u64,
    top80: u64,
    folded: u64,
    outside: u64,
    cutoff: u64,
    batch_top5: u64,
    displaced: u64,
    improved: u64,
    stale: u64,
    timeouts: u64,
    errors: u64,
    preempted: u64,
    p50_us: u64,
    p95_us: u64,
    scan_queries: u64,
    scan_timeouts: u64,
    over100: u64,
    over500: u64,
    over1000: u64,
    timeout_before_search: u64,
    ascii_timeouts: u64,
    mixed_timeouts: u64,
    unicode_timeouts: u64,
    // Trials count completed + timed out pairs. Stale sources, reader
    // errors and foreground interruptions are tallied separately.
    ascii_trials: u64,
    mixed_trials: u64,
    unicode_trials: u64,
    scan_trials: u64,
    group_top5: u64,
    outside_under_limit: u64,
    p99_us: u64,
    query_us: u64,
    candidate_us: u64,
    validation_us: u64,
    timeout_us: u64,
    retries: u64,
    #[serde(skip)]
    times: Histogram,
}

impl Lane {
    fn trial(&mut self, q: &str, scan: bool, timed_out: bool) {
        self.scan_trials += u64::from(scan);
        self.scan_queries += u64::from(scan && !timed_out);
        self.scan_timeouts += u64::from(scan && timed_out);
        let timeout = u64::from(timed_out);
        self.timeouts += timeout;
        if q.is_ascii() {
            self.ascii_trials += 1;
            self.ascii_timeouts += timeout;
        } else if q.chars().any(|c| c.is_ascii_alphanumeric()) {
            self.mixed_trials += 1;
            self.mixed_timeouts += timeout;
        } else {
            self.unicode_trials += 1;
            self.unicode_timeouts += timeout;
        }
    }
    fn record(&mut self, hits: &[(i64, bool)], target: i64, local: bool, elapsed: u64) {
        self.queries += 1;
        self.times.record(elapsed);
        self.query_us += elapsed;
        // Use only the group identity resolved by the production query.
        // With duplicate grouping disabled this reduces to exact file rank.
        self.group_top5 += u64::from(hits.iter().take(5).any(|&(id, same)| id == target || same));
        self.over100 += u64::from(elapsed >= 100_000);
        self.over500 += u64::from(elapsed >= 500_000);
        self.over1000 += u64::from(elapsed >= 1_000_000);
        self.batch_top5 += u64::from(local);
        let rank = hits.iter().position(|(id, _)| *id == target).map(|i| i + 1);
        if let Some(r) = rank {
            self.top1 += u64::from(r == 1);
            self.top5 += u64::from(r <= 5);
            self.top10 += u64::from(r <= 10);
            self.top20 += u64::from(r <= 20);
            self.top50 += u64::from(r <= 50);
            self.top80 += 1;
        } else if hits.iter().any(|h| h.1) {
            self.folded += 1;
        } else {
            self.outside += 1;
            self.cutoff += u64::from(hits.len() >= 80);
            self.outside_under_limit += u64::from(hits.len() < 80);
        }
        let global = rank.is_some_and(|r| r <= 5);
        self.displaced += u64::from(local && !global);
        self.improved += u64::from(!local && global);
    }
    fn percentiles(&mut self) {
        self.p50_us = self.times.pct(50);
        self.p95_us = self.times.pct(95);
        self.p99_us = self.times.pct(99);
    }
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Phrase,
    Short,
    Han,
    Ascii,
    Code,
}

/// One eligible document in 16 for each category, starting with the first.
/// Work on sampled excerpts only. Never join across excerpt boundaries or
/// across separators. Do not let abundant numeric pairs crowd out codes.
fn pairs(parts: &[String]) -> [Option<String>; 3] {
    let mut found = [None, None, None];
    let han = |c: char| matches!(c,'㐀'..='䶿'|'一'..='鿿');
    for part in parts {
        for (a, b) in part.chars().zip(part.chars().skip(1)) {
            let k = if han(a) && han(b) {
                0
            } else if a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric() {
                if a.is_ascii_digit() == b.is_ascii_digit() {
                    1
                } else {
                    2
                }
            } else {
                continue;
            };
            if found[k].is_none() {
                found[k] = Some(String::from_iter([a, b]));
                if found.iter().all(Option::is_some) {
                    return found;
                }
            }
        }
    }
    found
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Catalog {
    docs: u64,
    // 0 not requested, 1 known, 2 yielded, 3 timed out, 4 failed.
    count_status: u64,
    count_attempts: u64,
    #[serde(skip)]
    count_at: Option<Instant>,
    phrase: Lane,
    short: Lane,
    pair_han: Lane,
    pair_ascii: Lane,
    pair_code: Lane,
    han_eligible: u64,
    ascii_eligible: u64,
    code_eligible: u64,
    pub(super) index_version: u64,
}

// The timeout is cooperative. The hook belongs to this private reader only.
struct Reset<'a>(&'a Connection);
impl Drop for Reset<'_> {
    fn drop(&mut self) {
        self.0.progress_handler(0, None::<fn() -> bool>);
    }
}
fn protected<T>(
    db: &Connection,
    g: &Gate<'_>,
    code: Arc<AtomicUsize>,
    f: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let fg = g.a.foreground.clone();
    let scope = g.a.scope_epoch.clone();
    let expected = g.epoch;
    let s = g.s.clone();
    let start = Instant::now();
    db.progress_handler(
        8192,
        Some(move || {
            let reason = if s.cancel.load(SeqCst)
                || s.paused.load(SeqCst)
                || fg.should_yield()
                || scope.load(SeqCst) != expected
            {
                1
            } else if start.elapsed() >= Duration::from_millis(1500) {
                2
            } else {
                0
            };
            if reason != 0 {
                code.store(reason, SeqCst);
            }
            reason != 0
        }),
    );
    let _reset = Reset(db);
    f()
}

impl Catalog {
    pub(super) fn sample_pairs(&mut self, parts: &[String]) -> Vec<(Kind, String)> {
        let mut out = Vec::with_capacity(3);
        for (needle, (kind, count)) in pairs(parts).into_iter().zip([
            (Kind::Han, &mut self.han_eligible),
            (Kind::Ascii, &mut self.ascii_eligible),
            (Kind::Code, &mut self.code_eligible),
        ]) {
            if let Some(q) = needle {
                *count += 1;
                if *count % 16 == 1 {
                    out.push((kind, q));
                }
            }
        }
        out
    }
    pub(super) fn snapshot(&mut self) -> Value {
        self.phrase.percentiles();
        self.short.percentiles();
        self.pair_han.percentiles();
        self.pair_ascii.percentiles();
        self.pair_code.percentiles();
        json!(self)
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check(
        &mut self,
        g: &Gate<'_>,
        db: &Connection,
        folder: &Path,
        p: &Probe,
        q: &str,
        kind: Kind,
        local: bool,
    ) -> Result<()> {
        if !p.from_index {
            return Ok(());
        }
        g.admit()?;
        // The count is metadata. Avoid retry storms on a busy index, but
        // allow one later retry if the initial snapshot was interrupted.
        if self.count_status != 1
            && self.count_attempts < 2
            && self
                .count_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
        {
            self.count_attempts += 1;
            let code = Arc::<AtomicUsize>::default();
            let count = protected(db, g, code.clone(), || {
                Ok(db.query_row(
                    "SELECT count(*) FROM current_docs WHERE n>0 AND err=''",
                    [],
                    |r| r.get::<_, u64>(0),
                )?)
            });
            self.count_at = Some(Instant::now());
            self.count_status = match (code.load(SeqCst), count) {
                (1, _) => 2,
                (2, _) => 3,
                (_, Ok(n)) => {
                    self.docs = n;
                    1
                }
                _ => 4,
            };
        }
        let lane = match kind {
            Kind::Phrase => &mut self.phrase,
            Kind::Short => &mut self.short,
            Kind::Han => &mut self.pair_han,
            Kind::Ascii => &mut self.pair_ascii,
            Kind::Code => &mut self.pair_code,
        };
        let scan = search::needs_literal_scan(db, q);
        let source = &p.source;
        let mut retries = 0;
        loop {
            g.admit()?;
            let code = Arc::<AtomicUsize>::default();
            let mut searching = false;
            let started = Instant::now();
            let result = protected(db, g, code.clone(), || {
                let tx = db.unchecked_transaction()?;
                if source.pin().is_err()
                    || cached(&tx, folder, &source.path, source.stamp)
                        != Some((source.id, source.count))
                {
                    return Ok(None);
                }
                let squash = if g.a.pending_settings.load(SeqCst) {
                    g.a.settings.lock().unwrap().squash_duplicates
                } else {
                    store::pref::<Settings>(&tx, "settings")?.squash_duplicates
                };
                let start = Instant::now();
                searching = true;
                let mut candidate = 0;
                let hits = search::keyword_ids_timed(&tx, q, squash, source.id, &mut candidate)?;
                let elapsed = us(start.elapsed());
                Ok(Some((hits, elapsed, candidate)))
            });
            ensure!(!g.stop(), STOPPED);
            match code.load(SeqCst) {
                1 if retries < 2 => {
                    retries += 1;
                    lane.retries += 1;
                    continue;
                }
                1 => lane.preempted += 1,
                2 => {
                    lane.trial(q, scan, true);
                    lane.timeout_before_search += u64::from(!searching);
                    lane.timeout_us += us(started.elapsed());
                }
                _ => match result {
                    Ok(Some((hits, t, candidate))) => {
                        lane.candidate_us += candidate;
                        lane.trial(q, scan, false);
                        lane.validation_us += us(started.elapsed()).saturating_sub(t);
                        lane.record(&hits, source.id, local, t)
                    }
                    Ok(None) => lane.stale += 1,
                    Err(_) => lane.errors += 1,
                },
            }
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_budgets_for_han_ascii_and_codes() {
        let mut c = Catalog::default();
        assert!(c.sample_pairs(&["单A".into(), "3字".into()]).is_empty());
        assert_eq!(
            pairs(&["D9-7z-编号-xy".into()]),
            [Some("编号".into()), Some("xy".into()), Some("D9".into())]
        );
        assert_eq!(pairs(&["9g".into()])[2].as_deref(), Some("9g"));
        let mut n = 0;
        for _ in 0..1600 {
            n += c.sample_pairs(&["归档".into(), "A3-91".into()]).len();
        }
        assert_eq!(n, 300);
        assert_eq!(c.sample_pairs(&["91".into()]).len(), 1);
        assert_eq!(c.sample_pairs(&["91".into()]).len(), 0);
        assert_eq!(c.sample_pairs(&["A9".into()]).len(), 1);
    }

    #[test]
    fn rank_boundaries_and_duplicate_collapsing_are_distinct() {
        let mut l = Lane::default();
        let mut hits = (1..=80).map(|id| (id, false)).collect::<Vec<_>>();
        for target in [1, 5, 6, 10, 11, 20, 21, 50, 51, 80, 81] {
            l.record(&hits, target, true, target as u64);
        }
        hits[0].1 = true;
        l.record(&hits, 82, false, 80);
        l.record(&[], 83, false, 80);
        l.record(&hits, 1, false, 80);
        assert_eq!(
            [l.top1, l.top5, l.top10, l.top20, l.top50, l.top80],
            [2, 3, 5, 7, 9, 11]
        );
        assert_eq!(
            [l.folded, l.outside, l.cutoff, l.displaced, l.improved],
            [1, 2, 1, 9, 1]
        );
        assert_eq!(l.queries, l.top80 + l.folded + l.outside);
        assert_eq!(l.outside_under_limit, 1);
        assert_eq!(l.group_top5, 4);
        l.percentiles();
        assert!(l.p95_us <= l.p99_us);
    }

    #[test]
    fn trials_separate_timeouts_and_no_scan_successes() {
        let mut l = Lane::default();
        for _ in 0..1000 {
            l.trial("abc1", true, true);
            l.trial("安全事项", false, false);
            l.trial("电力X", false, true);
            l.trial("电力X", false, false);
        }
        assert_eq!(
            (l.scan_trials, l.scan_queries, l.scan_timeouts),
            (1000, 0, 1000)
        );
        assert_eq!(
            (l.ascii_trials, l.mixed_trials, l.unicode_trials),
            (1000, 2000, 1000)
        );
        assert_eq!(
            (l.ascii_timeouts, l.mixed_timeouts, l.unicode_timeouts),
            (1000, 1000, 0)
        );
    }
}
