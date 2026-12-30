use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::forge::ForgeLoader;

use super::assets_libs::segment;
use super::custom_commands::LaunchCommands;

#[derive(Clone, Deserialize, Serialize)]
pub struct Version {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub(super) url: String,
    #[serde(default)]
    pub(super) sha1: String,
    #[serde(default, rename = "releaseTime")]
    pub release_time: String,
}

#[derive(Clone)]
pub struct LaunchSettings {
    pub java: String,
    pub(crate) instance_java_override: bool,
    pub min_mb: u32,
    pub max_mb: u32,
    pub jvm_args: String,
    pub(crate) ignore_java_compatibility: bool,
    pub(crate) java_search_root: Option<PathBuf>,
    pub(crate) autodownload_java: bool,
    pub(crate) autodiscover_java: bool,
    pub(crate) pinned_java_paths: BTreeMap<u32, String>,
    pub(crate) download_workers: usize,
    pub(crate) target: Option<LaunchTarget>,
    pub(crate) commands: LaunchCommands,
    pub(crate) environment: BTreeMap<String, String>,
    pub(crate) demo: bool,
    pub(crate) cache_only: bool,
    pub(crate) window_size: Option<(u32, u32)>,
    pub(crate) window_maximized: bool,
    pub(crate) window_icon: Option<image::RgbaImage>,
    pub(crate) online_fixes: bool,
    pub(crate) native_glfw: Option<PathBuf>,
    pub(crate) native_openal: Option<PathBuf>,
    pub(crate) native_sdl: Option<PathBuf>,
    pub(crate) use_discrete_gpu: bool,
    pub(crate) use_zink: bool,
    pub(crate) enable_mangohud: bool,
    pub(crate) enable_feral_gamemode: bool,
    pub(crate) profiler: Option<super::profiler::Profiler>,
}

