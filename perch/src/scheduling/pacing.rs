//! Semantic work admission. The scanner owns all state; no new timer, hook or
//! sampling thread. The session input tick never leaves this object.
use super::{window::Budget, Duration, Instant};
use std::collections::VecDeque;

#[cfg(windows)]
fn input_tick() -> Option<u32> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: the stack value remains live for this synchronous write.
    // Treat the tick as an opaque change marker. It may wrap or regress.
    unsafe { GetLastInputInfo(&mut info) }
        .as_bool()
        .then_some(info.dwTime)
}
#[cfg(not(windows))]
fn input_tick() -> Option<u32> {
    None
}

#[derive(Default)]
pub(crate) struct Pacing {
    input: Option<(u32, Instant)>,
    // EWMA of measured milliseconds per admitted input. Only restricts work
    // when the desktop is in use. A single long passage is never split here.
    cost: Option<(u64, Instant)>,
}

impl Pacing {
    pub fn prepare(&mut self, budget: &mut Budget, auto: bool) -> Duration {
        self.at(
            Instant::now(),
            budget,
            auto,
            if auto { input_tick() } else { None },
        )
    }
    fn at(&mut self, now: Instant, budget: &mut Budget, auto: bool, tick: Option<u32>) -> Duration {
        let ordinary = Duration::from_millis(40) + budget.rest;
        let Some(tick) = tick.filter(|_| auto) else {
            self.input = None;
            return ordinary;
        };
        let age = match self.input {
            Some((prev, changed)) if prev == tick => now.saturating_duration_since(changed),
            _ => {
                self.input = Some((tick, now));
                Duration::ZERO
            }
        };
        if age < Duration::from_secs(2) {
            // Keep interactive batches near 600 ms on this device. The
            // independent 704-byte, slot and foreground caps always win.
            if let Some((cost, last)) = self.cost {
                if now.saturating_duration_since(last) < Duration::from_secs(15) {
                    let max = (600 / cost.max(1)).clamp(1, 4) as usize;
                    budget.vectors = budget.vectors.min(max);
                }
            }
        }
        // Only a sustained AC/low-CPU/high-memory plan can have zero rest
        // in adaptive mode. Do not shorten inter-batch waits on unknown load.
        if age >= Duration::from_secs(5) && budget.rest.is_zero() && !budget.defer_vectors {
            Duration::from_millis(8)
        } else {
            ordinary
        }
    }
    pub fn record(&mut self, elapsed: Duration, count: usize, now: Instant) {
        if count == 0 {
            return;
        }
        // Clip cold starts and outliers. Never infer extra capacity from
        // workers satisfying duplicate queue entries from an existing vector.
        let sample = (elapsed.as_millis() / count as u128).clamp(1, 1200) as u64;
        let mean = match self.cost {
            Some((v, t)) if now.saturating_duration_since(t) < Duration::from_secs(15) => {
                (v * 3 + sample + 2) / 4
            }
            _ => sample,
        };
        self.cost = Some((mean, now));
    }
}

/// Rate of jobs retired in committed transactions. Up to one point per
/// second; old work, long pauses, and idle periods should not dominate ETA.
#[derive(Default)]
pub(crate) struct Progress {
    points: VecDeque<(Instant, u64)>,
    retired: u64,
}
impl Progress {
    pub fn commit(&mut self, start: Instant, now: Instant, count: usize) -> f64 {
        if self
            .points
            .back()
            .is_some_and(|(t, _)| start.saturating_duration_since(*t) > Duration::from_secs(60))
        {
            self.points.clear();
        }
        if self.points.is_empty() {
            self.points.push_back((start, self.retired))
        }
        self.retired = self.retired.saturating_add(count as u64);
        if now.saturating_duration_since(self.points.back().unwrap().0) >= Duration::from_secs(1) {
            self.points.push_back((now, self.retired))
        }
        // Retain the interval straddling the start of the last 45 seconds.
        while self.points.len() > 2
            && now.saturating_duration_since(self.points[1].0) >= Duration::from_secs(45)
        {
            self.points.pop_front();
        }
        let (from, earlier) = self.points[0];
        let elapsed = now.saturating_duration_since(from);
        if self.retired - earlier < 2 || elapsed < Duration::from_millis(500) {
            return 0.;
        }
        (self.retired - earlier) as f64 * 60. / elapsed.as_secs_f64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn budget() -> Budget {
        Budget {
            files: 64,
            quantum: Duration::from_millis(40),
            rest: Duration::ZERO,
            vectors: 4,
            defer_vectors: false,
        }
    }
    #[test]
    fn short_idle_periods_and_tick_wrap_never_grant_boost() {
        let mut p = Pacing::default();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        for n in 0..100_000u64 {
            let b = &mut budget();
            let tick = (u32::MAX - 50).wrapping_add(n as u32);
            assert_eq!(p.at(at(n * 40), b, true, Some(tick)).as_millis(), 40);
        }
        let base = 4_000_000;
        for (ms, rest) in [(0, 40), (4999, 40), (5000, 8)] {
            assert_eq!(
                p.at(at(base + ms), &mut budget(), true, Some(1))
                    .as_millis(),
                rest
            );
        }
        let mut slow = budget();
        slow.rest = Duration::from_millis(16);
        assert_eq!(
            p.at(at(base + 6000), &mut slow, true, Some(1)).as_millis(),
            56
        );
        assert_eq!(
            p.at(at(base + 7000), &mut budget(), true, None).as_millis(),
            40
        );
        assert_eq!(
            p.at(at(base + 8000), &mut budget(), true, Some(1))
                .as_millis(),
            40
        );
        assert_eq!(
            p.at(at(base + 16000), &mut budget(), false, Some(1))
                .as_millis(),
            40
        );
    }
    #[test]
    fn slow_inference_limits_desktop_batches_without_stalling() {
        let now = Instant::now();
        let mut p = Pacing::default();
        for i in 0..10000 {
            let t = now + Duration::from_millis(3200 * i);
            p.record(Duration::from_millis(3200), 4, t);
            let mut b = budget();
            p.at(t, &mut b, true, Some(i as u32));
            assert_eq!(b.vectors, 1);
            let mut b = budget();
            p.at(t + Duration::from_secs(2), &mut b, true, Some(i as u32));
            assert_eq!(b.vectors, 4);
        }
        let mut b = budget();
        p.at(now + Duration::from_secs(33000), &mut b, true, Some(55));
        assert_eq!(b.vectors, 4);
        p.record(Duration::ZERO, 4, now);
        let mut b = budget();
        b.vectors = 1;
        p.at(now, &mut b, true, Some(35));
        assert_eq!(b.vectors, 1);
    }
    #[test]
    fn queue_speed_includes_fanout_expires_and_resets_after_sleep() {
        let mut meter = Progress::default();
        let t = Instant::now();
        let at = |n| t + Duration::from_millis(n);
        assert_eq!(meter.commit(t, at(50), 8), 0.);
        assert_eq!(meter.commit(at(50), at(1000), 2), 600.);
        for s in 1..=100_000 {
            let speed = meter.commit(at(s * 1000), at((s + 1) * 1000), 3);
            if s >= 45 {
                assert_eq!(speed, 180.)
            }
            assert!(meter.points.len() <= 46)
        }
        let next = t + Duration::from_secs(100_100);
        assert_eq!(meter.commit(next, next + Duration::from_secs(2), 4), 120.);
    }
}
