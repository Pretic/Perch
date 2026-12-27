//! Admission policy for the *next* job. Never stop an in-flight inference
//! to change its worker count. Time is monotonic; there is no sampling timer.
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default)]
pub(super) struct Sample {
    /// Windows system idle and kernel + user ticks. Kernel includes idle.
    pub ticks: Option<(u64, u64)>,
    pub available_mb: Option<u64>,
    pub battery: Option<bool>,
    pub saver: bool,
    pub logical: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
enum Tier {
    Critical,
    Limited,
    #[default]
    Unknown,
    Balanced,
    Headroom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub embedding: usize,
    pub batch: usize,
    pub delay_ms: u64,
}
impl Plan {
    pub fn manual(n: usize) -> Self {
        let n = n.clamp(1, 8);
        Self { embedding: n, batch: 64, delay_ms: 0 }
    }
}

#[derive(Default)]
pub(super) struct Controller {
    previous: Option<Instant>,
    pub sample: Sample,
    pub cpu: Option<u32>,
    average: Option<u32>,
    tier: Tier,
    easing: Option<(Instant, u8)>,
    // Changing threads reloads the embedding GGUF. Rate-limit promotions
    // even if the foreground load has already recovered.
    embedding: Option<(usize, Instant)>,
}

fn busy_percent(prev: (u64, u64), next: (u64, u64)) -> Option<u32> {
    let total = next.1.checked_sub(prev.1)?;
    let busy = total.checked_sub(next.0.checked_sub(prev.0)?)?;
    if total == 0 {
        return None;
    }
    Some(((100 * busy as u128 + total as u128 / 2) / total as u128) as u32)
}

impl Controller {
    pub fn update(&mut self, now: Instant, read: impl FnOnce() -> Sample) {
        let elapsed = self.previous.map(|t| now.saturating_duration_since(t));
        if elapsed.is_some_and(|t| t < Duration::from_secs(1)) {
            return;
        }
        let next = read();
        let age = elapsed.map(|t| t.as_secs()).unwrap_or(u64::MAX);
        // Idle wakeups can be 30 seconds apart. After a long pause/suspend
        // throw away stale history rather than treating it as current load.
        self.cpu = if age <= 35 {
            self.sample.ticks.zip(next.ticks).and_then(|(a,b)| busy_percent(a,b))
        } else {
            self.easing = None;
            self.tier = self.tier.min(Tier::Unknown);
            None
        };
        self.previous = Some(now);
        self.sample = next;
        // EWMA with less weight on distant samples. The raw measurement is
        // also checked so a sharp rise need not wait for the average.
        self.average = self.cpu.map(|cpu| {
            let old = self.average.unwrap_or(cpu);
            let weight = match age { 1 => 3, 2..=3 => 2, 4..=7 => 1, _ => 0 };
            (weight * old + (4 - weight) * cpu + 2) / 4
        });
        let target = self.target();
        if target == Tier::Unknown {
            // Missing counters do not prove that preceding pressure has eased.
            self.easing = None;
            self.tier = self.tier.min(target);
        } else if target <= self.tier {
            self.easing = None;
            self.tier = target;
        } else {
            // One usable observation is enough to leave initial fallback.
            if self.tier == Tier::Unknown {
                self.tier = Tier::Balanced;
            }
            if target > self.tier {
                // Count both elapsed time and observations. One quiet gap
                // isn't proof, but slower inference jobs still qualify after
                // multiple low readings without a dedicated sampling thread.
                let (start, observations) = self.easing.get_or_insert((now, 0));
                *observations = observations.saturating_add(1);
                if *observations >= 3 && now.saturating_duration_since(*start) >= Duration::from_secs(4) {
                    // After a burst recover one step at a time, never go from
                    // one thread directly to the full budget on a single dip.
                    self.tier = match self.tier {
                        Tier::Critical => Tier::Limited,
                        Tier::Limited => Tier::Balanced,
                        Tier::Balanced => Tier::Headroom,
                        _ => self.tier,
                    };
                    self.easing = None;
                }
            }
        }
        let requested = self.base_plan().embedding;
        if self.embedding.is_none_or(|(n, since)| {
            requested < n || (requested > n && now.saturating_duration_since(since) >= Duration::from_secs(45))
        }) {
            self.embedding = Some((requested, now));
        }
    }

