//! Minecraft installation and launch from verified game and loader metadata.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use reqwest::Url;
use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tempfile::{NamedTempFile, TempDir};
use zip::ZipArchive;

use crate::forge::{ForgeLoader, PreparedForge, prepare_forge, prepare_legacy_fml};
use crate::instances::{Instance, is_local_jar_mod, jar_mod_paths, merge_local_jar_mods};
use crate::java_detector::{JavaRuntime, discover_java_runtimes, launch_java_properties};

mod custom_commands;
mod legacy_applet;
mod legacy_lwjgl;
mod library_order;
mod log_format;
mod server_lookup;
pub(crate) use custom_commands::LaunchCommands;
use custom_commands::{CommandContext, CommandPhase};
use library_order::{LibraryKind, ordered_libraries};
pub(crate) use log_format::LogLevel;
use log_format::{LogItem, LogParser};

fn version_manifest_url() -> String {
    crate::build_config::endpoints::mojang_version_manifest()
}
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
const ASSET_WORKERS: usize = 12;
const DEFAULT_MINECRAFT_PORT: u16 = 25565;

#[derive(Clone, Deserialize, Serialize)]
pub struct Version {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    url: String,
    #[serde(default)]
    sha1: String,
    #[serde(default, rename = "releaseTime")]
    pub release_time: String,
}

