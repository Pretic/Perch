//! Only the active focus retry and a saturated cache reuse hint live here.
//! No history of activations, frame timings, or statistical export.
use std::time::Duration;

pub(crate) const TICK_MS: u32 = 75_000;
pub(crate) fn retention_ms(free_mib: u64, ac: bool, saver: bool, launches: u64) -> u32 {
    if free_mib < 1536 || saver {
        return 12_000;
    }
    if !ac || free_mib < 4096 {
        return TICK_MS;
    }
    match launches {
        0 => 150_000,
        1..=3 => 300_000,
        _ => 600_000,
    }
}
pub(crate) fn next_release(age: Duration, capacity_ms: u32) -> Option<u32> {
    let left = Duration::from_millis(capacity_ms.into()).saturating_sub(age);
    (!left.is_zero()).then(|| left.as_millis().clamp(10, TICK_MS as u128) as u32)
}
// The desktop's last-input tick can catch up after Raw Input reported the
// Ctrl release. Accept only that exact event in addition to the initial tick.
pub(crate) fn same_input(sample: Option<u32>, release: Option<u32>, now: Option<u32>) -> bool {
    sample.is_some() && now.is_some() && (now == sample || now == release)
}

#[derive(Default)]
struct Visit {
    frame: u64,
    focused: bool,
    checks: usize,
}
#[derive(Default)]
pub(crate) struct Health {
    reuse: u8,
    visit: Option<Visit>,
}
impl Health {
    pub(crate) fn begin(&mut self) {
        // Four activations already select the longest retention tier.
        self.reuse = (self.reuse + 1).min(4);
        self.visit = Some(Visit::default());
    }
    pub(crate) fn close(&mut self) {
        self.visit = None
    }
    pub(crate) fn reuse_tier(&self) -> u64 {
        self.reuse.into()
    }
    pub(crate) fn frame(&self) -> u64 {
        self.visit.as_ref().map_or(0, |v| v.frame)
    }
    pub(crate) fn bind(&mut self, id: u64) {
        if let Some(v) = &mut self.visit {
            v.frame = id;
            v.checks = 0;
        }
    }
    pub(crate) fn focused(&mut self, id: u64) -> bool {
        let Some(v) = &mut self.visit else {
            return false;
        };
        if id == 0 || v.frame != id || v.focused {
            return false;
        }
        v.focused = true;
        true
    }
    pub(crate) fn next_check(&mut self) -> Option<u32> {
        let v = self.visit.as_mut()?;
        if v.frame == 0 || v.focused {
            return None;
        }
        let delay = [32, 72, 144, 250].get(v.checks).copied()?;
        v.checks += 1;
        Some(delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_timer_from_the_previous_hide_cannot_expire_the_new_lease() {
        for age in 0..=8000 {
            let ms = age * 100;
            for limit in [12000, 75000, 150000, 300000, 600000] {
                let d = next_release(Duration::from_millis(ms), limit);
                assert_eq!(d.is_some(), ms < u64::from(limit));
                assert!(d.is_none_or(|t| t <= TICK_MS && t > 0));
            }
        }
        assert_eq!(retention_ms(1024, true, false, 9), 12000);
        assert_eq!(retention_ms(4096, true, true, 9), 12000);
        assert_eq!(retention_ms(4096, false, false, 9), 75000);
        assert_eq!(retention_ms(4096, true, false, 0), 150000);
        assert_eq!(retention_ms(4096, true, false, 1), 300000);
        assert_eq!(retention_ms(4096, true, false, 4), 600000);
    }
    #[test]
    fn event_timestamp_catch_up_cannot_authorize_a_new_user_action() {
        for tick in [0, 1, 29, 5531, u32::MAX] {
            let before = Some(tick.wrapping_sub(54));
            assert!(same_input(before, Some(tick), before));
            assert!(same_input(before, Some(tick), Some(tick)));
            assert!(!same_input(before, Some(tick), Some(tick.wrapping_add(1))));
            assert!(!same_input(before, None, Some(tick)));
            assert!(!same_input(None, None, None));
        }
    }
    #[test]
    fn ten_thousand_focus_cycles_ignore_stale_events_and_bound_reuse() {
        let mut h = Health::default();
        assert_eq!(h.reuse_tier(), 0);
        for n in 1..=10000 {
            h.begin();
            assert_eq!(h.reuse_tier(), n.min(4));
            assert!(h.next_check().is_none());
            h.bind(n);
            assert_eq!(h.frame(), n);
            assert!(!h.focused(n - 1));
            for wait in [32, 72, 144, 250] {
                assert_eq!(h.next_check(), Some(wait));
            }
            assert_eq!(h.next_check(), None);
            if n % 3 != 0 {
                assert!(h.focused(n));
                assert!(!h.focused(n));
            }
            h.close();
            assert!(!h.focused(n));
            assert_eq!(h.frame(), 0);
        }
    }
}
