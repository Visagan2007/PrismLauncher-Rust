use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, ensure};
use flate2::read::MultiGzDecoder;
use zip::ZipArchive;

use super::manifest::{self, MAX_ENTRIES, MAX_FILE_BYTES, MAX_TOTAL_BYTES, RuntimeLink};
use super::{RuntimeSystem, check_cancelled, copy_hash, create_runtime_links, set_executable};

pub(super) fn unpack(
    archive: File,
    tar_gz: bool,
    root: &Path,
    system: RuntimeSystem,
    cancelled: &AtomicBool,
) -> Result<(PathBuf, PathBuf)> {
    let mut layout = ArchiveLayout {
        root,
        cancelled,
        entries: BTreeSet::new(),
        tree: BTreeMap::new(),
        executable: Vec::new(),
        links: Vec::new(),
        bytes: 0,
    };
    if tar_gz {
        let mut archive = tar::Archive::new(MultiGzDecoder::new(BufReader::new(archive)));
        for entry in archive.entries()? {
            check_cancelled(cancelled)?;
            let mut entry = entry?;
            let path = entry
                .path()?
                .to_str()
                .context("Java archive path is not UTF-8")?
                .to_owned();
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                layout.directory(&path)?;
            } else if kind.is_file() {
                let size = entry.size();
                let executable = entry.header().mode()? & 0o111 != 0;
                layout.file(&path, size, executable, &mut entry)?;
            } else if kind.is_symlink() {
                let target = entry
                    .link_name()?
                    .context("Java archive link has no target")?;
                layout.link(
                    &path,
                    target.to_str().context("Java link target is not UTF-8")?,
                )?;
            } else {
                anyhow::bail!("Unsupported entry in Java archive at {path:?}");
            }
        }
    } else {
        let mut archive = ZipArchive::new(BufReader::new(archive))?;
        ensure!(
            archive.len() <= MAX_ENTRIES,
            "Too many files in Java archive"
        );
        for index in 0..archive.len() {
            check_cancelled(cancelled)?;
            let mut entry = archive.by_index(index)?;
            let path = entry.name()?.into_owned();
            let mode = entry
                .unix_mode()
                .unwrap_or(if system == RuntimeSystem::Windows {
                    0
                } else {
                    0o755
                });
            if entry.is_dir() {
                layout.directory(&path)?;
            } else if entry.is_symlink() {
                let mut target = String::new();
                entry.take(241).read_to_string(&mut target)?;
                layout.link(&path, &target)?;
            } else {
                ensure!(
                    matches!(mode & 0o170000, 0 | 0o100000),
                    "Unsupported entry in Java archive at {path:?}"
                );
                let size = entry.size();
                layout.file(&path, size, mode & 0o111 != 0, &mut entry)?;
            }
        }
    }
    layout.finish(system)
}

struct ArchiveLayout<'a> {
    root: &'a Path,
    cancelled: &'a AtomicBool,
    entries: BTreeSet<String>,
    tree: BTreeMap<String, (String, bool)>,
    executable: Vec<PathBuf>,
    links: Vec<RuntimeLink>,
    bytes: u64,
}

