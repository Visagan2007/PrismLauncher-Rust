//! Minecraft installation and launch using Mojang, Fabric, and Quilt metadata.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use reqwest::Url;
use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;
use serde::Deserialize;
use sha1::{Digest, Sha1};
use tempfile::{NamedTempFile, TempDir};
use zip::ZipArchive;

use crate::instances::{Instance, is_local_jar_mod, jar_mod_paths, merge_local_jar_mods};

const VERSION_MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const METADATA_LIMIT: u64 = 16 * 1024 * 1024;
const MAVEN_LIBRARY_LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Clone, Deserialize)]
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
}

pub struct Session {
    pub username: String,
    pub uuid: String,
    pub access_token: String,
    pub xuid: String,
    pub client_id: String,
}

#[derive(Deserialize)]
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
    jar_mods: Vec<PathBuf>,
}

#[derive(Clone, Copy)]
enum Loader {
    Fabric,
    Quilt,
}

impl Loader {
    fn from_uid(uid: &str) -> Option<Self> {
        match uid {
            "net.fabricmc.fabric-loader" => Some(Self::Fabric),
            "org.quiltmc.quilt-loader" => Some(Self::Quilt),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Fabric => "Fabric",
            Self::Quilt => "Quilt",
        }
    }

    fn metadata_url(self) -> &'static str {
        match self {
            Self::Fabric => "https://meta.fabricmc.net/v2/versions/loader",
            Self::Quilt => "https://meta.quiltmc.org/v3/versions/loader",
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

type MavenIdentity<'a> = (&'a str, &'a str, Option<&'a str>);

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

