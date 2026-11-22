use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    Url,
    blocking::{Client, Response},
    redirect::Policy,
};
use serde::Deserialize;
use serde_json::Value;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tempfile::NamedTempFile;

use crate::meta::{MetaIndex, MetaRequirement, PRISM_META_BASE};

// The separate FML preparation stage is available to an update-only caller.
// Direct launches continue to require a supported Java bootstrap.
#[allow(dead_code)]
mod fml;
mod legacy;

#[allow(unused_imports)]
pub(crate) use fml::prepare_legacy_fml;

const METADATA_LIMIT: u64 = 32 * 1024 * 1024;
const WRAPPER_CLASS: &str = "io.github.zekerzhayard.forgewrapper.installer.Main";

#[derive(Clone, Copy)]
pub(crate) enum ForgeLoader {
    Forge,
    NeoForge,
}

impl ForgeLoader {
    fn uid(self) -> &'static str {
        match self {
            Self::Forge => "net.minecraftforge",
            Self::NeoForge => "net.neoforged",
        }
    }

    fn version_flag(self) -> &'static str {
        match self {
            Self::Forge => "--fml.forgeVersion",
            Self::NeoForge => "--fml.neoForgeVersion",
        }
    }

    fn installer(self, minecraft: &str, loader_version: &str) -> String {
        match self {
            Self::Forge => {
                format!("net.minecraftforge:forge:{minecraft}-{loader_version}:installer")
            }
            Self::NeoForge => format!("net.neoforged:neoforge:{loader_version}:installer"),
        }
    }

    fn installer_host(self) -> &'static str {
        match self {
            Self::Forge => "maven.minecraftforge.net",
            Self::NeoForge => "maven.neoforged.net",
        }
    }
}

