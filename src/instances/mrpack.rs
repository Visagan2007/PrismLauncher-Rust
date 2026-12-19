use anyhow::{Context, Result, bail, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use serde::Deserialize;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha512};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tempfile::{NamedTempFile, TempPath};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::system::http::{self, DigestKind, DownloadJobOptions, ExpectedHash, TransferError};
use crate::system::progress::{
    BatchProgressThrottle, TaskProgress, TaskStepHandle, truncate_url_human_friendly,
};

mod update;
pub use update::MrpackUpdateOptions;

use super::{
    CONFIG, Instance, PACK, Store, initialize_instance, is_loader_version, read_config,
    safe_zip_path, sorted_entries, validate_label,
};
use super::resources::installed_resource_index;

const INDEX_NAME: &str = "modrinth.index.json";
const INDEX_LIMIT: u64 = 16 * 1024 * 1024;
const CDN_HOST: &str = "cdn.modrinth.com";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    format_version: u32,
    game: String,
    name: String,
    version_id: Option<String>,
    dependencies: BTreeMap<String, String>,
    files: Vec<IndexEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexEntry {
    path: String,
    env: Option<Environment>,
    hashes: Option<Hashes>,
    #[serde(default)]
    downloads: Vec<String>,
    file_size: Option<u64>,
}

#[derive(Deserialize)]
struct Environment {
    client: Option<Side>,
    server: Option<Side>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Side {
    Required,
    Optional,
    Unsupported,
}

#[derive(Deserialize)]
struct Hashes {
    sha512: String,
}

struct Download {
    path: String,
    optional: bool,
    sha512: String,
    size: Option<u64>,
    urls: Vec<Url>,
}

pub struct PreparedMrpack {
    archive: ZipArchive<BufReader<File>>,
    raw: Vec<u8>,
    index: Index,
    downloads: Vec<Download>,
    optional_files: Vec<String>,
    untrusted_files: Vec<String>,
}

impl PreparedMrpack {
    pub fn name(&self) -> &str {
        &self.index.name
    }

    pub fn optional_files(&self) -> &[String] {
        &self.optional_files
    }

    pub fn untrusted_files(&self) -> &[String] {
        &self.untrusted_files
    }
}

pub struct MrpackOrigin<'a> {
    pub project_id: &'a str,
    pub version_id: &'a str,
    pub version_name: &'a str,
}

pub struct MrpackInstallOptions<'a> {
    pub name: Option<&'a str>,
    pub group: &'a str,
    pub icon: &'a str,
    pub managed: Option<MrpackOrigin<'a>>,
    pub enabled_optional: &'a [String],
    pub allow_untrusted: bool,
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

pub struct MrpackExportOptions<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub summary: &'a str,
    pub optional_files: bool,
    pub included_files: &'a [PathBuf],
    pub lookup_unindexed: bool,
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

struct ExportReference {
    urls: Vec<String>,
    client_only: bool,
}

struct ExportFingerprint {
    snapshot: fs::Metadata,
    sha1: String,
    sha512: String,
    size: u64,
}

impl Store {
    pub fn mrpack_export_files(&self, instance: &Instance) -> Result<Vec<PathBuf>> {
        self.checked_instance(instance)?;
        let game = instance.checked_game_dir()?;
        let mut files = Vec::new();
        collect_export_files(&game, Path::new(""), &mut files)?;
        Ok(files)
    }

    #[cfg(test)]
    pub fn export_mrpack(
        &self,
        instance: &Instance,
        destination: &Path,
        options: MrpackExportOptions<'_>,
    ) -> Result<()> {
        self.export_mrpack_with_progress(instance, destination, options, None)
    }

    pub fn export_mrpack_with_progress(
        &self,
        instance: &Instance,
        destination: &Path,
        options: MrpackExportOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
    ) -> Result<()> {
        check_cancelled_with_progress(options.cancelled, progress)?;
        let name = if options.name.is_empty() {
            &instance.name
        } else {
            options.name
        };
        validate_label("Modrinth pack name", name)?;
        validate_label("Modrinth pack version", options.version)?;
        let _lock = self.lock()?;
        check_cancelled_with_progress(options.cancelled, progress)?;
        let source = self.checked_instance(instance)?;
        let game = instance.checked_game_dir()?.canonicalize()?;
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        ensure!(
            !destination.exists(),
            "The Modrinth pack destination already exists"
        );
        ensure!(
            !parent.starts_with(&source),
            "Export outside the instance folder"
        );

        if let Some(p) = progress {
            p.set_details("");
            p.set_progress(0, None);
            p.set_status("Searching for files...");
        }
        let dependencies = export_dependencies(&source)?;
        let references = export_references(&source)?;
        let mut files = BTreeMap::new();
        let mut unique = BTreeSet::new();
        for relative in options.included_files {
            check_cancelled_with_progress(options.cancelled, progress)?;
            let name = export_path_name(relative)?;
            let path = name.split('/').collect::<PathBuf>();
            ensure!(
                unique.insert(path_key(&path)),
                "Duplicate Modrinth export path {name}"
            );
            ensure!(
                !path.ancestors().any(export_excluded),
                "Cannot export {name}"
            );
            files.insert(name, path);
        }
        check_cancelled_with_progress(options.cancelled, progress)?;

        let mut manifest_files = Vec::new();
        let mut overrides = Vec::new();
        let mut referenced_paths = BTreeSet::new();
        let total = files.len();
        if let Some(p) = progress {
            p.set_status("Finding file hashes...");
            p.set_progress(0, Some(total as u64));
            p.set_details(format!("0 out of {total} complete"));
        }
        if let Some(cb) = options.on_progress {
            cb(0, total);
        }
        let mut hash_throttle = BatchProgressThrottle::new(total as u64, 0);
        let mut scanned_files = Vec::with_capacity(total);
        let mut unindexed = BTreeSet::new();
        let mut installed_indexes = BTreeMap::new();
        let mut installed_references = BTreeMap::new();
        let files: Vec<_> = files.into_iter().collect();
        let hash_resources = options.lookup_unindexed || !references.is_empty();
        let cancelled = options.cancelled;
        let fingerprints = crate::system::task_batch::map(&files, crate::system::task_batch::limit(),
            |(name, relative)| {
                check_cancelled_with_progress(cancelled, progress)?;
                let mut file = open_export_file(&game, relative)?;
                if hash_resources && is_export_resource(name) {
                    fingerprint_export_file(&mut file, name, cancelled, progress).map(Some)
                } else {
                    Ok(None)
                }
            }, |scanned| {
                if let Some(p) = progress
                    && hash_throttle.should_emit_done(scanned as u64, total as u64, false)
                {
                    p.set_progress(scanned as u64, Some(total as u64));
                    p.set_details(format!("{scanned} out of {total} complete"));
                }
            },
        )?;
        for ((name, relative), fingerprint) in files.into_iter().zip(fingerprints) {
            check_cancelled_with_progress(cancelled, progress)?;
            if let Some(fingerprint) = &fingerprint && options.lookup_unindexed {
                if let Some(parent) = relative.parent() {
                    let metadata = installed_indexes.entry(parent.to_owned())
                        .or_insert_with(|| installed_resource_index(&game.join(parent)));
                    if let Some(filename) = relative.file_name().and_then(|name| name.to_str()) {
                        let enabled = filename.strip_suffix(".disabled").unwrap_or(filename);
                        if let Some(reference) = metadata.get(&enabled.to_ascii_lowercase())
                            .and_then(|metadata| installed_export_reference(metadata, fingerprint))
                        {
                            installed_references.insert(relative.clone(), reference);
                        }
                    }
                }
                if !installed_references.contains_key(&relative) && !references.contains_key(&fingerprint.sha512) {
                    unindexed.insert(fingerprint.sha512.clone());
                }
            }
            scanned_files.push((name, relative, fingerprint));
        }

        let mut provider_references = BTreeMap::new();
        if !unindexed.is_empty() {
            if let Some(p) = progress {
                p.set_status("Finding versions for hashes...");
                p.set_progress(0, None);
            }
            let hashes: Vec<_> = unindexed.into_iter().collect();
            let cancel = progress.map(|p| p.cancelled_flag()).or(options.cancelled);
            for batch in hashes.chunks(100) {
                check_cancelled_with_progress(options.cancelled, progress)?;
                let found = crate::modrinth::find_downloads_by_hash(batch, cancel)
                    .context("Look up unindexed Modrinth export files")?;
                for (hash, downloads) in found {
                    let mut urls: Vec<_> = downloads.iter().filter_map(|url| export_download_url(url)).collect();
                    urls.sort_unstable();
                    urls.dedup();
                    if !urls.is_empty() {
                        provider_references.insert(hash, ExportReference { urls, client_only: false });
                    }
                }
            }
        }
        for (name, relative, fingerprint) in scanned_files {
            check_cancelled_with_progress(options.cancelled, progress)?;
            let reference = fingerprint.as_ref().and_then(|hashes| {
                installed_references.get(&relative)
                    .or_else(|| references.get(&hashes.sha512))
                    .or_else(|| provider_references.get(&hashes.sha512))
            });
            if let (Some(fingerprint), Some(reference)) = (fingerprint, reference) {
                let file = open_export_file(&game, &relative)?;
                verify_export_snapshot(&file, &fingerprint.snapshot, fingerprint.size, &name)?;
                let (path, entry) = export_reference(fingerprint, reference, &name, options.optional_files);
                ensure!(
                    path == name || !unique.contains(&path_key(Path::new(&path))),
                    "Modrinth export cannot share the path {path} with a disabled file"
                );
                ensure!(
                    referenced_paths.insert(path_key(Path::new(&path))),
                    "Modrinth export would give two downloads the path {path}"
                );
                manifest_files.push(entry);
                if let Some(cb) = options.on_progress {
                    cb(manifest_files.len(), total);
                }
            } else {
                overrides.push((name, relative));
            }
        }

        let mut index = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": name,
            "versionId": options.version,
            "dependencies": dependencies,
            "files": manifest_files,
        });
        if !options.summary.is_empty() {
            index["summary"] = json!(options.summary);
        }
        let index = serde_json::to_vec(&index)?;
        ensure!(
            index.len() as u64 <= INDEX_LIMIT,
            "Modrinth pack index exceeds 16 MiB"
        );

        let mut output = NamedTempFile::new_in(parent)?;
        {
            let mut archive = ZipWriter::new(io::BufWriter::new(output.as_file_mut()));
            let compression =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            let stored =
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            // The archive sniffer chooses the first recognized marker by entry order.
            archive.start_file(INDEX_NAME, compression)?;
            archive.write_all(&index)?;
            let packaged = total - overrides.len();
            let override_total = overrides.len() as u64;
            if let Some(p) = progress {
                p.set_status("Adding files...");
                p.set_progress(0, Some(override_total));
                p.set_details(format!("0 out of {override_total} complete"));
            }
            let mut compress_throttle = BatchProgressThrottle::new(override_total, 0);
            for (count, (name, relative)) in overrides.into_iter().enumerate() {
                check_cancelled_with_progress(options.cancelled, progress)?;
                let emitted_start = if let Some(p) = progress
                    && compress_throttle.should_emit_start(count as u64, override_total)
                {
                    p.set_status(format!("Compressing: {name}"));
                    true
                } else {
                    false
                };
                let file = open_export_file(&game, &relative)?;
                let snapshot = file.metadata()?;
                let precompressed = relative
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "jar" | "zip" | "png" | "jpg" | "jpeg" | "webp" | "ogg" | "xz" | "gz"
                        )
                    });
                let base_options = if precompressed { stored } else { compression };
                archive.start_file(
                    format!("overrides/{name}"),
                    base_options.large_file(snapshot.len() >= u32::MAX.into()),
                )?;
                let copied = io::copy(
                    &mut CancellableRead {
                        input: &file,
                        cancelled: options.cancelled,
                        progress,
                    },
                    &mut archive,
                )?;
                check_cancelled_with_progress(options.cancelled, progress)?;
                verify_export_snapshot(&file, &snapshot, copied, &name)?;
                let done_overrides = (count + 1) as u64;
                if let Some(p) = progress
                    && compress_throttle.should_emit_done(
                        done_overrides,
                        override_total,
                        emitted_start,
                    )
                {
                    p.set_progress(done_overrides, Some(override_total));
                    p.set_details(format!("{done_overrides} out of {override_total} complete"));
                }
                if let Some(cb) = options.on_progress {
                    cb(packaged + count + 1, total);
                }
            }
            check_cancelled_with_progress(options.cancelled, progress)?;
            archive.finish()?.flush()?;
        }
        output.as_file().sync_all()?;
        check_cancelled_with_progress(options.cancelled, progress)?;
        output.persist_noclobber(destination)?;
        Ok(())
    }

    pub fn prepare_mrpack(source: &Path) -> Result<PreparedMrpack> {
        Self::prepare_mrpack_file(File::open(source)?)
    }

    pub fn prepare_mrpack_file(source: File) -> Result<PreparedMrpack> {
        let archive =
            ZipArchive::new(BufReader::new(source)).context("Open Modrinth pack archive")?;
        Self::prepare_mrpack_archive(archive)
    }

    #[cfg(test)]
    pub fn prepare_mrpack_if_present(source: &Path) -> Result<Option<PreparedMrpack>> {
        let archive = ZipArchive::new(BufReader::new(File::open(source)?))
            .context("Open instance archive")?;
        if archive.index_for_name(INDEX_NAME).is_none() {
            return Ok(None);
        }
        Self::prepare_mrpack_archive(archive).map(Some)
    }

    fn prepare_mrpack_archive(mut archive: ZipArchive<BufReader<File>>) -> Result<PreparedMrpack> {
        let raw = read_index(&mut archive)?;
        let mut index: Index = serde_json::from_slice(&raw).context("Read Modrinth pack index")?;
        ensure!(
            index.format_version == 1,
            "Unsupported Modrinth pack format {}",
            index.format_version
        );
        ensure!(
            index.game == "minecraft",
            "Unsupported Modrinth pack game {}",
            index.game
        );

        pack_dependencies(&index.dependencies)?;
        let downloads = prepare_downloads(std::mem::take(&mut index.files))?;
        let optional_files = downloads
            .iter()
            .filter(|item| item.optional)
            .map(|item| item.path.clone())
            .collect();
        let mut untrusted_files = downloads
            .iter()
            .filter(|item| item.urls.iter().any(|url| !is_modrinth_cdn(url)))
            .map(|item| item.path.clone())
            .collect::<BTreeSet<_>>();
        for entry in 0..archive.len() {
            let item = archive.by_index_raw(entry)?;
            let is_dir = item.is_dir();
            let path = safe_zip_path(&item)?;
            drop(item);
            let mut comps = path.components();
            let Some(layer) = comps.next().and_then(|c| c.as_os_str().to_str()) else {
                continue;
            };
            if !matches!(layer, "overrides" | "client-overrides") {
                continue;
            }
            let relative: PathBuf = comps.collect();
            if !is_dir
                && relative.components().count() > 1
                && relative
                    .components()
                    .next()
                    .and_then(|c| c.as_os_str().to_str())
                    .is_some_and(|first| first.eq_ignore_ascii_case("mods"))
            {
                untrusted_files.insert(relative.to_string_lossy().replace('\\', "/"));
            }
        }
        Ok(PreparedMrpack {
            archive,
            raw,
            index,
            downloads,
            optional_files,
            untrusted_files: untrusted_files.into_iter().collect(),
        })
    }

    #[cfg(test)]
    fn import_mrpack(&self, source: &Path, name: Option<&str>, group: &str) -> Result<Instance> {
        let pack = Self::prepare_mrpack(source)?;
        self.install_mrpack(
            pack,
            MrpackInstallOptions {
                name,
                group,
                icon: "default",
                managed: None,
                enabled_optional: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
        )
    }

    pub fn install_mrpack(
        &self,
        pack: PreparedMrpack,
        options: MrpackInstallOptions<'_>,
    ) -> Result<Instance> {
        self.install_mrpack_with_progress(pack, options, None)
    }

    pub(crate) fn install_mrpack_with_progress(
        &self,
        mut pack: PreparedMrpack,
        options: MrpackInstallOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
    ) -> Result<Instance> {
        check_cancelled_with_progress(options.cancelled, progress)?;
        if let Some(prog) = progress {
            prog.set_status("Installing Modrinth pack...");
        }
        let name = options.name.unwrap_or(&pack.index.name);
        validate_label("Modrinth pack name", name)?;
        let (version, loader) = pack_dependencies(&pack.index.dependencies)?;
        ensure!(
            options.allow_untrusted || pack.untrusted_files.is_empty(),
            "The Modrinth pack contains files that require approval"
        );
        let paths = download_paths(&pack.downloads, options.enabled_optional)?;
        let icon = if !matches!(options.icon, "" | "default") {
            options.icon.to_owned()
        } else {
            let target_key =
                super::icon::sanitize_icon_key(&format!("Modrinth_{name}_Icon"), "modrinth_icon");
            if let Some(installed) = super::icon::install_bundled_icon_from_zip(
                self.icons_dir(),
                &mut pack.archive,
                &[
                    "",
                    "overrides",
                    "client-overrides",
                    "minecraft",
                    ".minecraft",
                    "overrides/minecraft",
                    "overrides/.minecraft",
                    "client-overrides/minecraft",
                    "client-overrides/.minecraft",
                ],
                &target_key,
            ) {
                installed
            } else if options.managed.is_some() {
                "modrinth".to_owned()
            } else {
                "default".to_owned()
            }
        };

        let stage = self.stage()?;
        initialize_instance(stage.path(), name, version, &icon, loader)?;
        write_pack_settings(stage.path(), name, &pack.index, options.managed)?;
        let minecraft = stage.path().join("minecraft");
        let provenance = stage.path().join("mrpack");
        fs::create_dir(&provenance)?;
        fs::write(provenance.join(INDEX_NAME), &pack.raw)?;
        for layer in ["overrides", "client-overrides"] {
            if let Some(paths) = apply_overrides(
                &mut pack.archive,
                &minecraft,
                layer,
                options.cancelled,
                progress,
            )? {
                fs::write(provenance.join(format!("{layer}.txt")), paths)?;
            }
        }

        let count = pack.downloads.len();
        if let Some(cb) = options.on_progress {
            cb(0, count);
        }
        if count > 0 {
            if let Some(prog) = progress {
                let download_stage = self.stage()?;
                let targets: Vec<(&Download, PathBuf)> = pack
                    .downloads
                    .iter()
                    .zip(paths)
                    .map(|(item, path)| (item, minecraft.join(path)))
                    .collect();
                let staged = download_mrpack_items_concurrently(
                    download_stage.path(),
                    &targets,
                    0,
                    count,
                    options.allow_untrusted,
                    prog,
                    options.cancelled,
                    options.on_progress,
                )?;
                prog.set_status("Finalizing Modrinth pack files...");
                for ((item, target), temp_file) in targets.into_iter().zip(staged) {
                    check_cancelled_with_progress(options.cancelled, progress)?;
                    let parent = target
                        .parent()
                        .context("Download file has no parent directory")?;
                    fs::create_dir_all(parent)?;
                    temp_file.persist(&target)?;
                    let _ = write_downloaded_pw_toml(&target, item);
                }
            } else {
                let client = download_client(options.allow_untrusted)?;
                for (index, (item, path)) in pack.downloads.iter().zip(paths).enumerate() {
                    let target = minecraft.join(&path);
                    download(&client, &target, item, options.cancelled)?;
                    let _ = write_downloaded_pw_toml(&target, item);
                    if let Some(cb) = options.on_progress {
                        cb(index + 1, count);
                    }
                }
            }
        }

        check_cancelled_with_progress(options.cancelled, progress)?;
        let _lock = self.lock()?;
        check_cancelled_with_progress(options.cancelled, progress)?;
        self.commit(stage.path(), name, options.group)
    }
}