    fn identity(&self) -> MavenIdentity<'a> {
        (self.group, self.artifact, self.classifier)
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

pub fn loader_versions(loader_uid: &str, minecraft_version: &str) -> Result<Vec<String>> {
    if let Some(loader) = Loader::from_uid(loader_uid) {
        if let Ok(url) = extend_url(loader.metadata_url(), [segment(minecraft_version)?]) {
            if let Ok(client) = download_client() {
                if let Ok(mut entries) = fetch_json::<Vec<LoaderVersionEntry>>(&client, url.as_ref()) {
                    entries.sort_by_key(|entry| {
                        let loader = &entry.loader;
                        let stable = loader.stable.unwrap_or(!loader.version.contains('-'));
                        Reverse((stable, loader.build))
                    });
                    let mut seen = HashSet::new();
                    let vers: Vec<String> = entries
                        .into_iter()
                        .map(|entry| entry.loader.version)
                        .filter(|version| seen.insert(version.clone()))
                        .collect();
                    if !vers.is_empty() {
                        return Ok(vers);
                    }
                }
            }
        }
    }

    // Query Prism Meta for all loaders (Forge, NeoForge, LiteLoader, Fabric, Quilt)
    let meta_client = crate::meta::MetaClient::default();
    meta_client.fetch_compatible_versions(loader_uid, minecraft_version)
}

pub fn launch(
    root: &Path,
    instance: &Instance,
    settings: &LaunchSettings,
    session: &Session,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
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
    let components = launch_components(instance)?;

    let extra_args =
        shlex::split(&settings.jvm_args).context("Invalid quoting in Java arguments")?;
    let root = root.canonicalize().context("Open launcher data folder")?;
    let instance_dir = instance
        .path
        .canonicalize()
        .context("Open instance folder")?;
    let game_dir = instance.checked_game_dir()?;
    fs::create_dir_all(&game_dir).context("Create Minecraft folder")?;
    let game_dir = game_dir.canonicalize().context("Open Minecraft folder")?;
    let java = java_executable(&settings.java)?;
    let client = download_client()?;

    notify(format!("Reading Minecraft {} metadata…", instance.version));
    let details = version_details(&client, &root, &instance.version, cancelled)?;
    let required_java = details.java_version.as_ref().map_or(8, |v| v.major_version);
    let platform = inspect_java(&java, required_java)?;
    let cache = root.join("versions").join(segment(&details.id)?);
    let libraries = root.join("libraries");
    let assets = root.join("assets");
    let natives = TempDir::new_in(&instance_dir).context("Create native library directory")?;
    let jar = cache.join(format!("{}.jar", details.id));
    let loader_profile = if let Some((loader, version)) = components.loader {
        notify(format!("Checking {} {version} libraries…", loader.name()));
        Some(read_loader_profile(
            &client,
            loader,
            &details.id,
            &version,
            cancelled,
        )?)
    } else {
        None
    };
    let classpath = if let Some(profile) = &loader_profile {
        install_loader_libraries(&client, profile, &platform, &libraries, cancelled)?
    } else {
        Vec::new()
    };
    let replaced_libraries: HashSet<_> = classpath
        .iter()
        .map(|(coordinate, _)| coordinate.identity())
        .collect();

    notify("Checking Minecraft client and libraries…".into());
    download(&client, &details.downloads.client, &jar, cancelled)
        .context("Install Minecraft client")?;
    let vanilla_libraries = install_libraries(
        &client,
        &details.libraries,
        &platform,
        &libraries,
        natives.path(),
        cancelled,
        &replaced_libraries,
    )?;
    let client_jar = if components.jar_mods.is_empty() {
        jar
    } else {
        notify("Applying local jar mods…".into());
        let patched = natives.path().join("minecraft-patched.jar");
        merge_local_jar_mods(&jar, &patched, &components.jar_mods, cancelled)?;
        patched
    };
    let classpath = classpath
        .into_iter()
        .map(|(_, path)| path)
        .chain(vanilla_libraries)
        .chain([client_jar]);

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
        ("auth_access_token", session.access_token.as_str()),
        ("auth_session", "-"),
        ("auth_xuid", session.xuid.as_str()),
        ("clientid", session.client_id.as_str()),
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
    let main_class = if let Some(profile) = loader_profile {
        jvm_args.extend(interpolate(&profile.arguments.jvm, &platform, &values)?);
        game_args.extend(interpolate(&profile.arguments.game, &platform, &values)?);
        profile.main_class
    } else {
        details.main_class
    };
    let log_arg = install_log_configuration(&client, details.logging.as_ref(), &assets, cancelled)?;
    check_cancelled(cancelled)?;
    let mut command = Command::new(java);
    command
        .current_dir(&game_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args(extra_args)
        .arg(format!("-Xms{}m", settings.min_mb))
        .arg(format!("-Xmx{}m", settings.max_mb))
        .args(jvm_args)
        .args(log_arg)
        .arg(main_class)
        .args(game_args);
    notify(format!("Launching Minecraft {}…", details.id));
    let log = NamedTempFile::new_in(&instance_dir)?
        .persist(instance_dir.join("prism-rust-launch.log"))
        .context("Create launch log")?;
    run_game(command, log, cancelled, &notify)
}

fn launch_components(instance: &Instance) -> Result<LaunchComponents> {
    let pack =
        File::open(instance.path.join("mmc-pack.json")).context("Read instance components")?;
    let pack: Components = serde_json::from_reader(pack).context("Parse instance components")?;
    let mut selected = None;
    let mut mappings_present = false;
    let mut jar_mods = Vec::new();
    for component in pack.components {
        match component.uid.as_str() {
            "net.minecraft" | "org.lwjgl" | "org.lwjgl3" => {}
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

fn inspect_java(java: &Path, required: u32) -> Result<Platform> {
    let output = Command::new(java)
        .args(["-XshowSettings:properties", "-version"])
        .output()
        .with_context(|| {
            format!(
                "Run Java {}. Configure a Java {required} runtime in Settings",
                java.display()
            )
        })?;
    ensure!(
        output.status.success(),
        "The selected Java executable failed to start"
    );
    let properties = String::from_utf8_lossy(&output.stderr);
    let property = |key: &str| {
        properties.lines().find_map(|line| {
            let (name, value) = line.split_once('=')?;
            (name.trim() == key).then(|| value.trim())
        })
    };
    let installed =
        property("java.specification.version").context("Unable to determine Java version")?;
    let installed: u32 = installed.strip_prefix("1.").unwrap_or(installed).parse()?;
    ensure!(
        installed == required,
        "This Minecraft version requires Java {required}. The selected runtime is Java {installed}"
    );
    let name = match std::env::consts::OS {
        "macos" => "osx",
        "windows" => "windows",
        "linux" => "linux",
        other => bail!("Minecraft download rules are unavailable for {other}"),
    };
    Ok(Platform {
        name,
        arch: property("os.arch")
            .unwrap_or(std::env::consts::ARCH)
            .to_string(),
        version: property("os.version").unwrap_or_default().to_string(),
    })
}

fn download_client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .user_agent(concat!("prism-rust/", env!("CARGO_PKG_VERSION")))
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
                    | "repo.maven.apache.org"
                    | "repo1.maven.org"
            )
        )
}

fn get(client: &Client, url: &str) -> Result<Response> {
    let url = Url::parse(url).context("Parse Minecraft download URL")?;
    ensure!(
        trusted_download(&url),
        "Unrecognized Minecraft download URL {url}"
    );
    client
        .get(url.clone())
        .send()
        .and_then(Response::error_for_status)
        .with_context(|| format!("Download {url}"))
}

fn fetch_manifest(client: &Client) -> Result<VersionManifest> {
    fetch_json(client, VERSION_MANIFEST).context("Parse Minecraft version catalog")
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
    loader: Loader,
    game_version: &str,
    loader_version: &str,
    cancelled: &AtomicBool,
) -> Result<LoaderProfile> {
    check_cancelled(cancelled)?;
    let url = extend_url(
        loader.metadata_url(),
        [
            segment(game_version)?,
            segment(loader_version)?,
            "profile",
            "json",
        ],
    )?;
    let profile: LoaderProfile = fetch_json(client, url.as_ref()).with_context(|| {
        format!(
            "Read {} {loader_version} profile for Minecraft {game_version}",
            loader.name()
        )
    })?;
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
    Ok(profile)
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

fn install_loader_libraries<'a>(
    client: &Client,
    profile: &'a LoaderProfile,
    platform: &Platform,
    destination: &Path,
    cancelled: &AtomicBool,
) -> Result<Vec<(MavenCoordinate<'a>, PathBuf)>> {
    let mut installed = Vec::new();
    let mut seen = HashSet::new();
    for lib in &profile.libraries {
        check_cancelled(cancelled)?;
        if !allowed(lib.rules.as_deref(), platform)? {
            continue;
        }
        let coordinate = MavenCoordinate::parse(&lib.name)?;
        if !seen.insert(coordinate.identity()) {
            continue;
        }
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
        let hash = if let Some(hash) = &lib.sha1 {
            hash.clone()
        } else {
            get_maven_sha1(client, &url)
                .with_context(|| format!("Read the checksum for {}", lib.name))?
        };
        let limit = lib
            .size
            .unwrap_or(MAVEN_LIBRARY_LIMIT)
            .min(MAVEN_LIBRARY_LIMIT);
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
        installed.push((coordinate, path));
    }
    Ok(installed)
}

fn version_details(
    client: &Client,
    root: &Path,
    id: &str,
    cancelled: &AtomicBool,
) -> Result<VersionDetails> {
    segment(id)?;
    let versions = fetch_manifest(client)?;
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
        serde_json::from_reader(File::open(path)?).context("Parse Minecraft version metadata")?;
    ensure!(
        details.id == id,
        "Minecraft version metadata does not match the selected version"
    );
    Ok(details)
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

fn verified_download(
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
    let mut file = NamedTempFile::new_in(parent)?;
    let mut body = get(client, url)?;
    let (length, actual_hash) = copy_hash(&mut body, &mut file, limit, cancelled)
        .with_context(|| format!("Read Minecraft download {url}"))?;
    ensure!(
        size.is_none_or(|size| size == length) && actual_hash.eq_ignore_ascii_case(hash),
        "Minecraft download failed its integrity check: {url}"
    );
    file.persist(path)
        .with_context(|| format!("Store {}", path.display()))?;
    Ok(())
}

fn allowed(rules: Option<&[Rule]>, platform: &Platform) -> Result<bool> {
    let Some(rules) = rules else { return Ok(true) };
    let mut allowed = false;
    for rule in rules {
        if rule.features.values().any(|enabled| *enabled) {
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

fn install_libraries(
    client: &Client,
    libraries: &[Library],
    platform: &Platform,
    destination: &Path,
    natives: &Path,
    cancelled: &AtomicBool,
    overrides: &HashSet<MavenIdentity<'_>>,
) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let mut has_lwjgl = false;
    let mut has_lwjgl_native = false;
    for library in libraries {
        if !allowed(library.rules.as_deref(), platform)? {
            continue;
        }
        if !overrides.is_empty()
            && overrides.contains(&MavenCoordinate::parse(&library.name)?.identity())
        {
            continue;
        }
        let lwjgl = library.name.starts_with("org.lwjgl:lwjgl:")
            || library.name.starts_with("org.lwjgl.lwjgl:lwjgl-platform:");
        has_lwjgl |= lwjgl;
        if let Some(artifact) = &library.downloads.artifact
            && native_artifact_matches(&library.name, platform)
        {
            let path = destination.join(relative(&artifact.path)?);
            if !paths.contains(&path) {
                download(client, &artifact.file, &path, cancelled)?;
                paths.push(path);
            }
            has_lwjgl_native |= lwjgl && library.name.contains(":natives-");
        }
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
        fs::create_dir_all(path.parent().context("Native library path has no parent")?)?;
        io::copy(&mut file, &mut File::create(path)?)?;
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
        serde_json::from_reader(File::open(index_path)?).context("Parse Minecraft asset index")?;
    let objects = assets.join("objects");
    let mut hashes = HashSet::new();
    let unique: Vec<_> = index
        .objects
        .values()
        .filter(|object| hashes.insert(&object.hash))
        .collect();
    let per_worker = unique.len().div_ceil(12).max(1);
    thread::scope(|scope| -> Result<()> {
        let jobs: Vec<_> = unique
            .chunks(per_worker)
            .map(|batch| {
                let objects = &objects;
                scope.spawn(move || -> Result<()> {
                    for object in batch {
                        check_hash(&object.hash)?;
                        let prefix = &object.hash[..2];
                        let path = objects.join(prefix).join(&object.hash);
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
                        )?;
                    }
                    Ok(())
                })
            })
            .collect();
        let outcomes: Vec<_> = jobs.into_iter().map(|job| job.join()).collect();
        for outcome in outcomes {
            outcome.map_err(|_| anyhow::anyhow!("Minecraft asset download worker failed"))??;
        }
        Ok(())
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
                if !matching_file(
                    &path,
                    &object.hash,
                    Some(object.size),
                    object.size,
                    cancelled,
                )? {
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

fn run_game(
    mut command: Command,
    mut log: File,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
) -> Result<()> {
    let mut child = command.spawn().context("Start Minecraft Java process")?;
    let stdout = child.stdout.take().context("Open Minecraft stdout")?;
    let stderr = child.stderr.take().context("Open Minecraft stderr")?;
    let (tx, rx) = mpsc::sync_channel(256);
    let mut log_error = None;
    let status: ExitStatus = thread::scope(|scope| -> Result<ExitStatus> {
        let err_tx = tx.clone();
        scope.spawn(move || read_game_output(stdout, tx));
        scope.spawn(move || read_game_output(stderr, err_tx));
        let mut streams_closed = false;
        loop {
            if cancelled.load(Ordering::Relaxed) {
                if child.try_wait()?.is_none() {
                    child.kill().context("Stop Minecraft")?;
                }
                child.wait().context("Wait for Minecraft to stop")?;
                drop(rx);
                bail!("Launch was canceled");
            }
            if streams_closed {
                if let Some(status) = child.try_wait()? {
                    return Ok(status);
                }
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(bytes) => {
                    let line = String::from_utf8_lossy(&bytes);
                    if let Err(err) = writeln!(log, "{line}") {
                        log_error.get_or_insert(err);
                    }
                    notify(line.into_owned());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => streams_closed = true,
            }
        }
    })?;
    ensure!(
        status.success(),
        "Minecraft exited with {status}. See the instance launch log"
    );
    if let Some(err) = log_error {
        return Err(err).context("Write Minecraft launch log");
    }
    Ok(())
}

fn read_game_output(reader: impl Read, tx: mpsc::SyncSender<Vec<u8>>) {
    for line in BufReader::new(reader).split(b'\n') {
        match line {
            Ok(mut line) => {
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if tx.send(line).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        };
        let mut session = Session {
            username: "OfflinePlayer".into(),
            uuid: "123456781234423482341234567890ab".into(),
            access_token: String::new(),
            xuid: String::new(),
            client_id: String::new(),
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
        run_game(command, log, &AtomicBool::new(false), &|line| {
            received.borrow_mut().push(line);
        })
        .unwrap();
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
            let profile =
                read_loader_profile(&client, loader, game, &available[0], &cancelled).unwrap();
            let cache = TempDir::new().unwrap();
            let paths =
                install_loader_libraries(&client, &profile, &platform, cache.path(), &cancelled)
                    .unwrap();
            assert!(!paths.is_empty());
            for (_, path) in paths {
                assert!(ZipArchive::new(File::open(path).unwrap()).is_ok());
            }
        }
    }
}
