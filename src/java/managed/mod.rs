//! Staged Java runtime installations from verified Prism metadata.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use lzma_rust2::LzmaReader;
use reqwest::blocking::Client;
use reqwest::redirect::Policy;
use tempfile::{NamedTempFile, TempDir, TempPath};

use crate::java_detector::{JavaRuntime, launch_java_properties};
use crate::minecraft::copy_hash;
use crate::system::http::{
    self, DigestKind, DownloadJobOptions, DynamicClientCache, ExpectedHash, TransferError,
};
use crate::system::progress::{TaskProgress, TaskStepHandle, truncate_url_human_friendly};

mod archive;
mod catalog;
mod manifest;

use manifest::{ManifestDownload, ManifestFile, ManifestPlan};
pub(crate) use catalog::{JavaProvider, RuntimeRelease, RuntimeUnavailable, provider_releases};

pub(crate) const METADATA_STATUS: &str = if cfg!(windows) {
    "Reading Mojang Java metadata..."
} else {
    "Reading Java runtime metadata..."
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RuntimeSystem {
    Windows,
    Linux,
    Mac,
}

impl RuntimeSystem {
    fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else {
            Self::Linux
        }
    }

    fn java_path(self) -> &'static str {
        match self {
            Self::Windows => "bin/java.exe",
            _ => "bin/java",
        }
    }
}

