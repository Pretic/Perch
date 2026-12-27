//! A search can match tens of thousands of documents. Keep the initial
//! results and incomplete tail immediately available. Freeze only full
//! overflow pages, in memory, preserving the original hit even after edits.
use super::*;

const PAGE: usize = 64;

#[derive(Default)]
pub(super) struct Hits {
    head: Vec<Value>,
    published: usize,
    pages: Vec<Page>,
    tail: Vec<Value>,
}

enum Page {
    Raw(Vec<Value>),
    Packed { bytes: Vec<u8>, size: usize },
}
impl Page {
    fn seal(items: Vec<Value>) -> Self {
        // Do not depend on compression to deliver results. Fall back to
        // the original page for exceptionally large or incompressible data.
        let Ok(raw) = serde_json::to_vec(&items) else {
            return Self::Raw(items);
        };
        if raw.len() <= 2 * 1024 * 1024 {
            if let Ok(mut bytes) = zstd::bulk::compress(&raw, 1) {
                if bytes.len() < raw.len() {
                    bytes.shrink_to_fit();
                    return Self::Packed {
                        bytes,
                        size: raw.len(),
                    };
                }
            }
        }
        Self::Raw(items)
    }
    fn append(&self, dst: &mut Vec<Value>, from: usize, n: usize) -> Result<()> {
        match self {
            Self::Raw(values) => dst.extend_from_slice(&values[from..from + n]),
            Self::Packed { bytes, size } => {
                let raw = zstd::bulk::decompress(bytes, *size)?;
                let page = serde_json::from_slice::<Vec<Value>>(&raw)?;
                ensure!(page.len() == PAGE, "搜索结果页已失效，请重新搜索");
                dst.extend(page.into_iter().skip(from).take(n));
            }
        }
        Ok(())
    }
}
impl Hits {
    // Never move a row after the user has had the chance to select it.
    // Rank only newly collected head rows before their first publication.
    pub(super) fn publish(&mut self, q: &str) {
        if self.published < self.head.len() {
            names::rerank_versions(q, &mut self.head[self.published..]);
            self.published = self.head.len();
        }
    }
    pub(super) fn push(&mut self, value: Value) {
        if self.head.len() < PAGE {
            self.head.push(value);
            return;
        }
        self.tail.push(value);
        if self.tail.len() == PAGE {
            self.pages.push(Page::seal(std::mem::take(&mut self.tail)));
        }
    }
    pub(super) fn len(&self) -> usize {
        self.head.len() + self.pages.len() * PAGE + self.tail.len()
    }
    pub(super) fn read(&self, offset: usize, limit: usize) -> Result<Vec<Value>> {
        let len = self.len().saturating_sub(offset).min(limit);
        let mut items = Vec::with_capacity(len);
        let mut at = offset;
        while items.len() < len {
            let from = at % PAGE;
            let n = (len - items.len()).min(PAGE - from);
            match at / PAGE {
                0 => items.extend_from_slice(&self.head[from..from + n]),
                i if i <= self.pages.len() => self.pages[i - 1].append(&mut items, from, n)?,
                _ => items.extend_from_slice(&self.tail[from..from + n]),
            }
            at += n;
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revisions_cannot_replace_a_published_row() -> Result<()> {
        let mut hits = Hits::default();
        for (id,suffix) in [(1,"模板"),(2,"初稿"),(3,"终稿"),(4,"备份")] {
            let name = format!("年度稽核方案-{suffix}.docx");
            hits.push(json!({"id":id,"path":format!("d/{name}"),"name":name,"source":"全文索引"}));
            if id % 2 == 0 { hits.publish("年度") }
        }
        let ids: Vec<_> = hits.read(0, 4)?.iter().map(|v| v["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, [2,1,3,4]);
        Ok(())
    }
    #[test]
    fn pages_preserve_snapshot_and_cross_boundaries() -> Result<()> {
        let mut hits = Hits::default();
        let mut expected = Vec::new();
        for id in 0..333 {
            let v = json!({"id":id-100,"text":format!("示例🚲\n文本{id}"),"copies":[{"path":"D:/中文/a.xlsx"}]});
            expected.push(v.clone());
            hits.push(v);
            if [0, 63, 64, 126, 127, 128, 192, 256, 332].contains(&id) {
                for offset in [0, 1, 48, 63, 64, 65, 125, 128, 180, 256, 332, usize::MAX] {
                    for n in [0, 1, 36, 60, 64, 133, 200] {
                        let lo = offset.min(expected.len());
                        assert_eq!(
                            hits.read(offset, n)?,
                            expected[lo..(lo + n).min(expected.len())]
                        );
                    }
                }
            }
        }
        assert!(matches!(hits.pages[0], Page::Packed { .. }));
        Ok(())
    }
}
