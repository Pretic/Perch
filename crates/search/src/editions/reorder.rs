//! A row may enter exactly one competition. First settle exact names in
//! parallel workflow directories, then the remaining sibling formats.
use super::markers::Markers;
use super::*;

fn workflow(parent: &str) -> Option<(&str, u8)> {
    // One *whole* terminal folder, and only inside a named parent. Never
    // strip an arbitrary prefix like "2025归档" or "二部历史资料".
    let (dir, stage) = parent.rsplit_once(['/', '\\'])?;
    // Use the same exact labels as filename recognition, without treating
    // fragments such as “甲项目最终版” as a shared workflow folder.
    let stage = workflow_label(stage);
    let status = TAGS
        .iter()
        .find(|(tag, _)| stage.eq_ignore_ascii_case(tag))?
        .1;
    let project = dir.rsplit_once(['/', '\\'])?.1;
    if project
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(3)
        .count()
        < 3
        || dir.starts_with(r"\\")
        || dir.starts_with("//")
        || [
            "documents",
            "downloads",
            "desktop",
            "projects",
            "我的文档",
            "项目资料",
            "公共资料",
            "工作资料",
            "文件夹",
        ]
        .iter()
        .any(|s| s.eq_ignore_ascii_case(project))
    {
        return None;
    }
    Some((dir, status))
}

#[derive(Clone, Copy)]
struct Row {
    index: usize,
    status: u8,
    version: Option<[u16; 3]>,
    date: Option<u32>,
}
impl Row {
    fn new(index: usize, m: Markers) -> Self {
        Self {
            index,
            status: m.status.unwrap_or(4),
            version: m.version,
            date: m.date,
        }
    }
}

fn arrange(items: &mut [Value], family: &[Row]) {
    if family.len() < 2 {
        return;
    }
    let mut order = family.to_vec();
    order.sort_by_key(|r| Reverse(r.status));
    // Unknown revisions are not inherently older. Exchange slots only
    // within a status and numbering scheme. Groups already share a year.
    let mut at = 0;
    while at < order.len() {
        let n = order[at..]
            .iter()
            .take_while(|r| r.status == order[at].status)
            .count();
        let slice = &mut order[at..at + n];
        if n > 1 {
            for numbered in [true, false] {
                let mut subset: Vec<_> = slice
                    .iter()
                    .copied()
                    .filter(|r| r.version.is_some() == numbered)
                    .collect();
                if subset.len() < 2 {
                    continue;
                }
                subset.sort_by_key(|r| Reverse((r.version, r.date)));
                for (slot, row) in slice
                    .iter_mut()
                    .filter(|r| r.version.is_some() == numbered)
                    .zip(subset)
                {
                    *slot = row;
                }
            }
        }
        at += n;
    }
    if order.iter().zip(family).all(|(a, b)| a.index == b.index) {
        return;
    }
    let moved: Vec<_> = order.into_iter().map(|r| items[r.index].take()).collect();
    for (r, value) in family.iter().zip(moved) {
        items[r.index] = value;
    }
}

type Identity = (String, String, String, String);

#[derive(Default)]
pub(super) struct Families {
    by_stem: BTreeMap<(Identity, Option<u32>), Vec<Row>>,
    by_name: BTreeMap<Identity, Vec<Row>>,
}
impl Families {
    pub(super) fn push(
        &mut self,
        i: usize,
        parent: &str,
        base: &str,
        ext: String,
        tier: &str,
        exact: bool,
    ) {
        let base = base.to_ascii_lowercase();
        if let Some((project, status)) = workflow(parent) {
            // Full names including any year, project or status in the filename
            // must match. Never exchange unrelated dates across directories.
            let key = (
                project.to_owned(),
                base.clone(),
                ext.clone(),
                tier.to_owned(),
            );
            self.by_name.entry(key).or_default().push(Row::new(
                i,
                Markers {
                    status: Some(status),
                    ..Default::default()
                },
            ));
        }
        if exact {
            return;
        }
        let (root, m) = markers::split(&base);
        if root.chars().filter(|c| c.is_alphanumeric()).take(4).count() < 4 {
            return;
        }
        let key = (parent.to_owned(), root.to_owned(), ext, tier.to_owned());
        self.by_stem
            .entry((key, m.date.map(|d| d / 10000)))
            .or_default()
            .push(Row::new(i, m));
    }

    pub(super) fn apply(self, items: &mut [Value]) {
        if self.by_name.is_empty() {
            for family in self.by_stem.into_values() {
                arrange(items, &family);
            }
            return;
        }
        let mut claimed = vec![false; items.len()];
        for family in self.by_name.into_values() {
            if family.iter().any(|r| r.status != family[0].status) {
                for row in &family {
                    claimed[row.index] = true;
                }
                arrange(items, &family);
            }
        }
        for mut family in self.by_stem.into_values() {
            family.retain(|r| !claimed[r.index]);
            arrange(items, &family);
        }
    }
}
