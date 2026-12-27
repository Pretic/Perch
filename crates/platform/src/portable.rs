use anyhow::{Context, Result};
use std::path::PathBuf;
pub(crate) fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .context("无法确定个人数据目录，请显式指定 --data")
}
// Portable CLI runs only on request. It does not install a background service.
pub fn hidden(m: &std::fs::Metadata) -> bool {
    m.is_symlink()
}
pub fn on_battery() -> bool {
    false
}
pub fn background_thread() {}
pub struct LowIo;
impl LowIo {
    pub fn enter() -> Self {
        Self
    }
}