pub struct LaunchSettings {
    pub java: String,
    pub min_mb: u32,
    pub max_mb: u32,
    pub jvm_args: String,
    pub(crate) ignore_java_compatibility: bool,
    pub(crate) java_search_root: Option<PathBuf>,
    pub(crate) autodownload_java: bool,
    pub(crate) target: Option<LaunchTarget>,
    pub(crate) commands: LaunchCommands,
    pub(crate) environment: BTreeMap<String, String>,
    pub(crate) demo: bool,
    pub(crate) window_size: Option<(u32, u32)>,
    pub(crate) window_maximized: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LaunchTarget {
    Server(String),
    World(String),
}

#[cfg_attr(test, derive(Debug, Eq, PartialEq))]
enum ResolvedLaunchTarget<'a> {
    Server { address: Cow<'a, str>, port: u16 },
    World(&'a str),
}

pub struct Session {
    pub username: String,
    pub uuid: String,
}

#[derive(Deserialize, Serialize)]
struct VersionManifest {
    versions: Vec<Version>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionDetails {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    main_class: String,
    java_version: Option<JavaVersion>,
    asset_index: AssetIndexDownload,
    downloads: GameDownloads,
    #[serde(default)]
    libraries: Vec<Library>,
    arguments: Option<Arguments>,
    minecraft_arguments: Option<String>,
    logging: Option<Logging>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JavaVersion {
    major_version: u32,
    component: Option<String>,
}

#[derive(Deserialize)]
struct AssetIndexDownload {
    id: String,
    #[serde(flatten)]
    file: Download,
}

#[derive(Deserialize)]
struct GameDownloads {
    client: Download,
}

#[derive(Deserialize)]
struct Download {
    sha1: String,
    size: u64,
    url: String,
}

#[derive(Deserialize)]
struct Library {
    name: String,
    downloads: LibraryDownloads,
    rules: Option<Vec<Rule>>,
    #[serde(default)]
    natives: BTreeMap<String, String>,
    #[serde(default)]
    extract: Extract,
}

#[derive(Deserialize)]
struct LibraryDownloads {
    artifact: Option<LibraryDownload>,
    #[serde(default)]
    classifiers: BTreeMap<String, LibraryDownload>,
}

#[derive(Deserialize)]
struct LibraryDownload {
    path: String,
    #[serde(flatten)]
    file: Download,
}

#[derive(Default, Deserialize)]
struct Extract {
    #[serde(default)]
    exclude: Vec<String>,
}

#[derive(Default, Deserialize)]
struct Arguments {
    #[serde(default)]
    jvm: Vec<Argument>,
    #[serde(default)]
    game: Vec<Argument>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Argument {
    Simple(String),
    Conditional {
        rules: Vec<Rule>,
        value: ArgumentValue,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ArgumentValue {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct Rule {
    action: RuleAction,
    os: Option<OsRule>,
    #[serde(default)]
    features: BTreeMap<String, bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum RuleAction {
    Allow,
    Disallow,
}

#[derive(Deserialize)]
struct OsRule {
    name: Option<String>,
    arch: Option<String>,
    version: Option<String>,
}

struct Platform {
    name: &'static str,
    arch: String,
    version: String,
}

#[derive(Deserialize)]
struct Logging {
    client: LogConfiguration,
}

#[derive(Deserialize)]
struct LogConfiguration {
    argument: String,
    file: LogFile,
}

#[derive(Deserialize)]
struct LogFile {
    id: String,
    #[serde(flatten)]
    download: Download,
}

#[derive(Deserialize)]
struct AssetIndex {
    objects: BTreeMap<String, AssetObject>,
    #[serde(default, rename = "virtual")]
    virtual_assets: bool,
    #[serde(default)]
    map_to_resources: bool,
}

#[derive(Deserialize)]
struct AssetObject {
    hash: String,
    size: u64,
}

#[derive(Deserialize)]
struct Components {
    components: Vec<Component>,
}

#[derive(Deserialize)]
struct Component {
    uid: String,
    version: Option<String>,
    #[serde(default, rename = "dependencyOnly")]
    dependency_only: bool,
}

struct LaunchComponents {
    loader: Option<(Loader, String)>,
    lwjgl2_version: Option<String>,
    jar_mods: Vec<PathBuf>,
}

#[derive(Clone, Copy)]
enum Loader {
    Fabric,
    Quilt,
    Forge,
    NeoForge,
}

impl Loader {
    fn from_uid(uid: &str) -> Option<Self> {
        match uid {
            "net.fabricmc.fabric-loader" => Some(Self::Fabric),
            "org.quiltmc.quilt-loader" => Some(Self::Quilt),
            "net.minecraftforge" => Some(Self::Forge),
            "net.neoforged" => Some(Self::NeoForge),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Fabric => "Fabric",
            Self::Quilt => "Quilt",
            Self::Forge => "Forge",
            Self::NeoForge => "NeoForge",
        }
    }

    fn uid(self) -> &'static str {
        match self {
            Self::Fabric => "net.fabricmc.fabric-loader",
            Self::Quilt => "org.quiltmc.quilt-loader",
            Self::Forge => "net.minecraftforge",
            Self::NeoForge => "net.neoforged",
        }
    }

    fn metadata_url(self) -> Option<&'static str> {
        match self {
            Self::Fabric => Some("https://meta.fabricmc.net/v2/versions/loader"),
            Self::Quilt => Some("https://meta.quiltmc.org/v3/versions/loader"),
            Self::Forge | Self::NeoForge => None,
        }
    }

    fn forge_loader(self) -> Option<ForgeLoader> {
        match self {
            Self::Forge => Some(ForgeLoader::Forge),
            Self::NeoForge => Some(ForgeLoader::NeoForge),
            Self::Fabric | Self::Quilt => None,
        }
    }
}

#[derive(Deserialize)]
struct LoaderVersionEntry {
    loader: LoaderVersion,
}

#[derive(Deserialize)]
struct LoaderVersion {
    version: String,
    build: u64,
    stable: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoaderProfile {
    inherits_from: String,
    main_class: String,
    libraries: Vec<MavenLibrary>,
    #[serde(default)]
    arguments: Arguments,
}

#[derive(Deserialize)]
struct MavenLibrary {
    name: String,
    url: String,
    sha1: Option<String>,
    size: Option<u64>,
    rules: Option<Vec<Rule>>,
}

struct MavenCoordinate<'a> {
    group: &'a str,
    artifact: &'a str,
    version: &'a str,
    classifier: Option<&'a str>,
}

impl<'a> MavenCoordinate<'a> {
    fn parse(name: &'a str) -> Result<Self> {
        let (coordinates, packaging) = name.split_once('@').unwrap_or((name, "jar"));
        ensure!(packaging == "jar", "Unsupported Maven packaging in {name}");
        let mut parts = coordinates.split(':');
        let group = parts.next().unwrap_or_default();
        let artifact = parts.next().unwrap_or_default();
        let version = parts.next().unwrap_or_default();
        let classifier = parts.next();
        ensure!(parts.next().is_none(), "Invalid Maven coordinate {name}");
        for part in group
            .split('.')
            .chain([artifact, version])
            .chain(classifier)
        {
            segment(part)?;
            ensure!(
                part.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-_+".contains(&c)),
                "Invalid Maven coordinate {name}"
            );
        }
        Ok(Self {
            group,
            artifact,
            version,
            classifier,
        })
    }

    fn file_name(&self) -> String {
        let mut name = format!("{}-{}", self.artifact, self.version);
        if let Some(classifier) = self.classifier {
            name.push('-');
            name.push_str(classifier);
        }
        name.push_str(".jar");
        name
    }

    fn directory_parts(&self) -> impl Iterator<Item = &'a str> {
        self.group.split('.').chain([self.artifact, self.version])
    }
}

pub fn versions() -> Result<Vec<Version>> {
    Ok(fetch_manifest(&download_client()?)?.versions)
}

pub(crate) fn supports_world_join(root: &Path, version: &str) -> Result<bool> {
    let details = version_details(&download_client()?, root, version, &AtomicBool::new(false))?;
    let platform = Platform {
        name: platform_name()?,
        arch: std::env::consts::ARCH.into(),
        version: String::new(),
    };
    supports_quick_play(
        details.arguments.as_ref(),
        &platform,
        "is_quick_play_singleplayer",
    )
}

fn sort_loader_version_entries(entries: &mut [LoaderVersionEntry]) {
    entries.sort_by(|a, b| {
        let stable_a = a.loader.stable.unwrap_or(!a.loader.version.contains('-'));
        let stable_b = b.loader.stable.unwrap_or(!b.loader.version.contains('-'));
        stable_b
            .cmp(&stable_a)
            .then_with(|| library_order::compare_versions(&b.loader.version, &a.loader.version))
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoaderVersionInfo {
    pub version: String,
    pub release_time: String,
    pub kind: String,
    pub recommended: bool,
}

fn iso_from_epoch_secs(secs: i64) -> String {
    let days = secs.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::from(yoe) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };

    let time_of_day = secs.rem_euclid(86_400);
    let hour = time_of_day / 3600;
    let minute = (time_of_day % 3600) / 60;
    let second = time_of_day % 60;
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn direct_loader_infos_from_entries(mut entries: Vec<LoaderVersionEntry>) -> Vec<LoaderVersionInfo> {
    sort_loader_version_entries(&mut entries);
    let mut seen = HashSet::new();
    let mut marked_recommended = false;
    entries
        .into_iter()
        .filter(|entry| seen.insert(entry.loader.version.clone()))
        .map(|entry| {
            let stable = entry.loader.stable.unwrap_or(!entry.loader.version.contains('-'));
            let recommended = if stable && !marked_recommended {
                marked_recommended = true;
                true
            } else {
                false
            };
            LoaderVersionInfo {
                version: entry.loader.version,
                release_time: String::new(),
                kind: if stable { "release" } else { "beta" }.to_string(),
                recommended,
            }
        })
        .collect()
}

/// Loader versions straight from the Fabric or Quilt metadata service, stable
/// builds first and newest first within each group.
fn direct_loader_version_infos(base: &str, minecraft_version: &str) -> Result<Vec<LoaderVersionInfo>> {
    let url = extend_url(base, [segment(minecraft_version)?])?;
    let entries: Vec<LoaderVersionEntry> = fetch_json(&download_client()?, url.as_ref())?;
    Ok(direct_loader_infos_from_entries(entries))
}

#[derive(Deserialize, Default)]
struct ForgePromotions {
    #[serde(default)]
    promos: HashMap<String, String>,
}

#[derive(Deserialize, Default)]
struct LiteLoaderManifest {
    #[serde(default)]
    versions: HashMap<String, LiteLoaderVersionData>,
}

#[derive(Deserialize, Default)]
struct LiteLoaderVersionData {
    #[serde(default)]
    snapshots: Option<HashMap<String, serde_json::Value>>,
    #[serde(default)]
    artefacts: Option<HashMap<String, serde_json::Value>>,
}

fn parse_maven_metadata_versions(xml: &str) -> Vec<String> {
    let mut versions = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<version>") {
        let after_tag = &rest[start + "<version>".len()..];
        if let Some(end) = after_tag.find("</version>") {
            let ver = after_tag[..end].trim();
            if !ver.is_empty() {
                versions.push(ver.to_string());
            }
            rest = &after_tag[end + "</version>".len()..];
        } else {
            break;
        }
    }
    versions
}

fn neoforge_version_matches(neo_ver: &str, mc_ver: &str) -> bool {
    if neo_ver.starts_with(&format!("{mc_ver}.")) {
        return true;
    }
    if let Some(stripped) = mc_ver.strip_prefix("1.") {
        if neo_ver.starts_with(&format!("{stripped}.")) {
            return true;
        }
    }
    if mc_ver == "1.20.1" && neo_ver.starts_with("47.1.") {
        return true;
    }
    false
}

fn direct_neoforge_version_infos(minecraft_version: &str) -> Result<Vec<LoaderVersionInfo>> {
    let url = crate::build_config::endpoints::neoforge_maven_metadata();
    let body = get(&download_client()?, &url)?.text()?;
    let mut versions = parse_maven_metadata_versions(&body);
    versions.retain(|v| neoforge_version_matches(v, minecraft_version));
    versions.sort_by(|a, b| library_order::compare_versions(b, a));
    let mut seen = HashSet::new();
    Ok(versions
        .into_iter()
        .filter(|v| seen.insert(v.clone()))
        .map(|version| LoaderVersionInfo {
            version,
            release_time: String::new(),
            kind: String::new(),
            recommended: false,
        })
        .collect())
}

fn filter_forge_versions(
    all_versions: &[String],
    minecraft_version: &str,
    recommended: Option<&str>,
) -> Vec<String> {
    let prefix = format!("{minecraft_version}-");
    let mut matching: Vec<String> = all_versions
        .iter()
        .filter_map(|raw| {
            if let Some(stripped) = raw.strip_prefix(&prefix) {
                let cleaned = match stripped.strip_suffix(&format!("-{minecraft_version}")) {
                    Some(c) => c,
                    None => stripped,
                };
                Some(cleaned.to_string())
            } else {
                None
            }
        })
        .collect();

    matching.sort_by(|a, b| library_order::compare_versions(b, a));
    let mut seen = HashSet::new();
    matching.retain(|v| seen.insert(v.clone()));

    if let Some(rec) = recommended {
        if let Some(pos) = matching.iter().position(|v| v == rec) {
            let rec_ver = matching.remove(pos);
            matching.insert(0, rec_ver);
        }
    }

    matching
}

fn direct_forge_version_infos(minecraft_version: &str) -> Result<Vec<LoaderVersionInfo>> {
    let maven_url = crate::build_config::endpoints::forge_maven_metadata();
    let body = get(&download_client()?, &maven_url)?.text()?;
    let raw_versions = parse_maven_metadata_versions(&body);

    let promo_url = crate::build_config::endpoints::forge_promotions();
    let recommended = fetch_json::<ForgePromotions>(&download_client()?, &promo_url)
        .ok()
        .and_then(|p| p.promos.get(&format!("{minecraft_version}-recommended")).cloned());

    let versions = filter_forge_versions(&raw_versions, minecraft_version, recommended.as_deref());
    Ok(versions
        .into_iter()
        .map(|version| LoaderVersionInfo {
            recommended: recommended.as_deref() == Some(version.as_str()),
            version,
            release_time: String::new(),
            kind: String::new(),
        })
        .collect())
}

fn parse_liteloader_timestamp(value: Option<&serde_json::Value>) -> String {
    let secs = match value {
        Some(serde_json::Value::String(s)) => s.trim().parse::<i64>().ok(),
        Some(serde_json::Value::Number(n)) => n.as_i64(),
        _ => None,
    };
    match secs {
        Some(ts) if ts > 0 => iso_from_epoch_secs(ts),
        _ => String::new(),
    }
}

fn liteloader_infos_from_manifest(
    manifest: &LiteLoaderManifest,
    minecraft_version: &str,
) -> Vec<LoaderVersionInfo> {
    let Some(data) = manifest.versions.get(minecraft_version) else {
        return Vec::new();
    };

    let mut extracted: Vec<LoaderVersionInfo> = Vec::new();
    let mut extract_from_obj = |obj: &serde_json::Map<String, serde_json::Value>, default_kind: &str| {
        if let Some(ver) = obj.get("version").and_then(|v| v.as_str()) {
            let release_time = parse_liteloader_timestamp(obj.get("timestamp"));
            let kind = obj
                .get("stream")
                .and_then(|s| s.as_str())
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default_kind.to_string());
            extracted.push(LoaderVersionInfo {
                version: ver.to_string(),
                release_time,
                kind,
                recommended: false,
            });
        }
    };
    let mut extract_versions = |map: &Option<HashMap<String, serde_json::Value>>, default_kind: &str| {
        if let Some(entries) = map {
            for (key, val) in entries {
                if key == "latest" {
                    continue;
                }
                if let Some(obj) = val.as_object() {
                    for (k, v) in obj {
                        if k == "latest" {
                            continue;
                        }
                        if let Some(nested) = v.as_object() {
                            extract_from_obj(nested, default_kind);
                        }
                    }
                    extract_from_obj(obj, default_kind);
                }
            }
        }
    };

    extract_versions(&data.artefacts, "");
    extract_versions(&data.snapshots, "snapshot");

    extracted.sort_by(|a, b| library_order::compare_versions(&b.version, &a.version));
    let mut deduped: Vec<LoaderVersionInfo> = Vec::new();
    for info in extracted {
        if let Some(existing) = deduped.iter_mut().find(|item| item.version == info.version) {
            if existing.release_time.is_empty() && !info.release_time.is_empty() {
                existing.release_time = info.release_time;
            }
            if existing.kind.is_empty() && !info.kind.is_empty() {
                existing.kind = info.kind;
            }
        } else {
            deduped.push(info);
        }
    }
    deduped
}

fn direct_liteloader_version_infos(minecraft_version: &str) -> Result<Vec<LoaderVersionInfo>> {
    let url = crate::build_config::endpoints::liteloader_versions();
    let manifest: LiteLoaderManifest = fetch_json(&download_client()?, &url)?;
    Ok(liteloader_infos_from_manifest(&manifest, minecraft_version))
}

fn enrich_loader_versions_with_meta(
    mut direct: Vec<LoaderVersionInfo>,
    meta_entries: &[crate::meta::MetaVersionEntry],
) -> Vec<LoaderVersionInfo> {
    let mut meta_map: HashMap<&str, &crate::meta::MetaVersionEntry> = HashMap::new();
    for entry in meta_entries {
        meta_map.entry(entry.version.as_str()).or_insert(entry);
    }

    let direct_has_recommended = direct.iter().any(|item| item.recommended);
    for item in &mut direct {
        if let Some(meta) = meta_map.get(item.version.as_str()) {
            if item.release_time.is_empty() {
                if let Some(rt) = &meta.release_time {
                    if !rt.is_empty() {
                        item.release_time = rt.clone();
                    }
                }
            }
            if item.kind.is_empty() && !meta.kind.is_empty() {
                item.kind = meta.kind.clone();
            }
            if !direct_has_recommended && meta.recommended {
                item.recommended = true;
            }
        }
    }

    if !direct_has_recommended {
        if let Some(pos) = direct.iter().position(|item| item.recommended) {
            let entry = direct.remove(pos);
            direct.insert(0, entry);
        }
    }

    direct
}

pub fn loader_version_details(loader_uid: &str, minecraft_version: &str) -> Result<Vec<LoaderVersionInfo>> {
    let result = match loader_uid {
        "net.fabricmc.fabric-loader" => {
            let base = crate::build_config::endpoints::fabric_meta();
            if library_order::compare_versions(minecraft_version, "1.14").is_lt() {
                Ok(Vec::new())
            } else {
                direct_loader_version_infos(&base, minecraft_version)
            }
        }
        "org.quiltmc.quilt-loader" => {
            let base = crate::build_config::endpoints::quilt_meta();
            if library_order::compare_versions(minecraft_version, "1.14").is_lt() {
                Ok(Vec::new())
            } else {
                direct_loader_version_infos(&base, minecraft_version)
            }
        }
        "net.neoforged" => direct_neoforge_version_infos(minecraft_version),
        "net.minecraftforge" => direct_forge_version_infos(minecraft_version),
        "com.mumfrey.liteloader" => direct_liteloader_version_infos(minecraft_version),
        _ => Err(anyhow::anyhow!("Unknown loader uid {loader_uid}")),
    };

    match result {
        Ok(versions) => {
            if versions.is_empty() {
                Ok(versions)
            } else if let Ok(meta_entries) =
                crate::meta::MetaClient::default().fetch_compatible_entries(loader_uid, minecraft_version)
            {
                Ok(enrich_loader_versions_with_meta(versions, &meta_entries))
            } else {
                Ok(versions)
            }
        }
        Err(_) => {
            // Fallback to Prism Meta if direct upstream request fails
            let meta_client = crate::meta::MetaClient::default();
            let entries = meta_client.fetch_compatible_entries(loader_uid, minecraft_version)?;
            Ok(entries
                .into_iter()
                .map(|entry| LoaderVersionInfo {
                    version: entry.version,
                    release_time: entry.release_time.unwrap_or_default(),
                    kind: entry.kind,
                    recommended: entry.recommended,
                })
                .collect())
        }
    }
}

pub fn loader_versions(loader_uid: &str, minecraft_version: &str) -> Result<Vec<String>> {
    Ok(loader_version_details(loader_uid, minecraft_version)?
        .into_iter()
        .map(|info| info.version)
        .collect())
}

#[cfg(test)]
pub fn launch(
    root: &Path,
    instance: &Instance,
    settings: &LaunchSettings,
    session: &Session,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
) -> Result<()> {
    launch_with_game_state(root, instance, settings, session, cancelled, notify, |_| {})
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GameProcessState {
    Started,
    Exited { success: bool },
}

pub(crate) fn launch_with_game_state(
    root: &Path,
    instance: &Instance,
    settings: &LaunchSettings,
    session: &Session,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
    game_state: impl Fn(GameProcessState),
) -> Result<()> {
    launch_with_java_discovery(
        root,
        instance,
        settings,
        session,
        cancelled,
        notify,
        game_state,
        discover_java_runtimes,
    )
}

#[allow(clippy::too_many_arguments)]
fn launch_with_java_discovery(
    root: &Path,
    instance: &Instance,
    settings: &LaunchSettings,
    session: &Session,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
    game_state: impl Fn(GameProcessState),
    discover_java: impl FnOnce(&Path, &AtomicBool) -> Vec<JavaRuntime>,
) -> Result<()> {
    ensure!(
        !session.username.trim().is_empty() && !session.uuid.trim().is_empty(),
        "Add an offline account before launching"
    );
    ensure!(
        settings.min_mb > 0 && settings.max_mb >= settings.min_mb,
        "Set a valid minimum and maximum Java memory allocation"
    );
    check_cancelled(cancelled)?;
    let mut configured_jvm_args =
        shlex::split(&settings.jvm_args).context("Invalid quoting in Java arguments")?;
    configured_jvm_args.extend([
        format!("-Xms{}m", settings.min_mb),
        format!("-Xmx{}m", settings.max_mb),
    ]);
    let root = root.canonicalize().context("Open launcher data folder")?;
    let instance_dir = instance
        .path
        .canonicalize()
        .context("Open instance folder")?;
    let game_dir = instance.checked_game_dir()?;
    fs::create_dir_all(&game_dir).context("Create Minecraft folder")?;
    let game_dir = game_dir.canonicalize().context("Open Minecraft folder")?;
    let target = settings
        .target
        .as_ref()
        .filter(|_| !settings.demo || instance.version != "1.5.2")
        .map(|target| resolve_launch_target(target, cancelled, &notify, server_lookup::lookup))
        .transpose()?;
    let configured_path = Path::new(settings.java.trim());
    let preload_java =
        java_executable(&settings.java).unwrap_or_else(|_| configured_path.to_owned());
    let log = NamedTempFile::new_in(&instance_dir)?
        .persist(instance_dir.join("prism-rust-launch.log"))
        .context("Create launch log")?;
    let hook = CommandContext {
        instance_name: &instance.name,
        instance_id: &instance.id,
        instance_dir: &instance_dir,
        game_dir: &game_dir,
        java: &preload_java,
        java_arguments: &configured_jvm_args,
        environment: &settings.environment,
    };
    let run_hook = |hook: &CommandContext<'_>, phase, input: &str| -> Result<()> {
        let mut output = &log;
        let mut write_error = None;
        let result = hook.run(phase, input, cancelled, |line| {
            if let Err(error) = writeln!(output, "{line}") {
                write_error.get_or_insert(error);
            }
            notify(line);
        });
        result?;
        if let Some(error) = write_error {
            return Err(error).context("Write custom command output");
        }
        Ok(())
    };
    run_hook(&hook, CommandPhase::PreLoad, &settings.commands.pre_load)?;
    let components = launch_components(instance)?;
    // The natives must outlive the game process, so they live outside the
    // preparation scope below.
    let natives = TempDir::new_in(&instance_dir).context("Create native library directory")?;
    // Everything only needed to prepare the launch (the HTTP client with its
    // runtime thread, connection pool and TLS state, the parsed version
    // metadata and the argument tables) is dropped when this block ends,
    // instead of being held for as long as the game keeps running.
    let (command, java) = {
        let client = download_client()?;

        notify(format!("Reading Minecraft {} metadata…", instance.version));
        let mut details = version_details(&client, &root, &instance.version, cancelled)?;
        let legacy_applet = details.id == "1.5.2"
            && components
                .loader
                .as_ref()
                .is_none_or(|(loader, _)| matches!(loader, Loader::Forge));
        let required_java = details.java_version.as_ref().map_or(8, |v| v.major_version);
        let java_component = details.java_version.as_ref().and_then(|v| v.component.as_deref());
        let configured_java = match java_executable(&settings.java) {
            Ok(java) => java,
            Err(_) if settings.java_search_root.is_some() => configured_path.to_owned(),
            Err(error) => return Err(error),
        };
        let LaunchJava {
            executable: java,
            platform,
            major_version,
            bits,
        } = select_launch_java(
            &configured_java,
            required_java,
            settings,
            cancelled,
            &notify,
            discover_java,
            |root, cancelled| install_launch_java(root, required_java, java_component, cancelled, &notify),
        )?;
        if java != configured_java {
            let message = format!("Using detected Java {major_version} at {}", java.display());
            writeln!(&log, "{message}").context("Write Java selection")?;
            notify(message);
        }
        if let Some(message) = java_compatibility_warning(
            major_version,
            required_java,
            settings.ignore_java_compatibility,
        )? {
            writeln!(&log, "{message}").context("Write Java compatibility warning")?;
            notify(message);
        }
        if bits == Some(32) && settings.max_mb > 2048 {
            let message = "Warning: Maximum memory exceeds 2048 MiB on 32-bit Java.";
            writeln!(&log, "{message}").context("Write Java memory warning")?;
            notify(message.into());
        }
        if legacy_applet {
            ensure!(
                components
                    .lwjgl2_version
                    .as_deref()
                    .is_none_or(|version| version == legacy_lwjgl::VERSION),
                "Minecraft 1.5.2 applet launch supports LWJGL {}",
                legacy_lwjgl::VERSION
            );
            // Prism's 1.5.2 component only supplies the game JAR and uses
            // its own LWJGL component. Mojang's current manifest uses LaunchWrapper.
            details.libraries = legacy_lwjgl::libraries(&platform)?;
        }
        let game_hook = CommandContext {
            java: &java,
            ..hook
        };
        run_hook(
            &game_hook,
            CommandPhase::PreLaunch,
            &settings.commands.pre_launch,
        )?;
        let cache = root.join("versions").join(segment(&details.id)?);
        let libraries = root.join("libraries");
        let assets = root.join("assets");
        let jar = cache.join(format!("{}.jar", details.id));
        notify("Checking Minecraft client and libraries…".into());
        download(&client, &details.downloads.client, &jar, cancelled)
            .context("Install Minecraft client")?;
        let mut jar_mods = components.jar_mods;
        if legacy_applet
            && let Some((Loader::Forge, version)) = &components.loader
        {
            notify(format!("Checking Forge {version} legacy FML libraries…"));
            let prepared = prepare_legacy_fml(version, &details.id, &libraries, &game_dir, cancelled)?;
            debug_assert_eq!(prepared.lib_dir, game_dir.join("lib"));
            jar_mods.insert(0, prepared.jar_mod);
        }
        let client_jar = if jar_mods.is_empty() {
            jar
        } else {
            notify("Applying Minecraft jar mods…".into());
            let patched = natives.path().join("minecraft-patched.jar");
            merge_local_jar_mods(&jar, &patched, &jar_mods, cancelled)?;
            patched
        };
        let mut loader_profile = None;
        let mut forge_profile = None;
        if !legacy_applet && let Some((loader, version)) = components.loader {
            notify(format!("Checking {} {version} libraries…", loader.name()));
            if let Some(forge) = loader.forge_loader() {
                forge_profile = Some(prepare_forge(
                    forge,
                    &version,
                    &details.id,
                    &libraries,
                    &client_jar,
                    cancelled,
                )?);
            } else {
                loader_profile = Some(read_loader_profile(
                    &client,
                    &root,
                    loader,
                    &details.id,
                    &version,
                    cancelled,
                )?);
            }
        }
        let selected_libraries = select_libraries(
            &details.libraries,
            loader_profile.as_ref(),
            forge_profile.as_ref(),
            &platform,
        )?;
        let classpath = install_libraries(
            &client,
            selected_libraries,
            &platform,
            &libraries,
            natives.path(),
            cancelled,
        )?;
        let applet_jar = legacy_applet
            .then(|| legacy_applet::stage(natives.path()))
            .transpose()?;
        let classpath = applet_jar.into_iter().chain(classpath).chain([client_jar]);

        notify("Checking Minecraft assets…".into());
        let virtual_assets =
            install_assets(&client, &details.asset_index, &assets, &game_dir, cancelled)?;
        let classpath = std::env::join_paths(classpath).context("Build Minecraft classpath")?;
        let classpath = classpath.to_string_lossy();
        let game_assets = virtual_assets
            .as_deref()
            .unwrap_or(&assets)
            .to_string_lossy();
        let game_dir_text = game_dir.to_string_lossy();
        let assets_text = assets.to_string_lossy();
        let libraries_text = libraries.to_string_lossy();
        let natives_text = natives.path().to_string_lossy();
        let separator = if cfg!(windows) { ";" } else { ":" };
        let values = BTreeMap::from([
            ("auth_player_name", session.username.as_str()),
            ("auth_uuid", session.uuid.as_str()),
            ("auth_access_token", "0"),
            ("auth_session", "-"),
            ("auth_xuid", ""),
            ("clientid", ""),
            ("user_properties", "{}"),
            ("user_type", "legacy"),
            ("version_name", details.id.as_str()),
            ("version_type", details.kind.as_str()),
            ("game_directory", game_dir_text.as_ref()),
            ("game_assets", game_assets.as_ref()),
            ("assets_root", assets_text.as_ref()),
            ("assets_index_name", details.asset_index.id.as_str()),
            ("library_directory", libraries_text.as_ref()),
            ("natives_directory", natives_text.as_ref()),
            ("classpath", classpath.as_ref()),
            ("classpath_separator", separator),
            ("launcher_name", "prism-rust"),
            ("launcher_version", env!("CARGO_PKG_VERSION")),
        ]);

        let (mut jvm_args, mut game_args) = launch_arguments(&details, &platform, &values)?;
        let standard_window =
            details.arguments.is_some() || details.main_class == "net.minecraft.client.main.Main";
        let (main_class, loader_jvm) = if legacy_applet {
            (legacy_applet::MAIN_CLASS.to_owned(), Vec::new())
        } else if let Some(forge) = forge_profile {
            let loader_arguments = forge
                .game_arguments
                .iter()
                .map(|value| expand_values(value, &values))
                .collect::<Result<Vec<_>>>()?;
            if forge.append_game_arguments {
                game_args.extend(loader_arguments);
            } else {
                game_args = loader_arguments;
            }
            (forge.main_class, forge.jvm_args)
        } else if let Some(profile) = loader_profile {
            jvm_args.extend(interpolate(&profile.arguments.jvm, &platform, &values)?);
            game_args.extend(interpolate(&profile.arguments.game, &platform, &values)?);
            (profile.main_class, Vec::new())
        } else {
            (details.main_class, Vec::new())
        };
        if settings.demo {
            game_args.push("--demo".into());
        }
        if let Some((width, height)) = settings.window_size
            && standard_window
        {
            game_args.extend([
                "--width".into(),
                width.to_string(),
                "--height".into(),
                height.to_string(),
            ]);
        }
        if legacy_applet {
            game_args = legacy_applet::arguments(
                &instance.name,
                settings,
                session,
                target.as_ref(),
                game_args,
            );
        } else if let Some(target) = &target {
            append_target_arguments(
                &mut game_args,
                details.arguments.as_ref(),
                &platform,
                target,
            )?;
        }
        let log_arg =
            install_log_configuration(&client, details.logging.as_ref(), &assets, cancelled)?;
        check_cancelled(cancelled)?;
        let arguments = configured_jvm_args
            .iter()
            .cloned()
            .chain(jvm_args)
            .map(std::ffi::OsString::from)
            .chain(loader_jvm)
            .chain(log_arg.into_iter().map(std::ffi::OsString::from))
            .chain([std::ffi::OsString::from(main_class)])
            .chain(game_args.into_iter().map(std::ffi::OsString::from));
        let mut command = game_hook.prepare_game(&settings.commands.wrapper, arguments)?;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        notify(format!("Launching Minecraft {}…", details.id));
        (command, java)
    };
    run_game(command, log.try_clone()?, cancelled, &notify, &game_state)?;
    let game_hook = CommandContext {
        java: &java,
        ..hook
    };
    run_hook(&game_hook, CommandPhase::PostExit, &settings.commands.post_exit)
}

fn launch_components(instance: &Instance) -> Result<LaunchComponents> {
    let pack: Components = read_json_file(&instance.path.join("mmc-pack.json"), METADATA_LIMIT)
        .context("Read instance components")?;
    let mut selected = None;
    let mut lwjgl2_version = None;
    let mut mappings_present = false;
    let mut jar_mods = Vec::new();
    for component in pack.components {
        match component.uid.as_str() {
            "net.minecraft" | "org.lwjgl3" => {}
            "org.lwjgl" => lwjgl2_version = component.version,
            "net.fabricmc.intermediary" | "org.quiltmc.hashed" if component.dependency_only => {
                mappings_present = true
            }
            uid if is_local_jar_mod(uid) => jar_mods.push(component.uid),
            uid => {
                let loader = Loader::from_uid(uid)
                    .with_context(|| format!("Launching the component {uid} is unsupported"))?;
                ensure!(selected.is_none(), "Select only one Minecraft mod loader");
                let version = component
                    .version
                    .with_context(|| format!("{} has no selected version", loader.name()))?;
                selected = Some((loader, segment(&version)?.to_owned()));
            }
        }
    }
    ensure!(
        !mappings_present || selected.is_some(),
        "The instance needs a mod loader for its mappings"
    );
    Ok(LaunchComponents {
        loader: selected,
        lwjgl2_version,
        jar_mods: jar_mod_paths(&instance.path, &jar_mods)?,
    })
}

fn java_executable(configured: &str) -> Result<PathBuf> {
    let configured = configured.trim();
    if configured.is_empty() {
        return Ok(PathBuf::from("java"));
    }
    let path = Path::new(configured);
    if path.components().count() == 1 && !path.is_file() {
        return Ok(path.to_path_buf());
    }
    let binary = if path.is_dir() {
        path.join("bin")
            .join(if cfg!(windows) { "java.exe" } else { "java" })
    } else {
        path.to_path_buf()
    };
    binary
        .canonicalize()
        .with_context(|| format!("Open Java executable {}", binary.display()))
}

struct LaunchJava {
    executable: PathBuf,
    platform: Platform,
    major_version: u32,
    bits: Option<u8>,
}

fn select_launch_java(
    configured: &Path,
    required: u32,
    settings: &LaunchSettings,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
    discover: impl FnOnce(&Path, &AtomicBool) -> Vec<JavaRuntime>,
    install: impl FnOnce(&Path, &AtomicBool) -> Result<Option<JavaRuntime>>,
) -> Result<LaunchJava> {
    let checked = inspect_java(configured, required, cancelled);
    check_cancelled(cancelled)?;
    let needs_compatible_runtime = !checked.as_ref().is_ok_and(|java| {
        java.major_version == required || settings.ignore_java_compatibility
    });
    if needs_compatible_runtime && let Some(root) = &settings.java_search_root {
        notify(format!("Looking for a local Java {required} installation…"));
        let installations = discover(root, cancelled);
        check_cancelled(cancelled)?;
        if let Some(runtime) = installations
            .into_iter()
            .find(|runtime| runtime.major_version == required)
        {
            return inspect_java(&runtime.path, required, cancelled);
        }
        if settings.autodownload_java
            && let Some(runtime) = install(root, cancelled)?
        {
            check_cancelled(cancelled)?;
            return inspect_java(&runtime.path, required, cancelled);
        }
    }
    checked
}

fn install_launch_java(
    root: &Path,
    major: u32,
    component: Option<&str>,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
) -> Result<Option<JavaRuntime>> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::managed_java::{self, InstallProgress};
        if let Some(component) = component
            && managed_java::SUPPORTED_MAJORS.contains(&major)
        {
            return managed_java::install_for_component(root, major, component, cancelled, |phase| {
                match phase {
                    InstallProgress::ReadingMetadata => notify(format!("Reading managed Java {major} metadata…")),
                    InstallProgress::Downloading { completed, total } if completed == 0 || completed == total || completed % 50 == 0 => {
                        notify(format!("Downloading Java {major} ({completed}/{total} files)…"));
                    }
                    InstallProgress::Verifying => notify(format!("Verifying Java {major}…")),
                    InstallProgress::Downloading { .. } => {}
                }
            })
            .map(Some)
            .context("Automatically install Mojang Java");
        }
    }
    let _ = (root, major, component, cancelled, notify);
    Ok(None)
}

fn inspect_java(java: &Path, required: u32, cancelled: &AtomicBool) -> Result<LaunchJava> {
    let properties = launch_java_properties(java, cancelled).with_context(|| {
        format!(
            "Check Java {}. Configure a Java {required} runtime in Settings",
            java.display()
        )
    })?;
    Ok(LaunchJava {
        executable: java.to_path_buf(),
        platform: Platform {
            name: platform_name()?,
            arch: properties.arch,
            version: properties.os_version,
        },
        major_version: properties.major_version,
        bits: properties.bits,
    })
}

fn java_compatibility_warning(
    installed: u32,
    required: u32,
    ignore_compatibility: bool,
) -> Result<Option<String>> {
    if installed == required {
        return Ok(None);
    }
    ensure!(
        ignore_compatibility,
        "This Minecraft version requires Java {required}. The selected runtime is Java {installed}"
    );
    Ok(Some(format!(
        "Warning: Minecraft expects Java {required}. Continuing with Java {installed} because compatibility checks are disabled."
    )))
}

fn platform_name() -> Result<&'static str> {
    match std::env::consts::OS {
        "macos" => Ok("osx"),
        "windows" => Ok("windows"),
        "linux" => Ok("linux"),
        other => bail!("Minecraft download rules are unavailable for {other}"),
    }
}

fn download_client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .user_agent(crate::build_config::user_agent())
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !trusted_download(attempt.url()) {
                attempt.error("Unexpected Minecraft download redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .context("Initialize Minecraft downloads")
}

fn trusted_download(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && matches!(
            url.host_str(),
            Some(
                "piston-meta.mojang.com"
                    | "piston-data.mojang.com"
                    | "launchermeta.mojang.com"
                    | "launcher.mojang.com"
                    | "libraries.minecraft.net"
                    | "resources.download.minecraft.net"
                    | "meta.fabricmc.net"
                    | "maven.fabricmc.net"
                    | "meta.quiltmc.org"
                    | "maven.quiltmc.org"
                    | "maven.neoforged.net"
                    | "maven.minecraftforge.net"
                    | "files.minecraftforge.net"
                    | "dl.liteloader.com"
                    | "repo.maven.apache.org"
                    | "repo1.maven.org"
            )
        )
}

fn get(client: &Client, url: &str) -> Result<Response> {
    get_within(client, url, None)
}

/// Fetches a trusted URL. `timeout` replaces the client-wide limit, which is
/// sized for small metadata documents and would abort large files on slow
/// links.
fn get_within(client: &Client, url: &str, timeout: Option<Duration>) -> Result<Response> {
    let url = Url::parse(url).context("Parse Minecraft download URL")?;
    ensure!(
        trusted_download(&url),
        "Unrecognized Minecraft download URL {url}"
    );
    let mut request = client.get(url.clone());
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    request
        .send()
        .and_then(Response::error_for_status)
        .with_context(|| format!("Download {url}"))
}

/// Time allowed for a whole transfer: a fixed allowance plus the expected size
/// at a floor of 128 KiB/s.
fn transfer_timeout(limit: u64) -> Duration {
    Duration::from_secs((30 + limit / (128 * 1024)).min(60 * 60))
}

/// Reads a JSON file through a size cap in one buffered pass. Handing a bare
/// `File` to `serde_json::from_reader` costs a syscall per byte.
fn read_json_file<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> Result<T> {
    let mut body = Vec::new();
    File::open(path)
        .with_context(|| format!("Open {}", path.display()))?
        .take(limit + 1)
        .read_to_end(&mut body)
        .with_context(|| format!("Read {}", path.display()))?;
    ensure!(
        body.len() as u64 <= limit,
        "{} exceeds the size limit",
        path.display()
    );
    serde_json::from_slice(&body).with_context(|| format!("Parse {}", path.display()))
}

fn fetch_manifest(client: &Client) -> Result<VersionManifest> {
    fetch_json(client, &version_manifest_url()).context("Parse Minecraft version catalog")
}

fn fetch_json<T: serde::de::DeserializeOwned>(client: &Client, url: &str) -> Result<T> {
    let mut body = Vec::new();
    get(client, url)?
        .take(METADATA_LIMIT + 1)
        .read_to_end(&mut body)?;
    ensure!(
        body.len() as u64 <= METADATA_LIMIT,
        "Minecraft metadata exceeds the size limit"
    );
    serde_json::from_slice(&body).with_context(|| format!("Parse metadata {url}"))
}

fn extend_url<'a>(base: &str, parts: impl IntoIterator<Item = &'a str>) -> Result<Url> {
    let mut url = Url::parse(base).context("Parse Minecraft URL prefix")?;
    ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "Invalid Minecraft URL prefix {base}"
    );
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid Minecraft URL prefix {base}"))?
        .pop_if_empty()
        .extend(parts);
    Ok(url)
}

fn read_loader_profile(
    client: &Client,
    root: &Path,
    loader: Loader,
    game_version: &str,
    loader_version: &str,
    cancelled: &AtomicBool,
) -> Result<LoaderProfile> {
    check_cancelled(cancelled)?;
    let game_version = segment(game_version)?;
    let loader_version = segment(loader_version)?;
    let url = extend_url(
        loader
            .metadata_url()
            .context("The loader has no Fabric or Quilt profile endpoint")?,
        [game_version, loader_version, "profile", "json"],
    )?;
    let path = root
        .join("loader-profiles")
        .join(loader.uid())
        .join(game_version)
        .join(format!("{loader_version}.json"));
    let cached = || -> Result<LoaderProfile> {
        let profile = read_json_file(&path, METADATA_LIMIT)?;
        validate_loader_profile(&profile, game_version)?;
        Ok(profile)
    };
    if fs::symlink_metadata(&path)
        .ok()
        .filter(fs::Metadata::is_file)
        .and_then(|metadata| metadata.modified().ok()?.elapsed().ok())
        .is_some_and(|age| age < MANIFEST_FRESHNESS)
        && let Ok(profile) = cached()
    {
        return Ok(profile);
    }
    let mut body = Vec::new();
    let response = match get(client, url.as_ref()) {
        Ok(response) => response,
        Err(error)
            if error
                .downcast_ref::<reqwest::Error>()
                .is_some_and(|error| error.is_connect() || error.is_timeout()) =>
        {
            return cached().or(Err(error));
        }
        Err(error) => return Err(error),
    };
    response.take(METADATA_LIMIT + 1).read_to_end(&mut body)?;
    ensure!(
        body.len() as u64 <= METADATA_LIMIT,
        "Loader metadata exceeds the size limit"
    );
    check_cancelled(cancelled)?;
    let profile = serde_json::from_slice(&body)
        .with_context(|| format!("Parse {} {loader_version} profile", loader.name()))?;
    validate_loader_profile(&profile, game_version)?;
    let save = (|| -> Result<()> {
        let parent = path
            .parent()
            .context("Loader metadata has no cache directory")?;
        fs::create_dir_all(parent)?;
        let mut file = NamedTempFile::new_in(parent)?;
        file.write_all(&body)?;
        file.persist(&path)?;
        Ok(())
    })();
    if let Err(error) = save {
        eprintln!("Could not cache loader metadata: {error:#}");
    }
    Ok(profile)
}

fn validate_loader_profile(profile: &LoaderProfile, game_version: &str) -> Result<()> {
    ensure!(
        profile.inherits_from == game_version,
        "Loader profile targets a different Minecraft version"
    );
    ensure!(
        profile.main_class.contains('.')
            && profile.main_class.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_$".contains(&c))
            }),
        "Loader profile has an invalid main class"
    );
    Ok(())
}

fn get_maven_sha1(client: &Client, url: &Url) -> Result<String> {
    let checksum_url = format!("{url}.sha1");
    let mut body = String::new();
    get(client, &checksum_url)?
        .take(1025)
        .read_to_string(&mut body)?;
    ensure!(
        body.len() <= 1024,
        "Maven library checksum exceeds the size limit"
    );
    let hash = body
        .split_ascii_whitespace()
        .next()
        .context("Maven library checksum is empty")?;
    check_hash(hash)?;
    Ok(hash.to_string())
}

fn checksum_sidecar(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".sha1");
    PathBuf::from(name)
}

