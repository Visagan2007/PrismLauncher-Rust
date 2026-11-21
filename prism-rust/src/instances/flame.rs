use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::{NamedTempFile, TempDir};
use zip::ZipArchive;

use crate::curseforge::{FlameFileRef, FlameModLoader, FlameResolvedFile, verify_file};
use crate::meta::MetaClient;

use super::{
    CONFIG, Instance, Store, initialize_instance, read_config, safe_zip_path, validate_label,
};

const MANIFEST_NAME: &str = "manifest.json";
const MANIFEST_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestFields {
    manifest_type: String,
    manifest_version: u32,
    minecraft: FlameMinecraft,
    name: Option<String>,
    version: Option<String>,
    author: Option<String>,
    #[serde(default)]
    files: Vec<ManifestFile>,
    overrides: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FlameMinecraft {
    pub version: String,
    #[serde(default)]
    pub mod_loaders: Vec<FlameModLoader>,
    #[serde(default)]
    pub libraries: String,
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

#[allow(dead_code)]
#[derive(Debug)]
pub(crate) struct FlamePackManifest {
    pub minecraft: FlameMinecraft,
    pub name: String,
    pub version: String,
    pub author: String,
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
            author: fields.author.unwrap_or_else(|| "Anonymous".into()),
            files,
            overrides,
        })
    }
}

pub(crate) struct PreparedFlamePack {
    pub manifest: FlamePackManifest,
    archive: ZipArchive<File>,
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

struct InstallFile<'a> {
    metadata: &'a FlameResolvedFile,
    destination: PathBuf,
    manual: Option<&'a Path>,
}

impl Store {
    pub(crate) fn prepare_flame_pack(source: &Path) -> Result<PreparedFlamePack> {
        Self::prepare_flame_pack_file(File::open(source)?)
    }

    pub(crate) fn prepare_flame_pack_file(source: File) -> Result<PreparedFlamePack> {
        PreparedFlamePack::open(source)
    }

    pub(crate) fn install_flame_pack(
        &self,
        mut pack: PreparedFlamePack,
        files: &[FlameResolvedFile],
        options: FlameInstallOptions<'_>,
        mut fetch: impl FnMut(&FlameResolvedFile) -> Result<File>,
    ) -> Result<Instance> {
        check_cancelled(options.cancelled)?;
        ensure!(
            options.allow_untrusted || pack.untrusted_files().is_empty(),
            "The CurseForge pack contains bundled mods that require approval"
        );
        let name = options.name.unwrap_or(&pack.manifest.name).to_owned();
        validate_label("CurseForge pack name", &name)?;
        let install = plan_files(&pack.manifest, files, &options)?;
        let loader = resolve_loader(&pack.manifest.minecraft, options.cancelled)?;
        let icon = pack_icon(&pack.manifest.name, options.icon);
        let stage = self.stage()?;
        initialize_instance(
            stage.path(),
            &name,
            &pack.manifest.minecraft.version,
            icon,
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
        pack.stage_overrides(&stage, options.cancelled)?;

        let total = install.len();
        if let Some(progress) = options.on_progress {
            progress(0, total);
        }
        for (index, item) in install.into_iter().enumerate() {
            check_cancelled(options.cancelled)?;
            let mut source = match item.manual {
                Some(path) => open_manual_file(item.metadata, path),
                None => fetch(item.metadata),
            }
            .with_context(|| format!("Acquire {}", item.metadata.file_name))?;
            let destination = stage.path().join("minecraft").join(&item.destination);
            install_file(item.metadata, &mut source, &destination, options.cancelled)?;
            if let Some(progress) = options.on_progress {
                progress(index + 1, total);
            }
        }
        check_cancelled(options.cancelled)?;
        let _lock = self.lock()?;
        check_cancelled(options.cancelled)?;
        self.commit(stage.path(), &name, options.group)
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
        validate_label("CurseForge loader version", version)?;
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
    Ok(PathBuf::from(name))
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
    metadata: &FlameResolvedFile,
    source: &mut File,
    destination: &Path,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    let parent = destination
        .parent()
        .context("CurseForge file has no destination directory")?;
    fs::create_dir_all(parent)?;
    let mut output = NamedTempFile::new_in(parent)?;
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
    output.persist(destination)?;
    Ok(())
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

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "CurseForge pack installation cancelled"
    );
    Ok(())
}

impl PreparedFlamePack {
    fn open(source: File) -> Result<Self> {
        let mut archive = ZipArchive::new(source).context("Open CurseForge pack archive")?;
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
            let mut unique = BTreeMap::new();
            for archive_index in 0..archive.len() {
                let entry = archive.by_index(archive_index)?;
                safe_zip_path(&entry)?;
                let path = relative_path(entry.name())?;
                let Ok(path) = path.strip_prefix(prefix) else {
                    continue;
                };
                overrides_present = true;
                if path.as_os_str().is_empty() {
                    ensure!(entry.is_dir(), "CurseForge overrides must be a directory");
                    continue;
                }
                let key = normalized_key(path);
                ensure!(
                    unique.insert(key, entry.is_dir()).is_none(),
                    "Duplicate CurseForge override {}",
                    path.display()
                );
                overrides.insert(
                    path.to_owned(),
                    OverrideEntry {
                        archive_index,
                        directory: entry.is_dir(),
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

    #[allow(dead_code)]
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
                !entry.directory && path.starts_with("mods") && path.components().count() > 1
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
        assert_eq!(pack.manifest.author, "Anonymous");
        assert_eq!(pack.manifest.minecraft.version, "1.20.1");
        assert_eq!(pack.manifest.minecraft.libraries, "legacy");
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
            resolved_file(1, "required.jar", Some("https://fixture.example/r"), bytes),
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
        colliding[0].file_name = "optional.jar.disabled".into();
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
        assert_eq!(fs::read(game.join("mods/required.jar"))?, bytes);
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
        let reloaded = Store::new(store.root.clone())?.list()?;
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].id, installed.id);
        assert_eq!(reloaded[0].group, installed.group);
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

    fn resolved_file(id: u32, name: &str, url: Option<&str>, bytes: &[u8]) -> FlameResolvedFile {
        FlameResolvedFile {
            project_id: 10,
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
}
