//! Bounded spillover for explicit file events. A positive match can only
//! request a re-read of an already in-scope document, never exclude a file,
//! grant access or publish text. Allocated only when the exact set overflows.
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

const BITS: usize = 1 << 21;

#[derive(Default)]
pub(crate) struct Hints(Vec<u64>);

fn slots(p: &Path) -> [usize; 4] {
    let mut h = DefaultHasher::new();
    #[cfg(windows)]
    perch_platform::path_key(p).hash(&mut h);
    #[cfg(not(windows))]
    p.hash(&mut h);
    let hash = h.finish();
    let step = ((hash >> 32) as usize) | 1;
    std::array::from_fn(|i| (hash as usize).wrapping_add(step.wrapping_mul(i)) & (BITS - 1))
}

impl Hints {
    pub(crate) fn mark(&mut self, p: &Path) {
        if self.0.is_empty() {
            self.0.resize(BITS / 64, 0);
        }
        for i in slots(p) {
            self.0[i / 64] |= 1u64 << (i % 64);
        }
    }
    pub(super) fn active(&self) -> bool {
        !self.0.is_empty()
    }
    pub(crate) fn matches(&self, p: &Path) -> bool {
        self.active()
            && slots(p)
                .iter()
                .all(|&i| self.0[i / 64] & (1u64 << (i % 64)) != 0)
    }
    pub(super) fn merge(&mut self, other: Self) {
        if !self.active() {
            *self = other;
        } else {
            for (a, b) in self.0.iter_mut().zip(other.0) {
                *a |= b;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_spill_preserves_every_event_after_merge() {
        let (mut one, mut two) = (Hints::default(), Hints::default());
        assert!(!one.active() && !one.matches(Path::new("empty")));
        for i in 0..100_000 {
            let set = if i % 2 == 0 { &mut one } else { &mut two };
            set.mark(Path::new(&format!("目录/{i}.txt")));
        }
        one.merge(two);
        one.merge(Hints::default());
        assert_eq!(one.0.len() * 8, 256 * 1024);
        for i in 0..100_000 {
            assert!(one.matches(Path::new(&format!("目录/{i}.txt"))));
        }
        let extra = (0..10_000)
            .filter(|i| one.matches(Path::new(&format!("其他/{i}.txt"))))
            .count();
        assert!(extra < 100, "unexpectedly broad re-read scope: {extra}");
    }
}
