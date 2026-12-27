//! A visible quick-search session can temporarily lend focus to the native
//! selection tools. The editor is independent; never capture a hidden popup
//! or activate it over another app. No text or pixels are held here.
#[derive(Default, Clone, Copy)]
pub(crate) struct Loan {
    owner: usize,
    front: bool,
}

#[derive(PartialEq, Eq, Debug)]
pub(crate) enum Return {
    Ignore,
    Focus,
    Recheck,
}
impl Loan {
    pub fn begin(owner: usize, visible: bool, front: bool, pinned: bool, follow: bool) -> Self {
        if visible && !follow && (front || pinned) {
            Self { owner, front }
        } else {
            Self::default()
        }
    }
    pub fn active(self) -> bool {
        self.owner != 0
    }
    pub fn finish(&mut self, owner: usize, can_restore: bool, local: bool) -> Return {
        if !self.active() || self.owner != owner {
            return Return::Ignore;
        }
        let prior = std::mem::take(self);
        if prior.front && can_restore && local {
            Return::Focus
        } else {
            Return::Recheck
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_matching_native_capture_can_return_focus() {
        for bits in 0u8..64 {
            let (visible, front, pinned, follow, restore, local) = (
                bits & 1 != 0,
                bits & 2 != 0,
                bits & 4 != 0,
                bits & 8 != 0,
                bits & 16 != 0,
                bits & 32 != 0,
            );
            let mut loan = Loan::begin(7, visible, front, pinned, follow);
            let expects = visible && !follow && (pinned || front);
            assert_eq!(loan.active(), expects);
            assert_eq!(loan.finish(42, true, true), Return::Ignore);
            assert_eq!(loan.active(), expects);
            let end = loan.finish(7, restore, local);
            assert_eq!(end == Return::Focus, expects && front && restore && local);
            assert_eq!(end == Return::Ignore, !expects);
            assert!(!loan.active());
            assert_eq!(loan.finish(7, true, true), Return::Ignore);
        }
    }
    #[test]
    fn repeat_cancel_and_rearm_do_not_leak_focus() {
        let mut loan = Loan::default();
        for i in 1..=10_000 {
            assert!(!loan.active());
            loan = Loan::begin(i, true, true, false, false);
            assert!(loan.active());
            if i % 3 == 0 {
                loan = Loan::default();
            }
            let outcome = loan.finish(i, true, i % 2 == 0);
            assert_eq!(outcome == Return::Focus, i % 3 != 0 && i % 2 == 0);
        }
    }
}
