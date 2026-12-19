use std::{
    fs::{self},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Url, blocking::Client};
use serde::Deserialize;
use tempfile::NamedTempFile;

use super::{
    Artifact, ForgeLoader, ForgeMetadata, Library, artifact_matches, check_cancelled,
    checked_destination, coordinate_path, digest_stream, ensure_cached_artifact, fetch_catalog_component, fetch_catalog_index, load_verified_plan,
    local_directory, metadata_cache_path, open_regular_file,
    release_digest, request_artifact, stream_cached_artifact_with_step,
    trusted_https, valid_digest, validate_segment, verify_minecraft, verify_profile_digest,
};
use crate::meta::MetaRequirement;
use crate::minecraft::offline::OfflineFiles;
use crate::system::download_servers;
use crate::system::http::{self, DownloadJobOptions};
use crate::system::progress::TaskProgress;

const FORGE_HOST: &str = "maven.minecraftforge.net";

#[derive(Clone, Copy)]
struct PinnedLibrary {
    name: &'static str,
    size: u64,
    sha1: &'static str,
    sha256: &'static str,
}

// SHA-1 values are pinned by VersionFilterData.cpp. Lengths and SHA-256 values
// were measured on the official Prism assets after checking those SHA-1 values.
const ARGO: PinnedLibrary = PinnedLibrary {
    name: "argo-2.25.jar",
    size: 123_642,
    sha1: "bb672829fde76cb163004752b86b0484bd0a7f4b",
    sha256: "23c0d36b2a2fb96e4ade1f5f9773a3a4995b72de730a40519b5b85f4139e4f20",
};
const GUAVA: PinnedLibrary = PinnedLibrary {
    name: "guava-12.0.1.jar",
    size: 1_795_932,
    sha1: "b8e78b9af7bf45900e14c6f958486b6ca682195f",
    sha256: "ec7f9928bc0cd5ca36b32bc3965055c49843d69ac1a9ccf380fdcc3f686af7fc",
};
const ASM: PinnedLibrary = PinnedLibrary {
    name: "asm-all-4.0.jar",
    size: 212_767,
    sha1: "98308890597acb64047f7e896638e0d98753ae82",
    sha256: "3a927e615f0b521ea10e051d38030cc50a7cd2bc8f716b959050c178792b6e82",
};
const BEFORE_14: &[PinnedLibrary] = &[ARGO, GUAVA, ASM];
const SERIES_14: &[PinnedLibrary] = &[
    ARGO,
    GUAVA,
    ASM,
    PinnedLibrary {
        name: "bcprov-jdk15on-147.jar",
        size: 1_997_327,
        sha1: "b6f5d9926b0afbde9f4dbe3db88c5247be7794bb",
        sha256: "7fb12d09f041c294f08a0a51a2808438092273b51628eecaf2e0d0030b7556f5",
    },
];
const SERIES_15: &[PinnedLibrary] = &[
    PinnedLibrary {
        name: "argo-small-3.2.jar",
        size: 91_333,
        sha1: "58912ea2858d168c50781f956fa5b59f0f7c6b51",
        sha256: "9a3d63f25122930933b901e5bff0567cc6a09c0de28ca3a05f84ca95a9d822c6",
    },
    PinnedLibrary {
        name: "guava-14.0-rc3.jar",
        size: 2_189_140,
        sha1: "931ae21fa8014c3ce686aaa621eae565fefb1a6a",
        sha256: "0c77cd986e6addd3a7a2daf8cdd0df76d28f21c1c3cc0d4d1c70855ab482b373",
    },
    PinnedLibrary {
        name: "asm-all-4.1.jar",
        size: 214_592,
        sha1: "054986e962b88d8660ae4566475658469595ef58",
        sha256: "165b583b0b548405dd97019666f94a86ee1d1e3af227ae4dc82c6e27d6885bb1",
    },
    PinnedLibrary {
        name: "bcprov-jdk15on-148.jar",
        size: 2_318_161,
        sha1: "960dea7c9181ba0b17e8bab0c06a43f0a5f04e65",
        sha256: "804b7e2e3b9ac771dfd3b43de16666ac6008f8600f48f28ddc94e39a114e2288",
    },
    PinnedLibrary {
        name: "scala-library.jar",
        size: 7_114_640,
        sha1: "458d046151ad179c85429ed7420ffb1eaf6ddf85",
        sha256: "b616fa1b3c22c66b50cb6ca28dff6c6341f2ac1cba170ebaa0a7b5d09c220af8",
    },
];
const DEOBFUSCATION: &[PinnedLibrary] = &[
    PinnedLibrary {
        name: "deobfuscation_data_1.5.zip",
        size: 200_547,
        sha1: "5f7c142d53776f16304c0bbe10542014abad6af8",
        sha256: "03d159beb025971d84acd7454b181e3e5549629c4ebda371d4cf4588412802fd",
    },
    PinnedLibrary {
        name: "deobfuscation_data_1.5.1.zip",
        size: 200_886,
        sha1: "22e221a0d89516c1f721d6cab056a7e37471d0a6",
        sha256: "4c3b840f36846e94b3d40d44595849cd605a1a96b96cd4fa9d8ab58ded2b6a4a",
    },
    PinnedLibrary {
        name: "deobfuscation_data_1.5.2.zip",
        size: 201_404,
        sha1: "446e55cd986582c70fcf12cb27bc00114c5adfd9",
        sha256: "538fcf0fa9c033f0ed81db06852a652de5cac42acc58c6c5aa221ba1f866d1ec",
    },
];

