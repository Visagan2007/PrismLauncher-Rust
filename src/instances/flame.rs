use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufReader, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tempfile::{NamedTempFile, TempDir, TempPath};
use zip::ZipArchive;

use crate::curseforge::{
    DATAPACK_CLASS_ID, FlameFileRef, FlameModLoader, FlameResolvedFile, MOD_CLASS_ID,
    WORLD_CLASS_ID, verify_file,
};
use crate::meta::MetaClient;
use crate::system::http::{self, DownloadJobOptions, TransferError};
use crate::system::progress::{TaskProgress, TaskStepHandle};

use super::{
    CONFIG, Instance, Store, components::update_profile_version_and_loader, copy_directory,
    initialize_instance, is_loader_version, load_instance, read_config, safe_zip_path,
    validate_label,
};

const MANIFEST_NAME: &str = "manifest.json";
const MANIFEST_LIMIT: u64 = 16 * 1024 * 1024;
const PACK_METADATA_LIMIT: u64 = 1024 * 1024;
const WORLD_ENTRY_LIMIT: usize = 100_000;
const WORLD_BYTES_LIMIT: u64 = 32 * 1024 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestFields {
    manifest_type: String,
    manifest_version: u32,
    minecraft: FlameMinecraft,
    name: Option<String>,
    version: Option<String>,
    #[serde(default)]
    files: Vec<ManifestFile>,
    overrides: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FlameMinecraft {
    pub version: String,
    #[serde(default)]
    pub mod_loaders: Vec<FlameModLoader>,
    #[serde(default)]
    pub recommended_ram: i32,
}

impl FlameMinecraft {
    pub fn loader(&self) -> Option<(&'static str, &str)> {
        self.mod_loaders.iter().rev().find_map(|loader| {
            let (kind, version) = loader.id.split_once('-')?;
            let (uid, version) = match kind {
                "neoforge" => (
                    "net.neoforged",
                    version.strip_prefix("1.20.1-").unwrap_or(version),
                ),
                "forge" => ("net.minecraftforge", version),
                "fabric" => ("net.fabricmc.fabric-loader", version),
                "quilt" => ("org.quiltmc.quilt-loader", version),
                _ => return None,
            };
            Some((uid, version))
        })
    }
}

#[derive(Deserialize)]
struct ManifestFile {
    #[serde(rename = "projectID")]
    project_id: u32,
    #[serde(rename = "fileID")]
    file_id: u32,
    #[serde(default)]
    required: Option<bool>,
}

#[derive(Debug)]
pub(crate) struct FlamePackManifest {
    pub minecraft: FlameMinecraft,
    pub name: String,
    pub version: String,
    pub files: BTreeMap<u32, FlameFileRef>,
    pub overrides: Option<PathBuf>,
}

impl FlamePackManifest {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        let fields: ManifestFields =
            serde_json::from_slice(raw).context("Read CurseForge pack manifest")?;
        ensure!(
            fields.manifest_type == "minecraftModpack",
            "Not a modpack manifest"
        );
        ensure!(
            fields.manifest_version == 1,
            "Unknown manifest version ({})",
            fields.manifest_version
        );
        let mut minecraft = fields.minecraft;
        minecraft
            .version
            .truncate(minecraft.version.trim_end_matches('.').len());
        validate_label("Minecraft version", &minecraft.version)?;
        let mut files = BTreeMap::new();
        for entry in fields.files {
            ensure!(
                entry.project_id > 0 && entry.file_id > 0,
                "CurseForge file and project IDs must be positive"
            );
            files.insert(
                entry.file_id,
                FlameFileRef {
                    file_id: entry.file_id,
                    project_id: entry.project_id,
                    required: entry.required.unwrap_or(true),
                },
            );
        }
        let overrides = match fields.overrides.as_deref().unwrap_or("overrides") {
            "" => None,
            path => Some(relative_path(path)?),
        };
        Ok(Self {
            minecraft,
            name: fields.name.unwrap_or_else(|| "Unnamed".into()),
            version: fields.version.unwrap_or_default(),
            files,
            overrides,
        })
    }
}

pub(crate) struct PreparedFlamePack {
    pub manifest: FlamePackManifest,
    archive: ZipArchive<BufReader<File>>,
    raw: Vec<u8>,
    overrides: BTreeMap<PathBuf, OverrideEntry>,
    overrides_present: bool,
}

struct OverrideEntry {
    archive_index: usize,
    directory: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct FlameOrigin {
    pub project_id: u32,
    pub version_id: u32,
}

pub(crate) struct FlameInstallOptions<'a> {
    pub name: Option<&'a str>,
    pub group: &'a str,
    pub icon: &'a str,
    pub managed: Option<FlameOrigin>,
    pub enabled_optional: &'a [u32],
    pub manual_files: &'a BTreeMap<u32, PathBuf>,
    pub skipped_blocked: &'a [u32],
    pub allow_untrusted: bool,
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

pub(crate) struct FlameUpdateOptions<'a> {
    pub managed: Option<FlameOrigin>,
    pub enabled_optional: &'a [u32],
    pub manual_files: &'a BTreeMap<u32, PathBuf>,
    pub skipped_blocked: &'a [u32],
    pub allow_untrusted: bool,
    pub keep_saves: bool,
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

struct InstallFile<'a> {
    metadata: &'a FlameResolvedFile,
    destination: PathBuf,
    manual: Option<&'a Path>,
}

type FlameAcquire<'a> = dyn FnMut(Vec<InstallFile<'_>>, &Path, &mut BTreeSet<PathBuf>, &mut String) -> Result<()> + 'a;

impl Store {
    pub(crate) fn prepare_flame_pack(source: &Path) -> Result<PreparedFlamePack> {
        Self::prepare_flame_pack_file(File::open(source)?)
    }

    pub(crate) fn prepare_flame_pack_file(source: File) -> Result<PreparedFlamePack> {
        PreparedFlamePack::open(source)
    }

    #[cfg(test)]
    pub(crate) fn install_flame_pack(
        &self,
        pack: PreparedFlamePack,
        files: &[FlameResolvedFile],
        options: FlameInstallOptions<'_>,
        mut fetch: impl FnMut(&FlameResolvedFile) -> Result<File>,
    ) -> Result<Instance> {
        self.install_flame_pack_inner(pack, files, &options, None, &mut |install, game_dir, destinations, installed_rel| {
            acquire_flame_files_sequential(
                install,
                game_dir,
                destinations,
                installed_rel,
                false,
                false,
                options.cancelled,
                options.on_progress,
                &mut fetch,
            )
        })
    }

    pub(crate) fn install_flame_pack_with_progress(
        &self,
        pack: PreparedFlamePack,
        files: &[FlameResolvedFile],
        options: FlameInstallOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
        fetch: impl Fn(&FlameResolvedFile, &Path, &TaskStepHandle, &AtomicBool) -> std::result::Result<TempPath, TransferError>
            + Sync,
    ) -> Result<Instance> {
        self.install_flame_pack_inner(
            pack,
            files,
            &options,
            progress,
            &mut |install, game_dir, destinations, installed_rel| {
                acquire_flame_files_concurrent(
                    install,
                    game_dir,
                    destinations,
                    installed_rel,
                    false,
                    false,
                    options.cancelled,
                    options.on_progress,
                    progress,
                    &fetch,
                )
            },
        )
    }

    fn install_flame_pack_inner(
        &self,
        mut pack: PreparedFlamePack,
        files: &[FlameResolvedFile],
        options: &FlameInstallOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
        acquire: &mut FlameAcquire<'_>,
    ) -> Result<Instance> {
        check_cancelled_with_progress(options.cancelled, progress)?;
        ensure!(
            options.allow_untrusted || pack.untrusted_files().is_empty(),
            "The CurseForge pack contains bundled mods that require approval"
        );
        let cancel_flag = effective_cancelled(options.cancelled, progress);
        let name = options.name.unwrap_or(&pack.manifest.name).to_owned();
        validate_label("CurseForge pack name", &name)?;
        let install = plan_files(&pack.manifest, files, options)?;
        let loader = resolve_loader(&pack.manifest.minecraft, cancel_flag)?;
        let icon = if !matches!(options.icon, "" | "default") {
            options.icon.to_owned()
        } else {
            let target_key =
                super::icon::sanitize_icon_key(&format!("Flame_{name}_Icon"), "flame_icon");
            let overrides_folder = pack
                .manifest
                .overrides
                .as_ref()
                .and_then(|path| path.to_str())
                .unwrap_or("overrides")
                .to_owned();
            let overrides_mc = format!("{overrides_folder}/minecraft");
            let overrides_dot_mc = format!("{overrides_folder}/.minecraft");
            if let Some(installed) = super::icon::install_bundled_icon_from_zip(
                self.icons_dir(),
                &mut pack.archive,
                &[
                    "",
                    &overrides_folder,
                    "minecraft",
                    ".minecraft",
                    &overrides_mc,
                    &overrides_dot_mc,
                ],
                &target_key,
            ) {
                installed
            } else {
                pack_icon(&pack.manifest.name, options.icon).to_owned()
            }
        };
        let stage = self.stage()?;
        initialize_instance(
            stage.path(),
            &name,
            &pack.manifest.minecraft.version,
            &icon,
            loader
                .as_ref()
                .map(|(uid, version)| (*uid, version.as_str())),
        )?;
        write_pack_settings(
            stage.path(),
            &name,
            &pack.manifest,
            options.managed.as_ref(),
        )?;
        pack.stage_overrides(&stage, cancel_flag)?;

        let game_dir = stage.path().join("minecraft");
        let mut destinations = BTreeSet::new();
        let mut installed_rel = String::new();
        acquire(install, &game_dir, &mut destinations, &mut installed_rel)?;
        fs::write(stage.path().join("flame/installed-files.txt"), installed_rel)?;
        check_cancelled_with_progress(options.cancelled, progress)?;
        let _lock = self.lock()?;
        check_cancelled_with_progress(options.cancelled, progress)?;
        self.commit(stage.path(), &name, options.group)
    }

    #[cfg(test)]
    pub(crate) fn update_flame_pack(
        &self,
        instance: &Instance,
        pack: PreparedFlamePack,
        files: &[FlameResolvedFile],
        options: FlameUpdateOptions<'_>,
        mut fetch: impl FnMut(&FlameResolvedFile) -> Result<File>,
    ) -> Result<Instance> {
        let keep_saves = options.keep_saves;
        self.update_flame_pack_inner(
            instance,
            pack,
            files,
            &options,
            None,
            &mut |install, game_dir, destinations, installed_rel| {
                acquire_flame_files_sequential(
                    install,
                    game_dir,
                    destinations,
                    installed_rel,
                    true,
                    keep_saves,
                    options.cancelled,
                    options.on_progress,
                    &mut fetch,
                )
            },
        )
    }