fn install_loader_library(
    client: &Client,
    lib: &MavenLibrary,
    destination: &Path,
    cancelled: &AtomicBool,
) -> Result<PathBuf> {
    let coordinate = MavenCoordinate::parse(&lib.name)?;
    let file = coordinate.file_name();
    let path = destination.join(
        coordinate
            .directory_parts()
            .chain([file.as_str()])
            .collect::<PathBuf>(),
    );
    let url = extend_url(
        &lib.url,
        coordinate.directory_parts().chain([file.as_str()]),
    )?;
    ensure!(
        matches!(
            url.host_str(),
            Some(
                "maven.fabricmc.net"
                    | "maven.quiltmc.org"
                    | "repo.maven.apache.org"
                    | "repo1.maven.org"
                    | "libraries.minecraft.net"
            )
        ),
        "Unsupported loader library repository {}",
        lib.url
    );
    let limit = lib
        .size
        .unwrap_or(MAVEN_LIBRARY_LIMIT)
        .min(MAVEN_LIBRARY_LIMIT);
    // Profiles without checksums (Quilt) would otherwise cost one request
    // per library on every launch, and could not launch offline at all.
    // The checksum fetched at install time is kept beside the jar.
    let sidecar = checksum_sidecar(&path);
    let hash = if let Some(hash) = &lib.sha1 {
        hash.clone()
    } else if let Some(hash) = fs::read_to_string(&sidecar)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|hash| check_hash(hash).is_ok())
        .filter(|hash| matching_file(&path, hash, lib.size, limit, cancelled).unwrap_or(false))
    {
        hash
    } else {
        get_maven_sha1(client, &url)
            .with_context(|| format!("Read the checksum for {}", lib.name))?
    };
    verified_download(
        client,
        url.as_ref(),
        &hash,
        lib.size,
        limit,
        &path,
        cancelled,
    )
    .with_context(|| format!("Install loader library {}", lib.name))?;
    if lib.sha1.is_none() {
        // Only a cache of what was just verified; failing to store it costs
        // a request next launch, nothing more.
        let _ = fs::write(&sidecar, &hash);
    }
    Ok(path)
}

