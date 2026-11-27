use anyhow::{Context, Result, bail, ensure};
use md5::Md5;
use reqwest::{
    Url,
    blocking::{Client, Response},
    redirect::Policy,
};
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use zip::ZipArchive;

use super::{
    CONFIG, Instance, Store, initialize_instance, is_loader_version, read_config, safe_zip_path,
    validate_label,
};
use crate::{
    atlauncher::{
        AtlContentSource, AtlDownload, AtlLoader, AtlManifest, AtlMod, AtlPack, AtlRelease,
    },
    meta::MetaClient,
};

pub(crate) enum AtlAsset<'a> {
    ConfigArchive,
    ServerFile(&'a str),
    DirectFile(&'a str),
}

pub(crate) struct AtlInstallOptions<'a> {
    pub name: Option<&'a str>,
    pub group: &'a str,
    pub icon: &'a str,
    pub enabled_optional: &'a [String],
    pub loader_version: Option<&'a str>,
    pub manual_files: &'a BTreeMap<String, PathBuf>,
    pub skipped_browser: &'a [String],
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

enum Placement {
    Extract { directory: PathBuf, prefix: PathBuf },
    Exact { directory: PathBuf, file: PathBuf },
    Copy(PathBuf),
}

enum ArchiveEntries<'a> {
    Tree(&'a Path),
    File(&'a Path),
}

enum Integrity<'a> {
    None,
    Md5(&'a str),
    Sha1(&'a str),
}

impl Store {
    pub(crate) fn install_atlauncher_pack<R: Read>(
        &self,
        pack: &AtlPack,
        release: &AtlRelease,
        manifest: &AtlManifest,
        options: AtlInstallOptions<'_>,
        mut fetch: impl FnMut(AtlAsset<'_>) -> Result<R>,
    ) -> Result<Instance> {
        check_cancelled(options.cancelled)?;
        validate_label("ATLauncher pack ID", &pack.safe_name())?;
        validate_label("ATLauncher version", &release.version)?;
        validate_label("Minecraft version", &manifest.minecraft)?;
        ensure!(
            manifest.version == release.version,
            "The ATLauncher manifest belongs to a different pack release"
        );
        ensure!(
            release.minecraft.is_empty() || release.minecraft == manifest.minecraft,
            "The ATLauncher manifest uses a different Minecraft version than the chosen release"
        );
        let name = options.name.unwrap_or(&pack.name);
        validate_label("ATLauncher pack name", name)?;
        check_legacy_profile(manifest)?;
        let mods = atlauncher_selected_mods(manifest, options.enabled_optional)?;
        let mut targets = BTreeSet::new();
        let mut resources = Vec::new();
        for item in mods {
            let Some(placement) = placement(item, &manifest.minecraft)? else {
                continue;
            };
            if let Placement::Copy(path) = &placement {
                ensure!(
                    targets.insert(path_key(path)),
                    "Duplicate ATLauncher destination {}",
                    path.display()
                );
            }
            let manual = if matches!(item.download, AtlDownload::Browser) {
                match options.manual_files.get(&item.name) {
                    Some(path) => Some(path.as_path()),
                    None if options.skipped_browser.contains(&item.name) => continue,
                    None => bail!(
                        "ATLauncher mod {} requires a manually downloaded file",
                        item.name
                    ),
                }
            } else {
                ensure!(
                    !matches!(item.download, AtlDownload::Unknown),
                    "Unknown download type for ATLauncher mod {}",
                    item.name
                );
                None
            };
            resources.push((item, placement, manual));
        }
        resources.sort_by_key(|(_, destination, _)| match destination {
            Placement::Extract { .. } => 0,
            Placement::Exact { .. } => 1,
            Placement::Copy(_) => 2,
        });
        let loader = resolve_loader(manifest, options.loader_version, options.cancelled)?;
        let icon = if matches!(options.icon, "" | "default") {
            "atlauncher"
        } else {
            options.icon
        };
        let stage = self.stage()?;
        initialize_instance(
            stage.path(),
            name,
            &manifest.minecraft,
            icon,
            loader
                .as_ref()
                .map(|(uid, version)| (*uid, version.as_str())),
        )?;
        record_pack(stage.path(), pack, release)?;
        let game = stage.path().join("minecraft");
        let total = resources.len() + usize::from(!manifest.no_configs);
        let mut completed = 0;
        let report = |completed| {
            if let Some(progress) = options.on_progress {
                progress(completed, total);
            }
        };
        report(completed);
        if !manifest.no_configs {
            check_cancelled(options.cancelled)?;
            let size = manifest
                .configs
                .as_ref()
                .map(|configs| configs.filesize)
                .filter(|size| *size != 0);
            let checksum = manifest
                .configs
                .as_ref()
                .map(|configs| configs.sha1.as_str())
                .filter(|hash| !hash.is_empty());
            let input = fetch(AtlAsset::ConfigArchive).context("Download ATLauncher configs")?;
            let archive = stage_archive(
                input,
                size,
                checksum.map_or(Integrity::None, Integrity::Sha1),
                options.cancelled,
            )?;
            extract_archive(
                archive,
                &game,
                ArchiveEntries::Tree(Path::new("")),
                options.cancelled,
            )
            .context("Extract ATLauncher configs")?;
            completed += 1;
            report(completed);
        }
        for (item, placement, manual) in resources {
            check_cancelled(options.cancelled)?;
            let result = (|| match item.download {
                AtlDownload::Browser => install_asset(
                    open_manual_file(item, manual.context("Missing manual file")?)?,
                    &game,
                    placement,
                    item,
                    options.cancelled,
                ),
                AtlDownload::Server => install_asset(
                    fetch(AtlAsset::ServerFile(&item.url))?,
                    &game,
                    placement,
                    item,
                    options.cancelled,
                ),
                AtlDownload::Direct => install_asset(
                    fetch(AtlAsset::DirectFile(&item.url))?,
                    &game,
                    placement,
                    item,
                    options.cancelled,
                ),
                AtlDownload::Unknown => {
                    bail!("Unknown download type for ATLauncher mod {}", item.name)
                }
            })();
            result.with_context(|| format!("Install ATLauncher mod {}", item.name))?;
            completed += 1;
            report(completed);
        }
        check_cancelled(options.cancelled)?;
        let _lock = self.lock()?;
        check_cancelled(options.cancelled)?;
        self.commit(stage.path(), name, options.group)
    }
}

pub(crate) fn atlauncher_selected_mods<'a>(
    manifest: &'a AtlManifest,
    selected: &[String],
) -> Result<Vec<&'a AtlMod>> {
    let mut available = BTreeMap::new();
    for item in manifest.mods.iter().filter(|item| item.client) {
        ensure!(
            available.insert(item.name.as_str(), item).is_none(),
            "Duplicate ATLauncher mod name {}",
            item.name
        );
    }
    let mut pending = manifest
        .mods
        .iter()
        .filter(|item| item.client && (!item.optional || selected.contains(&item.name)))
        .collect::<Vec<_>>();
    let mut included = BTreeSet::new();
    let mut groups = BTreeMap::new();
    while let Some(item) = pending.pop() {
        if !included.insert(item.name.as_str()) {
            continue;
        }
        if item.optional && !item.group.is_empty()
            && let Some(other) = groups.insert(item.group.as_str(), item.name.as_str()) {
                bail!(
                    "{} and {} are alternatives in the ATLauncher group {}",
                    other,
                    item.name,
                    item.group
                );
            }
        for dependency in &item.depends {
            let target = available.get(dependency.as_str()).with_context(|| {
                format!("{} needs missing ATLauncher mod {dependency}", item.name)
            })?;
            pending.push(target);
        }
    }
    Ok(manifest
        .mods
        .iter()
        .filter(|item| item.client && included.contains(item.name.as_str()))
        .collect())
}

fn loader_uid(loader: &AtlLoader) -> Result<Option<&'static str>> {
    Ok(match loader.kind.to_ascii_lowercase().as_str() {
        "" => None,
        "fabric" => Some("net.fabricmc.fabric-loader"),
        "forge" => Some("net.minecraftforge"),
        "neoforge" => Some("net.neoforged"),
        kind => bail!("Unknown ATLauncher loader type {kind}"),
    })
}

pub(crate) fn atlauncher_loader_choices(
    manifest: &AtlManifest,
    cancelled: Option<&AtomicBool>,
) -> Result<Vec<String>> {
    let Some(loader) = &manifest.loader else {
        return Ok(Vec::new());
    };
    let Some(uid) = loader_uid(loader)? else {
        return Ok(Vec::new());
    };
    if !(loader.choose || loader.latest || loader.recommended) {
        return Ok(vec![loader.version.clone()]);
    }
    check_cancelled(cancelled)?;
    let index = MetaClient::default().fetch_index(uid)?;
    check_cancelled(cancelled)?;
    Ok(index
        .versions
        .into_iter()
        .filter(|version| {
            (!loader.recommended || version.recommended)
                && (uid == "net.fabricmc.fabric-loader"
                    || version.requires.iter().any(|requirement| {
                        requirement.uid == "net.minecraft"
                            && requirement.equals.as_deref() == Some(manifest.minecraft.as_str())
                    }))
        })
        .map(|version| version.version)
        .collect())
}

fn resolve_loader(
    manifest: &AtlManifest,
    chosen: Option<&str>,
    cancelled: Option<&AtomicBool>,
) -> Result<Option<(&'static str, String)>> {
    let Some(loader) = &manifest.loader else {
        return Ok(None);
    };
    let Some(uid) = loader_uid(loader)? else {
        return Ok(None);
    };
    let version = if loader.choose {
        chosen
            .context("Choose the ATLauncher mod loader version")?
            .to_owned()
    } else if loader.latest || loader.recommended {
        atlauncher_loader_choices(manifest, cancelled)?
            .into_iter()
            .next()
            .with_context(|| {
                format!(
                    "No compatible {} loader version for {}",
                    loader.kind, manifest.minecraft
                )
            })?
    } else {
        loader.version.clone()
    };
    ensure!(
        is_loader_version(&version),
        "Invalid {} loader version",
        loader.kind
    );
    Ok(Some((uid, version)))
}

fn check_legacy_profile(manifest: &AtlManifest) -> Result<()> {
    ensure!(
        manifest.libraries.is_empty(),
        "This ATLauncher pack requires custom launch libraries"
    );
    let applies = |dependency: &str| {
        dependency.is_empty() || manifest.mods.iter().any(|item| item.name == dependency)
    };
    if let Some(main) = &manifest.main_class {
        ensure!(
            main.main_class.is_empty() || !applies(&main.depends),
            "This ATLauncher pack requires a custom main class"
        );
    }
    if let Some(extra) = &manifest.extra_arguments {
        ensure!(
            !applies(&extra.depends)
                || !extra
                    .arguments
                    .split_whitespace()
                    .any(|argument| argument == "--tweakClass"
                        || argument.starts_with("--tweakClass=")),
            "This ATLauncher pack requires a legacy tweaker"
        );
    }
    Ok(())
}

fn record_pack(stage: &Path, pack: &AtlPack, release: &AtlRelease) -> Result<()> {
    let mut config = read_config(stage)?;
    for (key, value) in [
        ("ManagedPack", "true"),
        ("ManagedPackType", "atlauncher"),
        ("ManagedPackID", &pack.safe_name()),
        ("ManagedPackName", &pack.name),
        ("ManagedPackVersionID", &release.version),
        ("ManagedPackVersionName", &release.version),
    ] {
        config.set(key, value);
    }
    fs::write(stage.join(CONFIG), config.lines.join("\n") + "\n")?;
    Ok(())
}

fn placement(item: &AtlMod, minecraft: &str) -> Result<Option<Placement>> {
    Ok(match item.kind.as_str() {
        "root" | "mcpc" | "millenaire" => None,
        "extract" => {
            let folder = item.extract_folder.replace("%s%", "/");
            let folder = folder.trim_matches('/');
            let prefix = if folder.is_empty() {
                PathBuf::new()
            } else {
                relative_path(folder)?
            };
            Some(Placement::Extract {
                directory: target_directory(&item.extract_to, minecraft)?,
                prefix,
            })
        }
        "texturepackextract" => Some(Placement::Extract {
            directory: PathBuf::from("texturepacks/extracted"),
            prefix: PathBuf::new(),
        }),
        "resourcepackextract" => Some(Placement::Extract {
            directory: PathBuf::from("resourcepacks/extracted"),
            prefix: PathBuf::new(),
        }),
        "decomp" => Some(Placement::Exact {
            directory: target_directory(&item.decomp_type, minecraft)?,
            file: relative_path(&item.decomp_file)?,
        }),
        kind => Some(Placement::Copy(
            target_directory(kind, minecraft)?.join(relative_path(&item.file)?),
        )),
    })
}

fn target_directory(kind: &str, minecraft: &str) -> Result<PathBuf> {
    Ok(match kind {
        "" | "root" | "mcpc" => PathBuf::new(),
        "mods" | "coremods" | "plugins" => PathBuf::from(kind),
        "flan" => PathBuf::from("Flan"),
        "dependency" | "depandency" => Path::new("mods").join(relative_path(minecraft)?),
        "ic2lib" => PathBuf::from("mods/ic2"),
        "denlib" => PathBuf::from("mods/denlib"),
        "texturepack" => PathBuf::from("texturepacks"),
        "resourcepack" => PathBuf::from("resourcepacks"),
        "shaderpack" => PathBuf::from("shaderpacks"),
        "forge" | "jar" => bail!("This ATLauncher pack requires legacy JAR mods"),
        _ => bail!("Unknown ATLauncher mod type {kind}"),
    })
}

fn relative_path(value: &str) -> Result<PathBuf> {
    let normal = value.replace('\\', "/");
    ensure!(
        !normal.contains(':')
            && !normal.chars().any(char::is_control)
            && normal
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..")),
        "Invalid ATLauncher path {value}"
    );
    Ok(normal.split('/').collect())
}

fn path_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_owned()
    }
}

