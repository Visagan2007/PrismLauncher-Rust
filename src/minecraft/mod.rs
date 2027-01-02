//! Minecraft installation and launch from verified game and loader metadata.

use std::time::Duration;

mod assets_libs;
pub(crate) mod custom_commands;
mod component_profile;
mod launch;
mod legacy_applet;
mod legacy_lwjgl;
pub(crate) use legacy_applet::run_internal_host;
mod library_order;
pub(crate) use library_order::compare_versions;
pub(crate) mod profiler;
#[cfg(any(target_os = "linux", test))]
mod linux_performance;
#[cfg(windows)]
mod windows_native_path;

pub(crate) fn supports_demo(version: &str) -> bool {
    library_order::compare_versions(version, "1.3.1").is_ge()
}
mod loaders;
mod log_format;
mod runtime_libraries;
pub(crate) mod models;
pub(crate) mod offline;
mod server_lookup;
mod server_ping;
#[cfg(test)]
mod tests;

pub(crate) use assets_libs::{copy_hash, request_maven_sha1};
pub(crate) use custom_commands::LaunchCommands;
#[cfg(test)]
pub(crate) use launch::java_executable_with_path;
pub(crate) use launch::{
    DEFAULT_JAVA_EXECUTABLE, GameProcessState, LaunchChecks, MissingJava, download_instance_files_with_progress,
    launch_with_progress, supports_world_join, validate_launch_profile,
};
pub use loaders::{loader_version_details, versions};
pub(crate) use log_format::LogLevel;
pub(crate) use models::LaunchTarget;
pub use models::{LaunchSettings, LaunchSkin, LoaderVersionInfo, Session, Version};
pub(crate) use server_ping::ping_server;

const METADATA_LIMIT: u64 = 16 * 1024 * 1024;
const MAVEN_LIBRARY_LIMIT: u64 = 256 * 1024 * 1024;
const MANIFEST_FRESHNESS: Duration = Duration::from_secs(24 * 60 * 60);
/// Largest single file accepted from a native library archive.
const NATIVE_FILE_LIMIT: u64 = 256 * 1024 * 1024;
/// Longest log line held in memory; longer output is split into several lines.
const MAX_LOG_LINE: usize = 64 * 1024;
/// How long to keep draining game output after the process exits, in case a
/// stray descendant still holds the pipes open.
const OUTPUT_DRAIN_GRACE: Duration = Duration::from_secs(2);
const DOWNLOAD_ATTEMPTS: u32 = 3;
const DEFAULT_MINECRAFT_PORT: u16 = 25565;
