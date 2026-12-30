pub mod archive_input;
pub mod auth;
pub mod commandline;
pub mod display;
pub(crate) mod desktop_services;
pub(crate) mod download_servers;
#[cfg(any(test, target_os = "macos"))]
pub(crate) mod desktop_open;
#[cfg(all(windows, not(test)))]
pub(crate) mod efficiency;
pub(crate) mod filesystem;
pub mod http;
pub(crate) mod http_cache;
pub(crate) mod launcher_log;
#[cfg(target_os = "linux")]
pub(crate) mod linux_file_drag;
pub mod local_peer;
#[cfg(target_os = "macos")]
pub mod macos_menu;
#[cfg(target_os = "macos")]
pub(crate) mod macos_open;
#[cfg(target_os = "macos")]
pub(crate) mod macos_file_drag;
#[cfg(windows)]
pub(crate) mod windows_alt_menu;
#[cfg(all(windows, not(debug_assertions)))]
pub(crate) mod windows_console;
#[cfg(windows)]
pub(crate) mod windows_file_drag;
pub mod msa;
pub mod progress;
pub mod shortcut;
pub(crate) mod task_batch;
pub(crate) mod self_update;
pub(crate) mod updater_cli;
mod package_update;
#[cfg(any(target_os = "macos", test))]
mod bundle_update;
