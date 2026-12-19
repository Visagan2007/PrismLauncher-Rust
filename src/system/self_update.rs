use std::ffi::OsString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

const STATE_FILE: &str = "updater-state.json";
const CLEANUP_POLL: Duration = Duration::from_millis(100);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct UpdaterState {
    pub last_check_epoch_secs: Option<i64>,
    pub skipped_tags: Vec<String>,
    pub allow_prereleases: bool,
    pub pending_result: Option<PendingUpdateResult>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct PendingUpdateResult {
    pub from_version: String,
    pub to_version: String,
    pub old_exe_path: PathBuf,
    pub succeeded: bool,
    pub error: Option<String>,
}

impl UpdaterState {
    pub(crate) fn load(root: &Path) -> Result<Self> {
        match fs::read(root.join(STATE_FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("Read updater state"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).context("Read updater state"),
        }
    }

    pub(crate) fn save(&self, root: &Path) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer_pretty(file.as_file_mut(), self)?;
        file.as_file().sync_all()?;
        file.persist(root.join(STATE_FILE))?;
        Ok(())
    }

    pub(crate) fn record_check(&mut self) {
        self.last_check_epoch_secs = Some(epoch_seconds());
    }

    pub(crate) fn set_skipped(&mut self, tag: &str, skip: bool) {
        self.skipped_tags.retain(|saved| saved != tag);
        if skip {
            self.skipped_tags.push(tag.to_owned());
        }
    }

    pub(crate) fn finish_startup(
        &mut self,
        root: &Path,
        exe: &Path,
        version: &str,
    ) -> Result<bool> {
        let target = installation_target(exe);
        let matches_exe = self.pending_result.as_ref().is_some_and(|result| {
            is_staging_sibling(&target, &result.old_exe_path)
                && result
                    .old_exe_path
                    .extension()
                    .is_some_and(|extension| extension == "old")
        });
        if !matches_exe
            || self.pending_result.as_ref().is_some_and(|result| {
                // Another process can still be running the previous release while
                // the replacement starts. The previous release cannot confirm it.
                result.succeeded && result.from_version == version && result.to_version != version
            })
        {
            return Ok(false);
        }
        let result = self.pending_result.take().expect("matching pending result");
        if let Err(error) = self.save(root) {
            self.pending_result = Some(result);
            return Err(error);
        }
        Ok(result.succeeded && result.to_version == version)
    }

    pub(crate) fn check_delay(
        &self,
        enabled: bool,
        interval_hours: u32,
        checked_this_run: bool,
        now: i64,
    ) -> Option<Duration> {
        if !enabled {
            return None;
        }
        if !checked_this_run {
            return Some(Duration::ZERO);
        }
        if interval_hours == 0 {
            return None;
        }
        let interval = u64::from(interval_hours) * 3600;
        let remaining = self.last_check_epoch_secs.map_or(0, |last| {
            let elapsed = now.saturating_sub(last).max(0) as u64;
            interval.saturating_sub(elapsed)
        });
        Some(Duration::from_secs(remaining))
    }
}

pub(crate) fn epoch_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
fn inside_app_bundle(exe: &Path) -> bool {
    super::bundle_update::bundle_root(exe).is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum UpdateArtifact {
    Executable,
    MacBundle,
    AppImage,
    WindowsPortable,
    WindowsInstaller,
    LinuxPortable,
}

#[cfg(target_os = "linux")]
fn current_appimage() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("APPIMAGE")?);
    if !path.is_absolute() || !path.is_file() { return None; }
    let mut magic = [0; 12];
    File::open(&path).ok()?.read_exact(&mut magic).ok()?;
    (magic.starts_with(b"\x7fELF") && &magic[8..11] == b"AI\x02").then_some(path)
}

pub(crate) fn appimage_seed() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    { current_appimage() }
    #[cfg(not(target_os = "linux"))]
    { None }
}