    pub(crate) fn update_flame_pack_with_progress(
        &self,
        instance: &Instance,
        pack: PreparedFlamePack,
        files: &[FlameResolvedFile],
        options: FlameUpdateOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
        fetch: impl Fn(&FlameResolvedFile, &Path, &TaskStepHandle, &AtomicBool) -> std::result::Result<TempPath, TransferError>
            + Sync,
    ) -> Result<Instance> {
        let keep_saves = options.keep_saves;
        self.update_flame_pack_inner(
            instance,
            pack,
            files,
            &options,
            progress,
            &mut |install, game_dir, destinations, installed_rel| {
                acquire_flame_files_concurrent(
                    install,
                    game_dir,
                    destinations,
                    installed_rel,
                    true,
                    keep_saves,
                    options.cancelled,
                    options.on_progress,
                    progress,
                    &fetch,
                )
            },
        )
    }

    fn update_flame_pack_inner(
        &self,
        instance: &Instance,
        mut pack: PreparedFlamePack,
        files: &[FlameResolvedFile],
        options: &FlameUpdateOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
        acquire: &mut FlameAcquire<'_>,
    ) -> Result<Instance> {
        check_cancelled_with_progress(options.cancelled, progress)?;
        ensure!(
            options.allow_untrusted || pack.untrusted_files().is_empty(),
            "The CurseForge pack contains bundled mods that require approval"
        );
        let cancel_flag = effective_cancelled(options.cancelled, progress);
        let _lock = self.lock()?;
        let (scoped, source) = self.for_instance_update(instance)?;
        let group = self.read_groups()?.group_for(&instance.id);
        let original = load_instance(instance.id.clone(), source.clone(), group.clone())?;
        let config = read_config(&source)?;
        ensure!(
            config
                .get("ManagedPackType")
                .is_none_or(|provider| matches!(provider.as_str(), "" | "flame")),
            "The instance tracks a different modpack provider"
        );
        let old_project_str = config.get("ManagedPackID").unwrap_or_default();
        if let Some(origin) = options.managed {
            ensure!(
                old_project_str.is_empty() || old_project_str == origin.project_id.to_string(),
                "This update belongs to a different CurseForge project"
            );
        }

        let install_opts = FlameInstallOptions {
            name: Some(&original.name),
            group: &group,
            icon: &original.icon,
            managed: options.managed,
            enabled_optional: options.enabled_optional,
            manual_files: options.manual_files,
            skipped_blocked: options.skipped_blocked,
            allow_untrusted: options.allow_untrusted,
            cancelled: cancel_flag,
            on_progress: options.on_progress,
        };
        let install = plan_files(&pack.manifest, files, &install_opts)?;
        let loader = resolve_loader(&pack.manifest.minecraft, cancel_flag)?;

        let replacement = scoped.stage()?;
        copy_directory(&source, replacement.path())?;
        check_cancelled_with_progress(options.cancelled, progress)?;

        let game_name = original
            .checked_game_dir()?
            .file_name()
            .context("Minecraft directory has no name")?
            .to_owned();
        let game_dir = replacement.path().join(game_name);
        fs::create_dir_all(&game_dir)?;

        let provenance = replacement.path().join("flame");
        if provenance.is_dir() {
            for inv_name in ["overrides.txt", "installed-files.txt"] {
                let inv_path = provenance.join(inv_name);
                if let Ok(content) = fs::read_to_string(&inv_path) {
                    for rel in content.lines().filter(|l| !l.is_empty()) {
                        if options.keep_saves
                            && Path::new(rel)
                                .components()
                                .next()
                                .and_then(|c| c.as_os_str().to_str())
                                .is_some_and(|s| s.eq_ignore_ascii_case("saves"))
                        {
                            continue;
                        }
                        if let Ok(safe_rel) = relative_path(rel) {
                            let target = game_dir.join(safe_rel);
                            if target.is_file() {
                                let _ = fs::remove_file(target);
                            }
                        }
                    }
                }
            }
            let _ = fs::remove_dir_all(&provenance);
        }

        fs::create_dir_all(&provenance)?;
        fs::write(provenance.join(MANIFEST_NAME), &pack.raw)?;
        let mut override_inv = String::new();
        if pack.overrides_present {
            for (relative, override_entry) in &pack.overrides {
                check_cancelled_with_progress(options.cancelled, progress)?;
                if options.keep_saves
                    && relative
                        .components()
                        .next()
                        .and_then(|c| c.as_os_str().to_str())
                        .is_some_and(|s| s.eq_ignore_ascii_case("saves"))
                {
                    continue;
                }
                let target = game_dir.join(relative);
                if override_entry.directory {
                    fs::create_dir_all(target)?;
                    continue;
                }
                fs::create_dir_all(
                    target
                        .parent()
                        .context("CurseForge override has no parent")?,
                )?;
                let src = pack.archive.by_index(override_entry.archive_index)?;
                let expected = src.size();
                if target.exists() {
                    let _ = fs::remove_file(&target);
                }
                let output = File::create_new(&target)?;
                let size =
                    copy_checked(src.take(expected.saturating_add(1)), output, cancel_flag)?;
                ensure!(
                    size == expected,
                    "ZIP size mismatch for {}",
                    relative.display()
                );
                override_inv.push_str(&relative.to_string_lossy().replace('\\', "/"));
                override_inv.push('\n');
            }
        }
        fs::write(provenance.join("overrides.txt"), override_inv)?;

        let mut destinations = BTreeSet::new();
        let mut installed_rel = String::new();
        acquire(install, &game_dir, &mut destinations, &mut installed_rel)?;
        fs::write(provenance.join("installed-files.txt"), installed_rel)?;

        update_profile_version_and_loader(
            replacement.path(),
            &pack.manifest.minecraft.version,
            loader.as_ref().map(|(uid, v)| (*uid, v.as_str())),
        )?;
        let retained_origin = options.managed.or_else(|| {
            old_project_str
                .parse::<u32>()
                .ok()
                .map(|project_id| FlameOrigin {
                    project_id,
                    version_id: 0,
                })
        });
        write_pack_settings(
            replacement.path(),
            &original.name,
            &pack.manifest,
            retained_origin.as_ref(),
        )?;
        let updated = load_instance(
            instance.id.clone(),
            replacement.path().to_owned(),
            original.group,
        )?;
        check_cancelled_with_progress(options.cancelled, progress)?;
        ensure!(self.checked_instance(instance)?.canonicalize()? == source, "The instance directory changed during the update");
        scoped.replace_instance_stage(replacement.path(), &source, "CurseForge")?;
        Ok(Instance {
            path: instance.path.clone(),
            instance_roots: instance.instance_roots.clone(),
            ..updated
        })
    }
}

fn pack_icon<'a>(pack_name: &str, icon: &'a str) -> &'a str {
    if !matches!(icon, "" | "default") {
        return icon;
    }
    if pack_name.contains("Direwolf20") {
        "steve"
    } else if pack_name.contains("FTB") || pack_name.contains("Feed The Beast") {
        "ftb_logo"
    } else {
        "flame"
    }
}

fn resolve_loader(
    minecraft: &FlameMinecraft,
    cancelled: Option<&AtomicBool>,
) -> Result<Option<(&'static str, String)>> {
    let Some((uid, version)) = minecraft.loader() else {
        return Ok(None);
    };
    if version != "recommended" {
        ensure!(
            is_loader_version(version),
            "Invalid CurseForge loader version {version}"
        );
        return Ok(Some((uid, version.to_owned())));
    }
    let index = MetaClient::default().fetch_index(uid)?;
    check_cancelled(cancelled)?;
    let version = index
        .versions
        .into_iter()
        .find(|version| {
            version.recommended
                && (!matches!(uid, "net.minecraftforge" | "net.neoforged")
                    || version.requires.iter().any(|requirement| {
                        requirement.uid == "net.minecraft"
                            && requirement.equals.as_deref() == Some(minecraft.version.as_str())
                    }))
        })
        .with_context(|| {
            format!(
                "No recommended {uid} version for Minecraft {}",
                minecraft.version
            )
        })?;
    Ok(Some((uid, version.version)))
}

fn write_pack_settings(
    stage: &Path,
    name: &str,
    manifest: &FlamePackManifest,
    origin: Option<&FlameOrigin>,
) -> Result<()> {
    // Local imports have no trustworthy provider identity. Managed installs use the
    // canonical manifest name and version label alongside the provider's IDs.
    let (id, version_id, pack_name, version_name) = match origin {
        Some(origin) => (
            origin.project_id.to_string(),
            origin.version_id.to_string(),
            manifest.name.as_str(),
            manifest.version.as_str(),
        ),
        None => (String::new(), String::new(), name, ""),
    };
    let mut config = read_config(stage)?;
    for (key, value) in [
        ("ManagedPack", "true"),
        ("ManagedPackType", "flame"),
        ("ManagedPackID", id.as_str()),
        ("ManagedPackName", pack_name),
        ("ManagedPackVersionID", version_id.as_str()),
        ("ManagedPackVersionName", version_name),
    ] {
        config.set(key, value);
    }
    if manifest.minecraft.recommended_ram > 0 {
        config.set("OverrideMemory", "true");
        config.set(
            "MaxMemAlloc",
            &manifest.minecraft.recommended_ram.to_string(),
        );
    }
    fs::write(stage.join(CONFIG), config.lines.join("\n") + "\n")?;
    Ok(())
}

fn plan_files<'a>(
    manifest: &FlamePackManifest,
    files: &'a [FlameResolvedFile],
    options: &FlameInstallOptions<'a>,
) -> Result<Vec<InstallFile<'a>>> {
    let mut by_id = BTreeMap::new();
    for file in files {
        ensure!(
            manifest
                .files
                .get(&file.file_id)
                .is_some_and(|expected| expected.project_id == file.project_id),
            "Unexpected CurseForge file {} for project {}",
            file.file_id,
            file.project_id
        );
        ensure!(
            by_id.insert(file.file_id, file).is_none(),
            "Duplicate metadata for CurseForge file {}",
            file.file_id
        );
    }
    let optional = options
        .enabled_optional
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let skipped = options
        .skipped_blocked
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let mut unique = BTreeSet::new();
    let mut plan = Vec::new();
    for reference in manifest.files.values() {
        let metadata = *by_id
            .get(&reference.file_id)
            .with_context(|| format!("Unresolved CurseForge file {}", reference.file_id))?;
        let manual = if metadata.download_url.is_none() {
            match options.manual_files.get(&metadata.file_id) {
                Some(path) => Some(path.as_path()),
                None if skipped.contains(&metadata.file_id) => continue,
                None => anyhow::bail!(
                    "CurseForge file {} requires manual acquisition",
                    metadata.file_name
                ),
            }
        } else {
            None
        };
        let mut filename = valid_file_name(&metadata.file_name)?.into_os_string();
        if !reference.required && !optional.contains(&metadata.file_id) {
            filename.push(".disabled");
        }
        ensure!(
            matches!(
                metadata.target_folder.as_str(),
                "mods" | "saves" | "resourcepacks" | "texturepacks" | "shaderpacks" | "datapacks"
            ),
            "Unsupported CurseForge resource folder {}",
            metadata.target_folder
        );
        let destination = Path::new(&metadata.target_folder).join(filename);
        ensure!(
            unique.insert(normalized_key(&destination)),
            "Duplicate CurseForge resource destination {}",
            destination.display()
        );
        plan.push(InstallFile {
            metadata,
            destination,
            manual,
        });
    }
    Ok(plan)
}