pub(crate) fn platform_name() -> Option<&'static str> {
    platform_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn platform_for(system: &str, architecture: &str) -> Option<&'static str> {
    match (system, architecture) {
        ("windows", "x86_64") => Some("windows-x64"),
        ("windows", "x86") => Some("windows-x86"),
        ("windows", "aarch64") => Some("windows-arm64"),
        ("macos", "x86_64") => Some("mac-os-x64"),
        ("macos", "x86") => Some("mac-os-x86"),
        ("macos", "aarch64") => Some("mac-os-arm64"),
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "x86") => Some("linux-x86"),
        ("linux", "arm") => Some("linux-arm32"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("linux", "riscv64") => Some("linux-riscv64"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InstallProgress {
    ReadingMetadata,
    Downloading { completed: usize, total: usize },
    Verifying,
}

#[cfg(test)]
pub(crate) fn install(
    managed_root: &Path,
    major: u32,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
) -> Result<JavaRuntime> {
    install_with_progress(managed_root, major, cancelled, workers, notify, None)
}

#[cfg(test)]
fn install_with_progress(
    managed_root: &Path,
    major: u32,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
    progress: Option<&Arc<TaskProgress>>,
) -> Result<JavaRuntime> {
    install_runtime(
        managed_root,
        major,
        None,
        cancelled,
        workers,
        notify,
        progress,
    )
}

#[cfg(test)]
pub(crate) fn install_for_launch(
    managed_root: &Path,
    major: u32,
    component: Option<&str>,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
) -> Result<JavaRuntime> {
    install_for_launch_with_progress(
        managed_root,
        major,
        component,
        cancelled,
        workers,
        notify,
        None,
    )
}

pub(crate) fn install_for_launch_with_progress(
    managed_root: &Path,
    major: u32,
    component: Option<&str>,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
    progress: Option<&Arc<TaskProgress>>,
) -> Result<JavaRuntime> {
    check_cancelled_with(cancelled, progress)?;
    check_major(major)?;
    ensure!(
        component.is_none_or(catalog::valid_runtime_name),
        "Invalid Mojang Java component name"
    );
    let find_installed = || {
        find_installed_runtime(managed_root, component, cancelled, progress, |java| {
            probe_runtime(java, major, cancelled)
        })
    };
    if let Some(runtime) = find_installed()? {
        return Ok(runtime);
    }
    let installed = install_runtime(
        managed_root,
        major,
        component,
        cancelled,
        workers,
        notify,
        progress,
    );
    // A settings install or another launcher can publish the runtime while
    // this launch prepares its own copy.
    if installed.is_err()
        && !is_cancelled_with(cancelled, progress)
        && let Some(runtime) = find_installed()?
    {
        return Ok(runtime);
    }
    installed
}

fn find_installed_runtime(
    root: &Path,
    component: Option<&str>,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    probe: impl Fn(&Path) -> Result<JavaRuntime>,
) -> Result<Option<JavaRuntime>> {
    let mut directories = Vec::new();
    if let Some(name) = component {
        directories.push(root.join(name));
    } else if let Ok(entries) = fs::read_dir(root) {
        directories.extend(entries.flatten().filter_map(|entry| {
            let name = entry.file_name();
            name.to_str()
                .filter(|name| catalog::valid_runtime_name(name))?;
            Some(entry.path())
        }));
        directories.sort_unstable();
    }
    for runtime_dir in directories {
        check_cancelled_with(cancelled, progress)?;
        if !fs::symlink_metadata(&runtime_dir).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        let java = runtime_dir.join(RuntimeSystem::current().java_path());
        let installation = runtime_dir.canonicalize()?;
        if !java
            .canonicalize()
            .is_ok_and(|path| path.starts_with(&installation) && path.is_file())
        {
            continue;
        }
        let result = probe(&java);
        check_cancelled_with(cancelled, progress)?;
        match result {
            Ok(mut runtime) => {
                let javaw = runtime_dir.join("bin/javaw.exe");
                if cfg!(windows) && fs::symlink_metadata(&javaw).is_ok_and(|meta| meta.is_file()) {
                    runtime.path = javaw;
                }
                return Ok(Some(runtime));
            }
            Err(error) => log::debug!(target: "launcher::java", "Could not reuse managed Java at {}: {error:#}", runtime_dir.display()),
        }
    }
    check_cancelled_with(cancelled, progress)?;
    Ok(None)
}

fn check_major(major: u32) -> Result<()> {
    ensure!(
        platform_name().is_some() && major > 0,
        "Managed Java {major} is unsupported on this platform"
    );
    Ok(())
}

fn probe_runtime(java: &Path, major: u32, cancelled: &AtomicBool) -> Result<JavaRuntime> {
    let properties = launch_java_properties(java, cancelled).context("Check Java runtime")?;
    let arch = match properties.arch.as_str() {
        "amd64" | "x86_64" | "x64" => "x86_64",
        "i386" | "i686" | "x86" => "x86",
        "aarch64" | "arm64" => "aarch64",
        "arm32" | "armv7l" => "arm",
        arch => arch,
    };
    ensure!(
        properties.major_version == major
            && arch == std::env::consts::ARCH
            && properties.bits == Some(usize::BITS as u8),
        "Runtime does not report Java {major} for {}",
        platform_name().unwrap_or(std::env::consts::ARCH)
    );
    Ok(JavaRuntime {
        path: java.to_owned(),
        version: properties.version,
        major_version: properties.major_version,
        vendor: properties.vendor,
        arch: properties.arch,
    })
}

fn install_runtime(
    managed_root: &Path,
    major: u32,
    component: Option<&str>,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
    progress: Option<&Arc<TaskProgress>>,
) -> Result<JavaRuntime> {
    install_runtime_with_probe(
        managed_root,
        major,
        component,
        cancelled,
        workers,
        notify,
        progress,
        probe_runtime,
    )
}

#[cfg(test)]
fn install_with_probe_and_progress(
    managed_root: &Path,
    major: u32,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
    progress: Option<&Arc<TaskProgress>>,
    probe: impl FnOnce(&Path) -> Result<JavaRuntime>,
) -> Result<JavaRuntime> {
    install_runtime_with_probe(
        managed_root,
        major,
        None,
        cancelled,
        workers,
        notify,
        progress,
        |java, _, _| probe(java),
    )
}

#[allow(clippy::too_many_arguments)]
fn install_runtime_with_probe(
    managed_root: &Path,
    major: u32,
    component: Option<&str>,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
    progress: Option<&Arc<TaskProgress>>,
    probe: impl FnOnce(&Path, u32, &AtomicBool) -> Result<JavaRuntime>,
) -> Result<JavaRuntime> {
    check_cancelled_with(cancelled, progress)?;
    check_major(major)?;
    if let Some(p) = progress {
        p.set_status(METADATA_STATUS);
        p.set_details("");
        p.set_progress(0, None);
    }
    notify(InstallProgress::ReadingMetadata);
    let release = catalog::discover_with_progress(major, component, cancelled, progress)?;
    install_release(managed_root, release, cancelled, workers, notify, progress, probe)
}

pub(crate) fn install_catalog_release(
    managed_root: &Path, release: RuntimeRelease, cancelled: &AtomicBool,
    workers: usize, progress: Option<&Arc<TaskProgress>>,
) -> Result<JavaRuntime> {
    install_release(managed_root, release, cancelled, workers, |_| {}, progress, probe_runtime)
}

fn install_release(
    managed_root: &Path, release: RuntimeRelease, cancelled: &AtomicBool, workers: usize,
    notify: impl Fn(InstallProgress), progress: Option<&Arc<TaskProgress>>,
    probe: impl FnOnce(&Path, u32, &AtomicBool) -> Result<JavaRuntime>,
) -> Result<JavaRuntime> {
    check_cancelled_with(cancelled, progress)?;
    let destination = managed_root.join(&release.name);
    let verify =
        |java: &Path| probe(java, release.major, cancelled).context("Verify staged Java runtime");
    if let catalog::RuntimeDownload::Archive { url, kind, hash } = &release.download {
        return install_archive(
            &destination,
            url,
            ExpectedHash {
                kind: *kind,
                hex: hash,
            },
            cancelled,
            progress,
            notify,
            verify,
        )
        .with_context(|| {
            format!(
                "Install managed Java {} ({})",
                release.major, release.version
            )
        });
    }
    let body = catalog::read_manifest_with_progress(&release, cancelled, progress)?;
    let plan = manifest::parse_manifest(&body, RuntimeSystem::current())?;
    static CLIENT: DynamicClientCache = DynamicClientCache::new();
    let client = CLIENT.get_or_init(|| {
        #[cfg(not(test))]
        let builder = http::client_builder(http::configured_timeout())?.https_only(true);
        #[cfg(test)]
        let builder = http::client_builder(http::configured_timeout())?;
        builder
            .redirect(Policy::custom(|attempt| {
                attempt.error("Unexpected managed Java download redirect")
            }))
            .build()
            .context("Connect to Mojang runtime downloads")
    })?;

    install_plan_core(
        &destination,
        plan,
        cancelled,
        workers,
        progress,
        notify,
        |file, temp_stage, step, worker_cancel| {
            transfer_file_to_temp(&client, temp_stage, file, step, worker_cancel, progress)
        },
        verify,
    )
    .with_context(|| {
        format!(
            "Install managed Java {} ({})",
            release.major, release.version
        )
    })
}

fn install_archive(
    destination: &Path,
    url: &reqwest::Url,
    expected_hash: ExpectedHash<'_>,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    notify: impl Fn(InstallProgress),
    verify: impl FnOnce(&Path) -> Result<JavaRuntime>,
) -> Result<JavaRuntime> {
    ensure!(
        catalog::archive_url_allowed(url),
        "Unrecognized Java runtime archive location"
    );
    check_cancelled_with(cancelled, progress)?;
    let mut staging = RuntimeStage::new(destination)?;
    static CLIENT: DynamicClientCache = DynamicClientCache::new();
    let client = CLIENT.get_or_init(|| {
        http::client_builder(http::configured_timeout())?
            .redirect(Policy::custom(|attempt| {
                if attempt.previous().len() == 1
                    && catalog::archive_redirect_allowed(&attempt.previous()[0], attempt.url())
                {
                    attempt.follow()
                } else {
                    attempt.error("Unexpected Java archive redirect")
                }
            }))
            .build()
            .context("Connect to Java archive downloads")
    })?;
    notify(InstallProgress::Downloading {
        completed: 0,
        total: 1,
    });
    let archive = Mutex::new(None);
    http::run_download_job(
        &[url],
        DownloadJobOptions::new("Downloading Java", progress.is_some()),
        progress,
        cancelled,
        |_| Some(url.clone()),
        |_, step, worker_cancel| {
            let file = stream_java_payload(
                &client,
                staging.directory.path(),
                url,
                512 * 1024 * 1024,
                None,
                expected_hash,
                Some(step),
                worker_cancel,
                progress,
            )?;
            *archive.lock().unwrap_or_else(|error| error.into_inner()) = Some(file);
            Ok(())
        },
    )?;
    let archive = archive
        .into_inner()
        .unwrap_or_else(|error| error.into_inner())
        .context("Missing staged Java archive")?;
    notify(InstallProgress::Downloading {
        completed: 1,
        total: 1,
    });
    if let Some(progress) = progress {
        progress.set_status("Extracting Java...");
    }
    check_cancelled_with(cancelled, progress)?;
    let (payload, java) = archive::unpack(
        File::open(&archive)?,
        url.path().ends_with(".tar.gz"),
        &staging.payload,
        RuntimeSystem::current(),
        cancelled,
    )?;
    staging.payload = payload;
    staging.finish(&java, cancelled, progress, notify, verify)
}

fn stream_variant_to_temp(
    client: &Client,
    temp_stage: &Path,
    variant: &ManifestDownload,
    step: Option<&TaskStepHandle>,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> std::result::Result<TempPath, TransferError> {
    stream_java_payload(
        client,
        temp_stage,
        &variant.url,
        variant.size,
        Some(variant.size),
        ExpectedHash {
            kind: DigestKind::Sha1,
            hex: &variant.sha1,
        },
        step,
        cancelled,
        progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn stream_java_payload(
    client: &Client,
    temp_stage: &Path,
    url: &reqwest::Url,
    max_bytes: u64,
    expected_size: Option<u64>,
    hash: ExpectedHash<'_>,
    step: Option<&TaskStepHandle>,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> std::result::Result<TempPath, TransferError> {
    if is_cancelled_with(cancelled, progress) || step.is_some_and(|s| s.is_cancelled()) {
        return Err(TransferError::cancelled(Some(url)));
    }
    let response = client
        .get(url.clone())
        .send()
        .map_err(|err| TransferError::from_reqwest(Some(url), err))?;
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
            Some(url),
            status,
            retry_after,
        ));
    }
    let mut temp_file = NamedTempFile::new_in(temp_stage)
        .map_err(|err| TransferError::from_anyhow(Some(url), err.into()))?;
    http::stream_to_file(
        response,
        &mut temp_file,
        max_bytes,
        expected_size,
        Some(hash),
        Some(cancelled),
        step,
    )
    .map_err(|err| TransferError::from_anyhow(Some(url), err))?;
    if is_cancelled_with(cancelled, progress) || step.is_some_and(|s| s.is_cancelled()) {
        return Err(TransferError::cancelled(Some(url)));
    }
    temp_file
        .flush()
        .map_err(|err| TransferError::from_anyhow(Some(url), err.into()))?;
    Ok(temp_file.into_temp_path())
}

fn transfer_file_to_temp(
    client: &Client,
    temp_stage: &Path,
    file: &ManifestFile,
    step: Option<&TaskStepHandle>,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> std::result::Result<TempPath, TransferError> {
    if let Some(lzma) = &file.lzma {
        let compressed_result = (|| -> std::result::Result<TempPath, TransferError> {
            let compressed =
                stream_variant_to_temp(client, temp_stage, lzma, step, cancelled, progress)?;
            let mut output = NamedTempFile::new_in(temp_stage)
                .map_err(|err| TransferError::from_anyhow(Some(&lzma.url), err.into()))?;
            let compressed_reader = BufReader::new(
                File::open(&compressed)
                    .map_err(|err| TransferError::from_anyhow(Some(&lzma.url), err.into()))?,
            );
            decompress_runtime_file(compressed_reader, &mut output, &file.raw, cancelled)
                .map_err(|err| TransferError::from_anyhow(Some(&lzma.url), err))?;
            drop(compressed);
            if is_cancelled_with(cancelled, progress) || step.is_some_and(|s| s.is_cancelled()) {
                return Err(TransferError::cancelled(Some(&lzma.url)));
            }
            output
                .flush()
                .map_err(|err| TransferError::from_anyhow(Some(&lzma.url), err.into()))?;
            Ok(output.into_temp_path())
        })();
        match compressed_result {
            Ok(path) => return Ok(path),
            Err(err) => {
                if err.is_cancelled
                    || is_cancelled_with(cancelled, progress)
                    || step.is_some_and(|s| s.is_cancelled())
                    || err.is_network_offline
                    || err.http_status == Some(429)
                {
                    return Err(err);
                }
                if let Some(step) = step {
                    step.set_status(format!(
                        "Requesting {}",
                        truncate_url_human_friendly(&file.raw.url, 80, true)
                    ));
                }
                return stream_variant_to_temp(
                    client, temp_stage, &file.raw, step, cancelled, progress,
                )
                .map_err(|mut raw_err| {
                    if !raw_err.is_cancelled {
                        raw_err.message = format!(
                            "Fetch raw Java file after its compressed download failed ({err}): {}",
                            raw_err.message
                        );
                    }
                    raw_err
                });
            }
        }
    }
    stream_variant_to_temp(client, temp_stage, &file.raw, step, cancelled, progress)
}

fn decompress_runtime_file(
    input: impl Read,
    output: &mut impl Write,
    raw: &ManifestDownload,
    cancelled: &AtomicBool,
) -> Result<()> {
    const DECODER_MEMORY_LIMIT_KIB: u32 = 32 * 1024;
    check_cancelled(cancelled)?;
    let mut decoder = LzmaReader::new_mem_limit(input, DECODER_MEMORY_LIMIT_KIB, None)?;
    let (size, hash) = copy_hash(&mut decoder, output, raw.size, cancelled)?;
    ensure!(
        size == raw.size && hash == raw.sha1,
        "Decompressed Java file failed its size or SHA-1 check"
    );
    Ok(())
}

#[cfg(test)]
fn install_plan(
    destination: &Path,
    plan: ManifestPlan,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
    transfer: impl Fn(&ManifestFile, &Path) -> Result<()> + Sync,
    probe: impl FnOnce(&Path) -> Result<JavaRuntime>,
) -> Result<JavaRuntime> {
    install_plan_core(
        destination,
        plan,
        cancelled,
        workers,
        None,
        notify,
        |file, temp_stage, _, worker_cancel| {
            let temp = NamedTempFile::new_in(temp_stage)
                .map_err(|err| TransferError::from_anyhow(Some(&file.raw.url), err.into()))?
                .into_temp_path();
            if worker_cancel.load(Ordering::Relaxed) {
                return Err(TransferError::cancelled(Some(&file.raw.url)));
            }
            transfer(file, &temp)
                .map_err(|err| TransferError::from_anyhow(Some(&file.raw.url), err))?;
            Ok(temp)
        },
        probe,
    )
}

#[allow(clippy::too_many_arguments)]
fn install_plan_core(
    destination: &Path,
    plan: ManifestPlan,
    cancelled: &AtomicBool,
    workers: usize,
    progress: Option<&Arc<TaskProgress>>,
    notify: impl Fn(InstallProgress),
    stage_file: impl Fn(
        &ManifestFile,
        &Path,
        Option<&TaskStepHandle>,
        &AtomicBool,
    ) -> std::result::Result<TempPath, TransferError>
    + Sync
    + Send,
    probe: impl FnOnce(&Path) -> Result<JavaRuntime>,
) -> Result<JavaRuntime> {
    check_cancelled_with(cancelled, progress)?;
    ensure!(
        plan.total_bytes > 0,
        "Managed Java manifest contains no runtime bytes"
    );
    let staging = RuntimeStage::new(destination)?;
    let payload = &staging.payload;
    let temp_stage = staging.directory.path().join("downloads");
    fs::create_dir(&temp_stage)?;
    for directory in &plan.directories {
        check_cancelled_with(cancelled, progress)?;
        fs::create_dir_all(payload.join(directory))?;
    }

    let mut pending: Vec<&ManifestFile> = plan.files.iter().collect();
    let total = pending.len();
    notify(InstallProgress::Downloading {
        completed: 0,
        total,
    });

    if !pending.is_empty() {
        pending.sort_unstable_by_key(|file| {
            std::cmp::Reverse(file.lzma.as_ref().unwrap_or(&file.raw).size)
        });
        if let Some(p) = progress {
            p.set_multi_step(total > 1);
            p.set_status("Downloading Java");
            p.set_progress(0, Some(total as u64));
            p.set_details(format!("0 out of {total} complete"));
        }

        let staged: Vec<Mutex<Option<TempPath>>> =
            (0..pending.len()).map(|_| Mutex::new(None)).collect();
        let slots: Vec<(&ManifestFile, &Mutex<Option<TempPath>>)> =
            pending.iter().copied().zip(staged.iter()).collect();
        let mut options = DownloadJobOptions::new("Downloading Java", progress.is_some());
        options.workers = if workers > 0 {
            workers.clamp(1, 50)
        } else {
            http::configured_concurrent_downloads()
        };

        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let job_result = std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                let _tx_guard = tx;
                http::run_download_job(
                    &slots,
                    options,
                    progress,
                    cancelled,
                    |&(file, _)| Some(file.lzma.as_ref().unwrap_or(&file.raw).url.clone()),
                    |&(file, slot), step, worker_cancel| {
                        let temp = stage_file(file, &temp_stage, Some(step), worker_cancel)
                            .map_err(|mut err| {
                                if !err.is_cancelled {
                                    err.message = format!(
                                        "Download Java file {}: {}",
                                        file.path.display(),
                                        err.message
                                    );
                                }
                                err
                            })?;
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(temp);
                        let _ = _tx_guard.send(());
                        Ok(())
                    },
                )
            });
            for (completed, ()) in (1..).zip(rx) {
                notify(InstallProgress::Downloading { completed, total });
            }
            worker
                .join()
                .map_err(|_| anyhow::anyhow!("Managed Java download worker panicked"))?
        });
        job_result?;

        for (file, slot) in pending.into_iter().zip(staged) {
            check_cancelled_with(cancelled, progress)?;
            let temp = slot
                .into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .context("Missing staged Java download")?;
            let dest = payload.join(&file.path);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            temp.persist(&dest)
                .map_err(|e| e.error)
                .with_context(|| format!("Store Java file {}", file.path.display()))?;
            if file.executable {
                set_executable(&dest)?;
            }
        }
    } else if let Some(p) = progress {
        p.set_status("Downloading Java");
        p.set_progress(total as u64, Some(total as u64));
        p.set_details(format!("{total} out of {total} complete"));
    }

    create_runtime_links(payload, &plan.links, cancelled)?;
    staging.finish(&plan.java, cancelled, progress, notify, probe)
}

