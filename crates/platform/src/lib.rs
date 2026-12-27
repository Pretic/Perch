//! Host services selected at compile time. No polling service or runtime plugin loader.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
#[cfg(not(windows))]
mod portable;
#[cfg(not(windows))]
pub use portable::*;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;
#[cfg(not(any(windows, target_os = "macos")))]
mod linux;
#[cfg(not(any(windows, target_os = "macos")))]
pub use linux::*;

/// Preserve distinct Unix paths. Only the Windows host folds directory keys.
pub fn path_key(path: &std::path::Path) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        path.to_string_lossy().to_lowercase().into()
    }
    #[cfg(not(windows))]
    {
        path.to_owned()
    }
}

#[test]
fn host_case_policy() {
    use std::path::Path;
    assert_eq!(
        path_key(Path::new("A")) == path_key(Path::new("a")),
        cfg!(windows)
    );
}