fn export_dependencies(source: &Path) -> Result<BTreeMap<String, String>> {
    let mut raw = Vec::new();
    File::open(source.join(PACK))?
        .take(INDEX_LIMIT + 1)
        .read_to_end(&mut raw)?;
    ensure!(
        raw.len() as u64 <= INDEX_LIMIT,
        "Instance pack profile exceeds 16 MiB"
    );
    let profile: Value = serde_json::from_slice(&raw).context("Read instance pack profile")?;
    let components = profile["components"]
        .as_array()
        .context("The instance has no component list")?;
    let mut dependencies = BTreeMap::new();
    for component in components {
        if component["disabled"].as_bool() == Some(true) {
            continue;
        }
        let dependency = match component["uid"].as_str() {
            Some("net.minecraft") => "minecraft",
            Some("net.fabricmc.fabric-loader") => "fabric-loader",
            Some("org.quiltmc.quilt-loader") => "quilt-loader",
            Some("net.minecraftforge") => "forge",
            Some("net.neoforged") => "neoforge",
            _ => continue,
        };
        let version = component["version"]
            .as_str()
            .filter(|version| !version.is_empty())
            .or_else(|| component["cachedVersion"].as_str())
            .with_context(|| format!("Missing {dependency} version"))?;
        dependencies.insert(dependency.to_owned(), version.to_owned());
    }
    pack_dependencies(&dependencies)?;
    Ok(dependencies)
}

fn export_references(source: &Path) -> Result<BTreeMap<String, ExportReference>> {
    let stored = source.join("mrpack").join(INDEX_NAME);
    let file = match File::open(stored) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error.into()),
    };
    let mut raw = Vec::new();
    file.take(INDEX_LIMIT + 1).read_to_end(&mut raw)?;
    ensure!(
        raw.len() as u64 <= INDEX_LIMIT,
        "Stored Modrinth pack index exceeds 16 MiB"
    );
    let index: Index = serde_json::from_slice(&raw).context("Read stored Modrinth pack index")?;
    let mut references = BTreeMap::new();
    for entry in index.files {
        let Some(hash) = entry
            .hashes
            .map(|hashes| hashes.sha512.to_ascii_lowercase())
        else {
            continue;
        };
        let mut urls = entry
            .downloads
            .into_iter()
            .filter_map(|url| export_download_url(&url))
            .collect::<Vec<_>>();
        if urls.is_empty() {
            continue;
        }
        let client_only = entry
            .env
            .is_some_and(|env| env.server == Some(Side::Unsupported));
        let reference = references.entry(hash).or_insert_with(|| ExportReference {
            urls: Vec::new(),
            client_only: false,
        });
        reference.client_only |= client_only;
        urls.retain(|url| !reference.urls.contains(url));
        reference.urls.extend(urls);
    }
    Ok(references)
}

fn installed_export_reference(
    metadata: &super::resources::PwTomlMetadata,
    fingerprint: &ExportFingerprint,
) -> Option<ExportReference> {
    let expected = match metadata.hash_format.to_ascii_lowercase().as_str() {
        "sha1" => &fingerprint.sha1,
        "sha512" => &fingerprint.sha512,
        _ => return None,
    };
    if !expected.eq_ignore_ascii_case(&metadata.hash) {
        return None;
    }
    Some(ExportReference {
        urls: vec![export_download_url(&metadata.download_url)?],
        client_only: metadata.side.eq_ignore_ascii_case("client"),
    })
}

fn export_download_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && is_download_url(&url)
        && matches!(url.host_str(), Some(CDN_HOST | "github.com" | "raw.githubusercontent.com" | "gitlab.com")))
        .then(|| url.to_string())
}

