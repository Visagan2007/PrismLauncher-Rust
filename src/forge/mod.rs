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
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::NamedTempFile;

use crate::meta::{MetaClient, MetaIndex, MetaRequirement};
use crate::system::download_servers;
use crate::system::http::{
    self, DigestKind, DownloadJobOptions, DynamicClientCache, ExpectedHash, TransferError,
};
use crate::system::progress::{TaskProgress, TaskStepHandle};

mod fml;
mod legacy;

pub(crate) use fml::{prepare_legacy_fml_with_progress, supports_legacy_fml};

const METADATA_LIMIT: u64 = 32 * 1024 * 1024;
const WRAPPER_CLASS: &str = "io.github.zekerzhayard.forgewrapper.installer.Main";

static WRAPPER_DOWNLOAD_CLIENT: DynamicClientCache = DynamicClientCache::new();
static LEGACY_DOWNLOAD_CLIENT: DynamicClientCache = DynamicClientCache::new();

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

    fn version_flag(self, loader_version: &str) -> &'static str {
        match self {
            Self::Forge => "--fml.forgeVersion",
            Self::NeoForge if loader_version.starts_with("47.1.") => "--fml.forgeVersion",
            Self::NeoForge => "--fml.neoForgeVersion",
        }
    }

    fn installer(self, minecraft: &str, loader_version: &str) -> String {
        match self {
            Self::Forge => {
                format!("net.minecraftforge:forge:{minecraft}-{loader_version}:installer")
            }
            Self::NeoForge if loader_version.starts_with("47.1.") => {
                format!("net.neoforged:forge:1.20.1-{loader_version}:installer")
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
    // Component compatibility metadata is separate from launch arguments.
    #[serde(default, rename = "conflicts")]
    _conflicts: Vec<MetaRequirement>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Library {
    name: String,
    #[serde(default)]
    downloads: Option<Downloads>,
    #[serde(default)]
    url: Option<String>,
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

#[cfg(test)]
pub(crate) fn prepare_forge(
    loader: ForgeLoader,
    loader_version: &str,
    minecraft_version: &str,
    library_root: &Path,
    client_jar: &Path,
    cancelled: &AtomicBool,
    workers: usize,
) -> Result<PreparedForge> {
    prepare_forge_with_progress(
        loader,
        loader_version,
        minecraft_version,
        library_root,
        client_jar,
        cancelled,
        workers,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_forge_with_progress(
    loader: ForgeLoader,
    loader_version: &str,
    minecraft_version: &str,
    library_root: &Path,
    client_jar: &Path,
    cancelled: &AtomicBool,
    workers: usize,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<PreparedForge> {
    check_cancelled(cancelled)?;
    validate_segment(loader_version)?;
    validate_segment(minecraft_version)?;
    if let Some(p) = progress {
        p.set_status("Downloading required Forge files...");
        p.set_details("");
        p.set_progress(0, None);
    }
    let metadata_base = http::download_servers().metadata_base();
    let cache = metadata_cache_path(library_root, &metadata_base, loader, loader_version)?;
    let (plan, metadata) = load_plan(
        loader,
        loader_version,
        minecraft_version,
        Some(&cache),
        cancelled,
        |is_index| {
            if !is_index {
                return fetch_catalog_component(library_root, loader, loader_version, cancelled);
            }
            fetch_catalog_index(library_root, loader, loader_version, minecraft_version, cancelled)
        },
    )?;
    let downloads = match plan.launch {
        ForgeLaunch::Wrapper(_) => {
            cached_http_client(&WRAPPER_DOWNLOAD_CLIENT, artifact_url_allowed, Duration::from_secs(300))?
        }
        ForgeLaunch::LaunchWrapper => cached_http_client(
            &LEGACY_DOWNLOAD_CLIENT,
            legacy::artifact_url_allowed,
            Duration::from_secs(300),
        )?,
    };
    let prepared = match progress {
        Some(p) => plan.materialize_with_progress(
            library_root,
            client_jar,
            cancelled,
            workers,
            &downloads,
            p,
        )?,
        None => plan.materialize_with_checksum(
            library_root,
            client_jar,
            cancelled,
            workers,
            |artifact| request_artifact(&downloads, artifact),
            |url| read_maven_sha1(&downloads, url),
        )?,
    };
    if let Some(metadata) = metadata
        && let Err(error) = metadata.save(&cache)
    {
        eprintln!("Could not cache verified Forge metadata for offline use: {error:#}");
    }
    Ok(prepared)
}

fn fetch_catalog_index(
    libraries: &Path, loader: ForgeLoader, version: &str, minecraft: &str, cancelled: &AtomicBool,
) -> std::result::Result<Vec<u8>, MetadataError> {
    let root = catalog_root(libraries);
    let fetch = |reload| MetaClient::with_cache(root, reload)
        .fetch_verified_package_index(loader.uid(), Some(cancelled));
    let result = fetch(false).and_then(|index| {
        if release_digest(loader, version, minecraft, &index).is_ok() {
            Ok(index)
        } else {
            check_cancelled(cancelled)?;
            fetch(true)
        }
    });
    result.map_err(metadata_error)
}

fn catalog_root(libraries: &Path) -> &Path {
    libraries.parent().filter(|_| libraries.ends_with("libraries")).unwrap_or(libraries)
}

fn fetch_catalog_component(libraries: &Path, loader: ForgeLoader, version: &str, cancelled: &AtomicBool)
    -> std::result::Result<Vec<u8>, MetadataError> {
    MetaClient::with_cache(catalog_root(libraries), false)
        .fetch_catalog_component(loader.uid(), version, Some(cancelled), |body| {
            let profile: Value = serde_json::from_slice(body)?;
            ensure!(profile["formatVersion"].as_u64() == Some(1) && profile["uid"].as_str() == Some(loader.uid())
                && profile["version"].as_str() == Some(version), "Unexpected Forge component identity");
            Ok(body.to_vec())
        })
        .map_err(metadata_error)
}

fn metadata_error(error: anyhow::Error) -> MetadataError {
    if error.chain().any(|cause| {
        cause.downcast_ref::<reqwest::Error>().is_some_and(|error| {
            !error.is_redirect() && (error.is_connect() || error.is_timeout() || error.is_request() || error.is_body())
        })
    }) {
        MetadataError::Transport(error)
    } else {
        MetadataError::Rejected(error)
    }
}

pub(crate) fn prepare_forge_from_cache(
    loader: ForgeLoader,
    loader_version: &str,
    minecraft_version: &str,
    library_root: &Path,
    client_jar: &Path,
    cancelled: &AtomicBool,
    offline: &crate::minecraft::offline::OfflineFiles,
) -> Result<PreparedForge> {
    check_cancelled(cancelled)?;
    validate_segment(loader_version)?;
    validate_segment(minecraft_version)?;
    let cache = metadata_cache_path(
        library_root, &http::download_servers().metadata_base(), loader, loader_version,
    )?;
    let metadata = ForgeMetadata::read(&cache)
        .with_context(|| format!("Cached Forge metadata is missing or invalid at {}", cache.display()))?;
    let plan = ForgePlan::parse(loader, loader_version, minecraft_version, &metadata.index, &metadata.component)?;
    let libraries = library_root.canonicalize()?;
    for artifact in &plan.artifacts {
        check_cancelled(cancelled)?;
        let path = checked_destination(&libraries, &artifact.path)?;
        offline.check(&path, artifact_is_cached(artifact, &path, cancelled)?);
    }
    build_prepared_forge(&libraries, client_jar, plan.classpath, plan.launch, plan.game_arguments)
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

fn metadata_cache_path(root: &Path, base: &Url, loader: ForgeLoader, version: &str) -> Result<PathBuf> {
    fs::create_dir_all(root)?;
    let root = root.canonicalize()?;
    ensure!(
        local_directory(&fs::symlink_metadata(&root)?),
        "Invalid Forge cache root directory"
    );
    let relative = download_servers::metadata_cache(Path::new(".prism-rust/forge-metadata"), base)
        .join(loader.uid())
        .join(format!("{version}.bin"));
    checked_destination(&root, &relative)
}

impl ForgeMetadata {
    fn read(path: &Path) -> Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        ensure!(
            local_regular_file(&metadata) && (4..=4 + 2 * METADATA_LIMIT).contains(&metadata.len()),
            "Invalid Forge metadata cache file"
        );
        let mut file = open_regular_file(path)?;
        let opened_meta = file.metadata()?;
        ensure!(
            local_regular_file(&opened_meta)
                && (4..=4 + 2 * METADATA_LIMIT).contains(&opened_meta.len()),
            "Invalid Forge metadata cache file"
        );
        let mut length = [0; 4];
        file.read_exact(&mut length)?;
        let index_length = u32::from_le_bytes(length) as u64;
        ensure!(
            index_length <= METADATA_LIMIT && index_length <= opened_meta.len() - 4,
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
                && unique_arg_value(&game_arguments, loader.version_flag(version)) == Some(version),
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

    #[cfg(test)]
    fn materialize<R: Read>(
        self,
        libraries: &Path,
        client_jar: &Path,
        cancelled: &AtomicBool,
        fetch: impl Fn(&Artifact) -> Result<R> + Sync,
    ) -> Result<PreparedForge> {
        self.materialize_with_checksum(
            libraries,
            client_jar,
            cancelled,
            http::DEFAULT_DOWNLOAD_WORKERS,
            fetch,
            |_| anyhow::bail!("Forge artifact is missing SHA-1 integrity metadata"),
        )
    }

    fn materialize_with_checksum<R: Read>(
        self,
        libraries: &Path,
        client_jar: &Path,
        cancelled: &AtomicBool,
        workers: usize,
        fetch: impl Fn(&Artifact) -> Result<R> + Sync,
        fetch_sha1: impl Fn(&Url) -> Result<String> + Sync,
    ) -> Result<PreparedForge> {
        check_cancelled(cancelled)?;
        let client_jar = client_jar
            .canonicalize()
            .context("Open verified Minecraft client JAR")?;
        ensure!(
            local_regular_file(&fs::symlink_metadata(&client_jar)?),
            "Minecraft client JAR is not a regular file"
        );
        fs::create_dir_all(libraries)?;
        let libraries = libraries.canonicalize()?;
        ensure!(
            local_directory(&fs::symlink_metadata(&libraries)?),
            "Invalid Forge libraries cache directory"
        );
        let mut destinations = BTreeSet::new();
        let unique_destinations = self
            .artifacts
            .iter()
            .all(|artifact| destinations.insert(artifact.path.to_string_lossy().to_lowercase()));
        http::download_batch(
            &self.artifacts,
            if unique_destinations { workers } else { 1 },
            |artifact| {
                ensure_cached_artifact_with_checksum(
                    &libraries,
                    artifact,
                    cancelled,
                    &mut |artifact| fetch(artifact),
                    &mut |url| fetch_sha1(url),
                )
                .map(|_| ())
            },
            |_| {},
        )?;
        check_cancelled(cancelled)?;
        let (classpath, launch, game_arguments) = (self.classpath, self.launch, self.game_arguments);
        build_prepared_forge(&libraries, &client_jar, classpath, launch, game_arguments)
    }

    fn materialize_with_progress(
        self,
        libraries: &Path,
        client_jar: &Path,
        cancelled: &AtomicBool,
        workers: usize,
        client: &Client,
        progress: &Arc<TaskProgress>,
    ) -> Result<PreparedForge> {
        check_cancelled(cancelled)?;
        let client_jar = client_jar
            .canonicalize()
            .context("Open verified Minecraft client JAR")?;
        ensure!(
            local_regular_file(&fs::symlink_metadata(&client_jar)?),
            "Minecraft client JAR is not a regular file"
        );
        fs::create_dir_all(libraries)?;
        let libraries = libraries.canonicalize()?;
        ensure!(
            local_directory(&fs::symlink_metadata(&libraries)?),
            "Invalid Forge libraries cache directory"
        );
        let mut destinations = BTreeSet::new();
        let unique_destinations = self
            .artifacts
            .iter()
            .all(|artifact| destinations.insert(artifact.path.to_string_lossy().to_lowercase()));
        let mut pending = Vec::new();
        for artifact in &self.artifacts {
            check_cancelled(cancelled)?;
            let path = checked_destination(&libraries, &artifact.path)?;
            if artifact_is_cached(artifact, &path, cancelled)? {
                continue;
            }
            pending.push((artifact, path));
        }
        if !pending.is_empty() {
            progress.set_status("Downloading required Forge files...");
            progress.set_details("");
            progress.set_progress(0, None);
            if progress.has_started_steps() {
                progress.set_multi_step(true);
            }
            let mut options = DownloadJobOptions::new("Forge files", true);
            options.workers = if !unique_destinations {
                1
            } else if workers > 0 {
                workers.clamp(1, 50)
            } else {
                http::configured_concurrent_downloads()
            };
            http::run_download_job(
                &pending,
                options,
                Some(progress),
                cancelled,
                |(artifact, _)| Some(artifact.url.clone()),
                |(artifact, path), step, cancel| {
                    stream_cached_artifact_with_step(client, artifact, path, cancel, step)
                },
            )?;
        }
        check_cancelled(cancelled)?;
        build_prepared_forge(
            &libraries,
            &client_jar,
            self.classpath,
            self.launch,
            self.game_arguments,
        )
    }
}

fn build_prepared_forge(
    libraries: &Path,
    client_jar: &Path,
    classpath: Vec<(String, PathBuf)>,
    launch: ForgeLaunch,
    game_arguments: Vec<String>,
) -> Result<PreparedForge> {
    let classpath = classpath
        .into_iter()
        .map(|(name, path)| (name, libraries.join(path)))
        .collect();
    let (main_class, append_game_arguments, jvm_args) = match launch {
        ForgeLaunch::Wrapper(installer) => (
            WRAPPER_CLASS,
            false,
            vec![
                property("forgewrapper.librariesDir", libraries),
                property("forgewrapper.installer", &libraries.join(installer)),
                property("forgewrapper.minecraft", client_jar),
                OsString::from("-Dforgewrapper.skipHashCheck=false"),
            ],
        ),
        ForgeLaunch::LaunchWrapper => (legacy::MAIN_CLASS, true, Vec::new()),
    };
    Ok(PreparedForge {
        classpath,
        main_class: main_class.into(),
        game_arguments,
        append_game_arguments,
        jvm_args,
    })
}

impl Artifact {
    fn from_library(library: &Library) -> Result<Self> {
        let path = coordinate_path(&library.name)?;
        let raw = &library
            .downloads
            .as_ref()
            .context("Forge library is missing download metadata")?
            .artifact;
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

fn cached_http_client(
    cache: &DynamicClientCache,
    allowed: fn(&Url) -> bool,
    timeout: Duration,
) -> Result<Arc<Client>> {
    cache.get_or_init(|| http_client(allowed, timeout))
}

fn http_client(allowed: fn(&Url) -> bool, timeout: Duration) -> Result<Client> {
    Ok(crate::system::http::client_builder(
        timeout.max(crate::system::http::configured_timeout()),
    )?
    .redirect(Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 || !allowed(attempt.url()) {
            attempt.error("Forge download redirect left a trusted repository")
        } else {
            attempt.follow()
        }
    }))
    .build()?)
}

fn request_artifact(client: &Client, artifact: &Artifact) -> Result<Response> {
    let response = client
        .get(artifact.url.clone())
        .send()
        .and_then(Response::error_for_status)
        .map_err(reqwest::Error::without_url)
        .context("Request trusted Forge metadata or artifact")?;
    if let Some(len) = response.content_length() {
        if artifact.size > 0 {
            ensure!(
                len == artifact.size,
                "Forge artifact {} declared size {len} does not match expected {}",
                artifact.path.display(),
                artifact.size
            );
        } else {
            ensure!(
                len <= 256 * 1024 * 1024,
                "Forge artifact {} exceeds maximum size ({len} bytes)",
                artifact.path.display()
            );
        }
    }
    Ok(response)
}

fn read_maven_sha1_transfer(
    client: &Client,
    artifact_url: &Url,
    cancelled: &AtomicBool,
) -> std::result::Result<String, TransferError> {
    let checksum_url = Url::parse(&format!("{artifact_url}.sha1"))
        .map_err(|_| TransferError::new(Some(artifact_url), "Invalid Forge checksum URL"))?;
    crate::minecraft::request_maven_sha1(client, &checksum_url, Some(cancelled))
        .map(|hash| hash.to_ascii_lowercase())
        .map_err(|error| {
            if cancelled.load(Ordering::Relaxed) {
                TransferError::cancelled(Some(&checksum_url))
            } else {
                TransferError::from_anyhow(Some(&checksum_url), error)
            }
        })
}

fn read_maven_sha1(client: &Client, artifact_url: &Url) -> Result<String> {
    let checksum_url = Url::parse(&format!("{artifact_url}.sha1"))?;
    crate::minecraft::request_maven_sha1(client, &checksum_url, None)
        .map(|hash| hash.to_ascii_lowercase())
        .with_context(|| format!("Request Forge Maven checksum for {}", artifact_url.path()))
}

#[cfg(test)]
fn read_metadata(
    client: &Client,
    base: &Url,
    url: Url,
    cancelled: &AtomicBool,
) -> std::result::Result<Vec<u8>, MetadataError> {
    check_cancelled(cancelled).map_err(MetadataError::Rejected)?;
    if !download_servers::serves(base, &url) {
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
    if let Some(len) = response.content_length()
        && len > METADATA_LIMIT
    {
        return Err(MetadataError::Rejected(anyhow::anyhow!(
            "Prism loader metadata is too large"
        )));
    }
    let mut response = response.take(METADATA_LIMIT + 1);
    let mut bytes = Vec::new();
    let mut block = [0; 32 * 1024];
    loop {
        check_cancelled(cancelled).map_err(MetadataError::Rejected)?;
        let size = match response.read(&mut block) {
            Ok(0) => break,
            Ok(size) => size,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return Err(MetadataError::Transport(
                    anyhow::Error::new(error).context("Read Prism loader metadata"),
                ));
            }
        };
        if bytes.len().saturating_add(size) as u64 > METADATA_LIMIT {
            return Err(MetadataError::Rejected(anyhow::anyhow!(
                "Prism loader metadata is too large"
            )));
        }
        bytes.extend_from_slice(&block[..size]);
    }
    Ok(bytes)
}

fn local_directory(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        !metadata.is_symlink() && metadata.is_dir()
    }
}

fn local_regular_file(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        !metadata.is_symlink() && metadata.is_file()
    }
}

fn open_regular_file(path: &Path) -> io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    if !local_regular_file(&file.metadata()?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a regular local file",
        ));
    }
    Ok(file)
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
            local_directory(&fs::symlink_metadata(&folder)?),
            "Invalid directory in Forge artifact cache"
        );
    }
    Ok(root.join(relative))
}

fn checksum_sidecar(path: &Path) -> PathBuf {
    let mut raw = path.as_os_str().to_owned();
    raw.push(".sha1");
    PathBuf::from(raw)
}

fn artifact_matches_with_sha1(
    expected_sha1: &str,
    expected_sha256: Option<&str>,
    expected_size: Option<u64>,
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        local_regular_file(&metadata),
        "Expected a regular Forge artifact cache file"
    );
    if expected_size.is_some_and(|size| metadata.len() != size) {
        return Ok(false);
    }
    let file = open_regular_file(path)?;
    ensure!(
        expected_size.is_none_or(|size| matches!(file.metadata(), Ok(m) if m.len() == size)),
        "Forge artifact cache file changed while opening"
    );
    let check_artifact = Artifact {
        path: path.to_path_buf(),
        url: Url::parse("https://localhost/").unwrap(),
        sha1: expected_sha1.to_owned(),
        sha256: expected_sha256.map(str::to_owned),
        size: expected_size.unwrap_or(0),
    };
    digest_stream(file, io::sink(), &check_artifact, cancelled)
}

fn artifact_matches(artifact: &Artifact, path: &Path, cancelled: &AtomicBool) -> Result<bool> {
    artifact_matches_with_sha1(
        &artifact.sha1,
        artifact.sha256.as_deref(),
        (artifact.size > 0).then_some(artifact.size),
        path,
        cancelled,
    )
}

fn artifact_is_cached(artifact: &Artifact, path: &Path, cancelled: &AtomicBool) -> Result<bool> {
    let sidecar = checksum_sidecar(path);
    let expected_size = (artifact.size > 0).then_some(artifact.size);
    if !artifact.sha1.is_empty() {
        artifact_matches_with_sha1(
            &artifact.sha1,
            artifact.sha256.as_deref(),
            expected_size,
            path,
            cancelled,
        )
    } else if let Some(cached_sha1) = fs::read_to_string(&sidecar)
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| valid_digest(s, 40))
    {
        artifact_matches_with_sha1(
            &cached_sha1,
            artifact.sha256.as_deref(),
            expected_size,
            path,
            cancelled,
        )
    } else {
        Ok(false)
    }
}

