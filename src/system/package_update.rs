//! Identify installed and portable release layouts and stage their owned files.
use super::self_update::UpdateArtifact;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_EXPANDED: u64 = 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
const WINDOWS_EXE: &str = "PrismLauncher-Rust.exe";
const UNINSTALLER: &str = "Uninstall Prism Launcher Rust.exe";
const DESKTOP_ID: &str = "io.github.visagan2007.prismlauncherrust";

pub(super) fn classify(executable: &Path) -> UpdateArtifact {
    #[cfg(any(windows, target_os = "linux"))]
    let Some(parent) = executable.parent() else {
        return UpdateArtifact::Executable;
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = executable;
    #[cfg(windows)]
    {
        if executable
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("PrismLauncher-Rust.exe"))
        {
            if (parent.join("portable.txt").is_file() || parent.join("UserData").is_dir())
                && parent.join("LICENSE").is_file()
                && parent.join("UPSTREAM-NOTICES.md").is_file()
            {
                return UpdateArtifact::WindowsPortable;
            }
            if registered_windows_install().is_some_and(|path| same_path(&path, parent)) {
                return UpdateArtifact::WindowsInstaller;
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if executable
            .file_name()
            .is_some_and(|name| name == "prism-rust")
            && parent.file_name().is_some_and(|name| name == "bin")
            && let Some(root) = parent.parent()
            && (root.join("portable.txt").is_file() || root.join("UserData").is_dir())
            && root.join("share/doc/prism-rust/LICENSE").is_file()
        {
            return UpdateArtifact::LinuxPortable;
        }
    }
    UpdateArtifact::Executable
}

#[cfg(windows)]
fn same_path(left: &Path, right: &Path) -> bool {
    left.canonicalize()
        .ok()
        .zip(right.canonicalize().ok())
        .is_some_and(|(left, right)| left == right)
}

#[cfg(windows)]
fn registered_windows_install() -> Option<PathBuf> {
    use windows::{
        Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
        core::w,
    };
    let mut size = 0_u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\PrismLauncherRust"),
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    if status.0 != 0 || size == 0 || size > 32768 {
        return None;
    }
    let mut value = vec![0_u16; size.div_ceil(2) as usize];
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\PrismLauncherRust"),
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.0 != 0 {
        return None;
    }
    let length = value.iter().position(|&ch| ch == 0).unwrap_or(value.len());
    use std::os::windows::ffi::OsStringExt;
    let path = PathBuf::from(std::ffi::OsString::from_wide(&value[..length]));
    path.is_absolute().then_some(path)
}

fn package_root(executable: &Path, artifact: UpdateArtifact) -> Result<&Path> {
    let parent = executable.parent().context("Locate package directory")?;
    if artifact == UpdateArtifact::LinuxPortable {
        ensure!(
            parent.file_name().is_some_and(|name| name == "bin"),
            "Invalid portable Linux layout"
        );
        return parent.parent().context("Locate portable root");
    }
    Ok(parent)
}

fn primary(artifact: UpdateArtifact) -> &'static str {
    if artifact == UpdateArtifact::LinuxPortable {
        "bin/prism-rust"
    } else {
        WINDOWS_EXE
    }
}

fn allowed_auxiliary(path: &str, artifact: UpdateArtifact) -> bool {
    match artifact {
        UpdateArtifact::WindowsPortable => matches!(path, "LICENSE" | "UPSTREAM-NOTICES.md"),
        UpdateArtifact::WindowsInstaller => {
            matches!(path, "LICENSE" | "UPSTREAM-NOTICES.md" | UNINSTALLER)
        }
        UpdateArtifact::LinuxPortable => {
            let standard = [
                format!("share/applications/{DESKTOP_ID}.desktop"),
                format!("share/metainfo/{DESKTOP_ID}.metainfo.xml"),
                format!("share/mime/packages/{DESKTOP_ID}.xml"),
                format!("share/icons/hicolor/scalable/apps/{DESKTOP_ID}.svg"),
                "share/man/man1/prism-rust.1".into(),
                "share/doc/prism-rust/LICENSE".into(),
                "share/doc/prism-rust/UPSTREAM-NOTICES.md".into(),
                "share/doc/prism-rust/README.md".into(),
            ];
            standard.iter().any(|entry| entry == path)
                || [16, 24, 32, 48, 64, 128, 256].iter().any(|size| {
                    path == format!("share/icons/hicolor/{size}x{size}/apps/{DESKTOP_ID}.png")
                })
        }
        _ => false,
    }
}

fn checked_path(root: &Path, relative: &str) -> Result<PathBuf> {
    ensure!(
        !relative.contains(['\\', ':', '\0'])
            && Path::new(relative)
                .components()
                .all(|part| matches!(part, Component::Normal(_))),
        "Unsafe package path"
    );
    let mut destination = root.to_owned();
    let canonical_root = root.canonicalize()?;
    for segment in Path::new(relative).components() {
        destination.push(segment.as_os_str());
        if let Ok(meta) = fs::symlink_metadata(&destination) {
            ensure!(
                !meta.file_type().is_symlink(),
                "Package path is a symbolic link: {}",
                destination.display()
            );
            ensure!(
                destination.canonicalize()?.starts_with(&canonical_root),
                "Package path escapes its installation root"
            );
            if destination != root.join(relative) {
                ensure!(meta.is_dir(), "Package parent is not a directory");
            } else {
                ensure!(meta.is_file(), "Package destination is not a regular file");
            }
        }
    }
    Ok(destination)
}

fn extract_file(reader: &mut impl Read, path: &Path, size: u64) -> Result<()> {
    fs::create_dir_all(path.parent().context("Locate package entry parent")?)?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    ensure!(
        io::copy(&mut reader.take(size + 1), &mut file)? == size,
        "Truncated package entry"
    );
    file.sync_all()?;
    Ok(())
}

fn extract_portable(
    archive: &Path,
    destination: &Path,
    artifact: UpdateArtifact,
) -> Result<Vec<String>> {
    let mut files = Vec::new();
    let mut total = 0_u64;
    let mut seen = std::collections::HashSet::new();
    let mut extract = |name: &str, size: u64, reader: &mut dyn Read| -> Result<()> {
        total = total
            .checked_add(size)
            .context("Expanded package size overflow")?;
        ensure!(
            total <= MAX_EXPANDED && seen.len() < MAX_ENTRIES,
            "Package archive exceeds extraction limits"
        );
        ensure!(seen.insert(name.to_owned()), "Duplicate package file");
        if name == "portable.txt" {
            ensure!(size == 0, "Invalid portable marker");
            return Ok(());
        }
        ensure!(
            name == primary(artifact) || allowed_auxiliary(name, artifact),
            "Unexpected package file: {name}"
        );
        extract_file(
            &mut reader.take(size),
            &checked_path(destination, name)?,
            size,
        )?;
        files.push(name.to_owned());
        Ok(())
    };
    if artifact == UpdateArtifact::WindowsPortable {
        let mut archive = zip::ZipArchive::new(File::open(archive)?)?;
        ensure!(archive.len() <= MAX_ENTRIES, "Too many package ZIP entries");
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            ensure!(
                !entry.is_symlink() && entry.enclosed_name().is_some() && !entry.is_dir(),
                "Unexpected ZIP entry"
            );
            let name = entry.name()?.into_owned();
            let size = entry.size();
            extract(&name, size, &mut entry)?;
        }
    } else {
        let file = File::open(archive)?;
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        let mut package_name = None::<String>;
        for (index, entry) in archive.entries()?.enumerate() {
            ensure!(index < MAX_ENTRIES, "Too many tar entries");
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            ensure!(
                path.components()
                    .all(|part| matches!(part, Component::Normal(_))),
                "Unsafe tar path"
            );
            let first = path
                .components()
                .next()
                .context("Empty tar path")?
                .as_os_str()
                .to_str()
                .context("Invalid tar root")?;
            ensure!(
                first.starts_with("PrismLauncher-Rust-linux-") && first.ends_with("-portable"),
                "Invalid portable tar root"
            );
            if let Some(root) = &package_name {
                ensure!(root == first, "Multiple tar roots");
            } else {
                package_name = Some(first.to_owned());
            }
            if entry.header().entry_type().is_dir() {
                continue;
            }
            ensure!(
                entry.header().entry_type().is_file(),
                "Special file in portable tar"
            );
            let name = path
                .components()
                .skip(1)
                .map(|part| {
                    part.as_os_str()
                        .to_str()
                        .context("Invalid package file name")
                })
                .collect::<Result<Vec<_>>>()?
                .join("/");
            let size = entry.size();
            extract(&name, size, &mut entry)?;
        }
    }
    ensure!(
        seen.contains(primary(artifact)) && seen.contains("portable.txt"),
        "Portable package is missing its executable or marker"
    );
    if artifact == UpdateArtifact::WindowsPortable {
        ensure!(
            seen.contains("LICENSE") && seen.contains("UPSTREAM-NOTICES.md"),
            "Portable ZIP is missing its license notices"
        );
    }
    Ok(files)
}

