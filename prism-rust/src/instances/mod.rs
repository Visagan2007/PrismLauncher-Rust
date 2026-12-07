use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    env,
    fs::{self, File},
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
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
mod ftb;
mod ftb_app;
mod ftb_legacy;
mod groups;
pub(crate) mod icon;
pub(crate) mod ini;
mod jarmods;
mod managed;
mod mrpack;
pub mod resources;
pub mod servers_dat;
mod technic;
#[cfg(test)]
mod tests;

pub(crate) use archive::ArchiveKind;
use archive::{
    copy_directory, copy_directory_filtered_with_progress, plain_copy_entry, safe_zip_path,
};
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
use ini::{CONFIG, Ini, quote_ini, read_config, read_optional, write_atomic, write_config_value};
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
}

pub(crate) struct InstanceListing {
    pub instances: Vec<Instance>,
    pub collapsed_groups: HashSet<String>,
    pub group_icons: HashMap<String, String>,
}

pub(crate) struct InstanceCopyOptions<'a> {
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

impl InstanceCopyOptions<'_> {
    fn excluded_paths(&self) -> Result<Option<regex::Regex>> {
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
        let filter = regex::RegexBuilder::new(&pattern)
            .case_insensitive(true)
            .build()?;
        Ok(Some(filter))
    }
}

impl Instance {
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

    pub fn game_dir(&self) -> PathBuf {
        let directory = self.path.join("minecraft");
        let legacy = self.path.join(".minecraft");
        if fs::symlink_metadata(&directory).is_err() && is_directory(&legacy) {
            return legacy;
        }
        directory
    }