fn stream_cached_artifact_with_step(
    client: &Client,
    artifact: &Artifact,
    path: &Path,
    cancelled: &AtomicBool,
    step: &TaskStepHandle,
) -> std::result::Result<(), TransferError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(TransferError::cancelled(Some(&artifact.url)));
    }
    let sidecar = checksum_sidecar(path);
    let expected_size = (artifact.size > 0).then_some(artifact.size);
    let resolved_sha1 = if !artifact.sha1.is_empty() {
        artifact.sha1.clone()
    } else {
        let fetched = read_maven_sha1_transfer(client, &artifact.url, cancelled)?;
        let normalized = fetched.trim().to_ascii_lowercase();
        if !valid_digest(&normalized, 40) {
            return Err(TransferError::new(
                Some(&artifact.url),
                "Forge artifact checksum sidecar is not a valid SHA-1 digest",
            ));
        }
        normalized
    };
    let parent = path
        .parent()
        .context("Forge artifact has no parent folder")
        .map_err(|err| TransferError::from_anyhow(Some(&artifact.url), err))?;
    let mut output = NamedTempFile::new_in(parent)
        .map_err(|err| TransferError::from_anyhow(Some(&artifact.url), err.into()))?;
    let response = client
        .get(artifact.url.clone())
        .send()
        .map_err(|err| TransferError::from_reqwest(Some(&artifact.url), err))?;
    let status = response.status();
    if !status.is_success() {
        let retry_after = (status.as_u16() == 429)
            .then(|| {
                response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(http::parse_retry_after)
            })
            .flatten();
        return Err(TransferError::from_http_status(
            Some(&artifact.url),
            status,
            retry_after,
        ));
    }
    const MAX_MAVEN_SIZE: u64 = 256 * 1024 * 1024;
    if let Some(len) = response.content_length() {
        if artifact.size > 0 && len != artifact.size {
            return Err(TransferError::new(
                Some(&artifact.url),
                format!(
                    "Forge artifact {} declared size {len} does not match expected {}",
                    artifact.path.display(),
                    artifact.size
                ),
            ));
        }
        if artifact.size == 0 && len > MAX_MAVEN_SIZE {
            return Err(TransferError::new(
                Some(&artifact.url),
                format!(
                    "Forge artifact {} exceeds maximum size ({len} bytes)",
                    artifact.path.display()
                ),
            ));
        }
    }
    let max_size = if artifact.size > 0 {
        artifact.size
    } else {
        MAX_MAVEN_SIZE
    };
    let written = http::stream_to_file(
        response,
        &mut output,
        max_size,
        expected_size,
        Some(ExpectedHash {
            kind: DigestKind::Sha1,
            hex: &resolved_sha1,
        }),
        Some(cancelled),
        Some(step),
    )
    .map_err(|err| TransferError::from_anyhow(Some(&artifact.url), err))?;
    if written == 0 {
        return Err(TransferError::new(
            Some(&artifact.url),
            format!(
                "Forge artifact failed its SHA-1, pinned SHA-256, or size check: {}",
                artifact.path.display()
            ),
        ));
    }
    if let Some(expected_sha256) = &artifact.sha256 {
        use std::io::{Seek, SeekFrom};
        output
            .as_file_mut()
            .flush()
            .map_err(|err| TransferError::from_anyhow(Some(&artifact.url), err.into()))?;
        output
            .as_file_mut()
            .seek(SeekFrom::Start(0))
            .map_err(|err| TransferError::from_anyhow(Some(&artifact.url), err.into()))?;
        let mut sha256 = Sha256::new();
        let mut buf = [0_u8; 64 * 1024];
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err(TransferError::cancelled(Some(&artifact.url)));
            }
            let n = match output.as_file_mut().read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    return Err(TransferError::from_anyhow(Some(&artifact.url), err.into()));
                }
            };
            sha256.update(&buf[..n]);
        }
        let actual_sha256 = format!("{:x}", sha256.finalize());
        if !actual_sha256.eq_ignore_ascii_case(expected_sha256) {
            return Err(TransferError::new(
                Some(&artifact.url),
                format!(
                    "Forge artifact failed its SHA-1, pinned SHA-256, or size check: {}",
                    artifact.path.display()
                ),
            ));
        }
    }
    output
        .as_file()
        .sync_all()
        .map_err(|err| TransferError::from_anyhow(Some(&artifact.url), err.into()))?;
    if cancelled.load(Ordering::Relaxed) {
        return Err(TransferError::cancelled(Some(&artifact.url)));
    }
    output
        .persist(path)
        .map_err(|err| TransferError::from_anyhow(Some(&artifact.url), err.into()))?;
    if artifact.sha1.is_empty() {
        let _ = fs::write(&sidecar, &resolved_sha1);
    }
    Ok(())
}

