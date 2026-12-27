use std::path::PathBuf;
pub const HOST: &str = "macos";
pub fn profile_root() -> anyhow::Result<PathBuf> {
    Ok(super::portable::home()?.join("Library/Application Support/Perch"))
}
