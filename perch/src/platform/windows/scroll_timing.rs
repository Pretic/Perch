//! Wheel-driven bursts with a bounded easing tail. Pauses preserve the selection.
use std::time::Instant;

// Win32 user timers clamp to 10 ms, and WM_TIMER is delivered after input.
// A coalesced post on the input path keeps a burst of high-rate wheel
// messages from starving sampling, without raising system timer resolution.
pub(super) const SAMPLE_MS: u32 = 10;

#[derive(Default)]
pub(super) struct Cadence {
    posted: bool,
    last: Option<Instant>,
}

impl Cadence {
    pub(super) fn post_due(&self, now: Instant) -> bool {
        !self.posted && self.due(now)
    }
    pub(super) fn posted(&mut self, ok: bool) {
        self.posted = ok;
    }
    fn due(&self, now: Instant) -> bool {
        self.last
            .is_none_or(|at| now.duration_since(at).as_micros() >= 8_000)
    }
    pub(super) fn sample(&mut self, now: Instant) -> bool {
        if !self.due(now) {
            return false;
        }
        self.last = Some(now);
        true
    }
}
const STILL_MS: u32 = 320;
const RETRY_MS: u32 = 600;
const MAX_TAIL_MS: u32 = 2400;

pub(super) struct Clock {
    input: Instant,
    motion: Instant,
}

impl Clock {
    pub(super) fn start(now: Instant) -> Self {
        Self {
            input: now,
            motion: now,
        }
    }

    // Stop screen reads when the wheel settles. Keep the preview and
    // accepted pixels intact until explicit completion or inactivity expiry.
    pub(super) fn more_frames(&mut self, now: Instant, motion: Option<isize>) -> bool {
        if motion.is_some_and(|n| n != 0) {
            self.motion = now;
        }
        let wait = if motion.is_some() { STILL_MS } else { RETRY_MS };
        now.duration_since(self.motion).as_millis() < wait as u128
            && now.duration_since(self.input).as_millis() < MAX_TAIL_MS as u128
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_wheel_burst_does_not_depend_on_low_priority_timers() {
        let begin = Instant::now();
        let mut cadence = Cadence::default();
        let mut count = 0;
        for ms in 0..100 {
            let now = begin + Duration::from_millis(ms);
            if cadence.post_due(now) {
                cadence.posted(true);
                assert!(!cadence.post_due(now));
                cadence.posted(false);
                assert!(cadence.sample(now));
                count += 1;
            }
            assert!(!cadence.sample(now)); // queued timer at the same instant
        }
        assert_eq!(count, 13);
    }

    #[test]
    fn sample_inertial_tail_then_pause_without_finishing() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut clock = Clock::start(start);
        assert!(clock.more_frames(at(24), Some(0)));
        assert!(!clock.more_frames(at(320), Some(0)));
        clock = Clock::start(at(400));
        for t in [424, 600, 790, 990] {
            assert!(clock.more_frames(at(t), Some(6)));
        }
        assert!(clock.more_frames(at(1200), Some(0)));
        assert!(!clock.more_frames(at(1310), Some(0)));
        // User can inspect the preview and continue in either direction.
        clock = Clock::start(at(6100));
        assert!(clock.more_frames(at(6120), Some(-300)));
        assert!(!clock.more_frames(at(6500), Some(0)));
    }

    #[test]
    fn bounded_sampling_on_unaligned_or_animating_content() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut clock = Clock::start(start);
        assert!(clock.more_frames(at(300), None));
        assert!(!clock.more_frames(at(600), None));
        assert!(!clock.more_frames(at(2400), Some(1)));
    }
}
