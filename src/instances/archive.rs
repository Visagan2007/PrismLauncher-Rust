use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{self, BufReader, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tempfile::NamedTempFile;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::system::progress::{BatchProgressThrottle, TaskProgress};

use super::{
    CONFIG, Instance, PACK, Store, is_file, load_instance, sorted_entries, validate_label,
    write_config_value,
};
use super::linked_copy::{CopyPolicy, InstanceCopyMode, SymbolicLink, clone_file, create_symbolic_links};

/// Chunk size used when extracting ZIP entries.
const ZIP_BUFFER: usize = 64 * 1024;
const MAX_PRISM_ZIP_ENTRIES: usize = 100_000;
const MAX_PRISM_ZIP_EXPANDED_BYTES: u64 = 16 * 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArchiveKind {
    Modrinth,
    Technic,
    Flame,
    Prism,
    Unknown,
}

impl Store {
    pub(crate) fn inspect_archive(source: &Path) -> Result<ArchiveKind> {
        let archive =
            ZipArchive::new(BufReader::new(File::open(source)?)).context("Read modpack archive")?;
        Ok(archive_kind(&archive))
    }

    pub fn import_zip(&self, source: &Path, name: Option<&str>, group: &str) -> Result<Instance> {
        self.import_zip_with_options(source, name, group, None, None)
    }

    pub(crate) fn import_zip_with_options(
        &self,
        source: &Path,
        name: Option<&str>,
        group: &str,
        icon: Option<&str>,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Instance> {
        let check_cancelled = || -> Result<()> {
            ensure!(
                !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
                "Instance import cancelled"
            );
            Ok(())
        };
        check_cancelled()?;
        let mut archive = ZipArchive::new(BufReader::new(File::open(source)?))
            .context("Read Prism instance ZIP")?;
        let staging = self.stage_with_prefix(".prism-rust-import-")?;
        extract_prism_zip(
            &mut archive,
            staging.path(),
            MAX_PRISM_ZIP_ENTRIES,
            MAX_PRISM_ZIP_EXPANDED_BYTES,
            check_cancelled,
        )?;
        ensure!(
            is_file(&staging.path().join(PACK)),
            "ZIP must contain {PACK} with {CONFIG}"
        );
        let source_name = source
            .file_stem()
            .and_then(|part| part.to_str())
            .unwrap_or("Imported Instance");
        let original = load_instance(
            source_name.to_owned(),
            staging.path().to_owned(),
            String::new(),
        )?;
        let name = name.unwrap_or(&original.name);
        validate_label("Imported instance name", name)?;
        let mut config = super::read_config(staging.path())?;
        let uuid = uuid::Uuid::new_v4().simple().to_string();
        config.set("name", name);
        config.set("uuid", &uuid);
        config.remove("totalTimePlayed");
        config.remove("lastTimePlayed");
        super::write_atomic(
            &staging.path().join(super::CONFIG),
            (config.lines.join("\n") + "\n").as_bytes(),
        )?;
        let _lock = self.lock()?;
        check_cancelled()?;
        if let Some(icon) = icon.filter(|key| *key != "default") {
            validate_label("Imported instance icon", icon)?;
            anyhow::ensure!(super::icon::valid_key(icon), "Invalid imported instance icon");
            write_config_value(staging.path(), "iconKey", icon)?;
        } else {
            let target_key = format!("import-{uuid}");
            if let Some(key) = super::icon::install_bundled_icon_from_dir(
                self.icons_dir(),
                staging.path(),
                &[&original.icon],
                &target_key,
            ) {
                write_config_value(staging.path(), "iconKey", &key)?;
            }
        }
        check_cancelled()?;
        self.commit(staging.path(), name, group)
    }

    #[cfg(test)]
    pub fn export_zip(&self, instance: &Instance, destination: &Path) -> Result<()> {
        self.export_zip_filtered(instance, destination, None)
    }

    pub fn export_zip_filtered(
        &self,
        instance: &Instance,
        destination: &Path,
        included: Option<&[PathBuf]>,
    ) -> Result<()> {
        self.export_zip_filtered_with_progress(
            instance,
            destination,
            included,
            None,
            &AtomicBool::new(false),
        )
    }

    pub fn export_zip_filtered_with_progress(
        &self,
        instance: &Instance,
        destination: &Path,
        included: Option<&[PathBuf]>,
        progress: Option<&Arc<TaskProgress>>,
        cancelled: &AtomicBool,
    ) -> Result<()> {
        let check_cancelled = || -> Result<()> {
            ensure!(
                !cancelled.load(Ordering::Relaxed)
                    && !progress.is_some_and(|p| p.is_cancelled()),
                "Instance export cancelled"
            );
            Ok(())
        };
        check_cancelled()?;
        let _lock = self.lock()?;
        check_cancelled()?;
        let source = self.checked_instance(instance)?;
        ensure!(!destination.exists(), "The ZIP destination already exists");
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        ensure!(
            !parent.starts_with(&source),
            "Cannot export into the instance folder itself"
        );
        let included_set = included.map(|files| {
            files
                .iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect::<std::collections::HashSet<String>>()
        });
        if let Some(p) = progress {
            p.set_details("");
            p.set_progress(0, None);
            p.set_status("Searching for files...");
        }
        let mut entries = Vec::new();
        let mut total_files = 0_u64;
        collect_zip_entries(
            &source,
            Path::new(""),
            included_set.as_ref(),
            &mut entries,
            &mut total_files,
            &check_cancelled,
        )?;
        check_cancelled()?;
        if let Some(p) = progress {
            p.set_status("Adding files...");
            p.set_progress(0, Some(total_files));
            p.set_details(format!("0 out of {total_files} complete"));
        }
        let mut temp = NamedTempFile::new_in(parent)?;
        {
            let mut archive = ZipWriter::new(io::BufWriter::new(temp.as_file_mut()));
            let mut done_files = 0_u64;
            // Small <=4-file exports emit every entry name without throttling.
            let mut throttle = BatchProgressThrottle::new(total_files, 4);
            let mut buffer = vec![0_u8; ZIP_BUFFER];
            for entry in entries {
                check_cancelled()?;
                match entry {
                    ZipExportEntry::Dir(dir_name) => {
                        archive.add_directory(dir_name, SimpleFileOptions::default())?;
                    }
                    ZipExportEntry::File { path, name, size } => {
                        let emitted_start = if let Some(p) = progress
                            && throttle.should_emit_start(done_files, total_files)
                        {
                            p.set_status(format!("Compressing: {name}"));
                            true
                        } else {
                            false
                        };
                        let options = file_options(&name, size);
                        archive.start_file(&name, options)?;
                        let mut file =
                            File::open(&path).with_context(|| format!("Read {}", path.display()))?;
                        loop {
                            check_cancelled()?;
                            let count = match file.read(&mut buffer) {
                                Ok(0) => break,
                                Ok(n) => n,
                                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                                Err(err) => {
                                    return Err(err)
                                        .with_context(|| format!("Read {}", path.display()));
                                }
                            };
                            archive.write_all(&buffer[..count])?;
                        }
                        done_files += 1;
                        if let Some(p) = progress
                            && throttle.should_emit_done(done_files, total_files, emitted_start)
                        {
                            p.set_progress(done_files, Some(total_files));
                            p.set_details(format!("{done_files} out of {total_files} complete"));
                        }
                    }
                }
            }
            check_cancelled()?;
            archive.finish()?.flush()?;
        }
        temp.as_file().sync_all()?;
        check_cancelled()?;
        temp.persist_noclobber(destination)?;
        Ok(())
    }
}

pub(super) fn archive_kind<R: Read + std::io::Seek>(archive: &ZipArchive<R>) -> ArchiveKind {
    // Match the first recognized entry in ZIP order, like InstanceImportTask.
    (0..archive.len())
        .filter_map(|index| archive.name_for_index(index))
        .filter_map(Result::ok)
        .find_map(|name| match name.as_ref() {
            "modrinth.index.json" => Some(ArchiveKind::Modrinth),
            "bin/modpack.jar" | "bin/version.json" => Some(ArchiveKind::Technic),
            "manifest.json" => Some(ArchiveKind::Flame),
            _ if name.rsplit('/').next() == Some(CONFIG) => Some(ArchiveKind::Prism),
            _ => None,
        })
        .unwrap_or(ArchiveKind::Unknown)
}

fn extract_prism_zip<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    destination: &Path,
    max_entries: usize,
    mut remaining_bytes: u64,
    check_cancelled: impl Fn() -> Result<()>,
) -> Result<()> {
    ensure!(
        archive.len() <= max_entries,
        "Prism instance ZIP exceeds the entry limit"
    );
    let prefix = zip_instance_prefix(archive, &check_cancelled)?;
    let mut buffer = [0; ZIP_BUFFER];
    for index in 0..archive.len() {
        check_cancelled()?;
        let item = archive.by_index_raw(index)?;
        let path = safe_zip_path(&item)?;
        let Ok(relative) = path.strip_prefix(&prefix) else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let output = destination.join(relative);
        if item.is_dir() {
            fs::create_dir_all(&output)?;
        } else {
            let size = item.size();
            remaining_bytes = remaining_bytes
                .checked_sub(size)
                .context("Prism instance ZIP exceeds the expanded size limit")?;
            drop(item);
            let mut item = archive.by_index(index)?;
            fs::create_dir_all(output.parent().context("Invalid ZIP entry destination")?)?;
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .open(&output)
                .with_context(|| format!("Extract {}", relative.display()))?;
            let mut unread = size;
            loop {
                check_cancelled()?;
                let count = item.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                unread = unread.checked_sub(count as u64).with_context(|| {
                    format!("ZIP entry {} exceeds its declared size", relative.display())
                })?;
                file.write_all(&buffer[..count])?;
            }
            ensure!(unread == 0, "ZIP entry {} is truncated", relative.display());
        }
    }
    Ok(())
}

pub(super) fn copy_directory(source: &Path, destination: &Path) -> Result<()> {
    copy_directory_filtered_with_progress(
        source,
        destination,
        None,
        None,
        &AtomicBool::new(false),
    )
}

enum CopyEntry {
    Dir(PathBuf),
    File { source: PathBuf, relative: PathBuf, mode: InstanceCopyMode },
    SymbolicDirectory { source: PathBuf, relative: PathBuf },
}

fn collect_copy_entries(
    directory: &Path,
    relative: &Path,
    excluded: Option<&super::PathFilter>,
    policy: Option<&CopyPolicy>,
    entries: &mut Vec<CopyEntry>,
    ancestors: &mut Vec<PathBuf>,
    check_cancelled: &impl Fn() -> Result<()>,
) -> Result<()> {
    let canonical = directory.canonicalize()?;
    ensure!(!ancestors.contains(&canonical), "Circular directory link at {}", directory.display());
    ancestors.push(canonical);
    for child in sorted_entries(directory)? {
        check_cancelled()?;
        let name = child.file_name();
        let relative = relative.join(&name);
        if let Some(pattern) = excluded {
            let path = relative.to_string_lossy();
            #[cfg(windows)]
            let path = path.replace('\\', "/");
            if pattern.is_match(&path) {
                continue;
            }
        }
        let mut source_path = child.path();
        let mut metadata = child.metadata()?;
        if !plain_copy_entry(&metadata) {
            let policy = policy.with_context(|| format!("Cannot copy linked file or directory {}", source_path.display()))?;
            source_path = policy.resolve(&source_path, &relative)?;
            metadata = fs::symlink_metadata(&source_path)?;
            ensure!(plain_copy_entry(&metadata), "Invalid resolved link {}", source_path.display());
        }
        let mode = policy.map_or(InstanceCopyMode::Copy, |p| p.entry_mode(&relative));
        if metadata.is_dir() {
            let link_directory = matches!(mode, InstanceCopyMode::SymbolicLinks { recursive: false, .. });
            let start = entries.len();
            entries.push(CopyEntry::Dir(relative.clone()));
            collect_copy_entries(
                &source_path,
                &relative,
                if link_directory { None } else { excluded },
                policy,
                entries,
                ancestors,
                check_cancelled,
            )?;
            if link_directory {
                entries.truncate(start);
                entries.push(CopyEntry::SymbolicDirectory { source: source_path, relative });
            }
        } else {
            ensure!(
                metadata.is_file(),
                "Cannot copy non-regular file {}",
                source_path.display()
            );
            entries.push(CopyEntry::File { source: source_path, relative, mode });
        }
    }
    ancestors.pop();
    Ok(())
}

pub(super) fn copy_directory_filtered_with_progress(
    source: &Path,
    destination: &Path,
    excluded: Option<&super::PathFilter>,
    progress: Option<&Arc<TaskProgress>>,
    cancelled: &AtomicBool,
) -> Result<()> {
    copy_with_policy(source, destination, excluded, progress, cancelled, None).map(|_| ())
}

pub(super) fn copy_with_policy(
    source: &Path,
    destination: &Path,
    excluded: Option<&super::PathFilter>,
    progress: Option<&Arc<TaskProgress>>,
    cancelled: &AtomicBool,
    policy: Option<&CopyPolicy>,
) -> Result<bool> {
    let check_cancelled = || -> Result<()> {
        ensure!(
            !cancelled.load(Ordering::Relaxed) && !progress.is_some_and(|p| p.is_cancelled()),
            "Instance copy cancelled"
        );
        Ok(())
    };
    check_cancelled()?;
    let mut entries = Vec::new();
    collect_copy_entries(
        source,
        Path::new(""),
        excluded,
        policy,
        &mut entries,
        &mut Vec::new(),
        &check_cancelled,
    )?;
    let total_files = entries.iter().filter(|entry| !matches!(entry, CopyEntry::Dir(_))).count() as u64;
    if let Some(p) = progress {
        p.set_progress(0, Some(total_files));
        p.set_details(format!("0 out of {total_files} complete"));
    }
    let mut done_files = 0_u64;
    let mut throttle = BatchProgressThrottle::new(total_files, 0);
    let mut buffer = vec![0_u8; ZIP_BUFFER];
    let mut links = Vec::new();
    let mut advanced = || {
        done_files += 1;
        if let Some(p) = progress
            && throttle.should_emit_done(done_files, total_files, false)
        {
            p.set_progress(done_files, Some(total_files));
            p.set_details(format!("{done_files} out of {total_files} complete"));
        }
    };
    let mut linked_profile = false;
    for entry in entries {
        check_cancelled()?;
        match entry {
            CopyEntry::Dir(rel) => {
                fs::create_dir(destination.join(rel))?;
                continue;
            }
            CopyEntry::SymbolicDirectory { source, relative } => {
                links.push(SymbolicLink { source, relative, directory: true });
                continue;
            }
            CopyEntry::File { source: src_path, relative, mode } => {
                let dst_path = destination.join(&relative);
                match mode {
                    InstanceCopyMode::SymbolicLinks { .. } if relative == Path::new(PACK) => {
                        // Never send a profile link to the elevated game-file helper.
                        // Without normal symlink privileges keep an independent manifest.
                        match super::linked_copy::create_symbolic_link(&src_path, &dst_path, false) {
                            Ok(()) => linked_profile = true,
                            Err(err) if cfg!(windows) && matches!(err.raw_os_error(), Some(5 | 1314)) => {
                                fs::copy(&src_path, &dst_path)?;
                            }
                            Err(err) => return Err(err).context("Link instance component profile"),
                        }
                    }
                    InstanceCopyMode::SymbolicLinks { .. } => {
                        links.push(SymbolicLink { source: src_path, relative, directory: false });
                        continue;
                    }
                    InstanceCopyMode::HardLinks { .. } => fs::hard_link(&src_path, &dst_path)
                        .with_context(|| format!("Create hard link to {}", src_path.display()))?,
                    InstanceCopyMode::Clone => clone_file(&src_path, &dst_path)
                        .with_context(|| format!("Clone {}", src_path.display()))?,
                    InstanceCopyMode::Copy => {
                        let mut src = File::open(&src_path)?;
                        let mut dst = File::options()
                            .write(true)
                            .create_new(true)
                            .open(&dst_path)?;
                        loop {
                            check_cancelled()?;
                            let count = match src.read(&mut buffer) {
                                Ok(0) => break,
                                Ok(n) => n,
                                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                                Err(err) => return Err(err.into()),
                            };
                            dst.write_all(&buffer[..count])?;
                        }
                        #[cfg(unix)]
                        {
                            let perms = src.metadata()?.permissions();
                            fs::set_permissions(&dst_path, perms)?;
                        }
                    }
                }
            }
        }
        advanced();
    }
    create_symbolic_links(destination, &links, &check_cancelled, advanced)?;
    check_cancelled()?;
    Ok(linked_profile || !links.is_empty())
}

pub(crate) fn plain_copy_entry(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !metadata.is_symlink()
}

pub(super) fn safe_zip_path<R: Read>(item: &zip::read::ZipFile<'_, R>) -> Result<PathBuf> {
    let name = item.name()?;
    let mode = item.unix_mode().unwrap_or_default() & 0o170000;
    ensure!(
        matches!(mode, 0 | 0o040000 | 0o100000),
        "Unsupported ZIP entry {}",
        name
    );
    ensure!(
        !(name.contains('\\') || cfg!(windows) && name.contains(':')),
        "Unsafe ZIP entry {}",
        name
    );
    let path = item
        .enclosed_name()
        .with_context(|| format!("Unsafe ZIP entry {name}"))?;
    ensure!(
        path.components()
            .all(|part| matches!(part, Component::Normal(_))),
        "Unsafe ZIP entry {}",
        name,
    );
    Ok(path)
}

fn zip_instance_prefix<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    check_cancelled: impl Fn() -> Result<()>,
) -> Result<PathBuf> {
    let mut configs = Vec::new();
    let mut profiles = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        check_cancelled()?;
        // Only names and modes are needed here; `_raw` skips building a decompressor per entry.
        let item = archive.by_index_raw(index)?;
        let path = safe_zip_path(&item)?;
        if item.is_dir() {
            continue;
        }
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
            if name == CONFIG {
                configs.push(parent.to_owned());
            } else if name == PACK {
                profiles.insert(parent.to_owned());
            }
        }
    }
    configs.retain(|candidate| profiles.contains(candidate));
    configs.sort_by_key(|path| path.components().count());
    let prefix = configs
        .first()
        .with_context(|| format!("ZIP must contain {CONFIG} and {PACK}"))?;
    ensure!(
        configs
            .iter()
            .skip(1)
            .all(|candidate| candidate.starts_with(prefix)),
        "ZIP contains multiple Prism instances",
    );
    Ok(prefix.clone())
}

