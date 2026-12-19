//! Validation and installation support for Developer ID signed macOS bundles.
use anyhow::{Context, Result, ensure};
use std::path::Path;

const MAX_EXPANDED: u64 = 1024 * 1024 * 1024;
const MAX_FILES: usize = 20_000;
const BUNDLE_ID: &str = "local.prism-rust.launcher";

pub(super) fn bundle_root(executable: &Path) -> Option<&Path> {
    executable.ancestors().skip(1).find_map(|directory| {
        if directory.file_name().is_some_and(|name| name == "MacOS") {
            let contents = directory.parent()?;
            let bundle = contents.parent()?;
            if contents.file_name().is_some_and(|name| name == "Contents")
                && bundle
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            {
                return Some(bundle);
            }
        }
        None
    })
}

/// Validate the complete ZIP directory before letting macOS ditto restore
/// the files and AppleDouble metadata (including stapled ticket metadata).
pub(super) fn inspect_bundle_archive(file: &mut std::fs::File) -> Result<String> {
    use std::{collections::HashSet, io::Seek};
    file.rewind()?;
    let mut archive = zip::ZipArchive::new(file).context("Open macOS bundle update ZIP")?;
    ensure!(
        (1..=MAX_FILES).contains(&archive.len()),
        "Invalid bundle ZIP entry count"
    );
    archive
        .validate_header_consistency()
        .context("Inconsistent bundle ZIP headers")?;
    let mut paths = HashSet::new();
    let mut root = None::<String>;
    let mut total = 0_u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let raw = entry.name()?;
        let name = raw.trim_end_matches('/');
        ensure!(
            !name.is_empty()
                && !name.contains(['\\', ':', '\0'])
                && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
                && entry.enclosed_name().is_some(),
            "Unsafe path in bundle ZIP"
        );
        let kind = entry.unix_mode().unwrap_or(0) & 0o170000;
        ensure!(
            matches!(kind, 0 | 0o100000 | 0o040000) && !entry.is_symlink(),
            "Special file in bundle ZIP"
        );
        total = total
            .checked_add(entry.size())
            .context("Bundle ZIP size overflow")?;
        ensure!(total <= MAX_EXPANDED, "Expanded bundle ZIP is too large");
        ensure!(
            paths.insert(name.to_lowercase()),
            "Duplicate bundle ZIP path"
        );
        let first = name.split('/').next().context("Missing bundle path")?;
        if first == "__MACOSX" {
            // ditto stores AppleDouble sidecars under this directory.
            ensure!(
                name.split('/').all(|part| part
                    .strip_prefix("._")
                    .is_none_or(|target| !matches!(target, "" | "." | ".."))),
                "Unsafe AppleDouble sidecar name"
            );
            continue;
        }
        ensure!(
            first.ends_with(".app"),
            "Bundle ZIP must contain a single application"
        );
        if let Some(expected) = &root {
            ensure!(
                expected == first,
                "Bundle ZIP contains multiple applications"
            );
        } else {
            root = Some(first.to_owned());
        }
    }
    let root = root.context("Bundle ZIP has no application")?;
    let prefix = root.to_lowercase();
    ensure!(
        paths.contains(&format!("{prefix}/contents/info.plist"))
            && paths.contains(&format!("{prefix}/contents/macos/prism-rust")),
        "Bundle ZIP is missing the launcher executable or Info.plist"
    );
    // An AppleDouble entry must describe the same application (root-level
    // ._APP is permitted) and may not introduce a second top-level payload.
    for path in paths
        .iter()
        .filter_map(|path| path.strip_prefix("__macosx/"))
    {
        let first = path.split('/').next().unwrap_or_default();
        ensure!(
            first == prefix || first == format!("._{prefix}"),
            "Unexpected AppleDouble path in bundle ZIP"
        );
    }
    Ok(root)
}

fn developer_requirement(team: &str) -> Result<String> {
    ensure!(
        team.len() == 10
            && team
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()),
        "The installed app has no valid Developer ID team"
    );
    Ok(format!(
        "identifier \"{BUNDLE_ID}\" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{team}\""
    ))
}

#[cfg(target_os = "macos")]
pub(super) struct BundleTrust {
    requirement: String,
}

