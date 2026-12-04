//! Installed Mojang Java runtimes backed by verified Windows x64 manifests.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, ensure};
use lzma_rust2::LzmaReader;
use reqwest::blocking::Client;
use reqwest::redirect::Policy;

use crate::java_detector::{JavaRuntime, launch_java_properties};
use crate::minecraft::{copy_hash, verified_download};
use crate::system::http::{self, DynamicClientCache};

mod catalog;
mod manifest;

use manifest::{ManifestDownload, ManifestFile, ManifestPlan};

pub(crate) const SUPPORTED_MAJORS: [u32; 5] = [8, 16, 17, 21, 25];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InstallProgress {
    ReadingMetadata,
    Downloading { completed: usize, total: usize },
    Verifying,
}

pub(crate) fn install(
    managed_root: &Path,
    major: u32,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
) -> Result<JavaRuntime> {
    install_runtime(managed_root, major, None, cancelled, workers, notify)
}

pub(crate) fn install_for_launch(
    managed_root: &Path,
    major: u32,
    component: Option<&str>,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
) -> Result<JavaRuntime> {
    check_cancelled(cancelled)?;
    check_major(major)?;
    ensure!(
        component.is_none_or(catalog::valid_runtime_name),
        "Invalid Mojang Java component name"
    );
    let find_installed = || {
        find_installed_runtime(managed_root, component, cancelled, |java| {
            probe_runtime(java, major, cancelled)
        })
    };
    if let Some(runtime) = find_installed()? {
        return Ok(runtime);
    }
    let installed = install_runtime(managed_root, major, component, cancelled, workers, notify);
    // A settings install or another launcher can publish the runtime while
    // this launch prepares its own copy.
    if installed.is_err()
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
        check_cancelled(cancelled)?;
        let bin = runtime_dir.join("bin");
        let java = bin.join("java.exe");
        if !fs::symlink_metadata(&runtime_dir).is_ok_and(|meta| meta.is_dir())
            || !fs::symlink_metadata(&bin).is_ok_and(|meta| meta.is_dir())
            || !fs::symlink_metadata(&java).is_ok_and(|meta| meta.is_file())
        {
            continue;
        }
        let result = probe(&java);
        check_cancelled(cancelled)?;
        if let Ok(mut runtime) = result {
            let javaw = bin.join("javaw.exe");
            if fs::symlink_metadata(&javaw).is_ok_and(|meta| meta.is_file()) {
                runtime.path = javaw;
            }
            return Ok(Some(runtime));
        }
        if component.is_some() {
            return result
                .map(Some)
                .with_context(|| format!("Verify installed Java at {}", runtime_dir.display()));
        }
    }
    check_cancelled(cancelled)?;
    Ok(None)
}

fn check_major(major: u32) -> Result<()> {
    ensure!(
        SUPPORTED_MAJORS.contains(&major),
        "Managed Java {major} is unsupported on Windows x64"
    );
    Ok(())
}