type AtlAssetClientSlot = Option<(u64, AtlContentSource, Client)>;
static ATL_ASSET_CLIENT: Mutex<AtlAssetClientSlot> = Mutex::new(None);

fn atl_asset_client(source: &AtlContentSource) -> Result<Client> {
    let generation = crate::system::http::config_generation();
    let mut guard = ATL_ASSET_CLIENT
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Some((cached_gen, cached_source, cached_client)) = guard.as_ref()
        && *cached_gen == generation
        && cached_source == source
    {
        return Ok(cached_client.clone());
    }
    let scope = source.clone();
    let built = crate::system::http::client_builder(
        crate::system::http::configured_timeout().max(Duration::from_secs(300)),
    )?
    .redirect(Policy::custom(move |attempt| {
        let downgrade = attempt.previous().last().is_some_and(|prior| {
            prior.scheme() == "https" && attempt.url().scheme() != "https"
        });
        if attempt.previous().len() >= 5
            || downgrade
            || !scope.allows_download_url(attempt.url())
        {
            attempt.error("ATLauncher asset redirect left the authorized source")
        } else {
            attempt.follow()
        }
    }))
    .build()?;
    *guard = Some((generation, source.clone(), built.clone()));
    Ok(built)
}

pub(crate) fn fetch_atlauncher_asset(
    url: Url,
    source: &AtlContentSource,
    cancelled: Option<&AtomicBool>,
) -> Result<Response> {
    check_cancelled(cancelled)?;
    ensure!(
        source.allows_download_url(&url),
        "This ATLauncher asset is outside the authorized content source"
    );
    let client = atl_asset_client(source)?;
    client
        .get(url)
        .send()
        .and_then(Response::error_for_status)
        .map_err(reqwest::Error::without_url)
        .context("Request ATLauncher asset")
}

