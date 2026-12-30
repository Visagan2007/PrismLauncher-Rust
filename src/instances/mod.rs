use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    env,
    ffi::OsString,
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::{Builder, TempDir};

use crate::minecraft::{LaunchCommands, LaunchTarget};
use crate::system::progress::TaskProgress;

mod archive;
mod atlauncher;
pub mod components;
pub mod config_overrides;
mod flame;
mod flame_export;
mod ftb;
mod ftb_app;
mod ftb_legacy;
mod groups;
pub(crate) mod icon;
pub(crate) mod ini;
mod jarmods;
mod linked_copy;
#[cfg(windows)]
mod listing_poll;
mod managed;
mod mrpack;
pub mod resources;
pub(crate) mod resource_import;
pub mod servers_dat;
mod technic;
mod trash;
#[cfg(test)]
mod tests;

pub(crate) use archive::{ArchiveKind, plain_copy_entry};
pub(crate) use linked_copy::{CopyCapabilities, InstanceCopyMode};
#[cfg(windows)]
pub(crate) use linked_copy::run_internal_link_helper;
pub(crate) use flame_export::FlameExportOptions;
use archive::{copy_directory, safe_zip_path};
pub(crate) use atlauncher::{
    AtlAsset, AtlInstallOptions, atlauncher_loader_choices, atlauncher_selected_mods,
    download_atlauncher_asset_for_job, validate_atlauncher_manual_file,
};
pub(crate) use flame::{
    FlameInstallOptions, FlameOrigin, FlameUpdateOptions, PreparedFlamePack, validate_flame_file,
};
pub(crate) use ftb::{FtbDownloads, FtbInstallOptions, ftb_curseforge_references};
pub(crate) use ftb_app::{FtbAppPack, FtbAppScan, scan_ftb_app};
pub(crate) use ftb_legacy::LegacyFtbInstallOptions;
pub(crate) use icon::{
    install_icon_from_raw_bytes, install_icon_image, sanitize_icon_key,
};
#[cfg(test)]
use groups::GROUPS;
use ini::{CONFIG, Ini, ProfileConfig, quote_ini, read_config, read_optional, write_atomic, write_config_value};
#[cfg(test)]
use ini::MAX_TEXT_FILE;
pub(crate) use jarmods::{
    add_jar_mod, is_local_jar_mod, merge_local_jar_mods, replace_minecraft_jar, resolve_jar_mods,
};
#[cfg(test)]
pub(crate) use jarmods::jar_mod_paths;
pub(crate) use managed::ManagedPack;
pub use mrpack::{
    MrpackExportOptions, MrpackInstallOptions, MrpackOrigin, MrpackUpdateOptions, PreparedMrpack,
};
pub(crate) use technic::{TechnicArchive, TechnicInstallOptions};
pub(crate) use trash::{DeleteMode, EMPTY_HISTORY, RestoredInstance};

const PACK: &str = "mmc-pack.json";
const TRASH: &str = ".prism-rust-trash";
const SUPPORTED_LOADERS: &[&str] = &["net.fabricmc.fabric-loader", "org.quiltmc.quilt-loader"];
const OTHER_LOADERS: &[&str] = &[
    "net.minecraftforge",
    "net.neoforged",
    "com.mumfrey.liteloader",
];

#[derive(Clone, Debug)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub group: String,
    pub version: String,
    pub icon: String,
    pub path: PathBuf,
    pub total_time_played: i64,
    pub last_time_played: i64,
    pub last_launch_time: i64,
    pub(crate) instance_roots: Arc<[PathBuf]>,
}

pub(crate) struct InstanceListing {
    pub instances: Vec<Instance>,
    pub instance_uuids: HashMap<String, uuid::Uuid>,
    pub collapsed_groups: HashSet<String>,
    pub group_icons: HashMap<String, String>,
    pub stamp: u64,
}

struct DiscoveredInstance {
    id: String,
    path: PathBuf,
    config_len: u64,
    config_modified: Option<SystemTime>,
}

fn retain_unique_instance_ids(paths: &mut Vec<DiscoveredInstance>) {
    // Discovery already orders each root. A strictly increasing sequence
    // under the ID comparison rules cannot contain duplicates.
    if paths.windows(2).all(|pair| {
        let (a, b) = (&pair[0].id, &pair[1].id);
        if cfg!(windows) {
            a.is_ascii() && b.is_ascii()
                && a.bytes().map(|c| c.to_ascii_lowercase())
                    .cmp(b.bytes().map(|c| c.to_ascii_lowercase())).is_lt()
        } else {
            a < b
        }
    }) {
        return;
    }
    // Interleaved roots and Unicode case folding still need the original
    // first-match rule, including when equal IDs are far apart.
    let mut seen = HashSet::with_capacity(paths.len());
    paths.retain(|item| seen.insert(if cfg!(windows) { item.id.to_lowercase() } else { item.id.clone() }));
}

pub(crate) struct InstanceCopyOptions<'a> {
    pub mode: InstanceCopyMode,
    pub group: &'a str,
    pub icon: &'a str,
    pub keep_playtime: bool,
    pub copy_game_options: bool,
    pub copy_saves: bool,
    pub copy_resource_packs: bool,
    pub copy_shader_packs: bool,
    pub copy_servers: bool,
    pub copy_mods: bool,
    pub copy_screenshots: bool,
}

/// Qt's case-insensitive QRegularExpression supports PCRE2 lookarounds and
/// backreferences. Match UTF-8 subjects and treat an engine error as no match.
pub(crate) struct PathFilter(pcre2::bytes::Regex);

impl PathFilter {
    pub(crate) fn new(pattern: &str) -> Result<Self> {
        Ok(Self(pcre2::bytes::RegexBuilder::new()
            .utf(true)
            .caseless(true)
            .jit_if_available(true)
            .build(pattern)?))
    }

    pub(crate) fn is_match(&self, text: &str) -> bool {
        self.0.is_match(text.as_bytes()).unwrap_or(false)
    }
}

impl InstanceCopyOptions<'_> {
    fn excluded_paths(&self) -> Result<Option<PathFilter>> {
        let mut excluded = Vec::new();
        for (keep, paths) in [
            (self.copy_saves, &["saves"][..]),
            (self.copy_game_options, &["options.txt"][..]),
            (self.copy_resource_packs, &["resourcepacks", "texturepacks"][..]),
            (self.copy_shader_packs, &["shaderpacks"][..]),
            (
                self.copy_servers,
                &["servers.dat", "servers.dat_old", "server-resource-packs"][..],
            ),
            (self.copy_mods, &["coremods", "mods", "config"][..]),
            (self.copy_screenshots, &["screenshots"][..]),
        ] {
            if !keep {
                excluded.extend_from_slice(paths);
            }
        }
        if excluded.is_empty() {
            return Ok(None);
        }
        // Prism searches the relative copy path for these case-insensitive patterns.
        let pattern = format!("[.]?minecraft/(?:{})", excluded.join("|"));
        Ok(Some(PathFilter::new(&pattern)?))
    }
}

impl Instance {
    pub(crate) fn persisted_uuid(&self) -> Option<uuid::Uuid> {
        instance_uuid(&read_config(&self.path).ok()?)
    }

    pub fn statusbar_description(&self, show_playtime: bool, hours_only: bool) -> String {
        let mut desc = format!("Minecraft {}", self.version);
        if !show_playtime {
            return desc;
        }
        if self.last_time_played > 0 && self.last_launch_time > 0 {
            let date = format_epoch_date(self.last_launch_time);
            let last_dur = prettify_duration(self.last_time_played, hours_only);
            desc.push_str(&format!(", last played on {date} for {last_dur}"));
        }
        if self.total_time_played > 0 {
            let total_dur = prettify_duration(self.total_time_played, hours_only);
            desc.push_str(&format!(", total played for {total_dur}"));
        }
        desc
    }

    fn game_directory_entry(&self) -> (PathBuf, io::Result<fs::Metadata>) {
        let directory = self.path.join("minecraft");
        let metadata = directory.symlink_metadata();
        if metadata.is_err() {
            let legacy = self.path.join(".minecraft");
            if let Ok(meta) = legacy.symlink_metadata()
                && (meta.is_dir() || meta.is_symlink())
            {
                return (legacy, Ok(meta));
            }
        }
        (directory, metadata)
    }

    pub fn game_dir(&self) -> PathBuf {
        self.game_directory_entry().0
    }