fn zip_name(path: &Path) -> Result<String> {
    path.components()
        .map(|part| {
            part.as_os_str()
                .to_str()
                .context("ZIP entry name is not valid UTF-8")
        })
        .collect::<Result<Vec<_>>>()
        .map(|components| components.join("/"))
}

/// Formats that are already compressed; deflating them again only burns CPU.
fn is_precompressed(name: &str) -> bool {
    const EXTENSIONS: &[&str] = &[
        "jar", "zip", "mrpack", "png", "jpg", "jpeg", "webp", "gif", "ogg", "mp3", "mp4", "gz",
        "xz", "zst", "bz2", "7z", "rar",
    ];
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

fn file_options(name: &str, size: u64) -> SimpleFileOptions {
    let method = if is_precompressed(name) {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    };
    // ZIP64 only where it can matter, instead of bloating every entry.
    SimpleFileOptions::default()
        .compression_method(method)
        .large_file(size >= 0x7FFF_FFFF)
}

enum ZipExportEntry {
    Dir(String),
    File {
        path: PathBuf,
        name: String,
        size: u64,
    },
}

fn collect_zip_entries(
    source: &Path,
    relative: &Path,
    included: Option<&std::collections::HashSet<String>>,
    entries: &mut Vec<ZipExportEntry>,
    total_files: &mut u64,
    check_cancelled: &impl Fn() -> Result<()>,
) -> Result<()> {
    for child in sorted_entries(&source.join(relative))? {
        check_cancelled()?;
        let rel_child = relative.join(child.file_name());
        let name = zip_name(&rel_child)?;
        let kind = child.file_type()?;
        if kind.is_dir() {
            let dir_needed = match included {
                None => true,
                Some(set) => {
                    let prefix = format!("{name}/");
                    set.iter().any(|p| p.starts_with(&prefix))
                }
            };
            if dir_needed {
                ensure!(
                    plain_copy_entry(&child.metadata()?),
                    "Cannot export linked directory {}",
                    child.path().display()
                );
                entries.push(ZipExportEntry::Dir(format!("{name}/")));
                collect_zip_entries(
                    source,
                    &rel_child,
                    included,
                    entries,
                    total_files,
                    check_cancelled,
                )?;
            }
        } else {
            let file_needed = match included {
                None => true,
                Some(set) => set.contains(&name),
            };
            // Files that are not exported are not inspected, so an unrelated
            // symlink cannot make a filtered export fail.
            if !file_needed {
                continue;
            }
            ensure!(
                kind.is_file(),
                "Cannot export non-regular file {}",
                child.path().display()
            );
            let metadata = child.metadata()?;
            ensure!(
                plain_copy_entry(&metadata),
                "Cannot export linked file {}",
                child.path().display()
            );
            entries.push(ZipExportEntry::File {
                path: child.path(),
                name,
                size: metadata.len(),
            });
            *total_files += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn prism_zip_respects_entry_and_combined_byte_limits() -> Result<()> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for name in [CONFIG, PACK] {
            writer.start_file(name, SimpleFileOptions::default())?;
            writer.write_all(b"example")?;
        }
        let mut archive = ZipArchive::new(writer.finish()?)?;
        let destination = tempfile::tempdir()?;

        let too_many = extract_prism_zip(&mut archive, destination.path(), 1, 14, || Ok(()));
        assert!(too_many.is_err());
        assert_eq!(fs::read_dir(destination.path())?.count(), 0);

        let too_large = extract_prism_zip(&mut archive, destination.path(), 2, 13, || Ok(()));
        assert!(too_large.is_err());
        assert!(!destination.path().join(PACK).exists());

        let another_destination = tempfile::tempdir()?;
        extract_prism_zip(&mut archive, another_destination.path(), 2, 14, || Ok(()))?;
        assert_eq!(fs::read(another_destination.path().join(PACK))?, b"example");
        Ok(())
    }

    #[test]
    fn export_zip_filtered_with_progress_reports_phases_and_aborts_without_publishing() -> Result<()> {
        use crate::system::progress::TaskProgress;
        use std::sync::{Arc, Mutex};

        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("launcher"))?;
        let instance = store.create("Zip Progress", "", "1.21.1", "default")?;
        let game = instance.game_dir();
        fs::create_dir_all(game.join("config"))?;
        fs::create_dir_all(game.join("mods"))?;
        fs::write(game.join("config/big.txt"), vec![b'a'; 80 * 1024])?;
        fs::write(game.join("mods/example.jar"), b"jarbytes")?;

        let seen = Arc::new(Mutex::new(Vec::<(String, String, u64, Option<u64>)>::new()));
        let seen_wake = Arc::clone(&seen);
        let prog_cell = Arc::new(Mutex::new(None::<Arc<TaskProgress>>));
        let prog_wake = Arc::clone(&prog_cell);
        let progress = TaskProgress::with_wake(Arc::new(move || {
            let p = prog_wake.lock().unwrap().clone();
            if let Some(p) = p {
                let s = p.snapshot();
                seen_wake
                    .lock()
                    .unwrap()
                    .push((s.status, s.details, s.current, s.total));
            }
        }));
        *prog_cell.lock().unwrap() = Some(Arc::clone(&progress));

        let dest = temp.path().join("exported.zip");
        let cancel = progress.cancelled_arc();
        store.export_zip_filtered_with_progress(&instance, &dest, None, Some(&progress), &cancel)?;
        assert!(dest.is_file());

        let events = seen.lock().unwrap().clone();
        assert!(events.iter().any(|(s, _, _, _)| s == "Searching for files..."));
        assert!(events.iter().any(|(s, _, _, _)| s == "Adding files..."));
        assert!(
            events
                .iter()
                .any(|(s, _, _, _)| s == "Compressing: minecraft/config/big.txt")
        );
        assert!(
            events
                .iter()
                .any(|(s, _, _, _)| s == "Compressing: minecraft/mods/example.jar")
        );
        let snap = progress.snapshot();
        let total = snap.total.expect("total files");
        assert!(total >= 4);
        assert_eq!(snap.current, total);
        assert_eq!(snap.details, format!("{total} out of {total} complete"));
        assert!(events.iter().any(|(_, d, _, _)| d == &format!("0 out of {total} complete")));

        // Aborting on Compressing leaves zero destination .zip or leftover temp files.
        let abort_dir = temp.path().join("abort-out");
        fs::create_dir_all(&abort_dir)?;
        let abort_dest = abort_dir.join("aborted.zip");
        let abort_cell = Arc::new(Mutex::new(None::<Arc<TaskProgress>>));
        let abort_wake = Arc::clone(&abort_cell);
        let abort_progress = TaskProgress::with_wake(Arc::new(move || {
            let p = abort_wake.lock().unwrap().clone();
            if let Some(p) = p
                && !p.is_cancelled()
                && p.snapshot().status.starts_with("Compressing: ")
            {
                p.abort();
            }
        }));
        *abort_cell.lock().unwrap() = Some(Arc::clone(&abort_progress));
        let abort_cancel = abort_progress.cancelled_arc();
        let err = store
            .export_zip_filtered_with_progress(
                &instance,
                &abort_dest,
                None,
                Some(&abort_progress),
                &abort_cancel,
            )
            .unwrap_err();
        assert!(err.to_string().to_lowercase().contains("cancel"));
        assert!(!abort_dest.exists());
        assert_eq!(fs::read_dir(&abort_dir)?.count(), 0);
        Ok(())
    }

    #[test]
    fn export_zip_and_copy_directory_throttle_intermediate_wakes_on_many_files() -> Result<()> {
        use crate::system::progress::TaskProgress;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("launcher"))?;
        let instance = store.create("Many Files", "", "1.21.1", "default")?;
        let game = instance.game_dir();
        fs::create_dir_all(game.join("config"))?;
        const EXTRA_FILES: usize = 30;
        for i in 0..EXTRA_FILES {
            fs::write(game.join(format!("config/f{i:02}.txt")), b"payload")?;
        }

        let zip_wakes = Arc::new(AtomicUsize::new(0));
        let zip_wakes_cb = Arc::clone(&zip_wakes);
        let zip_progress = TaskProgress::with_wake(Arc::new(move || {
            zip_wakes_cb.fetch_add(1, Ordering::Relaxed);
        }));
        let zip_dest = temp.path().join("many.zip");
        let cancel = zip_progress.cancelled_arc();
        store.export_zip_filtered_with_progress(
            &instance,
            &zip_dest,
            None,
            Some(&zip_progress),
            &cancel,
        )?;
        let zip_snap = zip_progress.snapshot();
        let total = zip_snap.total.expect("zip total");
        assert!(total >= EXTRA_FILES as u64);
        assert_eq!(zip_snap.current, total);
        assert_eq!(zip_snap.details, format!("{total} out of {total} complete"));
        let observed_zip_wakes = zip_wakes.load(Ordering::Relaxed);
        assert!(
            observed_zip_wakes < (2 * total as usize),
            "expected throttled zip export wakes < {}, got {observed_zip_wakes}",
            2 * total
        );

        let copy_wakes = Arc::new(AtomicUsize::new(0));
        let copy_wakes_cb = Arc::clone(&copy_wakes);
        let copy_progress = TaskProgress::with_wake(Arc::new(move || {
            copy_wakes_cb.fetch_add(1, Ordering::Relaxed);
        }));
        let copy_dest = temp.path().join("copied");
        fs::create_dir_all(&copy_dest)?;
        let copy_cancel = copy_progress.cancelled_arc();
        copy_directory_filtered_with_progress(
            &instance.path,
            &copy_dest,
            None,
            Some(&copy_progress),
            &copy_cancel,
        )?;
        let copy_snap = copy_progress.snapshot();
        let copy_total = copy_snap.total.expect("copy total");
        assert_eq!(copy_total, total);
        assert_eq!(copy_snap.current, copy_total);
        assert_eq!(
            copy_snap.details,
            format!("{copy_total} out of {copy_total} complete")
        );
        let observed_copy_wakes = copy_wakes.load(Ordering::Relaxed);
        assert!(
            observed_copy_wakes < copy_total as usize,
            "expected throttled copy wakes < {copy_total}, got {observed_copy_wakes}"
        );
        Ok(())
    }
}