fn valid_file_name(name: &str) -> Result<PathBuf> {
    ensure!(
        !name.is_empty()
            && !name.contains(['/', '\\', ':'])
            && !name.chars().any(char::is_control)
            && !matches!(name, "." | ".."),
        "Invalid CurseForge resource filename"
    );
    // Match FS::RemoveInvalidPathChars after rejecting path components and
    // control characters. Java treats '!' as a separator inside jar URLs.
    Ok(PathBuf::from(name.replace(['<', '>', '"', '|', '?', '*', '!'], "-")))
}

fn open_manual_file(metadata: &FlameResolvedFile, path: &Path) -> Result<File> {
    if metadata.sha1.is_none() && metadata.md5.is_none() {
        ensure!(
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.to_lowercase() == metadata.file_name.to_lowercase()),
            "Choose the file named {}",
            metadata.file_name
        );
    }
    ensure!(fs::metadata(path)?.is_file(), "Expected a regular file");
    Ok(File::open(path)?)
}

pub(crate) fn validate_flame_file(
    metadata: &FlameResolvedFile,
    candidate: &Path,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    check_cancelled(cancelled)?;
    verify_file(
        metadata,
        &mut open_manual_file(metadata, candidate)?,
        cancelled,
    )
}

fn install_file(
    item: &InstallFile<'_>,
    source: &mut File,
    game_dir: &Path,
    destinations: &mut BTreeSet<PathBuf>,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    let metadata = item.metadata;
    let mut output = NamedTempFile::new_in(game_dir)?;
    let written = copy_checked(
        source.take(metadata.size.saturating_add(1)),
        &mut output,
        cancelled,
    )?;
    ensure!(
        written == metadata.size,
        "Size mismatch for {}",
        metadata.file_name
    );
    output.rewind()?;
    verify_file(metadata, output.as_file_mut(), cancelled)?;
    let folder = resource_folder(metadata, output.as_file_mut());
    let classified = folder.map(|folder| {
        Path::new(folder).join(item.destination.file_name().expect("planned filename"))
    });
    let destination = classified.as_deref().unwrap_or(&item.destination);
    ensure!(
        destinations.insert(normalized_key(destination)),
        "Duplicate CurseForge resource destination {}",
        destination.display()
    );
    check_cancelled(cancelled)?;
    let expand_world = (folder == Some("saves")
        || folder.is_none() && metadata.project_class_id == Some(WORLD_CLASS_ID))
        && destination
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"));
    let destination = game_dir.join(destination);
    ensure!(
        matches!(fs::symlink_metadata(&destination), Err(error) if error.kind() == std::io::ErrorKind::NotFound),
        "CurseForge download conflicts with an existing staged file at {}",
        destination.display()
    );
    fs::create_dir_all(
        destination
            .parent()
            .context("CurseForge file has no destination directory")?,
    )?;
    let mut output = output.persist(destination)?;
    if expand_world {
        expand_world_zip(&mut output, &game_dir.join("saves"), cancelled)
            .with_context(|| format!("Install CurseForge world {}", metadata.file_name))?;
    }
    Ok(())
}

fn resource_folder(metadata: &FlameResolvedFile, file: &mut File) -> Option<&'static str> {
    if metadata.project_class_id == Some(MOD_CLASS_ID)
        || !Path::new(&metadata.file_name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        return None;
    }
    let mut archive = ZipArchive::new(BufReader::new(file)).ok()?;
    let mod_markers = [
        "META-INF/mods.toml",
        "META-INF/neoforge.mods.toml",
        "mcmod.info",
        "fabric.mod.json",
        "quilt.mod.json",
        "forgeversion.properties",
        "litemod.json",
        "META-INF/nil/mappings.json",
    ];
    if mod_markers
        .iter()
        .any(|name| archive.index_for_name(name).is_some())
    {
        return Some("mods");
    }
    if valid_pack_metadata(&mut archive) {
        // Both resources use pack.mcmeta. Keep a provider-classified data pack
        // in datapacks when it does not also have resource-pack assets.
        if metadata.project_class_id == Some(DATAPACK_CLASS_ID)
            && !archive.file_names().filter_map(Result::ok).any(|name| name.starts_with("assets/"))
        {
            return Some("datapacks");
        }
        return Some("resourcepacks");
    }
    if archive.by_name("pack.txt").is_ok_and(|item| item.is_file()) {
        return Some("texturepacks");
    }
    // World archives take precedence over shaders in Prism's classifier.
    if archive
        .file_names()
        .filter_map(Result::ok)
        .any(|name| world_prefix(&name).is_some())
    {
        return Some("saves");
    }
    archive
        .file_names()
        .filter_map(Result::ok)
        .any(|name| {
            name.rsplit_once('/').is_some_and(|(parent, _)| {
                parent
                    .split('/')
                    .any(|folder| folder.eq_ignore_ascii_case("shaders"))
            })
        })
        .then_some("shaderpacks")
}

fn world_prefix(name: &str) -> Option<&str> {
    let (prefix, file) = name.rsplit_once('/')?;
    let world = match prefix.split_once('/') {
        Some((parent, world)) if parent.eq_ignore_ascii_case("saves") => world,
        Some(_) => return None,
        None => prefix,
    };
    (file == "level.dat"
        && !world.is_empty()
        && !world.contains('/')
        && !world.eq_ignore_ascii_case("saves"))
    .then_some(prefix)
}

fn expand_world_zip(file: &mut File, saves: &Path, cancelled: Option<&AtomicBool>) -> Result<()> {
    let mut archive = ZipArchive::new(BufReader::new(file)).context("Read world ZIP archive")?;
    ensure!(
        archive.len() <= WORLD_ENTRY_LIMIT,
        "World ZIP has too many entries"
    );
    let mut paths = BTreeSet::new();
    let mut entries = Vec::with_capacity(archive.len());
    let mut world = None;
    for index in 0..archive.len() {
        check_cancelled(cancelled)?;
        let entry = archive.by_index_raw(index)?;
        let path = safe_zip_path(&entry)?;
        let name = entry.name()?;
        ensure!(
            name
                .trim_end_matches('/')
                .split('/')
                .all(portable_world_component),
            "Unsafe world ZIP entry {}",
            name
        );
        ensure!(
            paths.insert(path.to_string_lossy().to_lowercase()),
            "Duplicate world ZIP entry {}",
            name
        );
        if entry.is_file()
            && let Some(prefix) = world_prefix(&name)
        {
            ensure!(world.is_none(), "World ZIP contains multiple world folders");
            world = Some(PathBuf::from(prefix));
        }
        entries.push((path, entry.is_dir(), entry.size()));
    }
    let world = world.context("World ZIP does not contain a world folder with level.dat")?;
    let name = world
        .file_name()
        .and_then(|name| name.to_str())
        .context("Invalid world folder name")?;
    fs::create_dir_all(saves)?;
    let destination = saves.join(super::next_id(saves, name)?);
    fs::create_dir(&destination)?;
    let mut total = 0_u64;
    for (index, (path, directory, size)) in entries.into_iter().enumerate() {
        check_cancelled(cancelled)?;
        let Ok(relative) = path.strip_prefix(&world) else {
            continue;
        };
        let path = destination.join(relative);
        if directory {
            fs::create_dir_all(path)?;
            continue;
        }
        total = total
            .checked_add(size)
            .filter(|&bytes| bytes <= WORLD_BYTES_LIMIT)
            .context("Expanded world ZIP exceeds the size limit")?;
        fs::create_dir_all(path.parent().context("World ZIP entry has no parent")?)?;
        let written = copy_checked(
            archive.by_index(index)?.take(size + 1),
            File::options().write(true).create_new(true).open(path)?,
            cancelled,
        )?;
        ensure!(written == size, "Invalid declared size in world ZIP");
    }
    Ok(())
}

fn portable_world_component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['<', '>', ':', '"', '\\', '|', '?', '*'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    !crate::platform::is_windows_reserved_name(name)
}

fn valid_pack_metadata<R: Read + Seek>(archive: &mut ZipArchive<R>) -> bool {
    let Ok(item) = archive.by_name("pack.mcmeta") else {
        return false;
    };
    if !item.is_file() || item.size() > PACK_METADATA_LIMIT {
        return false;
    }
    let Ok(metadata) =
        serde_json::from_reader::<_, serde_json::Value>(item.take(PACK_METADATA_LIMIT + 1))
    else {
        return false;
    };
    let nonzero_format = |value: &serde_json::Value| {
        value.as_i64().is_some_and(|value| value != 0)
            || value
                .get(0)
                .and_then(serde_json::Value::as_i64)
                .is_some_and(|value| value != 0)
    };
    let pack = &metadata["pack"];
    pack["pack_format"].as_i64().is_some_and(|value| value != 0)
        || nonzero_format(&pack["min_format"]) && nonzero_format(&pack["max_format"])
}

fn copy_checked(
    mut source: impl Read,
    mut output: impl Write,
    cancelled: Option<&AtomicBool>,
) -> Result<u64> {
    let mut buffer = [0; 32 * 1024];
    let mut written = 0;
    loop {
        check_cancelled(cancelled)?;
        let count = source.read(&mut buffer)?;
        if count == 0 {
            return Ok(written);
        }
        output.write_all(&buffer[..count])?;
        written += count as u64;
    }
}

fn is_saved_destination(path: &Path) -> bool {
    path.components()
        .next()
        .and_then(|c| c.as_os_str().to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("saves"))
}

fn check_cancelled_with_progress(
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
            && !progress.is_some_and(|p| p.is_cancelled()),
        "CurseForge pack operation cancelled"
    );
    Ok(())
}

