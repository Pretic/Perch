use std::path::PathBuf;
pub const HOST: &str = std::env::consts::OS;
pub fn profile_root() -> anyhow::Result<PathBuf> {
    let base = match std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        Some(p) => p,
        None => super::portable::home()?.join(".local/share"),
    };
    Ok(base.join("Perch"))
}