fn version_details(
    client: &Client,
    root: &Path,
    id: &str,
    cancelled: &AtomicBool,
) -> Result<VersionDetails> {
    segment(id)?;
    check_cancelled(cancelled)?;
    let versions = launch_manifest(root, id, || fetch_manifest(client))?;
    let entry = versions
        .versions
        .iter()
        .find(|version| version.id == id)
        .with_context(|| format!("Minecraft {id} is absent from the official catalog"))?;
    let path = root.join("versions").join(id).join(format!("{id}.json"));
    verified_download(
        client,
        &entry.url,
        &entry.sha1,
        None,
        METADATA_LIMIT,
        &path,
        cancelled,
    )?;
    let details: VersionDetails =
        read_json_file(&path, METADATA_LIMIT).context("Read Minecraft version metadata")?;
    ensure!(
        details.id == id,
        "Minecraft version metadata does not match the selected version"
    );
    Ok(details)
}

fn launch_manifest(
    root: &Path,
    version: &str,
    download: impl FnOnce() -> Result<VersionManifest>,
) -> Result<VersionManifest> {
    let path = root.join("versions/version_manifest_v2.json");
    let contains_version =
        |manifest: &VersionManifest| manifest.versions.iter().any(|entry| entry.id == version);
    let cached = (|| {
        let metadata = fs::metadata(&path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        // A modification time in the future (clock change) only makes the copy
        // stale; it must not make the offline fallback unusable.
        let fresh = metadata
            .modified()
            .ok()?
            .elapsed()
            .is_ok_and(|age| age < MANIFEST_FRESHNESS);
        let manifest = read_json_file(&path, METADATA_LIMIT).ok()?;
        contains_version(&manifest).then_some((manifest, fresh))
    })();
    if let Some((manifest, true)) = cached {
        return Ok(manifest);
    }
    let manifest = match download() {
        Ok(manifest) => manifest,
        Err(error) => return cached.map(|(manifest, _)| manifest).ok_or(error),
    };
    if let Some(parent) = path.parent() {
        // This cache helps future launches. The current manifest is usable immediately.
        let saved = (|| -> Result<()> {
            fs::create_dir_all(parent)?;
            let mut file = NamedTempFile::new_in(parent)?;
            file.write_all(&serde_json::to_vec(&manifest)?)?;
            file.persist(&path)?;
            Ok(())
        })();
        if let Err(error) = saved {
            eprintln!("Could not cache the Minecraft version list: {error:#}");
        }
    }
    Ok(manifest)
}

fn segment(value: &str) -> Result<&str> {
    ensure!(
        !value.is_empty()
            && value != "."
            && value != ".."
            && !value.contains(['/', '\\', ':', '\0']),
        "Invalid Minecraft file path component {value:?}"
    );
    Ok(value)
}

fn relative(value: &str) -> Result<PathBuf> {
    value.split('/').map(segment).collect()
}

fn check_hash(hash: &str) -> Result<()> {
    ensure!(
        hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Invalid Minecraft SHA-1 digest"
    );
    Ok(())
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Launch was canceled");
    Ok(())
}

fn matching_file(
    path: &Path,
    hash: &str,
    size: Option<u64>,
    limit: u64,
    cancelled: &AtomicBool,
) -> Result<bool> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).with_context(|| format!("Open {}", path.display())),
    };
    let info = file.metadata()?;
    if !info.is_file() || info.len() > limit || size.is_some_and(|size| size != info.len()) {
        return Ok(false);
    }
    let (length, actual_hash) = copy_hash(&mut file, &mut io::sink(), limit, cancelled)?;
    Ok(size.is_none_or(|size| size == length) && actual_hash.eq_ignore_ascii_case(hash))
}

fn copy_hash(
    reader: &mut impl Read,
    writer: &mut impl Write,
    limit: u64,
    cancelled: &AtomicBool,
) -> Result<(u64, String)> {
    let mut hash = Sha1::new();
    let mut length = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        length += read as u64;
        ensure!(
            length <= limit,
            "Minecraft download exceeds the expected size"
        );
        hash.update(&buffer[..read]);
        writer.write_all(&buffer[..read])?;
    }
    Ok((length, format!("{:x}", hash.finalize())))
}

fn download(client: &Client, source: &Download, path: &Path, cancelled: &AtomicBool) -> Result<()> {
    verified_download(
        client,
        &source.url,
        &source.sha1,
        Some(source.size),
        source.size,
        path,
        cancelled,
    )
}

pub(crate) fn verified_download(
    client: &Client,
    url: &str,
    hash: &str,
    size: Option<u64>,
    limit: u64,
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<()> {
    check_cancelled(cancelled)?;
    check_hash(hash)?;
    if matching_file(path, hash, size, limit, cancelled)? {
        return Ok(());
    }
    let parent = path
        .parent()
        .context("Minecraft download path has no parent")?;
    fs::create_dir_all(parent)?;
    // A launch pulls thousands of small files, so one dropped connection should
    // not throw the whole launch away. A partial file never reaches `path`: it
    // lives in a temporary file that is removed on failure.
    let mut attempt = 1;
    let file = loop {
        match fetch_verified(client, url, hash, size, limit, parent, cancelled) {
            Ok(file) => break file,
            Err(error) if attempt >= DOWNLOAD_ATTEMPTS || cancelled.load(Ordering::Relaxed) => {
                return Err(error);
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(400 * u64::from(attempt)));
                attempt += 1;
            }
        }
    };
    file.persist(path)
        .with_context(|| format!("Store {}", path.display()))?;
    Ok(())
}

/// Downloads `url` into a new temporary file in `dir` and checks it against
/// the expected size and SHA-1.
fn fetch_verified(
    client: &Client,
    url: &str,
    hash: &str,
    size: Option<u64>,
    limit: u64,
    dir: &Path,
    cancelled: &AtomicBool,
) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(dir)?;
    let mut body = get_within(client, url, Some(transfer_timeout(limit)))?;
    ensure!(body.status().is_success(), "Unexpected download response for {url}");
    let (length, actual_hash) = copy_hash(&mut body, &mut file, limit, cancelled)
        .with_context(|| format!("Read Minecraft download {url}"))?;
    ensure!(
        size.is_none_or(|size| size == length) && actual_hash.eq_ignore_ascii_case(hash),
        "Minecraft download failed its integrity check: {url}"
    );
    Ok(file)
}

fn allowed(rules: Option<&[Rule]>, platform: &Platform) -> Result<bool> {
    allowed_with_features(rules, platform, &[])
}

fn allowed_with_features(
    rules: Option<&[Rule]>,
    platform: &Platform,
    features: &[&str],
) -> Result<bool> {
    let Some(rules) = rules else { return Ok(true) };
    let mut allowed = false;
    for rule in rules {
        if rule
            .features
            .iter()
            .any(|(feature, enabled)| features.contains(&feature.as_str()) != *enabled)
        {
            continue;
        }
        if let Some(os) = &rule.os {
            if os.name.as_deref().is_some_and(|name| name != platform.name)
                || os.arch.as_deref().is_some_and(|arch| arch != platform.arch)
            {
                continue;
            }
            if let Some(pattern) = &os.version
                && !Regex::new(pattern)
                    .context("Invalid Minecraft OS version rule")?
                    .is_match(&platform.version)
            {
                continue;
            }
        }
        allowed = matches!(rule.action, RuleAction::Allow);
    }
    Ok(allowed)
}