fn ensure_cached_artifact<R: Read>(
    root: &Path,
    artifact: &Artifact,
    cancelled: &AtomicBool,
    fetch: &mut impl FnMut(&Artifact) -> Result<R>,
) -> Result<PathBuf> {
    ensure_cached_artifact_with_checksum(root, artifact, cancelled, fetch, &mut |_| {
        anyhow::bail!("Forge artifact is missing SHA-1 integrity metadata")
    })
}

fn ensure_cached_artifact_with_checksum<R: Read>(
    root: &Path,
    artifact: &Artifact,
    cancelled: &AtomicBool,
    fetch: &mut impl FnMut(&Artifact) -> Result<R>,
    fetch_sha1: &mut impl FnMut(&Url) -> Result<String>,
) -> Result<PathBuf> {
    check_cancelled(cancelled)?;
    let path = checked_destination(root, &artifact.path)?;
    let sidecar = checksum_sidecar(&path);
    let expected_size = (artifact.size > 0).then_some(artifact.size);
    let resolved_sha1 = if !artifact.sha1.is_empty() {
        if artifact_matches_with_sha1(
            &artifact.sha1,
            artifact.sha256.as_deref(),
            expected_size,
            &path,
            cancelled,
        )? {
            return Ok(path);
        }
        artifact.sha1.clone()
    } else if let Some(cached_sha1) = fs::read_to_string(&sidecar)
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| valid_digest(s, 40))
        && artifact_matches_with_sha1(
            &cached_sha1,
            artifact.sha256.as_deref(),
            expected_size,
            &path,
            cancelled,
        )?
    {
        return Ok(path);
    } else {
        let fetched = fetch_sha1(&artifact.url)?;
        let normalized = fetched.trim().to_ascii_lowercase();
        ensure!(
            valid_digest(&normalized, 40),
            "Forge artifact checksum sidecar is not a valid SHA-1 digest"
        );
        normalized
    };
    let parent = path
        .parent()
        .context("Forge artifact has no parent folder")?;
    let mut output = NamedTempFile::new_in(parent)?;
    let source = fetch(artifact)
        .with_context(|| format!("Download Forge artifact {}", artifact.path.display()))?;
    let verify_artifact = Artifact {
        path: artifact.path.clone(),
        url: artifact.url.clone(),
        sha1: resolved_sha1.clone(),
        sha256: artifact.sha256.clone(),
        size: artifact.size,
    };
    ensure!(
        digest_stream(source, &mut output, &verify_artifact, cancelled)?,
        "Forge artifact failed its SHA-1, pinned SHA-256, or size check: {}",
        artifact.path.display()
    );
    output.as_file().sync_all()?;
    check_cancelled(cancelled)?;
    output.persist(&path)?;
    if artifact.sha1.is_empty() {
        let _ = fs::write(&sidecar, &resolved_sha1);
    }
    Ok(path)
}

