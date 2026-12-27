//! Local state of the existing scanner. A short interactive burst can fit
//! entirely between two one-second system samples. Shape only the *next*
//! piece of background work, without mutating the shared model thread count.
use super::*;

#[derive(Default)]
pub(crate) struct Window {
    interaction: Option<Instant>,
    search_active: Option<Instant>,
}

pub(crate) struct Budget {
    pub files: usize,
    pub quantum: Duration,
    pub rest: Duration,
    pub vectors: usize,
    pub defer_vectors: bool,
}

impl Window {
    pub fn observe(&mut self, app: &App) {
        self.mark(
            Instant::now(),
            app.searching.load(SeqCst) > 0 || app.foreground.recent(),
            app.searching.load(SeqCst) > 0,
        );
    }

    fn mark(&mut self, now: Instant, foreground: bool, search_active: bool) {
        if foreground {
            self.interaction = Some(now);
        }
        if search_active {
            self.search_active = Some(now);
        }
    }

    pub fn next(&mut self, app: &App) -> Budget {
        let (auto, plan, ..) = app.load_plan();
        let now = Instant::now();
        let recent = app.searching.load(SeqCst) > 0 || app.foreground.recent();
        let search_active = app.searching.load(SeqCst) > 0;
        self.mark(now, recent, search_active);
        self.at(now, auto, plan, recent, search_active)
    }

    fn at(
        &self,
        now: Instant,
        auto: bool,
        plan: Plan,
        recent: bool,
        search_active: bool,
    ) -> Budget {
        let since = |t: Option<Instant>| {
            t.map_or(u128::MAX, |then| now.saturating_duration_since(then).as_millis())
        };
        // Leave the shared embedding worker available between two consecutive
        // queries. Continue text indexing in short, interruptible batches.
        let defer_vectors = search_active || (auto && since(self.search_active) < 350);
        let (files, ms, rest, vectors) = if !auto {
            (if recent { 4 } else { 64 }, 40, 0, model::EMBED_SLOTS)
        } else {
            match since(self.interaction) {
                0..=299 => (4, 8, 12, 1),
                300..=799 => (12, 16, 6, 2),
                800..=1499 => (32, 28, 2, 3),
                _ => (64, 40, 0, model::EMBED_SLOTS),
            }
        };
        // Respect both the system budget and interactive traffic. Never let a
        // smaller batch discard pending work; the store dequeues on commit.
        let (max_ms, max_vectors) = match plan.batch {
            0..=4 => (8, 1),
            5..=12 => (16, 2),
            _ => (40, model::EMBED_SLOTS),
        };
        Budget {
            files: files.min(plan.batch),
            quantum: Duration::from_millis(ms.min(max_ms)),
            rest: Duration::from_millis(rest.max(plan.delay_ms)),
            vectors: vectors.min(max_vectors),
            defer_vectors,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_searches_hold_small_quanta_then_recover_both_workloads() {
        let mut w = Window::default();
        let t = Instant::now();
        let plan = Plan::manual(5);
        let at = |ms| t + Duration::from_millis(ms);
        for n in 0..20_000 {
            w.mark(at(n * 260), true, false);
            let b = w.at(at(n * 260 + 250), true, plan, false, false);
            assert_eq!((b.files, b.quantum.as_millis(), b.vectors), (4, 8, 1));
            assert!(!b.defer_vectors);
        }
        let base = at(19_999 * 260);
        for (ms, files, vectors, delay) in [
            (299, 4, 1, 12),
            (300, 12, 2, 6),
            (800, 32, 3, 2),
            (1500, 64, 4, 0),
        ] {
            let b = w.at(base + Duration::from_millis(ms), true, plan, false, false);
            assert_eq!((b.files, b.vectors, b.rest.as_millis()), (files, vectors, delay));
        }
        let critical = Plan { batch: 4, delay_ms: 40, ..plan };
        let b = w.at(base + Duration::from_secs(30), true, critical, false, false);
        assert_eq!((b.files, b.vectors, b.rest.as_millis()), (4, 1, 40));
        let b = w.at(base, false, plan, false, false);
        assert_eq!((b.files, b.vectors, b.rest.as_millis()), (64, 4, 0));
    }

    #[test]
    fn search_gaps_hold_back_vectors_but_keep_text_indexing() {
        let mut w = Window::default();
        let t = Instant::now();
        let plan = Plan::manual(3);
        for n in 0..2000 {
            let now = t + Duration::from_secs(n);
            w.mark(now, true, true);
            assert!(w.at(now, true, plan, false, true).defer_vectors);
            let gap = now + Duration::from_millis(220);
            let b = w.at(gap, true, plan, false, false);
            assert!(b.defer_vectors);
            assert_eq!(b.files, 4);
            assert!(!w.at(gap, false, plan, false, false).defer_vectors);
        }
        let after = t + Duration::from_secs(2_000);
        assert!(!w.at(after, true, plan, false, false).defer_vectors);
    }

    #[test]
    fn reduced_vector_batch_preserves_the_queue_and_duplicate_fanout() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO roots(path,sem) VALUES('docs',1)", [])?;
        let chunks = (0..10)
            .map(|i| (format!("p{i}"), format!("独立课题编号{i}")))
            .collect::<Vec<_>>();
        for path in ["docs/1.txt", "docs/2.txt"] {
            store::insert(&db, "docs", path, 1, 201, &chunks, "")?;
        }
        let mut done = HashSet::new();
        for cap in [1, 1, 2, 3, 4] {
            let (batch, reused) = store::next_batch_budget(&mut db, cap)?;
            assert_eq!(reused, 0);
            assert!(!batch.is_empty() && batch.len() <= cap);
            for (_, _, text) in &batch { assert!(done.insert(text.clone())); }
            let vectors = vec![vec![0.1; 1024]; batch.len()];
            let completed = store::write_batch_count(&mut db, &batch, vectors, &Model::default())?;
            assert_eq!(completed, batch.len() * 2);
        }
        assert_eq!(done.len(), 10);
        assert!(store::next_batch(&mut db)?.is_empty());
        assert_eq!(db.query_row("SELECT count(*) FROM vec", [], |r| r.get::<_, i64>(0))?, 20);
        assert_eq!(db.query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, i64>(0))?, 0);
        // Duplicates arriving later must be included in progress even when
        // there is no inference at all. Never count cancelled jobs twice.
        store::insert(&db, "docs", "docs/3.txt", 1, 201, &chunks, "")?;
        let (blocked, reused) = store::next_batch_budget(&mut db, 0)?;
        assert!(blocked.is_empty() && reused == 0);
        let mut credited = 0;
        for _ in 0..10 {
            let (batch, reused) = store::next_batch_budget(&mut db, 1)?;
            assert!(batch.is_empty());
            if reused == 0 { break; }
            credited += reused;
        }
        assert_eq!(credited, 10);
        assert_eq!(db.query_row("SELECT count(*) FROM vec", [], |r| r.get::<_, i64>(0))?, 30);
        Ok(())
    }
}