pub(crate) struct PreparedForge {
    pub classpath: Vec<(String, PathBuf)>,
    pub main_class: String,
    pub game_arguments: Vec<String>,
    pub append_game_arguments: bool,
    pub jvm_args: Vec<OsString>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    format_version: u32,
    uid: String,
    version: String,
    main_class: String,
    minecraft_arguments: Option<String>,
    libraries: Vec<Library>,
    #[serde(default)]
    maven_files: Vec<Library>,
    #[serde(default)]
    requires: Vec<MetaRequirement>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Library {
    name: String,
    downloads: Downloads,
    #[serde(default)]
    rules: Vec<Value>,
    #[serde(default)]
    natives: BTreeMap<String, String>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Downloads {
    artifact: RawArtifact,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct RawArtifact {
    url: String,
    sha1: String,
    size: u64,
    path: Option<String>,
}

struct Artifact {
    path: PathBuf,
    url: Url,
    sha1: String,
    sha256: Option<String>,
    size: u64,
}

struct ForgePlan {
    artifacts: Vec<Artifact>,
    classpath: Vec<(String, PathBuf)>,
    launch: ForgeLaunch,
    game_arguments: Vec<String>,
}

enum ForgeLaunch {
    Wrapper(PathBuf),
    LaunchWrapper,
}

struct ForgeMetadata {
    index: Vec<u8>,
    component: Vec<u8>,
}

enum MetadataError {
    Transport(anyhow::Error),
    Rejected(anyhow::Error),
}

pub(crate) fn prepare_forge(
    loader: ForgeLoader,
    loader_version: &str,
    minecraft_version: &str,
    library_root: &Path,
    client_jar: &Path,
    cancelled: &AtomicBool,
) -> Result<PreparedForge> {
    check_cancelled(cancelled)?;
    validate_segment(loader_version)?;
    validate_segment(minecraft_version)?;
    let base = Url::parse(PRISM_META_BASE)?.join(&format!("{}/", loader.uid()))?;
    let metadata_client = http_client(metadata_url_allowed, Duration::from_secs(20))?;
    let index_url = base.join("index.json")?;
    let component_url = base.join(&format!("{loader_version}.json"))?;
    let cache = metadata_cache_path(library_root, loader, loader_version).ok();
    let (plan, metadata) = load_plan(
        loader,
        loader_version,
        minecraft_version,
        cache.as_deref(),
        cancelled,
        |is_index| {
            let url = if is_index { &index_url } else { &component_url };
            read_metadata(&metadata_client, url.clone(), cancelled)
        },
    )?;
    let allowed = match plan.launch {
        ForgeLaunch::Wrapper(_) => artifact_url_allowed,
        ForgeLaunch::LaunchWrapper => legacy::artifact_url_allowed,
    };
    let downloads = http_client(allowed, Duration::from_secs(300))?;
    let prepared = plan.materialize(library_root, client_jar, cancelled, |artifact| {
        request(&downloads, artifact.url.clone())
    })?;
    if let (Some(path), Some(metadata)) = (cache, metadata)
        && let Err(error) = metadata.save(&path)
    {
        eprintln!("Could not cache verified Forge metadata for offline use: {error:#}");
    }
    Ok(prepared)
}

fn load_plan(
    loader: ForgeLoader,
    version: &str,
    minecraft: &str,
    cache: Option<&Path>,
    cancelled: &AtomicBool,
    fetch: impl FnMut(bool) -> std::result::Result<Vec<u8>, MetadataError>,
) -> Result<(ForgePlan, Option<ForgeMetadata>)> {
    load_verified_plan(
        loader,
        version,
        minecraft,
        cache,
        cancelled,
        fetch,
        |index, profile| ForgePlan::parse(loader, version, minecraft, index, profile),
    )
}

fn load_verified_plan<P>(
    loader: ForgeLoader,
    version: &str,
    minecraft: &str,
    cache: Option<&Path>,
    cancelled: &AtomicBool,
    mut fetch: impl FnMut(bool) -> std::result::Result<Vec<u8>, MetadataError>,
    parse: impl Fn(&[u8], &[u8]) -> Result<P>,
) -> Result<(P, Option<ForgeMetadata>)> {
    check_cancelled(cancelled)?;
    let read_cache = |error: anyhow::Error| -> Result<(P, ForgeMetadata)> {
        check_cancelled(cancelled)?;
        let path = cache.context(format!("Forge metadata is unavailable: {error}"))?;
        let metadata = ForgeMetadata::read(path)
            .with_context(|| format!("Forge metadata is unavailable: {error}"))?;
        let plan = parse(&metadata.index, &metadata.component)
            .context("Validate cached Forge metadata")?;
        Ok((plan, metadata))
    };
    let index = match fetch(true) {
        Ok(index) => index,
        Err(MetadataError::Transport(error)) => return Ok((read_cache(error)?.0, None)),
        Err(MetadataError::Rejected(error)) => return Err(error),
    };
    let digest = release_digest(loader, version, minecraft, &index)?;
    let component = match fetch(false) {
        Ok(component) => component,
        Err(MetadataError::Transport(error)) => {
            let (plan, metadata) = read_cache(error)?;
            verify_profile_digest(&metadata.component, &digest)?;
            return Ok((plan, None));
        }
        Err(MetadataError::Rejected(error)) => return Err(error),
    };
    check_cancelled(cancelled)?;
    let plan = parse(&index, &component)?;
    Ok((plan, Some(ForgeMetadata { index, component })))
}

fn metadata_cache_path(root: &Path, loader: ForgeLoader, version: &str) -> Result<PathBuf> {
    fs::create_dir_all(root)?;
    let root = root.canonicalize()?;
    let relative = Path::new(".prism-rust")
        .join("forge-metadata")
        .join(loader.uid())
        .join(format!("{version}.bin"));
    checked_destination(&root, &relative)
}

impl ForgeMetadata {
    fn read(path: &Path) -> Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        ensure!(
            metadata.is_file() && (4..=4 + 2 * METADATA_LIMIT).contains(&metadata.len()),
            "Invalid Forge metadata cache file"
        );
        let mut file = File::open(path)?;
        let mut length = [0; 4];
        file.read_exact(&mut length)?;
        let index_length = u32::from_le_bytes(length) as u64;
        ensure!(
            index_length <= METADATA_LIMIT && index_length <= metadata.len() - 4,
            "Invalid Forge metadata index cache length"
        );
        let mut index = vec![0; index_length as usize];
        file.read_exact(&mut index)?;
        let mut component = Vec::new();
        file.take(METADATA_LIMIT + 1).read_to_end(&mut component)?;
        ensure!(
            component.len() as u64 <= METADATA_LIMIT,
            "Invalid Forge component cache length"
        );
        Ok(Self { index, component })
    }

    fn save(&self, path: &Path) -> Result<()> {
        ensure!(
            self.index.len() as u64 <= METADATA_LIMIT
                && self.component.len() as u64 <= METADATA_LIMIT,
            "Forge metadata cache exceeds its size limit"
        );
        let mut file = NamedTempFile::new_in(
            path.parent()
                .context("Forge metadata cache has no parent")?,
        )?;
        file.write_all(&(self.index.len() as u32).to_le_bytes())?;
        file.write_all(&self.index)?;
        file.write_all(&self.component)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }
}

fn release_digest(
    loader: ForgeLoader,
    version: &str,
    minecraft: &str,
    index: &[u8],
) -> Result<String> {
    let index: MetaIndex =
        serde_json::from_slice(index).context("Read Prism loader metadata index")?;
    ensure!(
        index.format_version == 1 && index.uid == loader.uid(),
        "Prism loader metadata index has the wrong identity"
    );
    let selected = index
        .versions
        .into_iter()
        .find(|entry| entry.version == version)
        .with_context(|| format!("Prism metadata has no {} release {version}", loader.uid()))?;
    verify_minecraft(&selected.requires, minecraft)?;
    selected
        .sha256
        .filter(|digest| valid_digest(digest, 64))
        .context("Prism loader profile has no valid SHA-256 digest")
}

fn verify_profile_digest(profile: &[u8], digest: &str) -> Result<()> {
    ensure!(
        format!("{:x}", Sha256::digest(profile)).eq_ignore_ascii_case(digest),
        "Prism loader profile failed its SHA-256 integrity check"
    );
    Ok(())
}

impl ForgePlan {
    fn parse(
        loader: ForgeLoader,
        version: &str,
        minecraft: &str,
        index: &[u8],
        profile: &[u8],
    ) -> Result<Self> {
        verify_profile_digest(profile, &release_digest(loader, version, minecraft, index)?)?;
        let profile: Profile = serde_json::from_slice(profile)
            .context("Read verified Prism Forge component profile")?;
        ensure!(
            profile.format_version == 1
                && profile.uid == loader.uid()
                && profile.version == version,
            "Prism loader profile has the wrong identity"
        );
        verify_minecraft(&profile.requires, minecraft)?;
        if matches!(loader, ForgeLoader::Forge) && profile.main_class == legacy::MAIN_CLASS {
            return legacy::plan(version, minecraft, profile);
        }
        ensure!(
            profile.main_class == WRAPPER_CLASS,
            "This loader profile requires a different Forge launch mechanism"
        );
        for field in [
            "mainJar",
            "+tweakers",
            "+jvmArgs",
            "+traits",
            "+agents",
            "jarMods",
            "arguments",
            "processors",
        ] {
            ensure!(
                profile.extra.get(field).is_none_or(
                    |value| value.is_null() || value.as_array().is_some_and(Vec::is_empty)
                ),
                "This ForgeWrapper profile uses unsupported component field {field}"
            );
        }
        let game_arguments: Vec<_> = profile
            .minecraft_arguments
            .context("Prism ForgeWrapper profile has no game arguments")?
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect();
        ensure!(
            unique_arg_value(&game_arguments, "--fml.mcVersion") == Some(minecraft)
                && unique_arg_value(&game_arguments, loader.version_flag()) == Some(version),
            "ForgeWrapper arguments do not match the selected component versions"
        );

        let expected_installer = loader.installer(minecraft, version);
        let mut installer = None;
        let mut wrapper = false;
        let mut artifacts = Vec::<Artifact>::new();
        let mut paths = BTreeMap::<PathBuf, usize>::new();
        let mut classpath = Vec::new();
        let mut classpath_paths = BTreeSet::new();
        for (on_classpath, libraries) in [(true, profile.libraries), (false, profile.maven_files)] {
            for library in libraries {
                ensure!(
                    library.rules.is_empty() && library.natives.is_empty(),
                    "Prism ForgeWrapper profile has conditional or native libraries"
                );
                let artifact = Artifact::from_library(&library)?;
                if library.name == expected_installer {
                    ensure!(
                        !on_classpath && artifact.url.host_str() == Some(loader.installer_host()),
                        "Invalid Forge installer source or role"
                    );
                    installer = Some(artifact.path.clone());
                }
                if library
                    .name
                    .starts_with("io.github.zekerzhayard:ForgeWrapper:")
                {
                    ensure!(
                        on_classpath
                            && library
                                .name
                                .starts_with("io.github.zekerzhayard:ForgeWrapper:prism-")
                            && artifact.url.host_str() == Some("files.prismlauncher.org"),
                        "The ForgeWrapper JAR is outside the Prism repository"
                    );
                    wrapper = true;
                }
                let path_key = if cfg!(windows) {
                    PathBuf::from(artifact.path.to_string_lossy().to_lowercase())
                } else {
                    artifact.path.clone()
                };
                if on_classpath && classpath_paths.insert(path_key.clone()) {
                    ensure!(
                        artifact
                            .path
                            .extension()
                            .is_some_and(|extension| extension == "jar"),
                        "The ForgeWrapper classpath has a non-JAR artifact"
                    );
                    classpath.push((library.name, artifact.path.clone()));
                }
                if let Some(index) = paths.get(&path_key) {
                    let previous = &artifacts[*index];
                    ensure!(
                        previous.size == artifact.size
                            && previous.sha1.eq_ignore_ascii_case(&artifact.sha1),
                        "Prism profile declares conflicting artifacts at {}",
                        artifact.path.display()
                    );
                } else {
                    paths.insert(path_key, artifacts.len());
                    artifacts.push(artifact);
                }
            }
        }
        ensure!(
            wrapper,
            "Prism metadata has no supported ForgeWrapper JAR on its classpath"
        );
        Ok(Self {
            artifacts,
            classpath,
            launch: ForgeLaunch::Wrapper(
                installer.context("Prism profile is missing the selected Forge installer")?,
            ),
            game_arguments,
        })
    }

    fn materialize<R: Read>(
        self,
        libraries: &Path,
        client_jar: &Path,
        cancelled: &AtomicBool,
        mut fetch: impl FnMut(&Artifact) -> Result<R>,
    ) -> Result<PreparedForge> {
        check_cancelled(cancelled)?;
        let client_jar = client_jar
            .canonicalize()
            .context("Open verified Minecraft client JAR")?;
        ensure!(
            client_jar.is_file(),
            "Minecraft client JAR is not a regular file"
        );
        fs::create_dir_all(libraries)?;
        let libraries = libraries.canonicalize()?;
        for artifact in &self.artifacts {
            ensure_cached_artifact(&libraries, artifact, cancelled, &mut fetch)?;
        }
        check_cancelled(cancelled)?;
        let classpath = self
            .classpath
            .into_iter()
            .map(|(name, path)| (name, libraries.join(path)))
            .collect();
        let (main_class, append_game_arguments, jvm_args) = match self.launch {
            ForgeLaunch::Wrapper(installer) => (
                WRAPPER_CLASS,
                false,
                vec![
                    property("forgewrapper.librariesDir", &libraries),
                    property("forgewrapper.installer", &libraries.join(installer)),
                    property("forgewrapper.minecraft", &client_jar),
                    OsString::from("-Dforgewrapper.skipHashCheck=false"),
                ],
            ),
            ForgeLaunch::LaunchWrapper => (legacy::MAIN_CLASS, true, Vec::new()),
        };
        Ok(PreparedForge {
            classpath,
            main_class: main_class.into(),
            game_arguments: self.game_arguments,
            append_game_arguments,
            jvm_args,
        })
    }
}

impl Artifact {
    fn from_library(library: &Library) -> Result<Self> {
        let path = coordinate_path(&library.name)?;
        let raw = &library.downloads.artifact;
        ensure!(
            valid_digest(&raw.sha1, 40) && raw.size > 0,
            "Forge artifact has incomplete integrity metadata: {}",
            library.name
        );
        if let Some(provided) = &raw.path {
            let canonical_name = path
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            ensure!(
                provided == &canonical_name,
                "Forge artifact path disagrees with its Maven coordinate"
            );
        }
        let url =
            Url::parse(&raw.url).map_err(|_| anyhow::anyhow!("Invalid Forge artifact URL"))?;
        ensure!(
            artifact_url_allowed(&url),
            "Forge artifact URL is outside trusted repositories"
        );
        Ok(Self {
            path,
            url,
            sha1: raw.sha1.clone(),
            sha256: None,
            size: raw.size,
        })
    }
}

fn verify_minecraft(requirements: &[MetaRequirement], minecraft: &str) -> Result<()> {
    let expected = requirements
        .iter()
        .filter(|entry| entry.uid == "net.minecraft")
        .collect::<Vec<_>>();
    ensure!(
        expected.len() == 1 && expected[0].equals.as_deref() == Some(minecraft),
        "The Forge or NeoForge release is incompatible with Minecraft {minecraft}"
    );
    ensure!(
        requirements
            .iter()
            .all(|entry| entry.uid == "net.minecraft" || entry.equals.is_none()),
        "The ForgeWrapper profile requires an unsupported component"
    );
    Ok(())
}

fn unique_arg_value<'a>(arguments: &'a [String], flag: &str) -> Option<&'a str> {
    let mut positions = arguments
        .iter()
        .enumerate()
        .filter(|(_, argument)| argument.as_str() == flag);
    let index = positions.next()?.0;
    if positions.next().is_some() {
        return None;
    }
    arguments.get(index + 1).map(String::as_str)
}

