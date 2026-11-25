use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::{Builder, NamedTempFile, TempDir};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::minecraft::{LaunchCommands, LaunchTarget};

mod atlauncher;
mod flame;
mod ftb;
mod ftb_app;
mod ftb_legacy;
mod jarmods;
mod managed;
mod mrpack;
mod technic;

pub(crate) use atlauncher::{
    AtlAsset, AtlInstallOptions, atlauncher_loader_choices, atlauncher_selected_mods,
    fetch_atlauncher_asset, validate_atlauncher_manual_file,
};
pub(crate) use flame::{FlameInstallOptions, FlameOrigin, PreparedFlamePack, validate_flame_file};
pub(crate) use ftb::{FtbDownloads, FtbInstallOptions, ftb_curseforge_references};
pub(crate) use ftb_app::{FtbAppPack, FtbAppScan, scan_ftb_app};
pub(crate) use ftb_legacy::LegacyFtbInstallOptions;
pub(crate) use jarmods::{is_local_jar_mod, jar_mod_paths, merge_local_jar_mods};
pub(crate) use managed::ManagedPack;
pub use mrpack::{
    MrpackExportOptions, MrpackInstallOptions, MrpackOrigin, MrpackUpdateOptions, PreparedMrpack,
};
pub(crate) use technic::{TechnicArchive, TechnicInstallOptions};

const CONFIG: &str = "instance.cfg";
const PACK: &str = "mmc-pack.json";
const GROUPS: &str = "instgroups.json";
const TRASH: &str = ".prism-rust-trash";
/// Largest text/JSON file we are willing to load into memory.
const MAX_TEXT_FILE: u64 = 32 * 1024 * 1024;
/// Chunk size used when extracting ZIP entries.
const ZIP_BUFFER: usize = 64 * 1024;
const SUPPORTED_LOADERS: &[&str] = &["net.fabricmc.fabric-loader", "org.quiltmc.quilt-loader"];
const OTHER_LOADERS: &[&str] = &[
    "net.minecraftforge",
    "net.neoforged",
    "com.mumfrey.liteloader",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArchiveKind {
    Modrinth,
    Technic,
    Flame,
    Prism,
    Unknown,
}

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

    pub(crate) fn java_settings(&self) -> Result<InstanceJavaSettings> {
        Ok(InstanceJavaSettings::from_ini(&read_config(&self.path)?))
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
        }
        if ini.enabled("JoinServerOnLaunch") {
            overrides.target = ini.get("JoinServerOnLaunchAddress")
                .filter(|address| !address.is_empty())
                .map(LaunchTarget::Server)
                .or_else(|| ini.get("JoinWorldOnLaunch")
                    .filter(|world| !world.is_empty())
                    .map(LaunchTarget::World));
        }
        overrides.commands = read_instance_commands(&ini);
        overrides.window = ini.enabled("OverrideWindow").then(|| {
            let dimension = |name, alias, fallback| {
                ini.get(name).or_else(|| ini.get(alias))
                    .and_then(|value| value.parse().ok())
                    .filter(|value| (1..=16_384).contains(value))
                    .unwrap_or(fallback)
            };
            let maximized = if ini.get("LaunchMaximized").is_some() {
                ini.enabled("LaunchMaximized")
            } else {
                ini.enabled("MCWindowMaximize")
            };
            GameWindow {
                width: dimension("MinecraftWinWidth", "MCWindowWidth", 854),
                height: dimension("MinecraftWinHeight", "MCWindowHeight", 480),
                maximized,
            }
        });
        Ok(overrides)
    }
}

#[derive(Debug, Default)]
pub struct LaunchOverrides {
    pub java: Option<String>,
    pub ignore_java_compatibility: Option<bool>,
    pub jvm_args: Option<String>,
    pub min_mb: Option<u32>,
    pub max_mb: Option<u32>,
    pub(crate) target: Option<LaunchTarget>,
    pub(crate) commands: Option<LaunchCommands>,
    pub(crate) window: Option<GameWindow>,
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
        pre_load: ini.get("PreLoadCommand").or_else(|| ini.get("PreLoadCmd")).unwrap_or_default(),
        pre_launch: ini.get("PreLaunchCommand").or_else(|| ini.get("PreLaunchCmd")).unwrap_or_default(),
        wrapper: ini.get("WrapperCommand").unwrap_or_default(),
        post_exit: ini.get("PostExitCommand").or_else(|| ini.get("PostExitCmd")).unwrap_or_default(),
    })
}

#[derive(Debug)]
pub struct Store {
    pub root: PathBuf,
    instances: PathBuf,
}

