//! A failed directory enumeration protects that subtree, not the whole drive.
//! Scope-wide uncertainty still falls back to retaining every unseen entry.
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

const MAX_GAPS: usize = 4096;

#[derive(Default)]
pub(super) struct Gaps {
    all: bool,
    paths: HashSet<PathBuf>,
}

impl Gaps {
    pub(super) fn mark(&mut self, scope: &Path, path: Option<&Path>) {
        if self.all {
            return;
        }
        // A stream error may have no path; an unrepresentable component can
        // alias a real UTF-8 name. In either case do not guess a delete range.
        if let Some(p) = path.filter(|p| {
            self.paths.len() < MAX_GAPS
                && *p != scope
                && p.starts_with(scope)
                && p.to_str().is_some()
        }) {
            self.paths.insert(perch_platform::path_key(p));
        } else {
            self.all = true;
            self.paths.clear();
        }
    }

    pub(super) fn any(&self) -> bool {
        self.all || !self.paths.is_empty()
    }

    pub(super) fn covers(&self, path: &Path) -> bool {
        if self.all {
            return true;
        }
        #[cfg(windows)]
        let path = perch_platform::path_key(path);
        path.ancestors().any(|p| self.paths.contains(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_or_many_gaps_keep_everything() {
        let r = Path::new("volume");
        let file = r.join("report.txt");
        for p in [None, Some(r), Some(Path::new("elsewhere"))] {
            let mut gaps = Gaps::default();
            gaps.mark(r, p);
            assert!(gaps.any() && gaps.covers(&file));
        }
        let mut gaps = Gaps::default();
        gaps.mark(r, Some(&r.join("report")));
        assert!(gaps.covers(&r.join("report").join("item")));
        assert!(!gaps.covers(&file));
        for i in 0..MAX_GAPS {
            gaps.mark(r, Some(&r.join(i.to_string())));
        }
        assert!(gaps.covers(&file));
        assert!(gaps.paths.is_empty());
    }
}