fn fingerprint_export_file(
    file: &mut File,
    name: &str,
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<ExportFingerprint> {
    let snapshot = file.metadata()?;
    let mut sha1 = Sha1::new();
    let mut sha512 = Sha512::new();
    let mut size = 0;
    let mut buffer = [0; 32 * 1024];
    loop {
        check_cancelled_with_progress(cancelled, progress)?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        sha1.update(&buffer[..count]);
        sha512.update(&buffer[..count]);
        size += count as u64;
    }
    check_cancelled_with_progress(cancelled, progress)?;
    verify_export_snapshot(file, &snapshot, size, name)?;
    Ok(ExportFingerprint {
        snapshot,
        sha1: format!("{:x}", sha1.finalize()),
        sha512: format!("{:x}", sha512.finalize()),
        size,
    })
}

fn export_reference(
    fingerprint: ExportFingerprint,
    reference: &ExportReference,
    name: &str,
    optional_files: bool,
) -> (String, Value) {
    let optional_path = if optional_files {
        name.strip_suffix(".disabled")
    } else {
        None
    };
    let (path, side) = match optional_path {
        Some(path) => (path, "optional"),
        None => (name, "required"),
    };
    let entry = json!({
        "path": path,
        "env": {"client": side, "server": if reference.client_only { "unsupported" } else { side }},
        "hashes": {"sha1": fingerprint.sha1, "sha512": fingerprint.sha512},
        "downloads": reference.urls,
        "fileSize": fingerprint.size,
    });
    (path.to_owned(), entry)
}

fn is_export_resource(name: &str) -> bool {
    let Some((folder, _)) = name.split_once('/') else {
        return false;
    };
    if !matches!(
        folder,
        "mods" | "coremods" | "resourcepacks" | "texturepacks" | "shaderpacks"
    ) {
        return false;
    }
    let enabled = name.strip_suffix(".disabled").unwrap_or(name);
    matches!(
        Path::new(enabled)
            .extension()
            .and_then(|suffix| suffix.to_str()),
        Some("jar" | "litemod" | "zip")
    )
}

fn collect_export_files(game: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in sorted_entries(&game.join(relative))? {
        let relative = relative.join(entry.file_name());
        if export_excluded(&relative) {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect_export_files(game, &relative, files)?;
        } else if kind.is_file() {
            files.push(relative);
        }
    }
    Ok(())
}

fn export_excluded(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    matches!(name, ".DS_Store" | "thumbs.db" | "Thumbs.db")
        || name.ends_with(".pw.toml")
        || (path.components().count() == 1
            && matches!(
                name,
                "logs" | "crash-reports" | ".cache" | ".fabric" | ".quilt"
            ))
        || (name == ".index"
            && path.parent().is_some_and(|parent| {
                parent.components().count() == 1
                    && matches!(
                        parent.to_str(),
                        Some(
                            "mods"
                                | "coremods"
                                | "nilmods"
                                | "resourcepacks"
                                | "texturepacks"
                                | "shaderpacks"
                                | "datapacks"
                        )
                    )
            }))
}

pub(super) fn export_path_name(relative: &Path) -> Result<String> {
    let relative = relative
        .to_str()
        .context("Modrinth export filename is not UTF-8")?
        .replace(std::path::MAIN_SEPARATOR, "/");
    validate_index_path(&relative)?;
    Ok(relative)
}

pub(super) fn open_export_file(game: &Path, relative: &Path) -> Result<File> {
    let path = game.join(relative);
    ensure!(
        fs::symlink_metadata(&path)?.is_file() && path.canonicalize()? == path,
        "Cannot export a non-regular or linked file at {}",
        relative.display()
    );
    File::open(path)
        .with_context(|| format!("Open selected Modrinth export file {}", relative.display()))
}

pub(super) fn verify_export_snapshot(
    file: &File,
    snapshot: &fs::Metadata,
    size: u64,
    name: &str,
) -> Result<()> {
    let after = file.metadata()?;
    ensure!(
        size == snapshot.len()
            && size == after.len()
            && snapshot.modified().ok() == after.modified().ok(),
        "File changed while exporting {name}"
    );
    Ok(())
}

fn write_pack_settings(
    stage: &Path,
    name: &str,
    index: &Index,
    origin: Option<MrpackOrigin<'_>>,
) -> Result<()> {
    let (project, pack_name, version, version_name) = match origin {
        Some(origin) => (
            origin.project_id,
            index.name.as_str(),
            if origin.version_id.is_empty() {
                index.version_id.as_deref().unwrap_or_default()
            } else {
                origin.version_id
            },
            origin.version_name,
        ),
        None => ("", name, "", ""),
    };
    let mut config = read_config(stage)?;
    for (key, value) in [
        ("ManagedPack", "true"),
        ("ManagedPackType", "modrinth"),
        ("ManagedPackID", project),
        ("ManagedPackName", pack_name),
        ("ManagedPackVersionID", version),
        ("ManagedPackVersionName", version_name),
    ] {
        config.set(key, value);
    }
    fs::write(stage.join(CONFIG), config.lines.join("\n") + "\n")?;
    Ok(())
}

fn read_index(archive: &mut ZipArchive<BufReader<File>>) -> Result<Vec<u8>> {
    let entry = archive
        .by_name(INDEX_NAME)
        .context("Missing modrinth.index.json at the archive root")?;
    ensure!(
        !entry.is_dir() && safe_zip_path(&entry)? == Path::new(INDEX_NAME),
        "Invalid Modrinth pack index entry",
    );
    let mut raw = Vec::new();
    entry.take(INDEX_LIMIT + 1).read_to_end(&mut raw)?;
    ensure!(
        raw.len() as u64 <= INDEX_LIMIT,
        "Modrinth pack index exceeds 16 MiB"
    );
    Ok(raw)
}

type Loader<'a> = (&'static str, &'a str);

fn pack_dependencies(
    dependencies: &BTreeMap<String, String>,
) -> Result<(&str, Option<Loader<'_>>)> {
    let version = dependencies
        .get("minecraft")
        .context("Modrinth pack does not specify a Minecraft version")?;
    validate_label("Minecraft version", version)?;
    let mut loader = None;
    for (dependency, version) in dependencies {
        let uid = match dependency.as_str() {
            "minecraft" => continue,
            "fabric-loader" => "net.fabricmc.fabric-loader",
            "quilt-loader" => "org.quiltmc.quilt-loader",
            "forge" => "net.minecraftforge",
            "neoforge" => "net.neoforged",
            _ => bail!("Unsupported Modrinth pack dependency {dependency}"),
        };
        ensure!(loader.is_none(), "Modrinth pack specifies multiple loaders");
        ensure!(
            is_loader_version(version),
            "Modrinth pack must specify an exact {dependency} version"
        );
        loader = Some((uid, version.as_str()));
    }
    Ok((version, loader))
}

fn prepare_downloads_with_link_check(
    entries: Vec<IndexEntry>,
    require_urls: bool,
) -> Result<Vec<Download>> {
    let mut downloads = Vec::new();
    for entry in entries {
        let side = match entry.env {
            Some(Environment {
                client: Some(client),
                ..
            }) => client,
            Some(Environment {
                server: Some(_), ..
            }) => Side::Unsupported,
            _ => Side::Required,
        };
        if side == Side::Unsupported {
            continue;
        }

        let path = entry.path.replace('\\', "/");
        validate_index_path(&path)?;
        let sha512 = entry
            .hashes
            .with_context(|| format!("Missing SHA-512 for {path}"))?
            .sha512;
        ensure!(
            sha512.len() == 128 && sha512.bytes().all(|digit| digit.is_ascii_hexdigit()),
            "Invalid SHA-512 for {path}",
        );
        let urls = entry
            .downloads
            .into_iter()
            .filter_map(|candidate| Url::parse(&candidate).ok())
            .filter(is_download_url)
            .collect::<Vec<_>>();
        ensure!(
            !require_urls || !urls.is_empty(),
            "Missing a valid download link for {path}"
        );
        downloads.push(Download {
            path,
            optional: side == Side::Optional,
            sha512,
            size: entry.file_size,
            urls,
        });
    }
    downloads.sort_by_key(|item| item.optional);
    Ok(downloads)
}

fn prepare_downloads(entries: Vec<IndexEntry>) -> Result<Vec<Download>> {
    prepare_downloads_with_link_check(entries, true)
}

fn download_paths(downloads: &[Download], enabled_optional: &[String]) -> Result<Vec<PathBuf>> {
    let enabled_optional = enabled_optional
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let mut unique = BTreeSet::new();
    let mut paths = Vec::with_capacity(downloads.len());
    for item in downloads {
        let path = if item.optional && !enabled_optional.contains(item.path.as_str()) {
            PathBuf::from(format!("{}.disabled", item.path))
        } else {
            PathBuf::from(&item.path)
        };
        ensure!(
            unique.insert(path_key(&path)),
            "Duplicate Modrinth file path {}",
            path.display()
        );
        paths.push(path);
    }
    for path in &paths {
        ensure!(
            !path
                .ancestors()
                .skip(1)
                .any(|parent| unique.contains(&path_key(parent))),
            "Conflicting Modrinth file paths around {}",
            path.display(),
        );
    }
    Ok(paths)
}

fn path_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_path_buf()
    }
}

fn validate_index_path(path: &str) -> Result<()> {
    ensure!(
        !path.contains(['\\', ':'])
            && !path.chars().any(char::is_control)
            && path.split('/').all(|part| !matches!(part, "" | "." | "..")),
        "Modrinth index contains an invalid file path",
    );
    Ok(())
}

fn apply_overrides(
    archive: &mut ZipArchive<BufReader<File>>,
    game_dir: &Path,
    layer: &str,
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<Option<String>> {
    const MAX_ENTRIES: usize = 50_000;
    const MAX_EXPANDED_BYTES: u64 = 4 * 1024 * 1024 * 1024;
    ensure!(
        archive.len() <= MAX_ENTRIES,
        "Modrinth archive exceeds maximum entry limit"
    );
    let mut paths = BTreeSet::new();
    let mut inventory = String::new();
    let mut present = false;
    let mut expanded_bytes = 0_u64;
    for index in 0..archive.len() {
        check_cancelled_with_progress(cancelled, progress)?;
        let raw_entry = archive.by_index_raw(index)?;
        let raw_name = raw_entry.name()?.replace('\\', "/");
        if raw_name.split('/').next() != Some(layer) {
            continue;
        }
        present = true;
        let path = safe_zip_path(&raw_entry)?;
        let is_dir = raw_entry.is_dir();
        let size = raw_entry.size();
        drop(raw_entry);
        let relative = path.strip_prefix(layer)?;
        if relative.as_os_str().is_empty() {
            ensure!(is_dir, "Expected an override directory for {layer}");
            continue;
        }
        let filename = relative.to_string_lossy().replace('\\', "/");
        validate_index_path(&filename)?;
        ensure!(
            paths.insert(path_key(relative)),
            "Duplicate {layer} entry {}",
            relative.display()
        );
        let destination = game_dir.join(relative);
        if is_dir {
            fs::create_dir_all(destination)?;
            continue;
        }
        expanded_bytes = expanded_bytes
            .checked_add(size)
            .filter(|&total| total <= MAX_EXPANDED_BYTES)
            .context("Modrinth overrides exceed expanded size limit")?;

        let parent = destination
            .parent()
            .context("Override file has no parent directory")?;
        fs::create_dir_all(parent)?;
        let mut entry = archive.by_index(index)?;
        let mut output = NamedTempFile::new_in(parent)?;
        let written = io::copy(
            &mut CancellableRead {
                input: &mut entry,
                cancelled,
                progress,
            }
            .take(size.saturating_add(1)),
            &mut output,
        )?;
        ensure!(written == size, "ZIP size mismatch for {layer}/{filename}");
        output.persist(destination)?;
        inventory.push_str(&filename);
        inventory.push('\n');
    }
    Ok(present.then_some(inventory))
}

fn is_modrinth_cdn(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(CDN_HOST)
        && url.port().is_none_or(|port| port == 443)
        && is_download_url(url)
}

fn is_download_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
}

fn download_client(allow_untrusted: bool) -> Result<Client> {
    Ok(http::download_client_builder()?
    .redirect(Policy::custom(move |attempt| {
        let url = attempt.url();
        let downgrade = attempt
            .previous()
            .last()
            .is_some_and(|prior| prior.scheme() == "https" && url.scheme() != "https");
        if attempt.previous().len() >= 5
            || downgrade
            || !is_download_url(url)
            || (!allow_untrusted && !is_modrinth_cdn(url))
        {
            attempt.error("Modrinth file redirect left the approved origins or exceeded the redirect limit")
        } else {
            attempt.follow()
        }
    }))
    .build()?)
}

fn write_downloaded_pw_toml(destination: &Path, item: &Download) -> Result<()> {
    if let Some(meta) = downloaded_pw_toml(destination, item)
        && let Some(folder) = destination.parent()
    {
        super::resources::write_pw_toml(folder, &meta)?;
    }
    Ok(())
}