pub fn default_root() -> PathBuf {
    if let Some(path) = env::var_os("PRISM_RUST_DIR") {
        return PathBuf::from(path);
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

impl Store {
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

    pub(crate) fn set_game_window_override(&self, instance: &Instance, window: Option<GameWindow>) -> Result<()> {
        let _lock = self.lock()?;
        let directory = self.checked_instance(instance)?;
        let mut ini = read_config(&directory)?;
        ini.set("OverrideWindow", if window.is_some() { "true" } else { "false" });
        if let Some(window) = window {
            ensure!((1..=16_384).contains(&window.width) && (1..=16_384).contains(&window.height), "Invalid game window size");
            ini.set("LaunchMaximized", if window.maximized { "true" } else { "false" });
            ini.set("MinecraftWinWidth", &window.width.to_string());
            ini.set("MinecraftWinHeight", &window.height.to_string());
        }
        write_atomic(&directory.join(CONFIG), (ini.lines.join("\n") + "\n").as_bytes())
    }

    pub(crate) fn set_launch_commands(
        &self,
        instance: &Instance,
        commands: Option<&LaunchCommands>,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let directory = self.checked_instance(instance)?;
        let mut ini = read_config(&directory)?;
        ini.set("OverrideCommands", if commands.is_some() { "true" } else { "false" });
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
        write_atomic(&directory.join(CONFIG), (ini.lines.join("\n") + "\n").as_bytes())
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
        let store = Self { root, instances };
        store.recover_interrupted_pack_updates()?;
        Ok(store)
    }

    pub fn instances_dir(&self) -> &Path {
        &self.instances
    }

    #[cfg(test)]
    pub fn list(&self) -> Result<Vec<Instance>> {
        self.list_with_group_visibility().map(|(instances, _, _)| instances)
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn list_with_group_visibility(
        &self,
    ) -> Result<(Vec<Instance>, HashSet<String>, HashMap<String, String>)> {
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
        let icons = groups.groups.iter()
            .filter(|(name, data)| !name.is_empty() && is_instance_id(&data.icon))
            .map(|(name, data)| (name.clone(), data.icon.clone()))
            .collect();
        Ok((instances, groups.into_collapsed_names(), icons))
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
                ensure!(metadata.is_dir() && plain_copy_entry(&metadata), "Expected a regular template directory");
                let source = template.canonicalize()?;
                ensure!(
                    !self.instances.starts_with(&source),
                    "The template directory cannot contain the instance store"
                );
                copy_directory(&source, &staging.path().join("minecraft"))
            })();
            result.with_context(|| format!("Copy instance template from {}", template.display()))?;
        }
        self.commit(staging.path(), name, group)
    }

    pub fn rename(&self, instance: &Instance, name: &str) -> Result<()> {
        validate_label("Instance name", name)?;
        let _lock = self.lock()?;
        write_config_value(&self.checked_instance(instance)?, "name", name)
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

    pub fn set_loader(&self, instance: &Instance, loader: Option<(&str, &str)>) -> Result<()> {
        let _lock = self.lock()?;
        let path = self.checked_instance(instance)?.join(PACK);
        let raw = read_optional(&path)?.context("Instance component profile is missing")?;
        let mut pack: Value = serde_json::from_str(&raw).context("Read instance components")?;
        ensure!(
            pack["formatVersion"].as_u64() == Some(1),
            "Unsupported instance component format"
        );
        let components = pack["components"]
            .as_array_mut()
            .context("Instance components must be an array")?;

        if let Some((uid, version)) = loader {
            ensure!(SUPPORTED_LOADERS.contains(&uid), "Unsupported loader {uid}");
            ensure!(is_loader_version(version), "Specify an exact {uid} version",);
            if let Some(other) = components.iter().find_map(|component| {
                let candidate = component["uid"].as_str()?;
                (OTHER_LOADERS.contains(&candidate)
                    && component["disabled"].as_bool() != Some(true))
                .then_some(candidate)
            }) {
                bail!("This instance already uses {other}");
            }
            let mut matches = components
                .iter_mut()
                .filter(|entry| entry["uid"].as_str() == Some(uid))
                .filter_map(Value::as_object_mut);
            if let Some(entry) = matches.next() {
                ensure!(matches.next().is_none(), "Duplicate {uid} components");
                if entry.get("version").and_then(Value::as_str) != Some(version) {
                    for field in [
                        "cachedVersion",
                        "cachedName",
                        "cachedRequires",
                        "cachedConflicts",
                        "cachedVolatile",
                    ] {
                        entry.remove(field);
                    }
                    entry.insert("version".into(), json!(version));
                }
                entry.remove("disabled");
                entry.remove("dependencyOnly");
            } else {
                components.push(json!({"uid": uid, "version": version}));
            }
        }
        components.retain(|component| {
            let Some(uid) = component["uid"].as_str() else {
                return true;
            };
            !SUPPORTED_LOADERS.contains(&uid) || loader.is_some_and(|(selected, _)| selected == uid)
        });
        write_atomic(&path, &serde_json::to_vec_pretty(&pack)?)
    }

    pub fn copy(&self, instance: &Instance, name: &str) -> Result<Instance> {
        self.copy_instance(instance, name, None)
    }

    pub(crate) fn copy_with_options(
        &self,
        instance: &Instance,
        name: &str,
        options: InstanceCopyOptions<'_>,
    ) -> Result<Instance> {
        self.copy_instance(instance, name, Some(options))
    }

    fn copy_instance(
        &self,
        instance: &Instance,
        name: &str,
        options: Option<InstanceCopyOptions<'_>>,
    ) -> Result<Instance> {
        validate_label("Instance name", name)?;
        let _lock = self.lock()?;
        let source = self.checked_instance(instance)?;
        let (group, excluded) = match &options {
            Some(options) => (options.group.to_owned(), options.excluded_paths()?),
            None => (self.read_groups()?.group_for(&instance.id), None),
        };
        let staging = self.stage()?;
        copy_directory_filtered(&source, staging.path(), Path::new(""), excluded.as_ref())?;
        if let Some(options) = options {
            let mut config = read_config(staging.path())?;
            let icon = if options.icon.is_empty() { "default" } else { options.icon };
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
            write_config_value(staging.path(), "name", name)?;
        }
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

    pub(crate) fn inspect_archive(source: &Path) -> Result<ArchiveKind> {
        let archive = ZipArchive::new(File::open(source)?).context("Read modpack archive")?;
        // Match the first recognized entry in ZIP order, like InstanceImportTask.
        Ok((0..archive.len())
            .filter_map(|index| archive.name_for_index(index))
            .find_map(|name| match name {
                "modrinth.index.json" => Some(ArchiveKind::Modrinth),
                "bin/modpack.jar" | "bin/version.json" => Some(ArchiveKind::Technic),
                "manifest.json" => Some(ArchiveKind::Flame),
                _ if name.rsplit('/').next() == Some(CONFIG) => Some(ArchiveKind::Prism),
                _ => None,
            })
            .unwrap_or(ArchiveKind::Unknown))
    }

    pub fn import_zip(&self, source: &Path, name: Option<&str>, group: &str) -> Result<Instance> {
        self.import_zip_with_options(source, name, group, None, None)
    }

    pub(crate) fn import_zip_with_options(
        &self,
        source: &Path,
        name: Option<&str>,
        group: &str,
        icon: Option<&str>,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Instance> {
        let check_cancelled = || -> Result<()> {
            ensure!(
                !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
                "Instance import cancelled"
            );
            Ok(())
        };
        check_cancelled()?;
        let mut archive =
            ZipArchive::new(File::open(source)?).context("Read Prism instance ZIP")?;
        let _lock = self.lock()?;
        let staging = self.stage()?;
        let prefix = zip_instance_prefix(&mut archive)?;
        let mut buffer = [0; ZIP_BUFFER];
        for index in 0..archive.len() {
            check_cancelled()?;
            let mut item = archive.by_index(index)?;
            let path = safe_zip_path(&item)?;
            let Ok(relative) = path.strip_prefix(&prefix) else {
                continue;
            };
            if relative.as_os_str().is_empty() {
                continue;
            }
            let output = staging.path().join(relative);
            if item.is_dir() {
                fs::create_dir_all(&output)?;
            } else {
                fs::create_dir_all(output.parent().context("Invalid ZIP entry destination")?)?;
                let mut file = File::options()
                    .write(true)
                    .create_new(true)
                    .open(&output)
                    .with_context(|| format!("Extract {}", relative.display()))?;
                loop {
                    check_cancelled()?;
                    let count = item.read(&mut buffer)?;
                    if count == 0 {
                        break;
                    }
                    file.write_all(&buffer[..count])?;
                }
            }
        }
        ensure!(
            is_file(&staging.path().join(PACK)),
            "ZIP must contain {PACK} with {CONFIG}"
        );
        let source_name = source
            .file_stem()
            .and_then(|part| part.to_str())
            .unwrap_or("Imported Instance");
        let original = load_instance(
            source_name.to_owned(),
            staging.path().to_owned(),
            String::new(),
        )?;
        let name = name.unwrap_or(&original.name);
        validate_label("Imported instance name", name)?;
        write_config_value(staging.path(), "name", name)?;
        if let Some(icon) = icon {
            validate_label("Imported instance icon", icon)?;
            write_config_value(staging.path(), "iconKey", icon)?;
        }
        check_cancelled()?;
        self.commit(staging.path(), name, group)
    }

    #[allow(dead_code)]
    pub fn export_zip(&self, instance: &Instance, destination: &Path) -> Result<()> {
        self.export_zip_filtered(instance, destination, None)
    }

    pub fn export_zip_filtered(
        &self,
        instance: &Instance,
        destination: &Path,
        included: Option<&[PathBuf]>,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let source = self.checked_instance(instance)?;
        ensure!(!destination.exists(), "The ZIP destination already exists");
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        ensure!(
            !parent.starts_with(&source),
            "Cannot export into the instance folder itself"
        );
        let mut temp = NamedTempFile::new_in(parent)?;
        let mut archive = ZipWriter::new(temp.as_file_mut());
        let included_set = included.map(|files| {
            files
                .iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect::<std::collections::HashSet<String>>()
        });
        export_children(&mut archive, &source, Path::new(""), included_set.as_ref())?;
        archive.finish()?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(destination)?;
        Ok(())
    }

    fn check_instances_dir(&self) -> Result<()> {
        ensure!(
            is_directory(&self.instances) && self.instances.canonicalize()? == self.instances,
            "The configured instances folder is no longer available",
        );
        Ok(())
    }

    fn checked_instance(&self, instance: &Instance) -> Result<PathBuf> {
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
        self.check_instances_dir()?;
        Ok(Builder::new()
            .prefix(".prism-rust-stage-")
            .tempdir_in(&self.instances)?)
    }

    fn recover_interrupted_pack_updates(&self) -> Result<()> {
        let backups = sorted_entries(&self.instances)?
            .into_iter()
            .filter(|entry| {
                entry.file_name().to_string_lossy().starts_with(".prism-rust-stage-")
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

    fn read_groups(&self) -> Result<Groups> {
        let data = match read_optional(&self.root.join(GROUPS))? {
            Some(current) => Some(current),
            None => read_optional(&self.instances.join(GROUPS))?,
        };
        let Some(data) = data else {
            return Ok(Groups::default());
        };
        let groups: Groups = serde_json::from_str(&data).context("Read Prism instance groups")?;
        ensure!(
            groups.format_version.as_str() == Some("1")
                || groups.format_version.as_u64() == Some(1),
            "Unsupported Prism instance group format",
        );
        Ok(groups)
    }

    pub(crate) fn set_group_icon(&self, name: &str, icon: &str) -> Result<()> {
        ensure!(!name.is_empty(), "Ungrouped cannot have an instance group icon");
        ensure!(icon.is_empty() || is_instance_id(icon), "Invalid instance group icon");
        let _lock = self.lock()?;
        let mut groups = self.read_groups()?;
        let group = groups.groups.get_mut(name).context("Instance group no longer exists")?;
        if group.icon != icon {
            group.icon = icon.to_owned();
            self.write_groups(&groups)?;
        }
        Ok(())
    }

    pub(crate) fn set_group_collapsed(&self, name: &str, collapsed: bool) -> Result<()> {
        let _lock = self.lock()?;
        let mut groups = self.read_groups()?;
        if name.is_empty() {
            let ungrouped = groups.other.entry("ungrouped".to_owned())
                .or_insert_with(|| json!({}));
            let data = ungrouped.as_object_mut().context("Invalid Ungrouped metadata")?;
            if collapsed {
                data.insert("hidden".to_owned(), Value::Bool(true));
            } else {
                data.remove("hidden");
                if data.is_empty() {
                    groups.other.remove("ungrouped");
                }
            }
        } else {
            groups.groups.get_mut(name).context("Instance group no longer exists")?.hidden = collapsed;
        }
        self.write_groups(&groups)
    }

    fn update_group(&self, id: &str, group: &str) -> Result<()> {
        let mut groups = self.read_groups()?;
        let group = group.trim();
        let previous = groups.group_for(id);
        if previous == group {
            return Ok(());
        }
        for data in groups.groups.values_mut() {
            data.instances.retain(|member| member != id);
        }
        if !previous.is_empty()
            && groups
                .groups
                .get(&previous)
                .is_some_and(|data| data.instances.is_empty() && data.other.is_empty())
        {
            groups.groups.remove(&previous);
        }
        if !group.is_empty() {
            let members = &mut groups.groups.entry(group.to_owned()).or_default().instances;
            members.push(id.to_owned());
            members.sort();
        }
        self.write_groups(&groups)
    }

    fn write_groups(&self, groups: &Groups) -> Result<()> {
        write_atomic(&self.root.join(GROUPS), &serde_json::to_vec_pretty(groups)?)
    }

    pub(crate) fn rename_group(&self, old_name: &str, new_name: &str) -> Result<()> {
        let new_name = new_name.split_whitespace().collect::<Vec<_>>().join(" ");
        ensure!(!old_name.is_empty(), "Ungrouped cannot be renamed.");
        ensure!(!new_name.is_empty(), "Cannot set empty name.");
        if old_name == new_name {
            return Ok(());
        }
        let _lock = self.lock()?;
        let mut groups = self.read_groups()?;
        let folded = new_name.to_lowercase();
        ensure!(
            !groups.groups.keys().any(|name| name != old_name && name.to_lowercase() == folded),
            "Group already exists. :/"
        );
        let group = groups.groups.remove(old_name).context("Instance group no longer exists")?;
        groups.groups.insert(new_name, group);
        self.write_groups(&groups)
    }

    pub(crate) fn delete_group(&self, name: &str) -> Result<()> {
        ensure!(!name.is_empty(), "Ungrouped cannot be deleted.");
        let _lock = self.lock()?;
        let mut groups = self.read_groups()?;
        groups.groups.remove(name).context("Instance group no longer exists")?;
        self.write_groups(&groups)
    }
}

#[derive(Serialize, Deserialize)]
struct Deletion {
    id: String,
    group: String,
    removed_at: u128,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Groups {
    format_version: Value,
    groups: BTreeMap<String, Group>,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

impl Default for Groups {
    fn default() -> Self {
        Self {
            format_version: json!("1"),
            groups: BTreeMap::new(),
            other: BTreeMap::new(),
        }
    }
}

impl Groups {
    fn into_collapsed_names(self) -> HashSet<String> {
        let ungrouped_hidden = self.other.get("ungrouped")
            .and_then(|group| group.get("hidden"))
            .and_then(Value::as_bool) == Some(true);
        let mut collapsed: HashSet<String> = self.groups.into_iter()
            .filter_map(|(name, data)| data.hidden.then_some(name))
            .collect();
        if ungrouped_hidden {
            collapsed.insert(String::new());
        }
        collapsed
    }

    /// Instance id -> group name, built once so `list()` is linear.
    /// When an id is (wrongly) in several groups the first one wins,
    /// exactly like `group_for`.
    fn membership(&self) -> HashMap<&str, &str> {
        let mut map = HashMap::new();
        for (name, group) in &self.groups {
            for member in &group.instances {
                map.entry(member.as_str()).or_insert(name.as_str());
            }
        }
        map
    }

    fn group_for(&self, id: &str) -> String {
        self.groups
            .iter()
            .find(|(_, group)| group.instances.iter().any(|member| member == id))
            .map(|(name, _)| name.clone())
            .unwrap_or_default()
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Group {
    instances: Vec<String>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    icon: String,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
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

fn is_instance_id(id: &str) -> bool {
    let mut parts = Path::new(id).components();
    matches!(parts.next(), Some(Component::Normal(_)))
        && parts.next().is_none()
        && !id.contains(['/', '\\'])
        && !id.starts_with(".prism-rust-")
}

fn next_id(parent: &Path, name: &str) -> Result<String> {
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
    let base = if base.is_empty() || !is_instance_id(base) {
        "Instance"
    } else {
        base
    };
    for ordinal in 0..=9000 {
        let id = if ordinal == 0 {
            base.to_owned()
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

fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|entry| entry.is_file())
}

fn is_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|entry| entry.is_dir())
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    let length = match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file(),
                "Expected a regular file at {}",
                path.display()
            );
            ensure!(
                meta.len() <= MAX_TEXT_FILE,
                "{} is too large to read ({} bytes)",
                path.display(),
                meta.len()
            );
            meta.len()
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // Bound the read itself as well, in case the file grows after the check.
    let mut text = String::with_capacity(length as usize);
    File::open(path)
        .and_then(|file| file.take(MAX_TEXT_FILE + 1).read_to_string(&mut text))
        .with_context(|| format!("Read {}", path.display()))?;
    ensure!(
        text.len() as u64 <= MAX_TEXT_FILE,
        "{} is too large to read",
        path.display()
    );
    Ok(Some(text))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = NamedTempFile::new_in(path.parent().context("No parent directory")?)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    // `NamedTempFile` is created private (0600); keep the mode of the file we replace.
    #[cfg(unix)]
    if let Ok(existing) = fs::metadata(path) {
        let _ = temp.as_file().set_permissions(existing.permissions());
    }
    temp.persist(path)
        .with_context(|| format!("Write {}", path.display()))?;
    Ok(())
}

fn sorted_entries(directory: &Path) -> Result<Vec<fs::DirEntry>> {
    let mut children = fs::read_dir(directory)?.collect::<io::Result<Vec<_>>>()?;
    children.sort_by_cached_key(fs::DirEntry::file_name);
    Ok(children)
}

fn copy_directory(source: &Path, destination: &Path) -> Result<()> {
    copy_directory_filtered(source, destination, Path::new(""), None)
}

fn copy_directory_filtered(
    source: &Path,
    destination: &Path,
    relative: &Path,
    excluded: Option<&regex::Regex>,
) -> Result<()> {
    for child in sorted_entries(source)? {
        let name = child.file_name();
        let relative = relative.join(&name);
        if let Some(pattern) = excluded {
            let path = relative.to_string_lossy();
            #[cfg(windows)]
            let path = path.replace('\\', "/");
            if pattern.is_match(&path) {
                continue;
            }
        }
        let source_path = child.path();
        let destination_path = destination.join(name);
        let metadata = child.metadata()?;
        ensure!(
            plain_copy_entry(&metadata),
            "Cannot copy linked file or directory {}",
            source_path.display()
        );
        if metadata.is_dir() {
            fs::create_dir(&destination_path)?;
            copy_directory_filtered(&source_path, &destination_path, &relative, excluded)?;
        } else {
            ensure!(
                metadata.is_file(),
                "Cannot copy non-regular file {}",
                source_path.display()
            );
            fs::copy(&source_path, &destination_path)?;
        }
    }
    Ok(())
}

fn plain_copy_entry(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !metadata.is_symlink()
}

fn safe_zip_path<R: Read>(item: &zip::read::ZipFile<'_, R>) -> Result<PathBuf> {
    let mode = item.unix_mode().unwrap_or_default() & 0o170000;
    ensure!(
        matches!(mode, 0 | 0o040000 | 0o100000),
        "Unsupported ZIP entry {}",
        item.name()
    );
    ensure!(
        !(item.name().contains('\\') || cfg!(windows) && item.name().contains(':')),
        "Unsafe ZIP entry {}",
        item.name()
    );
    let path = item
        .enclosed_name()
        .with_context(|| format!("Unsafe ZIP entry {}", item.name()))?;
    ensure!(
        path.components()
            .all(|part| matches!(part, Component::Normal(_))),
        "Unsafe ZIP entry {}",
        item.name(),
    );
    Ok(path)
}

fn zip_instance_prefix<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Result<PathBuf> {
    let mut configs = Vec::new();
    let mut profiles = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        // Only names and modes are needed here; `_raw` skips building a decompressor per entry.
        let item = archive.by_index_raw(index)?;
        let path = safe_zip_path(&item)?;
        if item.is_dir() {
            continue;
        }
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
            if name == CONFIG {
                configs.push(parent.to_owned());
            } else if name == PACK {
                profiles.insert(parent.to_owned());
            }
        }
    }
    configs.retain(|candidate| profiles.contains(candidate));
    configs.sort_by_key(|path| path.components().count());
    let prefix = configs
        .first()
        .with_context(|| format!("ZIP must contain {CONFIG} and {PACK}"))?;
    ensure!(
        configs
            .iter()
            .skip(1)
            .all(|candidate| candidate.starts_with(prefix)),
        "ZIP contains multiple Prism instances",
    );
    Ok(prefix.clone())
}

fn zip_name(path: &Path) -> Result<String> {
    path.components()
        .map(|part| {
            part.as_os_str()
                .to_str()
                .context("ZIP entry name is not valid UTF-8")
        })
        .collect::<Result<Vec<_>>>()
        .map(|components| components.join("/"))
}

/// Formats that are already compressed; deflating them again only burns CPU.
fn is_precompressed(name: &str) -> bool {
    const EXTENSIONS: &[&str] = &[
        "jar", "zip", "mrpack", "png", "jpg", "jpeg", "webp", "gif", "ogg", "mp3", "mp4", "gz",
        "xz", "zst", "bz2", "7z", "rar",
    ];
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

fn file_options(name: &str, size: u64) -> SimpleFileOptions {
    let method = if is_precompressed(name) {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    };
    // ZIP64 only where it can matter, instead of bloating every entry.
    SimpleFileOptions::default()
        .compression_method(method)
        .large_file(size >= 0x7FFF_FFFF)
}

fn export_children<W: Write + Seek>(
    archive: &mut ZipWriter<W>,
    source: &Path,
    relative: &Path,
    included: Option<&std::collections::HashSet<String>>,
) -> Result<()> {
    for child in sorted_entries(&source.join(relative))? {
        let rel_child = relative.join(child.file_name());
        let name = zip_name(&rel_child)?;
        let kind = child.file_type()?;
        if kind.is_dir() {
            let dir_needed = match included {
                None => true,
                Some(set) => {
                    let prefix = format!("{name}/");
                    set.iter().any(|p| p.starts_with(&prefix))
                }
            };
            if dir_needed {
                archive.add_directory(format!("{name}/"), SimpleFileOptions::default())?;
                export_children(archive, source, &rel_child, included)?;
            }
        } else {
            let file_needed = match included {
                None => true,
                Some(set) => set.contains(&name),
            };
            // Files that are not exported are not inspected, so an unrelated
            // symlink cannot make a filtered export fail.
            if !file_needed {
                continue;
            }
            ensure!(
                kind.is_file(),
                "Cannot export non-regular file {}",
                child.path().display()
            );
            let options = file_options(&name, child.metadata()?.len());
            archive.start_file(name, options)?;
            let path = child.path();
            let mut file = File::open(&path).with_context(|| format!("Read {}", path.display()))?;
            io::copy(&mut file, archive)?;
        }
    }
    Ok(())
}

struct Ini {
    lines: Vec<String>,
}

impl Ini {
    fn new(source: &str) -> Self {
        Self {
            lines: source
                .trim_start_matches('\u{feff}')
                .lines()
                .map(str::to_owned)
                .collect(),
        }
    }

    fn index(&self, key: &str) -> Option<usize> {
        let mut general = true;
        let mut found = None;
        for (index, line) in self.lines.iter().enumerate() {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.starts_with('[') && line.ends_with(']') {
                general = line == "[General]";
            } else if general
                && line
                    .split_once('=')
                    .is_some_and(|(candidate, _)| candidate.trim() == key)
            {
                found = Some(index);
            }
        }
        found
    }

    fn get(&self, key: &str) -> Option<String> {
        let index = self.index(key)?;
        let (_, value) = self.lines[index].split_once('=')?;
        Some(unquote_ini(value.trim()))
    }

    fn boolean(&self, key: &str) -> Option<bool> {
        match self.get(key)?.to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        }
    }

    fn enabled(&self, key: &str) -> bool {
        self.boolean(key).unwrap_or_default()
    }

    fn memory(&self, key: &str, alias: &str) -> Result<Option<u32>> {
        self.get(key)
            .or_else(|| self.get(alias))
            .map(|value| {
                value
                    .parse()
                    .with_context(|| format!("Invalid memory setting {key}"))
            })
            .transpose()
    }

    fn set(&mut self, key: &str, value: &str) {
        let line = format!("{key}={}", quote_ini(value));
        if let Some(index) = self.index(key) {
            self.lines[index] = line;
        } else if let Some(index) = self
            .lines
            .iter()
            .position(|text| text.trim() == "[General]")
        {
            self.lines.insert(index + 1, line);
        } else {
            self.lines.insert(0, line);
        }
    }

    fn remove(&mut self, key: &str) {
        let mut general = true;
        self.lines.retain(|line| {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.starts_with('[') && line.ends_with(']') {
                general = line == "[General]";
                true
            } else {
                !general
                    || !line
                        .split_once('=')
                        .is_some_and(|(candidate, _)| candidate.trim() == key)
            }
        });
    }
}

fn unquote_ini(value: &str) -> String {
    let value = value
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(value);
    let value = value.strip_prefix("@@").map_or(value, |_| &value[1..]);
    let mut unescaped = String::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            unescaped.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => unescaped.push('\n'),
            Some('r') => unescaped.push('\r'),
            Some('t') => unescaped.push('\t'),
            Some(escaped) => unescaped.push(escaped),
            None => unescaped.push('\\'),
        }
    }
    unescaped
}

fn quote_ini(value: &str) -> String {
    let mut escaped = String::new();
    if value.starts_with('@') {
        escaped.push('@');
    }
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            other => escaped.push(other),
        }
    }
    if value.trim() != value || value.contains(['"', ',', ';', '=']) {
        format!("\"{escaped}\"")
    } else {
        escaped
    }
}

fn write_config_value(directory: &Path, key: &str, value: &str) -> Result<()> {
    let path = directory.join(CONFIG);
    let mut ini = read_config(directory)?;
    ini.set(key, value);
    write_atomic(&path, (ini.lines.join("\n") + "\n").as_bytes())
}

fn read_config(directory: &Path) -> Result<Ini> {
    let config = read_optional(&directory.join(CONFIG))?
        .with_context(|| format!("Missing {CONFIG} in {}", directory.display()))?;
    Ok(Ini::new(&config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_filters_both_game_roots_and_preserves_source_data() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let store = Store::new(folder.path().to_owned())?;
        let source = store.create("Source", "Original", "1.21.1", "grass")?;
        let config = source.path.join(CONFIG);
        fs::write(&config, concat!(
            "[General]\nname=Source\niconKey=grass\nuuid=08ffeb57fd9f479cab95a41a5e5e6f49\n",
            "totalTimePlayed=3720\nlastTimePlayed=150\nlastLaunchTime=1766286000000\n",
            "[Other]\nlastTimePlayed=preserve-section\n",
        ))?;
        let targets = [
            "saves/World/level.dat",
            "options.txt",
            "resourcepacks/pack.zip",
            "texturepacks/legacy.zip",
            "shaderpacks/shader.zip",
            "servers.dat",
            "servers.dat_old",
            "server-resource-packs/cache",
            "Mods/mod.jar",
            "coremods/mod.jar",
            "config/mod.toml",
            "screenshots/picture.png",
        ];
        for game_directory in ["minecraft", ".minecraft"] {
            for target in targets {
                let path = source.path.join(game_directory).join(target);
                fs::create_dir_all(path.parent().unwrap())?;
                fs::write(&path, b"original")?;
            }
        }
        fs::write(source.game_dir().join("other.txt"), b"keep")?;
        fs::create_dir(source.path.join("mods"))?;
        fs::write(source.path.join("mods/readme"), b"out of game root")?;

        let clone = store.copy_with_options(&source, "Cloned", InstanceCopyOptions {
            group: "Selected group",
            icon: "diamond",
            keep_playtime: false,
            copy_game_options: false,
            copy_saves: false,
            copy_resource_packs: false,
            copy_shader_packs: false,
            copy_servers: false,
            copy_mods: false,
            copy_screenshots: false,
        })?;
        assert_eq!(clone.name, "Cloned");
        assert_eq!(clone.group, "Selected group");
        assert_eq!(clone.icon, "diamond");
        assert_eq!(clone.total_time_played, 0);
        assert_eq!(clone.last_time_played, 0);
        assert_eq!(clone.last_launch_time, 1766286000000);
        let clone_uuid = read_config(&clone.path)?.get("uuid").context("Missing clone UUID")?;
        assert!(uuid::Uuid::parse_str(&clone_uuid).is_ok());
        assert_ne!(clone_uuid, "08ffeb57fd9f479cab95a41a5e5e6f49");
        assert!(fs::read_to_string(clone.path.join(CONFIG))?.contains("[Other]\nlastTimePlayed=preserve-section"));
        assert_eq!(fs::read(clone.game_dir().join("other.txt"))?, b"keep");
        assert_eq!(fs::read(clone.path.join("mods/readme"))?, b"out of game root");
        for game_directory in ["minecraft", ".minecraft"] {
            for target in targets {
                assert!(!clone.path.join(game_directory).join(target).exists());
                assert_eq!(fs::read(source.path.join(game_directory).join(target))?, b"original");
            }
        }

        let full = store.copy(&source, "Generic copy")?;
        assert_eq!(full.group, "Original");
        assert_eq!(full.total_time_played, 3720);
        assert_eq!(read_config(&full.path)?.get("uuid"), read_config(&source.path)?.get("uuid"));
        assert_eq!(fs::read(full.game_dir().join("Mods/mod.jar"))?, b"original");
        Ok(())
    }

    #[test]
    fn inspects_the_first_recognized_archive_marker_in_entry_order() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("mixed.zip");
        for (names, expected) in [
            (["config/nested/manifest.json", "instance/instance.cfg", "manifest.json"], ArchiveKind::Prism),
            (["manifest.json", "instance/instance.cfg", "modrinth.index.json"], ArchiveKind::Flame),
            (["bin/version.json", "modrinth.index.json", "manifest.json"], ArchiveKind::Technic),
            (["cover.png", "modrinth.index.json", "manifest.json"], ArchiveKind::Modrinth),
            (["cover.png", "nested/modrinth.index.json", "nested/manifest.json"], ArchiveKind::Unknown),
        ] {
            let mut zip = ZipWriter::new(File::create(&path)?);
            for name in names {
                zip.start_file(name, SimpleFileOptions::default())?;
            }
            zip.finish()?;
            assert_eq!(Store::inspect_archive(&path)?, expected);
        }
        Ok(())
    }

    #[test]
    fn discovers_and_preserves_original_qsettings_metadata() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::write(
            root.join("prismlauncher.cfg"),
            "[General]\nInstanceDir=custom\n",
        )?;
        let store = Store::new(root.to_owned())?;
        let path = store.instances_dir().join("existing");
        fs::create_dir_all(path.join(".minecraft"))?;
        let config = "[General]\nConfigVersion=1.3\nname=\"Keep, This\"\niconKey=custom\nCustomSetting=@ByteArray(AB)\n[Other]\nname=not-the-instance\n";
        fs::write(path.join(CONFIG), config)?;
        fs::write(
            path.join(PACK),
            r#"{"formatVersion":1,"components":[{"uid":"net.minecraft","cachedVersion":"1.20.1"}]}"#,
        )?;
        fs::write(
            store.instances_dir().join(GROUPS),
            r#"{"formatVersion":"1","groups":{"Existing":{"instances":["existing"],"unknown":42}},"ungrouped":{"hidden":true}}"#,
        )?;

        let instance = store.list()?.remove(0);
        assert_eq!(instance.name, "Keep, This");
        assert_eq!(instance.game_dir(), path.join(".minecraft"));
        assert_eq!(instance.version, "1.20.1");
        assert_eq!(instance.group, "Existing");

        store.rename(&instance, "A; \"Quoted\" Name")?;
        store.set_group(&instance, "New Group")?;
        let updated = store.list()?.remove(0);
        assert_eq!(updated.name, "A; \"Quoted\" Name");
        assert_eq!(updated.group, "New Group");
        let config = fs::read_to_string(path.join(CONFIG))?;
        assert!(config.contains("CustomSetting=@ByteArray(AB)"));
        assert!(config.contains("[Other]\nname=not-the-instance"));
        let metadata: Value = serde_json::from_slice(&fs::read(root.join(GROUPS))?)?;
        assert_eq!(metadata["groups"]["Existing"]["unknown"], 42);
        assert_eq!(metadata["ungrouped"]["hidden"], true);
        Ok(())
    }

    #[test]
    fn renaming_and_deleting_groups_preserve_member_instances() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let first = store.create("First", "Worlds", "1.21.1", "default")?;
        let second = store.create("Second", "Other", "1.21.1", "default")?;
        store.set_group_icon("Worlds", "grass")?;
        store.set_group_collapsed("Worlds", true)?;

        assert!(store.rename_group("Worlds", " other ").is_err());
        assert!(store.rename_group("Worlds", "  ").is_err());
        store.rename_group("Worlds", "WORLDS")?;
        store.rename_group("WORLDS", " Old   worlds ")?;
        let (instances, hidden, icons) = store.list_with_group_visibility()?;
        assert_eq!(instances.iter().find(|instance| instance.id == first.id).unwrap().group, "Old worlds");
        assert!(hidden.contains("Old worlds"));
        assert_eq!(icons.get("Old worlds").map(String::as_str), Some("grass"));

        assert!(store.delete_group("").is_err());
        store.delete_group("Old worlds")?;
        let (instances, hidden, icons) = store.list_with_group_visibility()?;
        assert!(instances.iter().any(|instance| instance.id == first.id && instance.group.is_empty()));
        assert!(instances.iter().any(|instance| instance.id == second.id && instance.group == "Other"));
        assert!(hidden.is_empty());
        assert!(icons.is_empty());
        assert!(first.path.is_dir());
        Ok(())
    }

    #[test]
    fn group_visibility_survives_restart_and_preserves_prism_metadata() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join(GROUPS), r#"{
            "formatVersion":"1",
            "groups":{"Worlds":{"instances":["World"],"hidden":true,"icon":"grass"}},
            "ungrouped":{"hidden":true,"retained":42}
        }"#)?;
        let store = Store::new(root.path().to_owned())?;
        let (_, collapsed, icons) = store.list_with_group_visibility()?;
        assert_eq!(icons.get("Worlds").map(String::as_str), Some("grass"));
        assert!(collapsed.contains("Worlds"));
        assert!(collapsed.contains(""));
        store.set_group_collapsed("Worlds", false)?;
        store.set_group_collapsed("", false)?;
        let metadata: Value = serde_json::from_slice(&fs::read(root.path().join(GROUPS))?)?;
        assert_eq!(metadata["groups"]["Worlds"]["icon"], "grass");
        assert_eq!(metadata["ungrouped"]["retained"], 42);
        let reopened = Store::new(root.path().to_owned())?;
        assert!(reopened.list_with_group_visibility()?.1.is_empty());
        Ok(())
    }

    #[test]
    fn group_icons_round_trip_without_changing_other_group_data() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("A World", "Worlds", "1.21.1", "grass")?;
        store.set_group_collapsed("Worlds", true)?;
        store.set_group_icon("Worlds", "creeper")?;
        assert!(store.set_group_icon("Worlds", "../invalid").is_err());
        assert!(store.set_group_icon("", "grass").is_err());
        assert!(store.set_group_icon("missing", "grass").is_err());

        let reopened = Store::new(root.path().to_owned())?;
        let (instances, collapsed, icons) = reopened.list_with_group_visibility()?;
        assert_eq!(instances[0].id, instance.id);
        assert_eq!(instances[0].group, "Worlds");
        assert!(collapsed.contains("Worlds"));
        assert_eq!(icons.get("Worlds").map(String::as_str), Some("creeper"));
        reopened.set_group_icon("Worlds", "")?;
        assert!(store.list_with_group_visibility()?.2.is_empty());
        Ok(())
    }

    #[test]
    fn custom_creation_copies_only_template_contents_to_the_game_directory() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let template = directory.path().join("instance-template");
        fs::create_dir_all(template.join("config"))?;
        fs::create_dir(template.join("empty"))?;
        fs::write(template.join("config/fixture.toml"), "fixture")?;
        fs::write(template.join(CONFIG), "not a launcher config")?;

        let instance = store.create_with_loader(
            "With template", "Fixtures", "1.21.1", "grass", None, Some(&template),
        )?;
        assert_eq!(fs::read_to_string(instance.game_dir().join("config/fixture.toml"))?, "fixture");
        assert!(instance.game_dir().join("empty").is_dir());
        assert_eq!(fs::read_to_string(instance.game_dir().join(CONFIG))?, "not a launcher config");
        assert_eq!(read_config(&instance.path)?.get("name").as_deref(), Some("With template"));

        let plain = store.create("Without template", "", "1.21.1", "grass")?;
        assert_eq!(fs::read_dir(plain.game_dir())?.count(), 0);
        for source in [directory.path(), &template.join("missing")] {
            assert!(store.create_with_loader("Unsafe", "", "1.21.1", "grass", None, Some(source)).is_err());
            assert_eq!(store.list()?.len(), 2);
        }
        assert!(!fs::read_dir(store.instances_dir())?.any(|entry| entry.is_ok_and(|entry| {
            entry.file_name().to_string_lossy().starts_with(".prism-rust-stage-")
        })));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn custom_creation_rejects_template_links_without_publish() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().join("launcher"))?;
        let template = directory.path().join("template");
        fs::create_dir(&template)?;
        fs::write(template.join("file.txt"), "fixture")?;
        std::os::unix::fs::symlink(directory.path(), template.join("link"))?;
        assert!(store.create_with_loader("Linked", "", "1.21.1", "grass", None, Some(&template)).is_err());
        assert!(store.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn instance_lifecycle_and_zip_round_trip() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let first = store.create("First", "Group", "1.21.1", "grass")?;
        fs::write(first.game_dir().join("options.txt"), "music:0.5")?;

        let duplicate = store.copy(&first, "First")?;
        assert_eq!(duplicate.id, "First(1)");
        assert_eq!(duplicate.group, "Group");
        store.delete(&duplicate)?;
        assert!(!duplicate.path.exists());
        let restored = store.restore_last_deleted()?;
        assert_eq!(restored.id, duplicate.id);
        assert_eq!(restored.group, "Group");

        let archive = directory.path().join("export.zip");
        store.export_zip(&first, &archive)?;
        assert!(store.export_zip(&first, &archive).is_err());
        let imported = store.import_zip(&archive, Some("Round-trip"), "")?;
        assert_eq!(imported.version, "1.21.1");
        assert_eq!(imported.icon, "grass");
        assert_eq!(
            fs::read_to_string(imported.game_dir().join("options.txt"))?,
            "music:0.5"
        );
        Ok(())
    }

    #[test]
    fn statusbar_hides_playtime_or_uses_the_selected_duration_format() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let mut instance = store.create("A separate name", "", "1.21.1", "default")?;
        instance.total_time_played = 90_061;
        assert_eq!(instance.statusbar_description(false, false), "Minecraft 1.21.1");
        assert_eq!(instance.statusbar_description(true, false), "Minecraft 1.21.1, total played for 1d 1h 1min");
        assert_eq!(instance.statusbar_description(true, true), "Minecraft 1.21.1, total played for 25h 1min");
        Ok(())
    }

    #[test]
    fn custom_creation_publishes_the_chosen_loader_with_the_instance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        for (name, game, uid, version) in [
            ("Fabric", "1.21.1", "net.fabricmc.fabric-loader", "0.16.10"),
            ("Quilt", "1.21.1", "org.quiltmc.quilt-loader", "0.28.0"),
            ("Forge", "1.20.1", "net.minecraftforge", "47.2.6"),
            ("NeoForge", "1.21.1", "net.neoforged", "21.1.169"),
            ("LiteLoader", "1.12.2", "com.mumfrey.liteloader", "1.12.2-SNAPSHOT"),
        ] {
            let instance = store.create_with_loader(name, "", game, "default", Some((uid, version)), None)?;
            let pack: Value = serde_json::from_slice(&fs::read(instance.path.join(PACK))?)?;
            assert_eq!(pack["components"], json!([
                {"uid": "net.minecraft", "version": game, "important": true},
                {"uid": uid, "version": version},
            ]));
        }

        for loader in [("not.a.loader", "1"), ("net.minecraftforge", "")] {
            assert!(store.create_with_loader("Invalid", "", "1.21.1", "default", Some(loader), None).is_err());
        }
        assert_eq!(store.list()?.len(), 5);
        Ok(())
    }

    #[test]
    fn updates_loader_without_overwriting_other_components() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Loader selection", "", "1.21.1", "default")?;
        let path = instance.path.join(PACK);
        let minecraft = json!({"uid": "net.minecraft", "version": "1.21.1", "important": true});
        let other = json!({"uid": "org.lwjgl3", "custom": {"value": 2}});
        let fabric = json!({
            "uid": "net.fabricmc.fabric-loader", "version": "0.16.13", "cachedVersion": "0.16.13",
            "disabled": true, "unknown": {"value": 3},
        });
        let mut pack =
            json!({"formatVersion": 1, "components": [minecraft, other, fabric], "unknown": 4});
        fs::write(&path, serde_json::to_vec(&pack)?)?;

        store.set_loader(&instance, Some(("net.fabricmc.fabric-loader", "0.16.14")))?;
        pack = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(pack["unknown"], 4);
        assert_eq!(pack["components"][0], minecraft);
        assert_eq!(pack["components"][1], other);
        assert_eq!(
            pack["components"][2],
            json!({
                "uid": "net.fabricmc.fabric-loader", "version": "0.16.14", "unknown": {"value": 3},
            })
        );

        store.set_loader(
            &instance,
            Some(("org.quiltmc.quilt-loader", "0.28.1-beta.7")),
        )?;
        pack = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(
            pack["components"],
            json!([minecraft, other, {
                "uid": "org.quiltmc.quilt-loader", "version": "0.28.1-beta.7",
            }])
        );

        let forge = json!({"uid": "net.minecraftforge", "version": "52.0.0"});
        pack["components"]
            .as_array_mut()
            .unwrap()
            .push(forge.clone());
        let before = serde_json::to_vec(&pack)?;
        fs::write(&path, &before)?;
        assert!(
            store
                .set_loader(&instance, Some(("net.fabricmc.fabric-loader", "0.16.14")))
                .is_err()
        );
        assert_eq!(fs::read(&path)?, before);

        store.set_loader(&instance, None)?;
        pack = serde_json::from_slice(&fs::read(path)?)?;
        assert_eq!(pack["components"], json!([minecraft, other, forge]));
        Ok(())
    }

    #[test]
    fn stores_notes_and_reads_prism_launch_overrides() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Overrides", "", "1.21.1", "default")?;
        let path = instance.path.join(CONFIG);
        let mut config = fs::read_to_string(&path)?;
        config.push_str("OverrideJavaLocation=true\nJavaPath=/opt/Java Builds/bin/java\nOverrideJavaArgs=false\nJvmArgs=-Dunused=yes\nOverrideMemory=true\nMinMemoryAlloc=768\nMaxMemAlloc=3072\nJoinServerOnLaunch=true\nJoinServerOnLaunchAddress=localhost:4444\nJoinWorldOnLaunch=Example World\n");
        fs::write(&path, config)?;

        let notes = "@Important: an annotated path\\to\\mods\nsecond line, with a semicolon;";
        assert!(store.notes(&instance)?.is_empty());
        store.set_notes(&instance, notes)?;
        assert_eq!(store.notes(&instance)?, notes);
        let overrides = instance.launch_overrides()?;
        assert_eq!(overrides.java.as_deref(), Some("/opt/Java Builds/bin/java"));
        assert_eq!(overrides.jvm_args, None);
        assert_eq!(overrides.min_mb, Some(768));
        assert_eq!(overrides.max_mb, Some(3072));
        assert_eq!(overrides.target, Some(LaunchTarget::Server("localhost:4444".into())));
        assert_eq!(overrides.window, None);
        let window = GameWindow { width: 1024, height: 720, maximized: false };
        store.set_game_window_override(&instance, Some(window))?;
        assert_eq!(instance.launch_overrides()?.window, Some(window));
        store.set_game_window_override(&instance, None)?;
        assert_eq!(instance.launch_overrides()?.window, None);
        Ok(())
    }

    #[test]
    fn saves_instance_java_groups_independently_and_retains_disabled_values() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Java settings", "", "1.21.1", "default")?;
        let config = instance.path.join(CONFIG);
        let global = store.root.join("prismlauncher.cfg");
        fs::write(&global, b"[General]\nJavaPath=global\nJvmArgs=global arguments\n")?;
        let mut seed = fs::read_to_string(&config)?;
        seed.push_str(concat!(
            "JavaPath=old executable\nJvmArgs=-ea\n",
            "MinMemoryAlloc=768\nMaxMemAlloc=3072\n",
            "IgnoreJavaCompatibility=true\nPermGen=128\n",
            "[Other]\nJavaPath=other executable\nMinMemoryAlloc=11\n",
        ));
        fs::write(&config, &seed)?;

        let mut settings = instance.java_settings()?;
        assert_eq!(settings.java_path.as_deref(), Some("old executable"));
        assert_eq!(settings.jvm_args.as_deref(), Some("-ea"));
        assert_eq!(settings.min_mb, Some(768));
        assert_eq!(settings.max_mb, Some(3072));
        let inherited = settings.launch_overrides();
        assert!(inherited.java.is_none());
        assert!(inherited.jvm_args.is_none());
        assert!(inherited.min_mb.is_none() && inherited.max_mb.is_none());
        store.set_instance_java_settings(&instance, &settings)?;
        assert_eq!(fs::read_to_string(&config)?, seed);

        settings.override_location = true;
        settings.java_path = Some(r"C:\Prism Java\bin\javaw.exe".into());
        store.set_instance_java_settings(&instance, &settings)?;
        let overrides = instance.launch_overrides()?;
        assert_eq!(overrides.java, settings.java_path);
        assert!(overrides.jvm_args.is_none());
        assert!(overrides.min_mb.is_none() && overrides.max_mb.is_none());

        settings.override_location = false;
        settings.java_path = None;
        settings.override_args = true;
        settings.jvm_args = Some(r#"-Dfixture.dir="C:\Spaced Path""#.into());
        settings.override_memory = true;
        settings.min_mb = Some(1200);
        settings.max_mb = Some(3200);
        store.set_instance_java_settings(&instance, &settings)?;
        let reopened = instance.java_settings()?;
        assert_eq!(
            reopened.java_path.as_deref(),
            Some(r"C:\Prism Java\bin\javaw.exe")
        );
        let overrides = instance.launch_overrides()?;
        assert!(overrides.java.is_none());
        assert_eq!(overrides.jvm_args, settings.jvm_args);
        assert_eq!(
            (overrides.min_mb, overrides.max_mb),
            (Some(1200), Some(3200))
        );
        let cfg = read_config(&instance.path)?;
        assert_eq!(cfg.get("MinMemoryAlloc").as_deref(), Some("1200"));
        assert!(cfg.get("MinMemAlloc").is_none());
        assert_eq!(cfg.get("MaxMemAlloc").as_deref(), Some("3200"));

        settings.override_memory = false;
        settings.min_mb = None;
        settings.max_mb = None;
        store.set_instance_java_settings(&instance, &settings)?;
        assert!(instance.launch_overrides()?.min_mb.is_none());
        let disabled = instance.java_settings()?;
        assert_eq!((disabled.min_mb, disabled.max_mb), (Some(1200), Some(3200)));

        settings.override_memory = true;
        settings.jvm_args = Some(String::new());
        store.set_instance_java_settings(&instance, &settings)?;
        let overrides = instance.launch_overrides()?;
        assert_eq!(overrides.jvm_args.as_deref(), Some(""));
        assert!(overrides.min_mb.is_none() && overrides.max_mb.is_none());
        let saved = fs::read_to_string(&config)?;
        assert!(saved.contains("IgnoreJavaCompatibility=true\nPermGen=128\n"));
        assert!(saved.ends_with("[Other]\nJavaPath=other executable\nMinMemoryAlloc=11\n"));
        assert_eq!(
            fs::read(&global)?,
            b"[General]\nJavaPath=global\nJvmArgs=global arguments\n"
        );
        Ok(())
    }

    #[test]
    fn repairs_invalid_active_java_memory_and_keeps_a_failed_edit_atomic() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Java settings", "", "1.21.1", "default")?;
        let config = instance.path.join(CONFIG);
        let mut seed = fs::read_to_string(&config)?;
        seed.push_str("OverrideMemory=true\nMinMemAlloc=malformed\nMaxMemAlloc=3072\n");
        fs::write(&config, &seed)?;
        assert!(
            instance
                .launch_overrides()
                .unwrap_err()
                .to_string()
                .contains("MinMemAlloc")
        );

        let mut settings = instance.java_settings()?;
        assert!(settings.min_mb.is_none());
        settings.min_mb = Some(1024);
        settings.override_args = true;
        settings.jvm_args = Some("invalid\0argument".into());
        assert!(store.set_instance_java_settings(&instance, &settings).is_err());
        assert_eq!(fs::read_to_string(&config)?, seed);

        settings.override_args = false;
        store.set_instance_java_settings(&instance, &settings)?;
        let overrides = instance.launch_overrides()?;
        assert_eq!(overrides.min_mb, Some(1024));
        assert_eq!(overrides.max_mb, Some(3072));
        assert!(overrides.jvm_args.is_none());
        Ok(())
    }

    #[test]
    fn java_compatibility_setting_follows_the_location_override() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Java compatibility", "", "1.21.1", "default")?;
        let mut settings = instance.java_settings()?;
        assert_eq!(settings.ignore_compatibility, None);

        settings.override_location = true;
        for ignore in [Some(true), Some(false)] {
            settings.ignore_compatibility = ignore;
            store.set_instance_java_settings(&instance, &settings)?;
            let reopened = instance.java_settings()?;
            assert_eq!(reopened.ignore_compatibility, ignore);
            assert_eq!(reopened.launch_overrides().ignore_java_compatibility, ignore);
            assert_eq!(instance.launch_overrides()?.ignore_java_compatibility, ignore);
        }

        settings.override_location = false;
        settings.ignore_compatibility = None;
        store.set_instance_java_settings(&instance, &settings)?;
        assert_eq!(instance.java_settings()?.ignore_compatibility, Some(false));
        assert_eq!(instance.launch_overrides()?.ignore_java_compatibility, None);

        settings.override_location = true;
        store.set_instance_java_settings(&instance, &settings)?;
        assert_eq!(instance.java_settings()?.ignore_compatibility, None);
        assert_eq!(instance.launch_overrides()?.ignore_java_compatibility, None);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_instances_and_copy_entries() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().join("data"))?;
        let instance = store.create("Instance", "", "1.21.1", "default")?;
        let external = directory.path().join("external");
        fs::create_dir(&external)?;
        fs::write(external.join(CONFIG), "name=External")?;
        std::os::unix::fs::symlink(&external, store.instances_dir().join("Link"))?;
        std::os::unix::fs::symlink(&external, instance.game_dir().join("link"))?;

        assert_eq!(store.list()?.len(), 1);
        assert!(store.copy(&instance, "Copy").is_err());
        assert!(
            store
                .export_zip(&instance, &directory.path().join("blocked.zip"))
                .is_err()
        );
        assert!(!directory.path().join("blocked.zip").exists());
        assert_eq!(fs::read_to_string(external.join(CONFIG))?, "name=External");
        assert_eq!(store.list()?.len(), 1);
        Ok(())
    }

    #[test]
    fn reopens_instance_after_interrupted_pack_publication() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let store = Store::new(temporary.path().into())?;
        let instance = store.create("Interrupted pack", "Managed", "1.21.1", "grass")?;
        let backup = store.stage()?.keep();
        fs::write(backup.join("target-id"), &instance.id)?;
        fs::rename(&instance.path, backup.join("previous-instance"))?;

        let reopened = Store::new(temporary.path().into())?;
        let recovered = reopened.list()?;
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].id, instance.id);
        assert_eq!(recovered[0].group, "Managed");
        assert!(!backup.exists());
        Ok(())
    }

    fn days_in_month(year: i64, month: u32) -> u32 {
        match month {
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    #[test]
    fn formats_known_epoch_dates() {
        for (millis, expected) in [
            (0, "01-01-1970 12:00 AM"),
            (951_782_400_000, "29-02-2000 12:00 AM"),
            (1_078_012_800_000, "29-02-2004 12:00 AM"),
            (1_700_000_000_000, "14-11-2023 10:13 PM"),
            (1_709_164_800_000, "29-02-2024 12:00 AM"),
            (1_785_000_000_000, "25-07-2026 05:20 PM"),
            (4_102_444_800_000, "01-01-2100 12:00 AM"),
            (-86_400_000, "31-12-1969 12:00 AM"),
            (-1_000, "31-12-1969 11:59 PM"),
        ] {
            assert_eq!(format_epoch_date(millis), expected, "millis = {millis}");
        }
    }

    #[test]
    fn epoch_dates_match_a_naive_calendar_walk() {
        // Forward from 1970-01-01 to well past 2100 ...
        let (mut y, mut m, mut d) = (1970_i64, 1_u32, 1_u32);
        for day in 0..47_500_i64 {
            assert_eq!(
                format_epoch_date(day * 86_400_000),
                format!("{d:02}-{m:02}-{y} 12:00 AM"),
                "day {day}"
            );
            d += 1;
            if d > days_in_month(y, m) {
                d = 1;
                m += 1;
                if m > 12 {
                    m = 1;
                    y += 1;
                }
            }
        }
        // ... and backward from 1969-12-31.
        let (mut y, mut m, mut d) = (1969_i64, 12_u32, 31_u32);
        for day in 1..=25_000_i64 {
            assert_eq!(
                format_epoch_date(-day * 86_400_000),
                format!("{d:02}-{m:02}-{y} 12:00 AM"),
                "day -{day}"
            );
            if d == 1 {
                if m == 1 {
                    m = 12;
                    y -= 1;
                } else {
                    m -= 1;
                }
                d = days_in_month(y, m);
            } else {
                d -= 1;
            }
        }
    }

    #[test]
    fn prettifies_durations() {
        assert_eq!(prettify_duration(-5, false), "0min 0s");
        assert_eq!(prettify_duration(59, true), "0min 59s");
        assert_eq!(prettify_duration(3_725, false), "1h 2min");
        assert_eq!(prettify_duration(90_061, false), "1d 1h 1min");
        assert_eq!(prettify_duration(90_061, true), "25h 1min");
    }

    #[test]
    fn restore_skips_damaged_trash_slots() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Keep me", "", "1.21.1", "default")?;
        store.delete(&instance)?;
        let damaged = store.instances_dir().join(TRASH).join("deleted-damaged");
        fs::create_dir_all(damaged.join("instance"))?;
        fs::write(damaged.join("deletion.json"), "{not json")?;
        assert_eq!(store.restore_last_deleted()?.id, instance.id);
        Ok(())
    }

    #[test]
    fn list_skips_a_broken_instance_instead_of_failing() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        store.create("Good", "", "1.21.1", "default")?;
        let broken = store.create("Broken", "", "1.21.1", "default")?;
        fs::write(broken.path.join(PACK), "{broken")?;
        let listed = store.list()?;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Good");
        Ok(())
    }

    #[test]
    fn list_assigns_each_instance_to_its_group() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        store.create("A", "One", "1.21.1", "default")?;
        store.create("B", "Two", "1.21.1", "default")?;
        store.create("C", "", "1.21.1", "default")?;
        store.create("D", "One", "1.21.1", "default")?;
        let groups: BTreeMap<_, _> = store
            .list()?
            .into_iter()
            .map(|instance| (instance.name, instance.group))
            .collect();
        assert_eq!(groups["A"], "One");
        assert_eq!(groups["B"], "Two");
        assert_eq!(groups["C"], "");
        assert_eq!(groups["D"], "One");
        Ok(())
    }

    #[test]
    fn refuses_to_load_oversized_text_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Huge", "", "1.21.1", "default")?;
        let config = File::options()
            .write(true)
            .open(instance.path.join(CONFIG))?;
        config.set_len(MAX_TEXT_FILE + 1)?; // sparse: nothing is really allocated
        assert!(store.notes(&instance).is_err());
        assert!(store.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn config_edits_stay_inside_general_when_the_file_has_a_bom() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Bom", "", "1.21.1", "default")?;
        fs::write(
            instance.path.join(CONFIG),
            "\u{feff}[General]\niconKey=default\n[Other]\nx=1\n",
        )?;
        store.rename(&instance, "Renamed")?;
        let config = fs::read_to_string(instance.path.join(CONFIG))?;
        assert!(config.starts_with("[General]\nname=Renamed\n"), "{config:?}");
        assert_eq!(store.list()?[0].name, "Renamed");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn atomic_writes_keep_file_permissions() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Modes", "", "1.21.1", "default")?;
        let config = instance.path.join(CONFIG);
        fs::set_permissions(&config, fs::Permissions::from_mode(0o640))?;
        store.set_notes(&instance, "hello")?;
        assert_eq!(fs::metadata(&config)?.permissions().mode() & 0o777, 0o640);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn filtered_export_ignores_unrelated_symlinks() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().join("data"))?;
        let instance = store.create("Instance", "", "1.21.1", "default")?;
        std::os::unix::fs::symlink(directory.path(), instance.game_dir().join("link"))?;
        fs::write(instance.game_dir().join("keep.txt"), "x")?;
        let included = [CONFIG, PACK, "minecraft/keep.txt"].map(PathBuf::from);
        let archive = directory.path().join("filtered.zip");
        store.export_zip_filtered(&instance, &archive, Some(&included))?;
        let mut zip = ZipArchive::new(File::open(&archive)?)?;
        assert!(zip.by_name("minecraft/keep.txt").is_ok());
        assert!(zip.by_name("minecraft/link").is_err());
        Ok(())
    }

    #[test]
    fn export_stores_precompressed_files_and_still_round_trips() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Mods", "", "1.21.1", "default")?;
        let mods = instance.game_dir().join("mods");
        fs::create_dir(&mods)?;
        fs::write(mods.join("a.JAR"), vec![7_u8; 4096])?;
        fs::write(instance.game_dir().join("options.txt"), "x".repeat(4096))?;
        let archive = directory.path().join("mods.zip");
        store.export_zip(&instance, &archive)?;
        let mut zip = ZipArchive::new(File::open(&archive)?)?;
        assert_eq!(
            zip.by_name("minecraft/mods/a.JAR")?.compression(),
            CompressionMethod::Stored
        );
        assert_eq!(
            zip.by_name("minecraft/options.txt")?.compression(),
            CompressionMethod::Deflated
        );
        let imported = store.import_zip(&archive, Some("Mods copy"), "")?;
        assert_eq!(
            fs::read(imported.game_dir().join("mods/a.JAR"))?,
            vec![7_u8; 4096]
        );
        Ok(())
    }

    #[test]
    fn recovers_interrupted_update_when_the_marker_ends_with_a_newline() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let store = Store::new(temporary.path().into())?;
        let instance = store.create("Newline marker", "", "1.21.1", "grass")?;
        let backup = store.stage()?.keep();
        fs::write(backup.join("target-id"), format!("{}\n", instance.id))?;
        fs::rename(&instance.path, backup.join("previous-instance"))?;

        let recovered = Store::new(temporary.path().into())?.list()?;
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].id, instance.id);
        Ok(())
    }
}