fn pinned_libraries(minecraft: &str) -> Result<Vec<PinnedLibrary>> {
    Ok(match minecraft {
        "1.3.2" => BEFORE_14.to_vec(),
        "1.4" | "1.4.1" | "1.4.2" | "1.4.3" | "1.4.4" | "1.4.5" | "1.4.6" | "1.4.7" => {
            SERIES_14.to_vec()
        }
        "1.5" | "1.5.1" | "1.5.2" => {
            let deobfuscation = match minecraft {
                "1.5" => DEOBFUSCATION[0],
                "1.5.1" => DEOBFUSCATION[1],
                _ => DEOBFUSCATION[2],
            };
            let mut libraries = SERIES_15.to_vec();
            libraries.insert(4, deobfuscation);
            libraries
        }
        _ => bail!("Minecraft {minecraft} has no pinned pre-LaunchWrapper FML dependencies"),
    })
}

pub(crate) fn supports_legacy_fml(minecraft: &str) -> bool {
    pinned_libraries(minecraft).is_ok()
}

#[derive(Debug)]
pub(crate) struct PreparedLegacyFml {
    pub(crate) jar_mod: PathBuf,
    #[cfg(any(test, debug_assertions))]
    pub(crate) lib_dir: PathBuf,
}

struct Plan {
    jar_mod: Artifact,
    libraries: Vec<Artifact>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FmlProfile {
    format_version: u32,
    uid: String,
    version: String,
    #[serde(rename = "+traits")]
    traits: Vec<String>,
    requires: Vec<MetaRequirement>,
    // Component compatibility metadata is separate from the FML launch plan.
    #[serde(default, rename = "conflicts")]
    _conflicts: Vec<MetaRequirement>,
    jar_mods: Vec<Library>,
    #[serde(rename = "name")]
    _name: Option<String>,
    #[serde(rename = "order")]
    _order: Option<u32>,
    #[serde(rename = "releaseTime")]
    _release_time: Option<String>,
}

/// Prepares legacy Forge archives without modifying the client JAR or starting
/// the legacy Java bootstrap.
#[cfg(test)]
pub(crate) fn prepare_legacy_fml(
    forge_version: &str,
    minecraft: &str,
    cache_root: &Path,
    game_dir: &Path,
    cancelled: &AtomicBool,
) -> Result<PreparedLegacyFml> {
    prepare_legacy_fml_with_progress(
        forge_version,
        minecraft,
        cache_root,
        game_dir,
        cancelled,
        None,
        None,
    )
}

/// Prepares legacy Forge archives while reporting progress to `TaskProgress`.
pub(crate) fn prepare_legacy_fml_with_progress(
    forge_version: &str,
    minecraft: &str,
    cache_root: &Path,
    game_dir: &Path,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    offline: Option<&OfflineFiles>,
) -> Result<PreparedLegacyFml> {
    check_cancelled(cancelled)?;
    validate_segment(forge_version)?;
    if let Some(p) = progress {
        p.set_status("Checking/Downloading FML libraries...");
        p.set_details("");
        p.set_progress(0, None);
    }
    let pinned = pinned_libraries(minecraft)?;
    let loader = ForgeLoader::Forge;
    let servers = http::download_servers();
    let metadata_base = servers.metadata_base();
    let fml_base = servers.legacy_fml_base();
    let cache_path = metadata_cache_path(cache_root, &metadata_base, loader, forge_version)?;
    if let Some(offline) = offline {
        let metadata = ForgeMetadata::read(&cache_path)
            .with_context(|| format!("Cached FML metadata is missing or invalid at {}", cache_path.display()))?;
        let plan = Plan::parse(forge_version, minecraft, &metadata.index, &metadata.component, &pinned, &fml_base)?;
        return plan.materialize_from_cache(cache_root, game_dir, cancelled, offline);
    }
    let (plan, metadata) = load_verified_plan(
        loader,
        forge_version,
        minecraft,
        Some(&cache_path),
        cancelled,
        |is_index| {
            if is_index {
                fetch_catalog_index(cache_root, loader, forge_version, minecraft, cancelled)
            } else {
                fetch_catalog_component(cache_root, loader, forge_version, cancelled)
            }
        },
        |index, bytes| Plan::parse(forge_version, minecraft, index, bytes, &pinned, &fml_base),
    )?;
    let downloads = download_servers::client(
        http::client_builder(http::configured_timeout().max(Duration::from_secs(120)))?,
        move |url| artifact_url_allowed(&fml_base, url),
    )?;
    let prepared = match progress {
        Some(p) => plan.materialize_with_progress(cache_root, game_dir, cancelled, &downloads, p)?,
        None => plan.materialize(cache_root, game_dir, cancelled, |artifact| {
            request_artifact(&downloads, artifact)
        })?,
    };
    if let Some(metadata) = metadata
        && let Err(error) = metadata.save(&cache_path)
    {
        eprintln!("Could not cache verified legacy Forge metadata for offline use: {error:#}");
    }
    Ok(prepared)
}

impl Plan {
    fn parse(
        forge_version: &str,
        minecraft: &str,
        index: &[u8],
        bytes: &[u8],
        pinned: &[PinnedLibrary],
        fml_base: &Url,
    ) -> Result<Self> {
        verify_profile_digest(
            bytes,
            &release_digest(ForgeLoader::Forge, forge_version, minecraft, index)?,
        )?;
        let profile: FmlProfile =
            serde_json::from_slice(bytes).context("Read legacy FML profile")?;
        ensure!(
            profile.format_version == 1
                && profile.uid == ForgeLoader::Forge.uid()
                && profile.version == forge_version,
            "Legacy Forge profile has the wrong identity"
        );
        verify_minecraft(&profile.requires, minecraft)?;
        ensure!(
            profile.requires.len() == 1
                && profile.traits == ["legacyFML"]
                && profile.jar_mods.len() == 1,
            "Legacy FML profile has unsupported requirements, traits, or jar mods"
        );
        let library = &profile.jar_mods[0];
        let coordinate = format!("net.minecraftforge:forge:{minecraft}-{forge_version}:universal");
        ensure!(
            library.name == coordinate
                && library.rules.is_empty()
                && library.natives.is_empty()
                && library.extra.is_empty()
                && library
                    .downloads
                    .as_ref()
                    .is_none_or(|downloads| downloads.extra.is_empty()),
            "Legacy Forge profile requires an unsupported jar mod"
        );
        let path = coordinate_path(&format!("{coordinate}@zip"))?;
        let artifact = &library
            .downloads
            .as_ref()
            .context("Legacy Forge jar mod is missing download metadata")?
            .artifact;
        let relative = path.to_string_lossy().replace('\\', "/");
        let url = Url::parse(&artifact.url).context("Invalid legacy Forge jar mod URL")?;
        ensure!(
            artifact.path.as_deref().is_none_or(|path| path == relative)
                && forge_jar_url_allowed(&url)
                && url.host_str() == Some(FORGE_HOST)
                && url.path().strip_prefix('/') == Some(&relative),
            "Legacy Forge jar mod URL disagrees with its Maven coordinate"
        );
        ensure!(
            valid_digest(&artifact.sha1, 40) && (1..=16 * 1024 * 1024).contains(&artifact.size),
            "Legacy Forge jar mod has invalid integrity metadata"
        );
        let libraries = pinned
            .iter()
            .map(|library| {
                Ok(Artifact {
                    path: Path::new("fmllibs").join(library.name),
                    url: fml_base.join(library.name)?,
                    sha1: library.sha1.into(),
                    sha256: Some(library.sha256.into()),
                    size: library.size,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            jar_mod: Artifact {
                path: Path::new("libraries").join(path),
                url,
                sha1: artifact.sha1.clone(),
                sha256: None,
                size: artifact.size,
            },
            libraries,
        })
    }

    fn materialize_from_cache(
        &self,
        cache_root: &Path,
        game_dir: &Path,
        cancelled: &AtomicBool,
        offline: &OfflineFiles,
    ) -> Result<PreparedLegacyFml> {
        let cache_root = cache_root.canonicalize()?;
        ensure!(
            local_directory(&fs::symlink_metadata(game_dir)?),
            "Expected a local directory for the Minecraft instance"
        );
        let game_dir = game_dir.canonicalize()?;
        let lib_dir = game_dir.join("lib");
        let jar_mod = checked_destination(&cache_root, &self.jar_mod.path)?;
        offline.check(&jar_mod, artifact_matches(&self.jar_mod, &jar_mod, cancelled)?);
        let mut sources = Vec::new();
        for (artifact, destination) in self.missing_instance_libraries(&lib_dir, cancelled)? {
            check_cancelled(cancelled)?;
            let path = checked_destination(&cache_root, &artifact.path)?;
            if offline.check(&path, artifact_matches(artifact, &path, cancelled)?) {
                sources.push((artifact, path, destination));
            }
        }
        if offline.is_complete() {
            stage_fml_sources(&game_dir, &lib_dir, &sources, cancelled)?;
        }
        Ok(PreparedLegacyFml {
            jar_mod,
            #[cfg(any(test, debug_assertions))]
            lib_dir,
        })
    }

    fn missing_instance_libraries(
        &self, lib_dir: &Path, cancelled: &AtomicBool,
    ) -> Result<Vec<(&Artifact, PathBuf)>> {
        match fs::symlink_metadata(lib_dir) {
            Ok(metadata) => ensure!(local_directory(&metadata), "Invalid instance FML library folder"),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let mut missing = Vec::new();
        for artifact in &self.libraries {
            check_cancelled(cancelled)?;
            let name = artifact.path.file_name().context("No FML library filename")?;
            let path = lib_dir.join(name);
            match fs::symlink_metadata(&path) {
                Ok(_) => ensure!(
                    artifact_matches(artifact, &path, cancelled)?,
                    "Existing instance FML library differs from the pinned file: {}",
                    path.display(),
                ),
                Err(error) if error.kind() == ErrorKind::NotFound => missing.push((artifact, path)),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(missing)
    }

    fn materialize<R: Read>(
        &self,
        cache_root: &Path,
        game_dir: &Path,
        cancelled: &AtomicBool,
        mut fetch: impl FnMut(&Artifact) -> Result<R>,
    ) -> Result<PreparedLegacyFml> {
        check_cancelled(cancelled)?;
        ensure!(
            local_directory(&fs::symlink_metadata(game_dir)?),
            "Expected a local directory for the Minecraft instance"
        );
        let game_dir = game_dir.canonicalize()?;
        let lib_dir = game_dir.join("lib");
        let missing = self.missing_instance_libraries(&lib_dir, cancelled)?;

        fs::create_dir_all(cache_root)?;
        let cache_root = cache_root.canonicalize()?;
        let jar_mod = ensure_cached_artifact(&cache_root, &self.jar_mod, cancelled, &mut fetch)?;
        let mut sources = Vec::new();
        for (artifact, destination) in missing {
            let cache_path = ensure_cached_artifact(&cache_root, artifact, cancelled, &mut fetch)?;
            sources.push((artifact, cache_path, destination));
        }
        stage_fml_sources(&game_dir, &lib_dir, &sources, cancelled)?;
        Ok(PreparedLegacyFml {
            jar_mod,
            #[cfg(any(test, debug_assertions))]
            lib_dir,
        })
    }

    fn materialize_with_progress(
        &self,
        cache_root: &Path,
        game_dir: &Path,
        cancelled: &AtomicBool,
        client: &Client,
        progress: &Arc<TaskProgress>,
    ) -> Result<PreparedLegacyFml> {
        check_cancelled(cancelled)?;
        ensure!(
            local_directory(&fs::symlink_metadata(game_dir)?),
            "Expected a local directory for the Minecraft instance"
        );
        let game_dir = game_dir.canonicalize()?;
        let lib_dir = game_dir.join("lib");
        let missing = self.missing_instance_libraries(&lib_dir, cancelled)?;

        fs::create_dir_all(cache_root)?;
        let cache_root = cache_root.canonicalize()?;
        let jar_mod = checked_destination(&cache_root, &self.jar_mod.path)?;
        let mut pending = Vec::new();
        if !artifact_matches(&self.jar_mod, &jar_mod, cancelled)? {
            pending.push((&self.jar_mod, jar_mod.clone()));
        }
        let mut sources = Vec::new();
        for (artifact, destination) in missing {
            let cache_path = checked_destination(&cache_root, &artifact.path)?;
            if !artifact_matches(artifact, &cache_path, cancelled)? {
                pending.push((artifact, cache_path.clone()));
            }
            sources.push((artifact, cache_path, destination));
        }
        if !pending.is_empty() {
            progress.set_status("Checking/Downloading FML libraries...");
            progress.set_details("");
            progress.set_progress(0, None);
            if progress.has_started_steps() {
                progress.set_multi_step(true);
            }
            let options = DownloadJobOptions::new("FML libraries", true);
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
        stage_fml_sources(&game_dir, &lib_dir, &sources, cancelled)?;
        Ok(PreparedLegacyFml {
            jar_mod,
            #[cfg(any(test, debug_assertions))]
            lib_dir,
        })
    }
}

fn stage_fml_sources(
    game_dir: &Path,
    lib_dir: &Path,
    sources: &[(&Artifact, PathBuf, PathBuf)],
    cancelled: &AtomicBool,
) -> Result<()> {
    for (artifact, cache_path, destination) in sources {
        check_cancelled(cancelled)?;
        let relative = destination.strip_prefix(game_dir)?;
        let destination = checked_destination(game_dir, relative)?;
        ensure!(
            local_directory(&fs::symlink_metadata(lib_dir)?),
            "Invalid instance FML library folder"
        );
        let mut output = NamedTempFile::new_in(lib_dir)?;
        ensure!(
            digest_stream(open_regular_file(cache_path)?, &mut output, artifact, cancelled)?,
            "Cached FML library changed before copying: {}",
            destination.display()
        );
        output.as_file().sync_all()?;
        check_cancelled(cancelled)?;
        match output.persist_noclobber(&destination) {
            Ok(_) => {}
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => ensure!(
                artifact_matches(artifact, &destination, cancelled)?,
                "An existing instance FML library differs from the pinned file: {}",
                destination.display()
            ),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn forge_jar_url_allowed(url: &Url) -> bool {
    trusted_https(url) && url.host_str() == Some(FORGE_HOST) && url
            .path()
            .strip_prefix("/net/minecraftforge/forge/")
            .is_some_and(|path| {
                let Some((version, filename)) = path.split_once('/') else {
                    return false;
                };
                let name = format!("forge-{version}-universal.zip");
                validate_segment(version).is_ok() && filename == name
            })
}

fn artifact_url_allowed(base: &Url, url: &Url) -> bool {
    forge_jar_url_allowed(url)
        || (download_servers::serves(base, url) && SERIES_14
            .iter().chain(SERIES_15).chain(DEOBFUSCATION)
            .any(|library| url.path().strip_prefix(base.path()) == Some(library.name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use sha1::{Digest, Sha1};
    use sha2::Sha256;
    use std::io::Cursor;

    const FORGE: &str = "7.8.1.738";
    const MINECRAFT: &str = "1.5.2";
    const CONTENT: &[u8] = b"verified synthetic FML archive";
    const TEST_LIBRARY: &str = "argo-small-3.2.jar";

    fn fixture() -> Value {
        let version = format!("{MINECRAFT}-{FORGE}");
        json!({
            "uid": "net.minecraftforge",
            "version": FORGE,
            "formatVersion": 1,
            "name": "Legacy Forge test",
            "order": 5,
            "+traits": ["legacyFML"],
            "requires": [{"uid":"net.minecraft","equals":MINECRAFT}],
            "conflicts": [
                {"uid":"net.neoforged"},
                {"uid":"net.fabricmc.fabric-loader"},
                {"uid":"org.quiltmc.quilt-loader"}
            ],
            "jarMods": [{
                "name": format!("net.minecraftforge:forge:{version}:universal"),
                "downloads": {"artifact": {
                    "url": format!("https://{FORGE_HOST}/net/minecraftforge/forge/{version}/forge-{version}-universal.zip"),
                    "size": CONTENT.len(),
                    "sha1": format!("{:x}", Sha1::digest(CONTENT)),
                }}
            }]
        })
    }

    fn plan(profile: &Value) -> Result<Plan> {
        plan_for_server(profile, &Url::parse(download_servers::LEGACY_FML)?)
    }

    fn plan_for_server(profile: &Value, base: &Url) -> Result<Plan> {
        let bytes = serde_json::to_vec(profile)?;
        let index = serde_json::to_vec(&json!({
            "formatVersion": 1,
            "name": "Forge",
            "uid": "net.minecraftforge",
            "versions": [{
                "version": FORGE,
                "requires": [{"uid":"net.minecraft","equals":MINECRAFT}],
                "sha256": format!("{:x}", Sha256::digest(&bytes)),
            }]
        }))?;
        let mut plan = Plan::parse(
            FORGE,
            MINECRAFT,
            &index,
            &bytes,
            &pinned_libraries(MINECRAFT)?,
            base,
        )?;
        for library in &mut plan.libraries {
            library.size = CONTENT.len() as u64;
            library.sha1 = format!("{:x}", Sha1::digest(CONTENT));
            library.sha256 = Some(format!("{:x}", Sha256::digest(CONTENT)));
        }
        Ok(plan)
    }

    #[test]
    fn maps_the_upstream_fml_sets() -> Result<()> {
        assert_eq!(pinned_libraries("1.3.2")?.len(), 3);
        for minecraft in [
            "1.4", "1.4.1", "1.4.2", "1.4.3", "1.4.4", "1.4.5", "1.4.6", "1.4.7",
        ] {
            assert_eq!(pinned_libraries(minecraft)?.len(), 4);
        }
        for minecraft in ["1.5", "1.5.1", MINECRAFT] {
            let libraries = pinned_libraries(minecraft)?;
            assert_eq!(libraries.len(), 6);
            assert_eq!(
                libraries[4].name,
                format!("deobfuscation_data_{minecraft}.zip")
            );
        }
        assert!(pinned_libraries("1.6.1").is_err());
        Ok(())
    }

    #[test]
    fn fml_mirror_routes_only_pinned_library_paths() -> Result<()> {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = Url::parse(&format!("http://{}/legacy/files/", listener.local_addr()?))?;
        let url = base.join(TEST_LIBRARY)?;
        assert!(artifact_url_allowed(&base, &url));
        assert!(!artifact_url_allowed(&base, &base.join("../argo-small-3.2.jar")?));
        assert!(!artifact_url_allowed(&base, &base.join("unverified.jar")?));
        assert!(!artifact_url_allowed(&base, &base.join("argo-small-3.2.jar?unexpected=1")?));

        let temp = tempfile::tempdir()?;
        let game = temp.path().join("minecraft");
        fs::create_dir(&game)?;
        let mut plan = plan_for_server(&fixture(), &base)?;
        plan.libraries.retain(|part| part.url == url);
        assert_eq!(plan.libraries.len(), 1);
        let seeded_jar = temp.path().join(&plan.jar_mod.path);
        fs::create_dir_all(seeded_jar.parent().unwrap())?;
        fs::write(seeded_jar, CONTENT)?;

        let server = std::thread::spawn(move || -> std::io::Result<String> {
            let (mut stream, _) = listener.accept()?;
            let mut request = BufReader::new(&mut stream);
            let mut request_line = String::new();
            request.read_line(&mut request_line)?;
            loop {
                let mut header = String::new();
                if request.read_line(&mut header)? == 0 || header == "\r\n" {
                    break;
                }
            }
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", CONTENT.len())?;
            stream.write_all(CONTENT)?;
            Ok(request_line)
        });
        let client = download_servers::client(
            http::direct_test_client_builder(Duration::from_secs(5)),
            move |url| artifact_url_allowed(&base, url),
        )?;
        let progress = TaskProgress::noop();
        let prepared = plan.materialize_with_progress(temp.path(), &game, progress.cancelled_flag(), &client, &progress)?;
        assert_eq!(fs::read(prepared.lib_dir.join(TEST_LIBRARY))?, CONTENT);
        assert!(server.join().unwrap()?.starts_with(&format!("GET /legacy/files/{TEST_LIBRARY} ")));
        Ok(())
    }

    #[test]
    fn stages_the_universal_zip_and_reuses_verified_local_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let game = temp.path().join("minecraft");
        let cache = temp.path().join("cache");
        fs::create_dir(&game)?;
        let plan = plan(&fixture())?;
        let cancelled = AtomicBool::new(false);
        let mut downloads = 0;
        let prepared = plan.materialize(&cache, &game, &cancelled, |_| {
            downloads += 1;
            Ok(Cursor::new(CONTENT))
        })?;
        assert_eq!(downloads, 7);
        assert_eq!(fs::read(&prepared.jar_mod)?, CONTENT);
        assert_eq!(prepared.jar_mod.extension().unwrap(), "zip");
        assert_eq!(prepared.lib_dir, game.canonicalize()?.join("lib"));
        assert_eq!(fs::read(prepared.lib_dir.join(TEST_LIBRARY))?, CONTENT);
        fs::remove_file(prepared.lib_dir.join(TEST_LIBRARY))?;
        let repeated =
            plan.materialize(&cache, &game, &cancelled, |_| -> Result<Cursor<&[u8]>> {
                bail!("verified files should already be cached")
            })?;
        assert_eq!(fs::read(repeated.lib_dir.join(TEST_LIBRARY))?, CONTENT);
        fs::remove_file(repeated.lib_dir.join(TEST_LIBRARY))?;
        let offline = OfflineFiles::default();
        let staged = plan.materialize_from_cache(&cache, &game, &cancelled, &offline)?;
        assert!(offline.is_complete());
        assert_eq!(fs::read(staged.lib_dir.join(TEST_LIBRARY))?, CONTENT);
        fs::remove_file(staged.lib_dir.join(TEST_LIBRARY))?;
        fs::remove_file(cache.join("fmllibs").join(TEST_LIBRARY))?;
        plan.materialize_from_cache(&cache, &game, &cancelled, &offline)?;
        assert!(!offline.is_complete());
        assert!(!staged.lib_dir.join(TEST_LIBRARY).exists());
        Ok(())
    }

    #[test]
    fn preserves_user_files_and_stages_nothing_if_a_dependency_fails_validation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let game = temp.path().join("minecraft");
        let lib = game.join("lib");
        let cache = temp.path().join("cache");
        fs::create_dir_all(&lib)?;
        let conflict = lib.join(TEST_LIBRARY);
        fs::write(&conflict, b"custom library")?;
        let mut plan = plan(&fixture())?;
        let cancelled = AtomicBool::new(false);
        let result = plan.materialize(&cache, &game, &cancelled, |_| -> Result<Cursor<&[u8]>> {
            panic!("unexpected download before conflict is reported")
        });
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("differs from the pinned file")
        );
        assert_eq!(fs::read(&conflict)?, b"custom library");
        fs::remove_file(&conflict)?;
        plan.libraries[5].sha256 = Some("0".repeat(64));
        let result = plan.materialize(&cache, &game, &cancelled, |_| Ok(Cursor::new(CONTENT)));
        assert!(result.unwrap_err().to_string().contains("SHA-256"));
        assert_eq!(fs::read_dir(lib)?.count(), 0);
        Ok(())
    }

    #[test]
    fn rejects_unexpected_bootstrap_metadata_and_unsafe_artifacts() -> Result<()> {
        let mut changed = fixture();
        changed["mainClass"] = json!("some.EntryPoint");
        assert!(plan(&changed).is_err());
        let mut changed = fixture();
        changed["conflicts"] = json!([{"equals":"1.0"}]);
        assert!(plan(&changed).is_err());
        let mut changed = fixture();
        changed["jarMods"][0]["downloads"]["artifact"]["url"] = json!(
            "https://maven.minecraftforge.net/net/minecraftforge/forge/other/forge-other-universal.zip"
        );
        assert!(plan(&changed).is_err());
        let mut changed = fixture();
        changed["jarMods"][0]["downloads"]["artifact"]["size"] = json!(17 * 1024 * 1024);
        assert!(plan(&changed).is_err());
        for url in [
            "https://files.prismlauncher.org/fmllibs/wrong.jar",
            "https://files.prismlauncher.org/fmllibs/asm-all-4.1.jar?other=true",
            "http://files.prismlauncher.org/fmllibs/asm-all-4.1.jar",
            "https://maven.minecraftforge.net/net/minecraftforge/forge/1.5.2-forge/installer.jar",
        ] {
            assert!(!artifact_url_allowed(&Url::parse(download_servers::LEGACY_FML)?, &Url::parse(url)?));
        }
        Ok(())
    }

    #[test]
    #[ignore = "Downloads official legacy Forge preparation files into an isolated directory"]
    fn live_official_fml_and_universal_zip_preparation() -> Result<()> {
        let _env = crate::build_config::EnvVarGuard::remove("PRISM_META_URL");
        let temp = tempfile::tempdir()?;
        for (minecraft, forge, library_count) in [
            ("1.3.2", "4.0.0.188", 3),
            ("1.4.7", "6.6.0.490", 4),
            ("1.5.1", "7.7.0.600", 6),
            (MINECRAFT, FORGE, 6),
        ] {
            let game = temp.path().join(minecraft);
            fs::create_dir(&game)?;
            let prepared = prepare_legacy_fml(forge, minecraft, temp.path(), &game, &AtomicBool::new(false))
                .with_context(|| format!("Prepare Forge {forge} for Minecraft {minecraft}"))?;
            assert!(prepared.jar_mod.is_file());
            assert_eq!(fs::read_dir(prepared.lib_dir)?.count(), library_count);
        }
        Ok(())
    }
}