fn probe_runtime(java: &Path, major: u32, cancelled: &AtomicBool) -> Result<JavaRuntime> {
    let properties = launch_java_properties(java, cancelled).context("Check Java runtime")?;
    ensure!(
        properties.major_version == major
            && matches!(properties.arch.as_str(), "amd64" | "x86_64")
            && properties.bits == Some(64),
        "Runtime does not report Java {major} for Windows x64"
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
) -> Result<JavaRuntime> {
    check_cancelled(cancelled)?;
    check_major(major)?;
    notify(InstallProgress::ReadingMetadata);
    let release = catalog::discover(major, component, cancelled)?;
    let body = catalog::read_manifest(&release, cancelled)?;
    let plan = manifest::parse_windows_manifest(&body)?;
    static CLIENT: DynamicClientCache = DynamicClientCache::new();
    let client = CLIENT.get_or_init(|| {
        http::client_builder(http::configured_timeout())?
            .https_only(true)
            .redirect(Policy::custom(|attempt| {
                attempt.error("Unexpected managed Java download redirect")
            }))
            .build()
            .context("Connect to Mojang runtime downloads")
    })?;

    install_plan(
        &managed_root.join(&release.name),
        plan,
        cancelled,
        workers,
        notify,
        |file, destination| transfer_file(&client, file, destination, cancelled),
        |java| probe_runtime(java, release.major, cancelled).context("Verify staged Java runtime"),
    )
    .with_context(|| {
        format!(
            "Install managed Java {} ({})",
            release.major, release.version
        )
    })
}

fn transfer_file(
    client: &Client,
    file: &ManifestFile,
    destination: &Path,
    cancelled: &AtomicBool,
) -> Result<()> {
    let download = |variant: &ManifestDownload, path: &Path| {
        verified_download(
            client,
            variant.url.as_str(),
            &variant.sha1,
            Some(variant.size),
            variant.size,
            path,
            cancelled,
        )
    };
    if let Some(lzma) = &file.lzma {
        let parent = destination
            .parent()
            .context("Missing Java file directory")?;
        let compressed_result = (|| {
            let work = tempfile::tempdir_in(parent)?;
            let compressed = work.path().join("download.lzma");
            download(lzma, &compressed)?;
            let mut output = tempfile::NamedTempFile::new_in(parent)?;
            decompress_runtime_file(
                BufReader::new(File::open(compressed)?),
                &mut output,
                &file.raw,
                cancelled,
            )?;
            check_cancelled(cancelled)?;
            output.persist(destination)?;
            Ok::<_, anyhow::Error>(())
        })();
        match compressed_result {
            Ok(()) => return Ok(()),
            Err(error) => {
                check_cancelled(cancelled)?;
                return download(&file.raw, destination).with_context(|| {
                    format!("Fetch raw Java file after its compressed download failed: {error:#}")
                });
            }
        }
    }
    download(&file.raw, destination)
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

fn install_plan(
    destination: &Path,
    mut plan: ManifestPlan,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(InstallProgress),
    transfer: impl Fn(&ManifestFile, &Path) -> Result<()> + Sync,
    probe: impl FnOnce(&Path) -> Result<JavaRuntime>,
) -> Result<JavaRuntime> {
    check_cancelled(cancelled)?;
    ensure!(
        plan.total_bytes > 0,
        "Managed Java manifest contains no runtime bytes"
    );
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

    let staging = tempfile::Builder::new()
        .prefix(".prism-java-")
        .tempdir_in(&root)?;
    // Discovery visits children of the managed directory. Keep the runtime
    // one level below the temporary directory until publication.
    let payload = staging.path().join("payload");
    fs::create_dir(&payload)?;
    for directory in plan.directories {
        check_cancelled(cancelled)?;
        fs::create_dir_all(payload.join(directory))?;
    }
    let total = plan.files.len();
    notify(InstallProgress::Downloading {
        completed: 0,
        total,
    });
    plan.files.sort_unstable_by_key(|file| {
        std::cmp::Reverse(file.lzma.as_ref().unwrap_or(&file.raw).size)
    });
    http::download_batch(
        &plan.files,
        workers,
        |file| {
            check_cancelled(cancelled)?;
            transfer(file, &payload.join(&file.path))
                .with_context(|| format!("Download Java file {}", file.path.display()))
        },
        |completed| notify(InstallProgress::Downloading { completed, total }),
    )?;
    check_cancelled(cancelled)?;
    notify(InstallProgress::Verifying);
    let mut runtime = probe(&payload.join("bin").join("java.exe"))?;
    let executable = if payload.join("bin").join("javaw.exe").is_file() {
        "javaw.exe"
    } else {
        "java.exe"
    };
    check_cancelled(cancelled)?;
    publish(&payload, &destination).context("Publish managed Java runtime")?;
    runtime.path = destination.join("bin").join(executable);
    Ok(runtime)
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<()> {
    ensure!(
        !cancelled.load(Ordering::Relaxed),
        "Java installation cancelled"
    );
    Ok(())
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

#[cfg(all(test, not(windows)))]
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
            (19, "java-runtime-gamma", "unsupported"),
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
        let directory = root.path().join("java-runtime-delta/bin");
        fs::create_dir_all(&directory)?;
        fs::write(directory.join("java.exe"), FIXTURE)?;
        fs::write(directory.join("javaw.exe"), FIXTURE)?;
        let other = root.path().join(".prism-java-unpublished/bin");
        fs::create_dir_all(&other)?;
        fs::write(
            other.join("java.exe"),
            b"Do not probe the staging directory",
        )?;

        for component in [Some("java-runtime-delta"), None] {
            let runtime =
                find_installed_runtime(root.path(), component, &cancelled, probe_fixture)?
                    .context("Expected the installed runtime")?;
            assert_eq!(runtime.path, directory.join("javaw.exe"));
        }
        assert!(
            find_installed_runtime(
                root.path(),
                Some("java-runtime-gamma"),
                &cancelled,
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
            SUPPORTED_MAJORS.contains(&major),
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
}