fn downloaded_pw_toml(
    destination: &Path,
    item: &Download,
) -> Option<super::resources::PwTomlMetadata> {
    let mut parts = item.path.split('/');
    let folder_name = parts.next()?;
    let base_file = parts.next()?;
    if parts.next().is_some()
        || !matches!(
            folder_name,
            "mods" | "resourcepacks" | "shaderpacks" | "datapacks" | "texturepacks"
        )
    {
        return None;
    }
    let url = item.urls.iter().find(|u| is_modrinth_cdn(u))?;
    let segs: Vec<&str> = url
        .path_segments()
        .map(|s| s.collect())
        .unwrap_or_default();
    if segs.len() < 4 || segs[0] != "data" || segs[2] != "versions" {
        return None;
    }
    let project_id = segs[1];
    let version_id = segs[3];
    if project_id.is_empty() || version_id.is_empty() {
        return None;
    }
    let base_no_disabled = base_file.strip_suffix(".disabled").unwrap_or(base_file);
    let raw_stem = Path::new(base_no_disabled)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(base_no_disabled);
    let slug: String = raw_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let slug_trimmed = slug.trim_matches(['-', '_', '.']);
    let slug = if slug_trimmed.is_empty() {
        project_id.to_owned()
    } else {
        slug_trimmed.to_owned()
    };
    let mut display_name = String::with_capacity(raw_stem.len());
    let mut chars = raw_stem.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '§' {
            let _ = chars.next();
        } else {
            display_name.push(c);
        }
    }
    Some(super::resources::PwTomlMetadata {
        slug,
        name: display_name,
        filename: destination
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".disabled"))
            .unwrap_or(base_no_disabled)
            .to_owned(),
        side: "both".to_owned(),
        download_mode: "url".to_owned(),
        download_url: url.to_string(),
        hash_format: "sha512".to_owned(),
        hash: item.sha512.clone(),
        provider: "modrinth".to_owned(),
        project_id: project_id.to_owned(),
        version_id: version_id.to_owned(),
        ..Default::default()
    })
}

fn download(
    client: &Client,
    destination: &Path,
    item: &Download,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    let parent = destination
        .parent()
        .context("Download file has no parent directory")?;
    fs::create_dir_all(parent)?;
    let mut failures = Vec::new();
    for url in &item.urls {
        check_cancelled(cancelled)?;
        let attempt = (|| {
            let response = client
                .get(url.clone())
                .send()
                .and_then(reqwest::blocking::Response::error_for_status)
                .map_err(reqwest::Error::without_url)?;
            if let (Some(expected), Some(size)) = (item.size, response.content_length()) {
                ensure!(
                    size == expected,
                    "Expected {expected} bytes, server returned {size}"
                );
            }
            let mut output = NamedTempFile::new_in(parent)?;
            copy_verified(
                CancellableRead {
                    input: response,
                    cancelled,
                    progress: None,
                },
                &mut output,
                item.size,
                &item.sha512,
            )?;
            output.persist(destination)?;
            Ok::<_, anyhow::Error>(())
        })();
        match attempt {
            Ok(()) => return Ok(()),
            Err(error) => failures.push(error.to_string()),
        }
    }
    check_cancelled(cancelled)?;
    bail!("Could not download {} ({})", item.path, failures.join(", "))
}

fn copy_verified(
    mut input: impl Read,
    mut output: impl Write,
    size: Option<u64>,
    sha512: &str,
) -> Result<()> {
    const MAX_MRPACK_FILE_BYTES: u64 = 1024 * 1024 * 1024;
    let mut digest = Sha512::new();
    let mut total = 0_u64;
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => bail!("Could not read Modrinth file response ({:?})", error.kind()),
        };
        total = total
            .checked_add(count as u64)
            .context("Modrinth download size overflow")?;
        ensure!(
            total <= MAX_MRPACK_FILE_BYTES,
            "Modrinth download exceeds the maximum size limit"
        );
        if let Some(size) = size {
            ensure!(
                total <= size,
                "Download exceeds declared size of {size} bytes"
            );
        }
        digest.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
    }
    if let Some(size) = size {
        ensure!(total == size, "Expected {size} bytes, received {total}");
    }
    ensure!(
        format!("{:x}", digest.finalize()).eq_ignore_ascii_case(sha512),
        "SHA-512 checksum does not match the pack index",
    );
    Ok(())
}

struct CancellableRead<'a, R> {
    input: R,
    cancelled: Option<&'a AtomicBool>,
    progress: Option<&'a Arc<TaskProgress>>,
}

impl<R: Read> Read for CancellableRead<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self
            .cancelled
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
            || self.progress.is_some_and(|p| p.is_cancelled())
        {
            return Err(io::Error::other("Modrinth pack operation cancelled"));
        }
        self.input.read(buffer)
    }
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Modrinth pack operation cancelled"
    );
    Ok(())
}

fn check_cancelled_with_progress(
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
            && !progress.is_some_and(|p| p.is_cancelled()),
        "Modrinth pack operation cancelled"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn download_mrpack_items_concurrently(
    download_stage: &Path,
    targets: &[(&Download, PathBuf)],
    base_done: usize,
    total_count: usize,
    allow_untrusted: bool,
    progress: &Arc<TaskProgress>,
    cancelled: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(usize, usize)>,
) -> Result<Vec<TempPath>> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let client = download_client(allow_untrusted)?;
    let cancel_flag = cancelled.unwrap_or_else(|| progress.cancelled_flag());
    let staged: Vec<Mutex<Option<TempPath>>> =
        (0..targets.len()).map(|_| Mutex::new(None)).collect();
    let slots: Vec<(&Download, &Mutex<Option<TempPath>>)> = targets
        .iter()
        .zip(staged.iter())
        .map(|((item, _), slot)| (*item, slot))
        .collect();
    progress.set_multi_step(true);
    progress.set_status("Downloading mods...");

    let run_job = |tx: Option<std::sync::mpsc::Sender<()>>| -> Result<()> {
        let _tx_guard = tx;
        http::run_download_job(
            &slots,
            DownloadJobOptions::new("Download Modrinth pack files", true),
            Some(progress),
            cancel_flag,
            |&(item, _)| item.urls.first().cloned(),
            |&(item, slot), step, worker_cancel| {
                let temp = download_mrpack_item_to_stage(
                    &client,
                    download_stage,
                    item,
                    step,
                    worker_cancel,
                    progress,
                )?;
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(temp);
                if let Some(sender) = _tx_guard.as_ref() {
                    let _ = sender.send(());
                }
                Ok(())
            },
        )
    };

    if let Some(cb) = on_progress {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let job_result = std::thread::scope(|scope| {
            let worker = scope.spawn(move || run_job(Some(tx)));
            // Only this receiving thread assigns sequence numbers. Workers can
            // finish and enqueue their notifications in either order.
            for (index, ()) in rx.into_iter().enumerate() {
                cb(base_done + index + 1, total_count);
            }
            worker
                .join()
                .map_err(|_| anyhow::anyhow!("Modrinth download worker panicked"))?
        });
        job_result?;
    } else {
        run_job(None)?;
    }

    staged
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .context("Missing staged Modrinth download")
        })
        .collect()
}

