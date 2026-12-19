use anyhow::{Context, Result, bail, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use super::{
    CONFIG, Instance, Store, add_jar_mod, initialize_instance, is_directory, is_loader_version,
    read_config, validate_flame_file, validate_label,
};
use crate::{
    curseforge::{self, FlameFileRef, FlameResolvedFile},
    ftb::{FtbFile, FtbManifest, FtbPack, FtbRelease},
    system::http::{self, DigestKind, DownloadJobOptions, ExpectedHash, TransferError},
    system::progress::{TaskProgress, TaskStepHandle},
};

#[derive(Clone, Copy)]
pub(crate) enum FtbAsset<'a> {
    Direct(&'a str),
    CurseForge(&'a FlameResolvedFile),
}

pub(crate) struct FtbInstallOptions<'a> {
    pub name: Option<&'a str>,
    pub group: &'a str,
    pub icon: &'a str,
    pub manual_files: &'a BTreeMap<u32, PathBuf>,
    pub skipped_blocked: &'a [u32],
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

pub(crate) struct FtbDownloads {
    client: Client,
}

impl FtbDownloads {
    pub(crate) fn new() -> Result<Self> {
        let client = crate::system::http::client_builder(
            crate::system::http::configured_timeout().max(Duration::from_secs(300)),
        )?
        .redirect(Policy::custom(|attempt| {
            let downgrade = attempt
                .previous()
                .last()
                .is_some_and(|prior| prior.scheme() == "https" && attempt.url().scheme() != "https");
            if attempt.previous().len() >= 5 || downgrade || !valid_download_url(attempt.url()) {
                attempt.error("FTB download redirected outside HTTPS")
            } else {
                attempt.follow()
            }
        }))
        .build()?;
        Ok(Self { client })
    }

    pub(crate) fn download_for_job(
        &self,
        asset: FtbAsset<'_>,
        stage_dir: &Path,
        expected_size: Option<u64>,
        expected_sha1: Option<&str>,
        cancelled: &AtomicBool,
        step: Option<&TaskStepHandle>,
    ) -> std::result::Result<tempfile::TempPath, TransferError> {
        if cancelled.load(Ordering::Relaxed) || step.is_some_and(|s| s.is_cancelled()) {
            return Err(TransferError::cancelled(None));
        }
        let expected_sha1 = expected_sha1.filter(|hash| !hash.is_empty());
        match asset {
            FtbAsset::Direct(raw_url) => {
                let url = Url::parse(raw_url)
                    .map_err(|_| TransferError::new(None, "Invalid FTB download URL"))?;
                if !valid_download_url(&url) {
                    return Err(TransferError::new(
                        Some(&url),
                        "FTB download URL must use HTTPS without credentials",
                    ));
                }
                let response = self
                    .client
                    .get(url.clone())
                    .send()
                    .map_err(|err| TransferError::from_reqwest(Some(&url), err))?;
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
                    return Err(TransferError::from_http_status(Some(&url), status, retry_after));
                }
                if let (Some(expected), Some(actual)) = (expected_size, response.content_length())
                    && actual != expected
                {
                    return Err(TransferError::new(
                        Some(&url),
                        "FTB file size does not match provider metadata",
                    ));
                }
                let mut file = tempfile::NamedTempFile::new_in(stage_dir)
                    .map_err(|err| TransferError::from_anyhow(Some(&url), err.into()))?;
                let expected_hash = expected_sha1.map(|hex| ExpectedHash {
                    kind: DigestKind::Sha1,
                    hex,
                });
                http::stream_to_file(
                    response,
                    &mut file,
                    1024 * 1024 * 1024,
                    expected_size,
                    expected_hash,
                    Some(cancelled),
                    step,
                )
                .map_err(|err| TransferError::from_anyhow(Some(&url), err))?;
                if cancelled.load(Ordering::Relaxed) || step.is_some_and(|s| s.is_cancelled()) {
                    return Err(TransferError::cancelled(Some(&url)));
                }
                file.flush()
                    .map_err(|err| TransferError::from_anyhow(Some(&url), err.into()))?;
                Ok(file.into_temp_path())
            }
            FtbAsset::CurseForge(resolved) => {
                let temp_path =
                    curseforge::download_file_for_job(resolved, stage_dir, cancelled, step)?;
                if let Some(expected) = expected_size {
                    let actual = fs::metadata(&temp_path)
                        .map_err(|err| TransferError::from_anyhow(None, err.into()))?
                        .len();
                    if actual != expected {
                        return Err(TransferError::new(
                            None,
                            "FTB file size does not match provider metadata",
                        ));
                    }
                }
                if let Some(expected) = expected_sha1
                    && !resolved
                        .sha1
                        .as_deref()
                        .is_some_and(|cf_sha1| cf_sha1.eq_ignore_ascii_case(expected))
                {
                    let mut file = File::open(&temp_path)
                        .map_err(|err| TransferError::from_anyhow(None, err.into()))?;
                    let mut hasher = Sha1::new();
                    let mut buf = [0_u8; 64 * 1024];
                    loop {
                        if cancelled.load(Ordering::Relaxed)
                            || step.is_some_and(|s| s.is_cancelled())
                        {
                            return Err(TransferError::cancelled(None));
                        }
                        let count = file
                            .read(&mut buf)
                            .map_err(|err| TransferError::from_anyhow(None, err.into()))?;
                        if count == 0 {
                            break;
                        }
                        hasher.update(&buf[..count]);
                    }
                    if !format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(expected) {
                        return Err(TransferError::new(
                            None,
                            "FTB file checksum does not match provider metadata",
                        ));
                    }
                }
                Ok(temp_path)
            }
        }
    }
}

#[cfg(test)]
fn is_test_loopback(url: &Url) -> bool {
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

fn valid_download_url(url: &Url) -> bool {
    let scheme_ok = {
        #[cfg(test)]
        {
            url.scheme() == "https" || is_test_loopback(url)
        }
        #[cfg(not(test))]
        {
            url.scheme() == "https"
        }
    };
    scheme_ok && url.has_host() && url.username().is_empty() && url.password().is_none()
}

pub(crate) fn ftb_curseforge_references(manifest: &FtbManifest) -> Result<Vec<FlameFileRef>> {
    let mut ids: BTreeMap<u32, FlameFileRef> = BTreeMap::new();
    for file in manifest
        .files
        .iter()
        .filter(|file| !file.server_only && direct_url(file).is_none())
    {
        let curse = file
            .curseforge
            .as_ref()
            .filter(|curse| curse.file_id > 0 && curse.project_id > 0)
            .with_context(|| format!("No FTB download information for {}", file.name))?;
        if let Some(previous) = ids.get(&curse.file_id) {
            ensure!(
                previous.project_id == curse.project_id,
                "Conflicting CurseForge projects for FTB file {}",
                curse.file_id
            );
        } else {
            ids.insert(
                curse.file_id,
                FlameFileRef {
                    project_id: curse.project_id,
                    file_id: curse.file_id,
                    required: true,
                },
            );
        }
    }
    Ok(ids.into_values().collect())
}

fn direct_url(file: &FtbFile) -> Option<&str> {
    file.url.as_deref().filter(|url| !url.trim().is_empty())
}

enum FileSource<'a> {
    Download(FtbAsset<'a>),
    Manual {
        file: &'a FlameResolvedFile,
        path: &'a Path,
    },
}

struct PlannedFile<'a> {
    path: PathBuf,
    manifest: &'a FtbFile,
    source: FileSource<'a>,
}

impl Store {
    #[cfg(test)]
    pub(crate) fn install_ftb_pack<R: Read>(
        &self,
        pack: &FtbPack,
        release: &FtbRelease,
        manifest: &FtbManifest,
        resolved: &[FlameResolvedFile],
        options: FtbInstallOptions<'_>,
        mut fetch: impl FnMut(FtbAsset<'_>) -> Result<R>,
    ) -> Result<Instance> {
        self.install_ftb_pack_inner(
            pack,
            release,
            manifest,
            resolved,
            &options,
            None,
            &mut |files, game| {
                let total = files.len();
                if let Some(progress) = options.on_progress {
                    progress(0, total);
                }
                for (idx, file) in files.into_iter().enumerate() {
                    check_cancelled(options.cancelled)?;
                    let destination = game.join(&file.path);
                    fs::create_dir_all(destination.parent().context("FTB file has no parent")?)?;
                    let mut output = File::options()
                        .read(true)
                        .write(true)
                        .create_new(true)
                        .open(&destination)?;
                    let mut install = || -> Result<()> {
                        match file.source {
                            FileSource::Download(asset) => {
                                let curse = match &asset {
                                    FtbAsset::CurseForge(file) => Some(*file),
                                    _ => None,
                                };
                                copy_file(
                                    fetch(asset)?,
                                    &mut output,
                                    file.manifest,
                                    options.cancelled,
                                )?;
                                if let Some(curse) = curse {
                                    curseforge::verify_file(curse, &mut output, options.cancelled)?;
                                }
                            }
                            FileSource::Manual {
                                file: metadata,
                                path,
                            } => {
                                validate_flame_file(metadata, path, options.cancelled)?;
                                copy_file(
                                    File::open(path)?,
                                    &mut output,
                                    file.manifest,
                                    options.cancelled,
                                )?;
                                curseforge::verify_file(metadata, &mut output, options.cancelled)?;
                            }
                        }
                        Ok(())
                    };
                    install()
                        .with_context(|| format!("Install FTB file {}", file.path.display()))?;
                    if let Some(progress) = options.on_progress {
                        progress(idx + 1, total);
                    }
                }
                Ok(())
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn install_ftb_pack_with_progress(
        &self,
        pack: &FtbPack,
        release: &FtbRelease,
        manifest: &FtbManifest,
        resolved: &[FlameResolvedFile],
        options: FtbInstallOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
        fetch: impl Fn(
                FtbAsset<'_>,
                &Path,
                Option<u64>,
                Option<&str>,
                &TaskStepHandle,
                &AtomicBool,
            ) -> std::result::Result<tempfile::TempPath, TransferError>
            + Sync,
    ) -> Result<Instance> {
        self.install_ftb_pack_inner(
            pack,
            release,
            manifest,
            resolved,
            &options,
            progress,
            &mut |files, game| {
                enum StagedFtbSource {
                    Downloaded(tempfile::TempPath),
                    Manual(PathBuf),
                }

                let total = files.len();
                if let Some(cb) = options.on_progress {
                    cb(0, total);
                }
                let download_stage = tempfile::tempdir_in(game.parent().unwrap_or(game))?;
                let slots: Vec<Mutex<Option<StagedFtbSource>>> =
                    (0..total).map(|_| Mutex::new(None)).collect();
                let mut remote_indices = Vec::new();
                let mut manual_indices = Vec::new();
                for (idx, file) in files.iter().enumerate() {
                    match file.source {
                        FileSource::Download(_) => remote_indices.push(idx),
                        FileSource::Manual { .. } => manual_indices.push(idx),
                    }
                }
                let dummy_cancel = AtomicBool::new(false);
                let cancel_flag = options
                    .cancelled
                    .or_else(|| progress.map(|p| p.cancelled_flag()))
                    .unwrap_or(&dummy_cancel);
                let mut done_so_far = if !remote_indices.is_empty() {
                    if let Some(prog) = progress {
                        prog.set_status("Downloading mods...");
                    }

                    let run_job = |tx: Option<std::sync::mpsc::Sender<()>>| -> Result<()> {
                        let _tx_guard = tx;
                        http::run_download_job(
                            &remote_indices,
                            DownloadJobOptions::new("Download FTB mods", progress.is_some()),
                            progress,
                            cancel_flag,
                            |&idx| match files[idx].source {
                                FileSource::Download(FtbAsset::Direct(raw)) => Url::parse(raw).ok(),
                                FileSource::Download(FtbAsset::CurseForge(cf)) => cf
                                    .download_url
                                    .as_deref()
                                    .and_then(|raw| Url::parse(raw).ok()),
                                FileSource::Manual { .. } => None,
                            },
                            |&idx, step, worker_cancel| {
                                if worker_cancel.load(Ordering::Relaxed)
                                    || progress.is_some_and(|p| p.is_cancelled())
                                {
                                    return Err(TransferError::cancelled(None));
                                }
                                let planned = &files[idx];
                                let asset = match planned.source {
                                    FileSource::Download(a) => a,
                                    FileSource::Manual { .. } => unreachable!(),
                                };
                                let expected_sha1 = (!planned.manifest.sha1.is_empty())
                                    .then_some(planned.manifest.sha1.as_str());
                                let temp_path = fetch(
                                    asset,
                                    download_stage.path(),
                                    planned.manifest.size,
                                    expected_sha1,
                                    step,
                                    worker_cancel,
                                )?;
                                *slots[idx].lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(StagedFtbSource::Downloaded(temp_path));

                                if let Some(sender) = _tx_guard.as_ref() {
                                    let _ = sender.send(());
                                }
                                Ok(())
                            },
                        )
                    };
                    if let Some(cb) = options.on_progress {
                        let (tx, rx) = std::sync::mpsc::channel::<()>();
                        std::thread::scope(|scope| {
                            let worker = scope.spawn(move || run_job(Some(tx)));
                            for (index, ()) in rx.into_iter().enumerate() {
                                cb(index + 1, total);
                            }
                            worker
                                .join()
                                .map_err(|_| anyhow::anyhow!("FTB download worker panicked"))?
                        })?;
                    } else {
                        run_job(None)?;
                    }
                    remote_indices.len()
                } else {
                    0usize
                };

                if !manual_indices.is_empty() {
                    if let Some(prog) = progress {
                        prog.set_status("Copying Blocked Mods...");
                    }
                    for idx in manual_indices {
                        check_cancelled_with_progress(options.cancelled, progress)?;
                        let planned = &files[idx];
                        let (metadata, path) = match planned.source {
                            FileSource::Manual { file, path } => (file, path),
                            FileSource::Download(_) => unreachable!(),
                        };
                        let eff_cancel = options
                            .cancelled
                            .or_else(|| progress.map(|p| p.cancelled_flag()));
                        validate_flame_file(metadata, path, eff_cancel)?;
                        *slots[idx].lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(StagedFtbSource::Manual(path.to_path_buf()));
                        done_so_far += 1;
                        if let Some(cb) = options.on_progress {
                            cb(done_so_far, total);
                        }
                    }
                }

                let eff_cancel = options
                    .cancelled
                    .or_else(|| progress.map(|p| p.cancelled_flag()));
                for (planned, slot) in files.into_iter().zip(slots) {
                    check_cancelled_with_progress(options.cancelled, progress)?;
                    let staged = slot
                        .into_inner()
                        .unwrap_or_else(|e| e.into_inner())
                        .with_context(|| {
                            format!("Missing staged FTB file {}", planned.path.display())
                        })?;
                    let source_file = match &staged {
                        StagedFtbSource::Downloaded(path) => File::open(path)?,
                        StagedFtbSource::Manual(path) => File::open(path)?,
                    };
                    let destination = game.join(&planned.path);
                    fs::create_dir_all(
                        destination
                            .parent()
                            .context("FTB file has no parent")?,
                    )?;
                    let mut output = File::options()
                        .read(true)
                        .write(true)
                        .create_new(true)
                        .open(&destination)?;
                    let install = || -> Result<()> {
                        match (&staged, planned.source) {
                            (StagedFtbSource::Downloaded(_), FileSource::Download(_)) => {
                                // Staged downloads were already size- and hash-verified during fetch.
                                copy_file_with_options(
                                    source_file,
                                    &mut output,
                                    planned.manifest,
                                    false,
                                    eff_cancel,
                                )?;
                            }
                            (
                                StagedFtbSource::Manual(_),
                                FileSource::Manual { file: metadata, .. },
                            ) => {
                                copy_file_with_options(
                                    source_file,
                                    &mut output,
                                    planned.manifest,
                                    true,
                                    eff_cancel,
                                )?;
                                curseforge::verify_file(metadata, &mut output, eff_cancel)?;
                            }
                            _ => unreachable!(),
                        }
                        Ok(())
                    };
                    install().with_context(|| {
                        format!("Install FTB file {}", planned.path.display())
                    })?;
                }
                Ok(())
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn install_ftb_pack_inner(
        &self,
        pack: &FtbPack,
        release: &FtbRelease,
        manifest: &FtbManifest,
        resolved: &[FlameResolvedFile],
        options: &FtbInstallOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
        acquire: &mut dyn FnMut(Vec<PlannedFile<'_>>, &Path) -> Result<()>,
    ) -> Result<Instance> {
        check_cancelled_with_progress(options.cancelled, progress)?;
        ensure!(
            pack.id > 0
                && release.id > 0
                && manifest.parent == pack.id
                && manifest.id == release.id,
            "The FTB manifest belongs to a different pack release"
        );
        let name = options.name.unwrap_or(&pack.name);
        validate_label("FTB pack name", name)?;
        validate_label("FTB pack version", &manifest.name)?;
        let (minecraft, loader) = components(manifest)?;
        let files = plan_files(manifest, resolved, options)?;
        let stage = self.stage()?;
        let icon = if matches!(options.icon, "" | "default") {
            "ftb_logo"
        } else {
            options.icon
        };
        initialize_instance(stage.path(), name, minecraft, icon, loader)?;
        let game = stage.path().join(".minecraft");
        fs::rename(stage.path().join("minecraft"), &game)?;
        record_pack_settings(stage.path(), pack, manifest)?;

        acquire(files, &game)?;
        let jar_mods = game.join("jarmods");
        if is_directory(&jar_mods) {
            let mut entries = fs::read_dir(&jar_mods)?.collect::<io::Result<Vec<_>>>()?;
            entries.sort_by_cached_key(|entry| {
                let name = entry.file_name();
                (name.to_string_lossy().to_lowercase(), name)
            });
            for entry in entries {
                check_cancelled_with_progress(options.cancelled, progress)?;
                if entry.file_type()?.is_file() {
                    add_jar_mod(stage.path(), &entry.path())
                        .context("Register FTB legacy JAR mod")?;
                }
            }
        }
        check_cancelled_with_progress(options.cancelled, progress)?;
        let _lock = self.lock()?;
        check_cancelled_with_progress(options.cancelled, progress)?;
        self.commit(stage.path(), name, options.group)
    }
}

fn check_cancelled_with_progress(
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
            && !progress.is_some_and(|p| p.is_cancelled()),
        "FTB installation cancelled"
    );
    Ok(())
}

type Loader<'a> = (&'static str, &'a str);

fn components(manifest: &FtbManifest) -> Result<(&str, Option<Loader<'_>>)> {
    let minecraft = manifest
        .targets
        .iter()
        .find(|target| target.kind == "game" && target.name == "minecraft")
        .context("The FTB manifest has no Minecraft version")?
        .version
        .as_str();
    validate_label("Minecraft version", minecraft)?;
    let mut loader = None;
    for target in manifest
        .targets
        .iter()
        .filter(|target| target.kind == "modloader")
    {
        let uid = match target.name.as_str() {
            "forge" => "net.minecraftforge",
            "fabric" => "net.fabricmc.fabric-loader",
            "neoforge" => "net.neoforged",
            "quilt" => "org.quiltmc.quilt-loader",
            _ => bail!("Unknown FTB mod loader {}", target.name),
        };
        ensure!(
            is_loader_version(&target.version),
            "Invalid FTB mod loader version"
        );
        let selected = (uid, target.version.as_str());
        ensure!(
            loader.is_none_or(|prior| prior == selected),
            "The FTB manifest requires multiple mod loaders"
        );
        loader = Some(selected);
    }
    Ok((minecraft, loader))
}

fn record_pack_settings(stage: &Path, pack: &FtbPack, manifest: &FtbManifest) -> Result<()> {
    let mut config = read_config(stage)?;
    for (key, value) in [
        ("ManagedPack", "true"),
        ("ManagedPackType", "ftb"),
        ("ManagedPackID", &pack.id.to_string()),
        ("ManagedPackName", &pack.name),
        ("ManagedPackVersionID", &manifest.id.to_string()),
        ("ManagedPackVersionName", &manifest.name),
    ] {
        config.set(key, value);
    }
    fs::write(stage.join(CONFIG), config.lines.join("\n") + "\n")?;
    Ok(())
}

fn plan_files<'a>(
    manifest: &'a FtbManifest,
    resolved: &'a [FlameResolvedFile],
    options: &FtbInstallOptions<'a>,
) -> Result<Vec<PlannedFile<'a>>> {
    let required = ftb_curseforge_references(manifest)?
        .into_iter()
        .map(|file| (file.file_id, file.project_id))
        .collect::<BTreeMap<_, _>>();
    let mut metadata = BTreeMap::new();
    for file in resolved {
        ensure!(
            required.get(&file.file_id) == Some(&file.project_id),
            "Unexpected CurseForge metadata for file {}",
            file.file_id
        );
        ensure!(
            metadata.insert(file.file_id, file).is_none(),
            "Duplicate CurseForge file {}",
            file.file_id
        );
    }
    let mut paths = BTreeSet::new();
    let mut plan = Vec::new();
    for file in manifest.files.iter().filter(|file| !file.server_only) {
        let path = relative_path(&file.path, true)?.join(relative_path(&file.name, false)?);
        ensure!(
            file.sha1.is_empty()
                || file.sha1.len() == 40 && file.sha1.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid FTB checksum for {}",
            file.name
        );
        let source = if let Some(url) = direct_url(file) {
            FileSource::Download(FtbAsset::Direct(url))
        } else {
            let id = file
                .curseforge
                .as_ref()
                .context("Missing CurseForge file ID")?
                .file_id;
            let resolved = *metadata
                .get(&id)
                .with_context(|| format!("Unresolved CurseForge file {id}"))?;
            if resolved.download_url.is_some() {
                FileSource::Download(FtbAsset::CurseForge(resolved))
            } else if let Some(path) = options.manual_files.get(&id) {
                FileSource::Manual {
                    file: resolved,
                    path,
                }
            } else if options.skipped_blocked.contains(&id) {
                continue;
            } else {
                bail!("FTB file {} requires a manually downloaded file", file.name);
            }
        };
        ensure!(
            paths.insert(path_key(&path)),
            "Duplicate FTB destination {}",
            path.display()
        );
        plan.push(PlannedFile {
            path,
            manifest: file,
            source,
        });
    }
    for path in &paths {
        ensure!(
            !path
                .ancestors()
                .skip(1)
                .any(|parent| paths.contains(parent)),
            "Conflicting FTB file paths around {}",
            path.display()
        );
    }
    Ok(plan)
}

fn path_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_owned()
    }
}

fn relative_path(input: &str, directory: bool) -> Result<PathBuf> {
    let path = input.replace('\\', "/");
    ensure!(
        !path.starts_with('/') && !path.contains(':') && !path.chars().any(char::is_control),
        "Invalid FTB file path {input}"
    );
    let mut output = PathBuf::new();
    for part in path.split('/').filter(|part| !matches!(*part, "" | ".")) {
        ensure!(part != "..", "Invalid FTB file path {input}");
        output.push(part);
    }
    ensure!(
        directory || !output.as_os_str().is_empty() && !path.ends_with('/'),
        "Invalid FTB file name {input}"
    );
    Ok(output)
}

#[cfg(test)]
fn copy_file(
    input: impl Read,
    output: impl Write,
    metadata: &FtbFile,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    copy_file_with_options(input, output, metadata, true, cancelled)
}

fn copy_file_with_options(
    mut input: impl Read,
    mut output: impl Write,
    metadata: &FtbFile,
    verify_sha1: bool,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    const MAX_FTB_FILE_BYTES: u64 = 1024 * 1024 * 1024;
    let mut checksum = (verify_sha1 && !metadata.sha1.is_empty()).then(Sha1::new);
    let mut size = 0_u64;
    let mut buffer = [0; 64 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let count = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => anyhow::bail!("Could not read FTB pack file ({:?})", error.kind()),
        };
        size = size
            .checked_add(count as u64)
            .context("FTB file size overflow")?;
        ensure!(
            size <= MAX_FTB_FILE_BYTES,
            "FTB file exceeds the maximum download size limit"
        );
        ensure!(
            metadata.size.is_none_or(|expected| size <= expected),
            "FTB file exceeds its declared size"
        );
        if let Some(checksum) = &mut checksum {
            checksum.update(&buffer[..count]);
        }
        output.write_all(&buffer[..count])?;
    }
    check_cancelled(cancelled)?;
    ensure!(
        metadata.size.is_none_or(|expected| size == expected),
        "FTB file size does not match provider metadata"
    );
    if let Some(checksum) = checksum {
        ensure!(
            format!("{:x}", checksum.finalize()).eq_ignore_ascii_case(&metadata.sha1),
            "FTB SHA-1 does not match provider metadata"
        );
    }
    Ok(())
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "FTB pack installation cancelled"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{cell::RefCell, io::Cursor};

    #[test]
    fn installs_ftb_direct_optional_and_verified_curseforge_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let (pack, mut manifest) = fixture()?;
        let direct = file(
            "./config",
            "empty.txt",
            Some("https://fixture.invalid/empty"),
            b"",
        );
        let mut manual = file("./mods", "blocked.jar", None, b"provided");
        manual.curseforge = Some(crate::ftb::FtbCurseForge {
            project_id: 10,
            file_id: 12,
        });
        let mut curse = file("./mods", "permitted.jar", None, b"allowed");
        curse.curseforge = Some(crate::ftb::FtbCurseForge {
            project_id: 10,
            file_id: 13,
        });
        let mut server = file("./mods", "server.jar", None, b"server");
        server.server_only = true;
        manifest.files = vec![direct, manual, curse, server];
        let ids = ftb_curseforge_references(&manifest)?;
        assert_eq!(
            ids.iter()
                .map(|file| (file.project_id, file.file_id))
                .collect::<Vec<_>>(),
            [(10, 12), (10, 13)]
        );
        let local_file = root.path().join("renamed.jar");
        fs::write(&local_file, "provided")?;
        let resolved = [
            resolved(12, b"provided", None),
            resolved(13, b"allowed", Some("https://fixture.invalid/cf")),
        ];
        let supplied = BTreeMap::from([(12, local_file.clone())]);
        let progress = RefCell::new(Vec::new());
        let report = |done, total| progress.borrow_mut().push((done, total));
        let installed = store.install_ftb_pack(
            &pack,
            &pack.versions[0],
            &manifest,
            &resolved,
            FtbInstallOptions {
                name: Some("Local name"),
                group: "Fixtures",
                icon: "default",
                manual_files: &supplied,
                skipped_blocked: &[],
                cancelled: None,
                on_progress: Some(&report),
            },
            |asset| match asset {
                FtbAsset::Direct("https://fixture.invalid/empty") => {
                    Ok(Cursor::new(b"".as_slice()))
                }
                FtbAsset::CurseForge(file) if file.file_id == 13 => {
                    Ok(Cursor::new(b"allowed".as_slice()))
                }
                _ => panic!("Unexpected transfer from fixture"),
            },
        )?;
        assert_eq!(progress.into_inner(), [(0, 3), (1, 3), (2, 3), (3, 3)]);
        assert_eq!(installed.name, "Local name");
        assert_eq!(installed.icon, "ftb_logo");
        let game = installed.game_dir();
        assert!(game.ends_with(".minecraft"));
        assert_eq!(fs::read(game.join("config/empty.txt"))?, b"");
        assert_eq!(fs::read(game.join("mods/blocked.jar"))?, b"provided");
        assert_eq!(fs::read(game.join("mods/permitted.jar"))?, b"allowed");
        assert!(!game.join("mods/server.jar").exists());
        assert_eq!(fs::read(local_file)?, b"provided");
        let config = read_config(&installed.path)?;
        assert_eq!(config.get("ManagedPackType").as_deref(), Some("ftb"));
        assert_eq!(config.get("ManagedPackID").as_deref(), Some("5"));
        assert_eq!(config.get("ManagedPackVersionID").as_deref(), Some("56"));
        assert_eq!(
            config.get("ManagedPackVersionName").as_deref(),
            Some("Release")
        );
        let profile: Value =
            serde_json::from_reader(File::open(installed.path.join(super::super::PACK))?)?;
        assert_eq!(
            profile["components"][1],
            json!({"uid":"org.quiltmc.quilt-loader","version":"0.28.1"})
        );
        Ok(())
    }

    #[test]
    fn registers_verified_ftb_legacy_jar_mods_in_filename_order() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let (pack, mut manifest) = fixture()?;
        manifest.targets[0].version = "1.4.7".into();
        manifest.targets[1].name = "forge".into();
        manifest.targets[1].version = "6.6.2.534".into();
        let first_url = "https://fixture.invalid/first";
        let last_url = "https://fixture.invalid/last";
        manifest.files = vec![
            file("./jarmods", "Z-last.zip", Some(last_url), b"last"),
            file("./jarmods", "a-first.zip", Some(first_url), b"first"),
        ];
        let installed = store.install_ftb_pack(
            &pack,
            &pack.versions[0],
            &manifest,
            &[],
            FtbInstallOptions {
                name: None,
                group: "Fixtures",
                icon: "default",
                manual_files: &BTreeMap::new(),
                skipped_blocked: &[],
                cancelled: None,
                on_progress: None,
            },
            |asset| match asset {
                FtbAsset::Direct(url) if url == first_url => Ok(Cursor::new(b"first".as_slice())),
                FtbAsset::Direct(url) if url == last_url => Ok(Cursor::new(b"last".as_slice())),
                _ => panic!("Unexpected transfer from fixture"),
            },
        )?;
        let profile: Value =
            serde_json::from_reader(File::open(installed.path.join(super::super::PACK))?)?;
        let components = profile["components"].as_array().unwrap();
        assert_eq!(components.len(), 4);
        assert_eq!(
            components[1],
            json!({"uid":"net.minecraftforge","version":"6.6.2.534"})
        );
        assert_eq!(components[2]["cachedName"], "a-first (jar mod)");
        assert_eq!(components[3]["cachedName"], "Z-last (jar mod)");
        let uids = components[2..]
            .iter()
            .map(|component| component["uid"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let paths = super::super::jarmods::jar_mod_paths(&installed.path, &uids)?;
        assert_eq!(fs::read(&paths[0])?, b"first");
        assert_eq!(fs::read(&paths[1])?, b"last");
        Ok(())
    }

    #[test]
    fn rejects_traversal_wrong_bytes_and_cancellation_without_ftb_instance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let (pack, mut manifest) = fixture()?;
        let manual = BTreeMap::new();
        let options = || FtbInstallOptions {
            name: None,
            group: "",
            icon: "default",
            manual_files: &manual,
            skipped_blocked: &[],
            cancelled: None,
            on_progress: None,
        };
        manifest.files = vec![file(
            "../outside",
            "test.txt",
            Some("https://fixture.invalid/file"),
            b"test",
        )];
        let unexpected =
            |_: FtbAsset<'_>| -> Result<Cursor<&[u8]>> { panic!("No asset may be fetched") };
        assert!(
            store
                .install_ftb_pack(
                    &pack,
                    &pack.versions[0],
                    &manifest,
                    &[],
                    options(),
                    unexpected
                )
                .is_err()
        );
        manifest.files[0].path = "./config".into();
        let failed =
            store.install_ftb_pack(&pack, &pack.versions[0], &manifest, &[], options(), |_| {
                Ok(Cursor::new(b"fail"))
            });
        assert!(format!("{:#}", failed.unwrap_err()).contains("SHA-1"));
        let cancelled = AtomicBool::new(false);
        let stop = |done, _| {
            if done == 1 {
                cancelled.store(true, Ordering::Relaxed);
            }
        };
        let aborted = store.install_ftb_pack(
            &pack,
            &pack.versions[0],
            &manifest,
            &[],
            FtbInstallOptions {
                cancelled: Some(&cancelled),
                on_progress: Some(&stop),
                ..options()
            },
            |_| Ok(Cursor::new(b"test")),
        );
        assert!(aborted.unwrap_err().to_string().contains("cancelled"));
        assert!(store.list()?.is_empty());
        assert_eq!(fs::read_dir(store.instances_dir())?.count(), 0);
        Ok(())
    }

    fn fixture() -> Result<(FtbPack, FtbManifest)> {
        let specs = json!({"id":1,"minimum":2,"recommended":4});
        let pack = serde_json::from_value(
            json!({"id":5,"name":"Fixture","synopsis":"","description":"","type":"modpack",
            "featured":false,"installs":0,"plays":0,"updated":0,"versions":[{"id":56,"name":"Release","type":"release","updated":0,"specs":specs}],
            "art":[],"authors":[],"tags":[]}),
        )?;
        let manifest = serde_json::from_value(
            json!({"id":56,"parent":5,"name":"Release","type":"release","installs":0,"plays":0,"updated":0,
            "specs":specs,"files":[],"targets":[{"id":1,"type":"game","name":"minecraft","version":"1.21.1","updated":0},
                {"id":-1,"type":"modloader","name":"quilt","version":"0.28.1","updated":0}]}),
        )?;
        Ok((pack, manifest))
    }

    fn file(path: &str, name: &str, url: Option<&str>, bytes: &[u8]) -> FtbFile {
        FtbFile {
            path: path.into(),
            name: name.into(),
            url: url.map(str::to_owned),
            sha1: format!("{:x}", Sha1::digest(bytes)),
            size: Some(bytes.len() as u64),
            server_only: false,
            curseforge: None,
        }
    }

    fn resolved(id: u32, bytes: &[u8], url: Option<&str>) -> FlameResolvedFile {
        FlameResolvedFile {
            project_id: 10,
            project_class_id: None,
            file_id: id,
            file_name: "local.jar".into(),
            target_folder: "mods".into(),
            size: bytes.len() as u64,
            sha1: Some(format!("{:x}", Sha1::digest(bytes))),
            md5: None,
            download_url: url.map(str::to_owned),
            browser_download_url: None,
        }
    }

    #[test]
    fn install_ftb_pack_with_progress_downloads_concurrently_and_stages_manual_mods() -> Result<()>
    {
        use crate::system::progress::{TaskProgress, TaskStepState};
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::sync::{Arc, Condvar, Mutex};
        use std::thread;

        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let (pack, mut manifest) = fixture()?;

        let body_a = b"ftb-direct-a";
        let body_b = b"ftb-direct-b";
        let body_manual = b"ftb-manual-mod";

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let arrivals = Arc::new((Mutex::new(0usize), Condvar::new()));
        let arrivals_srv = Arc::clone(&arrivals);
        let server = thread::spawn(move || -> Result<()> {
            let mut handlers = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept()?;
                let arr = Arc::clone(&arrivals_srv);
                handlers.push(thread::spawn(move || -> Result<()> {
                    let mut reader = BufReader::new(&mut stream);
                    let mut req = String::new();
                    reader.read_line(&mut req)?;
                    let mut line = String::new();
                    while reader.read_line(&mut line)? > 0 {
                        if line == "\r\n" {
                            break;
                        }
                        line.clear();
                    }
                    let (lock, cv) = &*arr;
                    let mut count = lock.lock().unwrap();
                    *count += 1;
                    cv.notify_all();
                    let (guard, _) = cv
                        .wait_timeout_while(count, Duration::from_secs(3), |c| *c < 2)
                        .unwrap();
                    ensure!(*guard >= 2, "Expected 2 concurrent FTB download workers");
                    drop(guard);

                    let body = if req.contains("/a.jar") {
                        body_a.as_slice()
                    } else {
                        body_b.as_slice()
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

        let f_a = file(
            "./mods",
            "a.jar",
            Some(&format!("http://{addr}/a.jar")),
            body_a,
        );
        let f_b = file(
            "./mods",
            "b.jar",
            Some(&format!("http://{addr}/b.jar")),
            body_b,
        );
        let mut f_manual = file("./mods", "manual.jar", None, body_manual);
        f_manual.curseforge = Some(crate::ftb::FtbCurseForge {
            project_id: 10,
            file_id: 77,
        });
        manifest.files = vec![f_a, f_b, f_manual];

        let manual_path = root.path().join("manual.jar");
        fs::write(&manual_path, body_manual)?;
        let manual_map = BTreeMap::from([(77, manual_path)]);
        let cf_resolved = [resolved(77, body_manual, None)];

        let progress = TaskProgress::noop();
        let downloader = FtbDownloads::new()?;
        let reported = std::cell::RefCell::new(Vec::new());
        let report = |done, total| reported.borrow_mut().push((done, total));
        let installed = store.install_ftb_pack_with_progress(
            &pack,
            &pack.versions[0],
            &manifest,
            &cf_resolved,
            FtbInstallOptions {
                name: Some("FTB Concurrent"),
                group: "",
                icon: "default",
                manual_files: &manual_map,
                skipped_blocked: &[],
                cancelled: Some(progress.cancelled_flag()),
                on_progress: Some(&report),
            },
            Some(&progress),
            |asset, stage_dir, size, sha1, step, cancel| {
                downloader.download_for_job(asset, stage_dir, size, sha1, cancel, Some(step))
            },
        )?;
        assert_eq!(reported.into_inner(), [(0, 3), (1, 3), (2, 3), (3, 3)]);
        server.join().unwrap()?;

        assert_eq!(fs::read(installed.game_dir().join("mods/a.jar"))?, body_a);
        assert_eq!(fs::read(installed.game_dir().join("mods/b.jar"))?, body_b);
        assert_eq!(
            fs::read(installed.game_dir().join("mods/manual.jar"))?,
            body_manual
        );
        let snap = progress.snapshot();
        assert!(snap.is_multi_step);
        assert_eq!(snap.details, "2 out of 2 complete");
        assert!(snap.steps.iter().all(|s| s.state == TaskStepState::Succeeded));
        Ok(())
    }
}