impl Default for LaunchSettings {
    fn default() -> Self {
        Self {
            java: String::new(),
            instance_java_override: false,
            min_mb: 0,
            max_mb: 0,
            jvm_args: String::new(),
            ignore_java_compatibility: false,
            java_search_root: None,
            autodownload_java: false,
            autodiscover_java: true,
            pinned_java_paths: BTreeMap::new(),
            download_workers: crate::system::http::DEFAULT_DOWNLOAD_WORKERS,
            target: None,
            commands: LaunchCommands::default(),
            environment: BTreeMap::new(),
            demo: false,
            cache_only: false,
            window_size: None,
            window_maximized: false,
            window_icon: None,
            online_fixes: false,
            native_glfw: None,
            native_openal: None,
            native_sdl: None,
            use_discrete_gpu: false,
            use_zink: false,
            enable_mangohud: false,
            enable_feral_gamemode: false,
            profiler: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LaunchTarget {
    Server(String),
    World(String),
}

#[cfg_attr(test, derive(Debug, Eq, PartialEq))]
pub(super) enum ResolvedLaunchTarget<'a> {
    Server { address: Cow<'a, str>, port: u16 },
    World(&'a str),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchSkin {
    pub skin_png: Vec<u8>,
    pub skin_sha256: String,
    pub slim: bool,
    pub cape_png: Option<Vec<u8>>,
    pub cape_sha256: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    pub username: String,
    pub uuid: String,
    pub skin: Option<LaunchSkin>,
    pub access_token: String,
    pub session: String,
    pub user_type: String,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            username: String::new(),
            uuid: String::new(),
            skin: None,
            access_token: "0".into(),
            session: "-".into(),
            user_type: "legacy".into(),
        }
    }
}

impl Session {
    pub fn is_online(&self) -> bool {
        let token = self.access_token.trim();
        !token.is_empty() && token != "0" && self.user_type == "msa"
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct VersionManifest {
    pub(super) versions: Vec<Version>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct VersionDetails {
    pub(super) id: String,
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) main_class: String,
    pub(super) java_version: Option<JavaVersion>,
    pub(super) asset_index: AssetIndexDownload,
    pub(super) downloads: GameDownloads,
    #[serde(default)]
    pub(super) libraries: Vec<Library>,
    pub(super) arguments: Option<Arguments>,
    pub(super) minecraft_arguments: Option<String>,
    pub(super) logging: Option<Logging>,
    #[serde(skip)]
    pub(super) prism: PrismLaunchMetadata,
}

#[derive(Default)]
pub(super) struct PrismLaunchMetadata {
    pub(super) extras: serde_json::Map<String, serde_json::Value>,
    pub(super) loader: Option<LoaderProfile>,
    pub(super) resolved: bool,
    pub(super) lwjgl: Option<(super::runtime_libraries::RuntimeKind, String)>,
    pub(super) applet_class: Option<String>,
    pub(super) java_majors: Vec<u32>,
    pub(super) jvm_args: Vec<String>,
    pub(super) traits: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct JavaVersion {
    pub(super) major_version: u32,
    pub(super) component: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct AssetIndexDownload {
    pub(super) id: String,
    #[serde(flatten)]
    pub(super) file: Download,
}

#[derive(Deserialize)]
pub(super) struct GameDownloads {
    pub(super) client: Download,
}

#[derive(Deserialize)]
pub(super) struct Download {
    pub(super) sha1: String,
    pub(super) size: u64,
    pub(super) url: String,
}

#[derive(Deserialize)]
pub(super) struct Library {
    pub(super) name: String,
    pub(super) downloads: LibraryDownloads,
    pub(super) rules: Option<Vec<Rule>>,
    #[serde(default)]
    pub(super) natives: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) extract: Extract,
}

impl Library {
    /// Prism metadata can omit Mojang's download paths.
    pub(super) fn fill_missing_download_paths(&mut self) -> Result<()> {
        let coordinate = MavenCoordinate::parse(&self.name)?;
        let directory = coordinate.directory_parts().collect::<Vec<_>>().join("/");
        if let Some(artifact) = &mut self.downloads.artifact
            && artifact.path.is_empty()
        {
            artifact.path = format!("{directory}/{}", coordinate.file_name());
        }
        for (classifier, download) in &mut self.downloads.classifiers {
            if download.path.is_empty() {
                let native_name = format!(
                    "{}:{}:{}:{classifier}@{}", coordinate.group, coordinate.artifact, coordinate.version, coordinate.extension,
                );
                let native = MavenCoordinate::parse(&native_name)?;
                download.path = format!("{directory}/{}", native.file_name());
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
pub(super) struct LibraryDownloads {
    pub(super) artifact: Option<LibraryDownload>,
    #[serde(default)]
    pub(super) classifiers: BTreeMap<String, LibraryDownload>,
}

#[derive(Deserialize)]
pub(super) struct LibraryDownload {
    #[serde(default)]
    pub(super) path: String,
    #[serde(flatten)]
    pub(super) file: Download,
}

#[derive(Default, Deserialize)]
pub(super) struct Extract {
    #[serde(default)]
    pub(super) exclude: Vec<String>,
}

#[derive(Default, Deserialize)]
pub(super) struct Arguments {
    #[serde(default)]
    pub(super) jvm: Vec<Argument>,
    #[serde(default)]
    pub(super) game: Vec<Argument>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Argument {
    Simple(String),
    Conditional {
        rules: Vec<Rule>,
        value: ArgumentValue,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum ArgumentValue {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
pub(super) struct Rule {
    pub(super) action: RuleAction,
    pub(super) os: Option<OsRule>,
    #[serde(default)]
    pub(super) features: BTreeMap<String, bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum RuleAction {
    Allow,
    Disallow,
}

#[derive(Deserialize)]
pub(super) struct OsRule {
    pub(super) name: Option<String>,
    pub(super) arch: Option<String>,
    pub(super) version: Option<String>,
}

pub(super) struct Platform {
    pub(super) name: &'static str,
    pub(super) arch: String,
    pub(super) version: String,
}

#[derive(Deserialize)]
pub(super) struct Logging {
    pub(super) client: LogConfiguration,
}

#[derive(Deserialize)]
pub(super) struct LogConfiguration {
    pub(super) argument: String,
    pub(super) file: LogFile,
}

#[derive(Deserialize)]
pub(super) struct LogFile {
    pub(super) id: String,
    #[serde(flatten)]
    pub(super) download: Download,
}

#[derive(Deserialize)]
pub(super) struct AssetIndex {
    pub(super) objects: BTreeMap<String, AssetObject>,
    #[serde(default, rename = "virtual")]
    pub(super) virtual_assets: bool,
    #[serde(default)]
    pub(super) map_to_resources: bool,
}

#[derive(Deserialize)]
pub(super) struct AssetObject {
    pub(super) hash: String,
    pub(super) size: u64,
}

#[derive(Deserialize)]
pub(super) struct Components {
    pub(super) components: Vec<Component>,
}

#[derive(Deserialize)]
pub(super) struct Component {
    pub(super) uid: String,
    pub(super) version: Option<String>,
    #[serde(rename = "cachedVersion")]
    pub(super) cached_version: Option<String>,
    #[serde(default)]
    pub(super) disabled: bool,
}

pub(super) struct LaunchComponents {
    pub(super) loader: Option<(MinecraftLoader, String)>,
    pub(super) lite_loader: Option<LiteLoaderSelection>,
    pub(super) runtime_libraries: Vec<super::runtime_libraries::RuntimeSelection>,
    pub(super) extra_jvm_args: Vec<String>,
    pub(super) agents: Vec<crate::instances::components::PatchAgent>,
    pub(super) patch_overrides: crate::instances::components::ComponentPatchOverrides,
}

pub(super) struct LiteLoaderSelection {
    pub(super) version: String,
    pub(super) local: bool,
}

#[derive(Clone, Copy)]
pub(super) enum MinecraftLoader {
    Fabric,
    Quilt,
    Forge,
    NeoForge,
    LiteLoader,
}

impl MinecraftLoader {
    pub(super) fn from_uid(uid: &str) -> Option<Self> {
        match uid {
            "net.fabricmc.fabric-loader" => Some(Self::Fabric),
            "org.quiltmc.quilt-loader" => Some(Self::Quilt),
            "net.minecraftforge" => Some(Self::Forge),
            "net.neoforged" => Some(Self::NeoForge),
            "com.mumfrey.liteloader" => Some(Self::LiteLoader),
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Fabric => "Fabric",
            Self::Quilt => "Quilt",
            Self::Forge => "Forge",
            Self::NeoForge => "NeoForge",
            Self::LiteLoader => "LiteLoader",
        }
    }

    pub(super) fn uid(self) -> &'static str {
        match self {
            Self::Fabric => "net.fabricmc.fabric-loader",
            Self::Quilt => "org.quiltmc.quilt-loader",
            Self::Forge => "net.minecraftforge",
            Self::NeoForge => "net.neoforged",
            Self::LiteLoader => "com.mumfrey.liteloader",
        }
    }

    pub(super) fn metadata_url(self) -> Option<String> {
        match self {
            Self::Fabric => Some(crate::build_config::endpoints::fabric_meta()),
            Self::Quilt => Some(crate::build_config::endpoints::quilt_meta()),
            Self::Forge | Self::NeoForge | Self::LiteLoader => None,
        }
    }

    pub(super) fn forge_loader(self) -> Option<ForgeLoader> {
        match self {
            Self::Forge => Some(ForgeLoader::Forge),
            Self::NeoForge => Some(ForgeLoader::NeoForge),
            Self::Fabric | Self::Quilt | Self::LiteLoader => None,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct LoaderVersionEntry {
    pub(super) loader: LoaderVersion,
}

#[derive(Deserialize)]
pub(super) struct LoaderVersion {
    pub(super) version: String,
    pub(super) stable: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LoaderProfile {
    #[serde(skip)]
    pub(super) extras: serde_json::Map<String, serde_json::Value>,
    pub(super) inherits_from: String,
    pub(super) main_class: String,
    pub(super) libraries: Vec<MavenLibrary>,
    #[serde(default)]
    pub(super) arguments: Arguments,
}

#[derive(Deserialize)]
pub(super) struct MavenLibrary {
    pub(super) name: String,
    #[serde(default)]
    pub(super) url: String,
    #[serde(rename = "MMC-absoluteUrl")]
    pub(super) absolute_url: Option<String>,
    #[serde(rename = "MMC-hint")]
    pub(super) hint: Option<String>,
    pub(super) sha1: Option<String>,
    pub(super) size: Option<u64>,
    pub(super) rules: Option<Vec<Rule>>,
    #[serde(skip)]
    pub(super) md5: Option<String>,
}

pub(super) struct MavenCoordinate<'a> {
    pub(super) group: &'a str,
    pub(super) artifact: &'a str,
    pub(super) version: &'a str,
    pub(super) classifier: Option<&'a str>,
    pub(super) extension: &'a str,
}

impl<'a> MavenCoordinate<'a> {
    pub(super) fn parse(name: &'a str) -> Result<Self> {
        let (coordinates, extension) = name.split_once('@').unwrap_or((name, "jar"));
        ensure!(
            extension.starts_with(|c: char| c.is_ascii_alphanumeric())
                && extension.ends_with(|c: char| c.is_ascii_alphanumeric())
                && !extension.contains("..")
                && extension.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c)),
            "Invalid Maven artifact extension in {name}"
        );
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
            extension,
        })
    }

    pub(super) fn file_name(&self) -> String {
        let mut name = format!("{}-{}", self.artifact, self.version);
        if let Some(classifier) = self.classifier {
            name.push('-');
            name.push_str(classifier);
        }
        name.push('.');
        name.push_str(self.extension);
        name
    }

    pub(super) fn directory_parts(&self) -> impl Iterator<Item = &'a str> {
        self.group.split('.').chain([self.artifact, self.version])
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoaderVersionInfo {
    pub version: String,
    pub release_time: String,
    pub kind: String,
    pub recommended: bool,
}

#[derive(Deserialize, Default)]
pub(super) struct ForgePromotions {
    #[serde(default)]
    pub(super) promos: HashMap<String, String>,
}

#[derive(Deserialize, Default)]
pub(super) struct LiteLoaderManifest {
    #[serde(default)]
    pub(super) versions: HashMap<String, LiteLoaderVersionData>,
}

#[derive(Deserialize, Default)]
pub(super) struct LiteLoaderVersionData {
    #[serde(default)]
    pub(super) snapshots: Option<HashMap<String, serde_json::Value>>,
    #[serde(default)]
    pub(super) artefacts: Option<HashMap<String, serde_json::Value>>,
}