fn open_manual_file(item: &AtlMod, path: &Path) -> Result<File> {
    if item.md5.is_empty() {
        let expected = relative_path(&item.file)?;
        ensure!(
            path.file_name()
                .and_then(|name| name.to_str())
                .zip(expected.file_name().and_then(|name| name.to_str()))
                .is_some_and(|(chosen, expected)| chosen.to_lowercase() == expected.to_lowercase()),
            "Choose the file named {}",
            item.file
        );
    }
    ensure!(fs::metadata(path)?.is_file(), "Expected a regular file");
    File::open(path).context("Open manually downloaded ATLauncher file")
}

pub(crate) fn validate_atlauncher_manual_file(
    item: &AtlMod,
    path: &Path,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    check_cancelled(cancelled)?;
    copy_asset(
        open_manual_file(item, path)?,
        std::io::sink(),
        None,
        md5_for(item),
        cancelled,
    )
    .map(|_| ())
}

fn md5_for(item: &AtlMod) -> Integrity<'_> {
    if item.md5.is_empty() {
        Integrity::None
    } else {
        Integrity::Md5(&item.md5)
    }
}

fn stage_archive(
    source: impl Read,
    size: Option<u64>,
    checksum: Integrity<'_>,
    cancelled: Option<&AtomicBool>,
) -> Result<File> {
    let mut file = tempfile::tempfile()?;
    copy_asset(source, &mut file, size, checksum, cancelled)?;
    file.rewind()?;
    Ok(file)
}

