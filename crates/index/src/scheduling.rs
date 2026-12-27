//! Resource admission for interactive queries. No per-query worker, timer or
//! wakeups when idle. All deadlines use a process-relative monotonic clock.
use std::{
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
    time::{Duration, Instant},
};
pub struct Foreground {
    start: Instant,
    active: AtomicUsize,
    until: AtomicUsize,
    burst: AtomicUsize,
}
impl Default for Foreground {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            active: 0.into(),
            until: 0.into(),
            burst: 0.into(),
        }
    }
}
pub struct Ticket<'a>(&'a Foreground, usize);
impl Foreground {
    fn ms(&self) -> usize {
        self.start.elapsed().as_millis() as usize
    }
    pub fn enter(&self, grace_ms: usize) -> Ticket<'_> {
        self.active.fetch_add(1, SeqCst);
        Ticket(self, grace_ms)
    }
    fn delay_at(&self, now: usize) -> usize {
        if self.active.load(SeqCst) > 0 {
            50
        } else {
            // Bound repeated quiet windows. After 1.2s of continuous
            // typing, reserve a 300ms gap for background admissions.
            self.until
                .load(SeqCst)
                .min(self.burst.load(SeqCst).saturating_add(1200))
                .saturating_sub(now)
        }
    }
    pub fn recent(&self) -> bool {
        self.active.load(SeqCst) > 0 || self.until.load(SeqCst) > self.ms()
    }
    pub fn should_yield(&self) -> bool {
        self.delay_at(self.ms()) != 0
    }
    pub fn delay(&self) -> Duration {
        Duration::from_millis(self.delay_at(self.ms()).clamp(5, 240) as u64)
    }
}
impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        let now = self.0.ms();
        let _ = self.0.burst.fetch_update(SeqCst, SeqCst, |start| {
            (now >= self.0.until.load(SeqCst) || now.saturating_sub(start) >= 1500).then_some(now)
        });
        self.0
            .until
            .fetch_max(self.0.ms().saturating_add(self.1), SeqCst);
        self.0.active.fetch_sub(1, SeqCst);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_queries_leave_admission_gap() {
        let f = Foreground::default();
        f.burst.store(100, SeqCst);
        f.until.store(1510, SeqCst);
        assert_eq!(f.delay_at(1250), 50);
        assert_eq!(f.delay_at(1300), 0);
        let _guard = f.enter(200);
        assert_eq!(f.delay_at(1350), 50);
    }
    #[test]
    fn overlap_preserves_longer_quiet_window() {
        let f = Foreground::default();
        assert_eq!(f.delay_at(0), 0);
        let a = f.enter(240);
        let b = f.enter(5);
        drop(a);
        assert_eq!(f.delay_at(5000), 50);
        let stop = f.until.load(SeqCst);
        drop(b);
        assert!(f.until.load(SeqCst) >= stop);
        assert!(f.delay_at(stop - 1) > 0);
        assert_eq!(f.delay_at(f.until.load(SeqCst)), 0);
    }
}
