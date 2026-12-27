#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
fn main() {
    // A stale client configuration must not start the desktop or open the profile.
    if std::env::args_os().skip(1).any(|s| s == "--mcp-stdio") {
        return;
    }
    perch_engine::run_host()
}
#[cfg(not(windows))]
fn main() -> anyhow::Result<()> {
    // Ignore the retired invocation while preserving the CLI's literal search terms.
    if std::env::args_os().nth(1).is_some_and(|s| s == "--mcp-stdio") {
        return Ok(());
    }
    perch_engine::run_host()
}