fn install_asset(
    source: impl Read,
    game: &Path,
    placement: Placement,
    item: &AtlMod,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    match placement {
        Placement::Copy(path) => {
            let path = game.join(path);
            fs::create_dir_all(path.parent().context("ATLauncher file has no parent")?)?;
            copy_asset(source, File::create(path)?, None, md5_for(item), cancelled)?;
            Ok(())
        }
        Placement::Extract { directory, prefix } => extract_archive(
            stage_archive(source, None, md5_for(item), cancelled)?,
            &game.join(directory),
            ArchiveEntries::Tree(&prefix),
            cancelled,
        ),
        Placement::Exact { directory, file } => extract_archive(
            stage_archive(source, None, md5_for(item), cancelled)?,
            &game.join(directory),
            ArchiveEntries::File(&file),
            cancelled,
        ),
    }
}

fn extract_archive(
    file: File,
    destination: &Path,
    entries: ArchiveEntries<'_>,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    const MAX_ENTRIES: usize = 25_000;
    const MAX_EXPANDED_BYTES: u64 = 4 * 1024 * 1024 * 1024;
    let mut archive = ZipArchive::new(std::io::BufReader::new(file))
        .context("Open ATLauncher ZIP archive")?;
    ensure!(
        archive.len() <= MAX_ENTRIES,
        "ATLauncher ZIP archive exceeds maximum entry limit"
    );
    let mut unique = BTreeSet::new();
    let mut available = false;
    let mut expanded_bytes = 0_u64;
    for index in 0..archive.len() {
        check_cancelled(cancelled)?;
        let raw_entry = archive.by_index_raw(index)?;
        let path = safe_zip_path(&raw_entry)?;
        let is_dir = raw_entry.is_dir();
        let expected = raw_entry.size();
        drop(raw_entry);
        let relative = match entries {
            ArchiveEntries::Tree(prefix) => match path.strip_prefix(prefix) {
                Ok(relative) => relative,
                Err(_) => continue,
            },
            ArchiveEntries::File(expected_file) if path == expected_file && !is_dir => &path,
            ArchiveEntries::File(_) => continue,
        };
        available = true;
        if relative.as_os_str().is_empty() {
            continue;
        }
        ensure!(
            unique.insert(path_key(relative)),
            "Duplicate ATLauncher ZIP path {}",
            relative.display()
        );
        let output = destination.join(relative);
        if is_dir {
            fs::create_dir_all(output)?;
        } else {
            expanded_bytes = expanded_bytes
                .checked_add(expected)
                .filter(|&total| total <= MAX_EXPANDED_BYTES)
                .context("ATLauncher ZIP archive exceeds expanded size limit")?;
            fs::create_dir_all(
                output
                    .parent()
                    .context("ATLauncher ZIP destination has no parent")?,
            )?;
            let entry = archive.by_index(index)?;
            copy_asset(
                entry,
                File::create(output)?,
                Some(expected),
                Integrity::None,
                cancelled,
            )?;
        }
    }
    ensure!(
        available
            || matches!(entries, ArchiveEntries::Tree(prefix) if prefix.as_os_str().is_empty()),
        "ATLauncher archive entry is missing"
    );
    Ok(())
}