fn installation_target(exe: &Path) -> PathBuf {
    #[cfg(target_os = "linux")]
    if let Some(image) = current_appimage() {
        return image;
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(bundle) = super::bundle_update::bundle_root(exe) {
            return bundle.to_path_buf();
        }
        if let Ok(canonical) = exe.canonicalize()
            && let Some(bundle) = super::bundle_update::bundle_root(&canonical)
        {
            return bundle.to_path_buf();
        }
    }
    exe.to_path_buf()
}

pub(crate) fn current_artifact() -> UpdateArtifact {
    #[cfg(target_os = "macos")]
    if std::env::current_exe().is_ok_and(|exe| installation_target(&exe) != exe) {
        return UpdateArtifact::MacBundle;
    }
    #[cfg(target_os = "linux")]
    if current_appimage().is_some() {
        return UpdateArtifact::AppImage;
    }
    if let Ok(exe) = std::env::current_exe() {
        return super::package_update::classify(&exe);
    }
    UpdateArtifact::Executable
}

fn valid_magic(os: &str, header: [u8; 4]) -> bool {
    match os {
        "windows" => header.starts_with(b"MZ"),
        "linux" => header == *b"\x7fELF",
        "macos" => matches!(
            u32::from_be_bytes(header),
            0xFEEDFACE
                | 0xFEEDFACF
                | 0xCEFAEDFE
                | 0xCFFAEDFE
                | 0xCAFEBABE
                | 0xBEBAFECA
                | 0xCAFEBABF
                | 0xBFBAFECA
        ),
        _ => false,
    }
}

fn sibling_prefix(exe: &Path) -> OsString {
    let mut name = OsString::from(".");
    name.push(exe.file_name().expect("executable has a filename"));
    name.push(".");
    name
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = sibling_prefix(exe);
    name.push(suffix);
    exe.with_file_name(name)
}

fn staging_pid(name: &[u8]) -> Option<u32> {
    let name = name
        .strip_suffix(b".new")
        .or_else(|| name.strip_suffix(b".old"))?;
    std::str::from_utf8(name)
        .ok()?
        .rsplit('.')
        .next()?
        .parse::<u32>()
        .ok()
}

fn is_staging_sibling(exe: &Path, path: &Path) -> bool {
    exe.parent() == path.parent()
        && path.file_name().is_some_and(|name| {
            name.as_encoded_bytes()
                .strip_prefix(sibling_prefix(exe).as_encoded_bytes())
                .is_some_and(|suffix| {
                    suffix.iter().filter(|&&byte| byte == b'.').count() == 1
                        && staging_pid(suffix).is_some()
                })
        })
}

#[cfg(target_os = "linux")]
fn exchange_linux(left: &Path, right: &Path) -> io::Result<bool> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let left = CString::new(left.as_os_str().as_bytes())?;
    let right = CString::new(right.as_os_str().as_bytes())?;
    let result = unsafe { libc::renameat2(libc::AT_FDCWD, left.as_ptr(), libc::AT_FDCWD, right.as_ptr(), libc::RENAME_EXCHANGE) };
    if result == 0 { return Ok(true); }
    let error = io::Error::last_os_error();
    if matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)) {
        Ok(false)
    } else {
        Err(error)
    }
}

struct ExecutableLock(File);

impl Drop for ExecutableLock {
    fn drop(&mut self) {
        // A concurrently spawned child can temporarily inherit the descriptor on
        // Unix. Release the lock even if such a descriptor has not closed yet.
        let _ = self.0.unlock();
    }
}

fn lock_executable(exe: &Path) -> Result<ExecutableLock> {
    // Keep the lock file in place so distinct data directories still coordinate on one executable.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(sibling(exe, "update.lock"))
        .context("Open launcher update lock")?;
    match lock.try_lock() {
        Ok(()) => Ok(ExecutableLock(lock)),
        Err(TryLockError::WouldBlock) => Err(io::Error::from(io::ErrorKind::WouldBlock))
            .context("Another launcher is updating this executable"),
        Err(TryLockError::Error(error)) => {
            Err(error).context("Lock launcher executable for update")
        }
    }
}