fn coordinate_path(coordinate: &str) -> Result<PathBuf> {
    let (coordinate, packaging) = coordinate.split_once('@').unwrap_or((coordinate, "jar"));
    validate_segment(packaging)?;
    let mut parts = coordinate.split(':');
    let group = parts.next().unwrap_or_default();
    let artifact = parts.next().unwrap_or_default();
    let version = parts.next().unwrap_or_default();
    let classifier = parts.next();
    ensure!(
        parts.next().is_none(),
        "Invalid Forge Maven coordinate {coordinate}"
    );
    let mut path = PathBuf::new();
    for piece in group.split('.').chain([artifact, version]) {
        validate_segment(piece)?;
        path.push(piece);
    }
    let filename = match classifier {
        Some(classifier) => {
            validate_segment(classifier)?;
            format!("{artifact}-{version}-{classifier}.{packaging}")
        }
        None => format!("{artifact}-{version}.{packaging}"),
    };
    Ok(path.join(filename))
}

fn validate_segment(segment: &str) -> Result<()> {
    ensure!(
        !matches!(segment, "" | "." | "..")
            && !segment.ends_with('.')
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.+".contains(&byte)),
        "Invalid Forge metadata path segment"
    );
    Ok(())
}

fn valid_digest(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn trusted_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

fn metadata_url_allowed(url: &Url) -> bool {
    trusted_https(url)
        && url.host_str() == Some("meta.prismlauncher.org")
        && url.path().starts_with("/v1/")
}

fn artifact_url_allowed(url: &Url) -> bool {
    if !trusted_https(url) {
        return false;
    }
    match url.host_str() {
        Some(
            "maven.minecraftforge.net"
            | "libraries.minecraft.net"
            | "repo.maven.apache.org"
            | "repo1.maven.org",
        ) => true,
        Some("maven.neoforged.net") => url.path().starts_with("/releases/"),
        Some("files.prismlauncher.org") => url.path().starts_with("/maven/"),
        _ => false,
    }
}

fn http_client(allowed: fn(&Url) -> bool, timeout: Duration) -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("PrismRust/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(timeout)
        .redirect(Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 || !allowed(attempt.url()) {
                attempt.error("Forge download redirect left a trusted repository")
            } else {
                attempt.follow()
            }
        }))
        .build()?)
}

