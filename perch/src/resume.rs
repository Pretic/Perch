//! One short-lived quick-search page. Independent of the disposable WebView.
//! Never save it in SQLite or use it to turn an arbitrary path into an open request.
use serde_json::Value;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Slot {
    generation: u64,
    page: Option<(Instant, Value)>,
}
#[derive(Default)]
pub struct Memory(Mutex<Slot>);

fn valid(page: &Value, opened_path: &str) -> Option<()> {
    let q = page["q"].as_str()?;
    let chosen = usize::try_from(page["chosen"].as_u64()?).ok()?;
    let items = page["items"].as_array()?;
    let offset = page["offset"].as_u64()?;
    let marked = page["opened"].as_array()?;
    if !matches!(page["mode"].as_str()?, "file" | "keyword")
        || q.trim().is_empty()
        || q.len() > 4096
        || q.contains('\0')
        || items.len() > 36
        || chosen >= items.len()
        || offset > i32::MAX as u64
        || offset % 36 != 0
        || page["total"].as_u64()? < offset + items.len() as u64
        || items[chosen]["path"].as_str()? != opened_path
        || items
            .iter()
            .any(|x| x["id"].as_i64().is_none() || !x["path"].is_string() || !x["name"].is_string())
        || marked.len() > 24
        || marked.iter().any(|p| !p.is_string())
        || !(0.0..=100_000.0).contains(&page["scrollTop"].as_f64()?)
        || serde_json::to_vec(page).ok()?.len() > 384 * 1024
    {
        return None;
    }
    Some(())
}
impl Memory {
    // Reserve in UI event order. Shell operations finish on workers and may
    // complete after Esc, a scope change or another open. Newest intent wins.
    pub fn reserve(&self) -> u64 {
        let mut slot = self.0.lock().unwrap();
        slot.generation = slot.generation.wrapping_add(1);
        slot.generation
    }
    pub fn clear(&self) {
        let mut slot = self.0.lock().unwrap();
        slot.generation = slot.generation.wrapping_add(1);
        slot.page = None;
    }
    pub fn commit(&self, ticket: u64, page: &Value, path: &str, minutes: u64) {
        let next = if matches!(minutes, 2 | 10 | 30) && valid(page, path).is_some() {
            Some((
                Instant::now() + Duration::from_secs(minutes * 60),
                page.clone(),
            ))
        } else {
            None
        };
        let mut slot = self.0.lock().unwrap();
        if slot.generation == ticket {
            slot.page = next;
        }
    }
    pub fn expire(&self) {
        if let Ok(mut slot) = self.0.try_lock() {
            if slot
                .page
                .as_ref()
                .is_some_and(|(end, _)| *end <= Instant::now())
            {
                slot.page = None;
            }
        }
    }
    #[cfg(any(windows, test))]
    pub fn restore(&self) -> Option<Value> {
        let mut slot = self.0.lock().unwrap();
        if let Some((end, page)) = &slot.page {
            if *end > Instant::now() {
                return Some(page.clone());
            }
        }
        slot.page = None;
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const PATH: &str = "E:\\项目\\隐患.docx";
    fn page() -> Value {
        json!({"q":"隐患","mode":"keyword","chosen":0,"offset":36,"total":40,
            "items":[{"name":"隐患.docx","path":PATH,"id":-2,"text":"现场隐患"}],"live":true,
            "opened":[PATH],"scrollTop":94.5})
    }
    #[test]
    fn snapshot_survives_hide_but_not_expiration_or_opt_out() {
        let m = Memory::default();
        let initial = page();
        for minutes in [2, 10, 30] {
            m.commit(m.reserve(), &initial, PATH, minutes);
            assert_eq!(m.restore(), Some(initial.clone()));
            assert_eq!(m.restore(), Some(initial.clone()));
            m.0.lock().unwrap().page.as_mut().unwrap().0 = Instant::now();
            assert_eq!(m.restore(), None);
        }
        m.commit(m.reserve(), &initial, PATH, 0);
        assert_eq!(m.restore(), None);
        m.commit(m.reserve(), &initial, PATH, 2);
        m.0.lock().unwrap().page.as_mut().unwrap().0 = Instant::now();
        m.expire();
        assert!(m.0.lock().unwrap().page.is_none());
    }
    #[test]
    fn esc_and_newer_opens_invalidate_pending_workers() {
        let m = Memory::default();
        let cancelled = m.reserve();
        m.clear();
        m.commit(cancelled, &page(), PATH, 10);
        assert!(m.restore().is_none());
        let old = m.reserve();
        let mut new = page();
        new["mode"] = json!("file");
        m.commit(m.reserve(), &new, PATH, 10);
        m.commit(old, &page(), PATH, 10);
        assert_eq!(m.restore(), Some(new));
    }
    #[test]
    fn only_the_corresponding_bounded_page_can_be_resumed() {
        assert_eq!(valid(&page(), "another"), None);
        for (field, bad) in [
            ("offset", json!(3)),
            ("mode", json!("follow")),
            ("q", json!("  ")),
            ("chosen", json!(2)),
            ("total", json!(36)),
            ("scrollTop", json!(-4)),
        ] {
            let mut value = page();
            value[field] = bad;
            assert_eq!(valid(&value, PATH), None);
        }
        let mut value = page();
        value["items"][0]["text"] = json!("a".repeat(384 * 1024));
        assert_eq!(valid(&value, PATH), None);
    }
}