    pub fn checked_game_dir(&self) -> Result<PathBuf> {
        let (path, metadata) = self.game_directory_entry();
        // Retry a failed primary lookup after checking the legacy location.
        match metadata.or_else(|_| path.symlink_metadata()) {
            Ok(metadata) if !plain_copy_entry(&metadata) => {
                linked_copy::validate_linked_game_root(self, &path)?;
            }
            Ok(metadata) => ensure!(metadata.is_dir(), "Invalid game folder {}", path.display()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(path)
    }

    pub(crate) fn reload_for_launch(&self, path: PathBuf) -> Result<Self> {
        load_instance_profile(self.id.clone(), path, self.group.clone(), false, self.instance_roots.clone())
    }

    #[cfg(test)]
    pub(crate) fn java_settings(&self) -> Result<InstanceJavaSettings> {
        Ok(InstanceJavaSettings::from_ini(&read_config(&self.path)?))
    }

    pub(crate) fn profiler(&self) -> Result<String> {
        Ok(read_config(&self.path)?.get("Profiler").unwrap_or_default())
    }

    pub fn launch_overrides(&self) -> Result<LaunchOverrides> {
        let ini = read_config(&self.path)?;
        let java = InstanceJavaSettings::from_ini(&ini);
        let mut overrides = java.launch_overrides();
        if java.override_memory {
            // The editor can recover malformed values, but launch still reports active errors.
            if overrides.min_mb.is_none() {
                overrides.min_mb = ini.memory("MinMemAlloc", "MinMemoryAlloc")?;
            }
            if overrides.max_mb.is_none() {
                overrides.max_mb = ini.memory("MaxMemAlloc", "MaxMemoryAlloc")?;
            }
            overrides.low_mem_warning = Some(ini.boolean("LowMemWarning").unwrap_or(true));
        }
        if ini.enabled("JoinServerOnLaunch") {
            overrides.target = ini
                .get("JoinServerOnLaunchAddress")
                .filter(|address| !address.is_empty())
                .map(LaunchTarget::Server)
                .or_else(|| {
                    ini.get("JoinWorldOnLaunch")
                        .filter(|world| !world.is_empty())
                        .map(LaunchTarget::World)
                });
        }
        overrides.commands = read_instance_commands(&ini);
        let override_window = ini.enabled("OverrideWindow");
        let override_lifecycle = ini.enabled("OverrideMiscellaneous");
        overrides.window = override_window.then(|| {
            let dimension = |name, alias, fallback| {
                ini.get(name)
                    .or_else(|| ini.get(alias))
                    .and_then(|value| value.parse().ok())
                    .filter(|value| (1..=16_384).contains(value))
                    .unwrap_or(fallback)
            };
            let maximized = if ini.get("LaunchMaximized").is_some() {
                ini.enabled("LaunchMaximized")
            } else {
                ini.enabled("MCWindowMaximize")
            };
            let (default_width, default_height) = crate::system::display::default_window_size();
            GameWindow {
                width: dimension("MinecraftWinWidth", "MCWindowWidth", default_width),
                height: dimension("MinecraftWinHeight", "MCWindowHeight", default_height),
                maximized,
            }
        });
        overrides.close_after_launch = override_lifecycle.then(|| ini.enabled("CloseAfterLaunch"));
        overrides.quit_after_game_stop = override_lifecycle.then(|| ini.enabled("QuitAfterGameStop"));
        overrides.console = ini.enabled("OverrideConsole").then(|| ConsoleOverrides {
            show_console: ini.enabled("ShowConsole"),
            show_console_on_error: ini.boolean("ShowConsoleOnError").unwrap_or(true),
            auto_close_console: ini.enabled("AutoCloseConsole"),
        });
        overrides.record_game_time = ini
            .enabled("OverrideGameTime")
            .then(|| ini.boolean("RecordGameTime").unwrap_or(true) && ini.boolean("CountGameTime").unwrap_or(true));
        overrides.online_fixes = ini
            .enabled("OverrideLegacySettings")
            .then(|| ini.enabled("OnlineFixes"));
        overrides.native_libs = ini.enabled("OverrideNativeWorkarounds").then(|| NativeLibraryOverrides {
            glfw: ini
                .enabled("UseNativeGLFW")
                .then(|| ini.get("CustomGLFWPath").unwrap_or_default().trim().to_owned()),
            openal: ini
                .enabled("UseNativeOpenAL")
                .then(|| ini.get("CustomOpenALPath").unwrap_or_default().trim().to_owned()),
            sdl: ini
                .enabled("UseNativeSDL")
                .then(|| ini.get("CustomSDLPath").unwrap_or_default().trim().to_owned()),
        });
        overrides.performance = ini.enabled("OverridePerformance").then(|| PerformanceOverrides {
            enable_feral_gamemode: ini.enabled("EnableFeralGamemode"),
            enable_mangohud: ini.enabled("EnableMangoHud"),
            use_discrete_gpu: ini.enabled("UseDiscreteGpu"),
            use_zink: ini.enabled("UseZink"),
        });
        overrides.env = ini
            .enabled("OverrideEnv")
            .then(|| {
                ini.get("Env")
                    .map(|raw| config_overrides::parse_env_json(&raw))
                    .unwrap_or_default()
            });
        overrides.account_id = ini
            .enabled("UseAccountForInstance")
            .then(|| ini.get("InstanceAccountId"))
            .flatten()
            .filter(|id| !id.trim().is_empty());
        Ok(overrides)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ConsoleOverrides {
    pub show_console: bool,
    pub show_console_on_error: bool,
    pub auto_close_console: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NativeLibraryOverrides {
    pub glfw: Option<String>,
    pub openal: Option<String>,
    pub sdl: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PerformanceOverrides {
    pub enable_feral_gamemode: bool,
    pub enable_mangohud: bool,
    pub use_discrete_gpu: bool,
    pub use_zink: bool,
}

#[derive(Debug, Default)]
pub struct LaunchOverrides {
    pub java: Option<String>,
    pub ignore_java_compatibility: Option<bool>,
    pub jvm_args: Option<String>,
    pub min_mb: Option<u32>,
    pub max_mb: Option<u32>,
    pub low_mem_warning: Option<bool>,
    pub(crate) target: Option<LaunchTarget>,
    pub(crate) commands: Option<LaunchCommands>,
    pub(crate) window: Option<GameWindow>,
    pub close_after_launch: Option<bool>,
    pub quit_after_game_stop: Option<bool>,
    pub console: Option<ConsoleOverrides>,
    pub record_game_time: Option<bool>,
    pub online_fixes: Option<bool>,
    pub native_libs: Option<NativeLibraryOverrides>,
    pub performance: Option<PerformanceOverrides>,
    pub(crate) env: Option<Vec<(String, String)>>,
    pub(crate) account_id: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct InstanceJavaSettings {
    pub override_location: bool,
    pub java_path: Option<String>,
    pub ignore_compatibility: Option<bool>,
    pub override_args: bool,
    pub jvm_args: Option<String>,
    pub override_memory: bool,
    pub min_mb: Option<u32>,
    pub max_mb: Option<u32>,
}

impl InstanceJavaSettings {
    fn from_ini(ini: &Ini) -> Self {
        Self {
            override_location: ini.enabled("OverrideJavaLocation"),
            java_path: ini.get("JavaPath"),
            ignore_compatibility: ini.boolean("IgnoreJavaCompatibility"),
            override_args: ini.enabled("OverrideJavaArgs"),
            jvm_args: ini.get("JvmArgs"),
            override_memory: ini.enabled("OverrideMemory"),
            min_mb: ini.memory("MinMemAlloc", "MinMemoryAlloc").ok().flatten(),
            max_mb: ini.memory("MaxMemAlloc", "MaxMemoryAlloc").ok().flatten(),
        }
    }

    pub(crate) fn launch_overrides(&self) -> LaunchOverrides {
        let mut overrides = LaunchOverrides::default();
        if self.override_location {
            overrides.java = self.java_path.clone().filter(|path| !path.trim().is_empty());
            overrides.ignore_java_compatibility = self.ignore_compatibility;
        }
        if self.override_args {
            overrides.jvm_args = self.jvm_args.clone();
        }
        if self.override_memory {
            overrides.min_mb = self.min_mb;
            overrides.max_mb = self.max_mb;
        }
        overrides
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct GameWindow {
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

fn read_instance_commands(ini: &Ini) -> Option<LaunchCommands> {
    let overrides = ini.get("OverrideCommands").map_or_else(
        || ini.enabled("OverrideLaunchCmd"),
        |_| ini.enabled("OverrideCommands"),
    );
    overrides.then(|| LaunchCommands {
        pre_load: ini
            .get("PreLoadCommand")
            .or_else(|| ini.get("PreLoadCmd"))
            .unwrap_or_default(),
        pre_launch: ini
            .get("PreLaunchCommand")
            .or_else(|| ini.get("PreLaunchCmd"))
            .unwrap_or_default(),
        wrapper: ini.get("WrapperCommand").unwrap_or_default(),
        post_exit: ini
            .get("PostExitCommand")
            .or_else(|| ini.get("PostExitCmd"))
            .unwrap_or_default(),
    })
}

#[derive(Clone, Debug)]
pub(crate) struct InstanceTemplate {
    directory: PathBuf,
    warnings: Arc<Mutex<Vec<String>>>,
}

impl InstanceTemplate {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self { directory, warnings: Default::default() }
    }

    pub(crate) fn warning(&self) -> Option<String> {
        let warnings = self.warnings.lock().ok()?;
        (!warnings.is_empty()).then(|| format!(
            "The instance was created with only part of the template.\n\n{}",
            warnings.join("\n"),
        ))
    }

    #[cfg(windows)]
    pub(crate) fn contains_symbolic_link(directory: &Path) -> bool {
        let mut pending = vec![directory.to_path_buf()];
        while let Some(directory) = pending.pop() {
            if let Ok(entries) = fs::read_dir(directory) {
                for entry in entries.flatten() {
                    let Ok(metadata) = fs::symlink_metadata(entry.path()) else { continue };
                    if metadata.is_symlink() {
                        return true;
                    }
                    if metadata.is_dir() && plain_copy_entry(&metadata) {
                        pending.push(entry.path());
                    }
                }
            }
        }
        false
    }

    fn warn(&self, error: impl std::fmt::Display) {
        let message = error.to_string();
        log::warn!(target: "launcher::jobs", "Copy instance template: {message}");
        if let Ok(mut warnings) = self.warnings.lock() {
            warnings.push(message);
        }
    }

    fn apply(&self, store: &Store, instance: &Instance) -> Result<()> {
        let metadata = fs::symlink_metadata(&self.directory)?;
        ensure!(metadata.is_dir() && plain_copy_entry(&metadata), "Invalid template directory {}", self.directory.display());
        let source = self.directory.canonicalize()?;
        ensure!(
            !store.instances.starts_with(&source) && !source.starts_with(&instance.path),
            "The template directory overlaps the staging directory or contains the instance store"
        );
        self.copy_directory(&source, &instance.checked_game_dir()?)
    }

    fn copy_directory(&self, source: &Path, target: &Path) -> Result<()> {
        if !target.exists() {
            fs::create_dir(target)?;
        }
        let metadata = fs::symlink_metadata(target)?;
        ensure!(metadata.is_dir() && plain_copy_entry(&metadata), "Invalid template destination {}", target.display());
        for entry in sorted_entries(source)? {
            let from = entry.path();
            let to = target.join(entry.file_name());
            let result = (|| -> Result<()> {
                let metadata = fs::symlink_metadata(&from)?;
                if metadata.is_symlink() {
                    return copy_template_link(&from, &to, &metadata);
                }
                ensure!(plain_copy_entry(&metadata), "Unsupported reparse point");
                if metadata.is_dir() {
                    self.copy_directory(&from, &to)?;
                } else if metadata.is_file() {
                    if let Ok(existing) = fs::symlink_metadata(&to) {
                        ensure!(existing.is_file() && plain_copy_entry(&existing), "Destination is not a regular file");
                    }
                    fs::copy(&from, &to)?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                self.warn(format_args!("{}: {error:#}", from.display()));
            }
        }
        Ok(())
    }
}

fn copy_template_link(source: &Path, destination: &Path, _metadata: &fs::Metadata) -> Result<()> {
    let link = fs::read_link(source)?;
    let parent = destination.parent().context("Invalid template link destination")?;
    let stage = tempfile::tempdir_in(parent)?;
    let staged_link = stage.path().join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(link, &staged_link)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, symlink_dir, symlink_file};
        if _metadata.file_type().is_symlink_dir() {
            symlink_dir(link, &staged_link)?;
        } else {
            symlink_file(link, &staged_link)?;
        }
    }
    fs::rename(&staged_link, destination)?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Store {
    pub root: PathBuf,
    instances: PathBuf,
    primary_instances: PathBuf,
    additional_instances: Vec<InstanceRoot>,
    icons: PathBuf,
    template: Option<InstanceTemplate>,
}

#[derive(Clone, Debug)]
struct InstanceRoot {
    configured: PathBuf,
    canonical: Option<PathBuf>,
}

pub fn default_root() -> PathBuf {
    if let Some(path) = env::var_os("PRISM_RUST_DIR").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    #[cfg(target_os = "linux")]
    if let Some(image) = env::var_os("APPIMAGE").map(PathBuf::from)
        && image.is_absolute() && image.is_file()
        && let Some(root) = portable_data_root(&image, "linux")
    {
        return root;
    }
    if let Ok(executable) = env::current_exe()
        && let Some(root) = portable_data_root(&executable, env::consts::OS)
    {
        return root;
    }
    if cfg!(target_os = "linux") && let Some(root) = crate::system::desktop_services::snap_data_root(
        env::var_os("SNAP").as_deref(), env::var_os("SNAP_USER_COMMON").as_deref(),
    ) {
        return root;
    }
    let home = env::var_os("HOME").map(PathBuf::from);
    let platform_data = if cfg!(target_os = "macos") {
        home.map(|path| path.join("Library/Application Support"))
    } else if cfg!(windows) {
        env::var_os("APPDATA").map(PathBuf::from)
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home.map(|path| path.join(".local/share")))
    };
    platform_data
        .unwrap_or_else(|| PathBuf::from("."))
        .join("PrismRust")
}

fn portable_data_root(executable: &Path, os: &str) -> Option<PathBuf> {
    let directory = executable.parent()?;
    let roots = match os {
        "windows" => [Some(directory), None],
        "linux" | "freebsd" | "openbsd" => {
            // The upstream layout uses bin/. The Rust release can also be a
            // standalone executable placed directly beside portable.txt.
            if directory.file_name().is_some_and(|name| name == "bin") {
                [directory.parent(), Some(directory)]
            } else {
                [Some(directory), None]
            }
        }
        _ => return None,
    };
    roots.into_iter().flatten().find_map(|root| {
        let user_data = root.join("UserData");
        if user_data.is_dir() {
            Some(user_data)
        } else {
            root.join("portable.txt").is_file().then(|| root.to_path_buf())
        }
    })
}

impl Store {
    pub(crate) fn remember_automatic_java(
        &self,
        instance: &Instance,
        previous_override: Option<&str>,
        path: &Path,
    ) -> Result<bool> {
        let _lock = self.lock()?;
        let directory = self.checked_instance(instance)?;
        let mut config = read_config(&directory)?;
        let existing = InstanceJavaSettings::from_ini(&config).launch_overrides().java;
        if existing.as_deref().map(str::trim) != previous_override {
            return Ok(false);
        }
        let path = path.to_str().context("Java runtime path is not valid Unicode")?;
        config.set("OverrideJavaLocation", "true");
        config.set("JavaPath", path);
        config.set("AutomaticJava", "true");
        write_atomic(&directory.join(CONFIG), (config.lines.join("\n") + "\n").as_bytes())?;
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) fn set_instance_java_settings(
        &self,
        instance: &Instance,
        settings: &InstanceJavaSettings,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let directory = self.checked_instance(instance)?;
        let mut ini = read_config(&directory)?;
        let original = ini.lines.clone();
        for (key, enabled) in [
            ("OverrideJavaLocation", settings.override_location),
            ("OverrideJavaArgs", settings.override_args),
            ("OverrideMemory", settings.override_memory),
        ] {
            if ini.enabled(key) != enabled {
                ini.set(key, if enabled { "true" } else { "false" });
            }
        }
        for (key, enabled, value) in [
            (
                "JavaPath",
                settings.override_location,
                settings.java_path.as_deref(),
            ),
            (
                "IgnoreJavaCompatibility",
                settings.override_location,
                settings
                    .ignore_compatibility
                    .map(|ignore| if ignore { "true" } else { "false" }),
            ),
            (
                "JvmArgs",
                settings.override_args,
                settings.jvm_args.as_deref(),
            ),
        ] {
            if !enabled {
                continue;
            }
            if let Some(value) = value {
                ensure!(!value.contains('\0'), "Invalid NUL in {key}");
                if ini.get(key).as_deref() != Some(value) {
                    ini.set(key, value);
                }
            } else {
                ini.remove(key);
            }
        }
        if settings.override_memory {
            for (key, alias, value) in [
                ("MinMemAlloc", "MinMemoryAlloc", settings.min_mb),
                ("MaxMemAlloc", "MaxMemoryAlloc", settings.max_mb),
            ] {
                if let Some(value) = value {
                    if ini.memory(key, alias).ok().flatten() != Some(value) {
                        let key = if ini.get(key).is_none() && ini.get(alias).is_some() {
                            alias
                        } else {
                            key
                        };
                        ini.set(key, &value.to_string());
                    }
                } else {
                    ini.remove(key);
                    ini.remove(alias);
                }
            }
        }
        if ini.lines == original {
            return Ok(());
        }
        write_atomic(
            &directory.join(CONFIG),
            (ini.lines.join("\n") + "\n").as_bytes(),
        )
    }

    #[cfg(test)]
    pub(crate) fn set_game_window_override(
        &self,
        instance: &Instance,
        window: Option<GameWindow>,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let directory = self.checked_instance(instance)?;
        let mut ini = read_config(&directory)?;
        ini.set(
            "OverrideWindow",
            if window.is_some() { "true" } else { "false" },
        );
        if let Some(window) = window {
            ensure!(
                (1..=16_384).contains(&window.width) && (1..=16_384).contains(&window.height),
                "Invalid game window size"
            );
            ini.set(
                "LaunchMaximized",
                if window.maximized { "true" } else { "false" },
            );
            ini.set("MinecraftWinWidth", &window.width.to_string());
            ini.set("MinecraftWinHeight", &window.height.to_string());
        }
        write_atomic(
            &directory.join(CONFIG),
            (ini.lines.join("\n") + "\n").as_bytes(),
        )
    }

    pub(crate) fn set_launch_commands(
        &self,
        instance: &Instance,
        commands: Option<&LaunchCommands>,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let directory = self.checked_instance(instance)?;
        let mut ini = read_config(&directory)?;
        ini.set(
            "OverrideCommands",
            if commands.is_some() { "true" } else { "false" },
        );
        if let Some(commands) = commands {
            for (key, value) in [
                ("PreLoadCommand", &commands.pre_load),
                ("PreLaunchCommand", &commands.pre_launch),
                ("WrapperCommand", &commands.wrapper),
                ("PostExitCommand", &commands.post_exit),
            ] {
                ensure!(!value.contains('\0'), "Invalid NUL in {key}");
                ini.set(key, value);
            }
        }
        write_atomic(
            &directory.join(CONFIG),
            (ini.lines.join("\n") + "\n").as_bytes(),
        )
    }

    pub fn new(root: PathBuf) -> Result<Self> {
        Self::open_with_settings(root).map(|(store, _)| store)
    }

    /// Return the native settings already parsed for instance directory selection.
    pub(crate) fn open_with_settings(root: PathBuf) -> Result<(Self, Option<serde_json::Map<String, Value>>)> {
        fs::create_dir_all(&root)
            .with_context(|| format!("Create data folder {}", root.display()))?;
        let root = root.canonicalize()?;
        let rust_settings = read_optional(&root.join("prism-rust.json"))?
            .and_then(|source| serde_json::from_str::<serde_json::Map<String, Value>>(&source).ok());
        let rust_instances = rust_settings.as_ref()
            .and_then(|source| source.get("instances_folder").and_then(Value::as_str));
        let additional = rust_settings.as_ref()
            .and_then(|settings| settings.get("additional_instance_dirs"))
            .and_then(|value| Vec::<String>::deserialize(value).ok());
        // A failure reading the primary path is fatal. Additional roots have
        // always been an optional fallback when the native primary is set.
        let legacy = if rust_instances.is_none() {
            ini::read_launcher_config(&root)?
        } else if additional.is_none() {
            ini::read_launcher_config(&root).ok().flatten()
        } else {
            None
        };
        let legacy_instances = if rust_instances.is_none() {
            legacy.as_ref().and_then(|config| config.get("InstanceDir"))
        } else {
            None
        };
        let instances_relative = rust_instances.or(legacy_instances.as_deref())
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .unwrap_or("instances");
        let instances = root.join(instances_relative);
        let additional = additional
            .or_else(|| legacy.as_ref()
                .and_then(|config| config.get("AdditionalInstanceDirs"))
                .and_then(|value| serde_json::from_str(&value).ok()))
            .unwrap_or_default();
        let store = Self::with_instance_dirs(root, instances, &additional)?;
        Ok((store, rust_settings))
    }

    pub(crate) fn with_instance_dirs(root: PathBuf, instances: PathBuf, additional: &[String]) -> Result<Self> {
        fs::create_dir_all(&root)
            .with_context(|| format!("Create data folder {}", root.display()))?;
        let root = root.canonicalize()?;
        if !instances.exists() {
            fs::create_dir_all(&instances)?;
        }
        ensure!(
            is_directory(&instances),
            "Invalid instances folder {}",
            instances.display()
        );
        let instances = instances.canonicalize()?;
        ensure!(
            !root.starts_with(&instances),
            "The instances folder cannot contain the launcher data folder",
        );
        let icons = root.join("icons");
        let mut store = Self {
            root,
            instances: instances.clone(),
            primary_instances: instances,
            additional_instances: Vec::new(),
            icons,
            template: None,
        };
        for directory in additional.iter().map(|value| value.trim()).filter(|value| !value.is_empty()) {
            let configured = store.root.join(directory);
            let canonical = configured.canonicalize().ok();
            store.additional_instances.push(InstanceRoot { configured, canonical });
        }
        store.recover_interrupted_pack_updates()?;
        let roots = store.available_roots();
        for directory in roots.iter().skip(1) {
            let mut scoped = store.clone();
            scoped.instances = directory.clone();
            if let Err(error) = scoped.recover_interrupted_pack_updates() {
                log::warn!("Recover additional instance directory: {error:#}");
            }
        }
        // An instance symlink can point outside all configured instance roots. An update
        // there stages beside its actual directory, even if a crash temporarily broke the link.
        for directory in &roots {
            let Ok(entries) = sorted_matching_entries(directory, |entry| {
                entry.file_type().is_ok_and(|kind| kind.is_symlink())
            }) else { continue };
            for entry in entries {
                let Ok(target) = fs::read_link(entry.path()) else { continue };
                let target = directory.join(target);
                let Some(id) = target.file_name().and_then(|name| name.to_str()).filter(|id| is_instance_id(id)) else { continue };
                let Some(parent) = target.parent().and_then(|path| path.canonicalize().ok()) else { continue };
                if roots.iter().any(|root| parent.join(id).starts_with(root)) { continue; }
                let mut scoped = store.clone();
                scoped.instances = parent;
                if let Err(error) = scoped.recover_interrupted_pack_updates_for(Some(id)) {
                    log::warn!("Recover linked instance update: {error:#}");
                }
            }
        }
        Ok(store)
    }

    fn available_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.primary_instances.clone()];
        for entry in &self.additional_instances {
            let Ok(canonical) = entry.configured.canonicalize() else { continue };
            if entry.canonical.as_ref().is_some_and(|previous| previous != &canonical)
                || self.root.starts_with(&canonical)
                || !is_directory(&canonical)
                || roots.contains(&canonical)
            {
                continue;
            }
            roots.push(canonical);
        }
        roots
    }

    pub(crate) fn for_location(&self, location: &Path) -> Result<Self> {
        let directory = self.root.join(location).canonicalize()
            .with_context(|| format!("Instance directory {} is unavailable", location.display()))?;
        ensure!(self.available_roots().contains(&directory), "Instance directory is no longer configured");
        let mut scoped = self.clone();
        scoped.instances = directory;
        scoped.check_instances_dir()?;
        Ok(scoped)
    }

    pub(crate) fn matches_locations(&self, primary: &Path, additional: &[String]) -> bool {
        primary.canonicalize().is_ok_and(|path| path == self.primary_instances)
            && self.additional_instances.iter().map(|entry| entry.configured.clone())
                .eq(additional.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| self.root.join(s)))
    }

    pub(crate) fn conflicting_instance_folder(&self, id: &str) -> Option<PathBuf> {
        self.available_roots().into_iter().map(|root| root.join(id))
            .find(|path| path.symlink_metadata().is_ok())
    }

    pub(crate) fn for_instance(&self, instance: &Instance) -> Result<Self> {
        let directory = self.checked_instance(instance)?;
        self.for_location(directory.parent().context("Missing instance directory")?)
    }

    fn for_instance_update(&self, instance: &Instance) -> Result<(Self, PathBuf)> {
        let source = self.checked_instance(instance)?.canonicalize()?;
        ensure!(!self.root.starts_with(&source)
            && !self.available_roots().iter().any(|root| root.starts_with(&source)),
            "Cannot replace an instance directory containing launcher data or another instance root");
        let mut scoped = self.clone();
        scoped.instances = source.parent().context("Missing physical instance directory")?.to_owned();
        scoped.check_instances_dir()?;
        ensure!(source.file_name().and_then(|name| name.to_str()).is_some_and(is_instance_id),
            "Invalid physical instance folder name");
        Ok((scoped, source))
    }

    fn instance_config_metadata(
        path: &Path,
        roots: &[PathBuf],
        metadata: &fs::Metadata,
        scratch: &mut OsString,
    ) -> Option<fs::Metadata> {
        let valid = if plain_copy_entry(metadata) {
            metadata.is_dir()
        } else {
            path.canonicalize().is_ok_and(|target| {
                is_directory(&target) && !roots.iter().any(|root| target.starts_with(root))
            })
        };
        if !valid {
            return None;
        }
        listing_file(scratch, path, CONFIG).symlink_metadata().ok().filter(fs::Metadata::is_file)
    }

    fn valid_instance_path(path: &Path, roots: &[PathBuf]) -> bool {
        path.symlink_metadata().is_ok_and(|metadata| {
            Self::instance_config_metadata(path, roots, &metadata, &mut OsString::new()).is_some()
        })
    }

    fn discover_instance_paths(&self, mut watchable: Option<&mut bool>) -> Result<Vec<DiscoveredInstance>> {
        self.check_primary_instances_dir()?;
        let roots = self.available_roots();
        let mut discovered = Vec::new();
        let mut config_path = OsString::new();
        for root in &roots {
            let start = discovered.len();
            let scan = fs::read_dir(root).and_then(|entries| {
                for entry in entries {
                    let entry = entry?;
                    let Ok(id) = entry.file_name().into_string() else { continue };
                    if !is_instance_id(&id) { continue; }
                    let path = root.join(&id);
                    // On Windows enumeration already supplies non-following
                    // metadata. Only the read-only poll uses that snapshot.
                    let metadata = if cfg!(windows) && watchable.is_some() {
                        entry.metadata().or_else(|_| path.symlink_metadata())
                    } else {
                        path.symlink_metadata()
                    };
                    let config = metadata.as_ref().ok().and_then(|m| {
                        Self::instance_config_metadata(&path, &roots, m, &mut config_path)
                    });
                    // A subtree notification cannot cover linked profiles or
                    // reliably report when an unreadable profile recovers.
                    if let Some(eligible) = &mut watchable {
                        **eligible &= metadata.as_ref().is_ok_and(|m| {
                            plain_copy_entry(m) && (!m.is_dir() || config.is_some())
                        });
                    }
                    if let Some(config) = config {
                        discovered.push(DiscoveredInstance {
                            id, path, config_len: config.len(), config_modified: config.modified().ok(),
                        });
                    }
                }
                Ok(())
            });
            if let Err(error) = scan {
                if root == &self.primary_instances { return Err(error.into()); }
                discovered.truncate(start);
                log::warn!("Skip unavailable instance directory {}: {error:#}", root.display());
                continue;
            }
            // Preserve the original filename order within each root before
            // resolving duplicates, including case-insensitive Windows IDs.
            discovered[start..].sort_unstable_by(|a, b| {
                std::ffi::OsStr::new(&a.id).cmp(std::ffi::OsStr::new(&b.id))
            });
        }
        retain_unique_instance_ids(&mut discovered);
        Ok(discovered)
    }

    fn instance_path(&self, id: &str) -> Option<PathBuf> {
        if !is_instance_id(id) { return None; }
        let roots = self.available_roots();
        roots.iter().map(|root| root.join(id))
            .find(|path| Self::valid_instance_path(path, &roots))
    }

    fn id_available(&self, id: &str) -> Result<bool> {
        for root in self.available_roots() {
            match root.join(id).symlink_metadata() {
                Ok(_) => return Ok(false),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(true)
    }

    fn next_instance_id(&self, name: &str) -> Result<String> {
        let base = sanitize_folder_id(name);
        for ordinal in 0..=9000 {
            let id = if ordinal == 0 { base.clone() } else { format!("{base}({ordinal})") };
            if self.id_available(&id)? { return Ok(id); }
        }
        bail!("No free folder name for {base}")
    }

    pub(crate) fn with_icons_dir(mut self, icons: PathBuf) -> Self {
        self.icons = icons;
        self
    }

    pub(crate) fn with_instance_template(mut self, template: Option<InstanceTemplate>) -> Self {
        self.template = template;
        self
    }

    pub(crate) fn icons_dir(&self) -> &Path {
        &self.icons
    }

    pub(crate) fn export_settings(&self, instance: &Instance) -> Result<crate::instances::ini::Ini> {
        read_config(&self.checked_instance(instance)?)
    }

    pub(crate) fn save_export_settings(
        &self,
        instance: &Instance,
        settings: &[(&str, Option<&str>)],
        blocked: Option<&str>,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let directory = self.checked_instance(instance)?;
        let mut ini = read_config(&directory)?;
        for (key, value) in settings {
            if let Some(value) = value {
                ini.set(key, value);
            } else {
                ini.remove(key);
            }
        }
        if !settings.is_empty() {
            write_atomic(&directory.join(CONFIG), (ini.lines.join("\n") + "\n").as_bytes())?;
        }
        if let Some(blocked) = blocked {
            write_atomic(&directory.join(".packignore"), blocked.as_bytes())?;
        }
        Ok(())
    }

    pub fn instances_dir(&self) -> &Path {
        &self.instances
    }

    #[cfg(any(test, not(windows)))]
    pub(crate) fn listing_stamp(&self) -> Result<u64> {
        let hash = self.listing_hasher();
        let paths = self.discover_instance_paths(Some(&mut false))?;
        Ok(Self::hash_listing_paths(hash, &paths, |_, _| {}))
    }

    #[cfg(not(windows))]
    pub(crate) fn listing_poller(&self) -> impl FnMut() -> Result<u64> + '_ {
        || self.listing_stamp()
    }

    fn listing_hasher(&self) -> DefaultHasher {
        let mut hash = DefaultHasher::new();
        file_stamp(&self.root.join(groups::GROUPS)).hash(&mut hash);
        // Older installations can retain the group file in the instance root.
        file_stamp(&self.primary_instances.join(groups::GROUPS)).hash(&mut hash);
        hash
    }

    fn hash_listing_paths(
        mut hash: DefaultHasher,
        paths: &[DiscoveredInstance],
        mut record_stamp: impl FnMut(&DiscoveredInstance, Option<(u64, Option<SystemTime>)>),
    ) -> u64 {
        paths.len().hash(&mut hash);
        let mut pack = OsString::new();
        let record = |item: &DiscoveredInstance| {
            let DiscoveredInstance { id, path, config_len, config_modified } = item;
            let stamp = file_stamp(listing_file(&mut pack, path, PACK));
            record_stamp(item, stamp);
            (id, path, config_len, config_modified, stamp).hash(&mut hash);
        };
        // Discovery sorts each root. Only interleaved roots need another
        // ordering pass, and their original precedence must stay intact.
        if paths.is_sorted_by(|a, b| a.id <= b.id) {
            paths.iter().for_each(record);
        } else {
            let mut profiles: Vec<_> = paths.iter().collect();
            profiles.sort_unstable_by(|a, b| a.id.cmp(&b.id));
            profiles.into_iter().for_each(record);
        }
        hash.finish()
    }

    #[cfg(test)]
    pub fn list(&self) -> Result<Vec<Instance>> {
        self.list_with_group_visibility()
            .map(|listing| listing.instances)
    }

    pub(crate) fn list_with_group_visibility(&self) -> Result<InstanceListing> {
        self.list_instances(false)
    }

    pub(crate) fn list_instances(&self, sort_by_last_launch: bool) -> Result<InstanceListing> {
        let hash = self.listing_hasher();
        let groups = self.read_groups()?;
        let membership = groups.membership();
        let mut instances = Vec::new();
        let mut instance_uuids = HashMap::new();
        let mut launch_times = HashMap::new();
        let roots: Arc<[PathBuf]> = self.available_roots().into();
        let paths = self.discover_instance_paths(None)?;
        // Capture the stamp before reading profiles so a concurrent edit
        // or UUID migration is detected by the next listing poll.
        let stamp = Self::hash_listing_paths(hash, &paths, |_, _| {});
        // Unsorted on purpose: the final sort key ends with the unique id.
        for DiscoveredInstance { id, path, .. } in paths {
            let group = membership
                .get(id.as_str())
                .copied()
                .unwrap_or_default()
                .to_owned();
            // Keep a broken component file visible so the user can repair, export or remove the instance.
            let Ok(config) = ProfileConfig::read(&path) else { continue };
            let mut uuid = config.uuid.as_deref().and_then(parse_instance_uuid);
            let sort_time = config.sort_time;
            if let Ok(instance) = instance_from_config(id, path, group, true, roots.clone(), config) {
                if uuid.is_none() {
                    // Do not change a linked external profile merely by listing it.
                    // Listing also remains usable on read-only installations.
                    if self.lock().and_then(|_lock| {
                        let metadata = fs::symlink_metadata(&instance.path)?;
                        ensure!(metadata.is_dir() && plain_copy_entry(&metadata), "Linked instance profile");
                        ensure_instance_uuid(&instance.path)
                    }).is_ok() {
                        uuid = instance.persisted_uuid();
                    }
                }
                if let Some(uuid) = uuid {
                    instance_uuids.insert(instance.id.clone(), uuid);
                }
                if sort_by_last_launch && let Some(time) = sort_time {
                    launch_times.insert(instance.id.clone(), time);
                }
                instances.push(instance);
            }
        }
        instances.sort_by_cached_key(|instance| {
            (
                Reverse(launch_times.get(&instance.id).copied()),
                instance.group.to_lowercase(),
                instance.name.to_lowercase(),
                instance.id.clone(),
            )
        });
        let group_icons = groups
            .groups
            .iter()
            .filter(|(name, data)| !name.is_empty() && is_instance_id(&data.icon))
            .map(|(name, data)| (name.clone(), data.icon.clone()))
            .collect();
        Ok(InstanceListing {
            instances,
            instance_uuids,
            collapsed_groups: groups.into_collapsed_names(),
            group_icons,
            stamp,
        })
    }

    #[cfg(test)]
    pub fn create(&self, name: &str, group: &str, version: &str, icon: &str) -> Result<Instance> {
        self.create_with_loader(name, group, version, icon, None, None)
    }

    pub(crate) fn create_with_loader(
        &self,
        name: &str,
        group: &str,
        version: &str,
        icon: &str,
        loader: Option<(&str, &str)>,
        template: Option<&Path>,
    ) -> Result<Instance> {
        validate_label("Instance name", name)?;
        validate_label("Minecraft version", version)?;
        if let Some((uid, loader_version)) = loader {
            ensure!(
                SUPPORTED_LOADERS.contains(&uid) || OTHER_LOADERS.contains(&uid),
                "Unsupported loader {uid}"
            );
            ensure!(is_loader_version(loader_version), "Specify an exact {uid} version");
        }
        let _lock = self.lock()?;
        let staging = self.stage()?;
        initialize_instance(staging.path(), name, version, icon, loader)?;
        let template = template.map(|path| InstanceTemplate::new(path.to_owned()));
        self.commit_with_template(staging.path(), name, group, template.as_ref().or(self.template.as_ref()))
    }

    pub fn rename(&self, instance: &Instance, name: &str) -> Result<()> {
        validate_label("Instance name", name)?;
        let _lock = self.lock()?;
        write_config_value(&self.checked_instance(instance)?, "name", name)
    }

    pub(crate) fn rename_instance_folder(&self, instance: &Instance, target_id: &str) -> Result<Instance> {
        ensure!(is_instance_id(target_id), "Invalid target instance folder ID");
        ensure!(target_id != instance.id, "Target folder ID matches current folder");
        let _lock = self.lock()?;
        let source = self.checked_instance(instance)?;
        ensure!(self.id_available(target_id)?, "Instance folder {target_id} already exists");
        let target_path = source.parent().context("Missing instance directory")?.join(target_id);
        match fs::symlink_metadata(&target_path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => bail!("Instance folder {} already exists", target_path.display()),
            Err(error) => return Err(error.into()),
        }
        let group = self.read_groups()?.group_for(&instance.id);
        fs::rename(&source, &target_path)
            .with_context(|| format!("Rename instance folder to {}", target_path.display()))?;
        if let Err(error) = self.rename_group_member(&instance.id, target_id) {
            if let Err(rollback) = fs::rename(&target_path, &source) {
                return Err(error.context(format!(
                    "Could not update instance group after renaming folder to {} ({rollback})",
                    target_path.display()
                )));
            }
            return Err(error);
        }
        load_instance_profile(target_id.to_owned(), target_path, group, false, self.available_roots().into())
    }

    pub(crate) fn can_edit_instance(&self, instance: &Instance) -> bool {
        let Ok(directory) = self.checked_instance(instance) else {
            return false;
        };
        read_config(&directory).is_ok() && components::load_instance_components(instance).is_ok()
    }

    pub(crate) fn refresh_for_launch(&self, instance: &Instance) -> Result<Instance> {
        let directory = self.checked_instance(instance)?;
        load_instance_profile(instance.id.clone(), directory, instance.group.clone(), false, self.available_roots().into())
    }

    pub(crate) fn set_instance_profiler(&self, instance: &Instance, profiler: &str) -> Result<()> {
        let _lock = self.lock()?;
        let directory = self.checked_instance(instance)?;
        write_config_value(&directory, "Profiler", profiler)
    }

    pub fn set_group(&self, instance: &Instance, group: &str) -> Result<()> {
        let _lock = self.lock()?;
        self.checked_instance(instance)?;
        self.update_group(&instance.id, group)
    }

    pub fn set_icon(&self, instance: &Instance, icon: &str) -> Result<()> {
        validate_label("Icon", icon)?;
        ensure!(is_instance_id(icon), "Invalid icon ID");
        let _lock = self.lock()?;
        write_config_value(&self.checked_instance(instance)?, "iconKey", icon)
    }

    pub fn notes(&self, instance: &Instance) -> Result<String> {
        ini::read_notes(&self.checked_instance(instance)?)
    }

    pub fn set_notes(&self, instance: &Instance, notes: &str) -> Result<()> {
        let _lock = self.lock()?;
        write_config_value(&self.checked_instance(instance)?, "notes", notes)
    }

    pub fn record_launch_started(&self, instance: &Instance, started_at_ms: i64) -> Result<()> {
        let _lock = self.lock()?;
        let directory = self.checked_instance(instance)?;
        write_config_value(&directory, "lastLaunchTime", &started_at_ms.to_string())
    }

    pub fn record_session_finished(&self, instance: &Instance, duration_secs: i64) -> Result<()> {
        let _lock = self.lock()?;
        let directory = self.checked_instance(instance)?;
        let mut ini = read_config(&directory)?;
        let duration_secs = duration_secs.max(0);
        let total = ini
            .get("totalTimePlayed")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
            .saturating_add(duration_secs);
        ini.set("lastTimePlayed", &duration_secs.to_string());
        ini.set("totalTimePlayed", &total.to_string());
        write_atomic(
            &directory.join(CONFIG),
            (ini.lines.join("\n") + "\n").as_bytes(),
        )
    }

    pub fn copy(&self, instance: &Instance, name: &str) -> Result<Instance> {
        self.copy_instance(instance, name, None, None, &AtomicBool::new(false))
    }

    #[cfg(test)]
    pub(crate) fn copy_with_options(
        &self,
        instance: &Instance,
        name: &str,
        options: InstanceCopyOptions<'_>,
    ) -> Result<Instance> {
        self.copy_with_options_with_progress(
            instance,
            name,
            options,
            None,
            &AtomicBool::new(false),
        )
    }

    pub(crate) fn copy_with_options_with_progress(
        &self,
        instance: &Instance,
        name: &str,
        options: InstanceCopyOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
        cancelled: &AtomicBool,
    ) -> Result<Instance> {
        self.copy_instance(instance, name, Some(options), progress, cancelled)
    }

    fn copy_instance(
        &self,
        instance: &Instance,
        name: &str,
        options: Option<InstanceCopyOptions<'_>>,
        progress: Option<&Arc<TaskProgress>>,
        cancelled: &AtomicBool,
    ) -> Result<Instance> {
        let check_cancelled = || -> Result<()> {
            ensure!(
                !cancelled.load(Ordering::Relaxed)
                    && !progress.is_some_and(|p| p.is_cancelled()),
                "Instance copy cancelled"
            );
            Ok(())
        };
        check_cancelled()?;
        validate_label("Instance name", name)?;
        if let Some(p) = progress {
            p.set_details("");
            p.set_progress(0, None);
            p.set_status(format!("Copying instance {}", instance.name));
        }
        let _lock = self.lock()?;
        check_cancelled()?;
        let source = self.checked_instance(instance)?;
        let (group, excluded) = match &options {
            Some(options) => (options.group.to_owned(), options.excluded_paths()?),
            None => (self.read_groups()?.group_for(&instance.id), None),
        };
        let scoped = self.for_instance(instance)?;
        ensure!(!scoped.instances.starts_with(source.canonicalize()?),
            "Cannot stage a copy inside its source instance");
        let staging = scoped.stage()?;
        let policy = linked_copy::CopyPolicy::new(
            self, instance, options.as_ref().map_or(InstanceCopyMode::Copy, |options| options.mode),
        )?;
        let symbolic = archive::copy_with_policy(
            &source,
            staging.path(),
            excluded.as_ref(),
            progress,
            cancelled,
            Some(&policy),
        )?;
        check_cancelled()?;
        if let Some(options) = options {
            let mut config = read_config(staging.path())?;
            let icon = if options.icon.is_empty() {
                "default"
            } else {
                options.icon
            };
            validate_label("Icon", icon)?;
            ensure!(is_instance_id(icon), "Invalid icon ID");
            config.set("name", name);
            config.set("iconKey", icon);
            config.set("uuid", &uuid::Uuid::new_v4().simple().to_string());
            if !options.keep_playtime {
                config.remove("totalTimePlayed");
                config.remove("lastTimePlayed");
            }
            policy.finish(staging.path(), &mut config, symbolic)?;
            write_atomic(
                &staging.path().join(CONFIG),
                (config.lines.join("\n") + "\n").as_bytes(),
            )?;
        } else {
            let mut config = read_config(staging.path())?;
            config.set("name", name);
            config.set("uuid", &uuid::Uuid::new_v4().simple().to_string());
            policy.finish(staging.path(), &mut config, symbolic)?;
            write_atomic(
                &staging.path().join(CONFIG),
                (config.lines.join("\n") + "\n").as_bytes(),
            )?;
        }
        check_cancelled()?;
        scoped.commit(staging.path(), name, &group)
    }

    fn check_instances_dir(&self) -> Result<()> {
        ensure!(
            is_directory(&self.instances) && self.instances.canonicalize()? == self.instances,
            "The configured instances folder is no longer available",
        );
        Ok(())
    }

    fn check_primary_instances_dir(&self) -> Result<()> {
        ensure!(is_directory(&self.primary_instances)
            && self.primary_instances.canonicalize()? == self.primary_instances,
            "The primary instances folder is no longer available");
        Ok(())
    }

    pub(crate) fn checked_instance(&self, instance: &Instance) -> Result<PathBuf> {
        self.check_primary_instances_dir()?;
        ensure!(is_instance_id(&instance.id), "Invalid instance ID");
        let path = self.instance_path(&instance.id)
            .filter(|path| *path == instance.path)
            .with_context(|| format!("Instance {} is no longer in this store", instance.id))?;
        Ok(path)
    }

    fn lock(&self) -> Result<File> {
        self.check_primary_instances_dir()?;
        let path = self.primary_instances.join(".prism-rust-lock");
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            ensure!(metadata.is_file(), "Invalid instance store lock file");
        }
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        lock.lock()?;
        Ok(lock)
    }

    fn stage(&self) -> Result<TempDir> {
        self.stage_with_prefix(".prism-rust-stage-")
    }

    fn stage_with_prefix(&self, prefix: &str) -> Result<TempDir> {
        self.check_instances_dir()?;
        Ok(Builder::new().prefix(prefix).tempdir_in(&self.instances)?)
    }

    fn recover_interrupted_pack_updates(&self) -> Result<()> {
        self.recover_interrupted_pack_updates_for(None)
    }

    fn recover_interrupted_pack_updates_for(&self, target_id: Option<&str>) -> Result<()> {
        let backups = sorted_matching_entries(&self.instances, |entry| {
            entry.file_name().to_string_lossy().starts_with(".prism-rust-stage-")
        })?
            .into_iter()
            .filter(|entry| is_directory(&entry.path()) && is_file(&entry.path().join("target-id")))
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        if backups.is_empty() {
            return Ok(());
        }
        let _lock = self.lock()?;
        for backup in backups {
            let marker = backup.join("target-id");
            let original = backup.join("previous-instance");
            if !is_directory(&backup)
                || !is_file(&marker)
                || !is_directory(&original)
                || !is_file(&original.join(CONFIG))
                || !is_file(&original.join(PACK))
                || fs::metadata(&marker)?.len() > 1024
            {
                continue;
            }
            let id = fs::read_to_string(&marker)?;
            let id = id.trim();
            if !is_instance_id(id) || target_id.is_some_and(|target| target != id) {
                continue;
            }
            let destination = self.instances.join(id);
            match fs::symlink_metadata(&destination) {
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            fs::rename(&original, &destination).context("Recover interrupted Modrinth update")?;
            // Only remove the marker and its empty staging directory.
            let _ = fs::remove_file(marker);
            let _ = fs::remove_dir(backup);
        }
        Ok(())
    }

    fn trash_dir(&self) -> Result<PathBuf> {
        self.check_instances_dir()?;
        let path = self.instances.join(TRASH);
        if !path.exists() {
            fs::create_dir(&path)?;
        }
        ensure!(is_directory(&path), "Invalid trash directory");
        Ok(path)
    }

    fn commit(&self, staging: &Path, preferred_id: &str, group: &str) -> Result<Instance> {
        self.commit_with_template(staging, preferred_id, group, self.template.as_ref())
    }

    fn commit_with_template(
        &self,
        staging: &Path,
        preferred_id: &str,
        group: &str,
        template: Option<&InstanceTemplate>,
    ) -> Result<Instance> {
        let id = self.next_instance_id(preferred_id)?;
        if let Some(template) = template {
            let staged = load_instance(id.clone(), staging.to_owned(), group.trim().to_owned())?;
            if let Err(error) = template.apply(self, &staged) {
                template.warn(error);
            }
        }
        self.commit_at(staging, id, group)
    }

    fn commit_at(&self, staging: &Path, id: String, group: &str) -> Result<Instance> {
        ensure!(self.available_roots().contains(&self.instances), "Instance directory is no longer configured");
        self.check_instances_dir()?;
        let destination = self.instances.join(&id);
        ensure!(self.id_available(&id)?, "Instance folder {id} already exists");
        let regular = plain_copy_entry(&staging.symlink_metadata()?);
        if regular {
            ensure_instance_uuid(staging)?;
        }
        rename_for_publish(staging, &destination)
            .with_context(|| format!("Save instance to {}", destination.display()))?;
        let result: Result<Instance> = (|| {
            ensure!(Self::valid_instance_path(&destination, &self.available_roots()), "Invalid published instance");
            ensure_instance_uuid(&destination)?;
            let instance = load_instance_profile(id, destination.clone(), group.trim().to_owned(), false, self.available_roots().into())?;
            self.update_group(&instance.id, group)?;
            Ok(instance)
        })();
        if let Err(error) = result {
            if let Err(rollback) = fs::rename(&destination, staging) {
                return Err(error.context(format!(
                    "Could not roll back the instance at {} ({rollback})",
                    destination.display(),
                )));
            }
            return Err(error);
        }
        result
    }

    pub(in crate::instances) fn replace_instance_stage(
        &self,
        replacement: &Path,
        source: &Path,
        provider_label: &str,
    ) -> Result<()> {
        let backup = self.stage()?;
        let original = backup.path().join("previous-instance");
        let instance_id = source
            .file_name()
            .and_then(|id| id.to_str())
            .context("Invalid instance folder ID")?;
        let mut marker = File::create(backup.path().join("target-id"))?;
        marker.write_all(instance_id.as_bytes())?;
        marker.sync_all()?;
        drop(marker);
        fs::rename(source, &original).context("Move the previous instance aside")?;
        if let Err(error) = fs::rename(replacement, source) {
            if let Err(rollback) = fs::rename(&original, source) {
                let _ = backup.keep();
                bail!(
                    "Could not publish the {provider_label} update ({error}). Restore the previous instance from {} ({rollback})",
                    original.display()
                );
            }
            return Err(error).with_context(|| format!("Publish the {provider_label} update"));
        }
        Ok(())
    }
}

fn rename_for_publish(source: &Path, destination: &Path) -> io::Result<()> {
    let mut delays = [40, 80, 160, 320, 640].into_iter();
    loop {
        match fs::rename(source, destination) {
            Err(error) if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33)) => {
                let Some(delay) = delays.next() else { return Err(error) };
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            result => return result,
        }
    }
}

fn has_instance_uuid(config: &Ini) -> bool {
    instance_uuid(config).is_some()
}

fn instance_uuid(config: &Ini) -> Option<uuid::Uuid> {
    parse_instance_uuid(&config.get("uuid")?)
}

fn parse_instance_uuid(value: &str) -> Option<uuid::Uuid> {
    uuid::Uuid::parse_str(value).ok().filter(|uuid| !uuid.is_nil())
}

// Each directory ends with a validated instance ID. Appending a fixed leaf
// directly avoids normalizing the entire verbatim Windows path on every scan.
fn listing_file<'a>(scratch: &'a mut OsString, directory: &Path, leaf: &str) -> &'a Path {
    debug_assert!(leaf == CONFIG || leaf == PACK);
    scratch.clear();
    scratch.push(directory);
    scratch.push(std::path::MAIN_SEPARATOR_STR);
    scratch.push(leaf);
    Path::new(scratch)
}

fn file_stamp(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    let metadata = fs::symlink_metadata(path).ok()?;
    metadata.is_file().then(|| (metadata.len(), metadata.modified().ok()))
}

fn ensure_instance_uuid(directory: &Path) -> Result<()> {
    if !has_instance_uuid(&read_config(directory)?) {
        write_config_value(directory, "uuid", &uuid::Uuid::new_v4().simple().to_string())?;
    }
    Ok(())
}

fn load_instance(id: String, path: PathBuf, group: String) -> Result<Instance> {
    load_instance_profile(id, path, group, false, Arc::from([]))
}

fn load_instance_profile(id: String, path: PathBuf, group: String, keep_broken: bool, instance_roots: Arc<[PathBuf]>) -> Result<Instance> {
    let config = ProfileConfig::read(&path)?;
    instance_from_config(id, path, group, keep_broken, instance_roots, config)
}

fn instance_from_config(id: String, path: PathBuf, group: String, keep_broken: bool, instance_roots: Arc<[PathBuf]>, config: ProfileConfig) -> Result<Instance> {
    ensure!(config.kind.is_none_or(|kind| kind.is_empty() || kind == "OneSix"),
        "Unsupported instance type for {id}");
    let name = config.name
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| id.clone());
    let icon = config.icon
        .filter(|value| is_instance_id(value))
        .unwrap_or_else(|| "default".into());
    let version = read_optional(&path.join(PACK)).and_then(|data| {
        data.map(|data| {
            let profile: Value = serde_json::from_str(&data)?;
            Ok(profile["components"]
                    .as_array()
                    .and_then(|components| {
                        components
                            .iter()
                            .find(|component| {
                                component["uid"].as_str() == Some("net.minecraft")
                                    && !component["disabled"].as_bool().unwrap_or(false)
                            })
                    })
                    .and_then(|component| {
                        component["version"]
                            .as_str()
                            .or_else(|| component["cachedVersion"].as_str())
                    })
                    .unwrap_or_default()
                    .to_owned())
        })
        .transpose()
        })
        .with_context(|| format!("Read {PACK} for {name}"));
    let version = match version {
        Ok(version) => version.unwrap_or_default(),
        Err(_) if keep_broken => String::new(),
        Err(error) => return Err(error),
    };
    let instance = Instance {
        id,
        name,
        group,
        version,
        icon,
        path,
        total_time_played: config.total_time_played,
        last_time_played: config.last_time_played,
        last_launch_time: config.last_launch_time,
        instance_roots,
    };
    instance.checked_game_dir()?;
    Ok(instance)
}

pub fn format_epoch_date(millis: i64) -> String {
    // Howard Hinnant's `civil_from_days`, with floor division so instants
    // before 1970 land on the right day.
    let secs = millis.div_euclid(1000);
    let days = secs.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097) as u32; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = i64::from(yoe) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };

    let time_of_day = secs.rem_euclid(86_400);
    let hour24 = time_of_day / 3600;
    let minute = (time_of_day % 3600) / 60;
    let am_pm = if hour24 >= 12 { "PM" } else { "AM" };
    let hour12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };
    format!("{d:02}-{m:02}-{y} {hour12:02}:{minute:02} {am_pm}")
}