    pub fn checked_game_dir(&self) -> Result<PathBuf> {
        let path = self.game_dir();
        match fs::symlink_metadata(&path) {
            Ok(metadata) => ensure!(metadata.is_dir(), "Invalid game folder {}", path.display()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(path)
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
        let override_window =
            ini.enabled("OverrideWindow") || ini.enabled("OverrideMiscellaneous");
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
        overrides.close_after_launch = override_window.then(|| ini.enabled("CloseAfterLaunch"));
        overrides.quit_after_game_stop = override_window.then(|| ini.enabled("QuitAfterGameStop"));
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

#[derive(Debug)]
pub struct Store {
    pub root: PathBuf,
    instances: PathBuf,
    icons: PathBuf,
}

pub fn default_root() -> PathBuf {
    if let Some(path) = env::var_os("PRISM_RUST_DIR").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    if let Ok(executable) = env::current_exe()
        && let Some(root) = portable_data_root(&executable, env::consts::OS)
    {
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
        fs::create_dir_all(&root)
            .with_context(|| format!("Create data folder {}", root.display()))?;
        let root = root.canonicalize()?;
        let settings = root.join("prismlauncher.cfg");
        let configured = read_optional(&settings)?
            .map(|source| Ini::new(&source))
            .and_then(|settings| settings.get("InstanceDir"));
        let instances_relative = configured
            .as_deref()
            .filter(|path| !path.is_empty())
            .unwrap_or("instances");
        let instances = root.join(instances_relative);
        Self::with_instances_dir(root, instances)
    }

    pub(crate) fn with_instances_dir(root: PathBuf, instances: PathBuf) -> Result<Self> {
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
        let store = Self {
            root,
            instances,
            icons,
        };
        store.recover_interrupted_pack_updates()?;
        Ok(store)
    }

    pub(crate) fn with_icons_dir(mut self, icons: PathBuf) -> Self {
        self.icons = icons;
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

    #[cfg(test)]
    pub fn list(&self) -> Result<Vec<Instance>> {
        self.list_with_group_visibility()
            .map(|listing| listing.instances)
    }

    pub(crate) fn list_with_group_visibility(&self) -> Result<InstanceListing> {
        self.check_instances_dir()?;
        let groups = self.read_groups()?;
        let membership = groups.membership();
        let mut instances = Vec::new();
        // Unsorted on purpose: the final sort key ends with the unique id.
        for entry in fs::read_dir(&self.instances)? {
            let entry = entry?;
            let Ok(id) = entry.file_name().into_string() else {
                continue;
            };
            if !entry.file_type()?.is_dir() || !is_instance_id(&id) {
                continue;
            }
            let path = entry.path();
            if !is_file(&path.join(CONFIG)) {
                continue;
            }
            let group = membership
                .get(id.as_str())
                .copied()
                .unwrap_or_default()
                .to_owned();
            // One unreadable instance must not hide every other instance.
            if let Ok(instance) = load_instance(id, path, group) {
                if read_config(&instance.path).is_ok_and(|config| !has_instance_uuid(&config)) {
                    // Listing remains usable on a read-only installation.
                    let _ = self.lock().and_then(|_lock| ensure_instance_uuid(&instance.path));
                }
                instances.push(instance);
            }
        }
        instances.sort_by_cached_key(|instance| {
            (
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
            collapsed_groups: groups.into_collapsed_names(),
            group_icons,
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
        if let Some(template) = template {
            let result = (|| {
                let metadata = fs::symlink_metadata(template)?;
                ensure!(
                    metadata.is_dir() && plain_copy_entry(&metadata),
                    "Expected a regular template directory"
                );
                let source = template.canonicalize()?;
                ensure!(
                    !self.instances.starts_with(&source),
                    "The template directory cannot contain the instance store"
                );
                copy_directory(&source, &staging.path().join("minecraft"))
            })();
            result
                .with_context(|| format!("Copy instance template from {}", template.display()))?;
        }
        self.commit(staging.path(), name, group)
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
        let target_path = self.instances.join(target_id);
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
        load_instance(target_id.to_owned(), target_path, group)
    }

    pub(crate) fn can_edit_instance(&self, instance: &Instance) -> bool {
        let Ok(directory) = self.checked_instance(instance) else {
            return false;
        };
        read_config(&directory).is_ok() && components::load_instance_components(instance).is_ok()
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
        Ok(read_config(&self.checked_instance(instance)?)?
            .get("notes")
            .unwrap_or_default())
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
        let staging = self.stage()?;
        copy_directory_filtered_with_progress(
            &source,
            staging.path(),
            excluded.as_ref(),
            progress,
            cancelled,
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
            write_atomic(
                &staging.path().join(CONFIG),
                (config.lines.join("\n") + "\n").as_bytes(),
            )?;
        } else {
            let mut config = read_config(staging.path())?;
            config.set("name", name);
            config.set("uuid", &uuid::Uuid::new_v4().simple().to_string());
            write_atomic(
                &staging.path().join(CONFIG),
                (config.lines.join("\n") + "\n").as_bytes(),
            )?;
        }
        check_cancelled()?;
        self.commit(staging.path(), name, &group)
    }

    pub fn delete(&self, instance: &Instance) -> Result<()> {
        let _lock = self.lock()?;
        let source = self.checked_instance(instance)?;
        let group = self.read_groups()?.group_for(&instance.id);
        let trash = self.trash_dir()?;
        let slot = Builder::new().prefix("deleted-").tempdir_in(&trash)?;
        let deletion = Deletion {
            id: instance.id.clone(),
            group,
            removed_at: SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
        };
        fs::write(
            slot.path().join("deletion.json"),
            serde_json::to_vec(&deletion)?,
        )?;
        let stored = slot.path().join("instance");
        fs::rename(&source, &stored)?;

        if let Err(error) = self.update_group(&instance.id, "") {
            if let Err(rollback) = fs::rename(&stored, &source) {
                let retained = slot.keep();
                return Err(error.context(format!(
                    "Could not restore the instance after the group update failed. Its data is at {} ({rollback})",
                    retained.join("instance").display(),
                )));
            }
            return Err(error);
        }
        let _retained = slot.keep();
        Ok(())
    }

    pub fn restore_last_deleted(&self) -> Result<Instance> {
        let _lock = self.lock()?;
        let trash = self.trash_dir()?;
        let mut newest = None::<(Deletion, PathBuf)>;
        for entry in sorted_entries(&trash)? {
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let slot = entry.path();
            // A damaged trash slot must not block restoring the others.
            let Ok(Some(data)) = read_optional(&slot.join("deletion.json")) else {
                continue;
            };
            let Ok(deletion) = serde_json::from_str::<Deletion>(&data) else {
                continue;
            };
            if !is_instance_id(&deletion.id) || !is_directory(&slot.join("instance")) {
                continue;
            }
            if newest
                .as_ref()
                .is_none_or(|(current, _)| deletion.removed_at > current.removed_at)
            {
                newest = Some((deletion, slot));
            }
        }
        let (deletion, slot) = newest.context("There is no deleted instance to restore")?;
        let destination = self.instances.join(&deletion.id);
        let id = match fs::symlink_metadata(destination) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => deletion.id,
            Ok(_) => next_id(&self.instances, &deletion.id)?,
            Err(error) => return Err(error.into()),
        };
        let instance = self.commit_at(&slot.join("instance"), id, &deletion.group)?;
        let _ = fs::remove_file(slot.join("deletion.json"));
        let _ = fs::remove_dir(&slot);
        Ok(instance)
    }

    fn check_instances_dir(&self) -> Result<()> {
        ensure!(
            is_directory(&self.instances) && self.instances.canonicalize()? == self.instances,
            "The configured instances folder is no longer available",
        );
        Ok(())
    }

    pub(crate) fn checked_instance(&self, instance: &Instance) -> Result<PathBuf> {
        self.check_instances_dir()?;
        ensure!(is_instance_id(&instance.id), "Invalid instance ID");
        let path = self.instances.join(&instance.id);
        ensure!(
            instance.path == path && is_directory(&path) && is_file(&path.join(CONFIG)),
            "Instance {} is no longer in this store",
            instance.id,
        );
        Ok(path)
    }

    fn lock(&self) -> Result<File> {
        self.check_instances_dir()?;
        let path = self.instances.join(".prism-rust-lock");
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
        let backups = sorted_entries(&self.instances)?
            .into_iter()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".prism-rust-stage-")
                    && is_directory(&entry.path())
                    && is_file(&entry.path().join("target-id"))
            })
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
            if !is_instance_id(id) {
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
        let id = next_id(&self.instances, preferred_id)?;
        self.commit_at(staging, id, group)
    }

    fn commit_at(&self, staging: &Path, id: String, group: &str) -> Result<Instance> {
        let destination = self.instances.join(&id);
        ensure_instance_uuid(staging)?;
        let instance = load_instance(id, staging.to_owned(), group.trim().to_owned())?;
        fs::rename(staging, &destination)
            .with_context(|| format!("Save instance to {}", destination.display()))?;
        if let Err(error) = self.update_group(&instance.id, group) {
            if let Err(rollback) = fs::rename(&destination, staging) {
                return Err(error.context(format!(
                    "Could not roll back the instance at {} ({rollback})",
                    destination.display(),
                )));
            }
            return Err(error);
        }
        Ok(Instance {
            path: destination,
            ..instance
        })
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

#[derive(Serialize, Deserialize)]
struct Deletion {
    id: String,
    group: String,
    removed_at: u128,
}

fn has_instance_uuid(config: &Ini) -> bool {
    config.get("uuid").is_some_and(|value| uuid::Uuid::parse_str(&value).is_ok_and(|id| !id.is_nil()))
}

fn ensure_instance_uuid(directory: &Path) -> Result<()> {
    if !has_instance_uuid(&read_config(directory)?) {
        write_config_value(directory, "uuid", &uuid::Uuid::new_v4().simple().to_string())?;
    }
    Ok(())
}

fn load_instance(id: String, path: PathBuf, group: String) -> Result<Instance> {
    let config = read_config(&path)?;
    let name = config
        .get("name")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| id.clone());
    let icon = config
        .get("iconKey")
        .filter(|value| is_instance_id(value))
        .unwrap_or_else(|| "default".into());
    let total_time_played = config
        .get("totalTimePlayed")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let last_time_played = config
        .get("lastTimePlayed")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let last_launch_time = config
        .get("lastLaunchTime")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let version = read_optional(&path.join(PACK))?
        .map(|data| {
            let profile: Value = serde_json::from_str(&data)?;
            Ok::<_, serde_json::Error>(
                profile["components"]
                    .as_array()
                    .and_then(|components| {
                        components
                            .iter()
                            .find(|component| component["uid"].as_str() == Some("net.minecraft"))
                    })
                    .and_then(|component| {
                        component["version"]
                            .as_str()
                            .or_else(|| component["cachedVersion"].as_str())
                    })
                    .unwrap_or_default()
                    .to_owned(),
            )
        })
        .transpose()
        .with_context(|| format!("Read {PACK} for {name}"))?
        .unwrap_or_default();
    let instance = Instance {
        id,
        name,
        group,
        version,
        icon,
        path,
        total_time_played,
        last_time_played,
        last_launch_time,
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
    let mut children = fs::read_dir(directory)?.collect::<io::Result<Vec<_>>>()?;
    children.sort_by_cached_key(fs::DirEntry::file_name);
    Ok(children)
}