fn effective_cancelled<'a>(
    cancelled: Option<&'a AtomicBool>,
    progress: Option<&'a Arc<TaskProgress>>,
) -> Option<&'a AtomicBool> {
    cancelled.or_else(|| progress.map(|p| p.cancelled_flag()))
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn acquire_flame_files_sequential(
    install: Vec<InstallFile<'_>>,
    game_dir: &Path,
    destinations: &mut BTreeSet<PathBuf>,
    installed_rel: &mut String,
    remove_existing: bool,
    keep_saves: bool,
    cancelled: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(usize, usize)>,
    mut fetch: impl FnMut(&FlameResolvedFile) -> Result<File>,
) -> Result<()> {
    let total = install.len();
    if let Some(progress) = on_progress {
        progress(0, total);
    }
    for (index, item) in install.into_iter().enumerate() {
        check_cancelled(cancelled)?;
        if keep_saves && is_saved_destination(&item.destination) {
            continue;
        }
        let mut src = match item.manual {
            Some(path) => open_manual_file(item.metadata, path),
            None => fetch(item.metadata),
        }
        .with_context(|| format!("Acquire {}", item.metadata.file_name))?;
        if remove_existing {
            let existing = game_dir.join(&item.destination);
            if existing.exists() {
                let _ = fs::remove_file(&existing);
            }
        }
        install_file(&item, &mut src, game_dir, destinations, cancelled)?;
        installed_rel.push_str(&item.destination.to_string_lossy().replace('\\', "/"));
        installed_rel.push('\n');
        if let Some(progress) = on_progress {
            progress(index + 1, total);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn acquire_flame_files_concurrent(
    install: Vec<InstallFile<'_>>,
    game_dir: &Path,
    destinations: &mut BTreeSet<PathBuf>,
    installed_rel: &mut String,
    remove_existing: bool,
    keep_saves: bool,
    cancelled: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(usize, usize)>,
    progress: Option<&Arc<TaskProgress>>,
    fetch: &(impl Fn(&FlameResolvedFile, &Path, &TaskStepHandle, &AtomicBool) -> std::result::Result<TempPath, TransferError>
          + Sync),
) -> Result<()> {
    enum StagedFlameSource {
        Downloaded(TempPath),
        Manual(PathBuf),
    }

    let active: Vec<InstallFile<'_>> = install
        .into_iter()
        .filter(|item| !(keep_saves && is_saved_destination(&item.destination)))
        .collect();
    let total = active.len();
    if let Some(cb) = on_progress {
        cb(0, total);
    }
    let download_stage = tempfile::tempdir_in(game_dir.parent().unwrap_or(game_dir))?;
    let slots: Vec<Mutex<Option<StagedFlameSource>>> =
        (0..active.len()).map(|_| Mutex::new(None)).collect();
    let mut remote_indices = Vec::new();
    let mut manual_indices = Vec::new();
    for (idx, item) in active.iter().enumerate() {
        if item.manual.is_some() {
            manual_indices.push(idx);
        } else {
            remote_indices.push(idx);
        }
    }

    let mut done_so_far = 0usize;
    let dummy_cancel = AtomicBool::new(false);
    let cancel_flag = cancelled
        .or_else(|| progress.map(|p| p.cancelled_flag()))
        .unwrap_or(&dummy_cancel);

    if !remote_indices.is_empty() {
        if let Some(prog) = progress {
            prog.set_status("Downloading mods...");
        }

        let run_job = |tx: Option<std::sync::mpsc::Sender<()>>| -> Result<()> {
            let _tx_guard = tx;
            http::run_download_job(
                &remote_indices,
                DownloadJobOptions::new("Download CurseForge mods", progress.is_some()),
                progress,
                cancel_flag,
                |&idx| {
                    active[idx]
                        .metadata
                        .download_url
                        .as_deref()
                        .and_then(|raw| reqwest::Url::parse(raw).ok())
                },
                |&idx, step, worker_cancel| {
                    if worker_cancel.load(Ordering::Relaxed)
                        || progress.is_some_and(|p| p.is_cancelled())
                    {
                        return Err(TransferError::cancelled(None));
                    }
                    let temp_path = fetch(
                        active[idx].metadata,
                        download_stage.path(),
                        step,
                        worker_cancel,
                    )?;
                    *slots[idx].lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(StagedFlameSource::Downloaded(temp_path));

                    if let Some(sender) = _tx_guard.as_ref() {
                        let _ = sender.send(());
                    }
                    Ok(())
                },
            )
        };
        if let Some(cb) = on_progress {
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            std::thread::scope(|scope| {
                let worker = scope.spawn(move || run_job(Some(tx)));
                for (index, ()) in rx.into_iter().enumerate() {
                    cb(index + 1, total);
                }
                worker
                    .join()
                    .map_err(|_| anyhow::anyhow!("CurseForge download worker panicked"))?
            })?;
        } else {
            run_job(None)?;
        }
        done_so_far = remote_indices.len();
    }

    if !manual_indices.is_empty() {
        if let Some(prog) = progress {
            prog.set_status("Copying Blocked Mods...");
        }
        for idx in manual_indices {
            check_cancelled_with_progress(cancelled, progress)?;
            let item = &active[idx];
            let path = item.manual.expect("manual index");
            open_manual_file(item.metadata, path)
                .with_context(|| format!("Acquire {}", item.metadata.file_name))?;
            *slots[idx].lock().unwrap_or_else(|e| e.into_inner()) =
                Some(StagedFlameSource::Manual(path.to_path_buf()));
            done_so_far += 1;
            if let Some(cb) = on_progress {
                cb(done_so_far, total);
            }
        }
    }

    let eff_cancel = effective_cancelled(cancelled, progress);
    for (item, slot) in active.into_iter().zip(slots) {
        check_cancelled_with_progress(cancelled, progress)?;
        let staged = slot
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .with_context(|| format!("Missing acquired file {}", item.metadata.file_name))?;
        let mut src = match &staged {
            StagedFlameSource::Downloaded(path) => File::open(path)?,
            StagedFlameSource::Manual(path) => open_manual_file(item.metadata, path)
                .with_context(|| format!("Acquire {}", item.metadata.file_name))?,
        };
        if remove_existing {
            let existing = game_dir.join(&item.destination);
            if existing.exists() {
                let _ = fs::remove_file(&existing);
            }
        }
        install_file(&item, &mut src, game_dir, destinations, eff_cancel)?;
        installed_rel.push_str(&item.destination.to_string_lossy().replace('\\', "/"));
        installed_rel.push('\n');
    }
    Ok(())
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "CurseForge pack installation cancelled"
    );
    Ok(())
}

impl PreparedFlamePack {
    fn open(source: File) -> Result<Self> {
        let mut archive =
            ZipArchive::new(BufReader::new(source)).context("Open CurseForge pack archive")?;
        let mut raw = Vec::new();
        {
            let entry = archive
                .by_name(MANIFEST_NAME)
                .context("Missing CurseForge manifest.json at the archive root")?;
            ensure!(
                !entry.is_dir() && safe_zip_path(&entry)? == Path::new(MANIFEST_NAME),
                "Invalid CurseForge pack manifest entry"
            );
            entry.take(MANIFEST_LIMIT + 1).read_to_end(&mut raw)?;
            ensure!(
                raw.len() as u64 <= MANIFEST_LIMIT,
                "CurseForge pack manifest exceeds 16 MiB"
            );
        }
        let manifest = FlamePackManifest::parse(&raw)?;
        let mut overrides = BTreeMap::new();
        let mut overrides_present = false;
        if let Some(prefix) = &manifest.overrides {
            const MAX_OVERRIDE_ENTRIES: usize = 50_000;
            const MAX_OVERRIDE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
            ensure!(
                archive.len() <= MAX_OVERRIDE_ENTRIES,
                "CurseForge archive exceeds maximum entry limit"
            );
            let mut unique = BTreeMap::new();
            let mut expanded_bytes = 0_u64;
            for archive_index in 0..archive.len() {
                let entry = archive.by_index_raw(archive_index)?;
                let safe_path = safe_zip_path(&entry)?;
                let Ok(path) = safe_path.strip_prefix(prefix) else {
                    continue;
                };
                let is_dir = entry.is_dir();
                if !is_dir {
                    expanded_bytes = expanded_bytes
                        .checked_add(entry.size())
                        .filter(|&total| total <= MAX_OVERRIDE_BYTES)
                        .context("CurseForge overrides exceed expanded size limit")?;
                }
                overrides_present = true;
                if path.as_os_str().is_empty() {
                    ensure!(is_dir, "CurseForge overrides must be a directory");
                    continue;
                }
                let key = normalized_key(path);
                ensure!(
                    unique.insert(key, is_dir).is_none(),
                    "Duplicate CurseForge override {}",
                    path.display()
                );
                overrides.insert(
                    path.to_owned(),
                    OverrideEntry {
                        archive_index,
                        directory: is_dir,
                    },
                );
            }
            for path in unique.keys() {
                ensure!(
                    !path
                        .ancestors()
                        .skip(1)
                        .any(|parent| unique.get(parent) == Some(&false)),
                    "Conflicting CurseForge override {}",
                    path.display()
                );
            }
        }
        Ok(Self {
            manifest,
            archive,
            raw,
            overrides,
            overrides_present,
        })
    }

    #[cfg(test)]
    pub fn missing_overrides(&self) -> Option<&Path> {
        self.manifest
            .overrides
            .as_deref()
            .filter(|_| !self.overrides_present)
    }

    pub fn untrusted_files(&self) -> Vec<String> {
        self.overrides
            .iter()
            .filter(|(path, entry)| {
                !entry.directory
                    && path.components().count() > 1
                    && path
                        .components()
                        .next()
                        .and_then(|c| c.as_os_str().to_str())
                        .is_some_and(|first| first.eq_ignore_ascii_case("mods"))
            })
            .map(|(path, _)| path.to_string_lossy().replace('\\', "/"))
            .collect()
    }

    fn stage_overrides(&mut self, stage: &TempDir, cancelled: Option<&AtomicBool>) -> Result<()> {
        check_cancelled(cancelled)?;
        let provenance = stage.path().join("flame");
        fs::create_dir(&provenance)?;
        fs::write(provenance.join(MANIFEST_NAME), &self.raw)?;
        if !self.overrides_present {
            return Ok(());
        }
        let minecraft = stage.path().join("minecraft");
        fs::create_dir_all(&minecraft)?;
        ensure!(
            fs::symlink_metadata(&minecraft)?.is_dir(),
            "Invalid staged Minecraft directory"
        );
        ensure!(
            fs::read_dir(&minecraft)?.next().is_none(),
            "The staged Minecraft directory must be empty"
        );
        let mut inventory = String::new();
        for (relative, override_entry) in &self.overrides {
            check_cancelled(cancelled)?;
            let target = minecraft.join(relative);
            if override_entry.directory {
                fs::create_dir_all(target)?;
                continue;
            }
            fs::create_dir_all(
                target
                    .parent()
                    .context("CurseForge override has no parent")?,
            )?;
            let source = self.archive.by_index(override_entry.archive_index)?;
            let expected = source.size();
            let output = File::create_new(target)?;
            let size = copy_checked(source.take(expected.saturating_add(1)), output, cancelled)?;
            ensure!(
                size == expected,
                "ZIP size mismatch for {}",
                relative.display()
            );
            inventory.push_str(&relative.to_string_lossy().replace('\\', "/"));
            inventory.push('\n');
        }
        fs::write(provenance.join("overrides.txt"), inventory)?;
        Ok(())
    }
}

fn relative_path(path: &str) -> Result<PathBuf> {
    let path = path.replace('\\', "/");
    ensure!(
        !path.starts_with('/') && !path.contains(':') && !path.chars().any(char::is_control),
        "Invalid CurseForge relative path"
    );
    let mut result = PathBuf::new();
    for part in path.split('/').filter(|part| !matches!(*part, "" | ".")) {
        ensure!(part != "..", "Invalid CurseForge relative path");
        result.push(part);
    }
    ensure!(
        !result.as_os_str().is_empty(),
        "CurseForge path must name a file or directory"
    );
    Ok(result)
}

fn normalized_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use sha1::{Digest, Sha1};
    use std::cell::RefCell;
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    #[ignore = "requires PRISM_LATE_PACK_FIXTURE with pack.zip and mods, and the public CurseForge API"]
    fn live_late_pack_install_matches_reference_after_skip() -> Result<()> {
        use crate::curseforge::{CurseForgeClient, download_file};
        let fixture = PathBuf::from(std::env::var_os("PRISM_LATE_PACK_FIXTURE").context("Missing fixture")?);
        let reference = fixture.join("mods");
        let pack = Store::prepare_flame_pack_file(File::open(fixture.join("pack.zip"))?)?;
        let client = CurseForgeClient::from_config()?;
        let refs: Vec<_> = pack.manifest.files.values().cloned().collect();
        let mut files = client.resolve_pack_files(&refs)?;
        let cancelled = AtomicBool::new(false);
        crate::curseforge::resolve_modrinth_fallback(&mut files, true, &cancelled);
        let mut manual = BTreeMap::new();
        let mut skipped = Vec::new();
        for file in &files {
            if file.download_url.is_none() {
                let path = reference.join(valid_file_name(&file.file_name)?);
                if path.is_file() {
                    manual.insert(file.file_id, path);
                } else {
                    skipped.push(file.file_id);
                }
            }
        }
        assert!(!manual.contains_key(&2568579) && !skipped.contains(&2568579));
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let mut fetched = false;
        let instance = store.install_flame_pack(pack, &files, FlameInstallOptions {
            name: None, group: "", icon: "default", managed: None,
            enabled_optional: &[], manual_files: &manual, skipped_blocked: &skipped,
            allow_untrusted: true, cancelled: Some(&cancelled), on_progress: None,
        }, |file| {
            if file.file_id == 2568579 {
                fetched = true;
                return download_file(file, &cancelled, |_, _| {});
            }
            // Use the retained files as a cache. Normal size and hash checks still run.
            Ok(File::open(reference.join(valid_file_name(&file.file_name)?))?)
        })?;
        assert!(fetched);
        let list = |dir: &Path| -> Result<BTreeSet<_>> {
            let mut names = BTreeSet::new();
            for item in fs::read_dir(dir)? {
                let item = item?;
                if item.path().extension().is_some_and(|ext| ext == "jar") {
                    names.insert(item.file_name());
                }
            }
            Ok(names)
        };
        let actual = instance.game_dir().join("mods");
        let expected = list(&reference)?;
        assert_eq!(expected.len(), 265);
        assert_eq!(list(&actual)?, expected);
        for name in expected {
            assert!(fs::read(actual.join(&name))? == fs::read(reference.join(&name))?, "{name:?}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "downloads and updates a public CurseForge modpack in a temporary fixture"]
    fn live_curseforge_installs_and_updates_managed_pack() -> Result<()> {
        use crate::curseforge::{CurseForgeClient, download_file, download_file_for_job};

        let client = CurseForgeClient::from_config()?;
        let cancelled = AtomicBool::new(false);
        let prepare = |version: &FlameResolvedFile| -> Result<_> {
            let archive = download_file(version, &cancelled, |_, _| {})?;
            let pack = Store::prepare_flame_pack_file(archive)?;
            ensure!(
                pack.untrusted_files().is_empty(),
                "Bundle requires approval"
            );
            ensure!(!pack.manifest.files.is_empty(), "Empty pack manifest");
            let references: Vec<_> = pack.manifest.files.values().cloned().collect();
            let files = client.resolve_pack_files(&references)?;
            let blocked: Vec<_> = files
                .iter()
                .filter(|file| file.download_url.is_none())
                .map(|file| file.file_name.as_str())
                .collect();
            ensure!(
                blocked.is_empty(),
                "Public fixture requires manual downloads: {blocked:?}"
            );
            ensure!(
                files
                    .iter()
                    .all(|file| file.sha1.is_some() || file.md5.is_some()),
                "Missing published checksums"
            );
            ensure!(
                files
                    .iter()
                    .all(|file| file.project_class_id != Some(WORLD_CLASS_ID)),
                "Fixture has world archives"
            );
            Ok((pack, files))
        };
        // Extremo ModPack 1.0.3, from the optimized Mac release to the base release.
        let project_id = 1772661;
        let initial = client.pack_archive(project_id, 9364059)?;
        let next = client.pack_archive(project_id, 9364060)?;
        let (initial_pack, initial_files) = prepare(&initial)?;
        let (updated_pack, updated_files) = prepare(&next)?;
        let initial_mc = initial_pack.manifest.minecraft.version.clone();
        let updated_mc = updated_pack.manifest.minecraft.version.clone();
        let verify_installed = |instance: &Instance, files: &[FlameResolvedFile]| -> Result<()> {
            for file in files {
                let filename = valid_file_name(&file.file_name)?;
                let disabled = valid_file_name(&format!("{}.disabled", file.file_name))?;
                let mut candidates = [
                    "mods",
                    "resourcepacks",
                    "texturepacks",
                    "shaderpacks",
                    "datapacks",
                ]
                .into_iter()
                .flat_map(|folder| {
                    let base = instance.game_dir().join(folder);
                    [base.join(&filename), base.join(&disabled)]
                })
                .filter(|path| path.is_file());
                let candidate = candidates
                    .next()
                    .with_context(|| format!("Missing installed {}", file.file_name))?;
                assert!(
                    candidates.next().is_none(),
                    "Duplicate installed {}",
                    file.file_name
                );
                validate_flame_file(file, &candidate, Some(&cancelled))?;
            }
            Ok(())
        };
        let temporary = tempfile::tempdir()?;
        let store = Store::new(temporary.path().join("launcher"))?;
        let manual = BTreeMap::new();
        let progress = TaskProgress::noop();
        let reported = RefCell::new(Vec::new());
        let callback = |done, total| reported.borrow_mut().push((done, total));
        let fetch =
            |file: &FlameResolvedFile, stage: &Path, step: &TaskStepHandle, cancel: &AtomicBool| {
                download_file_for_job(file, stage, cancel, Some(step))
            };
        let installed = store.install_flame_pack_with_progress(
            initial_pack,
            &initial_files,
            FlameInstallOptions {
                name: None,
                group: "",
                icon: "default",
                managed: Some(FlameOrigin {
                    project_id,
                    version_id: initial.file_id,
                }),
                enabled_optional: &[],
                manual_files: &manual,
                skipped_blocked: &[],
                allow_untrusted: false,
                cancelled: Some(&cancelled),
                on_progress: Some(&callback),
            },
            Some(&progress),
            fetch,
        )?;
        let managed = installed
            .managed_pack()?
            .context("Missing managed CurseForge origin")?;
        assert_eq!(managed.project_id, project_id.to_string());
        assert_eq!(managed.version_id, initial.file_id.to_string());
        assert_eq!(installed.version, initial_mc);
        verify_installed(&installed, &initial_files)?;
        assert_eq!(
            *reported.borrow(),
            (0..=initial_files.len())
                .map(|done| (done, initial_files.len()))
                .collect::<Vec<_>>()
        );

        let game = installed.game_dir();
        let save = game.join("saves/parity-fixture");
        fs::create_dir_all(&save)?;
        fs::write(save.join("level.dat"), b"preserved test world")?;
        let extra = game.join("config/parity-extra.txt");
        fs::create_dir_all(extra.parent().unwrap())?;
        fs::write(&extra, b"preserved user configuration")?;
        reported.borrow_mut().clear();
        let updated = store.update_flame_pack_with_progress(
            &installed,
            updated_pack,
            &updated_files,
            FlameUpdateOptions {
                managed: Some(FlameOrigin {
                    project_id,
                    version_id: next.file_id,
                }),
                enabled_optional: &[],
                manual_files: &manual,
                skipped_blocked: &[],
                allow_untrusted: false,
                keep_saves: true,
                cancelled: Some(&cancelled),
                on_progress: Some(&callback),
            },
            Some(&TaskProgress::noop()),
            fetch,
        )?;
        assert_eq!(updated.id, installed.id);
        assert_eq!(updated.version, updated_mc);
        let managed = updated
            .managed_pack()?
            .context("Missing updated CurseForge origin")?;
        assert_eq!(managed.project_id, project_id.to_string());
        assert_eq!(managed.version_id, next.file_id.to_string());
        assert_eq!(fs::read(save.join("level.dat"))?, b"preserved test world");
        assert_eq!(fs::read(extra)?, b"preserved user configuration");
        verify_installed(&updated, &updated_files)?;
        assert_eq!(
            *reported.borrow(),
            (0..=updated_files.len())
                .map(|done| (done, updated_files.len()))
                .collect::<Vec<_>>()
        );
        println!(
            "Verified {} ({}) -> {} ({}), {} -> {} public file checksums",
            initial.file_name,
            initial.file_id,
            next.file_name,
            next.file_id,
            initial_files.len(),
            updated_files.len()
        );
        Ok(())
    }

    #[test]
    fn preserves_file_ids_defaults_and_original_manifest_in_staging() -> Result<()> {
        let manifest = json!({
            "manifestVersion": 1,
            "manifestType": "minecraftModpack",
            "minecraft": {
                "version": "1.20.1..",
                "libraries": "legacy",
                "recommendedRam": 4096,
                "modLoaders": [
                    {"id": "forge-47.1.0", "primary": true},
                    {"id": "neoforge-1.20.1-47.1.2"},
                    {"id": "unrecognized-version"},
                ],
            },
            "files": [
                {"fileID": 12, "projectID": 51},
                {"fileID": 44, "projectID": 72},
                {"fileID": 44, "projectID": 73, "required": false},
            ],
            "overrides": ".\\contents\\custom/",
            "unknown": {"preserved": true},
        });
        let mut pack = PreparedFlamePack::open(pack_archive(
            &manifest,
            &[
                ("contents/custom/options.txt", "options"),
                ("contents/custom/config/setting.cfg", "settings"),
                ("contents/not-an-override.txt", "ignored"),
            ],
        )?)?;
        assert_eq!(pack.manifest.name, "Unnamed");
        assert_eq!(pack.manifest.version, "");
        assert_eq!(pack.manifest.minecraft.version, "1.20.1");
        assert_eq!(pack.manifest.minecraft.recommended_ram, 4096);
        assert_eq!(
            pack.manifest.minecraft.loader(),
            Some(("net.neoforged", "47.1.2"))
        );
        assert_eq!(
            pack.manifest.overrides.as_deref(),
            Some(Path::new("contents/custom"))
        );
        assert_eq!(pack.missing_overrides(), None);
        assert_eq!(pack.manifest.files.len(), 2);
        assert!(pack.manifest.files[&12].required);
        assert!(!pack.manifest.files[&44].required);
        assert_eq!(pack.manifest.files[&44].project_id, 73);

        let stage = tempfile::tempdir()?;
        pack.stage_overrides(&stage, None)?;
        let staged = stage.path();
        let raw = fs::read(staged.join("flame/manifest.json"))?;
        let stored: Value = serde_json::from_slice(&raw)?;
        assert_eq!(stored, manifest);
        assert_eq!(FlamePackManifest::parse(&raw)?.files[&44].project_id, 73);
        assert_eq!(
            fs::read_to_string(staged.join("flame/overrides.txt"))?,
            "config/setting.cfg\noptions.txt\n"
        );
        assert_eq!(
            fs::read_to_string(staged.join("minecraft/config/setting.cfg"))?,
            "settings"
        );
        assert_eq!(
            fs::read_to_string(staged.join("minecraft/options.txt"))?,
            "options"
        );
        assert!(!staged.join("minecraft/not-an-override.txt").exists());
        Ok(())
    }

    #[test]
    fn rejects_wrong_manifest_markers_and_unsafe_override_paths() -> Result<()> {
        let manifest = json!({
            "manifestVersion": 1,
            "manifestType": "minecraftModpack",
            "minecraft": {"version": "1.21.1"},
        });
        let mut invalid = manifest.clone();
        invalid["manifestType"] = json!("minecraftResourcePack");
        assert!(PreparedFlamePack::open(pack_archive(&invalid, &[])?).is_err());
        invalid = manifest.clone();
        invalid["manifestVersion"] = json!(2);
        assert!(PreparedFlamePack::open(pack_archive(&invalid, &[])?).is_err());
        for path in ["../outside", "/outside", "C:\\outside", "."] {
            invalid = manifest.clone();
            invalid["overrides"] = json!(path);
            assert!(PreparedFlamePack::open(pack_archive(&invalid, &[])?).is_err());
        }
        assert!(
            PreparedFlamePack::open(pack_archive(
                &manifest,
                &[("overrides/../../escaped.txt", "bad")]
            )?)
            .is_err()
        );
        assert!(
            PreparedFlamePack::open(pack_archive(
                &manifest,
                &[
                    ("overrides/config", "file"),
                    ("overrides/config/settings", "file")
                ]
            )?)
            .is_err()
        );
        let pack = PreparedFlamePack::open(pack_archive(&manifest, &[])?)?;
        assert_eq!(pack.missing_overrides(), Some(Path::new("overrides")));
        let mut no_overrides = manifest;
        no_overrides["overrides"] = json!("");
        let pack = PreparedFlamePack::open(pack_archive(&no_overrides, &[])?)?;
        assert_eq!(pack.missing_overrides(), None);
        Ok(())
    }

    #[test]
    fn installs_only_resolved_files_with_optional_choices_and_verified_manual_copy() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let manifest = json!({
            "manifestVersion": 1,
            "manifestType": "minecraftModpack",
            "minecraft": {"version": "1.20.1", "modLoaders": [{"id": "fabric-0.16.14"}], "recommendedRam": 3072},
            "name": "Direwolf20 Fixture",
            "version": "Release 3",
            "files": [
                {"projectID": 10, "fileID": 1},
                {"projectID": 10, "fileID": 2, "required": false},
                {"projectID": 10, "fileID": 3, "required": false},
                {"projectID": 10, "fileID": 4},
            ],
        });
        let prepare = || {
            Store::prepare_flame_pack_file(pack_archive(
                &manifest,
                &[("overrides/mods/bundled.jar", "fixture")],
            )?)
        };
        let bytes = b"verified fixture";
        let resolved = [
            resolved_file(1, "!mixinbooter-10.6.jar", Some("https://fixture.example/r"), bytes),
            resolved_file(2, "optional.jar", Some("https://fixture.example/o"), bytes),
            resolved_file(3, "manual.jar", None, bytes),
            resolved_file(4, "blocked.jar", None, bytes),
        ];
        let candidate = root.path().join("renamed.jar");
        fs::write(&candidate, bytes)?;
        validate_flame_file(&resolved[2], &candidate, None)?;
        let manual_files = BTreeMap::from([(3, candidate.clone())]);
        let progress = RefCell::new(Vec::new());
        let report = |done, total| progress.borrow_mut().push((done, total));
        let options = || FlameInstallOptions {
            name: Some("Custom name"),
            group: "Imports",
            icon: "default",
            managed: Some(FlameOrigin {
                project_id: 123,
                version_id: 456,
            }),
            enabled_optional: &[3],
            manual_files: &manual_files,
            skipped_blocked: &[4],
            allow_untrusted: true,
            cancelled: None,
            on_progress: Some(&report),
        };
        let initial = prepare()?;
        assert_eq!(initial.untrusted_files(), ["mods/bundled.jar"]);
        let unexpected = |_: &FlameResolvedFile| -> Result<File> {
            panic!("files must be planned before downloading")
        };
        assert!(
            store
                .install_flame_pack(
                    initial,
                    &resolved,
                    FlameInstallOptions {
                        allow_untrusted: false,
                        ..options()
                    },
                    unexpected
                )
                .is_err()
        );
        assert!(
            store
                .install_flame_pack(
                    prepare()?,
                    &resolved,
                    FlameInstallOptions {
                        skipped_blocked: &[],
                        ..options()
                    },
                    unexpected
                )
                .is_err()
        );

        let mut mismatched = resolved.clone();
        mismatched[0].project_id = 11;
        assert!(
            store
                .install_flame_pack(prepare()?, &mismatched, options(), unexpected)
                .is_err()
        );
        let mut colliding = resolved.clone();
        colliding[0].file_name = "!optional.jar.disabled".into();
        colliding[1].file_name = "-optional.jar".into();
        assert!(
            store
                .install_flame_pack(prepare()?, &colliding, options(), unexpected)
                .is_err()
        );
        assert_eq!(fs::read_dir(store.instances_dir())?.count(), 0);

        let mut transfers = Vec::new();
        let installed = store.install_flame_pack(prepare()?, &resolved, options(), |file| {
            transfers.push(file.file_id);
            file_with(bytes)
        })?;
        assert_eq!(transfers, [1, 2]);
        assert_eq!(progress.into_inner(), [(0, 3), (1, 3), (2, 3), (3, 3)]);
        assert_eq!(installed.name, "Custom name");
        assert_eq!(installed.group, "Imports");
        assert_eq!(installed.icon, "steve");
        let game = installed.game_dir();
        assert_eq!(fs::read(game.join("mods/-mixinbooter-10.6.jar"))?, bytes);
        assert!(!game.join("mods/!mixinbooter-10.6.jar").exists());
        assert_eq!(fs::read(game.join("mods/optional.jar.disabled"))?, bytes);
        assert_eq!(fs::read(game.join("mods/manual.jar"))?, bytes);
        assert_eq!(fs::read(game.join("mods/bundled.jar"))?, b"fixture");
        assert!(!game.join("mods/blocked.jar").exists());
        assert_eq!(fs::read(candidate)?, bytes);
        assert_eq!(installed.launch_overrides()?.max_mb, Some(3072));
        let config = read_config(&installed.path)?;
        assert!(config.enabled("ManagedPack"));
        for (key, value) in [
            ("ManagedPackType", "flame"),
            ("ManagedPackID", "123"),
            ("ManagedPackName", "Direwolf20 Fixture"),
            ("ManagedPackVersionID", "456"),
            ("ManagedPackVersionName", "Release 3"),
        ] {
            assert_eq!(config.get(key).as_deref(), Some(value));
        }
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(
                installed.path.join("flame/manifest.json")
            )?)?,
            manifest
        );
        let profile: Value =
            serde_json::from_slice(&fs::read(installed.path.join(super::super::PACK))?)?;
        assert_eq!(
            profile["components"][1],
            json!({"uid": "net.fabricmc.fabric-loader", "version": "0.16.14"})
        );
        let reloaded = Store::new(store.root)?.list()?;
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].id, installed.id);
        assert_eq!(reloaded[0].group, installed.group);
        Ok(())
    }

    #[test]
    fn places_verified_pack_archives_in_their_resource_folders() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let pack_meta = r#"{"pack":{"pack_format":15}}"#;
        let version_range = r#"{"pack":{"min_format":[83,0],"max_format":83}}"#;
        let inputs: &[_] = &[
            (
                "resource.zip",
                12,
                &[("pack.mcmeta", pack_meta), ("shaders/base.glsl", "")][..],
            ),
            ("textures.zip", 12, &[("pack.txt", "Texture pack")][..]),
            (
                "shader.zip",
                6552,
                &[("repo-main/shaders/base.glsl", "")][..],
            ),
            (
                "data.zip",
                DATAPACK_CLASS_ID,
                &[("pack.mcmeta", version_range), ("data/example/test", "")][..],
            ),
            (
                "mixed.zip",
                DATAPACK_CLASS_ID,
                &[("pack.mcmeta", pack_meta), ("assets/example/test", "")][..],
            ),
            ("mod.zip", MOD_CLASS_ID, &[("pack.mcmeta", pack_meta)][..]),
            (
                "mislabelled.zip",
                12,
                &[
                    ("fabric.mod.json", r#"{"id":"example"}"#),
                    ("pack.mcmeta", pack_meta),
                ][..],
            ),
            ("unknown.zip", 12, &[("pack.mcmeta", "invalid")][..]),
            (
                "world.zip",
                17,
                &[("World/level.dat", ""), ("shaders/base.glsl", "")][..],
            ),
        ];
        let mut files = Vec::new();
        let mut bytes_by_id = BTreeMap::new();
        let mut manifest_files = Vec::new();
        for (index, &(name, class, entries)) in inputs.iter().enumerate() {
            let id = index as u32 + 1;
            let mut writer = ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for (entry, content) in entries {
                writer.start_file(*entry, SimpleFileOptions::default())?;
                writer.write_all(content.as_bytes())?;
            }
            let bytes = writer.finish()?.into_inner();
            let mut metadata = resolved_file(
                id,
                name,
                (id != 3).then_some("https://fixture.example"),
                &bytes,
            );
            metadata.project_class_id = Some(class);
            if class == 17 {
                metadata.target_folder = "saves".into();
            }
            files.push(metadata);
            bytes_by_id.insert(id, bytes);
            manifest_files.push(json!({"projectID":10,"fileID":id,"required": id != 3}));
        }
        let manifest = json!({
            "manifestVersion": 1,
            "manifestType": "minecraftModpack",
            "minecraft": {"version": "1.20.1"},
            "files": manifest_files,
        });
        let prepare = || Store::prepare_flame_pack_file(pack_archive(&manifest, &[])?);
        let manual = root.path().join("shader.zip");
        fs::write(&manual, &bytes_by_id[&3])?;
        let manual_files = BTreeMap::from([(3, manual)]);
        let options = || FlameInstallOptions {
            name: Some("Resources"),
            group: "",
            icon: "default",
            managed: None,
            enabled_optional: &[],
            manual_files: &manual_files,
            skipped_blocked: &[],
            allow_untrusted: false,
            cancelled: None,
            on_progress: None,
        };
        let fetch = |file: &FlameResolvedFile| file_with(&bytes_by_id[&file.file_id]);
        let mut colliding = files.clone();
        colliding[4].target_folder = "saves".into();
        colliding[4].file_name = "resource.zip".into();
        let error = store
            .install_flame_pack(prepare()?, &colliding, options(), fetch)
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Duplicate CurseForge resource destination")
        );
        assert!(store.list()?.is_empty());

        let installed = store.install_flame_pack(prepare()?, &files, options(), fetch)?;
        for (index, path) in [
            "resourcepacks/resource.zip",
            "texturepacks/textures.zip",
            "shaderpacks/shader.zip.disabled",
            "datapacks/data.zip",
            "resourcepacks/mixed.zip",
            "mods/mod.zip",
            "mods/mislabelled.zip",
            "mods/unknown.zip",
            "saves/world.zip",
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                fs::read(installed.game_dir().join(path))?,
                bytes_by_id[&(index as u32 + 1)]
            );
        }
        assert!(!installed.game_dir().join("mods/resource.zip").exists());
        assert!(installed.game_dir().join("saves/World/level.dat").is_file());
        Ok(())
    }

    #[test]
    fn installs_only_the_verified_world_tree_and_rejects_unsafe_members() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let manifest = json!({
            "manifestVersion": 1,
            "manifestType": "minecraftModpack",
            "minecraft": {"version": "1.20.1"},
            "files": [{"projectID": 10, "fileID": 1}],
        });
        let mut level = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        level.write_all(
            b"\x0a\x00\x00\x0a\x00\x04Data\x08\x00\x09LevelName\x00\x07Fixture\x00\x00",
        )?;
        let level = level.finish()?;
        let install = |extra: Option<&str>| -> Result<Instance> {
            let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for (path, bytes) in [
                ("saves/World/level.dat", level.as_slice()),
                ("saves/World/region/r.0.0.mca", b"region"),
                ("README.md", b"outside the selected world"),
            ] {
                zip.start_file(path, SimpleFileOptions::default())?;
                zip.write_all(bytes)?;
            }
            if let Some(path) = extra {
                zip.start_file(path, SimpleFileOptions::default())?;
                zip.write_all(b"unexpected")?;
            }
            let archive = zip.finish()?.into_inner();
            let mut file = resolved_file(1, "world.zip", Some("https://fixture.example"), &archive);
            file.project_class_id = Some(WORLD_CLASS_ID);
            file.target_folder = "saves".into();
            store.install_flame_pack(
                Store::prepare_flame_pack_file(pack_archive(
                    &manifest,
                    &[("overrides/saves/World/existing", "original")],
                )?)?,
                &[file],
                FlameInstallOptions {
                    name: Some("World archive"),
                    group: "",
                    icon: "default",
                    managed: None,
                    enabled_optional: &[],
                    manual_files: &BTreeMap::new(),
                    skipped_blocked: &[],
                    allow_untrusted: false,
                    cancelled: None,
                    on_progress: None,
                },
                |_| file_with(&archive),
            )
        };
        for path in [
            "../outside.txt",
            "saves/World/NUL.txt",
            "saves/World/region/R.0.0.mca",
            "saves/Other/level.dat",
        ] {
            assert!(install(Some(path)).is_err(), "world ZIP accepted {path}");
            assert!(store.list()?.is_empty());
        }
        let game = install(None)?.game_dir();
        assert!(game.join("saves/world.zip").is_file());
        assert_eq!(fs::read(game.join("saves/World/existing"))?, b"original");
        let saves = game.join("saves/World(1)");
        assert_eq!(crate::worlds::parse_world(&saves)?.level_name, "Fixture");
        assert_eq!(fs::read(saves.join("region/r.0.0.mca"))?, b"region");
        assert!(!saves.join("README.md").exists());
        Ok(())
    }

    #[test]
    fn bad_manual_file_and_cancellation_leave_no_staged_or_published_instance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let manifest = json!({
            "manifestVersion": 1,
            "manifestType": "minecraftModpack",
            "minecraft": {"version": "1.20.1"},
            "files": [{"projectID": 10, "fileID": 1}],
        });
        let prepare = || Store::prepare_flame_pack_file(pack_archive(&manifest, &[])?);
        let bytes = b"expected";
        let blocked = resolved_file(1, "manual.jar", None, bytes);
        let candidate = root.path().join("manual.jar");
        fs::write(&candidate, b"mismatch")?;
        assert!(validate_flame_file(&blocked, &candidate, None).is_err());
        let manual_files = BTreeMap::from([(1, candidate)]);
        let options = || FlameInstallOptions {
            name: Some("Fixture"),
            group: "",
            icon: "default",
            managed: None,
            enabled_optional: &[],
            manual_files: &manual_files,
            skipped_blocked: &[],
            allow_untrusted: false,
            cancelled: None,
            on_progress: None,
        };
        assert!(
            store
                .install_flame_pack(
                    prepare()?,
                    std::slice::from_ref(&blocked),
                    options(),
                    |_| panic!("blocked file must never download")
                )
                .is_err()
        );
        assert_eq!(fs::read_dir(store.instances_dir())?.count(), 0);

        let cancellation = AtomicBool::new(false);
        let cancel_after_copy = |done, _| {
            if done == 1 {
                cancellation.store(true, Ordering::Relaxed);
            }
        };
        let downloadable = resolved_file(1, "manual.jar", Some("https://fixture.example/r"), bytes);
        assert!(
            store
                .install_flame_pack(
                    prepare()?,
                    std::slice::from_ref(&downloadable),
                    FlameInstallOptions {
                        cancelled: Some(&cancellation),
                        on_progress: Some(&cancel_after_copy),
                        ..options()
                    },
                    |_| file_with(bytes)
                )
                .is_err()
        );
        assert_eq!(fs::read_dir(store.instances_dir())?.count(), 0);
        let local = store
            .install_flame_pack(prepare()?, &[downloadable], options(), |_| file_with(bytes))?;
        let config = read_config(&local.path)?;
        assert!(config.enabled("ManagedPack"));
        assert_eq!(config.get("ManagedPackID").as_deref(), Some(""));
        assert_eq!(config.get("ManagedPackName").as_deref(), Some("Fixture"));
        assert_eq!(config.get("ManagedPackVersionID").as_deref(), Some(""));
        Ok(())
    }

    #[test]
    fn updates_flame_pack_in_place_and_preserves_saves() -> Result<()> {
        let root = tempfile::tempdir()?;
        let extra = root.path().join("Extra");
        fs::create_dir(&extra)?;
        let data = root.path().join("Launcher");
        let store = Store::with_instance_dirs(data.clone(), data.join("instances"), &[extra.to_string_lossy().into_owned()])?;
        let v1_bytes = b"mod-v1";
        let v2_bytes = b"mod-v2";
        let f1 = resolved_file(101, "alpha-1.0.jar", Some("https://cdn.example/a1"), v1_bytes);
        let f2 = resolved_file(102, "beta-2.0.jar", Some("https://cdn.example/b2"), v2_bytes);

        let m1 = json!({
            "manifestVersion": 1,
            "manifestType": "minecraftModpack",
            "minecraft": {"version": "1.20.1", "modLoaders": [{"id": "fabric-0.16.9", "primary": true}]},
            "name": "FlamePack",
            "version": "1.0.0",
            "overrides": "overrides",
            "files": [{"projectID": 10, "fileID": 101, "required": true}],
        });
        let m2 = json!({
            "manifestVersion": 1,
            "manifestType": "minecraftModpack",
            "minecraft": {"version": "1.20.4", "modLoaders": [{"id": "fabric-0.16.14", "primary": true}]},
            "name": "FlamePack",
            "version": "2.0.0",
            "overrides": "overrides",
            "files": [{"projectID": 10, "fileID": 102, "required": true}],
        });

        let p1 = PreparedFlamePack::open(pack_archive(
            &m1,
            &[
                ("overrides/config/old.cfg", "old"),
                ("overrides/saves/MyWorld/level.dat", "keep-me"),
            ],
        )?)?;
        let original = store.for_location(&extra)?.install_flame_pack(
            p1,
            &[f1],
            FlameInstallOptions {
                name: Some("FlamePack"),
                group: "Curse",
                icon: "flame",
                managed: Some(FlameOrigin {
                    project_id: 99,
                    version_id: 1001,
                }),
                enabled_optional: &[],
                manual_files: &BTreeMap::new(),
                skipped_blocked: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
            |_| file_with(v1_bytes),
        )?;
        let game = original.game_dir();
        assert!(game.join("mods/alpha-1.0.jar").is_file());
        fs::write(game.join("mods/user-extra.jar"), b"user")?;

        let p2 = PreparedFlamePack::open(pack_archive(
            &m2,
            &[
                ("overrides/config/new.cfg", "new"),
                ("overrides/saves/MyWorld/level.dat", "overwrite-attempt"),
            ],
        )?)?;
        let updated = store.update_flame_pack(
            &original,
            p2,
            &[f2],
            FlameUpdateOptions {
                managed: Some(FlameOrigin {
                    project_id: 99,
                    version_id: 2002,
                }),
                enabled_optional: &[],
                manual_files: &BTreeMap::new(),
                skipped_blocked: &[],
                allow_untrusted: false,
                keep_saves: true,
                cancelled: None,
                on_progress: None,
            },
            |_| file_with(v2_bytes),
        )?;

        assert_eq!(updated.id, original.id);
        assert_eq!(updated.path, original.path);
        assert_eq!(updated.path.parent(), Some(extra.canonicalize()?.as_path()));
        assert_eq!(updated.version, "1.20.4");
        assert!(!game.join("mods/alpha-1.0.jar").exists());
        assert!(game.join("mods/beta-2.0.jar").is_file());
        assert_eq!(fs::read(game.join("mods/user-extra.jar"))?, b"user");
        assert_eq!(fs::read_to_string(game.join("saves/MyWorld/level.dat"))?, "keep-me");
        assert!(!game.join("config/old.cfg").exists());
        assert_eq!(fs::read_to_string(game.join("config/new.cfg"))?, "new");
        let managed = updated.managed_pack()?.unwrap();
        assert_eq!(managed.version_id, "2002");
        assert_eq!(managed.version_name, "2.0.0");
        Ok(())
    }

    fn resolved_file(id: u32, name: &str, url: Option<&str>, bytes: &[u8]) -> FlameResolvedFile {
        FlameResolvedFile {
            project_id: 10,
            project_class_id: None,
            file_id: id,
            file_name: name.into(),
            target_folder: "mods".into(),
            size: bytes.len() as u64,
            sha1: Some(format!("{:x}", Sha1::digest(bytes))),
            md5: None,
            download_url: url.map(str::to_owned),
            browser_download_url: None,
        }
    }

    fn file_with(bytes: &[u8]) -> Result<File> {
        let mut file = tempfile::tempfile()?;
        file.write_all(bytes)?;
        file.rewind()?;
        Ok(file)
    }

    fn pack_archive(manifest: &Value, entries: &[(&str, &str)]) -> Result<File> {
        let mut writer = ZipWriter::new(tempfile::tempfile()?);
        let options = SimpleFileOptions::default();
        writer.start_file(MANIFEST_NAME, options)?;
        writer.write_all(&serde_json::to_vec(manifest)?)?;
        for (name, content) in entries {
            writer.start_file(*name, options)?;
            writer.write_all(content.as_bytes())?;
        }
        let mut file = writer.finish()?;
        file.rewind()?;
        Ok(file)
    }

    #[test]
    fn flame_import_installs_bundled_icon_unless_custom_icon_supplied() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let icons_dir = temp.path().join("icons");
        let store = Store::new(temp.path().join("data"))?.with_icons_dir(icons_dir.clone());
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            16,
            16,
            image::Rgba([255, 140, 30, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;

        let manifest = json!({
            "manifestType": "minecraftModpack",
            "manifestVersion": 1,
            "name": "Flame Icon Pack",
            "version": "1.0",
            "minecraft": { "version": "1.20.1", "modLoaders": [] },
            "overrides": "overrides",
            "files": []
        });
        let write_pack = || -> Result<File> {
            let mut writer = zip::ZipWriter::new(tempfile::tempfile()?);
            let opts = zip::write::SimpleFileOptions::default();
            writer.start_file(MANIFEST_NAME, opts)?;
            writer.write_all(&serde_json::to_vec(&manifest)?)?;
            writer.start_file("overrides/icon.png", opts)?;
            writer.write_all(&png)?;
            let mut file = writer.finish()?;
            file.rewind()?;
            Ok(file)
        };

        let installed = store.install_flame_pack(
            PreparedFlamePack::open(write_pack()?)?,
            &[],
            FlameInstallOptions {
                name: Some("Flame Icon Pack"),
                group: "",
                icon: "",
                managed: None,
                enabled_optional: &[],
                manual_files: &BTreeMap::new(),
                skipped_blocked: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
            |_| unreachable!(),
        )?;
        assert_eq!(installed.icon, "Flame_Flame Icon Pack_Icon");
        assert_eq!(
            fs::read(icons_dir.join("Flame_Flame Icon Pack_Icon.png"))?,
            png
        );

        let browser_supplied = store.install_flame_pack(
            PreparedFlamePack::open(write_pack()?)?,
            &[],
            FlameInstallOptions {
                name: Some("Flame Browser Icon"),
                group: "",
                icon: "curseforge_my-pack",
                managed: None,
                enabled_optional: &[],
                manual_files: &BTreeMap::new(),
                skipped_blocked: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
            |_| unreachable!(),
        )?;
        assert_eq!(browser_supplied.icon, "curseforge_my-pack");
        Ok(())
    }

    #[test]
    fn flame_import_handles_oversized_and_dot_minecraft_icons() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let icons_dir = temp.path().join("icons");
        let store = Store::new(temp.path().join("data"))?.with_icons_dir(icons_dir.clone());

        let mut large_png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1200,
            1200,
            image::Rgba([220, 80, 40, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut large_png), image::ImageFormat::Png)?;

        let mut dot_mc_png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            24,
            24,
            image::Rgba([40, 120, 240, 255]),
        ))
        .write_to(
            &mut std::io::Cursor::new(&mut dot_mc_png),
            image::ImageFormat::Png,
        )?;

        let manifest = json!({
            "manifestType": "minecraftModpack",
            "manifestVersion": 1,
            "name": "Flame Big Icon",
            "version": "1.0",
            "minecraft": { "version": "1.20.1", "modLoaders": [] },
            "overrides": "overrides",
            "files": []
        });

        let write_pack = |entry: &str, bytes: &[u8]| -> Result<File> {
            let mut writer = zip::ZipWriter::new(tempfile::tempfile()?);
            let opts = zip::write::SimpleFileOptions::default();
            writer.start_file(MANIFEST_NAME, opts)?;
            writer.write_all(&serde_json::to_vec(&manifest)?)?;
            writer.start_file(entry, opts)?;
            writer.write_all(bytes)?;
            let mut file = writer.finish()?;
            file.rewind()?;
            Ok(file)
        };

        let installed = store.install_flame_pack(
            PreparedFlamePack::open(write_pack("overrides/icon.png", &large_png)?)?,
            &[],
            FlameInstallOptions {
                name: Some("Flame Big Icon"),
                group: "",
                icon: "",
                managed: None,
                enabled_optional: &[],
                manual_files: &BTreeMap::new(),
                skipped_blocked: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
            |_| unreachable!(),
        )?;
        assert_eq!(installed.icon, "Flame_Flame Big Icon_Icon");
        assert_eq!(
            fs::read(icons_dir.join("Flame_Flame Big Icon_Icon.png"))?,
            large_png
        );

        let dot_mc = store.install_flame_pack(
            PreparedFlamePack::open(write_pack(".minecraft/icon.png", &dot_mc_png)?)?,
            &[],
            FlameInstallOptions {
                name: Some("Flame Dot Minecraft"),
                group: "",
                icon: "",
                managed: None,
                enabled_optional: &[],
                manual_files: &BTreeMap::new(),
                skipped_blocked: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
            |_| unreachable!(),
        )?;
        assert_eq!(dot_mc.icon, "Flame_Flame Dot Minecraft_Icon");
        assert_eq!(
            fs::read(icons_dir.join("Flame_Flame Dot Minecraft_Icon.png"))?,
            dot_mc_png
        );
        Ok(())
    }

    #[test]
    fn install_flame_pack_with_progress_downloads_concurrently_and_handles_retry_and_abort()
    -> Result<()> {
        use crate::system::http::{self, DigestKind, ExpectedHash, TransferError};
        use crate::system::progress::{RetryDecision, TaskProgress, TaskStepState};
        use reqwest::Url;
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::sync::{Arc, Condvar, Mutex};
        use std::thread;
        use std::time::{Duration, Instant};

        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;

        let bytes_1 = b"flame-mod-1";
        let bytes_2 = b"flame-mod-2";

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let arrivals = Arc::new((Mutex::new(0usize), Condvar::new()));
        let arrivals_srv = Arc::clone(&arrivals);
        let retry_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let retry_hits_srv = Arc::clone(&retry_hits);

        let server = thread::spawn(move || -> Result<()> {
            // 2 concurrent hits for mod 1 & mod 2, plus 4 hits for transient 500 -> 200 retry test.
            let mut handlers = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept()?;
                let arr = Arc::clone(&arrivals_srv);
                handlers.push(thread::spawn(move || -> Result<()> {
                    let mut reader = BufReader::new(&mut stream);
                    let mut req = String::new();
                    reader.read_line(&mut req)?;
                    let mut line = String::new();
                    while reader.read_line(&mut line)? > 0 {
                        if line == "\r\n" {
                            break;
                        }
                        line.clear();
                    }
                    let (lock, cv) = &*arr;
                    let mut count = lock.lock().unwrap();
                    *count += 1;
                    cv.notify_all();
                    let (guard, _) = cv
                        .wait_timeout_while(count, Duration::from_secs(3), |c| *c < 2)
                        .unwrap();
                    ensure!(*guard >= 2, "Expected 2 concurrent Flame download workers");
                    drop(guard);

                    let body = if req.contains("/1.jar") {
                        bytes_1.as_slice()
                    } else {
                        bytes_2.as_slice()
                    };
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )?;
                    stream.write_all(body)?;
                    Ok(())
                }));
            }
            for h in handlers {
                h.join().unwrap()?;
            }
            for _ in 0..4 {
                let (mut stream, _) = listener.accept()?;
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                while reader.read_line(&mut line)? > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                let hit = retry_hits_srv.fetch_add(1, Ordering::Relaxed);
                if hit < 3 {
                    stream.write_all(
                        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )?;
                } else {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        bytes_1.len()
                    )?;
                    stream.write_all(bytes_1)?;
                }
            }
            Ok(())
        });

        let client = http::direct_test_client(Duration::from_secs(5));
        let fetch_http = |file: &FlameResolvedFile,
                          stage_dir: &Path,
                          step: &crate::system::progress::TaskStepHandle,
                          cancel: &AtomicBool|
         -> std::result::Result<TempPath, TransferError> {
            let url_str = file
                .download_url
                .as_deref()
                .ok_or_else(|| TransferError::new(None, "Missing URL"))?;
            let url = Url::parse(url_str).map_err(|e| TransferError::new(None, e.to_string()))?;
            let resp = client
                .get(url.clone())
                .send()
                .map_err(|e| TransferError::from_reqwest(Some(&url), e))?;
            if !resp.status().is_success() {
                return Err(TransferError::from_http_status(
                    Some(&url),
                    resp.status(),
                    None,
                ));
            }
            let mut tmp = NamedTempFile::new_in(stage_dir)
                .map_err(|e| TransferError::from_anyhow(Some(&url), e.into()))?;
            http::stream_to_file(
                resp,
                &mut tmp,
                file.size,
                Some(file.size),
                file.sha1.as_deref().map(|hex| ExpectedHash {
                    kind: DigestKind::Sha1,
                    hex,
                }),
                Some(cancel),
                Some(step),
            )
            .map_err(|e| TransferError::from_anyhow(Some(&url), e))?;
            tmp.flush()
                .map_err(|e| TransferError::from_anyhow(Some(&url), e.into()))?;
            Ok(tmp.into_temp_path())
        };

        let m1 = json!({
            "manifestVersion": 1,
            "manifestType": "minecraftModpack",
            "minecraft": {"version": "1.20.1"},
            "name": "FlameConcurrent",
            "version": "1.0",
            "files": [
                {"projectID": 10, "fileID": 1, "required": true},
                {"projectID": 10, "fileID": 2, "required": true},
            ]
        });
        let f1 = resolved_file(1, "1.jar", Some(&format!("http://{addr}/1.jar")), bytes_1);
        let f2 = resolved_file(2, "2.jar", Some(&format!("http://{addr}/2.jar")), bytes_2);
        let prog_a = TaskProgress::noop();
        let reported = std::cell::RefCell::new(Vec::new());
        let report = |done, total| reported.borrow_mut().push((done, total));
        let installed = store.install_flame_pack_with_progress(
            PreparedFlamePack::open(pack_archive(&m1, &[])?)?,
            &[f1, f2],
            FlameInstallOptions {
                name: Some("FlameConcurrent"),
                group: "",
                icon: "flame",
                managed: None,
                enabled_optional: &[],
                manual_files: &BTreeMap::new(),
                skipped_blocked: &[],
                allow_untrusted: false,
                cancelled: Some(prog_a.cancelled_flag()),
                on_progress: Some(&report),
            },
            Some(&prog_a),
            fetch_http,
        )?;
        assert_eq!(reported.into_inner(), [(0, 2), (1, 2), (2, 2)]);
        let snap_a = prog_a.snapshot();
        assert!(snap_a.is_multi_step);
        assert_eq!(snap_a.details, "2 out of 2 complete");
        assert!(
            snap_a
                .steps
                .iter()
                .all(|s| s.state == TaskStepState::Succeeded)
        );
        assert_eq!(fs::read(installed.game_dir().join("mods/1.jar"))?, bytes_1);
        assert_eq!(fs::read(installed.game_dir().join("mods/2.jar"))?, bytes_2);

        let m2 = json!({
            "manifestVersion": 1,
            "manifestType": "minecraftModpack",
            "minecraft": {"version": "1.20.1"},
            "name": "FlameRetry",
            "version": "1.0",
            "files": [{"projectID": 10, "fileID": 1, "required": true}]
        });
        let f_retry = resolved_file(1, "1.jar", Some(&format!("http://{addr}/retry.jar")), bytes_1);
        let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
        let prog_b = TaskProgress::with_wake(Arc::new(move || {
            let _ = wake_tx.send(());
        }));
        let prog_b_ui = Arc::clone(&prog_b);
        let ui = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if prog_b_ui.snapshot().retry_prompt.is_some() {
                    prog_b_ui.resolve_retry(RetryDecision::Retry);
                    return true;
                }
                let _ = wake_rx.recv_timeout(Duration::from_millis(50));
            }
            false
        });
        let retried = store.install_flame_pack_with_progress(
            PreparedFlamePack::open(pack_archive(&m2, &[])?)?,
            &[f_retry],
            FlameInstallOptions {
                name: Some("FlameRetry"),
                group: "",
                icon: "flame",
                managed: None,
                enabled_optional: &[],
                manual_files: &BTreeMap::new(),
                skipped_blocked: &[],
                allow_untrusted: false,
                cancelled: Some(prog_b.cancelled_flag()),
                on_progress: None,
            },
            Some(&prog_b),
            fetch_http,
        )?;
        assert!(ui.join().unwrap());
        server.join().unwrap()?;
        assert_eq!(fs::read(retried.game_dir().join("mods/1.jar"))?, bytes_1);
        Ok(())
    }
}
