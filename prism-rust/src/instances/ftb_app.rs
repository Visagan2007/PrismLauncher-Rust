use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use image::{DynamicImage, ImageFormat, ImageReader, RgbaImage};
use serde::Deserialize;

use super::{
    Instance, Store, copy_directory, initialize_instance, is_directory, is_file, is_loader_version,
    sorted_entries, validate_label, write_config_value,
};

const MAX_JSON: u64 = 2 * 1024 * 1024;
const MAX_LOGO: u64 = 4 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct FtbAppPack {
    pub path: PathBuf,
    pub id: i64,
    pub name: String,
    pub version: String,
    pub minecraft: String,
    loader: Option<(&'static str, String)>,
    uuid: String,
    version_id: i64,
    jvm_args: Option<String>,
    playtime_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstanceMetadata {
    uuid: String,
    id: i64,
    version_id: i64,
    name: String,
    version: String,
    mc_version: String,
    jvm_args: Option<serde_json::Value>,
    total_play_time: u64,
    mod_loader: String,
}

#[derive(Deserialize)]
struct VersionMetadata {
    targets: Vec<VersionTarget>,
}

#[derive(Deserialize)]
struct VersionTarget {
    name: String,
    version: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppSettings {
    instance_location: PathBuf,
}

pub(crate) struct FtbAppScan {
    pub default_root: Option<PathBuf>,
    pub packs: Vec<FtbAppPack>,
    pub unreadable: usize,
}

impl FtbAppPack {
    fn read(path: PathBuf) -> Result<Self> {
        let metadata: InstanceMetadata =
            read_json(&path.join("instance.json")).context("Read FTB App instance metadata")?;
        validate_label("Name", &metadata.name)?;
        validate_label("Minecraft version", &metadata.mc_version)?;
        let loader = metadata
            .mod_loader
            .split_once('-')
            .and_then(|(name, version)| parse_loader(name, version))
            .or_else(|| legacy_loader(&path));
        Ok(Self {
            path,
            id: metadata.id,
            name: metadata.name,
            version: metadata.version,
            minecraft: metadata.mc_version,
            loader,
            uuid: metadata.uuid,
            version_id: metadata.version_id,
            jvm_args: metadata
                .jvm_args
                .and_then(|value| value.as_str().map(str::to_owned)),
            playtime_ms: metadata.total_play_time,
        })
    }

    pub(crate) fn artwork(&self) -> Result<Option<RgbaImage>> {
        let jpg = self.path.join("folder.jpg");
        let (bytes, offset, format) = if is_file(&jpg) {
            (read_bounded(&jpg, MAX_LOGO)?, 0_usize, ImageFormat::Jpeg)
        } else {
            let path = self.path.join(".ftbapp/logo");
            if !is_file(&path) {
                return Ok(None);
            }
            let bytes = read_bounded(&path, MAX_LOGO)?;
            let Some(&kind) = bytes.first() else {
                return Ok(None);
            };
            let format = match kind {
                0 => ImageFormat::Png,
                1 => ImageFormat::Jpeg,
                2 => ImageFormat::Gif,
                3 => ImageFormat::WebP,
                _ => return Ok(None),
            };
            (bytes, 1_usize, format)
        };
        let mut reader = ImageReader::with_format(Cursor::new(&bytes[offset..]), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(1024);
        limits.max_image_height = Some(1024);
        limits.max_alloc = Some(16 * 1024 * 1024);
        reader.limits(limits);
        Ok(Some(reader.decode()?.into_rgba8()))
    }
}

fn parse_loader(name: &str, version: &str) -> Option<(&'static str, String)> {
    let uid = match name.to_ascii_lowercase().as_str() {
        "forge" => "net.minecraftforge",
        "neoforge" => "net.neoforged",
        "fabric" => "net.fabricmc.fabric-loader",
        "quilt" => "org.quiltmc.quilt-loader",
        _ => return None,
    };
    let version = version.trim();
    is_loader_version(version).then(|| (uid, version.to_owned()))
}

fn legacy_loader(path: &Path) -> Option<(&'static str, String)> {
    let mut version = path.join(".ftbapp/version.json");
    if !is_file(&version) {
        version = path.join("version.json");
    }
    let metadata: VersionMetadata = read_json(&version).ok()?;
    metadata
        .targets
        .into_iter()
        .find_map(|target| parse_loader(&target.name, &target.version))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&read_bounded(path, MAX_JSON)?)?)
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    ensure!(is_file(path), "FTB App metadata or artwork file is missing");
    let mut buffer = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut buffer)?;
    ensure!(
        buffer.len() as u64 <= limit,
        "FTB App file is larger than expected"
    );
    Ok(buffer)
}

pub(crate) fn scan_ftb_app(preferred: Option<PathBuf>) -> Result<FtbAppScan> {
    let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let fallback = home.map(PathBuf::from).and_then(|home| {
        let root = if cfg!(target_os = "macos") {
            home.join("Library/Application Support/.ftba")
        } else {
            home.join(".ftba")
        };
        detect_root(&root)
    });
    scan_roots(preferred, fallback)
}

fn detect_root(root: &Path) -> Option<PathBuf> {
    let mut settings = root.join("storage/settings.json");
    if !is_file(&settings) {
        settings = root.join("bin/settings.json");
    }
    let config: AppSettings = read_json(&settings).ok()?;
    (!config.instance_location.as_os_str().is_empty()).then_some(config.instance_location)
}

fn scan_roots(preferred: Option<PathBuf>, detected: Option<PathBuf>) -> Result<FtbAppScan> {
    let default_root = preferred.clone().or_else(|| detected.clone());
    let mut packs = Vec::new();
    let mut unreadable = 0;
    let mut seen = BTreeSet::new();
    for candidate in preferred.into_iter().chain(detected) {
        if !candidate.is_dir() {
            continue;
        }
        let Ok(entries) = sorted_entries(&candidate) else {
            unreadable += 1;
            continue;
        };
        for path in entries {
            let Ok(path) = path.path().canonicalize() else {
                continue;
            };
            if is_directory(&path) && seen.insert(path.clone()) {
                match FtbAppPack::read(path) {
                    Ok(pack) => packs.push(pack),
                    Err(_) => unreadable += 1,
                }
            }
        }
    }
    Ok(FtbAppScan {
        default_root,
        packs,
        unreadable,
    })
}

impl Store {
    pub(crate) fn import_ftb_app(
        &self,
        chosen: &FtbAppPack,
        name: &str,
        group: &str,
        icon_override: Option<&str>,
    ) -> Result<Instance> {
        validate_label("Imported instance name", name)?;
        let _lock = self.lock()?;
        let source = chosen.path.canonicalize()?;
        ensure!(
            !self.instances_dir().starts_with(&source),
            "FTB App source contains this instance store"
        );
        let current = FtbAppPack::read(source.clone())?;
        ensure!(
            current.uuid == chosen.uuid
                && current.id == chosen.id
                && current.version_id == chosen.version_id,
            "The FTB App instance changed. Refresh the list and select it again."
        );
        let stage = self.stage()?;
        let loader = current
            .loader
            .as_ref()
            .map(|(uid, version)| (*uid, version.as_str()));
        let icon = match icon_override {
            Some(icon) => icon.to_owned(),
            None => self
                .cache_ftb_icon(&current)
                .unwrap_or(None)
                .unwrap_or_else(|| "ftb_logo".into()),
        };
        initialize_instance(stage.path(), name, &current.minecraft, &icon, loader)?;
        copy_directory(&source, &stage.path().join("minecraft"))
            .context("Copy FTB App instance files")?;
        write_config_value(
            stage.path(),
            "totalTimePlayed",
            &(current.playtime_ms / 1000).to_string(),
        )?;
        if let Some(args) = current
            .jvm_args
            .as_deref()
            .filter(|args| !args.trim().is_empty())
        {
            write_config_value(stage.path(), "OverrideJavaArgs", "true")?;
            write_config_value(stage.path(), "JvmArgs", args)?;
        }
        self.commit(stage.path(), name, group)
    }

    fn cache_ftb_icon(&self, pack: &FtbAppPack) -> Result<Option<String>> {
        let Some(artwork) = pack.artwork()? else {
            return Ok(None);
        };
        let key = if pack.id > 0 {
            format!("ftb_{}", pack.id)
        } else {
            let safe_uuid: String = pack
                .uuid
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(16)
                .collect();
            if safe_uuid.is_empty() {
                format!("ftb_v{}", pack.version_id.max(0))
            } else {
                format!("ftb_{safe_uuid}")
            }
        };
        let icons = self.root.join("icons");
        fs::create_dir_all(&icons)?;
        ensure!(is_directory(&icons), "Invalid icon cache directory");
        let destination = icons.join(format!("{key}.png"));
        if matches!(fs::symlink_metadata(&destination), Err(error) if error.kind() == io::ErrorKind::NotFound) {
            let temp = tempfile::NamedTempFile::new_in(&icons)?;
            let mut writer = io::BufWriter::new(temp.as_file());
            DynamicImage::ImageRgba8(artwork).write_to(&mut writer, ImageFormat::Png)?;
            writer.flush()?;
            drop(writer);
            match temp.persist_noclobber(&destination) {
                Ok(_) => {}
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.error.into()),
            }
        }
        Ok(Some(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::{CONFIG, PACK, read_config};
    use serde_json::json;

    #[test]
    fn imports_an_app_instance_with_legacy_loader_and_playtime() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let sources = temp.path().join("packs");
        let source = sources.join("fixture");
        fs::create_dir_all(source.join(".ftbapp"))?;
        fs::create_dir_all(source.join("config"))?;
        fs::create_dir_all(sources.join("missing-metadata"))?;
        fs::write(
            source.join("instance.json"),
            serde_json::to_vec(&json!({
                "uuid": "fixture", "id": 10, "versionId": 20, "name": "FTB fixture",
                "version": "1.2", "mcVersion": "1.20.1", "jvmArgs": "-Xmx4G",
                "totalPlayTime": 12345, "modLoader": ""
            }))?,
        )?;
        fs::write(
            source.join(".ftbapp/version.json"),
            r#"{"targets":[{"name":"fabric","version":"0.16.10"}]}"#,
        )?;
        fs::write(source.join("config/sample.txt"), "client")?;
        let scan = scan_roots(Some(sources.clone()), Some(sources))?;
        assert_eq!(scan.unreadable, 1);
        assert_eq!(scan.packs.len(), 1);
        let store = Store::new(temp.path().join("data"))?;
        let instance = store.import_ftb_app(&scan.packs[0], "Imported fixture", "Test", None)?;
        assert_eq!(instance.name, "Imported fixture");
        assert_eq!(instance.group, "Test");
        assert_eq!(instance.icon, "ftb_logo");
        assert!(instance.path.join(CONFIG).is_file());
        let config = read_config(&instance.path)?;
        assert_eq!(config.get("totalTimePlayed").as_deref(), Some("12"));
        assert!(config.enabled("OverrideJavaArgs"));
        assert_eq!(config.get("JvmArgs").as_deref(), Some("-Xmx4G"));
        let profile: serde_json::Value =
            serde_json::from_slice(&fs::read(instance.path.join(PACK))?)?;
        assert_eq!(
            profile["components"][1]["uid"],
            "net.fabricmc.fabric-loader"
        );
        assert_eq!(profile["components"][1]["version"], "0.16.10");
        assert_eq!(
            fs::read_to_string(instance.game_dir().join("config/sample.txt"))?,
            "client"
        );
        assert!(source.join("config/sample.txt").exists());
        Ok(())
    }
}
