//! One bounded, process-local receipt. A held slot protects the gap between
//! WebView submission and the worker taking the job, including a slow queue.
use super::*;
static STATE: Mutex<Option<Value>> = Mutex::new(None);

pub(crate) struct Write {
    number: usize,
}
pub(crate) fn latest() -> Option<Value> {
    STATE.lock().unwrap().clone()
}
pub(crate) fn busy() -> bool {
    STATE
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|r| r["running"] == true)
}
pub(crate) fn dismiss(number: u64) {
    let mut state = STATE.lock().unwrap();
    if state
        .as_ref()
        .is_some_and(|v| v["number"] == number && v["running"] == false)
    {
        *state = None;
    }
}
impl Write {
    pub(crate) fn reserve(popup: bool) -> Result<Self> {
        use std::sync::atomic::AtomicUsize;
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let mut state = STATE.lock().unwrap();
        ensure!(
            !state.as_ref().is_some_and(|r| r["running"] == true),
            "请等待当前文件操作完成"
        );
        let number = NEXT.fetch_add(1, SeqCst);
        *state = Some(json!({"event":"fileReceipt","number":number,"running":true,
            "popup":popup,"message":"正在处理文件，请稍候…"}));
        Ok(Self { number })
    }
    pub(crate) fn finish(&self, result: &Result<Value>) {
        let mut state = STATE.lock().unwrap();
        let Some(r) = state
            .as_mut()
            .filter(|r| r["number"] == self.number && r["running"] == true)
        else {
            return;
        };
        r["running"] = json!(false);
        match result {
            Ok(v) => {
                r["message"] = v["message"].clone();
                r["destination"] = v["destination"].clone();
            }
            Err(e) => {
                r["failed"] = json!(true);
                r["message"] = json!(format!("{e:#}"));
            }
        }
    }
}
impl Drop for Write {
    fn drop(&mut self) {
        self.finish(&Err(anyhow::anyhow!("任务未返回结果，请核对文件状态。")));
    }
}

#[test]
fn reserve_blocks_exit_and_preserves_final_status() -> Result<()> {
    let write = Write::reserve(true)?;
    let n = write.number as u64;
    assert!(busy() && Write::reserve(false).is_err());
    dismiss(n);
    assert!(busy());
    write.finish(&Ok(json!({"message":"已完成"})));
    assert!(!busy());
    let next = Write::reserve(false)?;
    drop(write);
    assert!(busy());
    let m = next.number as u64;
    drop(next);
    dismiss(n);
    assert_eq!(latest().unwrap()["failed"], true);
    dismiss(m);
    assert!(latest().is_none());
    Ok(())
}
