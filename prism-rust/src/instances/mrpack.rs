use anyhow::{Context, Result, bail, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use serde::Deserialize;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha512};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tempfile::NamedTempFile;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

mod update;
pub use update::MrpackUpdateOptions;

use super::{
    CONFIG, Instance, PACK, Store, initialize_instance, is_loader_version, read_config,
    safe_zip_path, sorted_entries, validate_label,
};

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
    archive: ZipArchive<File>,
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
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

struct ExportReference {
    urls: Vec<String>,
    client_only: bool,
}

impl Store {
    pub fn mrpack_export_files(&self, instance: &Instance) -> Result<Vec<PathBuf>> {
        self.checked_instance(instance)?;
        let game = instance.checked_game_dir()?;
        let mut files = Vec::new();
        collect_export_files(&game, Path::new(""), &mut files)?;
        Ok(files)
    }

    pub fn export_mrpack(
        &self,
        instance: &Instance,
        destination: &Path,
        options: MrpackExportOptions<'_>,
    ) -> Result<()> {
        check_cancelled(options.cancelled)?;
        let name = if options.name.is_empty() {
            &instance.name
        } else {
            options.name
        };
        validate_label("Modrinth pack name", name)?;
        validate_label("Modrinth pack version", options.version)?;
        let _lock = self.lock()?;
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

        let dependencies = export_dependencies(&source)?;
        let references = export_references(&source)?;
        let mut files = BTreeMap::new();
        let mut unique = BTreeSet::new();
        for relative in options.included_files {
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

        let mut manifest_files = Vec::new();
        let mut overrides = Vec::new();
        let mut referenced_paths = BTreeSet::new();
        let total = files.len();
        if let Some(progress) = options.on_progress {
            progress(0, total);
        }
        for (name, relative) in files {
            check_cancelled(options.cancelled)?;
            let mut file = open_export_file(&game, &relative)?;
            let candidate = if !references.is_empty() && is_export_resource(&name) {
                export_reference(
                    &mut file,
                    &references,
                    &name,
                    options.optional_files,
                    options.cancelled,
                )?
            } else {
                None
            };
            if let Some((path, entry)) = candidate {
                ensure!(
                    referenced_paths.insert(path_key(Path::new(&path))),
                    "Modrinth export would give two downloads the path {path}"
                );
                manifest_files.push(entry);
                if let Some(progress) = options.on_progress {
                    progress(manifest_files.len(), total);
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
            for (count, (name, relative)) in overrides.into_iter().enumerate() {
                check_cancelled(options.cancelled)?;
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
                    },
                    &mut archive,
                )?;
                verify_export_snapshot(&file, &snapshot, copied, &name)?;
                if let Some(progress) = options.on_progress {
                    progress(packaged + count + 1, total);
                }
            }
            archive.finish()?.flush()?;
        }
        output.as_file().sync_all()?;
        check_cancelled(options.cancelled)?;
        output.persist_noclobber(destination)?;
        Ok(())
    }

    pub fn prepare_mrpack(source: &Path) -> Result<PreparedMrpack> {
        Self::prepare_mrpack_file(File::open(source)?)
    }

    pub fn prepare_mrpack_file(source: File) -> Result<PreparedMrpack> {
        let archive = ZipArchive::new(source).context("Open Modrinth pack archive")?;
        Self::prepare_mrpack_archive(archive)
    }

    #[cfg(test)]
    pub fn prepare_mrpack_if_present(source: &Path) -> Result<Option<PreparedMrpack>> {
        let archive = ZipArchive::new(File::open(source)?).context("Open instance archive")?;
        if archive.index_for_name(INDEX_NAME).is_none() {
            return Ok(None);
        }
        Self::prepare_mrpack_archive(archive).map(Some)
    }

    fn prepare_mrpack_archive(mut archive: ZipArchive<File>) -> Result<PreparedMrpack> {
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
        mut pack: PreparedMrpack,
        options: MrpackInstallOptions<'_>,
    ) -> Result<Instance> {
        check_cancelled(options.cancelled)?;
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
            if let Some(paths) =
                apply_overrides(&mut pack.archive, &minecraft, layer, options.cancelled)?
            {
                fs::write(provenance.join(format!("{layer}.txt")), paths)?;
            }
        }

        let count = pack.downloads.len();
        if let Some(progress) = options.on_progress {
            progress(0, count);
        }
        if count > 0 {
            let client = download_client(options.allow_untrusted)?;
            for (index, (item, path)) in pack.downloads.iter().zip(paths).enumerate() {
                let target = minecraft.join(&path);
                download(&client, &target, item, options.cancelled)?;
                let _ = write_downloaded_pw_toml(&target, item);
                if let Some(progress) = options.on_progress {
                    progress(index + 1, count);
                }
            }
        }

        check_cancelled(options.cancelled)?;
        let _lock = self.lock()?;
        check_cancelled(options.cancelled)?;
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
            .filter_map(|url| Url::parse(&url).ok())
            .filter(|url| {
                url.scheme() == "https"
                    && is_download_url(url)
                    && matches!(
                        url.host_str(),
                        Some(
                            "cdn.modrinth.com"
                                | "github.com"
                                | "raw.githubusercontent.com"
                                | "gitlab.com"
                        )
                    )
            })
            .map(|url| url.to_string())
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

fn export_reference(
    file: &mut File,
    references: &BTreeMap<String, ExportReference>,
    name: &str,
    optional_files: bool,
    cancelled: Option<&AtomicBool>,
) -> Result<Option<(String, Value)>> {
    let snapshot = file.metadata()?;
    let mut sha1 = Sha1::new();
    let mut sha512 = Sha512::new();
    let mut size = 0;
    let mut buffer = [0; 32 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        sha1.update(&buffer[..count]);
        sha512.update(&buffer[..count]);
        size += count as u64;
    }
    verify_export_snapshot(file, &snapshot, size, name)?;
    let sha512 = format!("{:x}", sha512.finalize());
    let Some(reference) = references.get(&sha512) else {
        return Ok(None);
    };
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
        "hashes": {"sha1": format!("{:x}", sha1.finalize()), "sha512": sha512},
        "downloads": reference.urls,
        "fileSize": size,
    });
    Ok(Some((path.to_owned(), entry)))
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

fn export_path_name(relative: &Path) -> Result<String> {
    let relative = relative
        .to_str()
        .context("Modrinth export filename is not UTF-8")?
        .replace(std::path::MAIN_SEPARATOR, "/");
    validate_index_path(&relative)?;
    Ok(relative)
}

fn open_export_file(game: &Path, relative: &Path) -> Result<File> {
    let path = game.join(relative);
    ensure!(
        fs::symlink_metadata(&path)?.is_file() && path.canonicalize()? == path,
        "Cannot export a non-regular or linked file at {}",
        relative.display()
    );
    File::open(path)
        .with_context(|| format!("Open selected Modrinth export file {}", relative.display()))
}

fn verify_export_snapshot(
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

fn read_index(archive: &mut ZipArchive<File>) -> Result<Vec<u8>> {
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
    archive: &mut ZipArchive<File>,
    game_dir: &Path,
    layer: &str,
    cancelled: Option<&AtomicBool>,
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
        check_cancelled(cancelled)?;
        let raw_entry = archive.by_index_raw(index)?;
        let raw_name = raw_entry.name().replace('\\', "/");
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
    Ok(crate::system::http::client_builder(
        crate::system::http::configured_timeout().max(Duration::from_secs(300)),
    )?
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
}

impl<R: Read> Read for CancellableRead<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self
            .cancelled
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{
        cell::RefCell,
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
        time::Instant,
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
        assert_eq!(archive.name_for_index(0), Some(INDEX_NAME));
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
}