fn download_mrpack_item_to_stage(
    client: &Client,
    download_stage: &Path,
    item: &Download,
    step: &TaskStepHandle,
    cancelled: &AtomicBool,
    progress: &Arc<TaskProgress>,
) -> std::result::Result<TempPath, TransferError> {
    const MAX_MRPACK_FILE_BYTES: u64 = 1024 * 1024 * 1024;
    let is_cancelled = || cancelled.load(Ordering::Relaxed) || progress.is_cancelled();
    let mut errors: Vec<TransferError> = Vec::with_capacity(item.urls.len());
    for (attempt_idx, url) in item.urls.iter().enumerate() {
        if is_cancelled() {
            return Err(TransferError::cancelled(Some(url)));
        }
        if attempt_idx > 0 {
            step.set_status(format!(
                "Requesting {}",
                truncate_url_human_friendly(url, 80, false)
            ));
        }
        let attempt = (|| -> std::result::Result<TempPath, TransferError> {
            let response = client
                .get(url.clone())
                .send()
                .map_err(|err| TransferError::from_reqwest(Some(url), err))?;
            let status = response.status();
            if !status.is_success() {
                let retry_after = if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                    response
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(http::parse_retry_after)
                } else {
                    None
                };
                return Err(TransferError::from_http_status(Some(url), status, retry_after));
            }
            if let (Some(expected), Some(size)) = (item.size, response.content_length())
                && size != expected
            {
                return Err(TransferError::new(
                    Some(url),
                    format!("Expected {expected} bytes, server returned {size}"),
                ));
            }
            let mut output = NamedTempFile::new_in(download_stage)
                .map_err(|err| TransferError::from_anyhow(Some(url), err.into()))?;
            http::stream_to_file(
                response,
                &mut output,
                MAX_MRPACK_FILE_BYTES,
                item.size,
                Some(ExpectedHash {
                    kind: DigestKind::Sha512,
                    hex: &item.sha512,
                }),
                Some(cancelled),
                Some(step),
            )
            .map_err(|err| TransferError::from_anyhow(Some(url), err))?;
            if is_cancelled() {
                return Err(TransferError::cancelled(Some(url)));
            }
            output
                .flush()
                .map_err(|err| TransferError::from_anyhow(Some(url), err.into()))?;
            Ok(output.into_temp_path())
        })();
        match attempt {
            Ok(file) => return Ok(file),
            Err(err) => {
                if err.is_cancelled || err.permanent_local_failure || is_cancelled() {
                    return Err(err);
                }
                errors.push(err);
            }
        }
    }
    if is_cancelled() {
        return Err(TransferError::cancelled(item.urls.first()));
    }
    if errors.len() == 1 {
        return Err(errors.pop().expect("single error"));
    }
    let summary = errors
        .iter()
        .map(|err| err.message.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let all_404 = !errors.is_empty() && errors.iter().all(|err| err.http_status == Some(404));
    let http_status = if all_404 {
        Some(404)
    } else {
        errors.last().and_then(|err| err.http_status)
    };
    let retry_after_secs = errors.iter().filter_map(|err| err.retry_after_secs).max();
    let is_network_offline =
        !errors.is_empty() && errors.iter().all(|err| err.is_network_offline);
    Err(TransferError {
        url_for_display: item
            .urls
            .first()
            .map(TransferError::scrub_url)
            .unwrap_or_default(),
        message: format!("Could not download {} ({summary})", item.path),
        http_status,
        retry_after_secs,
        is_network_offline,
        is_cancelled: false,
        permanent_local_failure: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{
        cell::RefCell,
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
        time::{Duration, Instant},
    };
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn exports_matching_download_hashes_and_selected_overrides() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let store = Store::new(temporary.path().join("launcher"))?;
        let instance = store.create("Editable fixture", "", "1.21.1", "default")?;
        store.install_loader_component_allowing_conflicts(
            &instance,
            "net.fabricmc.fabric-loader",
            "0.16.14",
        )?;
        let tracked = b"origin";
        let tracked_hash = format!("{:x}", Sha512::digest(tracked));
        let stale_hash = format!("{:x}", Sha512::digest(b"previous bytes"));
        let game = instance.game_dir();
        for (name, bytes) in [
            ("mods/optional.jar.disabled", tracked.as_slice()),
            ("mods/edited.jar", b"changed".as_slice()),
            ("config/instance.cfg", b"selected".as_slice()),
            ("config/unselected.txt", b"omitted".as_slice()),
            ("logs/latest.log", b"excluded".as_slice()),
            ("mods/.index/registry.toml", b"excluded".as_slice()),
            ("mods/source.pw.toml", b"excluded".as_slice()),
        ] {
            let path = game.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, bytes)?;
        }
        let prior = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": "Old title",
            "dependencies": {"minecraft": "1.21.1"},
            "files": [
                {"path": "mods/old-name.jar", "env": {"client": "required", "server": "unsupported"},
                 "hashes": {"sha512": tracked_hash.to_uppercase()}, "downloads": ["https://cdn.modrinth.com/data/project/foo.jar"]},
                {"path": "mods/edited.jar", "hashes": {"sha512": stale_hash}, "downloads": ["https://cdn.modrinth.com/data/project/stale.jar"]},
            ]
        });
        fs::create_dir(instance.path.join("mrpack"))?;
        fs::write(
            instance.path.join("mrpack").join(INDEX_NAME),
            serde_json::to_vec(&prior)?,
        )?;
        let selectable = store.mrpack_export_files(&instance)?;
        assert!(selectable.contains(&PathBuf::from("config/unselected.txt")));
        assert!(selectable.iter().all(|file| !file.starts_with("logs")
            && !file.starts_with("mods/.index")
            && !file.ends_with("source.pw.toml")));
        let selected = [
            "mods/optional.jar.disabled",
            "mods/edited.jar",
            "config/instance.cfg",
        ]
        .map(PathBuf::from);
        let cancelled = AtomicBool::new(false);
        let progress = RefCell::new(Vec::new());
        let report = |done, total| progress.borrow_mut().push((done, total));
        let options = || MrpackExportOptions {
            name: "",
            version: "v2",
            summary: "Example export",
            optional_files: true,
            included_files: &selected,
            lookup_unindexed: false,
            cancelled: Some(&cancelled),
            on_progress: Some(&report),
        };
        let destination = temporary.path().join("export.mrpack");
        store.export_mrpack(&instance, &destination, options())?;
        assert_eq!(
            Store::inspect_archive(&destination)?,
            super::super::ArchiveKind::Modrinth
        );
        let mut archive = ZipArchive::new(File::open(&destination)?)?;
        assert_eq!(archive.name_for_index(0).transpose()?.as_deref(), Some(INDEX_NAME));
        let exported: Value = serde_json::from_reader(archive.by_name(INDEX_NAME)?)?;
        assert_eq!(exported["name"], "Editable fixture");
        assert_eq!(exported["versionId"], "v2");
        assert_eq!(exported["summary"], "Example export");
        assert_eq!(
            exported["dependencies"],
            json!({"minecraft": "1.21.1", "fabric-loader": "0.16.14"})
        );
        assert_eq!(
            exported["files"],
            json!([{
                "path": "mods/optional.jar",
                "env": {"client": "optional", "server": "unsupported"},
                "hashes": {"sha1": format!("{:x}", Sha1::digest(tracked)), "sha512": tracked_hash},
                "fileSize": tracked.len(),
                "downloads": ["https://cdn.modrinth.com/data/project/foo.jar"],
            }])
        );
        let mut bytes = String::new();
        archive
            .by_name("overrides/mods/edited.jar")?
            .read_to_string(&mut bytes)?;
        assert_eq!(bytes, "changed");
        assert!(
            archive
                .index_for_name("overrides/config/instance.cfg")
                .is_some()
        );
        assert!(
            archive
                .index_for_name("overrides/config/unselected.txt")
                .is_none()
        );
        assert!(
            archive
                .index_for_name("overrides/mods/optional.jar.disabled")
                .is_none()
        );
        let prepared = Store::prepare_mrpack(&destination)?;
        assert_eq!(prepared.optional_files(), ["mods/optional.jar"]);
        assert_eq!(
            progress.borrow().as_slice(),
            [(0, 3), (1, 3), (2, 3), (3, 3)]
        );
        assert!(
            store
                .export_mrpack(&instance, &destination, options())
                .is_err()
        );

        let cancel_export = |done, _| {
            if done == 2 {
                cancelled.store(true, Ordering::Relaxed);
            }
        };
        let interrupted = temporary.path().join("interrupted.mrpack");
        assert!(
            store
                .export_mrpack(
                    &instance,
                    &interrupted,
                    MrpackExportOptions {
                        on_progress: Some(&cancel_export),
                        ..options()
                    }
                )
                .is_err()
        );
        assert!(!interrupted.exists());
        cancelled.store(false, Ordering::Relaxed);
        let traversal = [PathBuf::from("../outside.txt")];
        assert!(
            store
                .export_mrpack(
                    &instance,
                    &interrupted,
                    MrpackExportOptions {
                        included_files: &traversal,
                        ..options()
                    }
                )
                .is_err()
        );

        let offline = temporary.path().join("offline.mrpack");
        let included = [PathBuf::from("config/instance.cfg")];
        store.export_mrpack(
            &instance,
            &offline,
            MrpackExportOptions {
                included_files: &included,
                ..options()
            },
        )?;
        let imported = store.import_mrpack(&offline, Some("Round trip"), "Imported")?;
        assert_eq!(imported.version, "1.21.1");
        assert_eq!(
            fs::read(imported.game_dir().join("config/instance.cfg"))?,
            b"selected"
        );
        Ok(())
    }

    #[test]
    fn imports_client_overrides_and_records_prism_components() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().join("launcher"))?;
        let source = directory.path().join("client.mrpack");
        let manifest = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": "Modrinth client",
            "versionId": "fixture",
            "dependencies": {"minecraft": "1.21.1", "fabric-loader": "0.16.14"},
            "files": [{"path": "mods/server.jar", "env": {"client": "unsupported", "server": "required"}}],
        });
        make_pack(
            &source,
            &manifest,
            &[
                ("client-overrides/config/overlap.cfg", "client"),
                ("overrides/config/overlap.cfg", "common"),
                ("overrides/options.txt", "common"),
                ("server-overrides/server.properties", "server"),
            ],
        )?;

        let imported = store.import_mrpack(&source, None, "Imported")?;
        let game = imported.game_dir();
        assert_eq!(imported.name, "Modrinth client");
        assert_eq!(imported.version, "1.21.1");
        assert_eq!(imported.group, "Imported");
        let config = read_config(&imported.path)?;
        assert!(config.enabled("ManagedPack"));
        assert_eq!(config.get("ManagedPackType").as_deref(), Some("modrinth"));
        assert_eq!(
            config.get("ManagedPackName").as_deref(),
            Some("Modrinth client")
        );
        assert_eq!(config.get("ManagedPackID").as_deref(), Some(""));
        assert_eq!(config.get("ManagedPackVersionID").as_deref(), Some(""));
        assert_eq!(
            fs::read_to_string(game.join("config/overlap.cfg"))?,
            "client"
        );
        assert_eq!(fs::read_to_string(game.join("options.txt"))?, "common");
        assert!(!game.join("server.properties").exists());
        assert!(!game.join("mods/server.jar").exists());
        let profile: Value =
            serde_json::from_slice(&fs::read(imported.path.join(super::super::PACK))?)?;
        assert_eq!(
            profile["components"][1],
            json!({
                "uid": "net.fabricmc.fabric-loader",
                "version": "0.16.14",
            })
        );
        let source_index: Value =
            serde_json::from_slice(&fs::read(imported.path.join("mrpack").join(INDEX_NAME))?)?;
        assert_eq!(source_index, manifest);
        assert_eq!(
            fs::read_to_string(imported.path.join("mrpack/client-overrides.txt"))?,
            "config/overlap.cfg\n",
        );
        assert_eq!(store.list()?.len(), 1);
        Ok(())
    }

    #[test]
    fn rejects_unsupported_loader_and_invalid_pack_without_publishing() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().join("launcher"))?;
        let source = directory.path().join("unsupported.mrpack");
        let mut manifest = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": "Incomplete",
            "versionId": "fixture",
            "dependencies": {"minecraft": "1.21.1", "unknown-loader": "21.1.0"},
            "files": [{"path": "mods/client.jar"}],
        });
        make_pack(&source, &manifest, &[])?;
        let error = store.import_mrpack(&source, None, "").unwrap_err();
        assert!(error.to_string().contains("unknown-loader"));
        assert!(store.list()?.is_empty());

        manifest["dependencies"] = json!({"minecraft": "1.21.1"});
        manifest["files"] = json!([]);
        make_pack(
            &source,
            &manifest,
            &[
                ("overrides/config", "file"),
                (
                    "client-overrides/config/setting",
                    "cannot make a directory over a file",
                ),
            ],
        )?;
        assert!(store.import_mrpack(&source, None, "").is_err());
        assert!(store.list()?.is_empty());
        assert_eq!(fs::read_dir(store.instances_dir())?.count(), 0);
        Ok(())
    }

    #[test]
    fn validates_optional_paths_download_protocols_and_hashes() -> Result<()> {
        let bytes = b"download";
        let digest = format!("{:x}", Sha512::digest(bytes));
        let index = json!({
            "path": "mods\\optional.jar",
            "env": {"client": "optional", "server": "unsupported"},
            "hashes": {"sha512": digest},
            "fileSize": bytes.len(),
            "downloads": [
                "file:///a/n",
                "https://github.com/n",
                "https://cdn.modrinth.com/data/n",
            ],
        });
        let items = prepare_downloads(vec![serde_json::from_value(index)?])?;
        assert_eq!(items[0].path, "mods/optional.jar");
        assert_eq!(items[0].urls.len(), 2);
        assert!(!is_modrinth_cdn(&items[0].urls[0]));
        assert!(is_modrinth_cdn(&items[0].urls[1]));
        assert_eq!(
            download_paths(&items, &[])?,
            [Path::new("mods/optional.jar.disabled")]
        );
        assert_eq!(
            download_paths(&items, &[items[0].path.clone()])?,
            [Path::new("mods/optional.jar")]
        );
        let mut output = Vec::new();
        copy_verified(&bytes[..], &mut output, items[0].size, &items[0].sha512)?;
        assert_eq!(output, bytes);
        assert!(copy_verified(&bytes[..], Vec::new(), Some(1), &digest).is_err());
        assert!(copy_verified(&b"payload!"[..], Vec::new(), None, &digest).is_err());
        Ok(())
    }

    #[test]
    fn installs_verified_mirrors_and_selected_options_with_managed_identity() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().join("launcher"))?;
        let source = directory.path().join("renamed.zip");
        let server = TcpListener::bind("127.0.0.1:0")?;
        server.set_nonblocking(true)?;
        let address = server.local_addr()?;
        let digest = format!("{:x}", Sha512::digest(b"verified"));
        let manifest = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": "Project title",
            "versionId": "manifest-id",
            "dependencies": {"minecraft": "1.21.1", "neoforge": "21.1.0"},
            "files": [
                {"path": "mods/enabled.jar", "env": {"client": "optional"}, "hashes": {"sha512": digest}, "fileSize": 8,
                 "downloads": [format!("http://{address}/wrong"), format!("http://{address}/enabled")]},
                {"path": "mods/disabled.jar", "env": {"client": "optional"}, "hashes": {"sha512": digest},
                 "downloads": [format!("http://{address}/disabled")]},
                {"path": "mods/server.jar", "env": {"server": "required"}},
            ],
        });
        make_pack(
            &source,
            &manifest,
            &[("client-overrides/mods/bundled.jar", "fixture")],
        )?;

        let prepared = Store::prepare_mrpack_if_present(&source)?.context("Expected pack")?;
        assert_eq!(prepared.name(), "Project title");
        assert_eq!(
            prepared.optional_files(),
            ["mods/enabled.jar", "mods/disabled.jar"]
        );
        assert_eq!(
            prepared.untrusted_files(),
            ["mods/bundled.jar", "mods/disabled.jar", "mods/enabled.jar"]
        );
        let chosen = vec!["mods/enabled.jar".to_owned()];
        let progress = RefCell::new(Vec::new());
        let report = |done, total| progress.borrow_mut().push((done, total));
        let options = || MrpackInstallOptions {
            name: Some("My selected pack"),
            group: "Test imports",
            icon: "default",
            managed: Some(MrpackOrigin {
                project_id: "project-id",
                version_id: "version-id",
                version_name: "Release 2",
            }),
            enabled_optional: &chosen,
            allow_untrusted: true,
            cancelled: None,
            on_progress: Some(&report),
        };
        assert!(
            store
                .install_mrpack(
                    prepared,
                    MrpackInstallOptions {
                        allow_untrusted: false,
                        ..options()
                    }
                )
                .is_err()
        );
        assert!(store.list()?.is_empty());
        let cancelled = AtomicBool::new(true);
        assert!(
            store
                .install_mrpack(
                    Store::prepare_mrpack(&source)?,
                    MrpackInstallOptions {
                        cancelled: Some(&cancelled),
                        ..options()
                    }
                )
                .is_err()
        );
        assert_eq!(fs::read_dir(store.instances_dir())?.count(), 0);

        let requests = thread::spawn(move || -> Result<Vec<String>> {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut requests = Vec::new();
            while requests.len() < 3 {
                let mut stream = match server.accept() {
                    Ok((stream, _)) => stream,
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line)?;
                let path = line
                    .split_whitespace()
                    .nth(1)
                    .context("Missing request path")?
                    .to_owned();
                loop {
                    line.clear();
                    if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                        break;
                    }
                }
                let body = if path == "/wrong" {
                    "rejected"
                } else {
                    "verified"
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n{body}"
                )?;
                requests.push(path);
            }
            Ok(requests)
        });
        let installed =
            store.install_mrpack(Store::prepare_mrpack_file(File::open(source)?)?, options());
        assert_eq!(
            requests.join().expect("fixture server thread")?,
            ["/wrong", "/enabled", "/disabled"]
        );
        let installed = installed?;
        let game = installed.game_dir();
        assert_eq!(fs::read(game.join("mods/enabled.jar"))?, b"verified");
        assert_eq!(
            fs::read(game.join("mods/disabled.jar.disabled"))?,
            b"verified"
        );
        assert_eq!(fs::read(game.join("mods/bundled.jar"))?, b"fixture");
        assert!(!game.join("mods/server.jar").exists());
        assert_eq!(installed.icon, "modrinth");
        assert_eq!(installed.name, "My selected pack");
        assert_eq!(installed.group, "Test imports");
        let config = read_config(&installed.path)?;
        assert_eq!(config.get("ManagedPackID").as_deref(), Some("project-id"));
        assert_eq!(
            config.get("ManagedPackName").as_deref(),
            Some("Project title")
        );
        assert_eq!(
            config.get("ManagedPackVersionID").as_deref(),
            Some("version-id")
        );
        assert_eq!(
            config.get("ManagedPackVersionName").as_deref(),
            Some("Release 2")
        );
        let profile: Value =
            serde_json::from_slice(&fs::read(installed.path.join(super::super::PACK))?)?;
        assert_eq!(
            profile["components"][1],
            json!({"uid": "net.neoforged", "version": "21.1.0"})
        );
        assert_eq!(progress.into_inner(), [(0, 2), (1, 2), (2, 2)]);
        Ok(())
    }

    fn make_pack(path: &Path, manifest: &Value, entries: &[(&str, &str)]) -> Result<()> {
        let mut writer = ZipWriter::new(File::create(path)?);
        let options = SimpleFileOptions::default();
        writer.start_file(INDEX_NAME, options)?;
        writer.write_all(&serde_json::to_vec(manifest)?)?;
        for (path, contents) in entries {
            writer.start_file(*path, options)?;
            writer.write_all(contents.as_bytes())?;
        }
        writer.finish()?;
        Ok(())
    }

    #[test]
    fn mrpack_import_installs_bundled_icon_when_un_customized() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let icons_dir = temp.path().join("icons-override");
        let store = Store::new(temp.path().join("data"))?.with_icons_dir(icons_dir.clone());
        let mut root_png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            16,
            16,
            image::Rgba([20, 120, 240, 255]),
        ))
        .write_to(
            &mut std::io::Cursor::new(&mut root_png),
            image::ImageFormat::Png,
        )?;
        let mut overrides_png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            16,
            16,
            image::Rgba([240, 120, 20, 255]),
        ))
        .write_to(
            &mut std::io::Cursor::new(&mut overrides_png),
            image::ImageFormat::Png,
        )?;

        let manifest = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "versionId": "1.0.0",
            "name": "Icon Pack",
            "dependencies": { "minecraft": "1.21.1" },
            "files": []
        });

        // Root icon.png wins over overrides/icon.png.
        let both_path = temp.path().join("both.mrpack");
        {
            let mut writer = ZipWriter::new(File::create(&both_path)?);
            let opts = SimpleFileOptions::default();
            writer.start_file(INDEX_NAME, opts)?;
            writer.write_all(&serde_json::to_vec(&manifest)?)?;
            writer.start_file("overrides/icon.png", opts)?;
            writer.write_all(&overrides_png)?;
            writer.start_file("icon.png", opts)?;
            writer.write_all(&root_png)?;
            writer.finish()?;
        }
        let installed = store.install_mrpack(
            Store::prepare_mrpack(&both_path)?,
            MrpackInstallOptions {
                name: Some("Icon Pack"),
                group: "",
                icon: "",
                managed: None,
                enabled_optional: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
        )?;
        assert_eq!(installed.icon, "Modrinth_Icon Pack_Icon");
        assert_eq!(
            fs::read(icons_dir.join("Modrinth_Icon Pack_Icon.png"))?,
            root_png
        );

        // overrides/icon.png is picked when root icon is absent.
        let overrides_only = temp.path().join("overrides_only.mrpack");
        {
            let mut writer = ZipWriter::new(File::create(&overrides_only)?);
            let opts = SimpleFileOptions::default();
            writer.start_file(INDEX_NAME, opts)?;
            writer.write_all(&serde_json::to_vec(&manifest)?)?;
            writer.start_file("overrides/icon.png", opts)?;
            writer.write_all(&overrides_png)?;
            writer.finish()?;
        }
        let second = store.install_mrpack(
            Store::prepare_mrpack(&overrides_only)?,
            MrpackInstallOptions {
                name: Some("Overrides Icon"),
                group: "",
                icon: "default",
                managed: None,
                enabled_optional: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
        )?;
        assert_eq!(second.icon, "Modrinth_Overrides Icon_Icon");
        assert_eq!(
            fs::read(icons_dir.join("Modrinth_Overrides Icon_Icon.png"))?,
            overrides_png
        );

        // User-selected/browser-supplied icon key overrides archive icon.
        let custom = store.install_mrpack(
            Store::prepare_mrpack(&both_path)?,
            MrpackInstallOptions {
                name: Some("Browser Selected"),
                group: "",
                icon: "modrinth_browser-icon",
                managed: Some(MrpackOrigin {
                    project_id: "proj",
                    version_id: "ver",
                    version_name: "1.0",
                }),
                enabled_optional: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
        )?;
        assert_eq!(custom.icon, "modrinth_browser-icon");
        Ok(())
    }

    #[test]
    fn mrpack_install_handles_oversized_and_minecraft_folder_icons() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let icons_dir = temp.path().join("icons");
        let store = Store::new(temp.path().join("data"))?.with_icons_dir(icons_dir.clone());

        let mut large_png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1200,
            1200,
            image::Rgba([25, 160, 210, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut large_png), image::ImageFormat::Png)?;

        let mut dot_mc_png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            32,
            32,
            image::Rgba([90, 200, 90, 255]),
        ))
        .write_to(
            &mut std::io::Cursor::new(&mut dot_mc_png),
            image::ImageFormat::Png,
        )?;

        let manifest = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "versionId": "1.0.0",
            "name": "Big Icon Pack",
            "dependencies": { "minecraft": "1.21.1" },
            "files": []
        });

        let oversized_pack = temp.path().join("oversized.mrpack");
        {
            let mut writer = ZipWriter::new(File::create(&oversized_pack)?);
            let opts = SimpleFileOptions::default();
            writer.start_file(INDEX_NAME, opts)?;
            writer.write_all(&serde_json::to_vec(&manifest)?)?;
            writer.start_file("overrides/icon.png", opts)?;
            writer.write_all(&large_png)?;
            writer.finish()?;
        }
        let installed = store.install_mrpack(
            Store::prepare_mrpack(&oversized_pack)?,
            MrpackInstallOptions {
                name: Some("Big Icon Pack"),
                group: "",
                icon: "",
                managed: None,
                enabled_optional: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
        )?;
        assert_eq!(installed.icon, "Modrinth_Big Icon Pack_Icon");
        assert_eq!(
            fs::read(icons_dir.join("Modrinth_Big Icon Pack_Icon.png"))?,
            large_png
        );

        let minecraft_icon_pack = temp.path().join("mc_icon.mrpack");
        {
            let mut writer = ZipWriter::new(File::create(&minecraft_icon_pack)?);
            let opts = SimpleFileOptions::default();
            writer.start_file(INDEX_NAME, opts)?;
            writer.write_all(&serde_json::to_vec(&manifest)?)?;
            writer.start_file("minecraft/icon.png", opts)?;
            writer.write_all(&dot_mc_png)?;
            writer.finish()?;
        }
        let mc_installed = store.install_mrpack(
            Store::prepare_mrpack(&minecraft_icon_pack)?,
            MrpackInstallOptions {
                name: Some("Minecraft Folder Icon"),
                group: "",
                icon: "",
                managed: None,
                enabled_optional: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
        )?;
        assert_eq!(mc_installed.icon, "Modrinth_Minecraft Folder Icon_Icon");
        assert_eq!(
            fs::read(icons_dir.join("Modrinth_Minecraft Folder Icon_Icon.png"))?,
            dot_mc_png
        );
        Ok(())
    }

    #[test]
    fn writes_pw_toml_metadata_for_downloaded_modrinth_cdn_resources() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rp_dir = dir.path().join("resourcepacks");
        fs::create_dir_all(&rp_dir)?;
        let dest = rp_dir.join("§aChests§8-1.0.zip");
        fs::write(&dest, b"PK\x05\x06")?;

        let dl = Download {
            path: "resourcepacks/§aChests§8-1.0.zip".into(),
            optional: false,
            sha512: "a".repeat(128),
            size: Some(4),
            urls: vec![Url::parse(
                "https://cdn.modrinth.com/data/chests123/versions/ver999/%C2%A7aChests%C2%A78-1.0.zip",
            )?],
        };
        write_downloaded_pw_toml(&dest, &dl)?;

        let scanned = super::super::resources::scan_resources(
            &rp_dir,
            super::super::resources::ResourceKind::ResourcePacks,
        )?;
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].name, "Chests-1.0");
        assert_eq!(
            scanned[0].meta.as_ref().map(|m| m.provider_display()),
            Some("Modrinth")
        );
        assert_eq!(
            scanned[0].meta.as_ref().map(|m| m.project_id.as_str()),
            Some("chests123")
        );
        Ok(())
    }

    #[test]
    fn install_mrpack_with_progress_downloads_concurrently_and_handles_retry_and_abort()
    -> Result<()> {
        use crate::system::progress::{RetryDecision, TaskProgress, TaskStepState};
        use std::sync::{Arc, Condvar, Mutex};

        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().join("launcher"))?;

        let mod_a = b"concurrent-mod-a-payload";
        let mod_b = b"concurrent-mod-b-payload";
        let sha_a = format!("{:x}", Sha512::digest(mod_a));
        let sha_b = format!("{:x}", Sha512::digest(mod_b));

        // Part A: Concurrent downloads populate SubTaskProgressBar telemetry + "{done} out of {total} complete".
        let server_a = TcpListener::bind("127.0.0.1:0")?;
        let addr_a = server_a.local_addr()?;
        let arrivals = Arc::new((Mutex::new(0usize), Condvar::new()));
        let arrivals_srv = Arc::clone(&arrivals);
        let srv_a = thread::spawn(move || -> Result<()> {
            let mut handlers = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = server_a.accept()?;
                let arr = Arc::clone(&arrivals_srv);
                handlers.push(thread::spawn(move || -> Result<()> {
                    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                    let mut reader = BufReader::new(&mut stream);
                    let mut req_line = String::new();
                    reader.read_line(&mut req_line)?;
                    let mut line = String::new();
                    while reader.read_line(&mut line)? > 0 {
                        if line == "\r\n" {
                            break;
                        }
                        line.clear();
                    }
                    // Wait for both workers to connect simultaneously to prove concurrency.
                    let (lock, cv) = &*arr;
                    let mut count = lock.lock().unwrap();
                    *count += 1;
                    cv.notify_all();
                    let (guard, _) = cv
                        .wait_timeout_while(count, Duration::from_secs(3), |c| *c < 2)
                        .unwrap();
                    ensure!(*guard >= 2, "Expected 2 concurrent mrpack download workers");
                    drop(guard);

                    let body = if req_line.contains("/a.jar") {
                        mod_a.as_slice()
                    } else {
                        mod_b.as_slice()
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
            Ok(())
        });

        let pack_a_path = directory.path().join("concurrent.mrpack");
        make_pack(
            &pack_a_path,
            &json!({
                "formatVersion": 1,
                "game": "minecraft",
                "name": "Concurrent Pack",
                "versionId": "1.0",
                "dependencies": {"minecraft": "1.21.1"},
                "files": [
                    {
                        "path": "mods/a.jar",
                        "hashes": {"sha512": sha_a},
                        "fileSize": mod_a.len(),
                        "downloads": [format!("http://{addr_a}/a.jar")]
                    },
                    {
                        "path": "mods/b.jar",
                        "hashes": {"sha512": sha_b},
                        "fileSize": mod_b.len(),
                        "downloads": [format!("http://{addr_a}/b.jar")]
                    }
                ]
            }),
            &[],
        )?;

        let caller_tid = thread::current().id();
        let seen_statuses = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_wake = Arc::clone(&seen_statuses);
        let prog_cell = Arc::new(Mutex::new(None::<Arc<TaskProgress>>));
        let prog_cell_wake = Arc::clone(&prog_cell);
        let progress_a = TaskProgress::with_wake(Arc::new(move || {
            if let Some(p) = prog_cell_wake.lock().unwrap().as_ref() {
                let s = p.snapshot().status;
                if !s.is_empty() {
                    let mut list = seen_wake.lock().unwrap();
                    if list.last() != Some(&s) {
                        list.push(s);
                    }
                }
            }
        }));
        *prog_cell.lock().unwrap() = Some(Arc::clone(&progress_a));
        let reported = RefCell::new(Vec::new());
        let on_progress = |done, total| {
            assert_eq!(thread::current().id(), caller_tid);
            reported.borrow_mut().push((done, total));
        };
        let installed = store.install_mrpack_with_progress(
            Store::prepare_mrpack(&pack_a_path)?,
            MrpackInstallOptions {
                name: Some("Concurrent Pack"),
                group: "",
                icon: "default",
                managed: None,
                enabled_optional: &[],
                allow_untrusted: true,
                cancelled: Some(progress_a.cancelled_flag()),
                on_progress: Some(&on_progress),
            },
            Some(&progress_a),
        )?;
        srv_a.join().unwrap()?;
        assert_eq!(reported.into_inner(), [(0, 2), (1, 2), (2, 2)]);
        let snap_a = progress_a.snapshot();
        assert!(snap_a.is_multi_step);
        assert_eq!(snap_a.current, 2);
        assert_eq!(snap_a.total, Some(2));
        assert_eq!(snap_a.details, "2 out of 2 complete");
        assert_eq!(snap_a.steps.len(), 3);
        let group = &snap_a.steps[0];
        assert_eq!(group.state, TaskStepState::Succeeded);
        assert!(
            snap_a.steps[1..]
                .iter()
                .all(|s| s.parent_uid == Some(group.uid)
                    && s.state == TaskStepState::Succeeded
                    && s.status.starts_with("Requesting http://"))
        );
        assert!(
            seen_statuses
                .lock()
                .unwrap()
                .iter()
                .any(|s| s == "Downloading mods..."),
            "expected 'Downloading mods...' status, got {:?}",
            *seen_statuses.lock().unwrap()
        );
        assert_eq!(fs::read(installed.game_dir().join("mods/a.jar"))?, mod_a);
        assert_eq!(fs::read(installed.game_dir().join("mods/b.jar"))?, mod_b);

        // Part B: Transient 500 exhausts auto-retries -> NetworkJobFailedDialog RetryDecision::Retry heals it.
        let server_b = TcpListener::bind("127.0.0.1:0")?;
        let addr_b = server_b.local_addr()?;
        let srv_b = thread::spawn(move || -> Result<()> {
            for attempt in 0..4 {
                let (mut stream, _) = server_b.accept()?;
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                while reader.read_line(&mut line)? > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                if attempt < 3 {
                    stream.write_all(
                        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )?;
                } else {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        mod_a.len()
                    )?;
                    stream.write_all(mod_a)?;
                }
            }
            Ok(())
        });

        let pack_b_path = directory.path().join("retry.mrpack");
        make_pack(
            &pack_b_path,
            &json!({
                "formatVersion": 1,
                "game": "minecraft",
                "name": "Retry Pack",
                "versionId": "1.0",
                "dependencies": {"minecraft": "1.21.1"},
                "files": [
                    {
                        "path": "mods/a.jar",
                        "hashes": {"sha512": sha_a},
                        "fileSize": mod_a.len(),
                        "downloads": [format!("http://{addr_b}/a.jar")]
                    }
                ]
            }),
            &[],
        )?;

        let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
        let progress_b = TaskProgress::with_wake(Arc::new(move || {
            let _ = wake_tx.send(());
        }));
        let prog_b_ui = Arc::clone(&progress_b);
        let ui_thread_b = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                let snapshot = prog_b_ui.snapshot();
                if let Some(prompt) = snapshot.retry_prompt {
                    prog_b_ui.resolve_retry(RetryDecision::Retry);
                    assert_eq!(prompt.failed_requests.len(), 1);
                    assert!(snapshot.is_multi_step);
                    assert_eq!(snapshot.status, "Downloading mods...");
                    assert_eq!(snapshot.details, "0 out of 1 complete");
                    return true;
                }
                let _ = wake_rx.recv_timeout(Duration::from_millis(50));
            }
            false
        });
        let retried = store.install_mrpack_with_progress(
            Store::prepare_mrpack(&pack_b_path)?,
            MrpackInstallOptions {
                name: Some("Retry Pack"),
                group: "",
                icon: "default",
                managed: None,
                enabled_optional: &[],
                allow_untrusted: true,
                cancelled: Some(progress_b.cancelled_flag()),
                on_progress: None,
            },
            Some(&progress_b),
        )?;
        assert!(ui_thread_b.join().unwrap());
        srv_b.join().unwrap()?;
        assert_eq!(fs::read(retried.game_dir().join("mods/a.jar"))?, mod_a);

        // Part C: Persistent 500 -> RetryDecision::Abort fails without publishing partial instance.
        let server_c = TcpListener::bind("127.0.0.1:0")?;
        let addr_c = server_c.local_addr()?;
        let srv_c = thread::spawn(move || -> Result<()> {
            for _ in 0..3 {
                let (mut stream, _) = server_c.accept()?;
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                while reader.read_line(&mut line)? > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                stream.write_all(
                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )?;
            }
            Ok(())
        });

        let pack_c_path = directory.path().join("abort.mrpack");
        make_pack(
            &pack_c_path,
            &json!({
                "formatVersion": 1,
                "game": "minecraft",
                "name": "Abort Pack",
                "versionId": "1.0",
                "dependencies": {"minecraft": "1.21.1"},
                "files": [
                    {
                        "path": "mods/a.jar",
                        "hashes": {"sha512": sha_a},
                        "fileSize": mod_a.len(),
                        "downloads": [format!("http://{addr_c}/a.jar")]
                    }
                ]
            }),
            &[],
        )?;

        let (wake_c_tx, wake_c_rx) = std::sync::mpsc::channel::<()>();
        let progress_c = TaskProgress::with_wake(Arc::new(move || {
            let _ = wake_c_tx.send(());
        }));
        let prog_c_ui = Arc::clone(&progress_c);
        let ui_thread_c = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if prog_c_ui.snapshot().retry_prompt.is_some() {
                    prog_c_ui.resolve_retry(RetryDecision::Abort);
                    return true;
                }
                let _ = wake_c_rx.recv_timeout(Duration::from_millis(50));
            }
            false
        });
        let err = store
            .install_mrpack_with_progress(
                Store::prepare_mrpack(&pack_c_path)?,
                MrpackInstallOptions {
                    name: Some("Abort Pack"),
                    group: "",
                    icon: "default",
                    managed: None,
                    enabled_optional: &[],
                    allow_untrusted: true,
                    cancelled: Some(progress_c.cancelled_flag()),
                    on_progress: None,
                },
                Some(&progress_c),
            )
            .unwrap_err();
        assert!(ui_thread_c.join().unwrap());
        srv_c.join().unwrap()?;
        assert!(err.to_string().contains("500"));
        assert_eq!(store.list()?.len(), 2);
        Ok(())
    }

    #[test]
    #[ignore = "uses the public Modrinth API and downloads a public mod into a temporary fixture"]
    fn live_modrinth_export_and_install_resolve_a_known_public_mod() -> Result<()> {
        use crate::modrinth::{self, PackFilters};

        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("launcher"))?;
        let source = store.create_with_loader(
            "Public Modrinth export fixture", "", "1.21.1", "default",
            Some(("net.fabricmc.fabric-loader", "0.16.14")), None,
        )?;
        let project = modrinth::pack_details("sodium")?;
        let version = modrinth::pack_versions(&project.id, &PackFilters {
            loaders: vec!["fabric".into()],
            minecraft_versions: vec!["1.21.1".into()],
            ..Default::default()
        })?.into_iter().next().context("Sodium fixture version")?;
        let cancel = AtomicBool::new(false);
        let mut payload = modrinth::download_pack_archive(&version.archive, &cancel, |_, _| {})?;
        let game = source.game_dir();
        fs::create_dir_all(game.join("mods"))?;
        let file = "mods/verified-mod.jar.disabled";
        let _bytes = io::copy(&mut payload, &mut File::create(game.join(file))?)?;

        let output = temp.path().join("provider-lookup.mrpack");
        store.export_mrpack(&source, &output, MrpackExportOptions {
            name: "Provider lookup", version: "fixture", summary: "", optional_files: true,
            included_files: &[PathBuf::from(file)], lookup_unindexed: true,
            cancelled: Some(&cancel), on_progress: None,
        })?;
        let prepared = Store::prepare_mrpack(&output)?;
        assert_eq!(prepared.optional_files(), ["mods/verified-mod.jar"]);
        assert!(prepared.untrusted_files().is_empty());
        let installed = store.install_mrpack(prepared, MrpackInstallOptions {
            name: Some("Installed public fixture"), group: "", icon: "default",
            managed: None, enabled_optional: &["mods/verified-mod.jar".into()], allow_untrusted: false,
            cancelled: Some(&cancel), on_progress: None,
        })?;
        let written = fs::read(installed.game_dir().join("mods/verified-mod.jar"))?;
        assert_eq!(format!("{:x}", Sha512::digest(written)), version.archive.sha512.context("Public mod SHA-512")?);
        Ok(())
    }

    #[test]
    #[ignore = "downloads and updates a public Modrinth pack in a temporary fixture"]
    fn live_modrinth_installs_a_managed_pack_with_overrides() -> Result<()> {
        use crate::modrinth::{self, PackFilters};

        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("launcher"))?;
        let project = modrinth::pack_details("simply-optimized-up-to-date")?;
        let version = modrinth::pack_versions(&project.id, &PackFilters {
            loaders: vec!["fabric".into()],
            minecraft_versions: vec!["1.21.1".into()],
            ..Default::default()
        })?.into_iter().find(|version| version.id == "91uNAmXo")
            .context("Missing Simply Optimized & Up to Date 1.21.1-1.0.0 fixture")?;
        let cancel = AtomicBool::new(false);
        let archive = modrinth::download_pack_archive(&version.archive, &cancel, |_, _| {})?;
        let mut prepared = Store::prepare_mrpack_file(archive)?;
        assert!(prepared.untrusted_files().is_empty());
        assert!(prepared.optional_files().is_empty());
        let files: Vec<_> = prepared.downloads.iter()
            .map(|file| (file.path.clone(), file.sha512.clone())).collect();
        assert_eq!(files.len(), 15);
        let override_path = "config/c2me.toml";
        let expected_override = io::read_to_string(prepared.archive.by_name(&format!("overrides/{override_path}"))?)?;
        let installed = store.install_mrpack(prepared, MrpackInstallOptions {
            name: None, group: "", icon: "default",
            managed: Some(MrpackOrigin { project_id: &project.id, version_id: &version.id, version_name: &version.name }),
            enabled_optional: &[], allow_untrusted: false, cancelled: Some(&cancel), on_progress: None,
        })?;
        assert_eq!(installed.version, "1.21.1");
        let managed = installed.managed_pack()?.context("Missing installed pack origin")?;
        assert_eq!((&managed.project_id, &managed.version_id), (&project.id, &version.id));
        let profile: serde_json::Value = serde_json::from_slice(&fs::read(installed.path.join(PACK))?)?;
        assert!(profile["components"].as_array().unwrap().iter().any(|component| {
            component["uid"] == "net.fabricmc.fabric-loader" && component["version"] == "0.18.4"
        }));
        let game = installed.game_dir();
        assert_eq!(fs::read_to_string(game.join(override_path))?, expected_override);
        for (path, sha512) in &files {
            assert_eq!(super::super::resources::hash_file_sha512(&game.join(path))?, sha512.as_str(), "{path}");
        }

        let update = modrinth::pack_versions(&project.id, &PackFilters {
            loaders: vec!["fabric".into()],
            minecraft_versions: vec!["1.21.4".into()],
            ..Default::default()
        })?.into_iter().find(|version| version.id == "GiRmW4rE")
            .context("Missing Simply Optimized & Up to Date 1.21.4-1.0.0 fixture")?;
        let archive = modrinth::download_pack_archive(&update.archive, &cancel, |_, _| {})?;
        let prepared = Store::prepare_mrpack_file(archive)?;
        assert!(prepared.untrusted_files().is_empty());
        assert!(prepared.optional_files().is_empty());
        let updated_files: BTreeMap<_, _> = prepared.downloads.iter()
            .map(|file| (file.path.clone(), file.sha512.clone())).collect();
        let saves = game.join("saves/parity-fixture");
        fs::create_dir_all(&saves)?;
        fs::write(saves.join("level.dat"), b"preserved test world")?;
        let extra = game.join("config/parity-user-extra.txt");
        fs::write(&extra, b"preserved user configuration")?;

        let updated = store.update_mrpack(&installed, prepared, MrpackUpdateOptions {
            name: None,
            managed: Some(MrpackOrigin { project_id: &project.id, version_id: &update.id, version_name: &update.name }),
            enabled_optional: &[],
            allow_untrusted: false,
            keep_saves: true,
            allow_missing_index: false,
            cancelled: Some(&cancel),
            on_progress: None,
        })?;
        assert_eq!(updated.id, installed.id);
        assert_eq!(updated.version, "1.21.4");
        let managed = updated.managed_pack()?.context("Missing updated pack origin")?;
        assert_eq!((managed.project_id, managed.version_id), (project.id, update.id));
        assert_eq!(fs::read(saves.join("level.dat"))?, b"preserved test world");
        assert_eq!(fs::read(extra)?, b"preserved user configuration");
        for (path, sha512) in &updated_files {
            assert_eq!(super::super::resources::hash_file_sha512(&game.join(path))?, sha512.as_str(), "{path}");
        }
        for (old_path, _) in files {
            if !updated_files.contains_key(&old_path) {
                assert!(!game.join(&old_path).exists(), "Obsolete file {old_path} survived the update");
            }
        }
        println!("Verified the live 1.21.4 update and {} published SHA-512 hashes", updated_files.len());
        Ok(())
    }

    #[test]
    fn export_looks_up_unindexed_hashes_preserving_local_sides_and_unknown_files() -> Result<()> {
        use std::io::{BufRead, Write};
        use std::net::TcpListener;

        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("launcher"))?;
        let instance = store.create("Lookup pack", "", "1.5.2", "default")?;
        let game = instance.game_dir();
        fs::create_dir_all(game.join("mods"))?;
        let resources = [
            ("mods/resolved.jar.disabled", b"available".as_slice()),
            ("mods/local.jar", b"local".as_slice()),
            ("mods/unknown.litemod", b"unknown".as_slice()),
        ];
        for (path, content) in resources {
            fs::write(game.join(path), content)?;
        }
        let resolved = format!("{:x}", Sha512::digest(resources[0].1));
        let local = format!("{:x}", Sha512::digest(resources[1].1));
        let unknown = format!("{:x}", Sha512::digest(resources[2].1));
        super::super::resources::write_pw_toml(&game.join("mods"), &super::super::resources::PwTomlMetadata {
            slug: "local".into(), filename: "local.jar".into(), side: "client".into(),
            hash_format: "sha512".into(), hash: local.clone(),
            download_url: "https://cdn.modrinth.com/data/local/local.jar".into(),
            ..Default::default()
        })?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        let _api = crate::build_config::EnvVarGuard::set("PRISM_MODRINTH_API_URL", &endpoint);
        let response = json!({
            (&resolved): {"files": [
                {"url": "https://cdn.modrinth.com/data/other.jar", "hashes": {"sha512": "different"}},
                {"url": "https://cdn.modrinth.com/data/resolved.jar", "hashes": {"sha512": &resolved}}
            ]},
            (&unknown): {"files": [
                {"url": "https://example.test/not-approved.jar", "hashes": {"sha512": &unknown}}
            ]}
        }).to_string();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /version_files "));
            let mut body_len = 0;
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() { break; }
                if let Some(length) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    body_len = length.trim().parse().unwrap();
                }
            }
            let mut request = vec![0; body_len];
            reader.read_exact(&mut request).unwrap();
            let request: Value = serde_json::from_slice(&request).unwrap();
            let keys = request["hashes"].as_array().unwrap();
            assert!(keys.contains(&json!(resolved)) && keys.contains(&json!(unknown)));
            assert!(!keys.contains(&json!(local)));
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        });
        let selected = resources.map(|(path, _)| PathBuf::from(path));
        let exported = temp.path().join("lookup.mrpack");
        store.export_mrpack(&instance, &exported, MrpackExportOptions {
            name: "", version: "1", summary: "", optional_files: true, included_files: &selected,
            lookup_unindexed: true, cancelled: None, on_progress: None,
        })?;
        server.join().unwrap();
        let mut archive = ZipArchive::new(File::open(exported)?)?;
        let index: Value = serde_json::from_reader(archive.by_name(INDEX_NAME)?)?;
        assert_eq!(index["dependencies"]["minecraft"], "1.5.2");
        assert_eq!(index["files"][0]["env"]["server"], "unsupported");
        assert_eq!(index["files"][1]["path"], "mods/resolved.jar");
        assert_eq!(index["files"][1]["env"]["client"], "optional");
        assert_eq!(index["files"][1]["downloads"], json!(["https://cdn.modrinth.com/data/resolved.jar"]));
        assert!(archive.by_name("overrides/mods/unknown.litemod").is_ok());
        Ok(())
    }

    #[test]
    fn export_mrpack_with_progress_reports_phases_and_aborts_without_publishing() -> Result<()> {
        use crate::system::progress::TaskProgress;
        use std::sync::{Arc, Mutex};

        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("launcher"))?;
        let instance = store.create("Mrpack Progress", "", "1.21.1", "default")?;
        let game = instance.game_dir();
        let tracked = b"tracked-mod-bytes";
        let tracked_hash = format!("{:x}", Sha512::digest(tracked));
        fs::create_dir_all(game.join("mods"))?;
        fs::create_dir_all(game.join("config"))?;
        fs::write(game.join("mods/tracked.jar"), tracked)?;
        fs::write(game.join("mods/override.jar"), vec![b'm'; 72 * 1024])?;
        fs::write(game.join("config/settings.cfg"), b"cfg=1")?;

        let prior = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": "Mrpack Progress",
            "dependencies": {"minecraft": "1.21.1"},
            "files": [{
                "path": "mods/tracked.jar",
                "hashes": {"sha512": tracked_hash},
                "downloads": ["https://cdn.modrinth.com/data/proj/versions/v1/tracked.jar"]
            }]
        });
        fs::create_dir_all(instance.path.join("mrpack"))?;
        fs::write(
            instance.path.join("mrpack").join(INDEX_NAME),
            serde_json::to_vec(&prior)?,
        )?;

        let selected = [
            "mods/tracked.jar",
            "mods/override.jar",
            "config/settings.cfg",
        ]
        .map(PathBuf::from);

        let seen = Arc::new(Mutex::new(Vec::<(String, String, u64, Option<u64>)>::new()));
        let seen_wake = Arc::clone(&seen);
        let prog_cell = Arc::new(Mutex::new(None::<Arc<TaskProgress>>));
        let prog_wake = Arc::clone(&prog_cell);
        let progress = TaskProgress::with_wake(Arc::new(move || {
            let p = prog_wake.lock().unwrap().clone();
            if let Some(p) = p {
                let s = p.snapshot();
                seen_wake
                    .lock()
                    .unwrap()
                    .push((s.status, s.details, s.current, s.total));
            }
        }));
        *prog_cell.lock().unwrap() = Some(Arc::clone(&progress));

        let dest = temp.path().join("exported.mrpack");
        let cancel = progress.cancelled_arc();
        store.export_mrpack_with_progress(
            &instance,
            &dest,
            MrpackExportOptions {
                name: "Mrpack Progress",
                version: "1.0.0",
                summary: "",
                optional_files: true,
                included_files: &selected,
                lookup_unindexed: false,
                cancelled: Some(&cancel),
                on_progress: None,
            },
            Some(&progress),
        )?;
        assert!(dest.is_file());

        let events = seen.lock().unwrap().clone();
        assert!(events.iter().any(|(s, _, _, _)| s == "Searching for files..."));
        assert!(events.iter().any(|(s, _, _, _)| s == "Finding file hashes..."));
        assert!(events.iter().any(|(_, d, _, t)| d == "3 out of 3 complete" && *t == Some(3)));
        assert!(events.iter().any(|(s, _, _, _)| s == "Adding files..."));
        assert!(events.iter().any(|(s, _, _, _)| s == "Compressing: config/settings.cfg"));
        assert!(events.iter().any(|(s, _, _, _)| s == "Compressing: mods/override.jar"));
        let snap = progress.snapshot();
        assert_eq!(snap.current, 2);
        assert_eq!(snap.total, Some(2));
        assert_eq!(snap.details, "2 out of 2 complete");

        // Aborting on Compressing drops NamedTempFile cleanly without publishing .mrpack.
        let abort_dir = temp.path().join("abort-mrpack");
        fs::create_dir_all(&abort_dir)?;
        let abort_dest = abort_dir.join("aborted.mrpack");
        let abort_cell = Arc::new(Mutex::new(None::<Arc<TaskProgress>>));
        let abort_wake = Arc::clone(&abort_cell);
        let abort_progress = TaskProgress::with_wake(Arc::new(move || {
            let p = abort_wake.lock().unwrap().clone();
            if let Some(p) = p
                && !p.is_cancelled()
                && p.snapshot().status.starts_with("Compressing: ")
            {
                p.abort();
            }
        }));
        *abort_cell.lock().unwrap() = Some(Arc::clone(&abort_progress));
        let abort_cancel = abort_progress.cancelled_arc();
        let err = store
            .export_mrpack_with_progress(
                &instance,
                &abort_dest,
                MrpackExportOptions {
                    name: "Mrpack Progress",
                    version: "1.0.0",
                    summary: "",
                    optional_files: true,
                    included_files: &selected,
                    lookup_unindexed: false,
                    cancelled: Some(&abort_cancel),
                    on_progress: None,
                },
                Some(&abort_progress),
            )
            .unwrap_err();
        assert!(err.to_string().to_lowercase().contains("cancel"));
        assert!(!abort_dest.exists());
        assert_eq!(fs::read_dir(&abort_dir)?.count(), 0);
        Ok(())
    }

    #[test]
    fn export_mrpack_with_progress_throttles_intermediate_wakes_on_many_files() -> Result<()> {
        use crate::system::progress::TaskProgress;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("launcher"))?;
        let instance = store.create("Mrpack Many", "", "1.21.1", "default")?;
        let game = instance.game_dir();
        fs::create_dir_all(game.join("config"))?;

        const FILE_COUNT: usize = 30;
        let mut selected = Vec::with_capacity(FILE_COUNT);
        for i in 0..FILE_COUNT {
            let rel = format!("config/entry-{i:02}.cfg");
            fs::write(game.join(&rel), b"k=v")?;
            selected.push(PathBuf::from(rel));
        }

        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let progress = TaskProgress::with_wake(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        }));
        let dest = temp.path().join("many.mrpack");
        let cancel = progress.cancelled_arc();
        store.export_mrpack_with_progress(
            &instance,
            &dest,
            MrpackExportOptions {
                name: "Mrpack Many",
                version: "1.0.0",
                summary: "",
                optional_files: true,
                included_files: &selected,
                lookup_unindexed: false,
                cancelled: Some(&cancel),
                on_progress: None,
            },
            Some(&progress),
        )?;
        assert!(dest.is_file());

        let snap = progress.snapshot();
        assert_eq!(snap.current, FILE_COUNT as u64);
        assert_eq!(snap.total, Some(FILE_COUNT as u64));
        assert_eq!(
            snap.details,
            format!("{FILE_COUNT} out of {FILE_COUNT} complete")
        );
        let observed_wakes = wakes.load(Ordering::Relaxed);
        assert!(
            observed_wakes < (2 * FILE_COUNT),
            "expected throttled mrpack export wakes < {}, got {observed_wakes}",
            2 * FILE_COUNT
        );
        Ok(())
    }
}
