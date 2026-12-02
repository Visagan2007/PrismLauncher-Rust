//! Installed Mojang Java runtimes backed by verified Windows x64 manifests.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, ensure};
use reqwest::redirect::Policy;

use crate::java_detector::{JavaRuntime, launch_java_properties};
use crate::minecraft::verified_download;
use crate::system::http::{self, DynamicClientCache};

mod catalog;
mod manifest;

use manifest::{ManifestFile, ManifestPlan};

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
    notify: impl Fn(InstallProgress),
) -> Result<JavaRuntime> {
    install_runtime(managed_root, major, None, cancelled, notify)
}

pub(crate) fn install_for_component(
    managed_root: &Path,
    major: u32,
    component: &str,
    cancelled: &AtomicBool,
    notify: impl Fn(InstallProgress),
) -> Result<JavaRuntime> {
    install_runtime(managed_root, major, Some(component), cancelled, notify)
}

fn install_runtime(
    managed_root: &Path,
    major: u32,
    component: Option<&str>,
    cancelled: &AtomicBool,
    notify: impl Fn(InstallProgress),
) -> Result<JavaRuntime> {
    check_cancelled(cancelled)?;
    ensure!(
        SUPPORTED_MAJORS.contains(&major),
        "Managed Java {major} is unsupported on Windows x64"
    );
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
        notify,
        |file, destination| {
            verified_download(
                &client,
                file.url.as_str(),
                &file.sha1,
                Some(file.size),
                file.size,
                destination,
                cancelled,
            )
        },
        |java| {
            let props =
                launch_java_properties(java, cancelled).context("Verify staged Java runtime")?;
            ensure!(
                props.major_version == release.major
                    && matches!(props.arch.as_str(), "amd64" | "x86_64")
                    && props.bits == Some(64),
                "Staged runtime does not report Java {} for Windows x64",
                release.major
            );
            Ok(JavaRuntime {
                path: java.to_owned(),
                version: props.version,
                major_version: props.major_version,
                vendor: props.vendor,
                arch: props.arch,
            })
        },
    )
    .with_context(|| {
        format!(
            "Install managed Java {} ({})",
            release.major, release.version
        )
    })
}

fn install_plan(
    destination: &Path,
    plan: ManifestPlan,
    cancelled: &AtomicBool,
    notify: impl Fn(InstallProgress),
    transfer: impl Fn(&ManifestFile, &Path) -> Result<()>,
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
    for (index, file) in plan.files.iter().enumerate() {
        check_cancelled(cancelled)?;
        let path = payload.join(&file.path);
        transfer(file, &path)
            .with_context(|| format!("Download Java file {}", file.path.display()))?;
        notify(InstallProgress::Downloading {
            completed: index + 1,
            total,
        });
    }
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
    use serde_json::json;
    use sha1::{Digest, Sha1};

    const FIXTURE: &[u8] = b"synthetic Java fixture";

    #[test]
    fn launch_install_rejects_unsupported_inputs_before_metadata_requests() -> Result<()> {
        let root = tempfile::tempdir()?;
        let cancelled = AtomicBool::new(false);
        for (major, component, message) in [
            (19, "java-runtime-gamma", "unsupported"),
            (17, "../java-runtime-gamma", "Invalid Mojang Java component"),
            (17, "Java-runtime-gamma", "Invalid Mojang Java component"),
        ] {
            let error = install_for_component(root.path(), major, component, &cancelled, |_| {})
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
        assert_eq!(file.size, FIXTURE.len() as u64);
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
    fn staged_runtime_is_published_only_after_probe() -> Result<()> {
        let root = tempfile::Builder::new().prefix("java fixture ").tempdir()?;
        let destination = root.path().join("fixture-java");
        let progress = std::cell::RefCell::new(Vec::new());
        let runtime = install_plan(
            &destination,
            manifest_plan()?,
            &AtomicBool::new(false),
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
        let runtime = install(root.path(), major, &AtomicBool::new(false), |phase| {
            if !matches!(phase, InstallProgress::Downloading { completed, .. } if completed % 50 != 0)
            {
                eprintln!("{phase:?}");
            }
        })?;
        assert_eq!(runtime.major_version, major);
        assert!(matches!(runtime.arch.as_str(), "amd64" | "x86_64"));
        assert!(runtime.path.is_file());
        assert!(runtime.path.starts_with(root.path().canonicalize()?));
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
        eprintln!("Installed Java {} ({})", runtime.version, runtime.arch);
        Ok(())
    }
}
