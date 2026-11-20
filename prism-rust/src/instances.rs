use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::{Builder, NamedTempFile, TempDir};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::minecraft::LaunchTarget;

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

impl Instance {
    pub fn statusbar_description(&self) -> String {
        let mut desc = format!("Minecraft {}", self.version);
        if self.last_time_played > 0 && self.last_launch_time > 0 {
            let date = format_epoch_date(self.last_launch_time);
            let last_dur = prettify_duration(self.last_time_played);
            desc.push_str(&format!(", last played on {date} for {last_dur}"));
        }
        if self.total_time_played > 0 {
            let total_dur = prettify_duration(self.total_time_played);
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

    pub fn launch_overrides(&self) -> Result<LaunchOverrides> {
        let ini = read_config(&self.path)?;
        let mut overrides = LaunchOverrides::default();
        if ini.enabled("OverrideJavaLocation") {
            overrides.java = ini.get("JavaPath").filter(|path| !path.trim().is_empty());
        }
        if ini.enabled("OverrideJavaArgs") {
            overrides.jvm_args = ini.get("JvmArgs");
        }
        if ini.enabled("OverrideMemory") {
            overrides.min_mb = ini.memory("MinMemAlloc", "MinMemoryAlloc")?;
            overrides.max_mb = ini.memory("MaxMemAlloc", "MaxMemoryAlloc")?;
        }
        if ini.enabled("JoinServerOnLaunch") {
            overrides.target = ini.get("JoinServerOnLaunchAddress")
                .filter(|address| !address.is_empty())
                .map(LaunchTarget::Server)
                .or_else(|| ini.get("JoinWorldOnLaunch")
                    .filter(|world| !world.is_empty())
                    .map(LaunchTarget::World));
        }
        Ok(overrides)
    }
}

#[derive(Debug, Default)]
pub struct LaunchOverrides {
    pub java: Option<String>,
    pub jvm_args: Option<String>,
    pub min_mb: Option<u32>,
    pub max_mb: Option<u32>,
    pub(crate) target: Option<LaunchTarget>,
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
            .or_else(|| home.map(|path| path.join(".local/share")))
    };
    platform_data
        .unwrap_or_else(|| PathBuf::from("."))
        .join("PrismRust")
}

impl Store {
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

    pub fn list(&self) -> Result<Vec<Instance>> {
        self.check_instances_dir()?;
        let groups = self.read_groups()?;
        let mut instances = Vec::new();
        for entry in sorted_entries(&self.instances)? {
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
            let group = groups.group_for(&id);
            instances.push(load_instance(id, path, group)?);
        }
        instances.sort_by_cached_key(|instance| {
            (
                instance.group.to_lowercase(),
                instance.name.to_lowercase(),
                instance.id.clone(),
            )
        });
        Ok(instances)
    }

