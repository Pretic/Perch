#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(any(windows, test))]
mod closing;
#[cfg(any(windows, test))]
mod destination;
#[cfg(windows)]
mod engine;
#[cfg(windows)]
#[path = "../perch/src/platform/windows/layout.rs"]
mod layout;
#[cfg(any(windows, test))]
mod payload;
#[cfg(any(windows, test))]
mod progress;
#[cfg(any(windows, test))]
mod upgrade;
#[cfg(any(windows, test))]
#[path = "../perch/src/web_policy.rs"]
mod web_policy;
#[cfg(windows)]
mod wizard;
#[cfg(windows)]
fn main() {
    wizard::run()
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows 11 x64 only")
}
