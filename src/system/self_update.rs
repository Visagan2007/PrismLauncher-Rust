use std::ffi::OsString;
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
        let matches_exe = self.pending_result.as_ref().is_some_and(|result| {
            is_staging_sibling(exe, &result.old_exe_path)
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

#[cfg(any(target_os = "macos", test))]
fn inside_app_bundle(exe: &Path) -> bool {
    let mut ancestors = exe.ancestors().skip(1);
    ancestors.any(|path| {
        path.file_name().is_some_and(|name| name == "MacOS")
            && path.parent().is_some_and(|contents| {
                contents.file_name().is_some_and(|name| name == "Contents")
                    && contents
                        .parent()
                        .and_then(Path::extension)
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
            })
    })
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

fn lock_executable(exe: &Path) -> Result<File> {
    // Keep the lock file in place so distinct data directories still coordinate on one executable.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(sibling(exe, "update.lock"))
        .context("Open launcher update lock")?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(io::Error::from(io::ErrorKind::WouldBlock))
            .context("Another launcher is updating this executable"),
        Err(TryLockError::Error(error)) => {
            Err(error).context("Lock launcher executable for update")
        }
    }
}

pub(crate) struct UpdateInstall {
    exe: PathBuf,
    staged: PathBuf,
    backup: PathBuf,
    owns_stage: bool,
    _lock: File,
}

impl UpdateInstall {
    pub(crate) fn preflight() -> Result<Self> {
        let exe = std::env::current_exe().context("Locate launcher executable")?;
        #[cfg(target_os = "macos")]
        ensure!(
            !inside_app_bundle(&exe)
                && !exe
                    .canonicalize()
                    .is_ok_and(|path| inside_app_bundle(&path)),
            "The launcher is inside a macOS application bundle. Download an update from the releases page."
        );
        Self::prepare(exe)
    }

    fn prepare(exe: PathBuf) -> Result<Self> {
        let dir = exe
            .parent()
            .context("Locate launcher executable directory")?;
        let name = exe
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
        let lock = lock_executable(&exe)?;
        let pid = std::process::id();
        let staged = sibling(&exe, &format!("{pid}.new"));
        let backup = sibling(&exe, &format!("{pid}.old"));
        ensure!(
            !staged.try_exists()? && !backup.try_exists()?,
            "Launcher update staging files already exist"
        );
        Ok(Self {
            exe,
            staged,
            backup,
            owns_stage: false,
            _lock: lock,
        })
    }

    pub(crate) fn stage(&mut self, download: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&self.staged)
            .context("Create staged update binary")?;
        self.owns_stage = true;
        download(&mut file)?;
        file.rewind()?;
        let mut header = [0; 4];
        file.read_exact(&mut header)
            .context("Read staged executable header")?;
        ensure!(
            valid_magic(std::env::consts::OS, header),
            "Update is not an executable for this platform"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        file.sync_all().context("Flush staged update binary")?;
        Ok(())
    }

    pub(crate) fn backup_path(&self) -> &Path {
        &self.backup
    }

    #[cfg(windows)]
    pub(crate) fn swap(&self) -> Result<()> {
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
    pub(crate) fn swap(&self) -> Result<()> {
        ensure!(!self.backup.try_exists()?, "Launcher backup already exists");
        fs::rename(&self.exe, &self.backup).context("Move the running launcher to its backup")?;
        if let Err(error) = fs::rename(&self.staged, &self.exe) {
            self.restore_backup()
                .with_context(|| format!("Install staged launcher: {error}"))?;
            return Err(error).context("Install staged launcher");
        }
        Ok(())
    }

    pub(crate) fn rollback(&self) -> Result<()> {
        fs::rename(&self.exe, &self.staged).with_context(|| {
            format!(
                "Move failed update aside. Original launcher is at {}",
                self.backup.display()
            )
        })?;
        self.restore_backup()
    }

    fn restore_backup(&self) -> Result<()> {
        fs::rename(&self.backup, &self.exe).with_context(|| {
            format!(
                "Restore the original launcher from {}",
                self.backup.display()
            )
        })
    }

    pub(crate) fn relaunch(&self, root: &Path) -> Result<()> {
        let mut command = std::process::Command::new(&self.exe);
        if root != crate::instances::default_root() {
            command.arg("--dir").arg(root);
        }
        command.spawn().context("Restart the updated launcher")?;
        Ok(())
    }
}

impl Drop for UpdateInstall {
    fn drop(&mut self) {
        if self.owns_stage {
            let _ = fs::remove_file(&self.staged);
        }
    }
}

pub(crate) fn cleanup_on_startup(exe: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    if inside_app_bundle(exe)
        || exe
            .canonicalize()
            .is_ok_and(|path| inside_app_bundle(&path))
    {
        return Ok(());
    }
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
    }) || !exe.is_file()
        || list()?.is_empty()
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
    if !exe.is_file() {
        bail!("The launcher executable is unavailable; keeping the update backup");
    }
    for path in list()? {
        loop {
            match fs::remove_file(&path) {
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
