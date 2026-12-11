use anyhow::{Context, Result, bail, ensure};
use md5::Md5;
use reqwest::{Url, blocking::Client, redirect::Policy};
use sha1::Digest;
#[cfg(test)]
use sha1::Sha1;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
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
    system::http::{self, DigestKind, DownloadJobOptions, ExpectedHash, TransferError},
    system::progress::{TaskProgress, TaskStepHandle, truncate_url_human_friendly},
};

#[derive(Clone, Copy)]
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
    #[cfg(test)]
    Sha1(&'a str),
}

type AtlPlannedMod<'a> = (&'a AtlMod, Placement, Option<&'a Path>);
type AtlAcquire<'a> = dyn FnMut(&AtlManifest, Vec<AtlPlannedMod<'_>>, &Path) -> Result<()> + 'a;

impl Store {
    #[cfg(test)]
    pub(crate) fn install_atlauncher_pack<R: Read>(
        &self,
        pack: &AtlPack,
        release: &AtlRelease,
        manifest: &AtlManifest,
        options: AtlInstallOptions<'_>,
        mut fetch: impl FnMut(AtlAsset<'_>) -> Result<R>,
    ) -> Result<Instance> {
        self.install_atlauncher_pack_inner(
            pack,
            release,
            manifest,
            &options,
            None,
            &mut |manifest, resources, game| {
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
                    if let Some(hash) = checksum {
                        ensure!(valid_hex(hash, 40), "Invalid ATLauncher SHA-1 checksum");
                    }
                    let input =
                        fetch(AtlAsset::ConfigArchive).context("Download ATLauncher configs")?;
                    let archive = stage_archive(
                        input,
                        size,
                        checksum.map_or(Integrity::None, Integrity::Sha1),
                        options.cancelled,
                    )?;
                    extract_archive(
                        archive,
                        game,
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
                            game,
                            placement,
                            item,
                            options.cancelled,
                        ),
                        AtlDownload::Server => install_asset(
                            fetch(AtlAsset::ServerFile(&item.url))?,
                            game,
                            placement,
                            item,
                            options.cancelled,
                        ),
                        AtlDownload::Direct => install_asset(
                            fetch(AtlAsset::DirectFile(&item.url))?,
                            game,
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
                Ok(())
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn install_atlauncher_pack_with_progress(
        &self,
        pack: &AtlPack,
        release: &AtlRelease,
        manifest: &AtlManifest,
        options: AtlInstallOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
        item_url: impl Fn(AtlAsset<'_>) -> Option<Url> + Sync,
        fetch: impl Fn(
                AtlAsset<'_>,
                &Path,
                Option<u64>,
                Option<ExpectedHash<'_>>,
                &TaskStepHandle,
                &AtomicBool,
            ) -> std::result::Result<tempfile::TempPath, TransferError>
            + Sync,
    ) -> Result<Instance> {
        self.install_atlauncher_pack_inner(
            pack,
            release,
            manifest,
            &options,
            progress,
            &mut |manifest, resources, game| {
                let total = resources.len() + usize::from(!manifest.no_configs);
                let mut completed_count = 0usize;
                if let Some(cb) = options.on_progress {
                    cb(0, total);
                }
                if let Some(prog) = progress
                    && total > 1
                {
                    prog.set_multi_step(true);
                    prog.set_progress(0, Some(total as u64));
                    prog.set_details(format!("0 out of {total} complete"));
                }
                let dummy_cancel = AtomicBool::new(false);
                let cancel_flag = options
                    .cancelled
                    .or_else(|| progress.map(|p| p.cancelled_flag()))
                    .unwrap_or(&dummy_cancel);
                let eff_cancel = effective_cancelled(options.cancelled, progress);
                let download_stage = tempfile::tempdir_in(game.parent().unwrap_or(game))?;

                if !manifest.no_configs {
                    check_cancelled_with_progress(options.cancelled, progress)?;
                    if let Some(prog) = progress {
                        prog.set_status("Downloading configs...");
                    }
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
                    if let Some(hash) = checksum {
                        ensure!(valid_hex(hash, 40), "Invalid ATLauncher SHA-1 checksum");
                    }
                    let staged_cfg: Mutex<Option<tempfile::TempPath>> = Mutex::new(None);
                    let marker = [()];
                    http::run_download_job(
                        &marker,
                        DownloadJobOptions::new("Download ATLauncher configs", progress.is_some()),
                        progress,
                        cancel_flag,
                        |_| item_url(AtlAsset::ConfigArchive),
                        |_, step, worker_cancel| {
                            if worker_cancel.load(Ordering::Relaxed)
                                || progress.is_some_and(|p| p.is_cancelled())
                            {
                                return Err(TransferError::cancelled(None));
                            }
                            let expected_hash = checksum.map(|hex| ExpectedHash {
                                kind: DigestKind::Sha1,
                                hex,
                            });
                            let staged_path = fetch(
                                AtlAsset::ConfigArchive,
                                download_stage.path(),
                                size,
                                expected_hash,
                                step,
                                worker_cancel,
                            )?;
                            *staged_cfg.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(staged_path);
                            Ok(())
                        },
                    )
                    .context("Download ATLauncher configs")?;
                    check_cancelled_with_progress(options.cancelled, progress)?;
                    if let Some(prog) = progress {
                        prog.set_status("Extracting configs...");
                    }
                    let cfg_path = staged_cfg
                        .into_inner()
                        .unwrap_or_else(|e| e.into_inner())
                        .context("Missing staged ATLauncher configs")?;
                    let cfg_file =
                        File::open(&cfg_path).context("Reopen staged ATLauncher configs")?;
                    // Already size- and SHA-1-verified by stream_to_file into download_stage.
                    extract_archive(
                        cfg_file,
                        game,
                        ArchiveEntries::Tree(Path::new("")),
                        eff_cancel,
                    )
                    .context("Extract ATLauncher configs")?;
                    drop(cfg_path);
                    completed_count += 1;
                    if let Some(cb) = options.on_progress {
                        cb(completed_count, total);
                    }
                }

                enum StagedAtlSource {
                    Downloaded(tempfile::TempPath),
                    Manual(PathBuf),
                }

                let mod_count = resources.len();
                let slots: Vec<Mutex<Option<StagedAtlSource>>> =
                    (0..mod_count).map(|_| Mutex::new(None)).collect();
                let mut remote_indices = Vec::new();
                let mut manual_indices = Vec::new();
                for (idx, (item, _, _)) in resources.iter().enumerate() {
                    match item.download {
                        AtlDownload::Server | AtlDownload::Direct => {
                            if !item.md5.is_empty() {
                                ensure!(
                                    valid_hex(&item.md5, 32),
                                    "Invalid ATLauncher MD5 checksum"
                                );
                            }
                            remote_indices.push(idx);
                        }
                        AtlDownload::Browser => manual_indices.push(idx),
                        AtlDownload::Unknown => {
                            bail!("Unknown download type for ATLauncher mod {}", item.name)
                        }
                    }
                }

                if !remote_indices.is_empty() {
                    if let Some(prog) = progress {
                        prog.set_status("Downloading mods...");
                    }
                    let base = completed_count;
                    let atomic_done = AtomicUsize::new(0);
                    let run_job = |tx: Option<std::sync::mpsc::Sender<usize>>| -> Result<()> {
                        let _tx_guard = tx;
                        http::run_download_job(
                            &remote_indices,
                            DownloadJobOptions::new("Download ATLauncher mods", progress.is_some()),
                            progress,
                            cancel_flag,
                            |&idx| {
                                let item = resources[idx].0;
                                let asset = match item.download {
                                    AtlDownload::Server => AtlAsset::ServerFile(&item.url),
                                    AtlDownload::Direct => AtlAsset::DirectFile(&item.url),
                                    AtlDownload::Browser | AtlDownload::Unknown => return None,
                                };
                                item_url(asset)
                            },
                            |&idx, step, worker_cancel| {
                                if worker_cancel.load(Ordering::Relaxed)
                                    || progress.is_some_and(|p| p.is_cancelled())
                                {
                                    return Err(TransferError::cancelled(None));
                                }
                                let (item, _, _) = &resources[idx];
                                let asset = match item.download {
                                    AtlDownload::Server => AtlAsset::ServerFile(&item.url),
                                    AtlDownload::Direct => AtlAsset::DirectFile(&item.url),
                                    AtlDownload::Browser | AtlDownload::Unknown => unreachable!(),
                                };
                                let expected_hash =
                                    (!item.md5.is_empty()).then_some(ExpectedHash {
                                        kind: DigestKind::Md5,
                                        hex: item.md5.as_str(),
                                    });
                                let staged_path = fetch(
                                    asset,
                                    download_stage.path(),
                                    None,
                                    expected_hash,
                                    step,
                                    worker_cancel,
                                )?;
                                *slots[idx].lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(StagedAtlSource::Downloaded(staged_path));
                                let done = base + atomic_done.fetch_add(1, Ordering::Relaxed) + 1;
                                if let Some(sender) = _tx_guard.as_ref() {
                                    let _ = sender.send(done);
                                }
                                Ok(())
                            },
                        )
                    };
                    if let Some(cb) = options.on_progress {
                        let (tx, rx) = std::sync::mpsc::channel::<usize>();
                        std::thread::scope(|scope| {
                            let worker = scope.spawn(move || run_job(Some(tx)));
                            for done in rx {
                                cb(done, total);
                            }
                            worker
                                .join()
                                .map_err(|_| anyhow::anyhow!("ATLauncher download worker panicked"))?
                        })?;
                    } else {
                        run_job(None)?;
                    }
                    completed_count += remote_indices.len();
                }

                if !manual_indices.is_empty() {
                    if let Some(prog) = progress {
                        prog.set_status("Copying Blocked Mods...");
                    }
                    for idx in manual_indices {
                        check_cancelled_with_progress(options.cancelled, progress)?;
                        let (item, _, manual) = &resources[idx];
                        let path = manual.context("Missing manual file")?;
                        open_manual_file(item, path)
                            .with_context(|| format!("Install ATLauncher mod {}", item.name))?;
                        *slots[idx].lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(StagedAtlSource::Manual(path.to_path_buf()));
                        completed_count += 1;
                        if let Some(cb) = options.on_progress {
                            cb(completed_count, total);
                        }
                    }
                }

                if !resources.is_empty() {
                    if let Some(prog) = progress {
                        prog.set_status("Extracting mods...");
                    }
                    for ((item, placement, _), slot) in resources.into_iter().zip(slots) {
                        check_cancelled_with_progress(options.cancelled, progress)?;
                        let staged = slot
                            .into_inner()
                            .unwrap_or_else(|e| e.into_inner())
                            .with_context(|| {
                                format!("Missing staged ATLauncher mod {}", item.name)
                            })?;
                        match &staged {
                            StagedAtlSource::Downloaded(path) => {
                                // Already MD5-verified (and bounded) while streaming into download_stage.
                                commit_staged_asset(File::open(path)?, game, placement, eff_cancel)
                            }
                            StagedAtlSource::Manual(path) => {
                                let file = open_manual_file(item, path)?;
                                install_asset(file, game, placement, item, eff_cancel)
                            }
                        }
                        .with_context(|| format!("Install ATLauncher mod {}", item.name))?;
                    }
                }
                Ok(())
            },
        )
    }

    fn install_atlauncher_pack_inner(
        &self,
        pack: &AtlPack,
        release: &AtlRelease,
        manifest: &AtlManifest,
        options: &AtlInstallOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
        acquire: &mut AtlAcquire<'_>,
    ) -> Result<Instance> {
        check_cancelled_with_progress(options.cancelled, progress)?;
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
        check_legacy_profile(manifest, &resources)?;
        resources.sort_by_key(|(_, destination, _)| match destination {
            Placement::Extract { .. } => 0,
            Placement::Exact { .. } => 1,
            Placement::Copy(_) => 2,
        });
        let eff_cancel = effective_cancelled(options.cancelled, progress);
        let loader = resolve_loader(manifest, options.loader_version, eff_cancel)?;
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
        acquire(manifest, resources, &game)?;
        check_cancelled_with_progress(options.cancelled, progress)?;
        let _lock = self.lock()?;
        check_cancelled_with_progress(options.cancelled, progress)?;
        self.commit(stage.path(), name, options.group)
    }
}

fn effective_cancelled<'a>(
    cancelled: Option<&'a AtomicBool>,
    progress: Option<&'a Arc<TaskProgress>>,
) -> Option<&'a AtomicBool> {
    cancelled.or_else(|| progress.map(|p| p.cancelled_flag()))
}

fn check_cancelled_with_progress(
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
            && !progress.is_some_and(|p| p.is_cancelled()),
        "ATLauncher installation cancelled"
    );
    Ok(())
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

fn check_legacy_profile(manifest: &AtlManifest, resources: &[AtlPlannedMod<'_>]) -> Result<()> {
    ensure!(
        manifest.libraries.is_empty(),
        "This ATLauncher pack requires custom launch libraries"
    );
    let applies = |dependency: &str| {
        dependency.is_empty() || resources.iter().any(|(item, _, _)| item.name == dependency)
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

pub(crate) fn download_atlauncher_asset_for_job(
    url: Url,
    source: &AtlContentSource,
    stage_dir: &Path,
    expected_size: Option<u64>,
    expected_hash: Option<ExpectedHash<'_>>,
    cancelled: &AtomicBool,
    step: Option<&TaskStepHandle>,
) -> std::result::Result<tempfile::TempPath, TransferError> {
    if cancelled.load(Ordering::Relaxed) || step.is_some_and(|s| s.is_cancelled()) {
        return Err(TransferError::cancelled(Some(&url)));
    }
    if !source.allows_download_url(&url) {
        return Err(TransferError::new(
            Some(&url),
            "This ATLauncher asset is outside the authorized content source",
        ));
    }
    if let Some(step) = step {
        step.set_status(format!(
            "Requesting {}",
            truncate_url_human_friendly(&url, 80, true)
        ));
    }
    let client = atl_asset_client(source)
        .map_err(|err| TransferError::from_anyhow(Some(&url), err))?;
    let response = client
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
            format!("Expected {expected} bytes, server returned {actual}"),
        ));
    }
    let mut file = tempfile::NamedTempFile::new_in(stage_dir)
        .map_err(|err| TransferError::from_anyhow(Some(&url), err.into()))?;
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

fn commit_staged_asset(
    file: File,
    game: &Path,
    placement: Placement,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    match placement {
        Placement::Copy(path) => {
            let path = game.join(path);
            fs::create_dir_all(path.parent().context("ATLauncher file has no parent")?)?;
            copy_asset(file, File::create(path)?, None, Integrity::None, cancelled)?;
            Ok(())
        }
        Placement::Extract { directory, prefix } => extract_archive(
            file,
            &game.join(directory),
            ArchiveEntries::Tree(&prefix),
            cancelled,
        ),
        Placement::Exact {
            directory,
            file: entry,
        } => extract_archive(
            file,
            &game.join(directory),
            ArchiveEntries::File(&entry),
            cancelled,
        ),
    }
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
    let mut md5 = if let Integrity::Md5(hash) = integrity {
        ensure!(valid_hex(hash, 32), "Invalid ATLauncher MD5 checksum");
        Some((Md5::new(), hash))
    } else {
        None
    };
    #[cfg(test)]
    let mut sha1 = if let Integrity::Sha1(hash) = integrity {
        ensure!(valid_hex(hash, 40), "Invalid ATLauncher SHA-1 checksum");
        Some((Sha1::new(), hash))
    } else {
        None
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
        #[cfg(test)]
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
    #[cfg(test)]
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
            "mainClass": {"mainClass": "fixture.OptionalMain", "depends": "Skipped"},
            "extraArguments": {"arguments": "--tweakClass fixture.OptionalTweaker", "depends": "Skipped"},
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
        assert_eq!(Store::new(store.root)?.list()?[0].id, installed.id);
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

    #[test]
    fn install_atlauncher_pack_with_progress_emits_phased_statuses_and_downloads_concurrently()
    -> Result<()> {
        use crate::system::http::ExpectedHash;
        use crate::system::progress::{TaskProgress, TaskStepState};
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::sync::{Arc, Condvar, Mutex};
        use std::thread;

        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let pack = pack()?;
        let release = &pack.versions[0];
        let configs = zip(&[("config/settings.txt", "cfg")])?;
        let mod_a = b"atl-mod-a";
        let mod_b = b"atl-mod-b";
        let manifest: AtlManifest = serde_json::from_value(json!({
            "version": "fixture-1",
            "minecraft": "1.21.1",
            "configs": {"filesize": configs.len(), "sha1": format!("{:x}", Sha1::digest(&configs))},
            "mods": [
                resource("ModA", "mods", "server", "modA.jar", "modA.jar", mod_a),
                resource("ModB", "mods", "server", "modB.jar", "modB.jar", mod_b),
            ]
        }))?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let arrivals = Arc::new((Mutex::new(0usize), Condvar::new()));
        let arrivals_srv = Arc::clone(&arrivals);
        let cfg_srv = configs;
        let server = thread::spawn(move || -> Result<()> {
            // 1. Configs.zip
            {
                let (mut stream, _) = listener.accept()?;
                let mut reader = BufReader::new(&mut stream);
                let mut req = String::new();
                reader.read_line(&mut req)?;
                ensure!(
                    req.contains("/packs/ExamplePack/versions/fixture-1/Configs.zip"),
                    "unexpected config request: {req}"
                );
                let mut line = String::new();
                while reader.read_line(&mut line)? > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    cfg_srv.len()
                )?;
                stream.write_all(&cfg_srv)?;
            }
            // 2. Concurrent modA + modB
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
                    ensure!(*guard >= 2, "Expected 2 concurrent ATLauncher mod workers");
                    drop(guard);

                    let body = if req.contains("modA.jar") {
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

        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_wake = Arc::clone(&seen);
        let prog_cell = Arc::new(Mutex::new(None::<Arc<TaskProgress>>));
        let prog_cell_wake = Arc::clone(&prog_cell);
        let progress = TaskProgress::with_wake(Arc::new(move || {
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
        *prog_cell.lock().unwrap() = Some(Arc::clone(&progress));

        let source = AtlContentSource::new(&format!("http://{addr}"))?;
        let resolve_url = |asset: AtlAsset<'_>| -> Option<Url> {
            match asset {
                AtlAsset::ConfigArchive => source.config_archive_url(&pack, release).ok(),
                AtlAsset::ServerFile(path) => source.file_url(path).ok(),
                AtlAsset::DirectFile(url) => source.direct_url(url).ok(),
            }
        };
        let installed = store.install_atlauncher_pack_with_progress(
            &pack,
            release,
            &manifest,
            AtlInstallOptions {
                name: Some("ATL Concurrent"),
                group: "",
                icon: "default",
                enabled_optional: &[],
                loader_version: None,
                manual_files: &BTreeMap::new(),
                skipped_browser: &[],
                cancelled: Some(progress.cancelled_flag()),
                on_progress: None,
            },
            Some(&progress),
            resolve_url,
            |asset, stage_dir, expected_size, expected_hash: Option<ExpectedHash<'_>>, step, cancel| {
                let url = match asset {
                    AtlAsset::ConfigArchive => source.config_archive_url(&pack, release),
                    AtlAsset::ServerFile(path) => source.file_url(path),
                    AtlAsset::DirectFile(url) => source.direct_url(url),
                }
                .map_err(|e| TransferError::from_anyhow(None, e))?;
                download_atlauncher_asset_for_job(
                    url,
                    &source,
                    stage_dir,
                    expected_size,
                    expected_hash,
                    cancel,
                    Some(step),
                )
            },
        )?;
        server.join().unwrap()?;

        assert_eq!(
            fs::read(installed.game_dir().join("config/settings.txt"))?,
            b"cfg"
        );
        assert_eq!(
            fs::read(installed.game_dir().join("mods/modA.jar"))?,
            mod_a
        );
        assert_eq!(
            fs::read(installed.game_dir().join("mods/modB.jar"))?,
            mod_b
        );
        let mut snap = progress.snapshot();
        assert!(snap.is_multi_step);
        assert_eq!(snap.steps.len(), 4);
        assert!(snap.steps.iter().all(|s| s.state == TaskStepState::Succeeded));
        let group_uid = snap.steps[1].uid;
        assert!(snap.steps[2..].iter().all(|s| s.parent_uid == Some(group_uid)));
        snap.steps.remove(1);
        assert_eq!(snap.steps.len(), 3);
        assert!(
            snap.steps
                .iter()
                .all(|s| s.status.starts_with("Requesting http://")),
            "expected non-empty 'Requesting ...' step statuses for configs and Server mods, got {:?}",
            snap.steps
                .iter()
                .map(|s| s.status.as_str())
                .collect::<Vec<_>>()
        );
        assert!(
            snap.steps[0].status.contains("Configs.zip"),
            "expected config step status to reference Configs.zip, got {:?}",
            snap.steps[0].status
        );
        assert!(
            snap.steps[1..].iter().any(|s| s.status.contains("modA.jar"))
                && snap.steps[1..].iter().any(|s| s.status.contains("modB.jar")),
            "expected Server mod step statuses to reference modA.jar and modB.jar, got {:?}",
            snap.steps[1..]
                .iter()
                .map(|s| s.status.as_str())
                .collect::<Vec<_>>()
        );

        let statuses = seen.lock().unwrap().clone();
        for expected in [
            "Downloading configs...",
            "Extracting configs...",
            "Downloading mods...",
            "Extracting mods...",
        ] {
            assert!(
                statuses.iter().any(|s| s == expected),
                "missing ATLauncher phase {expected:?} in {statuses:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn install_atlauncher_pack_with_progress_pre_enables_multi_step_for_config_plus_single_mod()
    -> Result<()> {
        use crate::system::http::ExpectedHash;
        use crate::system::progress::TaskProgress;
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};
        use std::thread;

        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let pack = pack()?;
        let release = &pack.versions[0];
        let configs = zip(&[("config/settings.txt", "cfg")])?;
        let mod_a = b"atl-single-mod";
        let manifest: AtlManifest = serde_json::from_value(json!({
            "version": "fixture-1",
            "minecraft": "1.21.1",
            "configs": {"filesize": configs.len(), "sha1": format!("{:x}", Sha1::digest(&configs))},
            "mods": [
                resource("ModA", "mods", "server", "modA.jar", "modA.jar", mod_a),
            ]
        }))?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let cfg_srv = configs;
        let server = thread::spawn(move || -> Result<()> {
            for idx in 0..2 {
                let (mut stream, _) = listener.accept()?;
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
                let body = if idx == 0 {
                    ensure!(req.contains("Configs.zip"), "expected Configs.zip first: {req}");
                    cfg_srv.as_slice()
                } else {
                    ensure!(req.contains("modA.jar"), "expected modA.jar second: {req}");
                    mod_a.as_slice()
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )?;
                stream.write_all(body)?;
            }
            Ok(())
        });

        let multi_step_flags = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let flags_wake = Arc::clone(&multi_step_flags);
        let prog_cell = Arc::new(Mutex::new(None::<Arc<TaskProgress>>));
        let prog_cell_wake = Arc::clone(&prog_cell);
        let progress = TaskProgress::with_wake(Arc::new(move || {
            if let Some(p) = prog_cell_wake.lock().unwrap().as_ref() {
                let snap = p.snapshot();
                flags_wake.lock().unwrap().push((snap.status, snap.is_multi_step));
            }
        }));
        *prog_cell.lock().unwrap() = Some(Arc::clone(&progress));

        let source = AtlContentSource::new(&format!("http://{addr}"))?;
        let resolve_url = |asset: AtlAsset<'_>| -> Option<Url> {
            match asset {
                AtlAsset::ConfigArchive => source.config_archive_url(&pack, release).ok(),
                AtlAsset::ServerFile(path) => source.file_url(path).ok(),
                AtlAsset::DirectFile(url) => source.direct_url(url).ok(),
            }
        };
        store.install_atlauncher_pack_with_progress(
            &pack,
            release,
            &manifest,
            AtlInstallOptions {
                name: Some("ATL Config Plus One Mod"),
                group: "",
                icon: "default",
                enabled_optional: &[],
                loader_version: None,
                manual_files: &BTreeMap::new(),
                skipped_browser: &[],
                cancelled: Some(progress.cancelled_flag()),
                on_progress: None,
            },
            Some(&progress),
            resolve_url,
            |asset, stage_dir, expected_size, expected_hash: Option<ExpectedHash<'_>>, step, cancel| {
                let url = match asset {
                    AtlAsset::ConfigArchive => source.config_archive_url(&pack, release),
                    AtlAsset::ServerFile(path) => source.file_url(path),
                    AtlAsset::DirectFile(url) => source.direct_url(url),
                }
                .map_err(|e| TransferError::from_anyhow(None, e))?;
                download_atlauncher_asset_for_job(
                    url,
                    &source,
                    stage_dir,
                    expected_size,
                    expected_hash,
                    cancel,
                    Some(step),
                )
            },
        )?;
        server.join().unwrap()?;

        let flags = multi_step_flags.lock().unwrap();
        assert!(!flags.is_empty());
        assert!(
            flags.iter().all(|(_, multi)| *multi),
            "1 config + 1 mod ATLauncher pack must start in multi-step mode without mid-pack resize: {flags:?}"
        );
        assert!(progress.snapshot().is_multi_step);
        Ok(())
    }
}
