use super::*;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::Read;

const RECORD: &str = "deletion.json";
const SHORTCUTS: &str = "instance-shortcuts";
pub(crate) const EMPTY_HISTORY: &str = "There is no deleted instance to restore";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeleteMode {
    Trash,
    Permanent,
}

pub(crate) struct RestoredInstance {
    pub instance: Instance,
    pub shortcut_errors: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Deletion {
    id: String,
    group: String,
    removed_at: u128,
    #[serde(default)]
    native: bool,
    #[serde(default)]
    native_id: Option<OsString>,
    #[serde(default)]
    shortcuts: Vec<DeletedShortcut>,
}

impl Deletion {
    fn stored_instance(&self, slot: &Path) -> PathBuf {
        if self.native {
            slot.join("payload").join(&self.id)
        } else {
            slot.join("instance")
        }
    }

    fn save(&self, slot: &Path) -> Result<()> {
        write_atomic(&slot.join(RECORD), &serde_json::to_vec(self)?)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct RegisteredShortcut {
    path: PathBuf,
    fingerprint: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct DeletedShortcut {
    shortcut: RegisteredShortcut,
    id: OsString,
}

impl Store {
    /// Returns a stable target for shortcuts, including old instances that lack a UUID.
    pub(crate) fn shortcut_target(&self, instance: &Instance) -> Result<uuid::Uuid> {
        let _lock = self.lock()?;
        let folder = self.checked_instance(instance)?;
        ensure_instance_uuid(&folder)?;
        let value = read_config(&folder)?
            .get("uuid")
            .context("Missing instance UUID")?;
        Ok(uuid::Uuid::parse_str(&value)?)
    }

    pub(crate) fn register_shortcut(&self, instance: &Instance, path: &Path) -> Result<()> {
        let _lock = self.lock()?;
        let folder = self.checked_instance(instance)?;
        let key = read_config(&folder)?
            .get("uuid")
            .context("Missing instance UUID")?;
        let id = uuid::Uuid::parse_str(&key)?;
        let name = path.file_name().context("Missing shortcut name")?;
        let parent = path.parent().context("Missing shortcut directory")?;
        let path = fs::canonicalize(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        })?
        .join(name);
        let fingerprint = fingerprint_shortcut(&path)?;
        let registry = self.shortcut_registry_path(id);
        let directory = registry.parent().expect("registry has a parent directory");
        fs::create_dir_all(directory)?;
        ensure!(
            is_directory(directory),
            "Invalid shortcut registry directory"
        );
        let mut entries = self.shortcut_registrations(id)?;
        entries.retain(|entry| entry.path != path);
        entries.push(RegisteredShortcut { path, fingerprint });
        write_atomic(&registry, &serde_json::to_vec(&entries)?)
    }

    fn shortcut_registry_path(&self, id: uuid::Uuid) -> PathBuf {
        self.root
            .join(SHORTCUTS)
            .join(format!("{}.json", id.simple()))
    }

    fn shortcut_registrations(&self, id: uuid::Uuid) -> Result<Vec<RegisteredShortcut>> {
        read_optional(&self.shortcut_registry_path(id))?
            .map(|raw| serde_json::from_str(&raw).context("Read instance shortcut registry"))
            .unwrap_or_else(|| Ok(Vec::new()))
    }

    pub(crate) fn registered_shortcut_count(&self, instance: &Instance) -> usize {
        instance
            .persisted_uuid()
            .and_then(|id| self.shortcut_registrations(id).ok())
            .map_or(0, |entries| {
                entries.iter().filter(|entry| entry.path.exists()).count()
            })
    }

    #[cfg(test)]
    pub(crate) fn delete_with_local_undo(&self, instance: &Instance) -> Result<()> {
        self.delete_instance_impl(instance, DeleteMode::Trash, false)?;
        Ok(())
    }

    pub(crate) fn delete_instance(
        &self,
        instance: &Instance,
        mode: DeleteMode,
    ) -> Result<Vec<String>> {
        self.delete_instance_impl(instance, mode, native_available())
    }

    fn delete_instance_impl(
        &self,
        instance: &Instance,
        mode: DeleteMode,
        native: bool,
    ) -> Result<Vec<String>> {
        let _lock = self.lock()?;
        let source = self.checked_instance(instance)?;
        let id = read_config(&source)
            .ok()
            .and_then(|config| uuid::Uuid::parse_str(&config.get("uuid")?).ok());
        let mut errors = Vec::new();
        let shortcuts = id
            .map(|id| self.shortcut_registrations(id))
            .transpose()
            .unwrap_or_else(|error| {
                errors.push(format!("{error:#}"));
                None
            })
            .unwrap_or_default();
        let scoped = self.for_instance(instance)?;
        let trash = scoped.trash_dir()?;
        let slot = Builder::new().prefix("deleted-").tempdir_in(&trash)?;
        let mut deletion = Deletion {
            id: instance.id.clone(),
            group: self.read_groups()?.group_for(&instance.id),
            removed_at: SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
            native: native && mode == DeleteMode::Trash && plain_copy_entry(&source.symlink_metadata()?),
            native_id: None,
            shortcuts: Vec::new(),
        };
        let stored = deletion.stored_instance(slot.path());
        if deletion.native {
            fs::create_dir(slot.path().join("payload"))?;
        }
        deletion.save(slot.path())?;
        fs::rename(&source, &stored)?;
        if let Err(error) = self.update_group(&instance.id, "") {
            if let Err(rollback) = fs::rename(&stored, &source) {
                let _ = slot.keep();
                return Err(error.context(format!(
                    "Could not restore the instance after updating its group. Its data is at {} ({rollback})",
                    stored.display()
                )));
            }
            return Err(error);
        }
        let slot = slot.keep();

        if deletion.native {
            match recycle_instance(&stored) {
                Ok(Some(id)) => {
                    deletion.native_id = Some(id);
                    deletion.save(&slot)?;
                }
                Ok(None) => {}
                Err(error) => {
                    errors.push(format!("System trash is unavailable. The instance can still be restored from Prism. {error}"));
                }
            }
        } else if mode == DeleteMode::Permanent {
            remove_instance_path(&stored).context("Permanently delete the instance files")?;
        }

        for shortcut in shortcuts {
            let entry = match fs::symlink_metadata(&shortcut.path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Ok(_) => remove_shortcut(shortcut.clone(), mode, native),
                Err(error) => Err(error.into()),
            };
            match entry {
                Ok(Some(removed)) => {
                    deletion.shortcuts.push(removed);
                    deletion.save(&slot)?;
                }
                Ok(None) => {}
                Err(error) => errors.push(format!("{}: {error:#}", shortcut.path.display())),
            }
        }
        if mode == DeleteMode::Permanent {
            if let Some(id) = id {
                let _ = fs::remove_file(self.shortcut_registry_path(id));
            }
            let _ = fs::remove_file(slot.join(RECORD));
            let _ = fs::remove_dir(slot);
        }
        Ok(errors)
    }

    fn deletion_history(&self) -> Result<Vec<(Deletion, PathBuf, PathBuf)>> {
        let mut history = Vec::new();
        for root in self.available_roots() {
            let trash = root.join(TRASH);
            if !is_directory(&trash) {
                continue;
            }
            for entry in sorted_entries(&trash)? {
                let slot = entry.path();
                if !entry.file_type()?.is_dir() || !is_directory(&slot) {
                    continue;
                }
                let Ok(Some(data)) = read_optional(&slot.join(RECORD)) else {
                    continue;
                };
                let Ok(record) = serde_json::from_str::<Deletion>(&data) else {
                    continue;
                };
                if is_instance_id(&record.id) {
                    history.push((record, slot, root.clone()));
                }
            }
        }
        Ok(history)
    }

    pub(crate) fn has_instance_deletion(&self) -> bool {
        self.deletion_history().is_ok_and(|records| !records.is_empty())
    }

    pub(crate) fn restore_last_deleted(&self) -> Result<RestoredInstance> {
        let _lock = self.lock()?;
        let mut history = self.deletion_history()?;
        history.sort_unstable_by_key(|(record, _, _)| std::cmp::Reverse(record.removed_at));
        for (deletion, slot, root) in history {
            let scoped = self.for_location(&root)?;
            let stored = deletion.stored_instance(&slot);
            if stored.symlink_metadata().is_err() {
                if !deletion.native || !restore_recycled(&stored, deletion.native_id.as_ref())? {
                    continue;
                }
                ensure!(
                    stored.symlink_metadata().is_ok(),
                    "Could not restore {}",
                    stored.display()
                );
            }
            let id = if self.id_available(&deletion.id)? { deletion.id } else {
                self.next_instance_id(&deletion.id)?
            };
            let instance = scoped.commit_at(&stored, id, &deletion.group)?;
            let mut shortcut_errors = Vec::new();
            for removed in deletion.shortcuts {
                let path = &removed.shortcut.path;
                if let Err(error) = restore_shortcut(removed.id, &removed.shortcut) {
                    shortcut_errors.push(format!("{}: {error:#}", path.display()));
                }
            }
            let _ = fs::remove_file(slot.join(RECORD));
            if deletion.native {
                let _ = fs::remove_dir(slot.join("payload"));
            }
            let _ = fs::remove_dir(&slot);
            return Ok(RestoredInstance {
                instance,
                shortcut_errors,
            });
        }
        bail!(EMPTY_HISTORY)
    }
}

fn remove_instance_path(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    if super::plain_copy_entry(&meta) {
        fs::remove_dir_all(path)?;
    } else {
        #[cfg(windows)]
        fs::remove_dir(path)?;
        #[cfg(unix)]
        fs::remove_file(path)?;
    }
    Ok(())
}

fn fingerprint_shortcut(path: &Path) -> Result<[u8; 32]> {
    ensure!(path.is_absolute(), "Shortcut path is not absolute");
    ensure!(
        path.extension().is_some_and(
            |extension| extension.eq_ignore_ascii_case(crate::system::shortcut::extension())
        ),
        "Unexpected shortcut type"
    );
    let mut digest = Sha256::new();
    let mut pending = vec![path.to_path_buf()];
    let mut entries = 0;
    let mut bytes = 0;
    while let Some(entry) = pending.pop() {
        let metadata = fs::symlink_metadata(&entry)?;
        ensure!(plain_copy_entry(&metadata), "Shortcut contains a link");
        entries += 1;
        ensure!(entries <= 128, "Shortcut contains too many files");
        let name = entry.strip_prefix(path)?.as_os_str().as_encoded_bytes();
        digest.update(name.len().to_le_bytes());
        digest.update(name);
        if metadata.is_file() {
            digest.update(b"file");
            bytes += metadata.len();
            ensure!(bytes <= 24 * 1024 * 1024, "Shortcut is too large");
            digest.update(metadata.len().to_le_bytes());
            let file = File::open(&entry)?;
            let mut limited = file.take(metadata.len() + 1);
            let actual = io::copy(&mut limited, &mut digest)?;
            ensure!(
                actual == metadata.len(),
                "Shortcut changed while reading it"
            );
        } else {
            ensure!(
                metadata.is_dir() && cfg!(target_os = "macos"),
                "Shortcut is not a regular file"
            );
            digest.update(b"directory");
            let children = sorted_entries(&entry)?;
            pending.extend(children.into_iter().rev().map(|child| child.path()));
        }
    }
    Ok(digest.finalize().into())
}

fn remove_shortcut(
    shortcut: RegisteredShortcut,
    mode: DeleteMode,
    native: bool,
) -> Result<Option<DeletedShortcut>> {
    ensure!(
        fingerprint_shortcut(&shortcut.path)? == shortcut.fingerprint,
        "Shortcut was replaced or edited"
    );
    if mode == DeleteMode::Permanent {
        if is_directory(&shortcut.path) {
            fs::remove_dir_all(&shortcut.path)?;
        } else {
            fs::remove_file(&shortcut.path)?;
        }
        return Ok(None);
    }
    ensure!(native, "System trash is unavailable for this shortcut");
    let id = recycle_shortcut(&shortcut.path)?;
    Ok(Some(DeletedShortcut { shortcut, id }))
}

fn restore_shortcut(id: OsString, shortcut: &RegisteredShortcut) -> Result<()> {
    let path = &shortcut.path;
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => bail!("The original shortcut path is already in use"),
    }
    ensure!(
        restore_recycled(path, Some(&id))?,
        "Shortcut is missing from the system trash"
    );
    ensure!(
        fingerprint_shortcut(path)? == shortcut.fingerprint,
        "Restored shortcut contents differ from the original"
    );
    Ok(())
}

fn native_available() -> bool {
    // The desktop portal can trash files but has no restore operation.
    cfg!(any(windows, target_os = "linux", target_os = "macos"))
        && !crate::system::desktop_services::is_flatpak()
}

#[cfg(not(target_os = "macos"))]
fn recycle_instance(path: &Path) -> Result<Option<OsString>> {
    ::trash::delete(path)?;
    Ok(None)
}

#[cfg(any(windows, target_os = "linux"))]
fn recycled_entries(path: &Path) -> Result<Vec<::trash::TrashItem>> {
    let name = path.file_name().context("The original path has no name")?;
    let parent = path.parent().context("The original path has no parent")?;
    Ok(::trash::os_limited::list()?
        .into_iter()
        .filter(|item| {
            item.name == name
                && fs::canonicalize(&item.original_parent).is_ok_and(|actual| actual == parent)
        })
        .collect())
}

#[cfg(any(windows, target_os = "linux"))]
fn recycle_shortcut(path: &Path) -> Result<OsString> {
    let before = recycled_entries(path)?
        .into_iter()
        .map(|item| item.id)
        .collect::<HashSet<_>>();
    ::trash::delete(path)?;
    let mut new = recycled_entries(path)?
        .into_iter()
        .filter(|item| !before.contains(&item.id));
    let entry = new
        .next()
        .context("Could not find the shortcut after sending it to the system trash")?;
    ensure!(
        new.next().is_none(),
        "More than one shortcut matched the system trash entry"
    );
    Ok(entry.id)
}

#[cfg(any(windows, target_os = "linux"))]
fn restore_recycled(path: &Path, id: Option<&OsString>) -> Result<bool> {
    let mut entries = recycled_entries(path)?
        .into_iter()
        .filter(|item| id.is_none_or(|id| item.id == *id));
    let Some(entry) = entries.next() else {
        return Ok(false);
    };
    ensure!(
        entries.next().is_none(),
        "More than one item matched the system trash entry"
    );
    ::trash::os_limited::restore_all([entry])?;
    Ok(true)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn recycle_shortcut(_path: &Path) -> Result<OsString> {
    bail!("System trash restoration is unavailable on this platform")
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn restore_recycled(_path: &Path, _id: Option<&OsString>) -> Result<bool> {
    Ok(false)
}

#[cfg(target_os = "macos")]
fn recycle_instance(path: &Path) -> Result<Option<OsString>> {
    recycle_shortcut(path).map(Some)
}

#[cfg(target_os = "macos")]
fn recycle_shortcut(path: &Path) -> Result<OsString> {
    use objc2_foundation::NSFileManager;
    use std::os::unix::ffi::OsStrExt;

    let url = macos_file_url(path, path.is_dir())?;
    let mut trashed = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut trashed))
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let trashed = trashed.context("Finder did not return the path of the deleted item")?;
    let path = unsafe { std::ffi::CStr::from_ptr(trashed.fileSystemRepresentation().as_ptr()) };
    Ok(std::ffi::OsStr::from_bytes(path.to_bytes()).to_owned())
}

#[cfg(target_os = "macos")]
fn restore_recycled(path: &Path, id: Option<&OsString>) -> Result<bool> {
    use objc2_foundation::NSFileManager;

    let Some(location) = id.map(Path::new) else {
        return Ok(false);
    };
    let metadata = match fs::symlink_metadata(location) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        plain_copy_entry(&metadata),
        "The deleted item has become a link"
    );
    let source = macos_file_url(location, metadata.is_dir())?;
    let destination = macos_file_url(path, metadata.is_dir())?;
    NSFileManager::defaultManager()
        .moveItemAtURL_toURL_error(&source, &destination)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(true)
}

#[cfg(target_os = "macos")]
fn macos_file_url(
    path: &Path,
    directory: bool,
) -> Result<objc2::rc::Retained<objc2_foundation::NSURL>> {
    use objc2_foundation::NSURL;
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let pointer = std::ptr::NonNull::new(path.as_ptr().cast_mut()).expect("CString is non-null");
    // Foundation copies the C string while constructing the URL.
    Ok(unsafe {
        NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(
            pointer, directory, None,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permanent_delete_preserves_a_replacement_shortcut() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let instance = store.create("Profile", "Group", "1.21.1", "default")?;
        let shortcut = directory
            .path()
            .join(crate::system::shortcut::file_name("Profile"));
        #[cfg(target_os = "macos")]
        fs::create_dir(&shortcut)?;
        #[cfg(target_os = "macos")]
        let file = shortcut.join("launcher");
        #[cfg(not(target_os = "macos"))]
        let file = shortcut.clone();
        fs::write(&file, "original shortcut")?;
        store.register_shortcut(&instance, &shortcut)?;
        fs::write(&file, "replacement file")?;
        let warnings = store.delete_instance(&instance, DeleteMode::Permanent)?;
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("was replaced or edited"));
        assert_eq!(fs::read_to_string(file)?, "replacement file");
        assert!(!instance.path.exists());
        assert!(
            matches!(store.restore_last_deleted(), Err(error) if error.to_string() == EMPTY_HISTORY)
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn native_recycle_restores_an_instance_and_shortcut_after_rename_and_restart() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let profile = store.create("Profile", "Group", "1.21.1", "default")?;
        let shortcut = directory.path().join("Profile.lnk");
        let conflict_name = directory.path().join("Pinned Profile.lnk");
        fs::write(&shortcut, "test link")?;
        fs::write(&conflict_name, "second test link")?;
        store.register_shortcut(&profile, &shortcut)?;
        store.register_shortcut(&profile, &conflict_name)?;
        let old_uuid = profile.persisted_uuid();
        let profile = store.rename_instance_folder(&profile, "Moved")?;
        assert_eq!(store.registered_shortcut_count(&profile), 2);
        assert!(
            store
                .delete_instance(&profile, DeleteMode::Trash)?
                .is_empty()
        );
        assert!(!profile.path.exists());
        assert!(!shortcut.exists());
        let slot = sorted_entries(&store.trash_dir()?)?.remove(0).path();
        let payload = slot.join("payload").join("Moved");
        assert!(!payload.exists());
        assert_eq!(recycled_entries(&payload)?.len(), 1);
        drop(store);

        let store = Store::new(directory.path().to_owned())?;
        let conflicting = store.create("Moved", "", "1.21.1", "default")?;
        fs::write(&conflict_name, "replacement")?;
        let restored = store.restore_last_deleted()?;
        assert_eq!(restored.shortcut_errors.len(), 1);
        assert!(restored.shortcut_errors[0].contains("Pinned Profile.lnk"));
        assert!(restored.shortcut_errors[0].contains("already in use"));
        assert_eq!(fs::read_to_string(&conflict_name)?, "replacement");
        assert_ne!(restored.instance.id, conflicting.id);
        assert_eq!(restored.instance.group, "Group");
        assert_eq!(restored.instance.persisted_uuid(), old_uuid);
        assert_eq!(fs::read_to_string(&shortcut)?, "test link");
        assert_eq!(store.registered_shortcut_count(&restored.instance), 2);
        fs::remove_file(&conflict_name)?;
        let original = fs::canonicalize(directory.path())?.join("Pinned Profile.lnk");
        assert!(restore_recycled(&original, None)?);
        assert_eq!(fs::read_to_string(&conflict_name)?, "second test link");
        Ok(())
    }
}
