//! Popup-only, bounded lifecycle. Keep this independent of Win32 so late
//! timers, hidden pages and back-to-back launches can be exercised on any host.
//! Run separately with rustc --test --edition 2021 frame_watch.rs.
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
enum Phase {
    #[default]
    Idle,
    Starting,
    Waiting,
    Probing,
    Glass,
    Opaque,
}
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Action {
    None,
    Wait(u32),
    Probe(u64),
    Nudge(u64),
    Solid(u64),
    Stalled,
}
#[derive(Default, Debug)]
pub(crate) struct Watch {
    serial: u64,
    phase: Phase,
    due: Option<Instant>,
    rebuilt: bool,
    replayed: bool,
}

impl Watch {
    pub(crate) fn start(&mut self, now: Instant) {
        self.rebuilt = false;
        self.replayed = false;
        self.launch(now);
    }
    fn launch(&mut self, now: Instant) {
        self.phase = Phase::Starting;
        self.due = Some(now + Duration::from_secs(if self.rebuilt { 15 } else { 8 }));
    }
    pub(crate) fn stop(&mut self) {
        self.phase = Phase::Idle;
        self.due = None;
    }
    pub(crate) fn restart_once(&mut self, now: Instant) -> bool {
        if self.rebuilt {
            return false;
        }
        self.rebuilt = true;
        self.launch(now);
        true
    }
    pub(crate) fn show(&mut self, now: Instant) -> u64 {
        // The WebView posts numbers as doubles. No callback may confirm
        // another invocation, including a warm view reused before release.
        self.serial = self.serial % ((1_u64 << 53) - 1) + 1;
        self.phase = Phase::Waiting;
        self.due = Some(now + Duration::from_millis(800));
        self.serial
    }
    pub(crate) fn missed_send(&mut self, serial: u64, now: Instant) {
        if self.serial == serial && self.phase == Phase::Waiting {
            self.due = Some(now + Duration::from_millis(50));
        }
    }
    pub(crate) fn glass(&mut self, serial: u64, now: Instant) -> bool {
        if self.serial != serial || self.phase != Phase::Idle {
            return false;
        }
        self.phase = Phase::Glass;
        self.due = Some(now + Duration::from_millis(1200));
        true
    }
    pub(crate) fn acknowledge(&mut self, serial: u64, glass_frame: bool) -> Option<bool> {
        if self.serial != serial
            || glass_frame != (self.phase == Phase::Glass)
            || !(self.pending() || self.phase == Phase::Glass)
        {
            return None;
        }
        let glass = self.phase == Phase::Waiting && !self.rebuilt && !self.replayed;
        self.stop();
        Some(glass)
    }
    pub(crate) fn pending(&self) -> bool {
        matches!(self.phase, Phase::Waiting | Phase::Probing | Phase::Opaque)
    }
    pub(crate) fn allow_replay(&mut self, serial: u64, now: Instant) -> bool {
        // Only the page can tell whether the initial show event was lost.
        if serial != self.serial
            || self.replayed
            || !matches!(self.phase, Phase::Probing | Phase::Opaque)
        {
            return false;
        }
        // Keep the same serial. Even if the first message arrives very late,
        // a page that already ran init can only acknowledge its duplicate.
        self.replayed = true;
        self.phase = Phase::Waiting;
        self.due = Some(now + Duration::from_millis(800));
        true
    }
    pub(crate) fn wait(&self, now: Instant) -> Option<u32> {
        self.due.map(|d| {
            d.saturating_duration_since(now)
                .as_millis()
                .clamp(10, 20_000) as u32
        })
    }
    pub(crate) fn tick(&mut self, now: Instant) -> Action {
        let Some(due) = self.due else {
            return Action::None;
        };
        // KillTimer cannot recall a WM_TIMER already in the queue.
        if now < due {
            return Action::Wait(self.wait(now).unwrap_or(10));
        }
        self.due = None;
        match self.phase {
            Phase::Starting => Action::Stalled,
            Phase::Glass => {
                self.stop();
                Action::Solid(self.serial)
            }
            Phase::Waiting => {
                self.phase = Phase::Probing;
                self.due = Some(now + Duration::from_millis(1800));
                Action::Probe(self.serial)
            }
            Phase::Probing => {
                // A delayed frame or active IME is not a crash. Keep the
                // existing document, do not replay commands or clear text.
                self.phase = Phase::Opaque;
                Action::Nudge(self.serial)
            }
            _ => Action::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }
    #[test]
    fn only_current_visible_show_can_enable_the_backdrop() {
        let now = Instant::now();
        let mut watch = Watch::default();
        for _ in 0..10000 {
            watch.start(now);
            let old = watch.show(now);
            watch.stop();
            assert_eq!(watch.acknowledge(old, false), None);
            assert_eq!(watch.tick(now + ms(5000)), Action::None);
            watch.start(now);
            let id = watch.show(now);
            assert_eq!(watch.acknowledge(old, false), None);
            assert_eq!(watch.tick(now + ms(20)), Action::Wait(780));
            assert_eq!(watch.acknowledge(id, false), Some(true));
            assert_eq!(watch.acknowledge(id, false), None);
            assert_eq!(watch.tick(now + ms(5000)), Action::None);
        }
    }
    #[test]
    fn slow_but_live_page_never_rebuilds_or_reinitializes_on_its_own() {
        let mut watch = Watch::default();
        let now = Instant::now();
        watch.start(now);
        let id = watch.show(now);
        assert!(!watch.allow_replay(id, now));
        assert_eq!(watch.tick(now + ms(801)), Action::Probe(id));
        assert_eq!(watch.tick(now + ms(2700)), Action::Nudge(id));
        assert_eq!(watch.tick(now + ms(50000)), Action::None);
        assert_eq!(watch.acknowledge(id, false), Some(false));
        assert!(!watch.allow_replay(id, now));
    }
    #[test]
    fn lost_show_is_replayable_once_and_only_after_a_matching_probe() {
        let mut watch = Watch::default();
        let now = Instant::now();
        watch.start(now);
        let id = watch.show(now);
        watch.missed_send(id, now);
        assert_eq!(watch.tick(now + ms(50)), Action::Probe(id));
        assert!(!watch.allow_replay(id + 1, now));
        assert!(watch.allow_replay(id, now));
        assert_eq!(watch.tick(now + ms(800)), Action::Probe(id));
        assert!(!watch.allow_replay(id, now));
        assert_eq!(watch.acknowledge(id, false), Some(false));
    }
    #[test]
    fn transient_compositor_requires_a_second_live_frame() {
        let mut watch = Watch::default();
        let now = Instant::now();
        watch.start(now);
        let id = watch.show(now);
        assert_eq!(watch.acknowledge(id, false), Some(true));
        assert!(watch.glass(id, now));
        assert_eq!(watch.acknowledge(id + 1, false), None);
        assert_eq!(watch.tick(now + ms(1200)), Action::Solid(id));
        assert_eq!(watch.acknowledge(id, false), None);
        watch.start(now);
        let next = watch.show(now);
        assert_eq!(watch.acknowledge(next, false), Some(true));
        assert!(watch.glass(next, now));
        assert_eq!(watch.acknowledge(next, false), None);
        assert_eq!(watch.acknowledge(next, true), Some(false));
        assert_eq!(watch.tick(now + ms(1200)), Action::None);
    }
    #[test]
    fn cold_start_recovers_once_without_inheriting_stale_frames() {
        let mut watch = Watch::default();
        let now = Instant::now();
        watch.start(now);
        assert_eq!(watch.tick(now + ms(8000)), Action::Stalled);
        assert!(watch.restart_once(now + ms(8000)));
        assert_eq!(watch.tick(now + ms(8001)), Action::Wait(14999));
        assert_eq!(watch.tick(now + ms(23000)), Action::Stalled);
        assert!(!watch.restart_once(now + ms(23000)));
        watch.stop();
        watch.start(now);
        let id = watch.show(now);
        assert!(watch.restart_once(now));
        assert_eq!(watch.acknowledge(id, false), None);
        let recovered = watch.show(now);
        assert_eq!(watch.acknowledge(recovered, false), Some(false));
    }
}
