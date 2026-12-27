//! Folder transfers may be renamed by Explorer even after a successful
//! vacancy check. Only the Shell's final notification proves the output path.
use super::*;

#[derive(Default)]
pub(super) struct Transfer {
    matched: bool,
    failed: bool,
    other: Option<PathBuf>,
}
impl Transfer {
    pub(super) fn record(&mut self, expected: &Path, ok: bool, actual: Option<PathBuf>) {
        self.failed |= !ok;
        let Some(path) = actual else { return };
        if key(&path) == key(expected) {
            self.matched = true;
        } else if path.parent().map(key) == expected.parent().map(key) {
            // A child callback cannot establish the name of the top folder.
            self.other = Some(path);
        }
    }
    pub(super) fn verify(&self) -> Result<()> {
        if let Some(path) = &self.other {
            bail!(
                "Windows 返回的目标与确认位置不同，请核对实际位置「{}」，不要重复操作",
                path.display()
            );
        }
        ensure!(
            self.matched && !self.failed,
            "Windows 未确认目标位置或未完整执行，请先检查原位置和目标文件夹"
        );
        Ok(())
    }
}