pub(crate) fn format_system_time_compat(time: SystemTime) -> String {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => format_epoch_date(d.as_millis() as i64),
        Err(_) => "-".into(),
    }
}

pub fn prettify_duration(seconds: i64, hours_only: bool) -> String {
    let seconds = seconds.max(0);
    let secs = seconds % 60;
    let mins = (seconds / 60) % 60;
    let total_hours = seconds / 3600;
    let (days, hours) = if hours_only {
        (0, total_hours)
    } else {
        (total_hours / 24, total_hours % 24)
    };

    if hours == 0 && days == 0 {
        format!("{mins}min {secs}s")
    } else if days == 0 {
        format!("{hours}h {mins}min")
    } else {
        format!("{days}d {hours}h {mins}min")
    }
}

fn initialize_instance(
    directory: &Path,
    name: &str,
    version: &str,
    icon: &str,
    loader: Option<(&str, &str)>,
) -> Result<()> {
    write_instance_profile(directory, name, version, icon, loader)?;
    fs::create_dir(directory.join("minecraft"))?;
    Ok(())
}

fn write_instance_profile(
    directory: &Path,
    name: &str,
    version: &str,
    icon: &str,
    loader: Option<(&str, &str)>,
) -> Result<()> {
    let config = format!(
        "[General]\nConfigVersion=1.3\nInstanceType=OneSix\niconKey={}\nname={}\n",
        quote_ini(if icon.is_empty() { "default" } else { icon }),
        quote_ini(name),
    );
    fs::write(directory.join(CONFIG), config)?;
    let mut components =
        vec![json!({"uid": "net.minecraft", "version": version, "important": true})];
    if let Some((uid, version)) = loader {
        components.push(json!({"uid": uid, "version": version}));
    }
    let pack = json!({"formatVersion": 1, "components": components});
    fs::write(directory.join(PACK), serde_json::to_vec_pretty(&pack)?)?;
    Ok(())
}

