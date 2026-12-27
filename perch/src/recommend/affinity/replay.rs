//! Deterministic, prequential replay. All six documents have identical names,
//! extension, kind and mtime. Only their synthetic folder and ID differ.
//! Rotate IDs to avoid reporting the catalog's cold tie-breaker as learning.
//! This isolates *conditional* ranking. It does not measure corpus recall,
//! typo correction, snippet quality, user satisfaction, or real population lift.
use super::*;

const N: usize = 6;
const Q: &str = "项目管理";
const HOUR: i64 = 3_600_000_000_000;

#[derive(Clone, Copy)]
struct Event {
    q: &'static str,
    stamp: i64,
    item: usize,
    score: bool,
}

fn open(workday: i64, hour: i64, item: usize) -> Event {
    // Fixed clock, skip weekends. Stamps are independent of the host time zone.
    Event {
        q: Q,
        stamp: (20_000 + workday + 2 * (workday / 5)) * 24 * HOUR + hour * HOUR,
        item,
        score: true,
    }
}

// Reference scoring equations. No eviction is needed for six candidates, three
// simple normalized terms and no gaps over 180 days between uses of each term and target.
#[derive(Default)]
struct Previous(HashMap<(&'static str, i64), (f64, i64)>);
impl Previous {
    fn predict(&self, e: Event) -> names::Preferences {
        self.0
            .iter()
            .filter_map(|(&(q, id), &(m, last))| {
                let age = e.stamp - last;
                assert!(age >= 0);
                (q == e.q && age < 180 * 24 * HOUR)
                    .then(|| (id, m * (-(age as f64) / (28 * 24 * HOUR) as f64).exp2()))
            })
            .collect()
    }
    fn observe(&mut self, e: Event, id: i64) {
        let m = self.predict(e).get(&id).copied().unwrap_or_default();
        self.0.insert((e.q, id), ((m + 1.0).min(32.), e.stamp));
    }
}

#[derive(Default, Debug, PartialEq)]
struct Score {
    n: usize,
    first: usize,
    three: usize,
    // Integer fixed point: 60 is divisible by each possible rank 1..=6.
    reciprocal: usize,
}
impl Score {
    fn add(&mut self, rank: usize) {
        self.n += 1;
        self.first += usize::from(rank == 1);
        self.three += usize::from(rank <= 3);
        self.reciprocal += 60 / rank;
    }
    fn mrr(&self) -> f64 {
        self.reciprocal as f64 / (self.n * 60) as f64
    }
}

fn fixture() -> Result<names::Reader> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    store::init(&db)?;
    db.execute_batch("INSERT INTO roots(path) VALUES('docs')")?;
    for id in 1..=N {
        db.execute(
            "INSERT INTO entries(id,root,path,name,ext,kind,mt,sz,pinyin,initials)
             VALUES(?1,'docs','docs/'||?1||'/项目管理手册.docx','项目管理手册.docx',
             'docx','word',1,1,'','')",
            [id],
        )?;
    }
    Ok(names::Reader::new(db))
}

fn placement(
    reader: &mut names::Reader,
    q: &str,
    id: i64,
    prefs: names::Preferences,
) -> Result<usize> {
    let ranked = reader.ranked_with_preferences(
        q,
        names::Filters::default(),
        N,
        0,
        names::Ranking::Smart,
        false,
        |_, _| Ok(prefs),
        |_, _| Ok(Vec::new()),
    )?;
    let items = ranked["items"].as_array().unwrap();
    assert_eq!(items.len(), N);
    Ok(1 + items.iter().position(|v| v["id"] == id).unwrap())
}

fn replay(label: &str, events: &[Event]) -> Result<(Score, Score)> {
    let mut gains = 0;
    let mut losses = 0;
    let mut old = Score::default();
    let mut new = Score::default();
    for rotation in 0..N {
        let mut reader = fixture()?;
        let mut legacy = Previous::default();
        let mut global = [(0, 0_i64); N];
        let mut last = 0;
        for &e in events {
            assert!(e.stamp > last);
            last = e.stamp;
            let slot = (e.item + rotation) % N;
            let id = (slot + 1) as i64;
            let daytime = (8..18).contains(&(e.stamp / HOUR % 24));
            if e.score {
                // Production Smart ranking reads the real clock for global
                // popularity only. Rebase global times to their synthetic ages
                // plus ten minutes, safely away from integer-hour boundaries.
                // Both predictions see the same state before the next choice.
                let wall = crate::recommend::now() - HOUR / 6;
                for (i, &(count, stamp)) in global.iter().enumerate() {
                    if count > 0 {
                        reader.connection().execute(
                            "UPDATE entries SET opens=?, last_open=? WHERE id=?",
                            params![count, wall - (e.stamp - stamp), i + 1],
                        )?;
                    }
                }
                let prefs = lookup_at(reader.connection(), e.q, e.stamp, daytime)?;
                assert!(prefs
                    .values()
                    .all(|v| v.is_finite() && *v > 0. && *v <= 32.));
                let prior = placement(&mut reader, e.q, id, legacy.predict(e))?;
                let changed = placement(&mut reader, e.q, id, prefs)?;
                gains += usize::from(prior != 1 && changed == 1);
                losses += usize::from(prior == 1 && changed != 1);
                old.add(prior);
                new.add(changed);
            }
            legacy.observe(e, id);
            let tx = reader.connection().unchecked_transaction()?;
            record_at(&tx, e.q, id, None, e.stamp, daytime)?;
            tx.commit()?;
            global[slot] = (global[slot].0 + 1, e.stamp);
        }
    }
    assert_eq!(old.n, events.iter().filter(|e| e.score).count() * N);
    assert_eq!(new.n, old.n);
    assert_eq!(new.first + losses, old.first + gains);
    eprintln!(
        "REPLAY44 {label} n={} top1={}->{} top3={}->{} mrr={:.4}->{:.4} gains={gains} losses={losses}",
        old.n,
        old.first,
        new.first,
        old.three,
        new.three,
        old.mrr(),
        new.mrr()
    );
    Ok((old, new))
}

#[test]
fn stable_change_and_noisy_history() -> Result<()> {
    let stable = (0..40).map(|d| open(d, 10, 0)).collect::<Vec<_>>();
    let (base, learned) = replay("steady_8weeks", &stable)?;
    assert_eq!(base.first, N * 39 + 1);
    assert_eq!(base, learned);
    let warmup = (0..30)
        .map(|d| Event {
            score: false,
            ..open(d, 10, 0)
        })
        .collect::<Vec<_>>();
    let mut change = warmup.clone();
    change.extend((30..50).map(|d| open(d, 10, 1)));
    let (old, new) = replay("new_project_after_6weeks", &change)?;
    assert!(new.first > old.first);
    let mut detour = warmup.clone();
    detour.extend((30..40).map(|d| open(d, 10, usize::from(d < 32))));
    replay("two_day_detour_then_return", &detour)?;
    let mut burst = warmup;
    let first = open(30, 10, 1);
    for i in 0..12 {
        burst.push(Event {
            stamp: first.stamp + i * 5_000_000_000,
            score: false,
            ..first
        });
    }
    burst.extend((31..41).map(|d| open(d, 10, 0)));
    replay("after_12_burst_opens", &burst)?;
    Ok(())
}

#[test]
fn time_conditioning_and_unpredictable_control() -> Result<()> {
    let shifts = (0..40)
        .flat_map(|d| [open(d, 10, 0), open(d, 20, 1)])
        .collect::<Vec<_>>();
    let (old, new) = replay("day_evening_8weeks", &shifts)?;
    assert!(new.first > old.first);
    let reverse = (0..40)
        .flat_map(|d| {
            [
                open(d, 10, usize::from(d >= 20)),
                open(d, 20, usize::from(d < 20)),
            ]
        })
        .collect::<Vec<_>>();
    replay("day_evening_reverse_week5", &reverse)?;
    let mut rng = 0x7205_1406_u64;
    let control = (0..60)
        .flat_map(|d| {
            [10, 20].map(|hour| {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                open(d, hour, (rng >> 32) as usize % N)
            })
        })
        .collect::<Vec<_>>();
    replay("unstructured_12weeks", &control)?;
    Ok(())
}

#[test]
fn shorter_input_may_or_may_not_mean_the_same_file() -> Result<()> {
    // Same past, different next intention. Always report both counterfactuals.
    let mut events = (0..30)
        .flat_map(|d| {
            [
                Event {
                    score: false,
                    ..open(d, 10, 0)
                },
                Event {
                    q: "手册",
                    score: false,
                    ..open(d, 11, 1)
                },
            ]
        })
        .collect::<Vec<_>>();
    events.push(Event {
        q: "项目",
        ..open(30, 10, 0)
    });
    replay("shorter_same_target", &events)?;
    events.last_mut().unwrap().item = 1;
    replay("shorter_different_target", &events)?;
    Ok(())
}

#[test]
fn quarterly_report_with_an_unrelated_more_recent_open() -> Result<()> {
    // A long-lived but infrequent habit. A different query opens a competing
    // file on the preceding business day. Repeat over an entire year.
    let quarters = (1..=4)
        .flat_map(|k| {
            [
                Event {
                    q: "手册",
                    score: false,
                    ..open(k * 65 - 1, 10, 1)
                },
                open(k * 65, 10, 0),
            ]
        })
        .collect::<Vec<_>>();
    replay("quarterly_sparse", &quarters)?;
    Ok(())
}

// Held out from the first ten cases. Fixed protocol before observing results.
// The six tie-break rotations are *not* six independent users.
#[test]
fn noisy_timetable_with_midpoint_change() -> Result<()> {
    let mut rng = 0x2026_1219_0044_0517_u64;
    let mut altered = 0;
    let mut events = Vec::new();
    for day in 0..60 {
        let schedule = if day < 30 { [0, 1] } else { [2, 0] };
        for (hour, usual) in [10, 20].into_iter().zip(schedule) {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let draw = (rng >> 32) as usize;
            let chosen = if draw % 5 == 0 {
                altered += 1;
                (usual + 1 + draw / 5 % (N - 1)) % N
            } else {
                usual
            };
            events.push(open(day, hour, chosen));
        }
    }
    eprintln!("REPLAY44 holdout exceptions={altered}/120");
    let (old, new) = replay("held_out_noisy_shift", &events)?;
    assert_eq!(old.n, 120 * N);
    assert_eq!(new.n, old.n);
    Ok(())
}

// A separate sensitivity check after freezing the release. No thresholds are
// fitted here. Repeat the same sequence for each id rotation. Report stability
// over independent seeds, not a confidence interval across dependent events.
#[test]
#[ignore = "multi-seed sensitivity replay with 11,520 paired predictions"]
fn mixed_patterns_44() -> Result<()> {
    for pattern in ["uniform", "habit", "session", "time"] {
        let mut sums = [0usize; 7];
        for seed in 1..=8u64 {
            let mut state = 0x2ab3_cf6f_9314_19ab ^ (seed * 30107);
            let mut draw = |bound: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (state >> 32) as usize % bound
            };
            let mut events = Vec::new();
            let mut last = draw(N);
            for d in 0..30 {
                for hour in [10, 20] {
                    let p = draw(100);
                    let random = draw(N);
                    let target = match pattern {
                        "habit" if p < 70 => 0,
                        "session" if p < 55 => last,
                        "time" if p < 50 => usize::from(hour == 20),
                        _ => random,
                    };
                    events.push(open(d, hour, target));
                    last = target;
                }
            }
            let (a, b) = replay(&format!("mix-{pattern}-{seed}"), &events)?;
            for (sum, v) in sums.iter_mut().zip([
                a.n, a.first, b.first, a.three, b.three,
                usize::from(b.first > a.first), usize::from(b.first < a.first),
            ]) {
                *sum += v;
            }
        }
        assert_eq!(sums[0], 2880);
        eprintln!("MIX44 {pattern} n={} top1={}->{} top3={}->{} seeds_won={} seeds_lost={}",
                  sums[0], sums[1], sums[2], sums[3], sums[4], sums[5], sums[6]);
    }
    Ok(())
}