fn request(client: &Client, url: Url) -> Result<Response> {
    client
        .get(url)
        .send()
        .and_then(Response::error_for_status)
        .map_err(reqwest::Error::without_url)
        .context("Request trusted Forge metadata or artifact")
}

fn read_metadata(
    client: &Client,
    url: Url,
    cancelled: &AtomicBool,
) -> std::result::Result<Vec<u8>, MetadataError> {
    check_cancelled(cancelled).map_err(MetadataError::Rejected)?;
    if !metadata_url_allowed(&url) {
        return Err(MetadataError::Rejected(anyhow::anyhow!(
            "Prism loader metadata URL is outside the trusted metadata repository"
        )));
    }
    let response = client.get(url).send().map_err(|error| {
        let transport = !error.is_redirect()
            && (error.is_connect() || error.is_timeout() || error.is_request());
        let error =
            anyhow::Error::new(error.without_url()).context("Request Prism loader metadata");
        if transport {
            MetadataError::Transport(error)
        } else {
            MetadataError::Rejected(error)
        }
    })?;
    let response = response.error_for_status().map_err(|error| {
        MetadataError::Rejected(
            anyhow::Error::new(error.without_url()).context("Request Prism loader metadata"),
        )
    })?;
    if !response.status().is_success() {
        return Err(MetadataError::Rejected(anyhow::anyhow!(
            "Prism loader metadata returned HTTP {}",
            response.status()
        )));
    }
    let mut response = response.take(METADATA_LIMIT + 1);
    let mut bytes = Vec::new();
    let mut block = [0; 32 * 1024];
    loop {
        check_cancelled(cancelled).map_err(MetadataError::Rejected)?;
        let size = response.read(&mut block).map_err(|error| {
            MetadataError::Transport(
                anyhow::Error::new(error).context("Read Prism loader metadata"),
            )
        })?;
        if size == 0 {
            break;
        }
        bytes.extend_from_slice(&block[..size]);
    }
    if bytes.len() as u64 > METADATA_LIMIT {
        return Err(MetadataError::Rejected(anyhow::anyhow!(
            "Prism loader metadata is too large"
        )));
    }
    Ok(bytes)
}