fn is_loader_version(value: &str) -> bool {
    value.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-+_".contains(&byte))
}

fn validate_label(label: &str, value: &str) -> Result<()> {
    ensure!(!value.trim().is_empty(), "{label} cannot be empty");
    ensure!(
        !value.chars().any(char::is_control),
        "{label} contains a control character"
    );
    Ok(())
}

pub(super) fn is_instance_id(id: &str) -> bool {
    let mut parts = Path::new(id).components();
    matches!(parts.next(), Some(Component::Normal(_)))
        && parts.next().is_none()
        && !id.contains(['/', '\\'])
        && !id.starts_with(".prism-rust-")
}

pub(crate) fn sanitize_folder_id(name: &str) -> String {
    let base: String = name
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                '-'
            } else {
                ch
            }
        })
        .scan(0, |bytes, ch| {
            *bytes += ch.len_utf8();
            (*bytes <= 200).then_some(ch)
        })
        .collect();
    let base = base.trim_end_matches(['.', ' ']);
    if base.is_empty() || !is_instance_id(base) {
        "Instance".to_owned()
    } else {
        base.to_owned()
    }
}

fn next_id(parent: &Path, name: &str) -> Result<String> {
    let base = sanitize_folder_id(name);
    for ordinal in 0..=9000 {
        let id = if ordinal == 0 {
            base.clone()
        } else {
            format!("{base}({ordinal})")
        };
        match fs::symlink_metadata(parent.join(&id)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(id),
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
    }
    bail!("No free folder name for {base}")
}

pub(super) fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|entry| entry.is_file())
}

fn is_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|entry| entry.is_dir())
}

fn sorted_entries(directory: &Path) -> Result<Vec<fs::DirEntry>> {
    sorted_matching_entries(directory, |_| true)
}

fn sorted_matching_entries(directory: &Path, include: fn(&fs::DirEntry) -> bool) -> Result<Vec<fs::DirEntry>> {
    let mut children = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if include(&entry) {
            children.push(entry);
        }
    }
    children.sort_by_cached_key(fs::DirEntry::file_name);
    Ok(children)
}