#[cfg(windows)]
fn extract_installer(installer: &Path, destination: &Path) -> Result<Vec<String>> {
    use std::{ffi::OsString, os::windows::process::CommandExt, process::Command};
    let mut directory = OsString::from("/D=");
    let native_destination =
        crate::instances::components::strip_windows_verbatim(destination.to_owned());
    directory.push(&native_destination);
    let status = Command::new(installer)
        .arg("/S")
        .raw_arg(directory)
        .env("PRISM_PACKAGE_UPDATE_MODE", "extract")
        .env("PRISM_PACKAGE_UPDATE_TARGET", &native_destination)
        .status()
        .context("Run staged Windows installer extraction")?;
    ensure!(
        status.success(),
        "Windows installer extraction failed: {status}"
    );
    let files = [WINDOWS_EXE, "LICENSE", "UPSTREAM-NOTICES.md", UNINSTALLER];
    for name in files {
        ensure!(
            checked_path(destination, name)?.is_file(),
            "Missing extracted installer file {name}"
        );
    }
    Ok(files.into_iter().map(str::to_owned).collect())
}

fn digest_file(path: &Path) -> Result<String> {
    let mut file = finish_staging(|| File::open(path))
        .with_context(|| format!("Open package file {}", path.display()))?;
    let mut digest = Sha256::new();
    io::copy(&mut file, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn finish_staging<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match operation() {
            Err(error) if cfg!(windows)
                && (error.kind() == io::ErrorKind::PermissionDenied
                    || matches!(error.raw_os_error(), Some(32 | 33)))
                && std::time::Instant::now() < deadline =>
            {
                // Antivirus and the installer process may still hold staging files briefly.
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct JournalEntry {
    relative: String,
    existed: bool,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    artifact: UpdateArtifact,
    expected_binary: String,
    version: String,
    previous_version: Option<String>,
    entries: Vec<JournalEntry>,
}

pub(super) struct PackageUpdate {
    directory: PathBuf,
    root: PathBuf,
    artifact: UpdateArtifact,
    expected_binary: String,
    version: String,
    files: Vec<String>,
    applied: AtomicBool,
}

impl PackageUpdate {
    pub(super) fn stage(
        executable: &Path,
        directory: PathBuf,
        binary_stage: &Path,
        artifact: UpdateArtifact,
        version: &str,
        download: impl FnOnce(&mut File) -> Result<()>,
    ) -> Result<Self> {
        let root = package_root(executable, artifact)?.canonicalize()?;
        fs::create_dir(&directory).context("Create package update staging directory")?;
        let mut update = Self {
            directory,
            root,
            artifact,
            expected_binary: String::new(),
            version: version.into(),
            files: Vec::new(),
            applied: AtomicBool::new(false),
        };
        fs::write(
            update.directory.join("package-update-v1"),
            b"Prism Launcher (Rust)\n",
        )?;
        let payload = update.directory.join("payload");
        fs::create_dir(&payload)?;
        let archive = update
            .directory
            .join(if artifact == UpdateArtifact::WindowsInstaller {
                "installer.exe"
            } else {
                "archive"
            });
        let mut file = File::create_new(&archive)?;
        download(&mut file)?;
        file.sync_all()?;
        drop(file);
        let files = match artifact {
            #[cfg(windows)]
            UpdateArtifact::WindowsInstaller => extract_installer(&archive, &payload)?,
            UpdateArtifact::WindowsPortable | UpdateArtifact::LinuxPortable => {
                extract_portable(&archive, &payload, artifact)?
            }
            _ => return Err(anyhow::anyhow!("Unsupported package archive")),
        };
        finish_staging(|| fs::remove_file(&archive)).context("Remove downloaded package archive")?;
        let binary = checked_path(&payload, primary(artifact))
            .context("Locate extracted launcher executable")?;
        update.expected_binary = digest_file(&binary)?;
        update.files = files
            .into_iter()
            .filter(|name| name != primary(artifact))
            .collect();
        ensure!(
            !binary_stage.try_exists()?,
            "Update binary staging path already exists"
        );
        finish_staging(|| fs::rename(&binary, binary_stage)).context("Stage extracted launcher executable")?;
        Ok(update)
    }

    pub(super) fn apply(&self) -> Result<()> {
        let backup = self.directory.join("backup");
        fs::create_dir(&backup)?;
        let mut entries = Vec::new();
        for (index, name) in self.files.iter().enumerate() {
            let path = checked_path(&self.root, name)?;
            let existed = path.try_exists()?;
            if existed {
                let saved = backup.join(index.to_string());
                fs::copy(&path, &saved)?;
                OpenOptions::new().write(true).open(&saved)?.sync_all()?;
            }
            entries.push(JournalEntry {
                relative: name.clone(),
                existed,
            });
        }
        let journal = Journal {
            artifact: self.artifact,
            expected_binary: self.expected_binary.clone(),
            version: self.version.clone(),
            previous_version: registry_version(self.artifact, &self.root)?,
            entries,
        };
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer(file.as_file_mut(), &journal)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("journal.json"))?;
        self.applied.store(true, Ordering::Relaxed);
        let result = journal.entries.iter().try_for_each(|entry| {
            let source = checked_path(&self.directory.join("payload"), &entry.relative)?;
            let destination = checked_path(&self.root, &entry.relative)?;
            replace_file(&source, &destination)
        });
        if let Err(error) = result {
            self.rollback()
                .with_context(|| format!("Recover package after {error:#}"))?;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn register_version(&self) -> Result<()> {
        set_registry_version(self.artifact, &self.root, &self.version)
    }

    pub(super) fn rollback(&self) -> Result<()> {
        if self.applied.load(Ordering::Relaxed) {
            let journal = read_journal(&self.directory)?;
            restore(&self.root, &self.directory, &journal)?;
            self.applied.store(false, Ordering::Relaxed);
        }
        Ok(())
    }
}

impl Drop for PackageUpdate {
    fn drop(&mut self) {
        // After publication the new process confirms the binary digest before
        // discarding the package's saved originals.
        if !self.applied.load(Ordering::Relaxed) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }
}

fn replace_file(source: &Path, destination: &Path) -> Result<()> {
    let parent = destination.parent().context("Locate package file parent")?;
    fs::create_dir_all(parent)?;
    let mut input = File::open(source)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(&mut input, temp.as_file_mut())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))?;
    }
    temp.as_file().sync_all()?;
    temp.persist(destination)
        .with_context(|| format!("Replace package file {}", destination.display()))?;
    Ok(())
}

fn read_journal(directory: &Path) -> Result<Journal> {
    let journal: Journal =
        serde_json::from_reader(File::open(directory.join("journal.json"))?.take(256 * 1024))?;
    ensure!(
        journal.entries.len() <= MAX_ENTRIES
            && journal.expected_binary.len() == 64
            && journal
                .expected_binary
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
            && semver::Version::parse(&journal.version).is_ok()
            && journal
                .entries
                .iter()
                .all(|entry| allowed_auxiliary(&entry.relative, journal.artifact)),
        "Invalid package recovery manifest"
    );
    Ok(journal)
}

fn restore(root: &Path, directory: &Path, journal: &Journal) -> Result<()> {
    for (index, entry) in journal.entries.iter().enumerate().rev() {
        let destination = checked_path(root, &entry.relative)?;
        if entry.existed {
            let backup = checked_path(&directory.join("backup"), &index.to_string())?;
            replace_file(&backup, &destination)?;
        } else if destination.try_exists()? {
            fs::remove_file(destination)?;
        }
    }
    if let Some(version) = &journal.previous_version {
        set_registry_version(journal.artifact, root, version)?;
    }
    Ok(())
}

fn registry_version(artifact: UpdateArtifact, root: &Path) -> Result<Option<String>> {
    if artifact != UpdateArtifact::WindowsInstaller {
        return Ok(None);
    }
    #[cfg(windows)]
    {
        ensure!(
            registered_windows_install().is_some_and(|path| same_path(&path, root)),
            "The Windows installer registration does not match this installation"
        );
        use windows::{
            Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
            core::w,
        };
        let mut buffer = [0_u16; 512];
        let mut size = std::mem::size_of_val(&buffer) as u32;
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\PrismLauncherRust"),
                w!("DisplayVersion"),
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        ensure!(
            result.0 == 0 && size >= 2,
            "Read installed launcher version: {result:?}"
        );
        let length = buffer
            .iter()
            .position(|&ch| ch == 0)
            .unwrap_or(buffer.len());
        return Ok(Some(String::from_utf16(&buffer[..length])?));
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Err(anyhow::anyhow!("Windows installer updates require Windows"))
    }
}

fn set_registry_version(artifact: UpdateArtifact, root: &Path, version: &str) -> Result<()> {
    if artifact != UpdateArtifact::WindowsInstaller {
        return Ok(());
    }
    #[cfg(windows)]
    {
        ensure!(
            registered_windows_install().is_some_and(|path| same_path(&path, root)),
            "The Windows installer registration does not match this installation"
        );
        use windows::{
            Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW},
            core::w,
        };
        let wide: Vec<_> = version.encode_utf16().chain([0]).collect();
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\PrismLauncherRust"),
                w!("DisplayVersion"),
                REG_SZ.0,
                Some(wide.as_ptr().cast()),
                (wide.len() * 2) as u32,
            )
        };
        ensure!(status.0 == 0, "Set installed launcher version: {status:?}");
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        let _ = (version, root);
        Err(anyhow::anyhow!("Windows installer updates require Windows"))
    }
}