    pub fn create(&self, name: &str, group: &str, version: &str, icon: &str) -> Result<Instance> {
        validate_label("Instance name", name)?;
        validate_label("Minecraft version", version)?;
        let _lock = self.lock()?;
        let staging = self.stage()?;
        initialize_instance(staging.path(), name, version, icon, None)?;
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
        validate_label("Instance name", name)?;
        let _lock = self.lock()?;
        let source = self.checked_instance(instance)?;
        let group = self.read_groups()?.group_for(&instance.id);
        let staging = self.stage()?;
        copy_directory(&source, staging.path())?;
        write_config_value(staging.path(), "name", name)?;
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
            let Some(data) = read_optional(&slot.join("deletion.json"))? else {
                continue;
            };
            let deletion: Deletion = serde_json::from_str(&data)?;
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
        let mut buffer = [0; 64 * 1024];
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

    pub fn export_zip(&self, instance: &Instance, destination: &Path) -> Result<()> {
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
            "Export outside the instance folder"
        );
        let mut temp = NamedTempFile::new_in(parent)?;
        let mut archive = ZipWriter::new(temp.as_file_mut());
        export_children(&mut archive, &source, Path::new(""))?;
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
            if !is_instance_id(&id) {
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

    fn update_group(&self, id: &str, group: &str) -> Result<()> {
        let mut groups = self.read_groups()?;
        let group = group.trim();
        if groups.group_for(id) == group {
            return Ok(());
        }
        let previous = groups.group_for(id);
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
        write_atomic(
            &self.root.join(GROUPS),
            &serde_json::to_vec_pretty(&groups)?,
        )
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
    let secs = millis / 1000;
    let days = (secs / 86400) + 719468;
    let era = (if days >= 0 { days } else { days - 146096 }) / 146097;
    let doe = (days - era * 146097) as u32;
    let yoe = (doe - doe / 1024 + doe / 1461 - doe / 14241) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };

    let time_of_day = (secs % 86400).rem_euclid(86400);
    let hour24 = time_of_day / 3600;
    let minute = (time_of_day % 3600) / 60;
    let am_pm = if hour24 >= 12 { "PM" } else { "AM" };
    let hour12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };
    format!("{d:02}-{m:02}-{y} {hour12:02}:{minute:02} {am_pm}")
}

pub fn prettify_duration(seconds: i64) -> String {
    let secs = seconds % 60;
    let mins = (seconds / 60) % 60;
    let hours = (seconds / 3600) % 24;
    let days = seconds / 86400;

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
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(
            meta.is_file(),
            "Expected a regular file at {}",
            path.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    Ok(Some(
        fs::read_to_string(path).with_context(|| format!("Read {}", path.display()))?,
    ))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = NamedTempFile::new_in(path.parent().context("No parent directory")?)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)
        .with_context(|| format!("Write {}", path.display()))?;
    Ok(())
}

fn sorted_entries(directory: &Path) -> Result<Vec<fs::DirEntry>> {
    let mut children = fs::read_dir(directory)?.collect::<io::Result<Vec<_>>>()?;
    children.sort_by_key(fs::DirEntry::file_name);
    Ok(children)
}

fn copy_directory(source: &Path, destination: &Path) -> Result<()> {
    for child in sorted_entries(source)? {
        let relative = child.file_name();
        let source_path = child.path();
        let destination_path = destination.join(relative);
        let kind = child.file_type()?;
        if kind.is_dir() {
            fs::create_dir(&destination_path)?;
            copy_directory(&source_path, &destination_path)?;
        } else {
            ensure!(
                kind.is_file(),
                "Cannot copy non-regular file {}",
                source_path.display()
            );
            fs::copy(&source_path, &destination_path)?;
        }
    }
    Ok(())
}

fn safe_zip_path(item: &zip::read::ZipFile<'_, File>) -> Result<PathBuf> {
    let mode = item.unix_mode().unwrap_or_default() & 0o170000;
    ensure!(
        matches!(mode, 0 | 0o040000 | 0o100000),
        "Unsupported ZIP entry {}",
        item.name()
    );
    ensure!(
        !item.name().contains('\\') && !(cfg!(windows) && item.name().contains(':')),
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

fn zip_instance_prefix(archive: &mut ZipArchive<File>) -> Result<PathBuf> {
    let mut configs = Vec::new();
    let mut profiles = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        let item = archive.by_index(index)?;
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

fn export_children(
    archive: &mut ZipWriter<&mut File>,
    source: &Path,
    relative: &Path,
) -> Result<()> {
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true);
    for child in sorted_entries(&source.join(relative))? {
        let relative = relative.join(child.file_name());
        let name = zip_name(&relative)?;
        let kind = child.file_type()?;
        if kind.is_dir() {
            archive.add_directory(format!("{name}/"), options)?;
            export_children(archive, source, &relative)?;
        } else {
            ensure!(
                kind.is_file(),
                "Cannot export non-regular file {}",
                child.path().display()
            );
            archive.start_file(name, options)?;
            io::copy(&mut File::open(child.path())?, archive)?;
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
            lines: source.lines().map(str::to_owned).collect(),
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

    fn enabled(&self, key: &str) -> bool {
        self.get(key)
            .is_some_and(|value| matches!(value.to_ascii_lowercase().as_str(), "true" | "1"))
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