fn checked_destination(root: &Path, relative: &Path) -> Result<PathBuf> {
    let mut folder = root.to_owned();
    let parent = relative
        .parent()
        .context("Forge artifact has no parent path")?;
    for directory in parent {
        folder.push(directory);
        match fs::create_dir(&folder) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        ensure!(
            fs::symlink_metadata(&folder)?.is_dir(),
            "Invalid directory in Forge artifact cache"
        );
    }
    Ok(root.join(relative))
}

fn artifact_matches(artifact: &Artifact, path: &Path, cancelled: &AtomicBool) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_file(),
        "Expected a regular Forge artifact cache file"
    );
    if metadata.len() != artifact.size {
        return Ok(false);
    }
    digest_stream(File::open(path)?, io::sink(), artifact, cancelled)
}

fn ensure_cached_artifact<R: Read>(
    root: &Path,
    artifact: &Artifact,
    cancelled: &AtomicBool,
    fetch: &mut impl FnMut(&Artifact) -> Result<R>,
) -> Result<PathBuf> {
    check_cancelled(cancelled)?;
    let path = checked_destination(root, &artifact.path)?;
    if artifact_matches(artifact, &path, cancelled)? {
        return Ok(path);
    }
    let parent = path
        .parent()
        .context("Forge artifact has no parent folder")?;
    let mut output = NamedTempFile::new_in(parent)?;
    let source = fetch(artifact)
        .with_context(|| format!("Download Forge artifact {}", artifact.path.display()))?;
    ensure!(
        digest_stream(source, &mut output, artifact, cancelled)?,
        "Forge artifact failed its SHA-1, pinned SHA-256, or size check: {}",
        artifact.path.display()
    );
    output.as_file().sync_all()?;
    check_cancelled(cancelled)?;
    output.persist(&path)?;
    Ok(path)
}

fn digest_stream(
    mut input: impl Read,
    mut output: impl Write,
    artifact: &Artifact,
    cancelled: &AtomicBool,
) -> Result<bool> {
    let mut size = 0_u64;
    let mut sha1 = Sha1::new();
    let mut sha256 = artifact
        .sha256
        .as_ref()
        .map(|expected| (Sha256::new(), expected));
    let mut buffer = [0; 64 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size = size
            .checked_add(count as u64)
            .context("Forge artifact size overflow")?;
        if size > artifact.size {
            return Ok(false);
        }
        sha1.update(&buffer[..count]);
        if let Some((digest, _)) = &mut sha256 {
            digest.update(&buffer[..count]);
        }
        output.write_all(&buffer[..count])?;
    }
    check_cancelled(cancelled)?;
    Ok(size == artifact.size
        && format!("{:x}", sha1.finalize()).eq_ignore_ascii_case(&artifact.sha1)
        && sha256.is_none_or(|(digest, expected)| {
            format!("{:x}", digest.finalize()).eq_ignore_ascii_case(expected)
        }))
}