pub(crate) struct UpdateInstall {
    exe: PathBuf,
    target: PathBuf,
    artifact: UpdateArtifact,
    package: Option<super::package_update::PackageUpdate>,
    #[cfg(target_os = "macos")]
    bundle_trust: Option<super::bundle_update::BundleTrust>,
    staged: PathBuf,
    backup: PathBuf,
    owns_stage: AtomicBool,
    _lock: ExecutableLock,
}

impl UpdateInstall {
    pub(crate) fn preflight(artifact: UpdateArtifact) -> Result<Self> {
        let exe = std::env::current_exe().context("Locate launcher executable")?;
        ensure!(artifact == current_artifact(), "The release artifact does not match this installation");
        #[cfg(target_os = "linux")]
        if artifact == UpdateArtifact::Executable {
            ensure!(!exe.starts_with("/usr/bin") && !exe.starts_with("/nix/store") && !super::desktop_services::is_flatpak() && std::env::var_os("SNAP").is_none(),
                "This launcher is managed by a system package manager. Update it using that package manager.");
        }
        let target = installation_target(&exe);
        Self::prepare_target(exe, target, artifact)
    }

    #[cfg(test)]
    fn prepare(exe: PathBuf) -> Result<Self> {
        Self::prepare_target(exe.clone(), exe, UpdateArtifact::Executable)
    }

    fn prepare_target(exe: PathBuf, target: PathBuf, artifact: UpdateArtifact) -> Result<Self> {
        let dir = target
            .parent()
            .context("Locate launcher executable directory")?;
        let name = target
            .file_name()
            .context("Locate launcher executable filename")?;
        ensure!(
            !name.as_encoded_bytes().starts_with(b".")
                || staging_pid(name.as_encoded_bytes()).is_none(),
            "Start the launcher from its normal executable to install an update"
        );
        tempfile::NamedTempFile::new_in(dir)
            .context(
                "The launcher folder is not writable. Download the update from the releases page.",
            )?
            .close()
            .context("Remove launcher folder write probe")?;
        let lock = lock_executable(&target)?;
        if artifact != UpdateArtifact::MacBundle {
            super::package_update::recover(&target)?;
        }
        #[cfg(target_os = "macos")]
        let bundle_trust = if artifact == UpdateArtifact::MacBundle {
            Some(super::bundle_update::BundleTrust::from_installed(&target)?)
        } else {
            None
        };
        let pid = std::process::id();
        let staged = sibling(&target, &format!("{pid}.new"));
        let backup = sibling(&target, &format!("{pid}.old"));
        ensure!(
            !staged.try_exists()? && !backup.try_exists()?,
            "Launcher update staging files already exist"
        );
        Ok(Self {
            exe,
            target,
            artifact,
            package: None,
            #[cfg(target_os = "macos")]
            bundle_trust,
            staged,
            backup,
            owns_stage: AtomicBool::new(false),
            _lock: lock,
        })
    }