    fn target(&self) -> Tier {
        let s = self.sample;
        let pressure = self.average.max(self.cpu);
        let critical = self.tier == Tier::Critical;
        let limited = self.tier <= Tier::Limited;
        let boosted = self.tier == Tier::Headroom;
        if pressure.is_some_and(|v| v >= if critical { 81 } else { 90 })
            || s.available_mb.is_some_and(|m| m < if critical { 2048 } else { 1536 })
        {
            Tier::Critical
        } else if s.saver || s.battery == Some(true)
            || pressure.is_some_and(|v| v >= if limited { 59 } else { 72 })
            || s.available_mb.is_some_and(|m| m < if limited { 4096 } else { 3584 })
        {
            Tier::Limited
        } else if pressure.is_none() || s.battery.is_none() || s.available_mb.is_none() {
            Tier::Unknown
        } else if pressure.is_some_and(|v| v <= if boosted { 48 } else { 32 })
            && s.available_mb.is_some_and(|m| m >= if boosted { 5120 } else { 6144 })
        {
            Tier::Headroom
        } else {
            Tier::Balanced
        }
    }
    fn base_plan(&self) -> Plan {
        // Leave at least half of the available logical CPUs for the desktop.
        // Caps are policy choices, not a measurement of physical core count.
        let logical = self.sample.logical;
        let limit = (logical / 2).clamp(1, 8);
        // Shrink the next file batch before altering the shared worker.
        // Only grant a full batch under sustained low load on AC power.
        let (embedding, batch, delay_ms) = match self.tier {
            Tier::Critical => (1, 4, 40),
            Tier::Limited => (1, 12, 16),
            Tier::Unknown => (3, 24, 4),
            Tier::Balanced => (3, 40, 2),
            Tier::Headroom => (3, 64, 0),
        };
        Plan { embedding: embedding.min(limit), batch, delay_ms }
    }