fn property(key: &str, value: &Path) -> OsString {
    let mut argument = OsString::from(format!("-D{key}="));
    argument.push(value.as_os_str());
    argument
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        bail!("Forge preparation cancelled");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    const CONTENT: &[u8] = b"synthetic Maven artifact";
    const WRAPPER: &str = "io.github.zekerzhayard:ForgeWrapper:prism-fixture";
    const RUNTIME: &str = "fixture.classpath:example:1.0";
    const SUPPORT: &str = "fixture.processors:mappings:2.0@zip";

    #[test]
    #[ignore = "Contacts the official Prism metadata host without downloading JARs"]
    fn live_prism_forge_metadata_preparation() -> Result<()> {
        let client = http_client(metadata_url_allowed, Duration::from_secs(20))?;
        let cancelled = AtomicBool::new(false);
        for (loader, version, minecraft) in [
            (ForgeLoader::Forge, "47.2.6", "1.20.1"),
            (ForgeLoader::NeoForge, "21.1.180", "1.21.1"),
            (ForgeLoader::Forge, "14.23.5.2855", "1.12.2"),
            (ForgeLoader::Forge, "14.23.5.2860", "1.12.2"),
        ] {
            let base = Url::parse(PRISM_META_BASE)?.join(&format!("{}/", loader.uid()))?;
            let index = base.join("index.json")?;
            let component = base.join(&format!("{version}.json"))?;
            let (plan, _) = load_plan(loader, version, minecraft, None, &cancelled, |is_index| {
                read_metadata(
                    &client,
                    if is_index {
                        index.clone()
                    } else {
                        component.clone()
                    },
                    &cancelled,
                )
            })?;
            if minecraft == "1.12.2" {
                assert!(matches!(plan.launch, ForgeLaunch::LaunchWrapper));
                assert_eq!(plan.artifacts.len(), 19);
                assert_eq!(plan.classpath.len(), plan.artifacts.len());
                continue;
            }
            assert!(plan.classpath.iter().any(|(name, _)| {
                name.starts_with("io.github.zekerzhayard:ForgeWrapper:prism-")
            }));
            let expected_installer = coordinate_path(&loader.installer(minecraft, version))?;
            assert!(
                matches!(plan.launch, ForgeLaunch::Wrapper(path) if path == expected_installer)
            );
            assert!(plan.artifacts.len() > plan.classpath.len());
        }
        Ok(())
    }

    #[test]
    fn offline_metadata_rechecks_the_component_and_current_index() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let loader = ForgeLoader::Forge;
        let version = "47.2.6";
        let minecraft = "1.20.1";
        let cache = metadata_cache_path(directory.path(), loader, version)?;
        let cancelled = AtomicBool::new(false);
        let (index, component) = profiles(
            loader,
            version,
            minecraft,
            &fixture(loader, version, minecraft)?,
        )?;
        let (_, fresh) = load_plan(
            loader,
            version,
            minecraft,
            Some(&cache),
            &cancelled,
            |is_index| {
                Ok(if is_index {
                    index.clone()
                } else {
                    component.clone()
                })
            },
        )?;
        fresh.unwrap().save(&cache)?;

        let offline = || MetadataError::Transport(anyhow::anyhow!("fixture is offline"));
        let (offline_plan, fresh) = load_plan(
            loader,
            version,
            minecraft,
            Some(&cache),
            &cancelled,
            |is_index| {
                assert!(is_index, "The cache contains both metadata documents");
                Err(offline())
            },
        )?;
        assert!(fresh.is_none());
        assert_eq!(offline_plan.artifacts.len(), 4);

        load_plan(
            loader,
            version,
            minecraft,
            Some(&cache),
            &cancelled,
            |is_index| {
                if is_index {
                    Ok(index.clone())
                } else {
                    Err(offline())
                }
            },
        )?;
        let mut updated = fixture(loader, version, minecraft)?;
        updated["name"] = json!("Updated release");
        let (new_index, _) = profiles(loader, version, minecraft, &updated)?;
        let error = load_plan(
            loader,
            version,
            minecraft,
            Some(&cache),
            &cancelled,
            |is_index| {
                if is_index {
                    Ok(new_index.clone())
                } else {
                    Err(offline())
                }
            },
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("SHA-256"));

        let mut modified = ForgeMetadata::read(&cache)?;
        modified.component.push(b' ');
        modified.save(&cache)?;
        let error = load_plan(loader, version, minecraft, Some(&cache), &cancelled, |_| {
            Err(offline())
        })
        .err()
        .unwrap();
        assert!(format!("{error:#}").contains("SHA-256"));
        Ok(())
    }

    #[test]
    fn metadata_cache_is_not_used_to_mask_live_rejection() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let loader = ForgeLoader::NeoForge;
        let version = "21.1.180";
        let minecraft = "1.21.1";
        let cache = metadata_cache_path(directory.path(), loader, version)?;
        let cancelled = AtomicBool::new(false);
        let (index, component) = profiles(
            loader,
            version,
            minecraft,
            &fixture(loader, version, minecraft)?,
        )?;
        ForgeMetadata {
            index: index.clone(),
            component,
        }
        .save(&cache)?;

        let error = load_plan(
            loader,
            version,
            minecraft,
            Some(&cache),
            &cancelled,
            |is_index| {
                if is_index {
                    Ok(index.clone())
                } else {
                    Err(MetadataError::Rejected(anyhow::anyhow!(
                        "fixture redirect rejected"
                    )))
                }
            },
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("redirect rejected"));

        let error = load_plan(
            loader,
            version,
            minecraft,
            Some(&cache),
            &cancelled,
            |is_index| {
                if is_index {
                    Ok(index.clone())
                } else {
                    Ok(b"Malformed live component".to_vec())
                }
            },
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("SHA-256"));

        let mut profile = fixture(loader, version, minecraft)?;
        profile["libraries"][0]["downloads"]["artifact"]["path"] = json!("../../outside.jar");
        let (unsafe_index, unsafe_component) = profiles(loader, version, minecraft, &profile)?;
        let error = load_plan(
            loader,
            version,
            minecraft,
            Some(&cache),
            &cancelled,
            |is_index| {
                Ok(if is_index {
                    unsafe_index.clone()
                } else {
                    unsafe_component.clone()
                })
            },
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("Maven coordinate"));
        Ok(())
    }

    #[test]
    fn prepares_modern_forge_and_neoforge_with_verified_support_files() -> Result<()> {
        for (loader, version, minecraft) in [
            (ForgeLoader::Forge, "47.2.6", "1.20.1"),
            (ForgeLoader::NeoForge, "21.1.180", "1.21.1"),
        ] {
            let directory = tempfile::tempdir()?;
            let libraries = directory.path().join("Libraries with spaces");
            let client = directory.path().join("Minecraft client.jar");
            fs::write(&client, b"synthetic Mojang client")?;
            let profile = fixture(loader, version, minecraft)?;
            let (index, bytes) = profiles(loader, version, minecraft, &profile)?;
            let mut downloads = Vec::new();
            let prepared = ForgePlan::parse(loader, version, minecraft, &index, &bytes)?
                .materialize(&libraries, &client, &AtomicBool::new(false), |artifact| {
                    downloads.push(artifact.path.clone());
                    Ok(Cursor::new(CONTENT))
                })?;
            assert_eq!(downloads.len(), 4);
            assert_eq!(
                prepared
                    .classpath
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
                [WRAPPER, RUNTIME]
            );
            assert_eq!(prepared.main_class, WRAPPER_CLASS);
            assert!(!prepared.append_game_arguments);
            assert_eq!(
                unique_arg_value(&prepared.game_arguments, loader.version_flag()),
                Some(version)
            );
            assert_eq!(
                unique_arg_value(&prepared.game_arguments, "--gameDir"),
                Some("${game_directory}")
            );
            let libraries = libraries.canonicalize()?;
            let installer = libraries.join(coordinate_path(&loader.installer(minecraft, version))?);
            assert_eq!(fs::read(&installer)?, CONTENT);
            assert_eq!(
                fs::read(libraries.join(coordinate_path(SUPPORT)?))?,
                CONTENT
            );
            assert_eq!(
                prepared.jvm_args,
                [
                    property("forgewrapper.librariesDir", &libraries),
                    property("forgewrapper.installer", &installer),
                    property("forgewrapper.minecraft", &client.canonicalize()?),
                    OsString::from("-Dforgewrapper.skipHashCheck=false")
                ]
            );

            ForgePlan::parse(loader, version, minecraft, &index, &bytes)?.materialize(
                &libraries,
                &client,
                &AtomicBool::new(false),
                |_| -> Result<Cursor<&[u8]>> { panic!("Verified cached artifacts must be reused") },
            )?;
        }
        Ok(())
    }

    #[test]
    fn rejects_bad_profile_digests_and_untrusted_or_conflicting_artifacts() -> Result<()> {
        let loader = ForgeLoader::Forge;
        let version = "47.2.6";
        let minecraft = "1.20.1";
        let mut profile = fixture(loader, version, minecraft)?;
        let (index, mut bytes) = profiles(loader, version, minecraft, &profile)?;
        bytes.push(b' ');
        assert!(
            ForgePlan::parse(loader, version, minecraft, &index, &bytes)
                .err()
                .unwrap()
                .to_string()
                .contains("SHA-256")
        );

        profile["libraries"][0]["downloads"]["artifact"]["url"] =
            json!("https://fixture.invalid/ForgeWrapper.jar");
        let (index, bytes) = profiles(loader, version, minecraft, &profile)?;
        assert!(
            ForgePlan::parse(loader, version, minecraft, &index, &bytes)
                .err()
                .unwrap()
                .to_string()
                .contains("trusted repositories")
        );

        let mut profile = fixture(loader, version, minecraft)?;
        profile["libraries"][0]["downloads"]["artifact"]["path"] = json!("../../outside.jar");
        let (index, bytes) = profiles(loader, version, minecraft, &profile)?;
        assert!(
            ForgePlan::parse(loader, version, minecraft, &index, &bytes)
                .err()
                .unwrap()
                .to_string()
                .contains("Maven coordinate")
        );

        let mut profile = fixture(loader, version, minecraft)?;
        profile["mavenFiles"][1]["downloads"]["artifact"]["sha1"] = json!("1".repeat(40));
        let (index, bytes) = profiles(loader, version, minecraft, &profile)?;
        assert!(
            ForgePlan::parse(loader, version, minecraft, &index, &bytes)
                .err()
                .unwrap()
                .to_string()
                .contains("conflicting artifacts")
        );
        assert!(
            ForgePlan::parse(loader, version, "1.21.1", &index, &bytes)
                .err()
                .unwrap()
                .to_string()
                .contains("incompatible")
        );
        Ok(())
    }

    #[test]
    fn invalid_or_cancelled_transfer_preserves_the_existing_cache_entry() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let libraries = directory.path().join("libraries");
        let client = directory.path().join("client.jar");
        fs::write(&client, b"synthetic client")?;
        let loader = ForgeLoader::NeoForge;
        let version = "21.1.180";
        let minecraft = "1.21.1";
        let profile = fixture(loader, version, minecraft)?;
        let (index, bytes) = profiles(loader, version, minecraft, &profile)?;
        let wrapper = libraries.join(coordinate_path(WRAPPER)?);
        let parent = wrapper.parent().unwrap();
        fs::create_dir_all(parent)?;
        fs::write(&wrapper, b"previous cached wrapper")?;
        let wrong = vec![0; CONTENT.len()];
        let failed = ForgePlan::parse(loader, version, minecraft, &index, &bytes)?.materialize(
            &libraries,
            &client,
            &AtomicBool::new(false),
            |_| Ok(Cursor::new(&wrong)),
        );
        assert!(failed.err().unwrap().to_string().contains("SHA-1"));
        assert_eq!(fs::read(&wrapper)?, b"previous cached wrapper");
        assert_eq!(fs::read_dir(parent)?.count(), 1);

        let cancelled = AtomicBool::new(false);
        let aborted = ForgePlan::parse(loader, version, minecraft, &index, &bytes)?.materialize(
            &libraries,
            &client,
            &cancelled,
            |_| {
                cancelled.store(true, Ordering::Relaxed);
                Ok(Cursor::new(CONTENT))
            },
        );
        assert!(aborted.err().unwrap().to_string().contains("cancelled"));
        assert_eq!(fs::read(&wrapper)?, b"previous cached wrapper");
        assert_eq!(fs::read_dir(parent)?.count(), 1);
        Ok(())
    }

    fn fixture(loader: ForgeLoader, version: &str, minecraft: &str) -> Result<Value> {
        let installer = loader.installer(minecraft, version);
        let repository = match loader {
            ForgeLoader::Forge => "https://maven.minecraftforge.net/",
            ForgeLoader::NeoForge => "https://maven.neoforged.net/releases/",
        };
        let runtime = artifact(RUNTIME, "https://libraries.minecraft.net/")?;
        Ok(json!({
            "formatVersion": 1, "uid": loader.uid(), "version": version, "mainClass": WRAPPER_CLASS,
            "requires": [{"uid":"net.minecraft","equals":minecraft}],
            "minecraftArguments": format!("--gameDir ${{game_directory}} --fml.mcVersion {minecraft} {} {version} --launchTarget forgeclient", loader.version_flag()),
            "libraries": [artifact(WRAPPER, "https://files.prismlauncher.org/maven/")?, runtime],
            "mavenFiles": [artifact(&installer, repository)?, runtime, artifact(SUPPORT, repository)?],
        }))
    }

    fn artifact(coordinate: &str, base: &str) -> Result<Value> {
        let path = coordinate_path(coordinate)?
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        Ok(json!({"name":coordinate,"downloads":{"artifact":{
            "url":format!("{base}{path}"),"path":path,"size":CONTENT.len(),"sha1":format!("{:x}", Sha1::digest(CONTENT))
        }}}))
    }

    fn profiles(
        loader: ForgeLoader,
        version: &str,
        minecraft: &str,
        profile: &Value,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let bytes = serde_json::to_vec(profile)?;
        let index = json!({"formatVersion":1,"uid":loader.uid(),"name":"Fixture", "versions":[
            {"version":version,"sha256":format!("{:x}", Sha256::digest(&bytes)),"requires":[{"uid":"net.minecraft","equals":minecraft}]}
        ]});
        Ok((serde_json::to_vec(&index)?, bytes))
    }
}