    pub(crate) fn stage(&mut self, download: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
        ensure!(matches!(self.artifact, UpdateArtifact::Executable | UpdateArtifact::AppImage), "Expected an executable update");
        let mut file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&self.staged)
            .context("Create staged update binary")?;
        self.owns_stage.store(true, Ordering::Relaxed);
        download(&mut file)?;
        self.validate_binary(&mut file)
    }

    fn validate_binary(&self, file: &mut File) -> Result<()> {
        file.rewind()?;
        let mut header = [0; 4];
        file.read_exact(&mut header)
            .context("Read staged executable header")?;
        ensure!(
            valid_magic(std::env::consts::OS, header),
            "Update is not an executable for this platform"
        );
        if self.artifact == UpdateArtifact::AppImage {
            file.rewind()?;
            let mut appimage = [0; 12];
            file.read_exact(&mut appimage)?;
            ensure!(&appimage[8..11] == b"AI\x02", "Update is not an AppImage");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        file.sync_all().context("Flush staged update binary")?;
        Ok(())
    }

    pub(crate) fn stage_update(&mut self, version: &str, download: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
        #[cfg(target_os = "macos")]
        if let Some(trust) = &self.bundle_trust {
            trust.stage(self.target.parent().context("Locate bundle directory")?, version, &self.staged, download)?;
            self.owns_stage.store(true, Ordering::Relaxed);
            return Ok(());
        }
        if matches!(self.artifact, UpdateArtifact::WindowsPortable | UpdateArtifact::WindowsInstaller | UpdateArtifact::LinuxPortable) {
            let directory = sibling(&self.target, &format!("{}.package", std::process::id()));
            self.package = Some(super::package_update::PackageUpdate::stage(
                &self.target, directory, &self.staged, self.artifact, version, download,
            )?);
            self.owns_stage.store(true, Ordering::Relaxed);
            let mut file = OpenOptions::new().read(true).write(true).open(&self.staged)?;
            return self.validate_binary(&mut file);
        }
        self.stage(download)
    }

    pub(crate) fn backup_path(&self) -> &Path {
        &self.backup
    }

    pub(crate) fn swap(&self) -> Result<()> {
        if let Some(package) = &self.package { package.apply()?; }
        if let Err(error) = self.swap_primary() {
            if let Some(package) = &self.package {
                package.rollback().with_context(|| format!("Recover package after {error:#}"))?;
            }
            return Err(error);
        }
        if let Some(package) = &self.package && let Err(error) = package.register_version() {
            self.rollback().with_context(|| format!("Recover package after registration error: {error:#}"))?;
            return Err(error);
        }
        Ok(())
    }

    #[cfg(windows)]
    fn swap_primary(&self) -> Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::{REPLACE_FILE_FLAGS, ReplaceFileW};
        use windows::core::PCWSTR;

        ensure!(!self.backup.try_exists()?, "Launcher backup already exists");
        let directory = self
            .exe
            .parent()
            .context("Locate launcher executable directory")?
            .canonicalize()
            .context("Resolve launcher executable directory")?;
        let wide = |path: &Path| -> Result<Vec<u16>> {
            let name = path
                .file_name()
                .context("Locate launcher update filename")?;
            Ok(directory
                .join(name)
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect())
        };
        let exe = wide(&self.exe)?;
        let staged = wide(&self.staged)?;
        let backup = wide(&self.backup)?;
        // Windows can replace a mapped executable and name the original as
        // a backup in the same call. The paths and buffers remain valid here.
        let result = unsafe {
            ReplaceFileW(
                PCWSTR(exe.as_ptr()),
                PCWSTR(staged.as_ptr()),
                PCWSTR(backup.as_ptr()),
                REPLACE_FILE_FLAGS(0),
                None,
                None,
            )
        };
        if let Err(error) = result {
            // A partial OS failure can leave the original under the backup name.
            if !self.exe.try_exists()? && self.backup.is_file() {
                self.restore_backup()
                    .with_context(|| format!("Install staged launcher: {error}"))?;
            }
            return Err(error).context("Install staged launcher");
        }
        Ok(())
    }

    #[cfg(not(windows))]
    fn swap_primary(&self) -> Result<()> {
        ensure!(!self.backup.try_exists()?, "Launcher backup already exists");
        #[cfg(target_os = "macos")]
        if let Some(trust) = &self.bundle_trust {
            trust.verify_signature(&self.staged)?;
            self.owns_stage.store(false, Ordering::Relaxed);
            if let Err(error) = super::bundle_update::exchange(&self.target, &self.staged) {
                self.owns_stage.store(true, Ordering::Relaxed);
                return Err(error);
            }
            if let Err(error) = fs::rename(&self.staged, &self.backup) {
                super::bundle_update::exchange(&self.target, &self.staged)
                    .context("Recover original bundle after backup failure")?;
                self.owns_stage.store(true, Ordering::Relaxed);
                return Err(error).context("Preserve original bundle");
            }
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        {
            self.owns_stage.store(false, Ordering::Relaxed);
            match exchange_linux(&self.target, &self.staged) {
                Ok(true) => {
                    if let Err(error) = fs::rename(&self.staged, &self.backup) {
                        ensure!(exchange_linux(&self.target, &self.staged)?, "Could not restore original executable after backup failure");
                        self.owns_stage.store(true, Ordering::Relaxed);
                        return Err(error).context("Preserve original launcher");
                    }
                    return Ok(());
                }
                Ok(false) => self.owns_stage.store(true, Ordering::Relaxed),
                Err(error) => {
                    self.owns_stage.store(true, Ordering::Relaxed);
                    return Err(error).context("Install staged launcher via atomic exchange");
                }
            }
        }
        fs::rename(&self.target, &self.backup).context("Move the running launcher to its backup")?;
        if let Err(error) = fs::rename(&self.staged, &self.target) {
            self.restore_backup()
                .with_context(|| format!("Install staged launcher: {error}"))?;
            return Err(error).context("Install staged launcher");
        }
        Ok(())
    }

    pub(crate) fn rollback(&self) -> Result<()> {
        self.rollback_primary()?;
        if let Some(package) = &self.package { package.rollback()?; }
        Ok(())
    }

    fn rollback_primary(&self) -> Result<()> {
        #[cfg(target_os = "macos")]
        if self.artifact == UpdateArtifact::MacBundle {
            super::bundle_update::exchange(&self.target, &self.backup)?;
            fs::rename(&self.backup, &self.staged).context("Move failed bundle aside")?;
            self.owns_stage.store(true, Ordering::Relaxed);
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        if exchange_linux(&self.target, &self.backup)? {
            fs::rename(&self.backup, &self.staged).context("Move failed launcher aside")?;
            self.owns_stage.store(true, Ordering::Relaxed);
            return Ok(());
        }
        fs::rename(&self.target, &self.staged).with_context(|| {
            format!(
                "Move failed update aside. Original launcher is at {}",
                self.backup.display()
            )
        })?;
        self.restore_backup()
    }

    fn restore_backup(&self) -> Result<()> {
        fs::rename(&self.backup, &self.target).with_context(|| {
            format!(
                "Restore the original launcher from {}",
                self.backup.display()
            )
        })
    }

    pub(crate) fn relaunch(&self, root: &Path) -> Result<()> {
        let executable = if self.artifact == UpdateArtifact::AppImage { &self.target } else { &self.exe };
        let mut command = std::process::Command::new(executable);
        if self.artifact == UpdateArtifact::AppImage {
            for variable in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
                command.env_remove(variable);
            }
        }
        if root != crate::instances::default_root() {
            command.arg("--dir").arg(root);
        }
        command.spawn().context("Restart the updated launcher")?;
        Ok(())
    }
}