pub(super) fn pending_directories(executable: &Path) -> Result<Vec<PathBuf>> {
    let parent = executable.parent().context("Locate package directory")?;
    let name = executable
        .file_name()
        .context("Locate launcher filename")?
        .to_string_lossy();
    let prefix = format!(".{name}.");
    let mut directories = Vec::new();
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let filename = entry.file_name();
        let filename = filename.to_string_lossy();
        if filename
            .strip_prefix(&prefix)
            .and_then(|tail| tail.strip_suffix(".package"))
            .is_some_and(|pid| pid.parse::<u32>().is_ok())
            && entry.file_type()?.is_dir()
            && entry
                .path()
                .join("package-update-v1")
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.len() == 22)
            && fs::read(entry.path().join("package-update-v1"))
                .is_ok_and(|marker| marker == b"Prism Launcher (Rust)\n")
        {
            directories.push(entry.path());
        }
    }
    Ok(directories)
}

pub(super) fn recover(executable: &Path) -> Result<()> {
    for directory in pending_directories(executable)? {
        if directory.join("journal.json").is_file() {
            let journal = read_journal(&directory)?;
            let root = package_root(executable, journal.artifact)?.canonicalize()?;
            if digest_file(executable)? == journal.expected_binary {
                set_registry_version(journal.artifact, &root, &journal.version)?;
            } else {
                restore(&root, &directory, &journal)?;
            }
        }
        fs::remove_dir_all(directory)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn portable_zip(destination: &mut File, binary: &[u8]) -> Result<()> {
        let mut zip = zip::ZipWriter::new(destination);
        for (name, bytes) in [
            (WINDOWS_EXE, binary),
            ("LICENSE", b"new license".as_slice()),
            ("UPSTREAM-NOTICES.md", b"new notices".as_slice()),
            ("portable.txt", b"".as_slice()),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())?;
            zip.write_all(bytes)?;
        }
        zip.finish()?;
        Ok(())
    }

    #[test]
    fn package_journal_restores_interrupted_update_and_preserves_user_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join(WINDOWS_EXE);
        fs::write(&exe, b"old launcher")?;
        fs::write(dir.path().join("LICENSE"), b"old license")?;
        fs::write(dir.path().join("prism-rust.json"), b"settings")?;
        fs::create_dir(dir.path().join("instances"))?;
        fs::write(dir.path().join("instances/world.dat"), b"world")?;
        let stage = dir.path().join(".PrismLauncher-Rust.exe.123.new");
        let package = dir.path().join(".PrismLauncher-Rust.exe.123.package");
        let update = PackageUpdate::stage(
            &exe,
            package.clone(),
            &stage,
            UpdateArtifact::WindowsPortable,
            "2.0.0",
            |file| portable_zip(file, b"new launcher"),
        )?;
        update.apply()?;
        assert_eq!(fs::read(dir.path().join("LICENSE"))?, b"new license");
        drop(update);
        assert!(package.is_dir());
        recover(&exe)?;
        assert_eq!(fs::read(dir.path().join("LICENSE"))?, b"old license");
        assert!(!dir.path().join("UPSTREAM-NOTICES.md").exists());
        assert!(!package.exists());
        assert_eq!(fs::read(dir.path().join("prism-rust.json"))?, b"settings");
        assert_eq!(fs::read(dir.path().join("instances/world.dat"))?, b"world");
        fs::remove_file(&stage)?;
        let update = PackageUpdate::stage(
            &exe,
            package.clone(),
            &stage,
            UpdateArtifact::WindowsPortable,
            "2.0.0",
            |file| portable_zip(file, b"new launcher"),
        )?;
        update.apply()?;
        fs::rename(stage, &exe)?;
        drop(update);
        recover(&exe)?;
        assert_eq!(fs::read(dir.path().join("LICENSE"))?, b"new license");
        assert_eq!(
            fs::read(dir.path().join("UPSTREAM-NOTICES.md"))?,
            b"new notices"
        );
        assert!(!package.exists());
        Ok(())
    }

    #[test]
    fn portable_zip_rejects_unowned_paths_and_duplicate_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join(WINDOWS_EXE);
        fs::write(&exe, b"old")?;
        for name in ["../outside", "instances/world.dat", "LICENSE"] {
            let result = PackageUpdate::stage(
                &exe,
                dir.path().join("package"),
                &dir.path().join("stage"),
                UpdateArtifact::WindowsPortable,
                "2.0.0",
                |file| {
                    let mut zip = zip::ZipWriter::new(file);
                    zip.start_file("LICENSE", zip::write::SimpleFileOptions::default())?;
                    zip.write_all(b"license")?;
                    zip.start_file(name, zip::write::SimpleFileOptions::default())?;
                    zip.write_all(b"bad")?;
                    zip.finish()?;
                    Ok(())
                },
            );
            assert!(result.is_err(), "{name}");
            assert_eq!(fs::read(&exe)?, b"old");
            assert!(!dir.path().join("package").exists());
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a locally built Windows installer fixture"]
    fn native_installer_extracts_payload_without_changing_registration() -> Result<()> {
        let installer = PathBuf::from(
            std::env::var_os("PRISM_TEST_INSTALLER").context("Missing test installer")?,
        );
        let expected = PathBuf::from(
            std::env::var_os("PRISM_TEST_INSTALLER_BINARY").context("Missing expected binary")?,
        );
        let before = registered_windows_install();
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join(WINDOWS_EXE);
        let staged = dir.path().join("binary.new");
        let package = dir.path().join("package");
        fs::write(&exe, b"old binary")?;
        let update = PackageUpdate::stage(
            &exe,
            package.clone(),
            &staged,
            UpdateArtifact::WindowsInstaller,
            "2.0.0",
            |file| {
                io::copy(&mut File::open(installer)?, file)?;
                Ok(())
            },
        )?;
        assert_eq!(fs::read(&staged)?, fs::read(expected)?);
        assert!(package.join("payload").join(UNINSTALLER).is_file());
        assert_eq!(registered_windows_install(), before);
        assert_eq!(fs::read(exe)?, b"old binary");
        drop(update);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a locally built Windows installer fixture and runs with a private process registry mapping"]
    fn native_installer_updates_private_registration_and_recovers() -> Result<()> {
        // RegOverridePredefKey is process-wide. Run the registry portion in a
        // dedicated test subprocess even when all ignored tests are selected.
        const CHILD_MARKER: &str = "PRISM_TEST_PRIVATE_REGISTRY_CHILD";
        if std::env::var_os(CHILD_MARKER).is_none() {
            let status = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--ignored", "--exact",
                    "system::package_update::tests::native_installer_updates_private_registration_and_recovers",
                    "--nocapture", "--test-threads=1",
                ])
                .env(CHILD_MARKER, "1")
                .status()?;
            ensure!(status.success(), "Isolated registry test failed: {status}");
            return Ok(());
        }
        use std::os::windows::ffi::OsStrExt;
        use windows::{
            Win32::System::Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_ALL_ACCESS, REG_CREATE_KEY_DISPOSITION,
                REG_CREATED_NEW_KEY, REG_OPTION_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
                RegDeleteTreeW, RegOpenKeyExW, RegOverridePredefKey, RegSetValueExW,
            },
            core::{PCWSTR, w},
        };

        // Only this explicitly selected test process uses the temporary mapping.
        // The installer child runs its existing extraction-only mode.
        struct PrivateRegistry {
            name: Vec<u16>,
            key: HKEY,
            overridden: bool,
        }
        impl Drop for PrivateRegistry {
            fn drop(&mut self) {
                unsafe {
                    if self.overridden
                        && RegOverridePredefKey(HKEY_CURRENT_USER, HKEY::default()).0 != 0
                    {
                        let _ = RegCloseKey(self.key);
                        return;
                    }
                    let _ = RegCloseKey(self.key);
                    let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(self.name.as_ptr()));
                }
            }
        }
        let before = registered_windows_install();
        let installer =
            PathBuf::from(std::env::var_os("PRISM_TEST_INSTALLER").context("Missing test installer")?);
        let expected = PathBuf::from(
            std::env::var_os("PRISM_TEST_INSTALLER_BINARY").context("Missing expected binary")?,
        );
        let version =
            std::env::var("PRISM_TEST_INSTALLER_VERSION").context("Missing fixture version")?;
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join(WINDOWS_EXE);
        let stage = dir.path().join("binary.new");
        let package = dir.path().join(format!(".{WINDOWS_EXE}.123.package"));
        fs::write(&exe, b"old binary")?;
        fs::write(dir.path().join("LICENSE"), b"old license")?;
        fs::write(dir.path().join("prism-rust.json"), b"user configuration")?;

        let name: Vec<_> = format!("PrismRustPackageTest-{}", uuid::Uuid::new_v4())
            .encode_utf16()
            .chain([0])
            .collect();
        let mut key = HKEY::default();
        let mut disposition = REG_CREATE_KEY_DISPOSITION::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(name.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_VOLATILE,
                KEY_ALL_ACCESS,
                None,
                &mut key,
                Some(&mut disposition),
            )
            .ok()?;
        }
        if disposition != REG_CREATED_NEW_KEY {
            unsafe {
                let _ = RegCloseKey(key);
            }
            anyhow::bail!("The temporary registry key already existed");
        }
        let mut registry = PrivateRegistry {
            name,
            key,
            overridden: false,
        };
        unsafe {
            RegOverridePredefKey(HKEY_CURRENT_USER, registry.key).ok()?;
        }
        registry.overridden = true;
        assert_eq!(registered_windows_install(), None);
        for (path, name, value) in [
            (
                w!("Software\\PrismLauncherRust"),
                w!("InstallLocation"),
                dir.path()
                    .as_os_str()
                    .encode_wide()
                    .chain([0])
                    .collect::<Vec<_>>(),
            ),
            (
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\PrismLauncherRust"),
                w!("DisplayVersion"),
                "0.0.1".encode_utf16().chain([0]).collect(),
            ),
        ] {
            let mut child = HKEY::default();
            unsafe {
                RegCreateKeyExW(
                    registry.key,
                    path,
                    0,
                    PCWSTR::null(),
                    REG_OPTION_VOLATILE,
                    KEY_ALL_ACCESS,
                    None,
                    &mut child,
                    None,
                )
                .ok()?;
                let bytes = std::slice::from_raw_parts(value.as_ptr().cast(), value.len() * 2);
                let status = RegSetValueExW(child, name, 0, REG_SZ, Some(bytes));
                let _ = RegCloseKey(child);
                status.ok()?;
            }
        }
        let artifact = UpdateArtifact::WindowsInstaller;
        assert_eq!(classify(&exe), artifact);
        assert_eq!(
            registry_version(artifact, dir.path())?.as_deref(),
            Some("0.0.1")
        );
        for publish in [false, true] {
            let update =
                PackageUpdate::stage(&exe, package.clone(), &stage, artifact, &version, |file| {
                    io::copy(&mut File::open(&installer)?, file)?;
                    Ok(())
                })?;
            update.apply()?;
            update.register_version()?;
            assert_eq!(
                registry_version(artifact, dir.path())?.as_deref(),
                Some(version.as_str())
            );
            if publish {
                replace_file(&stage, &exe)?;
            }
            drop(update);
            recover(&exe)?;
            assert!(!package.exists());
            assert_eq!(
                registry_version(artifact, dir.path())?.as_deref(),
                Some(if publish { version.as_str() } else { "0.0.1" })
            );
            assert_eq!(
                fs::read(dir.path().join("prism-rust.json"))?,
                b"user configuration"
            );
            if publish {
                assert_eq!(fs::read(&exe)?, fs::read(&expected)?);
                assert!(dir.path().join(UNINSTALLER).is_file());
                let output = std::process::Command::new(&exe).arg("--version").output()?;
                assert!(output.status.success());
                assert!(String::from_utf8_lossy(&output.stdout).contains(&version));
            } else {
                assert_eq!(fs::read(&exe)?, b"old binary");
                assert_eq!(fs::read(dir.path().join("LICENSE"))?, b"old license");
                assert!(!dir.path().join(UNINSTALLER).exists());
            }
            fs::remove_file(&stage)?;
        }
        let private_name = registry.name.clone();
        drop(registry);
        assert_eq!(registered_windows_install(), before);
        let mut remaining = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(private_name.as_ptr()),
                0,
                KEY_ALL_ACCESS,
                &mut remaining,
            )
        };
        if status.0 == 0 {
            unsafe {
                let _ = RegCloseKey(remaining);
            }
        }
        assert_eq!(status, windows::Win32::Foundation::ERROR_FILE_NOT_FOUND);
        Ok(())
    }

}