// A report is superseded. The user occasionally consults an older version
// (or a third one) for comparison, then returns to the current project.
// Score the unpredictable detours too, not just the next successful choice.
#[test]
fn project_with_reference_lookups() -> Result<()> {
    for (label, detour) in [("archive",0),("other",2)] {
        let mut events = (0..30).map(|d| Event {score:false,..open(d,10,0)}).collect::<Vec<_>>();
        for day in 30..50 {
            events.push(open(day,10, if day == 34 || day == 40 || day == 46 {detour} else {1}));
        }
        let (_,score) = replay(label, &events)?;
        assert_eq!(score.n, N * 20);
    }
    Ok(())
}

// Compare the same replay file in both release trees. Keep this out of
// training: the labels are observed only after ranking. Score every return,
// interruption and actual reversion. Each rotation is a tie-break control.
#[test]
#[ignore = "additional fixed-seed paired project-change replay"]
fn project_transition_46() -> Result<()> {
    for (label, rollback) in [("project",false),("reversion",true)] {
        let mut total = [0usize; 3];
        for seed in 1..=12u64 {
            let mut state = seed ^ 0x68c6_75a0_a5ca_d621;
            let mut events = (0..32).map(|d| Event {score:false,..open(d,10,0)}).collect::<Vec<_>>();
            for d in 32..62 {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let draw = state >> 32;
                let usual = usize::from(!rollback || d < 40 + seed as i64 % 7);
                let pick = if draw % 100 < 18 {
                    if draw % 3 == 0 { 2 } else { 1 - usual }
                } else { usual };
                events.push(open(d,10,pick));
            }
            let (_,s) = replay(&format!("{label}-{seed}"), &events)?;
            total[0] += s.n;
            total[1] += s.first;
            total[2] += s.three;
        }
        assert_eq!(total[0], 2160);
        eprintln!("SHIFT46 {label} n={} top1={} top3={}", total[0],total[1],total[2]);
    }
    Ok(())
}