fn copy_asset(
    mut input: impl Read,
    mut output: impl Write,
    expected: Option<u64>,
    integrity: Integrity<'_>,
    cancelled: Option<&AtomicBool>,
) -> Result<u64> {
    let (mut md5, mut sha1) = match integrity {
        Integrity::None => (None, None),
        Integrity::Md5(hash) => {
            ensure!(valid_hex(hash, 32), "Invalid ATLauncher MD5 checksum");
            (Some((Md5::new(), hash)), None)
        }
        Integrity::Sha1(hash) => {
            ensure!(valid_hex(hash, 40), "Invalid ATLauncher SHA-1 checksum");
            (None, Some((Sha1::new(), hash)))
        }
    };
    const MAX_ATL_FILE_BYTES: u64 = 1024 * 1024 * 1024;
    let mut buffer = [0; 32 * 1024];
    let mut size = 0_u64;
    loop {
        check_cancelled(cancelled)?;
        let read = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => bail!("Could not read ATLauncher file ({:?})", error.kind()),
        };
        size = size
            .checked_add(read as u64)
            .context("ATLauncher file size overflow")?;
        ensure!(
            size <= MAX_ATL_FILE_BYTES,
            "ATLauncher file exceeds the maximum size limit"
        );
        ensure!(
            expected.is_none_or(|limit| size <= limit),
            "ATLauncher file exceeds its declared size"
        );
        let bytes = &buffer[..read];
        if let Some((digest, _)) = &mut md5 {
            digest.update(bytes);
        }
        if let Some((digest, _)) = &mut sha1 {
            digest.update(bytes);
        }
        output.write_all(bytes)?;
    }
    check_cancelled(cancelled)?;
    ensure!(
        expected.is_none_or(|expected| size == expected),
        "ATLauncher file size does not match provider metadata"
    );
    if let Some((digest, expected)) = md5 {
        ensure!(
            format!("{:x}", digest.finalize()).eq_ignore_ascii_case(expected),
            "ATLauncher MD5 does not match provider metadata"
        );
    }
    if let Some((digest, expected)) = sha1 {
        ensure!(
            format!("{:x}", digest.finalize()).eq_ignore_ascii_case(expected),
            "ATLauncher SHA-1 does not match provider metadata"
        );
    }
    Ok(size)
}