impl Drop for UpdateInstall {
    fn drop(&mut self) {
        if self.owns_stage.load(Ordering::Relaxed) {
            #[cfg(target_os = "macos")]
            if self.artifact == UpdateArtifact::MacBundle {
                if let Ok(meta) = fs::symlink_metadata(&self.staged) && meta.is_dir() && !meta.file_type().is_symlink() {
                    let _ = fs::remove_dir_all(&self.staged);
                }
                return;
            }
            let _ = fs::remove_file(&self.staged);
        }
    }
}

pub(crate) fn cleanup_on_startup(exe: &Path) -> Result<()> {
    let target = installation_target(exe);
    let exe = target.as_path();
    let is_bundle = cfg!(target_os = "macos") && exe.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
    let dir = exe
        .parent()
        .context("Locate launcher executable directory")?;
    let list = || -> io::Result<Vec<PathBuf>> {
        Ok(fs::read_dir(dir)?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| is_staging_sibling(exe, path))
            .collect())
    };
    if exe.file_name().is_some_and(|name| {
        name.as_encoded_bytes().starts_with(b".") && staging_pid(name.as_encoded_bytes()).is_some()
    }) || !(if is_bundle { exe.is_dir() } else { exe.is_file() })
        || (list()?.is_empty() && super::package_update::pending_directories(exe)?.is_empty())
    {
        return Ok(());
    }
    let deadline = Instant::now() + CLEANUP_TIMEOUT;
    let _lock = loop {
        match lock_executable(exe) {
            Ok(lock) => break lock,
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|error| error.kind() == io::ErrorKind::WouldBlock)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(CLEANUP_POLL)
            }
            Err(error) => return Err(error),
        }
    };
    if !(if is_bundle { exe.is_dir() } else { exe.is_file() }) {
        bail!("The launcher executable is unavailable; keeping the update backup");
    }
    if !is_bundle { super::package_update::recover(exe)?; }
    for path in list()? {
        loop {
            #[cfg(target_os = "macos")]
            let removal = if is_bundle && fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink()) {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            #[cfg(not(target_os = "macos"))]
            let removal = fs::remove_file(&path);
            match removal {
                Ok(()) => break,
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(error)
                    if (error.kind() == io::ErrorKind::PermissionDenied
                        || (cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33))))
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(CLEANUP_POLL)
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("Remove {}", path.display()));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a native package built and signed by the macOS release workflow"]
    fn native_bundle_update_roundtrip() -> Result<()> {
        let fixture = PathBuf::from(std::env::var_os("PRISM_TEST_BUNDLE").context("Missing test bundle")?);
        let archive = PathBuf::from(std::env::var_os("PRISM_TEST_BUNDLE_ZIP").context("Missing test bundle ZIP")?);
        let version = std::env::var("PRISM_TEST_BUNDLE_VERSION")?;
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("Prism Launcher (Rust).app");
        let copy = std::process::Command::new("/usr/bin/ditto").arg(&fixture).arg(&target).status()?;
        ensure!(copy.success(), "Copy bundle fixture");
        let exe = target.join("Contents/MacOS/prism-rust");
        let expected = fs::read(&exe)?;
        let install = UpdateInstall::prepare_target(exe.clone(), target.clone(), UpdateArtifact::MacBundle);
        if std::env::var("PRISM_TEST_EXPECT_SIGNED").as_deref() != Ok("true") {
            ensure!(install.is_err(), "Ad-hoc app must not authorize a signed update");
            return Ok(());
        }
        let mut install = install?;
        install.stage_update(&version, |destination| {
            io::copy(&mut File::open(&archive)?, destination)?;
            Ok(())
        })?;
        install.swap()?;
        assert!(install.backup_path().is_dir());
        assert_eq!(fs::read(&exe)?, expected);
        install.rollback()?;
        assert_eq!(fs::read(&exe)?, expected);
        assert!(!install.backup_path().exists());
        Ok(())
    }

    #[test]
    fn updater_state_is_separate_and_recomputes_the_schedule() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let prefs = dir.path().join("prism-rust.json");
        fs::write(&prefs, b"{\"settings\":true}")?;
        let mut state = UpdaterState::load(dir.path())?;
        let now = 8_000;
        assert_eq!(state.check_delay(true, 6, false, now), Some(Duration::ZERO));
        state.last_check_epoch_secs = Some(5_000);
        state.allow_prereleases = true;
        state.set_skipped("v2.0.0", true);
        state.set_skipped("v2.0.0", true);
        state.pending_result = Some(PendingUpdateResult {
            from_version: "1.0.0".into(),
            to_version: "2.0.0".into(),
            old_exe_path: dir.path().join(".launcher.12.old"),
            succeeded: true,
            error: None,
        });
        state.save(dir.path())?;
        let mut state = UpdaterState::load(dir.path())?;
        assert_eq!(state.skipped_tags, ["v2.0.0"]);
        assert!(state.allow_prereleases);
        assert_eq!(state.check_delay(true, 1, false, now), Some(Duration::ZERO));
        assert!(!state.finish_startup(dir.path(), &dir.path().join("other-launcher"), "2.0.0")?);
        assert!(state.pending_result.is_some());
        assert!(!state.finish_startup(dir.path(), &dir.path().join("launcher"), "1.0.0")?);
        assert!(state.pending_result.is_some());
        assert!(UpdaterState::load(dir.path())?.pending_result.is_some());
        assert!(state.finish_startup(dir.path(), &dir.path().join("launcher"), "2.0.0")?);
        assert!(!state.finish_startup(dir.path(), &dir.path().join("launcher"), "2.0.0")?);
        assert_eq!(state.check_delay(false, 6, false, now), None);
        assert_eq!(state.check_delay(true, 0, false, now), Some(Duration::ZERO));
        assert_eq!(state.check_delay(true, 0, true, now), None);
        assert_eq!(
            state.check_delay(true, 1, true, now),
            Some(Duration::from_secs(600))
        );
        assert_eq!(
            state.check_delay(true, 1, true, 8_600),
            Some(Duration::ZERO)
        );
        assert_eq!(
            state.check_delay(true, 1, true, 4_000),
            Some(Duration::from_secs(3_600))
        );
        state.set_skipped("v2.0.0", false);
        state.save(dir.path())?;
        let state = UpdaterState::load(dir.path())?;
        assert!(state.skipped_tags.is_empty());
        assert!(state.pending_result.is_none());
        assert_eq!(fs::read(prefs)?, b"{\"settings\":true}");
        Ok(())
    }

    #[test]
    fn checks_executable_magic_and_macos_bundle_layout() {
        assert!(inside_app_bundle(Path::new(
            "/Applications/Prism Launcher.app/Contents/MacOS/prism-rust"
        )));
        assert!(inside_app_bundle(Path::new(
            "/Applications/Prism.APP/Contents/MacOS/tools/prism-rust"
        )));
        assert!(!inside_app_bundle(Path::new(
            "/Applications/Prism/Contents/MacOS/prism-rust"
        )));
        assert!(!inside_app_bundle(Path::new(
            "/Applications/Prism.app/Contents/Resources/prism-rust"
        )));
        assert!(valid_magic("windows", *b"MZxx"));
        assert!(valid_magic("linux", *b"\x7fELF"));
        for magic in [
            0xFEEDFACEu32,
            0xFEEDFACF,
            0xCEFAEDFE,
            0xCFFAEDFE,
            0xCAFEBABE,
            0xBEBAFECA,
            0xCAFEBABF,
            0xBFBAFECA,
        ] {
            assert!(valid_magic("macos", magic.to_be_bytes()));
        }
        assert!(!valid_magic("windows", *b"\x7fELF"));
        assert!(!valid_magic("macos", *b"MZxx"));
    }

    fn test_binary() -> &'static [u8] {
        match std::env::consts::OS {
            "windows" => b"MZnew",
            "linux" => b"\x7fELFnew",
            "macos" => b"\xfe\xed\xfa\xcfnew",
            _ => unreachable!(),
        }
    }

    #[test]
    fn inactive_staging_is_removed_and_binary_swap_can_roll_back() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("Launcher Standalone");
        fs::write(&exe, b"previous launcher")?;
        let mut install = UpdateInstall::prepare(exe.clone())?;
        assert!(
            UpdateInstall::prepare(exe.clone()).is_err(),
            "only one updater can hold the executable"
        );
        install.stage(|file| Ok(file.write_all(test_binary())?))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                install.staged.metadata()?.permissions().mode() & 0o777,
                0o755
            );
        }
        install.swap()?;
        assert_eq!(fs::read(&exe)?, test_binary());
        assert_eq!(fs::read(install.backup_path())?, b"previous launcher");
        install.rollback()?;
        assert_eq!(fs::read(&exe)?, b"previous launcher");
        let staged = install.staged.clone();
        drop(install);
        assert!(!staged.exists());
        let mut install = UpdateInstall::prepare(exe.clone())?;
        assert!(
            install
                .stage(|file| Ok(file.write_all(b"HTML error document")?))
                .is_err()
        );
        drop(install);
        assert!(!staged.exists());
        let install = UpdateInstall::prepare(exe.clone())?;
        let error = install.swap().unwrap_err();
        assert!(error.to_string().contains("Install staged launcher"));
        assert_eq!(fs::read(&exe)?, b"previous launcher");
        assert!(!install.backup_path().exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn updater_releases_lock_even_with_an_inherited_descriptor() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("launcher");
        let lock = lock_executable(&exe)?;
        let inherited = lock.0.try_clone()?;
        assert!(lock_executable(&exe).is_err());

        drop(lock);
        let next = lock_executable(&exe)?;
        assert!(lock_executable(&exe).is_err());
        drop(inherited);
        drop(next);
        assert!(lock_executable(&exe).is_ok());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_runs_the_installed_update_binary() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("Prism update fixture.exe");
        let previous = b"previous launcher";
        fs::write(&exe, previous)?;

        let mut payload = File::open(std::env::current_exe()?)?;
        let mut install = UpdateInstall::prepare(exe.clone())?;
        install.stage(|file| {
            io::copy(&mut payload, file)?;
            Ok(())
        })?;
        install.swap()?;
        let backup = install.backup_path().to_owned();
        assert_eq!(fs::read(&backup)?, previous);

        let test = "system::self_update::tests::checks_executable_magic_and_macos_bundle_layout";
        let launched = std::process::Command::new(&exe)
            .args(["--list", "--exact", test])
            .output()?;
        assert!(launched.status.success());
        assert!(String::from_utf8_lossy(&launched.stdout).contains(test));

        drop(install);
        cleanup_on_startup(&exe)?;
        assert!(exe.is_file());
        assert!(!backup.exists());
        Ok(())
    }

    #[test]
    fn startup_cleanup_only_removes_this_executables_staging_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("launcher.exe");
        let old = sibling(&exe, "12.old");
        let new = sibling(&exe, "13.new");
        let unrelated = dir.path().join(".other-launcher.exe.12.old");
        let similar = sibling(&exe, "notes.12.old");
        for path in [&exe, &old, &new, &unrelated, &similar] {
            fs::write(path, b"fixture")?;
        }
        cleanup_on_startup(&exe)?;
        assert!(!old.exists() && !new.exists());
        assert!(exe.exists() && unrelated.exists() && similar.exists());
        fs::remove_file(&exe)?;
        fs::write(&old, b"only launcher copy")?;
        cleanup_on_startup(&exe)?;
        assert!(old.exists());
        Ok(())
    }

    #[test]
    #[ignore = "invoked by the isolated updater recovery test"]
    fn stage_update_in_child_for_recovery_test() -> Result<()> {
        let exe = PathBuf::from(
            std::env::var_os("PRISM_TEST_UPDATER_EXE")
                .context("Missing fixture executable path")?,
        );
        let mut install = UpdateInstall::prepare(exe.clone())?;
        install.stage(|file| Ok(file.write_all(test_binary())?))?;
        fs::write(exe.with_extension("ready"), [])?;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            // Keep the updater and its lock alive until the parent kills us.
            std::hint::black_box(&install);
        }
    }

    #[test]
    fn recovers_an_update_killed_while_another_profile_waits_for_the_binary() -> Result<()> {
        use std::process::{Child, Command, Stdio};
        struct Fixture(Child);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("launcher.exe");
        let profile = dir.path().join("second profile");
        fs::create_dir(&profile)?;
        let old = b"original launcher";
        fs::write(&exe, old)?;
        let ready = exe.with_extension("ready");
        let child = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "system::self_update::tests::stage_update_in_child_for_recovery_test",
                "--ignored",
            ])
            .env("PRISM_TEST_UPDATER_EXE", &exe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .current_dir(&profile)
            .spawn()?;
        let mut child = Fixture(child);
        let staged = sibling(&exe, &format!("{}.new", child.0.id()));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.exists() {
            ensure!(
                child.0.try_wait()?.is_none(),
                "Child exited before staging the update"
            );
            ensure!(
                Instant::now() < deadline,
                "Child did not stage the update in time"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(fs::read(&staged)?, test_binary());
        assert!(UpdateInstall::prepare(exe.clone()).is_err());
        drop(child);
        assert!(
            staged.exists(),
            "An abruptly killed updater leaves the staged binary"
        );
        cleanup_on_startup(&exe)?;
        assert!(!staged.exists());
        assert_eq!(fs::read(&exe)?, old);
        assert!(UpdateInstall::prepare(exe).is_ok());
        Ok(())
    }
}
