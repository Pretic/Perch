//! Passive observation of **one** dialog → Explorer → same dialog trip.
//! Keep this deterministic and independent of HWNDs for non-Windows tests.
//! The actual source is intentionally never a suggestion, favorite or MRU.
#[derive(Copy, Clone, Debug)]
pub(crate) enum Focus<D, E> {
    Picker(D),
    Explorer(E),
    Switcher,
    Other,
}

#[derive(Copy, Clone, Debug)]
pub(crate) enum Trip<D, E> {
    Idle,
    Armed(D),
    Away(D, E),
    Returned(D, E),
}
impl<D: Copy + Eq, E: Copy> Trip<D, E> {
    pub(crate) fn observe(&mut self, focus: Focus<D, E>) {
        use Trip::*;
        *self = match focus {
            Focus::Other => Idle,
            // The Alt+Tab switcher and taskbar are transient, not destinations.
            Focus::Switcher => *self,
            Focus::Picker(now) => match *self {
                Away(d, e) | Returned(d, e) if d == now => Returned(d, e),
                _ => Armed(now),
            },
            Focus::Explorer(e) => match *self {
                Idle => Idle,
                // Last *explicitly* focused Explorer wins, even if a previous
                // return was too fast for the main thread's debounce timer.
                Armed(d) | Away(d, _) | Returned(d, _) => Away(d, e),
            },
        };
    }
    pub(crate) fn take(&mut self, now: D) -> Option<E> {
        let source = match *self {
            Self::Returned(d, e) if d == now => Some(e),
            _ => None,
        };
        // A first probe may arrive after a picker finished creating its address
        // controls. Arm it now. Duplicate activations can never repeat a jump.
        *self = Self::Armed(now);
        source
    }
}

#[cfg(test)]
mod tests {
    use super::{Focus::*, Trip};
    #[test]
    fn opening_a_picker_never_borrows_an_old_explorer() {
        let mut trip = Trip::Idle;
        trip.observe(Explorer(1));
        trip.observe(Picker(2));
        assert_eq!(trip.take(2), None);
        trip.observe(Picker(2));
        assert_eq!(trip.take(2), None);
    }
    #[test]
    fn quick_alt_tab_returns_once_to_the_same_picker() {
        let mut trip = Trip::Idle;
        for signal in [
            Picker(1),
            Switcher,
            Explorer(9),
            Explorer(8),
            Switcher,
            Picker(1),
            Picker(1),
        ] {
            trip.observe(signal);
        }
        assert_eq!(trip.take(1), Some(8));
        trip.observe(Picker(1));
        assert_eq!(trip.take(1), None);
        trip.observe(Explorer(3));
        trip.observe(Picker(1));
        assert_eq!(trip.take(1), Some(3));
    }
    #[test]
    fn foreign_windows_and_replaced_dialogs_cancel() {
        for signal in [Other, Picker(3)] {
            let mut trip = Trip::Idle;
            trip.observe(Picker(1));
            trip.observe(Explorer(2));
            trip.observe(signal);
            trip.observe(Picker(1));
            assert_eq!(trip.take(1), None);
        }
        let mut trip = Trip::Idle;
        trip.observe(Picker((1, 10)));
        trip.observe(Explorer(2));
        trip.observe(Picker((1, 10)));
        assert_eq!(trip.take((1, 11)), None);
    }
    #[test]
    fn stale_debounced_returns_are_replaced_or_dropped() {
        let mut trip = Trip::Idle;
        // A late-created dialog can be armed during its first steady probe.
        assert_eq!(trip.take(1), None);
        for signal in [Explorer(7), Picker(1), Explorer(8), Picker(1)] {
            trip.observe(signal);
        }
        assert_eq!(trip.take(1), Some(8));
        for signal in [Explorer(9), Picker(1), Other, Picker(1)] {
            trip.observe(signal);
        }
        assert_eq!(trip.take(1), None);
    }
}
