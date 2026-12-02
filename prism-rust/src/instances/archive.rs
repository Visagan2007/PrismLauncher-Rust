use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{self, BufReader, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::NamedTempFile;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::{
    CONFIG, Instance, PACK, Store, is_file, load_instance, sorted_entries, validate_label,
    write_config_value,
};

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
        let archive = ZipArchive::new(File::open(source)?).context("Read modpack archive")?;
        // Match the first recognized entry in ZIP order, like InstanceImportTask.
        Ok((0..archive.len())
            .filter_map(|index| archive.name_for_index(index))
            .find_map(|name| match name {
                "modrinth.index.json" => Some(ArchiveKind::Modrinth),
                "bin/modpack.jar" | "bin/version.json" => Some(ArchiveKind::Technic),
                "manifest.json" => Some(ArchiveKind::Flame),
                _ if name.rsplit('/').next() == Some(CONFIG) => Some(ArchiveKind::Prism),
                _ => None,
            })
            .unwrap_or(ArchiveKind::Unknown))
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
        write_config_value(staging.path(), "name", name)?;
        let _lock = self.lock()?;
        check_cancelled()?;
        if let Some(icon) = icon {
            validate_label("Imported instance icon", icon)?;
            write_config_value(staging.path(), "iconKey", icon)?;
        } else {
            let mut installed_existing = false;
            if !matches!(original.icon.as_str(), "" | "default")
                && let Some(found) = super::icon::find_best_icon_in(staging.path(), &original.icon)
                    .or_else(|| {
                        super::icon::find_best_icon_in(
                            &staging.path().join("icons"),
                            &original.icon,
                        )
                    })
            {
                installed_existing =
                    super::icon::install_icon_file(self.icons_dir(), &found, &original.icon, true)
                        .is_ok();
            }
            if !installed_existing {
                let target_key = super::icon::sanitize_icon_key(
                    &format!("Zip_{name}_Icon"),
                    "imported_icon",
                );
                if let Some(installed_key) = super::icon::install_bundled_icon_from_dir(
                    self.icons_dir(),
                    staging.path(),
                    &[],
                    &target_key,
                ) {
                    write_config_value(staging.path(), "iconKey", &installed_key)?;
                }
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
        let _lock = self.lock()?;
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
        let mut temp = NamedTempFile::new_in(parent)?;
        let mut archive = ZipWriter::new(temp.as_file_mut());
        let included_set = included.map(|files| {
            files
                .iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect::<std::collections::HashSet<String>>()
        });
        export_children(&mut archive, &source, Path::new(""), included_set.as_ref())?;
        archive.finish()?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(destination)?;
        Ok(())
    }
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
    copy_directory_filtered(source, destination, Path::new(""), None)
}

pub(super) fn copy_directory_filtered(
    source: &Path,
    destination: &Path,
    relative: &Path,
    excluded: Option<&regex::Regex>,
) -> Result<()> {
    for child in sorted_entries(source)? {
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
        let source_path = child.path();
        let destination_path = destination.join(name);
        let metadata = child.metadata()?;
        ensure!(
            plain_copy_entry(&metadata),
            "Cannot copy linked file or directory {}",
            source_path.display()
        );
        if metadata.is_dir() {
            fs::create_dir(&destination_path)?;
            copy_directory_filtered(&source_path, &destination_path, &relative, excluded)?;
        } else {
            ensure!(
                metadata.is_file(),
                "Cannot copy non-regular file {}",
                source_path.display()
            );
            fs::copy(&source_path, &destination_path)?;
        }
    }
    Ok(())
}

pub(super) fn plain_copy_entry(metadata: &fs::Metadata) -> bool {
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
    let mode = item.unix_mode().unwrap_or_default() & 0o170000;
    ensure!(
        matches!(mode, 0 | 0o040000 | 0o100000),
        "Unsupported ZIP entry {}",
        item.name()
    );
    ensure!(
        !(item.name().contains('\\') || cfg!(windows) && item.name().contains(':')),
        "Unsafe ZIP entry {}",
        item.name()
    );
    let path = item
        .enclosed_name()
        .with_context(|| format!("Unsafe ZIP entry {}", item.name()))?;
    ensure!(
        path.components()
            .all(|part| matches!(part, Component::Normal(_))),
        "Unsafe ZIP entry {}",
        item.name(),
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

fn export_children<W: Write + Seek>(
    archive: &mut ZipWriter<W>,
    source: &Path,
    relative: &Path,
    included: Option<&std::collections::HashSet<String>>,
) -> Result<()> {
    for child in sorted_entries(&source.join(relative))? {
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
                archive.add_directory(format!("{name}/"), SimpleFileOptions::default())?;
                export_children(archive, source, &rel_child, included)?;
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
            let options = file_options(&name, metadata.len());
            archive.start_file(name, options)?;
            let path = child.path();
            let mut file = File::open(&path).with_context(|| format!("Read {}", path.display()))?;
            io::copy(&mut file, archive)?;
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
}