fn supports_quick_play(
    arguments: Option<&Arguments>,
    platform: &Platform,
    feature: &str,
) -> Result<bool> {
    for argument in arguments.iter().flat_map(|arguments| &arguments.game) {
        if let Argument::Conditional { rules, .. } = argument
            && rules
                .iter()
                .any(|rule| rule.features.get(feature) == Some(&true))
            && allowed_with_features(Some(rules), platform, &[feature, "has_quick_plays_support"])?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn append_target_arguments(
    args: &mut Vec<String>,
    arguments: Option<&Arguments>,
    platform: &Platform,
    target: &ResolvedLaunchTarget<'_>,
) -> Result<()> {
    match target {
        ResolvedLaunchTarget::Server { address, port } => {
            if !address.is_empty() {
                if supports_quick_play(arguments, platform, "is_quick_play_multiplayer")? {
                    let address = if address.contains(':') {
                        format!("[{address}]:{port}")
                    } else {
                        format!("{address}:{port}")
                    };
                    args.extend(["--quickPlayMultiplayer".into(), address]);
                } else {
                    args.extend([
                        "--server".into(),
                        address.as_ref().to_owned(),
                        "--port".into(),
                        port.to_string(),
                    ]);
                }
            }
        }
        ResolvedLaunchTarget::World(world)
            if !world.is_empty()
                && supports_quick_play(arguments, platform, "is_quick_play_singleplayer")? =>
        {
            args.extend(["--quickPlaySingleplayer".into(), (*world).into()]);
        }
        ResolvedLaunchTarget::World(_) => {}
    }
    Ok(())
}

fn server_address(target: &str) -> (&str, u16) {
    let parts = if let Some((address, remainder)) = target
        .strip_prefix('[')
        .and_then(|target| target.split_once(']'))
    {
        (address, remainder.trim().strip_prefix(':'))
    } else if let Some((address, port)) = target.split_once(':')
        && !port.contains(':')
    {
        (address, Some(port))
    } else {
        (target, None)
    };
    // An out-of-range port (e.g. 70000) must fall back to the default rather
    // than wrap around to some unrelated port.
    let port = parts
        .1
        .and_then(|port| port.trim().parse::<u16>().ok())
        .filter(|&port| port != 0)
        .unwrap_or(DEFAULT_MINECRAFT_PORT);
    (parts.0, port)
}

fn resolve_launch_target<'a>(
    target: &'a LaunchTarget,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
    lookup: impl FnOnce(&str, &AtomicBool) -> Result<Option<(String, u16)>>,
) -> Result<ResolvedLaunchTarget<'a>> {
    check_cancelled(cancelled)?;
    let server = match target {
        LaunchTarget::World(world) => return Ok(ResolvedLaunchTarget::World(world)),
        LaunchTarget::Server(server) => server,
    };
    let (address, port) = server_address(server);
    if port == DEFAULT_MINECRAFT_PORT
        && !address.is_empty()
        && address.parse::<std::net::IpAddr>().is_err()
    {
        let result = lookup(&format!("_minecraft._tcp.{address}"), cancelled);
        check_cancelled(cancelled)?;
        match result {
            Ok(Some((address, port))) => {
                return Ok(ResolvedLaunchTarget::Server {
                    address: Cow::Owned(address),
                    port,
                });
            }
            Ok(None) => {}
            Err(_) => notify("Server SRV lookup failed. Using the configured address.".into()),
        }
    }
    Ok(ResolvedLaunchTarget::Server {
        address: Cow::Borrowed(address),
        port,
    })
}

fn native_artifact_matches(name: &str, platform: &Platform) -> bool {
    let Some(classifier) = name
        .split(':')
        .nth(3)
        .filter(|name| name.starts_with("natives-"))
    else {
        return true;
    };
    let arch = match platform.arch.as_str() {
        "aarch64" | "arm64" => "arm64",
        "arm" | "arm32" | "armv7l" => "arm32",
        "i386" | "i686" | "x86" => "x86",
        _ => "x64",
    };
    match classifier.rsplit('-').next() {
        Some("arm64") => arch == "arm64",
        Some("arm32") => arch == "arm32",
        Some("x86") => arch == "x86",
        Some("riscv64") => platform.arch == "riscv64",
        _ => arch == "x64",
    }
}

enum LaunchLibrary<'a> {
    Mojang(&'a Library),
    Loader(&'a MavenLibrary),
    Prepared(&'a Path),
}

fn select_libraries<'a>(
    mojang: &'a [Library],
    loader: Option<&'a LoaderProfile>,
    forge: Option<&'a PreparedForge>,
    platform: &Platform,
) -> Result<library_order::LibraryOrder<LaunchLibrary<'a>>> {
    let mut candidates = Vec::new();
    for library in mojang {
        if !allowed(library.rules.as_deref(), platform)? {
            continue;
        }
        let kind = if library.natives.contains_key(platform.name) {
            LibraryKind::Native
        } else if library.natives.is_empty()
            && library.downloads.artifact.is_some()
            && native_artifact_matches(&library.name, platform)
        {
            LibraryKind::Regular
        } else {
            continue;
        };
        candidates.push((library.name.as_str(), kind, LaunchLibrary::Mojang(library)));
    }
    if let Some(profile) = loader {
        for library in &profile.libraries {
            if allowed(library.rules.as_deref(), platform)? {
                candidates.push((
                    library.name.as_str(),
                    LibraryKind::Regular,
                    LaunchLibrary::Loader(library),
                ));
            }
        }
    }
    if let Some(profile) = forge {
        candidates.extend(profile.classpath.iter().map(|(name, path)| {
            (
                name.as_str(),
                LibraryKind::Regular,
                LaunchLibrary::Prepared(path),
            )
        }));
    }
    Ok(ordered_libraries(candidates))
}

fn install_libraries(
    client: &Client,
    libraries: library_order::LibraryOrder<LaunchLibrary<'_>>,
    platform: &Platform,
    destination: &Path,
    natives: &Path,
    cancelled: &AtomicBool,
) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::with_capacity(libraries.regular.len());
    let mut added_paths = HashSet::new();
    let mut has_lwjgl = false;
    let mut has_lwjgl_native = false;
    let is_lwjgl = |name: &str| {
        name.starts_with("org.lwjgl:lwjgl:") || name.starts_with("org.lwjgl.lwjgl:lwjgl-platform:")
    };
    for library in libraries.regular {
        check_cancelled(cancelled)?;
        let path = match library {
            LaunchLibrary::Mojang(library) => {
                let lwjgl = is_lwjgl(&library.name);
                has_lwjgl |= lwjgl;
                has_lwjgl_native |= lwjgl && library.name.contains(":natives-");
                let artifact = library
                    .downloads
                    .artifact
                    .as_ref()
                    .context("A classpath library has no artifact")?;
                let path = destination.join(relative(&artifact.path)?);
                download(client, &artifact.file, &path, cancelled)?;
                path
            }
            LaunchLibrary::Loader(library) => {
                has_lwjgl |= is_lwjgl(&library.name);
                has_lwjgl_native |= is_lwjgl(&library.name) && library.name.contains(":natives-");
                install_loader_library(client, library, destination, cancelled)?
            }
            LaunchLibrary::Prepared(path) => path.to_path_buf(),
        };
        if added_paths.insert(path.clone()) {
            paths.push(path);
        }
    }
    for library in libraries.native {
        let LaunchLibrary::Mojang(library) = library else {
            bail!("Unsupported native library source");
        };
        let lwjgl = is_lwjgl(&library.name);
        if let Some(classifier) = library.natives.get(platform.name) {
            let bits = if matches!(
                platform.arch.as_str(),
                "x86" | "i386" | "i686" | "arm" | "arm32" | "armv7l"
            ) {
                "32"
            } else {
                "64"
            };
            let classifier = classifier.replace("${arch}", bits);
            if lwjgl
                && matches!(platform.arch.as_str(), "aarch64" | "arm64")
                && !classifier.ends_with("arm64")
            {
                bail!(
                    "Minecraft supplies only Intel native libraries for this release. Select an x86-64 Java runtime"
                );
            }
            let artifact = library
                .downloads
                .classifiers
                .get(&classifier)
                .with_context(|| {
                    format!("Minecraft library {} lacks {classifier}", library.name)
                })?;
            let path = destination.join(relative(&artifact.path)?);
            download(client, &artifact.file, &path, cancelled)?;
            extract_natives(&path, natives, &library.extract.exclude, cancelled)?;
            has_lwjgl_native |= lwjgl;
        }
    }
    ensure!(
        !has_lwjgl || has_lwjgl_native,
        "Minecraft has no LWJGL native library for {} on {}",
        platform.arch,
        platform.name
    );
    Ok(paths)
}

fn extract_natives(
    archive: &Path,
    destination: &Path,
    excludes: &[String],
    cancelled: &AtomicBool,
) -> Result<()> {
    let mut archive =
        ZipArchive::new(File::open(archive)?).context("Open native library archive")?;
    for i in 0..archive.len() {
        check_cancelled(cancelled)?;
        let mut file = archive.by_index(i)?;
        if file.is_dir()
            || file.name().starts_with("META-INF/")
            || excludes.iter().any(|p| file.name().starts_with(p))
        {
            continue;
        }
        let path = destination.join(relative(file.name())?);
        ensure!(
            file.unix_mode()
                .is_none_or(|mode| mode & 0o170000 != 0o120000),
            "Native library archive contains a symbolic link"
        );
        ensure!(
            file.size() <= NATIVE_FILE_LIMIT,
            "Native library archive entry {} is too large",
            file.name()
        );
        fs::create_dir_all(path.parent().context("Native library path has no parent")?)?;
        // The declared size can lie, so the copy itself is capped too.
        let written = io::copy(
            &mut (&mut file).take(NATIVE_FILE_LIMIT + 1),
            &mut File::create(path)?,
        )?;
        ensure!(
            written <= NATIVE_FILE_LIMIT,
            "Native library archive entry {} is too large",
            file.name()
        );
    }
    Ok(())
}