fn digest_stream(
    mut input: impl Read,
    mut output: impl Write,
    artifact: &Artifact,
    cancelled: &AtomicBool,
) -> Result<bool> {
    const MAX_MAVEN_SIZE: u64 = 256 * 1024 * 1024;
    let max_size = if artifact.size > 0 {
        artifact.size
    } else {
        MAX_MAVEN_SIZE
    };
    let mut size = 0_u64;
    let mut sha1 = Sha1::new();
    let mut sha256 = artifact
        .sha256
        .as_ref()
        .map(|expected| (Sha256::new(), expected));
    let mut buffer = [0; 64 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let count = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        };
        size = size
            .checked_add(count as u64)
            .context("Forge artifact size overflow")?;
        if size > max_size {
            return Ok(false);
        }
        sha1.update(&buffer[..count]);
        if let Some((digest, _)) = &mut sha256 {
            digest.update(&buffer[..count]);
        }
        output.write_all(&buffer[..count])?;
    }
    check_cancelled(cancelled)?;
    Ok((artifact.size == 0 || size == artifact.size)
        && size > 0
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
        let _env = crate::build_config::EnvVarGuard::remove("PRISM_META_URL");
        let metadata_base = Url::parse(download_servers::METADATA)?;
        let client = download_servers::metadata_client(&metadata_base)?;
        let cancelled = AtomicBool::new(false);
        for (loader, version, minecraft) in [
            (ForgeLoader::Forge, "47.2.6", "1.20.1"),
            (ForgeLoader::NeoForge, "21.1.180", "1.21.1"),
            (ForgeLoader::Forge, "14.23.5.2855", "1.12.2"),
            (ForgeLoader::Forge, "14.23.5.2860", "1.12.2"),
        ] {
            let base = metadata_base.join(&format!("{}/", loader.uid()))?;
            let index = base.join("index.json")?;
            let component = base.join(&format!("{version}.json"))?;
            let (plan, _) = load_plan(loader, version, minecraft, None, &cancelled, |is_index| {
                read_metadata(
                    &client,
                    &metadata_base,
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
        let cache = metadata_cache_path(directory.path(), &Url::parse(download_servers::METADATA)?, loader, version)?;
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
    fn mirror_metadata_uses_a_separate_offline_cache() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path_for = |base: &str| {
            let url = download_servers::normalize(base).context("Parse test server")?;
            metadata_cache_path(directory.path(), &url, ForgeLoader::Forge, "47.2.6")
        };
        let official = path_for(download_servers::METADATA)?;
        let first = path_for("https://mirror.example/first")?;
        let second = path_for("https://mirror.example/second/")?;
        assert!(official.ends_with(".prism-rust/forge-metadata/net.minecraftforge/47.2.6.bin"));
        assert_ne!(official, first);
        assert_ne!(first, second);
        assert_eq!(first, path_for("http://mirror.example/first/")?);
        Ok(())
    }

    #[test]
    fn metadata_cache_is_not_used_to_mask_live_rejection() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let loader = ForgeLoader::NeoForge;
        let version = "21.1.180";
        let minecraft = "1.21.1";
        let cache = metadata_cache_path(directory.path(), &Url::parse(download_servers::METADATA)?, loader, version)?;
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
            (ForgeLoader::NeoForge, "47.1.106", "1.20.1"),
            (ForgeLoader::NeoForge, "21.1.180", "1.21.1"),
        ] {
            let directory = tempfile::tempdir()?;
            let libraries = directory.path().join("Libraries with spaces");
            let client = directory.path().join("Minecraft client.jar");
            fs::write(&client, b"synthetic Mojang client")?;
            let profile = fixture(loader, version, minecraft)?;
            let (index, bytes) = profiles(loader, version, minecraft, &profile)?;
            let downloads = std::sync::Mutex::new(Vec::new());
            let prepared = ForgePlan::parse(loader, version, minecraft, &index, &bytes)?
                .materialize(&libraries, &client, &AtomicBool::new(false), |artifact| {
                    downloads.lock().unwrap().push(artifact.path.clone());
                    Ok(Cursor::new(CONTENT))
                })?;
            assert_eq!(downloads.into_inner().unwrap().len(), 4);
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
                unique_arg_value(&prepared.game_arguments, loader.version_flag(version)),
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

            let offline = crate::minecraft::offline::OfflineFiles::default();
            let path = metadata_cache_path(&libraries, &http::download_servers().metadata_base(), loader, version)?;
            ForgeMetadata { index, component: bytes }.save(&path)?;
            let cached = prepare_forge_from_cache(
                loader, version, minecraft, &libraries, &client, &AtomicBool::new(false), &offline,
            )?;
            assert!(offline.is_complete());
            assert_eq!(cached.classpath, prepared.classpath);
            fs::remove_file(installer)?;
            prepare_forge_from_cache(
                loader, version, minecraft, &libraries, &client, &AtomicBool::new(false), &offline,
            )?;
            assert!(!offline.is_complete());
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
            "minecraftArguments": format!("--gameDir ${{game_directory}} --fml.mcVersion {minecraft} {} {version} --launchTarget forgeclient", loader.version_flag(version)),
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

    #[test]
    fn prepares_neoforge_1201_legacy_naming_and_modern_neoforge() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let libraries = directory.path().join("libraries");
        let client = directory.path().join("client.jar");
        fs::write(&client, b"synthetic Mojang client")?;

        let version = "47.1.106";
        let minecraft = "1.20.1";
        let repository = "https://maven.neoforged.net/releases/";
        let runtime = artifact(RUNTIME, "https://libraries.minecraft.net/")?;
        let installer_coord = "net.neoforged:forge:1.20.1-47.1.106:installer";
        let profile = json!({
            "formatVersion": 1,
            "uid": "net.neoforged",
            "version": version,
            "mainClass": WRAPPER_CLASS,
            "requires": [{"uid": "net.minecraft", "equals": minecraft}],
            "minecraftArguments": "--gameDir ${game_directory} --fml.mcVersion 1.20.1 --fml.forgeVersion 47.1.106 --launchTarget forgeclient",
            "libraries": [artifact(WRAPPER, "https://files.prismlauncher.org/maven/")?, runtime],
            "mavenFiles": [artifact(installer_coord, repository)?, runtime, artifact(SUPPORT, repository)?],
        });
        let (index, bytes) = profiles(ForgeLoader::NeoForge, version, minecraft, &profile)?;
        let prepared = ForgePlan::parse(ForgeLoader::NeoForge, version, minecraft, &index, &bytes)?
            .materialize(&libraries, &client, &AtomicBool::new(false), |_| {
                Ok(Cursor::new(CONTENT))
            })?;
        assert_eq!(
            unique_arg_value(&prepared.game_arguments, "--fml.forgeVersion"),
            Some("47.1.106")
        );
        let expected_installer = libraries
            .canonicalize()?
            .join(coordinate_path(installer_coord)?);
        assert!(prepared.jvm_args.contains(&property("forgewrapper.installer", &expected_installer)));
        Ok(())
    }

    #[test]
    fn digest_stream_retries_on_interrupted_reads() -> Result<()> {
        struct InterruptedOnceReader<'a> {
            data: &'a [u8],
            pos: usize,
            interrupted: bool,
        }
        impl Read for InterruptedOnceReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "signal"));
                }
                let n = (self.data.len() - self.pos).min(buf.len());
                buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }

        let artifact = Artifact {
            path: PathBuf::from("test.jar"),
            url: Url::parse("https://libraries.minecraft.net/test.jar")?,
            sha1: format!("{:x}", Sha1::digest(CONTENT)),
            sha256: None,
            size: CONTENT.len() as u64,
        };
        let mut out = Vec::new();
        let ok = digest_stream(
            InterruptedOnceReader {
                data: CONTENT,
                pos: 0,
                interrupted: false,
            },
            &mut out,
            &artifact,
            &AtomicBool::new(false),
        )?;
        assert!(ok);
        assert_eq!(out, CONTENT);
        Ok(())
    }

    #[test]
    fn read_metadata_checks_content_length_and_routes_meta_base() -> Result<()> {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let base = Url::parse(&format!("http://{addr}/v1/"))?;
        let url = base.join("net.minecraftforge/index.json")?;

        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                line.clear();
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: 40000000\r\nConnection: close\r\n\r\n"
            );
            req_line
        });

        let client = crate::system::http::direct_test_client(Duration::from_secs(5));
        let err = match read_metadata(&client, &base, url, &AtomicBool::new(false)) {
            Ok(_) => anyhow::bail!("expected Content-Length rejection"),
            Err(MetadataError::Transport(err) | MetadataError::Rejected(err)) => err,
        };
        let req_line = worker.join().unwrap();
        assert!(req_line.contains("/v1/net.minecraftforge/index.json"));
        assert!(
            format!("{err:#}").contains("too large"),
            "expected Content-Length pre-check rejection, got: {err:#}"
        );
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn rejects_directory_junctions_and_symlinks_in_cache() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("libs");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&root)?;
        fs::create_dir_all(&outside)?;
        let link = root.join(".prism-rust");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link)?;
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .output()?;
            assert!(status.status.success(), "mklink /J failed: {:?}", status);
        }

        assert!(
            metadata_cache_path(&root, &Url::parse(download_servers::METADATA)?, ForgeLoader::Forge, "47.2.6").is_err(),
            "metadata_cache_path must reject symlink/junction directory"
        );

        // prepare_forge must propagate the cache directory failure instead of discarding it.
        let client_jar = dir.path().join("client.jar");
        fs::write(&client_jar, b"client")?;
        let _env = crate::build_config::tests::EnvVarGuard::set(
            "PRISM_META_URL",
            "http://127.0.0.1:1/v1/",
        );
        let err = prepare_forge(
            ForgeLoader::Forge,
            "47.2.6",
            "1.20.1",
            &root,
            &client_jar,
            &AtomicBool::new(false),
            http::DEFAULT_DOWNLOAD_WORKERS,
        )
        .err()
        .unwrap();
        assert!(
            format!("{err:#}").contains("Invalid directory"),
            "prepare_forge must surface cache path error, got: {err:#}"
        );
        Ok(())
    }
}