struct RuntimeStage {
    directory: TempDir,
    payload: PathBuf,
    destination: PathBuf,
}

impl RuntimeStage {
    fn new(destination: &Path) -> Result<Self> {
        let name = destination
            .file_name()
            .context("Missing managed Java installation name")?;
        let root = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .context("Missing managed Java directory")?;
        fs::create_dir_all(root).context("Create managed Java directory")?;
        let root = root.canonicalize().context("Open managed Java directory")?;
        let destination = root.join(name);
        match fs::symlink_metadata(&destination) {
            Ok(_) => anyhow::bail!("A runtime already exists at {}", destination.display()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("Check managed Java destination"),
        }
        // Discovery looks for runtimes at the top level. Keep this payload
        // inside the temporary directory until validation and publication.
        let directory = tempfile::Builder::new()
            .prefix(".prism-java-")
            .tempdir_in(&root)?;
        let payload = directory.path().join("payload");
        fs::create_dir(&payload)?;
        Ok(Self {
            directory,
            payload,
            destination,
        })
    }

    fn finish(
        self,
        java: &Path,
        cancelled: &AtomicBool,
        progress: Option<&Arc<TaskProgress>>,
        notify: impl Fn(InstallProgress),
        probe: impl FnOnce(&Path) -> Result<JavaRuntime>,
    ) -> Result<JavaRuntime> {
        check_cancelled_with(cancelled, progress)?;
        let published_java = if java.ends_with("Contents/Home/bin/java") {
            prepare_macos_bundle(&self.payload, java, cancelled)?;
            PathBuf::from("bin/java")
        } else if java == Path::new("bin/java.exe") && self.payload.join("bin/javaw.exe").is_file()
        {
            PathBuf::from("bin/javaw.exe")
        } else {
            java.to_path_buf()
        };
        check_cancelled_with(cancelled, progress)?;
        notify(InstallProgress::Verifying);
        if let Some(p) = progress {
            p.set_status("Verifying Java installation...");
            p.set_details("");
            p.set_progress(0, None);
        }
        let mut runtime = probe(&self.payload.join(java))?;
        check_cancelled_with(cancelled, progress)?;
        publish(&self.payload, &self.destination).context("Publish managed Java runtime")?;
        runtime.path = self.destination.join(published_java);
        Ok(runtime)
    }
}

fn set_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(permissions.mode() | 0o111);
        fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn create_runtime_links(
    root: &Path,
    links: &[manifest::RuntimeLink],
    cancelled: &AtomicBool,
) -> Result<()> {
    for link in links {
        check_cancelled(cancelled)?;
        let path = root.join(&link.path);
        let target = root.join(&link.resolved);
        ensure!(
            fs::symlink_metadata(&target).is_ok_and(|meta| meta.is_file() || meta.is_dir()),
            "Managed Java link has no valid target at {}",
            target.display()
        );
        create_symlink(&link.target, &path)?;
    }
    Ok(())
}

fn prepare_macos_bundle(root: &Path, java: &Path, cancelled: &AtomicBool) -> Result<()> {
    let home = java
        .parent()
        .and_then(Path::parent)
        .context("Missing Java bundle home")?;
    for entry in fs::read_dir(root.join(home))? {
        check_cancelled(cancelled)?;
        let entry = entry?;
        let name = entry.file_name();
        create_symlink(&home.join(&name), &root.join(name))?;
    }
    Ok(())
}

fn create_symlink(target: &Path, path: &Path) -> Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, path)
        .with_context(|| format!("Create Java link {}", path.display()));
    #[cfg(not(unix))]
    anyhow::bail!(
        "Managed Java link at {} is unsupported on this platform: {}",
        path.display(),
        target.display()
    );
}