fn valid_hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "ATLauncher pack installation cancelled"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{cell::RefCell, io::Cursor};
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn installs_checksums_configs_archives_dependencies_and_manual_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let pack = pack()?;
        let release = &pack.versions[0];
        let configs = zip(&[
            ("config/settings.txt", "setting"),
            ("mods/required.jar", "stale"),
        ])?;
        let extraction = zip(&[
            ("outer/payload/assets/id.txt", "asset"),
            ("ignore.txt", "ignored"),
        ])?;
        let decomp = zip(&[
            ("files/selected.jar", "selected"),
            ("files/ignored.jar", "ignored"),
        ])?;
        let mut optional = resource(
            "Selected",
            "mods",
            "direct",
            "https://fixture.invalid/selected",
            "optional.jar",
            b"optional",
        );
        optional["optional"] = json!(true);
        optional["group"] = json!("choice");
        optional["depends"] = json!(["Hidden support"]);
        let mut hidden = resource(
            "Hidden support",
            "dependency",
            "server",
            "support.jar",
            "support.jar",
            b"support",
        );
        hidden["optional"] = json!(true);
        hidden["hidden"] = json!(true);
        hidden["depends"] = json!(["Selected"]);
        let mut skipped = resource(
            "Skipped",
            "mods",
            "server",
            "skipped.jar",
            "skipped.jar",
            b"skipped",
        );
        skipped["optional"] = json!(true);
        skipped["group"] = json!("choice");
        let mut server = resource(
            "Server-only",
            "mods",
            "server",
            "server.jar",
            "server.jar",
            b"server",
        );
        server["client"] = json!(false);
        let mut archive_mod = resource(
            "Extracted pack",
            "extract",
            "server",
            "extract.zip",
            "extract.zip",
            &extraction,
        );
        archive_mod["extractTo"] = json!("resourcepack");
        archive_mod["extractFolder"] = json!("/outer%s%payload/");
        let mut decomp_mod = resource(
            "Single entry",
            "decomp",
            "server",
            "single.zip",
            "single.zip",
            &decomp,
        );
        decomp_mod["decompType"] = json!("mods");
        decomp_mod["decompFile"] = json!("files/selected.jar");
        let manifest: AtlManifest = serde_json::from_value(json!({
            "version": "fixture-1",
            "minecraft": "1.21.1",
            "loader": {"type": "fabric", "metadata": {"loader": "0.16.14"}},
            "configs": {"filesize": configs.len(), "sha1": format!("{:x}", Sha1::digest(&configs))},
            "mods": [
                resource("Required", "mods", "server", "required.jar", "required.jar", b"required"),
                resource("Browser", "shaderpack", "browser", "https://fixture.invalid/browser", "manual.zip", b"manual"),
                optional, hidden, skipped, server, archive_mod, decomp_mod,
            ],
        }))?;
        let chosen = vec!["Selected".to_string()];
        let selected = atlauncher_selected_mods(&manifest, &chosen)?;
        assert_eq!(selected.len(), 6);
        assert!(
            atlauncher_selected_mods(&manifest, &["Selected".into(), "Skipped".into()]).is_err()
        );
        let browser_path = root.path().join("renamed-download.zip");
        fs::write(&browser_path, "manual")?;
        validate_atlauncher_manual_file(&manifest.mods[1], &browser_path, None)?;
        let manual = BTreeMap::from([("Browser".into(), browser_path.clone())]);
        let progress = RefCell::new(Vec::new());
        let report = |done, total| progress.borrow_mut().push((done, total));
        let mut requests = Vec::new();
        let installed = store.install_atlauncher_pack(
            &pack,
            release,
            &manifest,
            AtlInstallOptions {
                name: Some("My instance"),
                group: "Fixtures",
                icon: "default",
                enabled_optional: &chosen,
                loader_version: None,
                manual_files: &manual,
                skipped_browser: &[],
                cancelled: None,
                on_progress: Some(&report),
            },
            |asset| {
                let (name, bytes) = match asset {
                    AtlAsset::ConfigArchive => ("Configs.zip", configs.as_slice()),
                    AtlAsset::ServerFile("extract.zip") => ("extract.zip", extraction.as_slice()),
                    AtlAsset::ServerFile("single.zip") => ("single.zip", decomp.as_slice()),
                    AtlAsset::ServerFile("required.jar") => {
                        ("required.jar", b"required".as_slice())
                    }
                    AtlAsset::ServerFile("support.jar") => ("support.jar", b"support".as_slice()),
                    AtlAsset::DirectFile("https://fixture.invalid/selected") => {
                        ("optional.jar", b"optional".as_slice())
                    }
                    _ => panic!("Unexpected network access from fixture"),
                };
                requests.push(name);
                Ok(Cursor::new(bytes))
            },
        )?;
        assert_eq!(
            requests,
            [
                "Configs.zip",
                "extract.zip",
                "single.zip",
                "required.jar",
                "optional.jar",
                "support.jar"
            ]
        );
        assert_eq!(
            progress.into_inner(),
            (0..=7).map(|done| (done, 7)).collect::<Vec<_>>()
        );
        assert_eq!(installed.name, "My instance");
        assert_eq!(installed.group, "Fixtures");
        assert_eq!(installed.icon, "atlauncher");
        let game = installed.game_dir();
        for (path, expected) in [
            ("config/settings.txt", "setting"),
            ("mods/required.jar", "required"),
            ("mods/optional.jar", "optional"),
            ("mods/1.21.1/support.jar", "support"),
            ("resourcepacks/assets/id.txt", "asset"),
            ("mods/files/selected.jar", "selected"),
            ("shaderpacks/manual.zip", "manual"),
        ] {
            assert_eq!(fs::read_to_string(game.join(path))?, expected);
        }
        assert!(!game.join("mods/skipped.jar").exists());
        assert!(!game.join("mods/server.jar").exists());
        assert!(!game.join("mods/files/ignored.jar").exists());
        assert_eq!(fs::read_to_string(browser_path)?, "manual");
        let config = read_config(&installed.path)?;
        assert!(config.enabled("ManagedPack"));
        assert_eq!(config.get("ManagedPackType").as_deref(), Some("atlauncher"));
        assert_eq!(config.get("ManagedPackID").as_deref(), Some("ExamplePack"));
        assert_eq!(
            config.get("ManagedPackVersionID").as_deref(),
            Some("fixture-1")
        );
        let profile: Value =
            serde_json::from_reader(File::open(installed.path.join(super::super::PACK))?)?;
        assert_eq!(
            profile["components"][1],
            json!({"uid": "net.fabricmc.fabric-loader", "version": "0.16.14"})
        );
        assert_eq!(Store::new(store.root.clone())?.list()?[0].id, installed.id);
        Ok(())
    }

    #[test]
    fn invalid_or_cancelled_atlauncher_install_keeps_store_empty() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let pack = pack()?;
        let release = &pack.versions[0];
        let mut raw = json!({"version":"fixture-1", "minecraft":"1.21.1", "noConfigs":true, "mods": [
            resource("Required", "mods", "server", "required.jar", "required.jar", b"expected"),
            resource("Manual", "resourcepack", "browser", "https://fixture.invalid/manual", "manual.zip", b"manual"),
        ]});
        let manifest: AtlManifest = serde_json::from_value(raw.clone())?;
        let manual = BTreeMap::new();
        let skipped_browser = vec!["Manual".into()];
        let options = || AtlInstallOptions {
            name: None,
            group: "",
            icon: "default",
            enabled_optional: &[],
            loader_version: None,
            manual_files: &manual,
            skipped_browser: &skipped_browser,
            cancelled: None,
            on_progress: None,
        };
        let no_network =
            |_: AtlAsset<'_>| -> Result<Cursor<&[u8]>> { panic!("No asset may be fetched") };
        let missing = store.install_atlauncher_pack(
            &pack,
            release,
            &manifest,
            AtlInstallOptions {
                skipped_browser: &[],
                ..options()
            },
            no_network,
        );
        assert!(
            missing
                .unwrap_err()
                .to_string()
                .contains("manually downloaded")
        );
        let result = store.install_atlauncher_pack(&pack, release, &manifest, options(), |asset| {
            assert!(matches!(asset, AtlAsset::ServerFile("required.jar")));
            Ok(Cursor::new(b"bad data"))
        });
        assert!(format!("{:#}", result.unwrap_err()).contains("MD5"));
        let cancelled = AtomicBool::new(false);
        let stop = |done, _| {
            if done == 1 {
                cancelled.store(true, Ordering::Relaxed)
            }
        };
        let result = store.install_atlauncher_pack(
            &pack,
            release,
            &manifest,
            AtlInstallOptions {
                cancelled: Some(&cancelled),
                on_progress: Some(&stop),
                ..options()
            },
            |_| Ok(Cursor::new(b"expected")),
        );
        assert!(result.unwrap_err().to_string().contains("cancelled"));

        raw["mods"][0]["file"] = json!("../outside.jar");
        let traversal: AtlManifest = serde_json::from_value(raw.clone())?;
        assert!(
            store
                .install_atlauncher_pack(&pack, release, &traversal, options(), no_network)
                .is_err()
        );
        raw["mods"] = json!([]);
        raw["noConfigs"] = json!(false);
        let configs = zip(&[("../../outside.txt", "outside")])?;
        let malicious: AtlManifest = serde_json::from_value(raw)?;
        assert!(
            store
                .install_atlauncher_pack(&pack, release, &malicious, options(), |_| Ok(
                    Cursor::new(&configs)
                ))
                .is_err()
        );
        assert!(store.list()?.is_empty());
        assert_eq!(fs::read_dir(store.instances_dir())?.count(), 0);
        assert!(!root.path().join("outside.txt").exists());
        Ok(())
    }

    fn pack() -> Result<AtlPack> {
        Ok(serde_json::from_value(json!({
            "id": 1, "type": "public", "name":"Example Pack",
            "versions":[{"version":"fixture-1", "minecraft":"1.21.1"}],
        }))?)
    }

    fn zip(entries: &[(&str, &str)]) -> Result<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in entries {
            zip.start_file(*name, SimpleFileOptions::default())?;
            zip.write_all(contents.as_bytes())?;
        }
        Ok(zip.finish()?.into_inner())
    }

    fn resource(
        name: &str,
        kind: &str,
        mode: &str,
        url: &str,
        file: &str,
        content: &[u8],
    ) -> Value {
        json!({"name":name, "version":"1", "type":kind, "download":mode, "url":url,
            "file":file, "client":true, "md5":format!("{:x}", Md5::digest(content)),})
    }
}