    pub fn plan(&self, searching: bool) -> Plan {
        let mut p = self.base_plan();
        if let Some((n, _)) = self.embedding {
            p.embedding = p.embedding.min(n);
        }
        // A parallel file search gets priority, as does the active query
        // using this budget. The embedding worker is shared; do not churn it.
        if searching {
            p.batch = p.batch.min(4);
            p.delay_ms = p.delay_ms.max(12);
        }
        p
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    struct Replay {
        now: Instant,
        sample: Sample,
        c: Controller,
    }
    impl Replay {
        fn new(logical: usize) -> Self {
            let now = Instant::now();
            let sample = Sample {
                ticks: Some((30, 100)),
                available_mb: Some(12 * 1024),
                battery: Some(false),
                saver: false,
                logical,
            };
            let mut c = Controller::default();
            c.update(now, || sample);
            Self { now, sample, c }
        }
        fn step(&mut self, cpu: u64) -> Plan {
            self.now += Duration::from_secs(1);
            let (idle, total) = self.sample.ticks.unwrap();
            self.sample.ticks = Some((idle + (100 - cpu), total + 100));
            self.c.update(self.now, || self.sample);
            assert_eq!(self.c.cpu, Some(cpu as u32));
            self.c.plan(false)
        }
    }

    #[test]
    fn largest_batches_need_sustained_headroom_even_when_threads_are_unchanged() {
        let mut r = Replay::new(4);
        assert!(r.c.plan(false).batch < 64);
        for _ in 0..4 { assert!(r.step(15).batch < 64); }
        let quiet = r.step(15);
        assert_eq!(quiet.batch, 64);
        assert_eq!(r.c.plan(true).batch, 4);
        let busy = r.step(64);
        assert_eq!(quiet.embedding, busy.embedding);
        assert!(busy.batch < 64);
        for change in 0..4 {
            let mut r = Replay::new(16);
            for _ in 0..6 { r.step(15); }
            assert_eq!(r.c.plan(false).batch, 64);
            match change {
                0 => r.sample.available_mb = Some(4096),
                1 => r.sample.battery = Some(true),
                2 => r.sample.battery = None,
                _ => r.sample.saver = true,
            }
            assert!(r.step(15).batch < 64);
        }
    }

    #[test]
    fn cpu_delta_handles_invalid_counters_and_overflow() {
        assert_eq!(busy_percent((0, 0), (0, 0)), None);
        assert_eq!(busy_percent((0, 1), (5, 2)), None);
        assert_eq!(busy_percent((4, 5), (3, 100)), None);
        assert_eq!(busy_percent((0, 0), (0, u64::MAX)), Some(100));
        assert_eq!(busy_percent((0, 0), (u64::MAX, u64::MAX)), Some(0));
        assert_eq!(busy_percent((10, 100), (53, 200)), Some(57));
    }
    #[test]
    fn short_burst_is_cached_suspend_and_bad_sample_do_not_boost() {
        let mut r = Replay::new(20);
        let first = r.c.plan(false);
        assert_eq!((first.embedding,first.batch), (3,24));
        for i in 0..100_000 {
            r.c.update(r.now + Duration::from_micros(i * 10), || panic!("polled early"));
        }
        for _ in 0..8 { r.step(10); }
        assert_eq!(r.c.plan(false).batch, 64);
        r.c.update(r.now + Duration::from_secs(300), || r.sample);
        assert_eq!(r.c.cpu, None);
        assert_eq!(r.c.plan(false).batch, 24);
        r.c.update(r.now + Duration::from_secs(301), Sample::default);
        assert_eq!(r.c.plan(false).embedding, 1);
    }
    #[test]
    fn failed_probe_never_increases_a_busy_budget() {
        let mut r = Replay::new(20);
        assert_eq!(r.step(99).embedding, 1);
        for i in 1..=10 {
            let missing = Sample { logical: 20, ..Default::default() };
            r.c.update(r.now + Duration::from_secs(i), || missing);
            assert_eq!(r.c.plan(false).batch, 4);
        }
    }
    #[test]
    fn low_pressure_promotes_slowly_and_high_pressure_yields_immediately() {
        for (n, workers) in [(1,1),(4,2),(8,3),(16,3),(20,3)] {
            let mut r = Replay::new(n);
            for _ in 0..4 { assert!(r.step(18).batch <= 40) }
            let p = r.step(18);
            assert_eq!((p.embedding, p.batch), (workers, 64));
            assert_eq!(r.c.plan(true).batch, 4);
            let hot = r.step(97);
            assert_eq!((hot.embedding, hot.batch, hot.delay_ms), (1,4,40));
            for _ in 0..3 { assert_eq!(r.step(10).batch, 4) }
            for _ in 0..30 { assert_eq!(r.step(10).embedding, 1) }
            for _ in 0..12 { r.step(10); }
            assert_eq!(r.c.plan(false), p);
        }
    }
    #[test]
    fn memory_saver_battery_and_near_threshold() {
        let mut r = Replay::new(16);
        for _ in 0..20 { r.step(20); }
        r.sample.battery = Some(true);
        assert_eq!(r.step(10).batch, 12);
        r.sample.battery = Some(false);
        for _ in 0..10 { r.step(10); }
        r.sample.saver = true;
        assert_eq!(r.step(0).batch, 12);
        r.sample.saver = false;
        for _ in 0..60 { r.step(0); }
        assert_eq!(r.c.plan(false).batch, 64);
        for x in [35,31,44,33,38,46] { assert_eq!(r.step(x).batch, 64); }
        assert_eq!(r.step(51).batch, 40);
        for _ in 0..10 { assert_eq!(r.step(42).batch, 40); }
        r.sample.available_mb = Some(1024);
        assert_eq!(r.step(10).batch, 4);
        r.sample.available_mb = Some(1800);
        for _ in 0..10 { assert_eq!(r.step(10).batch, 4); }
        r.sample.available_mb = Some(3000);
        for _ in 0..10 { r.step(10); }
        assert_eq!(r.c.plan(false).batch, 12);
    }
    #[test]
    fn replay_one_million_admissions() {
        // Deterministic one-second samples. No sleeps, filesystem or worker
        // activation. Validate upper bounds and anti-churn under spikes.
        let mut seed = 171u64;
        let mut r = Replay::new(16);
        let mut last = r.c.plan(false).embedding;
        let mut promotions = 0;
        let mut promotions_at = 0;
        let mut drops = 0;
        let mut boosted = 0;
        for i in 1..=1_000_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let bits = seed >> 32;
            let cpu = match i % 211 {
                0..=40 => bits % 101,
                41..=75 => 91,
                _ => 8 + bits % 23,
            };
            r.sample.battery = Some(i % 373 < 7);
            r.sample.available_mb = Some(if i % 513 < 14 { 1300 } else { 8000 });
            let p = r.step(cpu);
            assert_eq!(r.c.plan(true).batch, 4);
            assert!(r.c.plan(true).delay_ms >= 12);
            assert!((1..=3).contains(&p.embedding));
            assert!(p.delay_ms <= 40 && (4..=64).contains(&p.batch));
            if i % 373 < 7 { assert!(p.batch <= 12) }
            if i % 513 < 14 || cpu >= 90 { assert_eq!(p.batch, 4) }
            if p.embedding > last {
                assert!(i - promotions_at >= 45);
                promotions_at = i;
                promotions += 1;
            }
            if p.embedding < last { drops += 1; }
            if p.batch == 64 { boosted += 1; }
            last = p.embedding;
        }
        assert!(boosted > 300_000 && promotions > 0 && drops <= promotions + 1);
        eprintln!("1,000,000 admissions: {promotions} embedding raises, {drops} drops, {boosted} boosted");
    }