fn install_assets(
    client: &Client,
    source: &AssetIndexDownload,
    assets: &Path,
    game_dir: &Path,
    cancelled: &AtomicBool,
) -> Result<Option<PathBuf>> {
    let id = segment(&source.id)?;
    let index_path = assets.join("indexes").join(format!("{id}.json"));
    download(client, &source.file, &index_path, cancelled)
        .context("Download Minecraft asset index")?;
    let index: AssetIndex =
        read_json_file(&index_path, METADATA_LIMIT).context("Read Minecraft asset index")?;
    let objects = assets.join("objects");
    let mut hashes = HashSet::new();
    let unique: Vec<_> = index
        .objects
        .values()
        .filter(|object| hashes.insert(&object.hash))
        .collect();
    // Workers take the next object from a shared counter, so a few large files
    // cannot leave the other workers idle, and the first failure stops the
    // rest instead of letting them download everything else first.
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    thread::scope(|scope| -> Result<()> {
        let jobs: Vec<_> = (0..unique.len().min(ASSET_WORKERS))
            .map(|_| {
                scope.spawn(|| -> Result<()> {
                    while !failed.load(Ordering::Relaxed) {
                        let Some(object) = unique.get(next.fetch_add(1, Ordering::Relaxed)) else {
                            break;
                        };
                        if let Err(error) =
                            install_asset_object(client, &objects, object, cancelled)
                        {
                            failed.store(true, Ordering::Relaxed);
                            return Err(error);
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        let mut first_error = None;
        for job in jobs {
            match job.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    first_error.get_or_insert(error);
                }
                Err(_) => {
                    first_error.get_or_insert_with(|| {
                        anyhow::anyhow!("Minecraft asset download worker failed")
                    });
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    })?;
    let virtual_path = index
        .virtual_assets
        .then(|| assets.join("virtual").join(id));
    let resources = index.map_to_resources.then(|| game_dir.join("resources"));
    if virtual_path.is_some() || resources.is_some() {
        for (name, object) in &index.objects {
            check_cancelled(cancelled)?;
            check_hash(&object.hash)?;
            let relative = relative(name)?;
            let source = objects.join(&object.hash[..2]).join(&object.hash);
            if let Some(root) = &virtual_path {
                let path = root.join(&relative);
                if !has_size(&path, object.size) {
                    copy_asset(&source, &path, false)?;
                }
            }
            if let Some(root) = &resources {
                let path = root.join(&relative);
                if !path.exists() {
                    copy_asset(&source, &path, true)?;
                }
            }
        }
    }
    Ok(virtual_path.or(resources))
}

/// Whether `path` is a regular file of exactly `size` bytes.
fn has_size(path: &Path, size: u64) -> bool {
    fs::metadata(path).is_ok_and(|info| info.is_file() && info.len() == size)
}

fn install_asset_object(
    client: &Client,
    objects: &Path,
    object: &AssetObject,
    cancelled: &AtomicBool,
) -> Result<()> {
    check_hash(&object.hash)?;
    let prefix = &object.hash[..2];
    let path = objects.join(prefix).join(&object.hash);
    // Objects are content-addressed and only ever stored by renaming a fully
    // verified temporary file, so a file of the right size is the right file.
    // Hashing every asset again on every launch was the bulk of the launch time.
    if has_size(&path, object.size) {
        return Ok(());
    }
    let url = format!(
        "https://resources.download.minecraft.net/{prefix}/{}",
        object.hash
    );
    verified_download(
        client,
        &url,
        &object.hash,
        Some(object.size),
        object.size,
        &path,
        cancelled,
    )
}

fn copy_asset(source: &Path, path: &Path, preserve: bool) -> Result<()> {
    let parent = path.parent().context("Asset path has no parent")?;
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    io::copy(&mut File::open(source)?, &mut file)?;
    if preserve {
        match file.persist_noclobber(path) {
            Ok(_) => {}
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    } else {
        file.persist(path)?;
    }
    Ok(())
}

fn expand_values(template: &str, values: &BTreeMap<&str, &str>) -> Result<String> {
    let mut output = String::new();
    let mut remaining = template;
    while let Some((prefix, token)) = remaining.split_once("${") {
        let (key, rest) = token
            .split_once('}')
            .context("Incomplete Minecraft argument placeholder")?;
        let replacement = values
            .get(key)
            .with_context(|| format!("Unsupported Minecraft argument placeholder {key}"))?;
        output.push_str(prefix);
        output.push_str(replacement);
        remaining = rest;
    }
    output.push_str(remaining);
    Ok(output)
}

fn interpolate(
    args: &[Argument],
    platform: &Platform,
    values: &BTreeMap<&str, &str>,
) -> Result<Vec<String>> {
    let mut resolved = Vec::new();
    for arg in args {
        match arg {
            Argument::Simple(value) => resolved.push(expand_values(value, values)?),
            Argument::Conditional { rules, value } if allowed(Some(rules), platform)? => {
                match value {
                    ArgumentValue::One(value) => resolved.push(expand_values(value, values)?),
                    ArgumentValue::Many(values_to_expand) => {
                        resolved.extend(
                            values_to_expand
                                .iter()
                                .map(|value| expand_values(value, values))
                                .collect::<Result<Vec<_>>>()?,
                        );
                    }
                }
            }
            Argument::Conditional { .. } => {}
        }
    }
    Ok(resolved)
}

fn launch_arguments(
    details: &VersionDetails,
    platform: &Platform,
    values: &BTreeMap<&str, &str>,
) -> Result<(Vec<String>, Vec<String>)> {
    if let Some(arguments) = &details.arguments {
        return Ok((
            interpolate(&arguments.jvm, platform, values)?,
            interpolate(&arguments.game, platform, values)?,
        ));
    }
    let mut jvm = vec![
        expand_values("-Djava.library.path=${natives_directory}", values)?,
        "-cp".into(),
        expand_values("${classpath}", values)?,
    ];
    if platform.name == "osx"
        && details
            .libraries
            .iter()
            .any(|library| library.name.starts_with("org.lwjgl:lwjgl:"))
    {
        jvm.insert(0, "-XstartOnFirstThread".into());
    }
    let legacy = details
        .minecraft_arguments
        .as_deref()
        .context("Minecraft version does not provide launch arguments")?;
    let game = legacy
        .split_ascii_whitespace()
        .map(|arg| expand_values(arg, values))
        .collect::<Result<_>>()?;
    Ok((jvm, game))
}

fn install_log_configuration(
    client: &Client,
    logging: Option<&Logging>,
    assets: &Path,
    cancelled: &AtomicBool,
) -> Result<Option<String>> {
    let Some(logging) = logging else {
        return Ok(None);
    };
    let path = assets
        .join("log_configs")
        .join(segment(&logging.client.file.id)?);
    download(client, &logging.client.file.download, &path, cancelled)
        .context("Install Minecraft logging configuration")?;
    let path = path.to_string_lossy();
    Ok(Some(expand_values(
        &logging.client.argument,
        &BTreeMap::from([("path", path.as_ref())]),
    )?))
}

/// Owns the game process so that every way out of `run_game` (cancellation,
/// an error while polling, a panic in the relay) stops and reaps it, instead of
/// leaving an orphaned JVM or a zombie behind.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        // Reaps the process; returns the cached status if it was reaped already.
        let _ = self.0.wait();
    }
}

fn run_game(
    mut command: Command,
    log: File,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
    game_state: &impl Fn(GameProcessState),
) -> Result<()> {
    const POLL: Duration = Duration::from_millis(100);
    check_cancelled(cancelled)?;
    let mut child = ChildGuard(command.spawn().context("Start Minecraft Java process")?);
    game_state(GameProcessState::Started);
    let stdout = child.0.stdout.take().context("Open Minecraft stdout")?;
    let stderr = child.0.stderr.take().context("Open Minecraft stderr")?;
    let (tx, rx) = mpsc::sync_channel(256);
    let err_tx = tx.clone();
    // Detached on purpose. A scoped thread would have to be joined before this
    // function could return, and a descendant of the game that keeps the pipes
    // open after the game exits would then block the launcher indefinitely.
    // Both threads end once their pipe closes or the receiver is dropped.
    thread::spawn(move || read_game_output(stdout, |line| tx.send((0, line)).is_ok()));
    thread::spawn(move || read_game_output(stderr, |line| err_tx.send((1, line)).is_ok()));

    // One write syscall per line is wasteful for a chatty game, so lines are
    // buffered and flushed whenever output pauses and when the game ends.
    let mut log = BufWriter::new(log);
    let mut log_error = None;
    let mut parsers = [LogParser::default(), LogParser::default()];
    let mut streams_open = true;
    let mut exited_at: Option<Instant> = None;
    let mut last_poll = Instant::now();
    let status = loop {
        // Dropping `child` on the way out kills and reaps the game.
        if let Err(error) = check_cancelled(cancelled) {
            break Err(error);
        }
        if streams_open {
            match rx.recv_timeout(POLL) {
                Ok((stream, bytes)) => {
                    let line = String::from_utf8_lossy(&bytes);
                    for item in parsers[stream].push_line(&line) {
                        publish_game_output(item, &mut log, &mut log_error, notify);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if let Err(err) = log.flush() {
                        log_error.get_or_insert(err);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => streams_open = false,
            }
        } else {
            thread::sleep(POLL);
        }
        if !streams_open || last_poll.elapsed() >= POLL {
            last_poll = Instant::now();
            if let Some(status) = child.0.try_wait().context("Check on Minecraft")? {
                // The game is gone. Its output normally ends with it; if a stray
                // descendant still holds the pipes, stop waiting after a grace period.
                let exited = *exited_at.get_or_insert_with(|| {
                    game_state(GameProcessState::Exited { success: status.success() });
                    Instant::now()
                });
                if !streams_open || exited.elapsed() >= OUTPUT_DRAIN_GRACE {
                    break Ok(status);
                }
            }
        }
    };
    for item in parsers.iter_mut().filter_map(LogParser::finish) {
        publish_game_output(item, &mut log, &mut log_error, notify);
    }
    if let Err(err) = log.flush() {
        log_error.get_or_insert(err);
    }
    let status = status?;
    ensure!(
        status.success(),
        "Minecraft exited with {status}. See the instance launch log"
    );
    if let Some(err) = log_error {
        return Err(err).context("Write Minecraft launch log");
    }
    Ok(())
}

fn publish_game_output(
    item: LogItem,
    log: &mut impl Write,
    log_error: &mut Option<io::Error>,
    notify: &impl Fn(String),
) {
    let text = match item {
        LogItem::PlainText(text) => text,
        LogItem::Record(record) => {
            let clock = record.timestamp_ms.map(|millis| {
                let seconds = millis.div_euclid(1000).rem_euclid(86_400);
                format!(
                    "{:02}:{:02}:{:02}",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60
                )
            });
            record.formatted(clock.as_deref().unwrap_or_default())
        }
    };
    if let Err(error) = writeln!(log, "{text}") {
        log_error.get_or_insert(error);
    }
    for line in text.split('\n') {
        notify(line.to_owned());
    }
}

/// Relays `reader` line by line. Lines are capped at `MAX_LOG_LINE` bytes (the
/// excess is sent as further lines), so a process that never prints a newline
/// cannot grow this buffer without bound.
fn read_game_output(reader: impl Read, mut sink: impl FnMut(Vec<u8>) -> bool) {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    let mut send = |line: &mut Vec<u8>| {
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        sink(std::mem::take(line))
    };
    loop {
        let chunk = match reader.fill_buf() {
            Ok([]) => break,
            Ok(chunk) => chunk,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        // A full line is split only when more text follows it on the same
        // line; a line of exactly the cap stays one line.
        if line.len() >= MAX_LOG_LINE && chunk[0] != b'\n' && !send(&mut line) {
            return;
        }
        let newline = chunk.iter().position(|&byte| byte == b'\n');
        let available = newline.unwrap_or(chunk.len());
        let copied = available.min(MAX_LOG_LINE - line.len());
        line.extend_from_slice(&chunk[..copied]);
        // A newline is consumed only once the whole line before it was copied.
        let complete = newline.is_some() && copied == available;
        reader.consume(if complete { copied + 1 } else { copied });
        if complete && !send(&mut line) {
            return;
        }
    }
    if !line.is_empty() {
        send(&mut line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "compiles and runs a disposable Java command recorder"]
    fn offline_launch_passes_exact_classpath_and_quick_play_argv() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().join("profile"))?;
        let game_version = "parity-fixture";
        let instance = store.create("Launch Fixture", "", game_version, "grass")?;
        let version_dir = store.root.join("versions").join(game_version);
        let indexes = store.root.join("assets/indexes");
        fs::create_dir_all(&version_dir)?;
        fs::create_dir_all(&indexes)?;

        let asset_index = br#"{"objects":{}}"#;
        let client = b"Disposable client fixture";
        fs::write(indexes.join("fixture-assets.json"), asset_index)?;
        let client_path = version_dir.join(format!("{game_version}.jar"));
        fs::write(&client_path, client)?;
        let artifact = |content: &[u8], name: &str| {
            serde_json::json!({
                "url":format!("https://piston-data.mojang.com/{name}"),
                "sha1":format!("{:x}", Sha1::digest(content)),
                "size":content.len()
            })
        };
        let coordinates = [
            "org.prismfixture:first:1",
            "org.prismfixture:shared:1",
            "org.prismfixture:last:1",
            "org.prismfixture:shared:2",
            "org.prismfixture:tail:1",
        ];
        let mut vanilla = Vec::new();
        let mut overlay = Vec::new();
        let mut fixture_paths = Vec::new();
        for (index, coordinate) in coordinates.iter().enumerate() {
            let maven = MavenCoordinate::parse(coordinate)?;
            let filename = maven.file_name();
            let relative = maven
                .directory_parts()
                .chain([filename.as_str()])
                .collect::<Vec<_>>()
                .join("/");
            let path = store.root.join("libraries").join(&relative);
            if index != 1 {
                fs::create_dir_all(path.parent().unwrap())?;
                fs::write(&path, coordinate)?;
            }
            fixture_paths.push(path);
            let mut download = artifact(coordinate.as_bytes(), &filename);
            if index < 3 {
                download["path"] = relative.into();
                vanilla.push(serde_json::json!({
                    "name": coordinate, "downloads": { "artifact": download }
                }));
            } else {
                download["name"] = (*coordinate).into();
                download["url"] = "https://maven.fabricmc.net/".into();
                overlay.push(download);
            }
        }
        let fabric_version = "0.16.10";
        let profile = store
            .root
            .join("loader-profiles")
            .join(Loader::Fabric.uid())
            .join(game_version)
            .join(format!("{fabric_version}.json"));
        fs::create_dir_all(profile.parent().unwrap())?;
        fs::write(
            profile,
            serde_json::to_vec(&serde_json::json!({
                "inheritsFrom":game_version, "mainClass":"fixture.Minecraft", "libraries":overlay
            }))?,
        )?;
        store.set_loader(&instance, Some((Loader::Fabric.uid(), fabric_version)))?;
        let mut index_download = artifact(asset_index, "fixture-index.json");
        index_download["id"] = "fixture-assets".into();
        let metadata = serde_json::to_vec(&serde_json::json!({
            "id": game_version,
            "type":"release",
            "mainClass":"fixture.Minecraft",
            "javaVersion":{"majorVersion":21},
            "assetIndex":index_download,
            "downloads":{"client":artifact(client, "fixture-client.jar")},
            "libraries":vanilla,
            "arguments":{
                "jvm":["-cp", "${classpath}"],
                "game":[
                    "--username", "${auth_player_name}", "--accessToken", "${auth_access_token}",
                    {"rules":[{"action":"allow","features":{"is_quick_play_singleplayer":true}}], "value":["--quickPlaySingleplayer","${quickPlaySingleplayer}"]},
                    {"rules":[{"action":"allow","features":{"is_quick_play_multiplayer":true}}], "value":["--quickPlayMultiplayer","${quickPlayMultiplayer}"]}
                ]
            }
        }))?;
        fs::write(version_dir.join(format!("{game_version}.json")), &metadata)?;
        fs::write(
            store.root.join("versions/version_manifest_v2.json"),
            serde_json::to_vec(&serde_json::json!({"versions":[{
                "id":game_version, "type":"release",
                "url":"https://piston-meta.mojang.com/fixture-version.json",
                "sha1":format!("{:x}", Sha1::digest(metadata))
            }]}))?,
        )?;

        let source = root.path().join("recorder.rs");
        fs::write(
            &source,
            r#"
use std::io::Write;
fn phase(name: &str) -> std::io::Result<()> {
    writeln!(std::fs::OpenOptions::new().create(true).append(true).open("fixture.phases")?, "{name}")
}

fn main() -> std::io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "-XshowSettings:properties") {
        eprintln!("java.version = 21.0.1\njava.vendor = Prism fixture\nos.arch = x86_64");
        return Ok(());
    }
    if args.first().is_some_and(|arg| arg == "--phase") {
        let label = &args[1];
        if label == "wrapper" {
            phase(label)?;
            if std::path::Path::new(&args[3]).canonicalize()? != std::env::current_exe()?.canonicalize()? {
                return Err(std::io::Error::other("wrapper must forward to fixture"));
            }
            if args[2] != "fixture value with spaces" || std::env::var("INST_NAME").as_deref() != Ok("Launch Fixture") {
                return Err(std::io::Error::other("wrapper argument or environment mismatch"));
            }
            let status = std::process::Command::new(&args[3]).args(&args[4..]).status()?;
            phase("wrapper-exit")?;
            std::process::exit(status.code().unwrap_or(1));
        }
        if args[2] != "fixture value with spaces" || std::env::var("INST_NAME").as_deref() != Ok("Launch Fixture") {
            return Err(std::io::Error::other("hook argument or environment mismatch"));
        }
        phase(label)?;
        if label == "pre-fail" {
            std::process::exit(19);
        }
        return Ok(());
    }
    phase("java")?;
    if std::env::var_os("PRISM_FIXTURE_GAME_FAILURE").is_some() {
        std::process::exit(17);
    }
    let mut output = std::fs::File::create("fixture.argv")?;
    for arg in args {
        output.write_all(arg.as_bytes())?;
        output.write_all(&[0])?;
    }
    println!("<log4j:Event logger=\"fixture\" timestamp=\"3661000\" level=\"WARN\" thread=\"main\">");
    eprintln!("plain stderr");
    println!("<log4j:Message><![CDATA[decoded & intact]]></log4j:Message>");
    println!("</log4j:Event>");
    Ok(())
}
"#,
        )?;
        let java = root
            .path()
            .join(format!("java-recorder{}", std::env::consts::EXE_SUFFIX));
        let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let status = Command::new(compiler)
            .arg(&source)
            .arg("-o")
            .arg(&java)
            .status()?;
        ensure!(
            status.success(),
            "Could not compile the local Java recorder"
        );
        let mut settings = LaunchSettings {
            java: java.to_string_lossy().into_owned(),
            min_mb: 512,
            max_mb: 2048,
            jvm_args: "-Dfixture=yes".into(),
            ignore_java_compatibility: false,
            java_search_root: None,
            autodownload_java: false,
            target: None,
            commands: LaunchCommands {
                pre_load: format!(
                    "\"{}\" --phase pre-load ${{PRISM_FIXTURE_ARG}}",
                    java.display()
                ),
                pre_launch: format!(
                    "\"{}\" --phase pre-launch ${{PRISM_FIXTURE_ARG}}",
                    java.display()
                ),
                wrapper: format!(
                    "\"{}\" --phase wrapper ${{PRISM_FIXTURE_ARG}}",
                    java.display()
                ),
                post_exit: format!(
                    "\"{}\" --phase post-exit ${{PRISM_FIXTURE_ARG}}",
                    java.display()
                ),
            },
            environment: BTreeMap::from([(
                "PRISM_FIXTURE_ARG".into(),
                "fixture value with spaces".into(),
            )]),
            demo: false,
            window_size: Some((864, 486)),
            window_maximized: false,
        };
        let session = Session {
            username: "Fixture".into(),
            uuid: "123456781234423482341234567890ab".into(),
        };
        let expected = [0, 3, 2, 4]
            .into_iter()
            .map(|index| fixture_paths[index].canonicalize())
            .chain([client_path.canonicalize()])
            .collect::<io::Result<Vec<_>>>()?;
        let classpath = std::env::join_paths(expected)?;
        let phases = instance.game_dir().join("fixture.phases");
        let run = |settings: &LaunchSettings| {
            launch(
                &store.root,
                &instance,
                settings,
                &session,
                &AtomicBool::new(false),
                |_| {},
            )
        };
        for (target, flag, value) in [
            (
                LaunchTarget::World("A world with spaces".into()),
                "--quickPlaySingleplayer",
                "A world with spaces",
            ),
            (
                LaunchTarget::Server("example.invalid:25566".into()),
                "--quickPlayMultiplayer",
                "example.invalid:25566",
            ),
        ] {
            fs::write(&phases, [])?;
            settings.target = Some(target);
            settings.demo = flag == "--quickPlaySingleplayer";
            run(&settings)?;
            assert_eq!(
                fs::read_to_string(&phases)?,
                "pre-load\npre-launch\nwrapper\njava\nwrapper-exit\npost-exit\n"
            );
            let invocation = fs::read(instance.game_dir().join("fixture.argv"))?;
            let actual: Vec<_> = std::str::from_utf8(&invocation)?
                .split_terminator('\0')
                .collect();
            let mut expected = vec![
                "-Dfixture=yes",
                "-Xms512m",
                "-Xmx2048m",
                "-cp",
                classpath.to_str().unwrap(),
                "fixture.Minecraft",
                "--username",
                "Fixture",
                "--accessToken",
                "0",
            ];
            if settings.demo {
                expected.push("--demo");
            }
            expected.extend(["--width", "864", "--height", "486", flag, value]);
            assert_eq!(actual, expected);
            let log = fs::read_to_string(instance.path.join("prism-rust-launch.log"))?;
            assert!(log.lines().any(|line| line == "plain stderr"));
            assert!(
                log.lines()
                    .any(|line| line == "[01:01:01] [main/WARN] [fixture]: decoded & intact")
            );
        }
        fs::write(&phases, [])?;
        settings
            .environment
            .insert("PRISM_FIXTURE_GAME_FAILURE".into(), "1".into());
        assert!(
            run(&settings)
                .unwrap_err()
                .to_string()
                .contains("Minecraft exited")
        );
        assert_eq!(
            fs::read_to_string(&phases)?,
            "pre-load\npre-launch\nwrapper\njava\nwrapper-exit\n"
        );

        fs::write(&phases, [])?;
        settings.commands.pre_launch = format!(
            "\"{}\" --phase pre-fail ${{PRISM_FIXTURE_ARG}}",
            java.display()
        );
        assert!(
            run(&settings)
                .unwrap_err()
                .to_string()
                .contains("Pre-Launch command failed")
        );
        assert_eq!(fs::read_to_string(&phases)?, "pre-load\npre-fail\n");
        Ok(())
    }

    #[test]
    fn launch_manifest_reuses_fresh_and_offline_version_lists() -> Result<()> {
        let root = tempfile::tempdir()?;
        let document = br#"{"versions":[{"id":"fixture","type":"release","url":"https://piston-meta.mojang.com/fixture.json","sha1":"0123456789012345678901234567890123456789"}]}"#;
        let manifest = launch_manifest(root.path(), "fixture", || {
            Ok(serde_json::from_slice(document)?)
        })?;
        assert_eq!(manifest.versions[0].id, "fixture");
        let fresh = launch_manifest(root.path(), "fixture", || panic!("Use the fresh cache"))?;
        assert_eq!(fresh.versions[0].sha1, manifest.versions[0].sha1);

        let path = root.path().join("versions/version_manifest_v2.json");
        let file = File::options().write(true).open(path)?;
        file.set_times(fs::FileTimes::new().set_modified(
            std::time::SystemTime::now() - MANIFEST_FRESHNESS - Duration::from_secs(10),
        ))?;
        let offline = launch_manifest(root.path(), "fixture", || bail!("Offline"))?;
        assert_eq!(offline.versions[0].sha1, manifest.versions[0].sha1);
        assert!(launch_manifest(root.path(), "missing", || bail!("Offline")).is_err());
        Ok(())
    }

    #[test]
    fn quick_play_uses_version_features_and_preserves_target_arguments() -> Result<()> {
        let arguments: Arguments = serde_json::from_value(serde_json::json!({
            "game": [
                {"rules":[{"action":"allow","features":{"is_quick_play_singleplayer":true}}],
                 "value":["--quickPlaySingleplayer","${quickPlaySingleplayer}"]},
                {"rules":[{"action":"allow","features":{"is_quick_play_multiplayer":true}}],
                 "value":["--quickPlayMultiplayer","${quickPlayMultiplayer}"]}
            ]
        }))?;
        let platform = Platform {
            name: "windows",
            arch: "x86_64".into(),
            version: "11".into(),
        };
        let mut args = Vec::new();
        append_target_arguments(
            &mut args,
            None,
            &platform,
            &ResolvedLaunchTarget::World("One World"),
        )?;
        assert!(args.is_empty());
        append_target_arguments(
            &mut args,
            Some(&arguments),
            &platform,
            &ResolvedLaunchTarget::World("One World"),
        )?;
        assert_eq!(args, ["--quickPlaySingleplayer", "One World"]);

        args.clear();
        append_target_arguments(
            &mut args,
            None,
            &platform,
            &ResolvedLaunchTarget::Server { address: "localhost".into(), port: 25566 },
        )?;
        assert_eq!(args, ["--server", "localhost", "--port", "25566"]);

        args.clear();
        append_target_arguments(
            &mut args,
            Some(&arguments),
            &platform,
            &ResolvedLaunchTarget::Server { address: "::1".into(), port: 25566 },
        )?;
        assert_eq!(args, ["--quickPlayMultiplayer", "[::1]:25566"]);

        assert_eq!(server_address("server.test"), ("server.test", 25565));
        assert_eq!(
            server_address("server.test:invalid"),
            ("server.test", 25565)
        );
        assert_eq!(server_address("2001:db8::1"), ("2001:db8::1", 25565));
        Ok(())
    }

    #[test]
    fn resolves_default_port_server_targets_and_preserves_fallback() -> Result<()> {
        let cancelled = AtomicBool::new(false);
        for input in ["play.fixture.invalid", "play.fixture.invalid:25565", "play.fixture.invalid:bad"] {
            let target = LaunchTarget::Server(input.into());
            let resolved = resolve_launch_target(&target, &cancelled, &|_| {}, |query, _| {
                assert_eq!(query, "_minecraft._tcp.play.fixture.invalid");
                Ok(Some(("edge.fixture.invalid".into(), 24444)))
            })?;
            assert_eq!(resolved, ResolvedLaunchTarget::Server {
                address: "edge.fixture.invalid".into(), port: 24444,
            });
        }
        let target = LaunchTarget::Server("play.fixture.invalid".into());
        for outcome in [Ok(None), Err(anyhow::anyhow!("fixture resolver failure"))] {
            let resolved = resolve_launch_target(&target, &cancelled, &|_| {}, |_, _| outcome)?;
            assert_eq!(resolved, ResolvedLaunchTarget::Server {
                address: "play.fixture.invalid".into(), port: DEFAULT_MINECRAFT_PORT,
            });
        }
        assert!(resolve_launch_target(&target, &cancelled, &|_| {}, |_, cancel| {
            cancel.store(true, Ordering::Relaxed);
            Ok(Some(("edge.fixture.invalid".into(), 24444)))
        }).is_err());
        Ok(())
    }

    #[test]
    fn world_ip_and_nondefault_port_targets_skip_dns() -> Result<()> {
        let cancelled = AtomicBool::new(false);
        for target in [
            LaunchTarget::World("One World".into()),
            LaunchTarget::Server("play.fixture.invalid:25566".into()),
            LaunchTarget::Server("[::1]:25565".into()),
        ] {
            resolve_launch_target(&target, &cancelled, &|_| {}, |_, _| panic!("unexpected DNS lookup"))?;
        }
        Ok(())
    }

    #[test]
    fn java_major_mismatch_requires_an_explicit_override() -> Result<()> {
        assert!(java_compatibility_warning(8, 21, false).is_err());
        assert_eq!(java_compatibility_warning(21, 21, false)?, None);
        let warning = java_compatibility_warning(8, 21, true)?.unwrap();
        assert!(warning.contains("expects Java 21"));
        assert!(warning.contains("Continuing with Java 8"));
        Ok(())
    }

    #[test]
    fn launch_accepts_offline_identity_without_online_credentials() {
        let instance = Instance {
            id: "test".into(),
            name: "Test".into(),
            group: String::new(),
            version: "1.20.1".into(),
            icon: String::new(),
            path: PathBuf::new(),
            total_time_played: 0,
            last_time_played: 0,
            last_launch_time: 0,
        };
        let settings = LaunchSettings {
            java: String::new(),
            min_mb: 512,
            max_mb: 2048,
            jvm_args: String::new(),
            ignore_java_compatibility: false,
            java_search_root: None,
            autodownload_java: false,
            target: None,
            commands: LaunchCommands::default(),
            environment: BTreeMap::new(),
            demo: false,
            window_size: None,
            window_maximized: false,
        };
        let mut session = Session {
            username: "OfflinePlayer".into(),
            uuid: "123456781234423482341234567890ab".into(),
        };
        // Cancellation stops the launch before filesystem, Java, or network access.
        let cancelled = AtomicBool::new(true);
        let error = |session: &Session| {
            launch(
                Path::new("."),
                &instance,
                &settings,
                session,
                &cancelled,
                |_| {},
            )
            .unwrap_err()
            .to_string()
        };
        assert_eq!(error(&session), "Launch was canceled");
        session.username = " ".into();
        assert_eq!(error(&session), "Add an offline account before launching");
        session.username = "OfflinePlayer".into();
        session.uuid.clear();
        assert_eq!(error(&session), "Add an offline account before launching");
    }

    #[test]
    fn rules_use_last_applicable_action_and_skip_unset_features() {
        let rules: Vec<Rule> = serde_json::from_str(
            r#"[
            {"action":"allow"},
            {"action":"disallow","os":{"name":"osx","version":"^27\\."}},
            {"action":"allow","features":{"is_demo_user":true}}
        ]"#,
        )
        .unwrap();
        let platform = Platform {
            name: "osx",
            arch: "aarch64".into(),
            version: "27.2".into(),
        };
        assert!(!allowed(Some(&rules), &platform).unwrap());
        assert!(allowed(None, &platform).unwrap());
    }

    #[test]
    fn keeps_substituted_paths_and_values_in_one_argument() {
        let values = BTreeMap::from([("path", "path with spaces/${literal}")]);
        assert_eq!(
            expand_values("-Dasset=${path}", &values).unwrap(),
            "-Dasset=path with spaces/${literal}"
        );
        assert!(expand_values("${unknown}", &values).is_err());
    }

    #[test]
    fn rejects_download_paths_outside_the_cache() {
        assert!(relative("org/lwjgl/example.jar").is_ok());
        for invalid in ["/tmp/file", "org/../file", "C:/file", "a\\..\\file"] {
            assert!(relative(invalid).is_err());
        }
    }

    #[test]
    fn integrity_copy_rejects_oversize_content_and_cancellation() {
        let cancelled = AtomicBool::new(false);
        let (length, hash) = copy_hash(&mut &b"abc"[..], &mut io::sink(), 3, &cancelled).unwrap();
        assert_eq!(length, 3);
        assert_eq!(hash, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert!(copy_hash(&mut &b"abc"[..], &mut io::sink(), 2, &cancelled).is_err());
        cancelled.store(true, Ordering::Relaxed);
        assert!(copy_hash(&mut &b"abc"[..], &mut io::sink(), 3, &cancelled).is_err());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn relays_both_child_streams_without_redacting_offline_tokens() {
        #[cfg(unix)]
        let mut command = Command::new("/bin/sh");
        #[cfg(unix)]
        command
            .args([
                "-c",
                "printf 'Minecraft 1.20.1 uses 2048 MB\n'; printf 'stderr\n' >&2",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        let mut command = Command::new("cmd");
        #[cfg(windows)]
        command
            .args([
                "/D",
                "/C",
                "echo Minecraft 1.20.1 uses 2048 MB&echo stderr>&2",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let temporary = NamedTempFile::new().unwrap();
        let log = temporary.reopen().unwrap();
        let received = std::cell::RefCell::new(Vec::new());
        let states = std::cell::RefCell::new(Vec::new());
        run_game(
            command,
            log,
            &AtomicBool::new(false),
            &|line| received.borrow_mut().push(line),
            &|state| states.borrow_mut().push(state),
        )
        .unwrap();
        assert_eq!(
            states.into_inner(),
            [
                GameProcessState::Started,
                GameProcessState::Exited { success: true },
            ],
        );
        let mut lines = received.into_inner();
        lines.sort_unstable();
        assert_eq!(lines, ["Minecraft 1.20.1 uses 2048 MB", "stderr"]);
        let persisted = fs::read_to_string(temporary.path()).unwrap();
        assert!(persisted.contains("Minecraft 1.20.1 uses 2048 MB"));
        assert!(!persisted.contains("[redacted]"));
    }

    #[test]
    #[ignore = "requires access to Mojang's public CDN"]
    fn decodes_official_release_and_legacy_version_metadata() {
        let client = download_client().unwrap();
        let manifest = fetch_manifest(&client).unwrap();
        let release = manifest
            .versions
            .iter()
            .find(|entry| entry.kind == "release")
            .unwrap();
        let cache = TempDir::new().unwrap();
        let cancelled = AtomicBool::new(false);
        for id in [release.id.as_str(), "1.20.1", "1.12.2", "b1.7.3"] {
            let details = version_details(&client, cache.path(), id, &cancelled).unwrap();
            assert_eq!(details.id, id);
            assert!(!details.libraries.is_empty());
        }
    }

    #[test]
    #[ignore = "requires access to Fabric and Quilt's metadata and Maven APIs"]
    fn installs_verified_libraries_from_fabric_and_quilt_profiles() {
        let client = download_client().unwrap();
        let platform = Platform {
            name: "osx",
            arch: "aarch64".into(),
            version: "27.2".into(),
        };
        let cancelled = AtomicBool::new(false);
        let game = "1.21.1";
        for (loader, uid) in [
            (Loader::Fabric, "net.fabricmc.fabric-loader"),
            (Loader::Quilt, "org.quiltmc.quilt-loader"),
        ] {
            let available = loader_versions(uid, game).unwrap();
            let cache = TempDir::new().unwrap();
            let profile = read_loader_profile(
                &client,
                cache.path(),
                loader,
                game,
                &available[0],
                &cancelled,
            )
            .unwrap();
            let libraries = select_libraries(&[], Some(&profile), None, &platform).unwrap();
            let paths = install_libraries(
                &client,
                libraries,
                &platform,
                cache.path(),
                cache.path(),
                &cancelled,
            )
            .unwrap();
            assert!(!paths.is_empty());
            for path in paths {
                assert!(ZipArchive::new(File::open(path).unwrap()).is_ok());
            }
        }
    }

    #[test]
    fn server_port_out_of_range_falls_back_instead_of_wrapping() {
        // 70000 as u16 would silently become 4464.
        assert_eq!(server_address("server.test:70000"), ("server.test", 25565));
        assert_eq!(server_address("server.test:0"), ("server.test", 25565));
        assert_eq!(server_address("server.test:65535"), ("server.test", 65535));
        assert_eq!(server_address("[::1]:70000"), ("::1", 25565));
    }

    fn relayed(input: &[u8]) -> Vec<Vec<u8>> {
        let (tx, rx) = mpsc::sync_channel(1024);
        read_game_output(input, |line| tx.send(line).is_ok());
        rx.try_iter().collect()
    }

    #[test]
    fn output_relay_splits_lines_and_bounds_their_length() {
        assert_eq!(
            relayed(b"one\r\ntwo\n\nthree"),
            [&b"one"[..], b"two", b"", b"three"]
        );
        assert!(relayed(b"").is_empty());

        // No newline at all: memory stays bounded and no byte is lost.
        let long = vec![b'x'; MAX_LOG_LINE * 2 + 5];
        let lines = relayed(&long);
        assert_eq!(
            lines.iter().map(Vec::len).collect::<Vec<_>>(),
            [MAX_LOG_LINE, MAX_LOG_LINE, 5]
        );

        // A line of exactly the cap is one line, not one line plus an empty one.
        let mut exact = vec![b'y'; MAX_LOG_LINE];
        exact.extend_from_slice(b"\nnext\n");
        let lines = relayed(&exact);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].len(), MAX_LOG_LINE);
        assert_eq!(lines[1], b"next");
    }

    #[test]
    fn output_relay_stops_when_the_receiver_is_gone() {
        let (tx, rx) = mpsc::sync_channel(1);
        drop(rx);
        // Must return rather than block or spin.
        read_game_output(&b"a\nb\nc\n"[..], |line| tx.send(line).is_ok());
    }

    #[test]
    fn json_files_are_read_through_a_size_cap() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("data.json");
        fs::write(&path, br#"{"components":[]}"#)?;
        assert!(
            read_json_file::<Components>(&path, 1024)?
                .components
                .is_empty()
        );
        assert!(read_json_file::<Components>(&path, 4).is_err());
        assert!(read_json_file::<Components>(&dir.path().join("missing.json"), 1024).is_err());
        Ok(())
    }

    #[test]
    fn manifest_with_a_future_timestamp_still_serves_as_the_offline_fallback() -> Result<()> {
        let root = tempfile::tempdir()?;
        let document = br#"{"versions":[{"id":"fixture","type":"release","url":"https://piston-meta.mojang.com/fixture.json","sha1":"0123456789012345678901234567890123456789"}]}"#;
        launch_manifest(root.path(), "fixture", || {
            Ok(serde_json::from_slice(document)?)
        })?;
        let path = root.path().join("versions/version_manifest_v2.json");
        File::options().write(true).open(path)?.set_times(
            fs::FileTimes::new()
                .set_modified(std::time::SystemTime::now() + Duration::from_secs(3600)),
        )?;
        let offline = launch_manifest(root.path(), "fixture", || bail!("Offline"))?;
        assert_eq!(offline.versions[0].id, "fixture");
        Ok(())
    }

    #[test]
    fn cached_assets_are_trusted_by_size_without_touching_the_network() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let content = b"asset";
        let hash = format!("{:x}", Sha1::digest(content));
        let path = dir.path().join(&hash[..2]).join(&hash);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, content)?;
        let object = AssetObject {
            hash,
            size: content.len() as u64,
        };
        // A cache hit never issues a request, so no network is needed.
        install_asset_object(
            &download_client()?,
            dir.path(),
            &object,
            &AtomicBool::new(false),
        )?;
        assert!(has_size(&path, 5));
        assert!(!has_size(&path, 6));
        assert!(!has_size(dir.path(), 0));
        Ok(())
    }

    #[test]
    fn checksum_sidecar_sits_next_to_the_jar() {
        assert_eq!(
            checksum_sidecar(Path::new("libs/a/b/c-1.0.jar")),
            Path::new("libs/a/b/c-1.0.jar.sha1")
        );
    }

    #[cfg(unix)]
    #[test]
    fn game_that_leaves_a_pipe_holder_behind_does_not_hang_the_launcher() {
        // `sleep` is a stray descendant that inherits both pipes and outlives
        // the shell, so the output streams stay open after the game exited.
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "sleep 8 & echo done"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let log = NamedTempFile::new().unwrap().reopen().unwrap();
        let started = Instant::now();
        run_game(command, log, &AtomicBool::new(false), &|_| {}, &|_| {}).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "run_game waited for the stray process: {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn cancelling_stops_and_reaps_the_game() {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "echo started; sleep 30"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let log = NamedTempFile::new().unwrap().reopen().unwrap();
        let cancelled = AtomicBool::new(false);
        let started = Instant::now();
        let error = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(300));
                cancelled.store(true, Ordering::Relaxed);
            });
            run_game(command, log, &cancelled, &|_| {}, &|_| {}).unwrap_err()
        });
        assert_eq!(error.to_string(), "Launch was canceled");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn failing_game_reports_its_exit_status_and_flushes_the_log() {
        #[cfg(unix)]
        let mut command = Command::new("/bin/sh");
        #[cfg(unix)]
        command.args(["-c", "echo crash-report; exit 3"]);
        #[cfg(windows)]
        let mut command = Command::new("cmd");
        #[cfg(windows)]
        command.args(["/D", "/C", "echo crash-report&exit /B 3"]);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let temporary = NamedTempFile::new().unwrap();
        let log = temporary.reopen().unwrap();
        let states = std::cell::RefCell::new(Vec::new());
        let error = run_game(
            command,
            log,
            &AtomicBool::new(false),
            &|_| {},
            &|state| states.borrow_mut().push(state),
        )
        .unwrap_err();
        assert_eq!(
            states.into_inner(),
            [
                GameProcessState::Started,
                GameProcessState::Exited { success: false },
            ],
        );
        assert!(error.to_string().contains("exited with"), "{error}");
        assert_eq!(
            fs::read_to_string(temporary.path()).unwrap(),
            "crash-report\n"
        );
    }

    #[test]
    fn test_fabric_loader_sorting() {
        let mut entries = vec![
            LoaderVersionEntry {
                loader: LoaderVersion {
                    version: "0.10.6+build.214".into(),
                    build: 214,
                    stable: Some(true),
                },
            },
            LoaderVersionEntry {
                loader: LoaderVersion {
                    version: "0.16.10".into(),
                    build: 50,
                    stable: Some(true),
                },
            },
            LoaderVersionEntry {
                loader: LoaderVersion {
                    version: "0.20.1".into(),
                    build: 1,
                    stable: Some(true),
                },
            },
            LoaderVersionEntry {
                loader: LoaderVersion {
                    version: "0.21.0-beta.1".into(),
                    build: 10,
                    stable: Some(false),
                },
            },
        ];

        sort_loader_version_entries(&mut entries);

        let versions: Vec<_> = entries.into_iter().map(|e| e.loader.version).collect();
        // Stable versions first, newest semver first:
        // 0.20.1 > 0.16.10 > 0.10.6+build.214, followed by unstable beta
        assert_eq!(
            versions,
            vec!["0.20.1", "0.16.10", "0.10.6+build.214", "0.21.0-beta.1"]
        );
    }

    #[test]
    fn test_neoforge_and_forge_parsers() {
        let sample_xml = r#"
            <metadata>
              <versioning>
                <versions>
                  <version>26.3.0.115</version>
                  <version>26.3.0.117</version>
                  <version>26.3.0.116</version>
                  <version>21.1.180</version>
                  <version>47.1.2</version>
                </versions>
              </versioning>
            </metadata>
        "#;
        let parsed = parse_maven_metadata_versions(sample_xml);
        assert_eq!(
            parsed,
            vec!["26.3.0.115", "26.3.0.117", "26.3.0.116", "21.1.180", "47.1.2"]
        );

        assert!(neoforge_version_matches("26.3.0.117", "26.3"));
        assert!(!neoforge_version_matches("21.1.180", "26.3"));
        assert!(neoforge_version_matches("21.1.180", "1.21.1"));
        assert!(neoforge_version_matches("47.1.2", "1.20.1"));

        // Forge filtering and recommended prioritization
        let forge_xml_versions = vec![
            "26.3-66.1.5".to_string(),
            "26.3-66.1.9".to_string(),
            "26.3-66.1.8".to_string(),
            "1.20.1-47.4.29".to_string(),
        ];
        let filtered = filter_forge_versions(&forge_xml_versions, "26.3", Some("66.1.8"));
        // 66.1.8 recommended first, followed by semver descending (66.1.9, 66.1.5)
        assert_eq!(filtered, vec!["66.1.8", "66.1.9", "66.1.5"]);
    }

    #[test]
    fn test_liteloader_manifest_parsing() {
        let json = r#"{
            "versions": {
                "1.12.2": {
                    "snapshots": {
                        "com.mumfrey:liteloader": {
                            "hash1": { "version": "1.12.2-SNAPSHOT" },
                            "latest": { "version": "1.12.2-SNAPSHOT" }
                        }
                    }
                }
            }
        }"#;
        let manifest: LiteLoaderManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.versions.contains_key("1.12.2"));
        assert!(!manifest.versions.contains_key("26.3"));
    }

    #[test]
    fn loader_version_details_extracts_metadata_and_enriches_from_meta() {
        // Fabric / Quilt direct entries: stable -> release & recommended on newest stable
        let fabric_entries = vec![
            LoaderVersionEntry {
                loader: LoaderVersion {
                    version: "0.21.0-beta.1".into(),
                    build: 10,
                    stable: Some(false),
                },
            },
            LoaderVersionEntry {
                loader: LoaderVersion {
                    version: "0.16.10".into(),
                    build: 2,
                    stable: Some(true),
                },
            },
            LoaderVersionEntry {
                loader: LoaderVersion {
                    version: "0.20.1".into(),
                    build: 1,
                    stable: Some(true),
                },
            },
        ];
        let fabric_info = direct_loader_infos_from_entries(fabric_entries);
        assert_eq!(fabric_info.len(), 3);
        assert_eq!(fabric_info[0].version, "0.20.1");
        assert_eq!(fabric_info[0].kind, "release");
        assert!(fabric_info[0].recommended);
        assert_eq!(fabric_info[1].version, "0.16.10");
        assert!(!fabric_info[1].recommended);
        assert_eq!(fabric_info[2].version, "0.21.0-beta.1");
        assert_eq!(fabric_info[2].kind, "beta");

        // LiteLoader manifest extracts timestamp -> ISO date & stream -> kind
        let ll_json = r#"{
            "versions": {
                "1.12.2": {
                    "snapshots": {
                        "com.mumfrey:liteloader": {
                            "hash1": {
                                "version": "1.12.2-SNAPSHOT",
                                "timestamp": "1511880271",
                                "stream": "SNAPSHOT"
                            }
                        }
                    }
                }
            }
        }"#;
        let ll_manifest: LiteLoaderManifest = serde_json::from_str(ll_json).unwrap();
        let ll_infos = liteloader_infos_from_manifest(&ll_manifest, "1.12.2");
        assert_eq!(ll_infos.len(), 1);
        assert_eq!(ll_infos[0].version, "1.12.2-SNAPSHOT");
        assert_eq!(ll_infos[0].kind, "snapshot");
        assert!(ll_infos[0].release_time.starts_with("2017-11-28"));

        // Meta enrichment populates release_time, kind, and promoted recommended without dropping direct builds
        let direct = vec![
            LoaderVersionInfo {
                version: "26.3.0.117".into(),
                release_time: String::new(),
                kind: String::new(),
                recommended: false,
            },
            LoaderVersionInfo {
                version: "26.3.0.116".into(),
                release_time: String::new(),
                kind: String::new(),
                recommended: false,
            },
        ];
        let meta = vec![crate::meta::MetaVersionEntry {
            version: "26.3.0.116".into(),
            recommended: true,
            release_time: Some("2026-09-16T08:00:00+00:00".into()),
            kind: "release".into(),
            requires: Vec::new(),
            sha256: None,
        }];
        let merged = enrich_loader_versions_with_meta(direct, &meta);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].version, "26.3.0.116");
        assert!(merged[0].recommended);
        assert_eq!(merged[0].release_time, "2026-09-16T08:00:00+00:00");
        assert_eq!(merged[0].kind, "release");
        assert_eq!(merged[1].version, "26.3.0.117");
    }
}