fn is_cancelled_with(cancelled: &AtomicBool, progress: Option<&Arc<TaskProgress>>) -> bool {
    cancelled.load(Ordering::Relaxed) || progress.is_some_and(|p| p.is_cancelled())
}

fn check_cancelled_with(
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<()> {
    ensure!(
        !is_cancelled_with(cancelled, progress),
        "Java installation cancelled"
    );
    Ok(())
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<()> {
    check_cancelled_with(cancelled, None)
}

#[cfg(windows)]
fn publish(staged: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileW(existing: *const u16, new: *const u16) -> i32;
    }
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let staged = wide(staged);
    let destination = wide(destination);
    // Both paths are absolute children of the same managed directory. MoveFileW
    // rejects an existing destination and each UTF-16 buffer is NUL-terminated.
    if unsafe { MoveFileW(staged.as_ptr(), destination.as_ptr()) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn publish(staged: &Path, destination: &Path) -> io::Result<()> {
    if fs::symlink_metadata(destination).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(staged, destination)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::http::DEFAULT_DOWNLOAD_WORKERS;
    use serde_json::json;
    use sha1::{Digest, Sha1};
    use std::time::Duration;

    const FIXTURE: &[u8] = b"synthetic Java fixture";

    #[test]
    fn decompressed_java_must_match_the_raw_manifest() -> Result<()> {
        let compressed = [
            0x5d, 0x00, 0x00, 0x04, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00,
            0x39, 0x9e, 0x4a, 0x01, 0x01, 0xfc, 0xa2, 0xfc, 0xd4, 0x1c, 0x36, 0x3d, 0xd4, 0x65,
            0x34, 0x1f, 0x78, 0x4c, 0xa2, 0xc3, 0x9c, 0x62, 0x78, 0xe1, 0x11, 0x77, 0xff, 0xff,
            0xb6, 0xa6, 0x00, 0x00,
        ];
        let mut raw = manifest_plan()?.files.remove(0).raw;
        let cancelled = AtomicBool::new(false);
        let mut output = Vec::new();
        decompress_runtime_file(compressed.as_slice(), &mut output, &raw, &cancelled)?;
        assert_eq!(output, FIXTURE);

        raw.size -= 1;
        assert!(
            decompress_runtime_file(compressed.as_slice(), &mut io::sink(), &raw, &cancelled)
                .is_err()
        );
        raw.size += 1;
        raw.sha1 = "0".repeat(40);
        assert!(
            decompress_runtime_file(compressed.as_slice(), &mut io::sink(), &raw, &cancelled)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn launch_install_rejects_unsupported_inputs_before_metadata_requests() -> Result<()> {
        let root = tempfile::tempdir()?;
        let cancelled = AtomicBool::new(false);
        for (major, component, message) in [
            (0, "java-runtime-gamma", "unsupported"),
            (17, "../java-runtime-gamma", "Invalid Mojang Java component"),
            (17, "Java-runtime-gamma", "Invalid Mojang Java component"),
        ] {
            let error = install_for_launch(
                root.path(),
                major,
                Some(component),
                &cancelled,
                DEFAULT_DOWNLOAD_WORKERS,
                |_| {},
            )
            .unwrap_err();
            assert!(error.to_string().contains(message));
        }
        assert_eq!(fs::read_dir(root.path())?.count(), 0);
        Ok(())
    }

    fn manifest_plan() -> Result<ManifestPlan> {
        let hash = format!("{:x}", Sha1::digest(FIXTURE));
        let file = |name| {
            json!({
                "type": "file",
                "downloads": { "raw": {
                    "url": format!("https://piston-data.mojang.com/v1/objects/{hash}/{name}"),
                    "sha1": hash,
                    "size": FIXTURE.len()
                }}
            })
        };
        manifest::parse_windows_manifest(&serde_json::to_vec(&json!({
            "files": {
                "bin": { "type": "directory" },
                "bin/java.exe": file("java.exe"),
                "bin/javaw.exe": file("javaw.exe"),
                "lib/fixture": file("fixture"),
            }
        }))?)
    }

    fn write_fixture(file: &ManifestFile, path: &Path) -> Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, FIXTURE)?;
        assert_eq!(file.raw.size, FIXTURE.len() as u64);
        Ok(())
    }

    fn probe_fixture(path: &Path) -> Result<JavaRuntime> {
        assert_eq!(fs::read(path)?, FIXTURE);
        Ok(JavaRuntime {
            path: path.to_owned(),
            version: "21.0.7".into(),
            major_version: 21,
            arch: "amd64".into(),
            vendor: "Fixture".into(),
        })
    }

    #[test]
    fn launch_reuses_the_published_runtime_without_searching_system_java() -> Result<()> {
        let root = tempfile::tempdir()?;
        let cancelled = AtomicBool::new(false);
        let runtime = root.path().join("java-runtime-delta");
        let java = runtime.join(RuntimeSystem::current().java_path());
        fs::create_dir_all(java.parent().unwrap())?;
        fs::write(&java, FIXTURE)?;
        let expected = if cfg!(windows) {
            let javaw = runtime.join("bin/javaw.exe");
            fs::write(&javaw, FIXTURE)?;
            javaw
        } else {
            java
        };
        let unpublished = root.path().join(".prism-java-unpublished").join(RuntimeSystem::current().java_path());
        fs::create_dir_all(unpublished.parent().unwrap())?;
        fs::write(unpublished, b"Do not probe the staging directory")?;

        for component in [Some("java-runtime-delta"), None] {
            let runtime =
                find_installed_runtime(root.path(), component, &cancelled, None, probe_fixture)?
                    .context("Expected the installed runtime")?;
            assert_eq!(runtime.path, expected);
        }
        assert!(find_installed_runtime(root.path(), Some("java-runtime-delta"), &cancelled, None, |_| {
            anyhow::bail!("Fixture runtime has a different architecture")
        })?.is_none());
        assert!(
            find_installed_runtime(
                root.path(),
                Some("java-runtime-gamma"),
                &cancelled,
                None,
                |_| panic!("Missing Java was probed"),
            )?
            .is_none()
        );
        Ok(())
    }

    #[test]
    fn staged_runtime_is_published_only_after_probe() -> Result<()> {
        let root = tempfile::Builder::new().prefix("java fixture ").tempdir()?;
        let destination = root.path().join("fixture-java");
        let progress = std::cell::RefCell::new(Vec::new());
        let runtime = install_plan(
            &destination,
            manifest_plan()?,
            &AtomicBool::new(false),
            DEFAULT_DOWNLOAD_WORKERS,
            |event| progress.borrow_mut().push(event),
            write_fixture,
            |path| {
                assert!(!destination.exists());
                let staging = path.ancestors().nth(3).unwrap();
                assert_eq!(
                    staging.parent(),
                    Some(root.path().canonicalize()?.as_path())
                );
                assert!(!staging.join("bin").exists());
                probe_fixture(path)
            },
        )?;
        assert_eq!(
            runtime.path,
            destination.canonicalize()?.join("bin/javaw.exe")
        );
        assert_eq!(fs::read(destination.join("lib/fixture"))?, FIXTURE);
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
        assert_eq!(
            progress.into_inner(),
            [
                InstallProgress::Downloading {
                    completed: 0,
                    total: 3
                },
                InstallProgress::Downloading {
                    completed: 1,
                    total: 3
                },
                InstallProgress::Downloading {
                    completed: 2,
                    total: 3
                },
                InstallProgress::Downloading {
                    completed: 3,
                    total: 3
                },
                InstallProgress::Verifying,
            ]
        );
        Ok(())
    }

    #[test]
    fn failure_and_cancellation_remove_the_unpublished_runtime() -> Result<()> {
        let root = tempfile::tempdir()?;
        let destination = root.path().join("fixture-java");
        for cancel in [false, true] {
            let cancelled = AtomicBool::new(false);
            let result = install_plan(
                &destination,
                manifest_plan()?,
                &cancelled,
                DEFAULT_DOWNLOAD_WORKERS,
                |_| {},
                |file, path| {
                    write_fixture(file, path)?;
                    if cancel {
                        cancelled.store(true, Ordering::Relaxed);
                    } else {
                        anyhow::bail!("File integrity failure");
                    }
                    Ok(())
                },
                |_| panic!("Do not probe an incomplete runtime"),
            );
            assert!(result.is_err());
            assert_eq!(fs::read_dir(root.path())?.count(), 0);
        }
        let cancelled = AtomicBool::new(false);
        let result = install_plan(
            &destination,
            manifest_plan()?,
            &cancelled,
            DEFAULT_DOWNLOAD_WORKERS,
            |_| {},
            write_fixture,
            |path| {
                let runtime = probe_fixture(path)?;
                cancelled.store(true, Ordering::Relaxed);
                Ok(runtime)
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read_dir(root.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn publication_preserves_destination_created_during_the_probe() -> Result<()> {
        let root = tempfile::tempdir()?;
        let destination = root.path().join("fixture-java");
        let result = install_plan(
            &destination,
            manifest_plan()?,
            &AtomicBool::new(false),
            DEFAULT_DOWNLOAD_WORKERS,
            |_| {},
            write_fixture,
            |path| {
                let runtime = probe_fixture(path)?;
                fs::create_dir(&destination)?;
                Ok(runtime)
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read_dir(&destination)?.count(), 0);
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn failed_java_probe_leaves_the_destination_available_for_retry() -> Result<()> {
        let root = tempfile::tempdir()?;
        let destination = root.path().join("fixture-java");
        let cancelled = AtomicBool::new(false);
        let failure = install_plan(
            &destination,
            manifest_plan()?,
            &cancelled,
            DEFAULT_DOWNLOAD_WORKERS,
            |_| {},
            write_fixture,
            |_| anyhow::bail!("Fixture did not start"),
        );
        assert!(failure.is_err());
        assert_eq!(fs::read_dir(root.path())?.count(), 0);

        let runtime = install_plan(
            &destination,
            manifest_plan()?,
            &cancelled,
            DEFAULT_DOWNLOAD_WORKERS,
            |_| {},
            write_fixture,
            probe_fixture,
        )?;
        assert!(runtime.path.is_file());
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
        Ok(())
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    #[test]
    #[ignore = "downloads an official Windows x64 Java runtime and executes its version probe"]
    fn installs_official_managed_java_in_a_disposable_directory() -> Result<()> {
        let major = std::env::var("PRISM_TEST_MANAGED_JAVA_MAJOR")
            .map_or(Ok(21), |value| value.parse::<u32>())
            .context("Set PRISM_TEST_MANAGED_JAVA_MAJOR to a supported Java major")?;
        ensure!(
            major > 0,
            "Unsupported test Java major"
        );
        let root = tempfile::Builder::new()
            .prefix("java runtime fixture ")
            .tempdir()?;
        let runtime = install(
            root.path(),
            major,
            &AtomicBool::new(false),
            DEFAULT_DOWNLOAD_WORKERS,
            |phase| {
                if !matches!(phase, InstallProgress::Downloading { completed, .. } if completed % 50 != 0)
                {
                    eprintln!("{phase:?}");
                }
            },
        )?;
        assert_eq!(runtime.major_version, major);
        assert!(matches!(runtime.arch.as_str(), "amd64" | "x86_64"));
        assert!(runtime.path.is_file());
        assert!(runtime.path.starts_with(root.path().canonicalize()?));
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
        eprintln!("Installed Java {} ({})", runtime.version, runtime.arch);
        let component = runtime
            .path
            .ancestors()
            .nth(2)
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .context("Managed Java component directory")?;
        let cached = install_for_launch(
            root.path(),
            major,
            Some(component),
            &AtomicBool::new(false),
            DEFAULT_DOWNLOAD_WORKERS,
            |_| panic!("Using an installed runtime must not start a download"),
        )?;
        assert_eq!(cached.path.canonicalize()?, runtime.path.canonicalize()?);
        Ok(())
    }

    #[test]
    fn install_with_progress_streams_concurrently_heals_retries_and_aborts_cleanly() -> Result<()> {
        use crate::build_config::EnvVarGuard;
        use crate::system::progress::{RetryDecision, TaskProgress, TaskStepState};
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let java_bytes = b"MZ-fake-java-exe-bytes".to_vec();
        let javaw_bytes = b"MZ-fake-javaw-exe-bytes".to_vec();
        let lib_bytes = b"fake-jvm-dll-payload".to_vec();
        let sha1_hex = |data: &[u8]| format!("{:x}", Sha1::digest(data));

        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let base = format!("http://{}", listener.local_addr()?);
        let meta_base = format!("{base}/v1/");

        let java_sha = sha1_hex(&java_bytes);
        let javaw_sha = sha1_hex(&javaw_bytes);
        let lib_sha = sha1_hex(&lib_bytes);

        let manifest_bytes = serde_json::to_vec(&json!({
            "files": {
                "bin": { "type": "directory" },
                "lib": { "type": "directory" },
                (RuntimeSystem::current().java_path()): {
                    "type": "file",
                    "executable": true,
                    "downloads": {
                        "raw": {
                            "url": format!("{base}/v1/objects/{java_sha}/java.exe"),
                            "sha1": java_sha,
                            "size": java_bytes.len(),
                        }
                    }
                },
                "bin/javaw.exe": {
                    "type": "file",
                    "downloads": {
                        "raw": {
                            "url": format!("{base}/v1/objects/{javaw_sha}/javaw.exe"),
                            "sha1": javaw_sha,
                            "size": javaw_bytes.len(),
                        }
                    }
                },
                "lib/jvm.dll": {
                    "type": "file",
                    "downloads": {
                        "raw": {
                            "url": format!("{base}/v1/objects/{lib_sha}/jvm.dll"),
                            "sha1": lib_sha,
                            "size": lib_bytes.len(),
                        }
                    }
                }
            }
        }))?;
        let manifest_sha = sha1_hex(&manifest_bytes);
        let component_bytes = serde_json::to_vec(&json!({
            "formatVersion": 1,
            "uid": "net.minecraft.java",
            "version": "java21",
            "runtimes": [{
                "name": "java-runtime-delta",
                "vendor": "mojang",
                "runtimeOS": platform_name().expect("supported native runtime"),
                "downloadType": "manifest",
                "packageType": "jre",
                "version": { "name": "21.0.7", "major": 21 },
                "url": format!("{base}/v1/packages/{manifest_sha}/manifest.json"),
                "checksum": { "type": "sha1", "hash": manifest_sha },
            }]
        }))?;
        let component_sha = format!("{:x}", sha2::Sha256::digest(&component_bytes));
        let index_bytes = serde_json::to_vec(&json!({
            "formatVersion": 1,
            "name": "Java Runtimes",
            "uid": "net.minecraft.java",
            "versions": [{
                "version": "java21",
                "sha256": component_sha,
            }]
        }))?;

        let stop_server = Arc::new(AtomicBool::new(false));
        let hold_abort_download = Arc::new(AtomicBool::new(false));
        let (abort_req_tx, abort_req_rx) = std::sync::mpsc::channel::<()>();
        let lib_attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let stop_s = Arc::clone(&stop_server);
        let hold_s = Arc::clone(&hold_abort_download);
        let lib_attempts_s = Arc::clone(&lib_attempts);
        let index_bytes_s = index_bytes;
        let component_bytes_s = component_bytes;
        let manifest_bytes_s = manifest_bytes;
        let java_bytes_s = java_bytes.clone();
        let javaw_bytes_s = javaw_bytes;
        let lib_bytes_s = lib_bytes.clone();
        let manifest_sha_s = manifest_sha;
        let java_sha_s = java_sha;
        let javaw_sha_s = javaw_sha;
        let lib_sha_s = lib_sha;
        let server = std::thread::spawn(move || {
            let mut handlers = Vec::new();
            while !stop_s.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let index_b = index_bytes_s.clone();
                        let comp_b = component_bytes_s.clone();
                        let man_b = manifest_bytes_s.clone();
                        let java_b = java_bytes_s.clone();
                        let javaw_b = javaw_bytes_s.clone();
                        let lib_b = lib_bytes_s.clone();
                        let man_sha = manifest_sha_s.clone();
                        let j_sha = java_sha_s.clone();
                        let jw_sha = javaw_sha_s.clone();
                        let l_sha = lib_sha_s.clone();
                        let hold = Arc::clone(&hold_s);
                        let stop = Arc::clone(&stop_s);
                        let lib_att = Arc::clone(&lib_attempts_s);
                        let abort_tx = abort_req_tx.clone();
                        handlers.push(std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let mut reader = BufReader::new(stream.try_clone().unwrap());
                            let mut req_line = String::new();
                            let _ = reader.read_line(&mut req_line);
                            let mut line = String::new();
                            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                                if line == "\r\n" || line == "\n" {
                                    break;
                                }
                                line.clear();
                            }
                            let path = req_line.split_whitespace().nth(1).unwrap_or("");
                            if hold.load(Ordering::Relaxed) && path.contains("/objects/") {
                                let _ = abort_tx.send(());
                                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                                while hold.load(Ordering::Relaxed)
                                    && !stop.load(Ordering::Relaxed)
                                    && std::time::Instant::now() < deadline
                                {
                                    std::thread::sleep(Duration::from_millis(10));
                                }
                            }
                            let body: Option<Vec<u8>> = if path == "/v1/net.minecraft.java/index.json" {
                                Some(index_b)
                            } else if path == "/v1/net.minecraft.java/java21.json" {
                                Some(comp_b)
                            } else if path == format!("/v1/packages/{man_sha}/manifest.json") {
                                Some(man_b)
                            } else if path == format!("/v1/objects/{j_sha}/java.exe") {
                                Some(java_b)
                            } else if path == format!("/v1/objects/{jw_sha}/javaw.exe") {
                                Some(javaw_b)
                            } else if path == format!("/v1/objects/{l_sha}/jvm.dll") {
                                // Fail initial pass + 2 automatic retries (= 3 attempts) so ask_retry=true prompts Retry!
                                if lib_att.fetch_add(1, Ordering::Relaxed) < 3 {
                                    None
                                } else {
                                    Some(lib_b)
                                }
                            } else {
                                Some(Vec::new())
                            };
                            match body {
                                Some(bytes) => {
                                    let _ = write!(
                                        stream,
                                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                        bytes.len()
                                    );
                                    let _ = stream.write_all(&bytes);
                                }
                                None => {
                                    let _ = stream.write_all(
                                        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                    );
                                }
                            }
                        }));
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            for h in handlers {
                let _ = h.join();
            }
        });

        let _env = EnvVarGuard::set("PRISM_META_URL", &meta_base);
        let _http_guard = http::test_config_guard();
        http::configure(http::HttpConfig {
            proxy_mode: http::ProxyMode::None,
            ..Default::default()
        });

        // 1. Concurrent run_download_job + progress phases + ask_retry=true healing
        let observed_statuses = Arc::new(Mutex::new(Vec::<String>::new()));
        let observed_details = Arc::new(Mutex::new(Vec::<String>::new()));
        let saw_multi_step = Arc::new(AtomicBool::new(false));
        let saw_retry_prompt = Arc::new(AtomicBool::new(false));

        let prog_holder: Arc<Mutex<Option<Arc<TaskProgress>>>> = Arc::new(Mutex::new(None));
        let statuses_c = Arc::clone(&observed_statuses);
        let details_c = Arc::clone(&observed_details);
        let multi_c = Arc::clone(&saw_multi_step);
        let retry_c = Arc::clone(&saw_retry_prompt);
        let holder_c = Arc::clone(&prog_holder);
        let progress = TaskProgress::new(
            "Please wait...",
            Arc::new(move || {
                let maybe = holder_c.lock().unwrap().as_ref().map(Arc::clone);
                if let Some(p) = maybe {
                    let snap = p.snapshot();
                    if !snap.status.is_empty() {
                        let mut st = statuses_c.lock().unwrap();
                        if st.last().map(String::as_str) != Some(snap.status.as_str()) {
                            st.push(snap.status.clone());
                        }
                    }
                    if !snap.details.is_empty() {
                        let mut dt = details_c.lock().unwrap();
                        if dt.last().map(String::as_str) != Some(snap.details.as_str()) {
                            dt.push(snap.details.clone());
                        }
                    }
                    if snap.is_multi_step {
                        multi_c.store(true, Ordering::Relaxed);
                    }
                    if let Some(prompt) = snap.retry_prompt {
                        assert_eq!(prompt.job_name, "Downloading Java");
                        assert_eq!(prompt.failed_requests.len(), 1);
                        retry_c.store(true, Ordering::Relaxed);
                        p.resolve_retry(RetryDecision::Retry);
                    }
                }
            }),
        );
        *prog_holder.lock().unwrap() = Some(Arc::clone(&progress));

        let install_root = tempfile::tempdir()?;
        let runtime = install_with_probe_and_progress(
            install_root.path(),
            21,
            progress.cancelled_flag(),
            4,
            |_| {},
            Some(&progress),
            |java_path| {
                assert_eq!(fs::read(java_path)?, java_bytes);
                Ok(JavaRuntime {
                    path: java_path.to_owned(),
                    version: "21.0.7".into(),
                    major_version: 21,
                    arch: "amd64".into(),
                    vendor: "Mojang".into(),
                })
            },
        )?;

        assert_eq!(
            runtime.path.canonicalize()?,
            install_root.path().join("java-runtime-delta").join(if cfg!(windows) {
                "bin/javaw.exe"
            } else {
                RuntimeSystem::current().java_path()
            })
                .canonicalize()?
        );
        assert_eq!(
            fs::read(install_root.path().join("java-runtime-delta/lib/jvm.dll"))?,
            lib_bytes
        );
        assert_eq!(fs::read_dir(install_root.path())?.count(), 1);
        assert!(saw_multi_step.load(Ordering::Relaxed));
        assert!(saw_retry_prompt.load(Ordering::Relaxed));

        let statuses = observed_statuses.lock().unwrap().clone();
        assert!(
            statuses.contains(&METADATA_STATUS.to_owned()),
            "missing phase 1 status in {statuses:?}"
        );
        assert!(
            statuses.contains(&"Downloading Java".to_owned()),
            "missing phase 2 status in {statuses:?}"
        );
        assert!(
            statuses.contains(&"Verifying Java installation...".to_owned()),
            "missing phase 3 status in {statuses:?}"
        );
        let details = observed_details.lock().unwrap().clone();
        assert!(
            details.iter().any(|d| d == "3 out of 3 complete"),
            "missing completion counter in {details:?}"
        );
        let snap = progress.snapshot();
        assert!(
            snap.steps
                .iter()
                .any(|s| s.status.starts_with("Requesting http://")
                    && s.state == TaskStepState::Succeeded),
            "expected Requesting subtask rows, got {:?}",
            snap.steps
        );

        // 2. Abort mid-download via TaskProgress::abort() leaves zero partial directories
        hold_abort_download.store(true, Ordering::Relaxed);
        let abort_root = tempfile::tempdir()?;
        let abort_progress = TaskProgress::noop();
        let abort_p_clone = Arc::clone(&abort_progress);
        let abort_root_path = abort_root.path().to_path_buf();
        let worker = std::thread::spawn(move || {
            install_with_probe_and_progress(
                &abort_root_path,
                21,
                abort_p_clone.cancelled_flag(),
                2,
                |_| {},
                Some(&abort_p_clone),
                |_| panic!("Must not verify aborted Java installation"),
            )
        });
        abort_req_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .context("timed out waiting for Java object download")?;
        abort_progress.abort();
        hold_abort_download.store(false, Ordering::Relaxed);
        let abort_err = worker.join().unwrap().unwrap_err();
        assert!(
            format!("{abort_err:#}")
                .to_ascii_lowercase()
                .contains("cancel"),
            "expected cancellation error, got {abort_err:#}"
        );
        assert_eq!(fs::read_dir(abort_root.path())?.count(), 0);

        stop_server.store(true, Ordering::Relaxed);
        let _ = server.join();
        Ok(())
    }

    const FIXTURE_LZMA: &[u8] = &[
        0x5d, 0x00, 0x00, 0x04, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x39,
        0x9e, 0x4a, 0x01, 0x01, 0xfc, 0xa2, 0xfc, 0xd4, 0x1c, 0x36, 0x3d, 0xd4, 0x65, 0x34, 0x1f,
        0x78, 0x4c, 0xa2, 0xc3, 0x9c, 0x62, 0x78, 0xe1, 0x11, 0x77, 0xff, 0xff, 0xb6, 0xa6, 0x00,
        0x00,
    ];

    struct FailingDnsResolver {
        message: &'static str,
    }

    impl reqwest::dns::Resolve for FailingDnsResolver {
        fn resolve(&self, _name: reqwest::dns::Name) -> reqwest::dns::Resolving {
            let msg = self.message;
            Box::pin(async move {
                Err(Box::new(io::Error::other(msg)) as Box<dyn std::error::Error + Send + Sync>)
            })
        }
    }

    struct MockHttpServer {
        addr: std::net::SocketAddr,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MockHttpServer {
        fn start(
            respond: impl Fn(&str) -> (String, Vec<u8>) + Send + Sync + 'static,
        ) -> Result<Self> {
            use std::io::BufRead;
            use std::net::TcpListener;

            let listener = TcpListener::bind("127.0.0.1:0")?;
            listener.set_nonblocking(true)?;
            let addr = listener.local_addr()?;
            let stop = Arc::new(AtomicBool::new(false));
            let stop_s = Arc::clone(&stop);
            let respond = Arc::new(respond);
            let handle = std::thread::spawn(move || {
                while !stop_s.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let mut reader = BufReader::new(stream.try_clone().unwrap());
                            let mut req_line = String::new();
                            let _ = reader.read_line(&mut req_line);
                            let mut line = String::new();
                            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                                if line == "\r\n" || line == "\n" {
                                    break;
                                }
                                line.clear();
                            }
                            let path = req_line.split_whitespace().nth(1).unwrap_or("");
                            let (head, body) = respond(path);
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(&body);
                            let _ = stream.flush();
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Ok(Self {
                addr,
                stop,
                handle: Some(handle),
            })
        }
    }

    impl Drop for MockHttpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn sha1_hex(bytes: &[u8]) -> String {
        format!("{:x}", Sha1::digest(bytes))
    }

    fn make_manifest_download(url: &str, bytes: &[u8]) -> Result<ManifestDownload> {
        Ok(ManifestDownload {
            url: reqwest::Url::parse(url)?,
            sha1: sha1_hex(bytes),
            size: bytes.len() as u64,
        })
    }

    fn progress_with_status_log() -> (Arc<TaskProgress>, Arc<Mutex<Vec<String>>>, Arc<AtomicBool>) {
        let statuses = Arc::new(Mutex::new(Vec::<String>::new()));
        let saw_retry_prompt = Arc::new(AtomicBool::new(false));
        let holder: Arc<Mutex<Option<Arc<TaskProgress>>>> = Arc::new(Mutex::new(None));

        let statuses_cb = Arc::clone(&statuses);
        let retry_cb = Arc::clone(&saw_retry_prompt);
        let holder_cb = Arc::clone(&holder);
        let progress = TaskProgress::new(
            "Please wait...",
            Arc::new(move || {
                let maybe = holder_cb.lock().unwrap().as_ref().map(Arc::clone);
                if let Some(p) = maybe {
                    let snap = p.snapshot();
                    let mut guard = statuses_cb.lock().unwrap();
                    for step in &snap.steps {
                        if !step.status.is_empty()
                            && guard.last().map(String::as_str) != Some(step.status.as_str())
                        {
                            guard.push(step.status.clone());
                        }
                    }
                    if snap.retry_prompt.is_some() {
                        retry_cb.store(true, Ordering::Relaxed);
                    }
                }
            }),
        );
        *holder.lock().unwrap() = Some(Arc::clone(&progress));
        (progress, statuses, saw_retry_prompt)
    }

    #[test]
    fn lzma_429_and_offline_errors_bypass_raw_fallback_and_drive_download_job() -> Result<()> {
        use std::sync::atomic::AtomicUsize;

        // 1. LZMA returns HTTP 429 with Retry-After: 1, then valid LZMA payload on retry.
        //    run_download_job handles the rate limit wait directly without touching raw.
        let lzma_hits = Arc::new(AtomicUsize::new(0));
        let raw_hits = Arc::new(AtomicUsize::new(0));
        let lzma_hits_s = Arc::clone(&lzma_hits);
        let raw_hits_s = Arc::clone(&raw_hits);
        let server = MockHttpServer::start(move |path| {
            if path.ends_with(".lzma") {
                if lzma_hits_s.fetch_add(1, Ordering::Relaxed) == 0 {
                    (
                        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                        Vec::new(),
                    )
                } else {
                    (
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            FIXTURE_LZMA.len()
                        ),
                        FIXTURE_LZMA.to_vec(),
                    )
                }
            } else {
                raw_hits_s.fetch_add(1, Ordering::Relaxed);
                (
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        FIXTURE.len()
                    ),
                    FIXTURE.to_vec(),
                )
            }
        })?;

        let lzma_sha = sha1_hex(FIXTURE_LZMA);
        let raw_sha = sha1_hex(FIXTURE);
        let file = ManifestFile {
            executable: false,
            path: "bin/java.exe".into(),
            raw: make_manifest_download(
                &format!("http://{}/v1/objects/{raw_sha}/java.exe", server.addr),
                FIXTURE,
            )?,
            lzma: Some(make_manifest_download(
                &format!("http://{}/v1/objects/{lzma_sha}/java.exe.lzma", server.addr),
                FIXTURE_LZMA,
            )?),
        };

        let client = http::direct_test_client(Duration::from_secs(5));
        let temp_stage = tempfile::tempdir()?;
        let (progress, observed_statuses, _) = progress_with_status_log();
        let staged: Mutex<Option<TempPath>> = Mutex::new(None);
        let items = [&file];

        http::run_download_job(
            &items,
            DownloadJobOptions {
                job_name: "Downloading Java",
                workers: 1,
                max_tries: 0,
                ask_retry: false,
            },
            Some(&progress),
            progress.cancelled_flag(),
            |f| Some(f.lzma.as_ref().unwrap_or(&f.raw).url.clone()),
            |&f, step, cancel| {
                let temp = transfer_file_to_temp(
                    &client,
                    temp_stage.path(),
                    f,
                    Some(step),
                    cancel,
                    Some(&progress),
                )?;
                *staged.lock().unwrap() = Some(temp);
                Ok(())
            },
        )?;

        assert_eq!(lzma_hits.load(Ordering::Relaxed), 2);
        assert_eq!(raw_hits.load(Ordering::Relaxed), 0);
        let temp = staged
            .into_inner()
            .unwrap()
            .context("missing staged file")?;
        assert_eq!(fs::read(&temp)?, FIXTURE);
        let statuses = observed_statuses.lock().unwrap().clone();
        assert!(
            statuses
                .iter()
                .any(|s| s.contains("Rate Limited: Waiting 1 second")),
            "expected 429 rate-limit wait status on LZMA retry, got {statuses:?}"
        );

        // 2. LZMA fails with an offline DNS error; transfer_file_to_temp returns immediately
        //    without falling back to the reachable loopback raw URL, and run_download_job
        //    suppresses the interactive Retry prompt via all_network_offline.
        let offline_client = http::direct_test_client_builder(Duration::from_secs(5))
            .dns_resolver(Arc::new(FailingDnsResolver {
                message: "failed to lookup address information: Temporary failure in name resolution",
            }))
            .build()?;
        let offline_file = ManifestFile {
            executable: false,
            path: "bin/java.exe".into(),
            raw: make_manifest_download(
                &format!("http://{}/v1/objects/{raw_sha}/java.exe", server.addr),
                FIXTURE,
            )?,
            lzma: Some(make_manifest_download(
                &format!("http://offline.invalid/v1/objects/{lzma_sha}/java.exe.lzma"),
                FIXTURE_LZMA,
            )?),
        };

        let direct_err = transfer_file_to_temp(
            &offline_client,
            temp_stage.path(),
            &offline_file,
            None,
            &AtomicBool::new(false),
            None,
        )
        .unwrap_err();
        assert!(direct_err.is_network_offline);
        assert_eq!(raw_hits.load(Ordering::Relaxed), 0);

        let (offline_progress, _, saw_retry_prompt) = progress_with_status_log();
        let offline_items = [&offline_file];
        let offline_job_err = http::run_download_job(
            &offline_items,
            DownloadJobOptions {
                job_name: "Downloading Java",
                workers: 1,
                max_tries: 0,
                ask_retry: true,
            },
            Some(&offline_progress),
            offline_progress.cancelled_flag(),
            |f| Some(f.lzma.as_ref().unwrap_or(&f.raw).url.clone()),
            |&f, step, cancel| {
                let _ = transfer_file_to_temp(
                    &offline_client,
                    temp_stage.path(),
                    f,
                    Some(step),
                    cancel,
                    Some(&offline_progress),
                )?;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(
            !saw_retry_prompt.load(Ordering::Relaxed)
                && offline_progress.snapshot().retry_prompt.is_none(),
            "expected Retry prompt suppression when LZMA fails offline"
        );
        assert_eq!(raw_hits.load(Ordering::Relaxed), 0);
        assert!(
            offline_job_err
                .to_string()
                .contains("Temporary failure in name resolution"),
            "got {offline_job_err:#}"
        );

        Ok(())
    }

    #[test]
    fn lzma_fallback_to_raw_preserves_http_404_429_and_offline_metadata() -> Result<()> {
        use std::sync::atomic::{AtomicU8, AtomicUsize};

        // Modes:
        // 0: lzma -> 500, raw -> 404 (verifies 404 metadata + skip auto-retry)
        // 1: lzma -> corrupt LZMA bytes (200 OK), raw -> 429 Retry-After: 1 once then 200 OK
        // 2: lzma -> 500, raw -> offline.invalid (verifies is_network_offline preservation)
        let mode = Arc::new(AtomicU8::new(0));
        let lzma_hits = Arc::new(AtomicUsize::new(0));
        let raw_hits = Arc::new(AtomicUsize::new(0));
        let corrupt_lzma = b"corrupt-lzma-stream".to_vec();

        let mode_s = Arc::clone(&mode);
        let lzma_hits_s = Arc::clone(&lzma_hits);
        let raw_hits_s = Arc::clone(&raw_hits);
        let corrupt_s = corrupt_lzma.clone();
        let server = MockHttpServer::start(move |path| match mode_s.load(Ordering::Relaxed) {
            0 => {
                if path.ends_with(".lzma") {
                    lzma_hits_s.fetch_add(1, Ordering::Relaxed);
                    (
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                        Vec::new(),
                    )
                } else {
                    raw_hits_s.fetch_add(1, Ordering::Relaxed);
                    (
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned(),
                        Vec::new(),
                    )
                }
            }
            1 => {
                if path.ends_with(".lzma") {
                    lzma_hits_s.fetch_add(1, Ordering::Relaxed);
                    (
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            corrupt_s.len()
                        ),
                        corrupt_s.clone(),
                    )
                } else if raw_hits_s.fetch_add(1, Ordering::Relaxed) == 0 {
                    (
                        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                        Vec::new(),
                    )
                } else {
                    (
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            FIXTURE.len()
                        ),
                        FIXTURE.to_vec(),
                    )
                }
            }
            _ => {
                lzma_hits_s.fetch_add(1, Ordering::Relaxed);
                (
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                    Vec::new(),
                )
            }
        })?;

        let client = http::direct_test_client(Duration::from_secs(5));
        let temp_stage = tempfile::tempdir()?;
        let raw_sha = sha1_hex(FIXTURE);
        let corrupt_sha = sha1_hex(&corrupt_lzma);

        // Part A: lzma 500 -> raw 404 preserves http_status == Some(404) and skips auto-retry.
        let file_404 = ManifestFile {
            executable: false,
            path: "bin/java.exe".into(),
            raw: make_manifest_download(
                &format!("http://{}/v1/objects/{raw_sha}/java.exe", server.addr),
                FIXTURE,
            )?,
            lzma: Some(make_manifest_download(
                &format!(
                    "http://{}/v1/objects/{corrupt_sha}/java.exe.lzma",
                    server.addr
                ),
                &corrupt_lzma,
            )?),
        };

        let err_404 = transfer_file_to_temp(
            &client,
            temp_stage.path(),
            &file_404,
            None,
            &AtomicBool::new(false),
            None,
        )
        .unwrap_err();
        assert_eq!(err_404.http_status, Some(404));
        assert_eq!(err_404.retry_after_secs, None);
        assert!(!err_404.is_network_offline);
        assert_eq!(err_404.url_for_display, file_404.raw.url.as_str());
        assert!(
            err_404
                .message
                .contains("Fetch raw Java file after its compressed download failed")
                && err_404.message.contains("HTTP 500")
                && err_404.message.contains("HTTP 404"),
            "unexpected 404 fallback message: {:?}",
            err_404.message
        );

        lzma_hits.store(0, Ordering::Relaxed);
        raw_hits.store(0, Ordering::Relaxed);
        let prog_404 = TaskProgress::noop();
        let items_404 = [&file_404];
        let job_404_err = http::run_download_job(
            &items_404,
            DownloadJobOptions {
                job_name: "Downloading Java",
                workers: 1,
                max_tries: 2,
                ask_retry: false,
            },
            Some(&prog_404),
            prog_404.cancelled_flag(),
            |f| Some(f.lzma.as_ref().unwrap_or(&f.raw).url.clone()),
            |&f, step, cancel| {
                let _ = transfer_file_to_temp(
                    &client,
                    temp_stage.path(),
                    f,
                    Some(step),
                    cancel,
                    Some(&prog_404),
                )?;
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(lzma_hits.load(Ordering::Relaxed), 1);
        assert_eq!(raw_hits.load(Ordering::Relaxed), 1);
        assert!(
            job_404_err.to_string().contains("404"),
            "got {job_404_err:#}"
        );

        // Part B: corrupt lzma -> raw 429 Retry-After: 1 preserves 429 metadata and backs off in run_download_job.
        mode.store(1, Ordering::Relaxed);
        lzma_hits.store(0, Ordering::Relaxed);
        raw_hits.store(0, Ordering::Relaxed);
        let direct_429 = transfer_file_to_temp(
            &client,
            temp_stage.path(),
            &file_404,
            None,
            &AtomicBool::new(false),
            None,
        )
        .unwrap_err();
        assert_eq!(direct_429.http_status, Some(429));
        assert_eq!(direct_429.retry_after_secs, Some(1));
        assert_eq!(direct_429.url_for_display, file_404.raw.url.as_str());
        assert!(
            direct_429
                .message
                .contains("Fetch raw Java file after its compressed download failed")
                && direct_429.message.contains("HTTP 429"),
            "unexpected 429 fallback message: {:?}",
            direct_429.message
        );

        lzma_hits.store(0, Ordering::Relaxed);
        raw_hits.store(0, Ordering::Relaxed);
        let (prog_429, observed_statuses, _) = progress_with_status_log();
        let staged_429: Mutex<Option<TempPath>> = Mutex::new(None);
        http::run_download_job(
            &items_404,
            DownloadJobOptions {
                job_name: "Downloading Java",
                workers: 1,
                max_tries: 0,
                ask_retry: false,
            },
            Some(&prog_429),
            prog_429.cancelled_flag(),
            |f| Some(f.lzma.as_ref().unwrap_or(&f.raw).url.clone()),
            |&f, step, cancel| {
                let temp = transfer_file_to_temp(
                    &client,
                    temp_stage.path(),
                    f,
                    Some(step),
                    cancel,
                    Some(&prog_429),
                )?;
                *staged_429.lock().unwrap() = Some(temp);
                Ok(())
            },
        )?;
        assert_eq!(lzma_hits.load(Ordering::Relaxed), 2);
        assert_eq!(raw_hits.load(Ordering::Relaxed), 2);
        let temp_429 = staged_429
            .into_inner()
            .unwrap()
            .context("missing staged raw fallback file")?;
        assert_eq!(fs::read(&temp_429)?, FIXTURE);
        let statuses = observed_statuses.lock().unwrap().clone();
        assert!(
            statuses
                .iter()
                .any(|s| s.contains("Rate Limited: Waiting 1 second")),
            "expected 429 rate-limit wait status after raw fallback, got {statuses:?}"
        );

        // Part C: lzma 500 -> raw offline DNS preserves is_network_offline and suppresses Retry prompt.
        mode.store(2, Ordering::Relaxed);
        lzma_hits.store(0, Ordering::Relaxed);
        let offline_client = http::direct_test_client_builder(Duration::from_secs(5))
            .dns_resolver(Arc::new(FailingDnsResolver {
                message: "failed to lookup address information: Temporary failure in name resolution",
            }))
            .build()?;
        let file_raw_offline = ManifestFile {
            executable: false,
            path: "bin/java.exe".into(),
            raw: make_manifest_download(
                &format!("http://offline.invalid/v1/objects/{raw_sha}/java.exe"),
                FIXTURE,
            )?,
            lzma: Some(make_manifest_download(
                &format!(
                    "http://{}/v1/objects/{corrupt_sha}/java.exe.lzma",
                    server.addr
                ),
                &corrupt_lzma,
            )?),
        };
        let (prog_offline, _, saw_retry_prompt) = progress_with_status_log();
        let offline_items = [&file_raw_offline];
        let offline_err = http::run_download_job(
            &offline_items,
            DownloadJobOptions {
                job_name: "Downloading Java",
                workers: 1,
                max_tries: 0,
                ask_retry: true,
            },
            Some(&prog_offline),
            prog_offline.cancelled_flag(),
            |f| Some(f.lzma.as_ref().unwrap_or(&f.raw).url.clone()),
            |&f, step, cancel| {
                let _ = transfer_file_to_temp(
                    &offline_client,
                    temp_stage.path(),
                    f,
                    Some(step),
                    cancel,
                    Some(&prog_offline),
                )?;
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(lzma_hits.load(Ordering::Relaxed), 1);
        assert!(
            !saw_retry_prompt.load(Ordering::Relaxed)
                && prog_offline.snapshot().retry_prompt.is_none(),
            "expected Retry prompt suppression when raw fallback fails offline"
        );
        assert!(
            offline_err
                .to_string()
                .contains("Temporary failure in name resolution"),
            "got {offline_err:#}"
        );

        Ok(())
    }
}