    #[test]
    fn recover_one_step_at_a_time_and_do_not_bank_idle_seconds() {
        let mut r = Replay::new(20);
        for _ in 0..8 { r.step(12); }
        assert_eq!(r.c.plan(false).batch, 64);
        assert_eq!(r.step(95).batch, 4);
        // Two observations across a long idle period still aren't enough.
        for _ in 0..2 {
            r.now += Duration::from_secs(15);
            assert_eq!(r.step(6).batch, 4);
        }
        let mut steps = vec![4];
        for _ in 0..25 {
            r.now += Duration::from_secs(6);
            let n = r.step(7).batch;
            if steps.last() != Some(&n) { steps.push(n); }
        }
        assert_eq!(steps, [4, 12, 40, 64]);
        assert_eq!(r.step(94).batch, 4);
        // Expired counters after a suspend must not promote a busy budget.
        r.c.update(r.now + Duration::from_secs(120), || r.sample);
        assert_eq!(r.c.plan(false).batch, 4);
    }

    #[test]
    fn short_repeated_dips_cannot_ratchet_through_the_pressure_band() {
        let mut r = Replay::new(20);
        for _ in 0..2_000 {
            assert_eq!(r.step(93).batch, 4);
            for _ in 0..4 { assert_eq!(r.step(9).batch, 4); }
        }
        for _ in 0..40 { r.step(8); }
        assert_eq!(r.c.plan(false).batch, 64);
        for _ in 0..2_000 {
            assert_eq!(r.step(75).batch, 12);
            for _ in 0..4 { assert_eq!(r.step(6).batch, 12); }
        }
    }

    #[test]
    fn manual_is_fixed() {
        for n in 1..=8 {
            let p = Plan::manual(n);
            assert_eq!((p.embedding,p.delay_ms,p.batch),(n,0,64));
        }
        assert_eq!(Plan::manual(0), Plan::manual(1));
        assert_eq!(Plan::manual(99), Plan::manual(8));
    }
}