impl ArchiveLayout<'_> {
    fn entry(&mut self, name: &str, directory: bool) -> Result<PathBuf> {
        let name = name.strip_prefix("./").unwrap_or(name);
        let name = if directory {
            name.trim_end_matches('/')
        } else {
            name
        };
        let components = manifest::path_components(name)?;
        ensure!(
            self.entries.insert(name.to_ascii_lowercase()),
            "Duplicate entry in Java archive at {name:?}"
        );
        let mut prefix = String::new();
        for (index, part) in components.iter().enumerate() {
            if index > 0 {
                prefix.push('/');
            }
            prefix.push_str(part);
            let is_dir = directory || index + 1 < components.len();
            let previous = self
                .tree
                .entry(prefix.to_ascii_lowercase())
                .or_insert_with(|| (prefix.clone(), is_dir));
            ensure!(
                previous.0 == prefix && previous.1 == is_dir,
                "Conflicting Java archive path {prefix:?}"
            );
        }
        ensure!(
            self.tree.len() <= MAX_ENTRIES,
            "Too many paths in Java archive"
        );
        Ok(name.into())
    }

    fn directory(&mut self, name: &str) -> Result<()> {
        if !matches!(name, "." | "./") {
            let path = self.entry(name, true)?;
            fs::create_dir_all(self.root.join(path))?;
        }
        Ok(())
    }

    fn file(
        &mut self,
        name: &str,
        size: u64,
        executable: bool,
        reader: &mut impl Read,
    ) -> Result<()> {
        ensure!(
            size <= MAX_FILE_BYTES && size <= MAX_TOTAL_BYTES - self.bytes,
            "Managed Java archive is too large"
        );
        let path = self.entry(name, false)?;
        let destination = self.root.join(&path);
        fs::create_dir_all(
            destination
                .parent()
                .context("Missing Java archive parent directory")?,
        )?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)?;
        let (written, _) = copy_hash(reader, &mut file, size, self.cancelled)?;
        ensure!(written == size, "Truncated Java runtime file {name:?}");
        self.bytes += written;
        if written > 0 && (executable || path.ends_with("bin/java.exe")) {
            if executable {
                set_executable(&destination)?;
            }
            self.executable.push(path);
        }
        Ok(())
    }

    fn link(&mut self, name: &str, target: &str) -> Result<()> {
        let path = self.entry(name, false)?;
        fs::create_dir_all(
            self.root
                .join(path.parent().context("Missing Java link parent")?),
        )?;
        let path = path.to_str().context("Java link path is not UTF-8")?;
        self.links
            .push(manifest::runtime_link(path.to_owned(), target)?);
        Ok(())
    }

    fn finish(self, system: RuntimeSystem) -> Result<(PathBuf, PathBuf)> {
        let (payload, java) = match manifest::java_path(
            self.executable.iter().map(PathBuf::as_path),
            system,
        ) {
            Ok(java) => (self.root.to_owned(), java),
            Err(error) => {
                let first = self.entries.first().context("The Java archive is empty")?;
                let prefix = first
                    .split('/')
                    .next()
                    .context("Missing Java archive root")?;
                let prefix = self
                    .tree
                    .get(prefix)
                    .filter(|entry| entry.1)
                    .map(|entry| Path::new(&entry.0))
                    .context("Missing Java archive runtime directory")?;
                let contained = |path: &Path| matches!(path.components().next(), Some(Component::Normal(first)) if prefix == Path::new(first));
                ensure!(
                    self.tree
                        .values()
                        .all(|(path, _)| contained(Path::new(path)))
                        && self.links.iter().all(|link| contained(&link.resolved)),
                    "The Java archive contains files outside its runtime directory"
                );
                let java = manifest::java_path(
                    self.executable
                        .iter()
                        .filter_map(|path| path.strip_prefix(prefix).ok()),
                    system,
                )
                .context(error)?;
                (self.root.join(prefix), java)
            }
        };
        ensure!(
            system != RuntimeSystem::Windows || self.links.is_empty(),
            "Links in Windows Java archives are unsupported"
        );
        for link in &self.links {
            ensure!(
                !link.path.starts_with(&link.resolved),
                "Managed Java link targets an ancestor directory"
            );
        }
        create_runtime_links(self.root, &self.links, self.cancelled)?;
        Ok((payload, java))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    #[test]
    fn unpacks_wrapped_tar_runtimes_and_rejects_escaping_links() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let cancelled = AtomicBool::new(false);
        for invalid in [false, true] {
            let payload = scratch.path().join(format!("payload-{invalid}"));
            fs::create_dir(&payload)?;
            let mut bundle = tempfile::tempfile()?;
            {
                let writer = GzEncoder::new(&mut bundle, Compression::fast());
                let mut archive = tar::Builder::new(writer);
                let mut header = tar::Header::new_gnu();
                header.set_mode(0o755);
                header.set_size(4);
                archive.append_data(&mut header, "jdk8-jre/bin/java", &b"java"[..])?;
                if invalid {
                    let mut link = tar::Header::new_gnu();
                    link.set_entry_type(tar::EntryType::Symlink);
                    link.set_size(0);
                    archive.append_link(&mut link, "jdk8-jre/lib/escape", "../../outside")?;
                }
                archive.into_inner()?.finish()?;
            }
            std::io::Seek::rewind(&mut bundle)?;
            let result = unpack(bundle, true, &payload, RuntimeSystem::Linux, &cancelled);
            if invalid {
                assert!(result.is_err());
                assert!(!scratch.path().join("outside").exists());
            } else {
                let (runtime, java) = result?;
                assert_eq!(runtime, payload.join("jdk8-jre"));
                assert_eq!(java, Path::new("bin/java"));
                assert_eq!(fs::read(runtime.join(&java))?, b"java");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(
                        fs::metadata(runtime.join(java))?.permissions().mode() & 0o111,
                        0o111
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn rejects_zip_entries_that_escape_or_alias_the_runtime() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancelled = AtomicBool::new(false);
        for invalid in ["../outside", "runtime/BIN/alias.exe"] {
            let payload = tempfile::tempdir_in(dir.path())?;
            let mut zip = zip::ZipWriter::new(tempfile::tempfile()?);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("runtime/bin/java.exe", options)?;
            zip.write_all(b"java")?;
            zip.start_file(invalid, options)?;
            zip.write_all(b"unexpected")?;
            let mut zip = zip.finish()?;
            std::io::Seek::rewind(&mut zip)?;
            assert!(
                unpack(
                    zip,
                    false,
                    payload.path(),
                    RuntimeSystem::Windows,
                    &cancelled
                )
                .is_err()
            );
            assert!(!dir.path().join("outside").exists());
        }
        Ok(())
    }
}