#[cfg(target_os = "macos")]
fn checked_command(
    mut command: std::process::Command,
    purpose: &str,
) -> Result<std::process::Output> {
    let output = command
        .env("LC_ALL", "C")
        .output()
        .with_context(|| purpose.to_owned())?;
    ensure!(
        output.status.success(),
        "{purpose}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output)
}

#[cfg(target_os = "macos")]
impl BundleTrust {
    pub(super) fn from_installed(bundle: &Path) -> Result<Self> {
        use std::process::Command;
        let mut command = Command::new("/usr/bin/codesign");
        command.args(["--display", "--verbose=4"]).arg(bundle);
        let info = checked_command(command, "Read installed application signature")?;
        let info = String::from_utf8_lossy(&info.stderr);
        let team = info
            .lines()
            .find_map(|line| line.strip_prefix("TeamIdentifier="))
            .context("The installed app has no Developer ID signature")?;
        let trust = Self {
            requirement: developer_requirement(team)?,
        };
        trust.verify_signature(bundle)?;
        Ok(trust)
    }

    pub(super) fn verify_signature(&self, bundle: &Path) -> Result<()> {
        use std::process::Command;
        let mut command = Command::new("/usr/bin/codesign");
        command
            .args(["--verify", "--deep", "--strict", "--test-requirement"])
            .arg(&self.requirement)
            .arg(bundle);
        checked_command(command, "Verify application Developer ID signature")?;
        Ok(())
    }

    pub(super) fn stage(
        &self,
        parent: &Path,
        expected_version: &str,
        destination: &Path,
        download: impl FnOnce(&mut std::fs::File) -> Result<()>,
    ) -> Result<()> {
        use std::process::Command;
        let work = tempfile::Builder::new()
            .prefix(".prism-bundle-update-")
            .tempdir_in(parent)?;
        let mut archive = tempfile::NamedTempFile::new_in(work.path())?;
        download(archive.as_file_mut())?;
        archive.as_file().sync_all()?;
        let app = inspect_bundle_archive(archive.as_file_mut())?;
        let extracted = work.path().join("expanded");
        std::fs::create_dir(&extracted)?;
        let mut ditto = Command::new("/usr/bin/ditto");
        ditto.args(["-x", "-k"]).arg(archive.path()).arg(&extracted);
        checked_command(ditto, "Restore macOS application bundle and metadata")?;
        let bundle = extracted.join(app);
        let executable = bundle.join("Contents/MacOS/prism-rust");
        ensure!(
            bundle.is_dir() && executable.is_file(),
            "The extracted update does not contain a launcher"
        );
        self.verify_signature(&bundle)?;
        // Check the system's Gatekeeper assessment and require notarization,
        // in addition to verifying the current install's Developer ID team.
        let mut assessment = Command::new("/usr/sbin/spctl");
        assessment
            .args(["--assess", "--type", "execute", "--verbose=2"])
            .arg(&bundle);
        let assessment = checked_command(assessment, "Assess notarized application update")?;
        let output = format!(
            "{}\n{}",
            String::from_utf8_lossy(&assessment.stdout),
            String::from_utf8_lossy(&assessment.stderr)
        );
        ensure!(
            output
                .lines()
                .any(|line| line.trim() == "source=Notarized Developer ID"),
            "The application update is not notarized"
        );
        let mut version = Command::new(executable);
        version.arg("--version");
        let version = checked_command(version, "Check signed update version")?;
        ensure!(
            String::from_utf8_lossy(&version.stdout)
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().last())
                == Some(expected_version),
            "Signed bundle version does not match the selected release"
        );
        ensure!(
            !destination.try_exists()?,
            "Bundle staging path already exists"
        );
        std::fs::rename(bundle, destination).context("Stage verified macOS application bundle")?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(super) fn exchange(left: &Path, right: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let left = CString::new(left.as_os_str().as_bytes())?;
    let right = CString::new(right.as_os_str().as_bytes())?;
    // A single filesystem operation replaces the installed directory while
    // preserving the original at the other path, even if the process stops.
    let result = unsafe { libc::renamex_np(left.as_ptr(), right.as_ptr(), libc::RENAME_SWAP) };
    if result != 0 {
        return Err(std::io::Error::last_os_error())
            .context("Atomically exchange macOS application bundles");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};

    fn archive(entries: &[(&str, &[u8])]) -> Result<tempfile::NamedTempFile> {
        let mut file = tempfile::NamedTempFile::new()?;
        {
            let mut zip = zip::ZipWriter::new(file.as_file_mut());
            for (name, bytes) in entries {
                zip.start_file(*name, zip::write::SimpleFileOptions::default())?;
                zip.write_all(bytes)?;
            }
            zip.finish()?;
        }
        Ok(file)
    }

    #[test]
    fn signed_bundle_archive_shape_and_team_requirement() -> Result<()> {
        let mut good = archive(&[
            ("Prism Launcher (Rust).app/Contents/Info.plist", b"plist"),
            (
                "Prism Launcher (Rust).app/Contents/MacOS/prism-rust",
                b"binary",
            ),
            (
                "__MACOSX/Prism Launcher (Rust).app/Contents/._Info.plist",
                b"metadata",
            ),
        ])?;
        assert_eq!(
            inspect_bundle_archive(good.as_file_mut())?,
            "Prism Launcher (Rust).app"
        );
        assert!(
            developer_requirement("A1B2C3D4E5")?
                .contains("certificate leaf[subject.OU] = \"A1B2C3D4E5\"")
        );
        assert!(developer_requirement("adhoc").is_err());
        for extra in [
            "../evil",
            "/tmp/file",
            "Other.app/Contents/Info.plist",
            "Prism Launcher (Rust).app/Contents/../evil",
            "__MACOSX/other/._x",
        ] {
            let mut bad = archive(&[
                ("Prism Launcher (Rust).app/Contents/Info.plist", b"plist"),
                (
                    "Prism Launcher (Rust).app/Contents/MacOS/prism-rust",
                    b"binary",
                ),
                (extra, b"bad"),
            ])?;
            assert!(
                inspect_bundle_archive(bad.as_file_mut()).is_err(),
                "{extra}"
            );
        }
        Ok(())
    }

    #[test]
    fn rejects_bundle_with_mismatched_local_file_name() -> Result<()> {
        let mut file = archive(&[
            ("Launcher.app/Contents/Info.plist", b"plist"),
            ("Launcher.app/Contents/MacOS/prism-rust", b"binary"),
        ])?;
        // Change the local entry name while leaving the central directory intact.
        file.seek(SeekFrom::Start(30))?;
        file.write_all(b"X")?;
        let error = inspect_bundle_archive(file.as_file_mut()).unwrap_err();
        assert!(error.to_string().contains("Inconsistent bundle ZIP headers"));
        Ok(())
    }
}
