use super::*;
use crate::instances::{copy_directory, load_instance, write_config_value};

pub struct MrpackUpdateOptions<'a> {
    pub name: Option<&'a str>,
    pub managed: Option<MrpackOrigin<'a>>,
    pub enabled_optional: &'a [String],
    pub allow_untrusted: bool,
    pub keep_saves: bool,
    pub allow_missing_index: bool,
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

impl Store {
    #[cfg(test)]
    pub fn update_mrpack(
        &self,
        instance: &Instance,
        pack: PreparedMrpack,
        options: MrpackUpdateOptions<'_>,
    ) -> Result<Instance> {
        self.update_mrpack_with_progress(instance, pack, options, None)
    }

    pub(crate) fn update_mrpack_with_progress(
        &self,
        instance: &Instance,
        mut pack: PreparedMrpack,
        options: MrpackUpdateOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
    ) -> Result<Instance> {
        check_cancelled_with_progress(options.cancelled, progress)?;
        if let Some(prog) = progress {
            prog.set_status("Preparing Modrinth pack update...");
        }
        ensure!(
            options.allow_untrusted || pack.untrusted_files.is_empty(),
            "The Modrinth pack contains files that require approval"
        );
        let _lock = self.lock()?;
        let (scoped, source) = self.for_instance_update(instance)?;
        let group = self.read_groups()?.group_for(&instance.id);
        let original = load_instance(instance.id.clone(), source.clone(), group)?;
        let config = read_config(&source)?;
        ensure!(
            config
                .get("ManagedPackType")
                .is_none_or(|provider| matches!(provider.as_str(), "" | "modrinth")),
            "The instance tracks a different modpack provider"
        );
        let old_project = config.get("ManagedPackID").unwrap_or_default();
        if let Some(origin) = &options.managed {
            ensure!(
                old_project.is_empty() || old_project == origin.project_id,
                "This update belongs to a different Modrinth project"
            );
        }
        let old_index = read_update_index(&source, options.allow_missing_index)?;
        let name = options.name.unwrap_or(&original.name);
        validate_label("Modrinth pack name", name)?;
        let (version, loader) = pack_dependencies(&pack.index.dependencies)?;
        let paths = download_paths(&pack.downloads, options.enabled_optional)?;

        let initial = snapshot_directory(&source, options.cancelled, progress)?;
        let replacement = scoped.stage()?;
        copy_directory(&source, replacement.path())?;
        check_cancelled_with_progress(options.cancelled, progress)?;
        let game_name = original
            .checked_game_dir()?
            .file_name()
            .context("Minecraft directory has no name")?
            .to_owned();
        let game = replacement.path().join(game_name);
        fs::create_dir_all(&game)?;
        let provenance = replacement.path().join("mrpack");
        let (obsolete, reusable) = match old_index {
            Some(index) => old_files(index, &provenance, &game, &options, progress)?,
            None => (BTreeSet::new(), BTreeMap::new()),
        };

        let overlay = scoped.stage()?;
        let overlay_game = overlay.path().join("minecraft");
        fs::create_dir(&overlay_game)?;
        let mut inventories = Vec::new();
        for layer in ["overrides", "client-overrides"] {
            let entries = apply_overrides(
                &mut pack.archive,
                &overlay_game,
                layer,
                options.cancelled,
                progress,
            )?;
            if let Some(entries) = entries {
                let included = entries
                    .lines()
                    .filter(|path| !protected_save(Path::new(path), &options));
                inventories.push((layer, included.collect::<Vec<_>>().join("\n")));
            }
        }

        let downloads: Vec<(&Download, PathBuf)> = pack
            .downloads
            .iter()
            .zip(paths)
            .filter(|(_, path)| !protected_save(path, &options))
            .collect();
        let count = downloads.len();
        if let Some(cb) = options.on_progress {
            cb(0, count);
        }

        let mut reused_done = 0usize;
        let mut pending_downloads = Vec::new();
        for (item, path) in downloads {
            check_cancelled_with_progress(options.cancelled, progress)?;
            let destination = overlay_game.join(&path);
            let key = item.sha512.to_ascii_lowercase();
            if let Some(old) = reusable.get(&key) {
                let old = game.join(old);
                if let Some(size) = item.size {
                    ensure!(
                        fs::metadata(&old)?.len() == size,
                        "Size mismatch for {}",
                        item.path
                    );
                }
                fs::create_dir_all(
                    destination
                        .parent()
                        .context("Download has no parent directory")?,
                )?;
                fs::copy(old, &destination)?;
                let _ = super::write_downloaded_pw_toml(&destination, item);
                reused_done += 1;
                if let Some(cb) = options.on_progress {
                    cb(reused_done, count);
                }
            } else {
                pending_downloads.push((item, destination));
            }
        }

        if !pending_downloads.is_empty() {
            if let Some(prog) = progress {
                let download_stage = scoped.stage()?;
                let staged = download_mrpack_items_concurrently(
                    download_stage.path(),
                    &pending_downloads,
                    reused_done,
                    count,
                    options.allow_untrusted,
                    prog,
                    options.cancelled,
                    options.on_progress,
                )?;
                prog.set_status("Updating Modrinth pack files...");
                for ((item, destination), temp_file) in pending_downloads.into_iter().zip(staged) {
                    check_cancelled_with_progress(options.cancelled, progress)?;
                    fs::create_dir_all(
                        destination
                            .parent()
                            .context("Download has no parent directory")?,
                    )?;
                    temp_file.persist(&destination)?;
                    let _ = super::write_downloaded_pw_toml(&destination, item);
                }
            } else {
                let client = download_client(options.allow_untrusted)?;
                for (index, (item, destination)) in pending_downloads.into_iter().enumerate() {
                    download(&client, &destination, item, options.cancelled)?;
                    let _ = super::write_downloaded_pw_toml(&destination, item);
                    if let Some(cb) = options.on_progress {
                        cb(reused_done + index + 1, count);
                    }
                }
            }
        }

        for path in obsolete {
            check_cancelled_with_progress(options.cancelled, progress)?;
            let file = game.join(path);
            if let Ok(metadata) = fs::symlink_metadata(&file) {
                ensure!(
                    metadata.is_file(),
                    "Tracked Modrinth path is no longer a regular file"
                );
                fs::remove_file(file)?;
            }
        }
        for path in collect_relative_files(&overlay_game, options.cancelled, progress)? {
            if protected_save(&path, &options) {
                continue;
            }
            let target = game.join(&path);
            ensure!(
                matches!(fs::symlink_metadata(&target), Err(error) if error.kind() == io::ErrorKind::NotFound),
                "Modrinth update would overwrite an untracked file at {}",
                path.display()
            );
            fs::create_dir_all(
                target
                    .parent()
                    .context("Update file has no parent directory")?,
            )?;
            fs::rename(overlay_game.join(&path), target)?;
        }

        fs::create_dir_all(&provenance)?;
        fs::write(provenance.join(INDEX_NAME), &pack.raw)?;
        for layer in ["overrides", "client-overrides"] {
            let inventory = provenance.join(format!("{layer}.txt"));
            if let Some((_, entries)) = inventories.iter().find(|(name, _)| *name == layer) {
                let suffix = if entries.is_empty() { "" } else { "\n" };
                fs::write(inventory, format!("{entries}{suffix}"))?;
            } else if inventory.exists() {
                fs::remove_file(inventory)?;
            }
        }
        update_profile(replacement.path(), version, loader)?;
        write_config_value(replacement.path(), "name", name)?;
        let retained_origin = (!old_project.is_empty()).then_some(MrpackOrigin {
            project_id: &old_project,
            version_id: "",
            version_name: "",
        });
        write_pack_settings(
            replacement.path(),
            name,
            &pack.index,
            options.managed.or(retained_origin),
        )?;
        let updated = load_instance(
            instance.id.clone(),
            replacement.path().to_owned(),
            original.group,
        )?;
        ensure!(
            initial == snapshot_directory(&source, options.cancelled, progress)?,
            "The instance changed during the Modrinth update. Try again."
        );
        check_cancelled_with_progress(options.cancelled, progress)?;
        ensure!(self.checked_instance(instance)?.canonicalize()? == source, "The instance directory changed during the update");
        scoped.replace_mrpack_instance(replacement.path(), &source)?;
        Ok(Instance {
            path: instance.path.clone(),
            instance_roots: instance.instance_roots.clone(),
            ..updated
        })
    }

    fn replace_mrpack_instance(&self, replacement: &Path, source: &Path) -> Result<()> {
        self.replace_instance_stage(replacement, source, "Modrinth")
    }
}

fn protected_save(path: &Path, options: &MrpackUpdateOptions<'_>) -> bool {
    options.keep_saves && path_key(path).starts_with("saves")
}

fn read_update_index(source: &Path, allow_missing: bool) -> Result<Option<Index>> {
    let provenance = source.join("mrpack");
    if let Ok(metadata) = fs::symlink_metadata(&provenance) {
        ensure!(
            metadata.is_dir(),
            "Invalid installed Modrinth provenance directory"
        );
    }
    let stored = provenance.join(INDEX_NAME);
    let file = match File::open(&stored) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            ensure!(
                allow_missing,
                "No index file for the installed Modrinth pack"
            );
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    ensure!(
        fs::symlink_metadata(stored)?.is_file(),
        "Invalid installed Modrinth index file"
    );
    let mut raw = Vec::new();
    file.take(INDEX_LIMIT + 1).read_to_end(&mut raw)?;
    ensure!(
        raw.len() as u64 <= INDEX_LIMIT,
        "Installed Modrinth pack index exceeds 16 MiB"
    );
    let index: Index =
        serde_json::from_slice(&raw).context("Read installed Modrinth pack index")?;
    ensure!(
        index.format_version == 1 && index.game == "minecraft",
        "Invalid installed Modrinth pack index"
    );
    Ok(Some(index))
}

fn old_files(
    index: Index,
    provenance: &Path,
    game: &Path,
    options: &MrpackUpdateOptions<'_>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<(BTreeSet<PathBuf>, BTreeMap<String, PathBuf>)> {
    let mut obsolete = BTreeSet::new();
    let mut reusable = BTreeMap::new();
    for item in prepare_downloads_with_link_check(index.files, false)? {
        let other_path = item
            .path
            .strip_suffix(".disabled")
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}.disabled", item.path));
        for name in [&item.path, &other_path] {
            check_cancelled_with_progress(options.cancelled, progress)?;
            let relative = name.split('/').collect::<PathBuf>();
            let path = game.join(&relative);
            if !path.is_file() || protected_save(&relative, options) {
                continue;
            }
            if has_sha512(&path, &item.sha512, item.size, options.cancelled, progress)? {
                obsolete.insert(relative.clone());
                if let Some(meta_path) = unchanged_generated_metadata(game, &relative, &item) {
                    obsolete.insert(meta_path);
                }
                reusable
                    .entry(item.sha512.to_ascii_lowercase())
                    .or_insert(relative);
            }
        }
    }
    for file in ["overrides.txt", "client-overrides.txt"] {
        let list = match fs::read_to_string(provenance.join(file)) {
            Ok(list) => list,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in list.lines().filter(|entry| !entry.is_empty()) {
            validate_index_path(entry)?;
            let path = entry.split('/').collect::<PathBuf>();
            if !protected_save(&path, options) {
                obsolete.insert(path);
            }
        }
    }
    Ok((obsolete, reusable))
}

fn unchanged_generated_metadata(game: &Path, relative: &Path, item: &Download) -> Option<PathBuf> {
    use crate::instances::resources::{pw_toml_path, serialize_pw_toml};

    let meta = super::downloaded_pw_toml(relative, item)?;
    let relative = pw_toml_path(relative.parent()?, &meta.slug).ok()?;
    let path = game.join(&relative);
    let expected = serialize_pw_toml(&meta);
    let info = fs::symlink_metadata(&path).ok()?;
    if !info.is_file() || info.len() != expected.len() as u64 {
        return None;
    }
    (fs::read(path).ok()? == expected.as_bytes()).then_some(relative)
}

fn has_sha512(
    path: &Path,
    expected: &str,
    size: Option<u64>,
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<bool> {
    let mut file = File::open(path)?;
    if let Some(size) = size
        && file.metadata()?.len() != size
    {
        return Ok(false);
    }
    Ok(format!("{:x}", content_digest(&mut file, cancelled, progress)?)
        .eq_ignore_ascii_case(expected))
}

fn content_digest(
    file: &mut File,
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<sha2::digest::Output<Sha512>> {
    let mut digest = Sha512::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        check_cancelled_with_progress(cancelled, progress)?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(digest.finalize())
}

fn collect_relative_files(
    root: &Path,
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut directories = vec![PathBuf::new()];
    while let Some(directory) = directories.pop() {
        check_cancelled_with_progress(cancelled, progress)?;
        let dir_path = root.join(&directory);
        let Ok(entries) = fs::read_dir(&dir_path) else {
            if !dir_path.exists() {
                continue;
            }
            return Err(anyhow::anyhow!(
                "Could not read instance directory {}",
                dir_path.display()
            ));
        };
        for entry in entries {
            let entry = entry?;
            let path = directory.join(entry.file_name());
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                directories.push(path);
            } else if file_type.is_file() {
                files.push(path);
            }
        }
    }
    Ok(files)
}

fn snapshot_directory(
    root: &Path,
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<BTreeMap<PathBuf, Option<[u8; 64]>>> {
    let mut entries = BTreeMap::new();
    let mut directories = vec![PathBuf::new()];
    while let Some(directory) = directories.pop() {
        check_cancelled_with_progress(cancelled, progress)?;
        for entry in fs::read_dir(root.join(&directory))? {
            let entry = entry?;
            let path = directory.join(entry.file_name());
            let file_type = entry.file_type()?;
            ensure!(
                file_type.is_file() || file_type.is_dir(),
                "Cannot stage non-regular instance entry {}",
                path.display()
            );
            let digest = if file_type.is_dir() {
                directories.push(path.clone());
                None
            } else {
                Some(content_digest(&mut File::open(entry.path())?, cancelled, progress)?.into())
            };
            entries.insert(path, digest);
        }
    }
    Ok(entries)
}

fn update_profile(directory: &Path, version: &str, loader: Option<(&str, &str)>) -> Result<()> {
    crate::instances::components::update_profile_version_and_loader(directory, version, loader)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Seek;

    #[test]
    fn updates_in_place_and_preserves_saves_settings_and_untracked_content() -> Result<()> {
        let root = tempfile::tempdir()?;
        let extra = root.path().join("Extra");
        fs::create_dir(&extra)?;
        let data = root.path().join("Launcher");
        let store = Store::with_instance_dirs(data.clone(), data.join("instances"), &[extra.to_string_lossy().into_owned()])?;
        let previous = manifest("preview", "1.20.1", json!([]));
        let original = store.for_location(&extra)?.install_mrpack(
            pack(
                &previous,
                &[
                    ("overrides/config/obsolete.txt", "old"),
                    ("overrides/saves/World/level.dat", "player world"),
                ],
            )?,
            MrpackInstallOptions {
                name: Some("Player Name"),
                group: "Managed",
                icon: "diamond",
                managed: Some(MrpackOrigin {
                    project_id: "project-id",
                    version_id: "old-id",
                    version_name: "Preview",
                }),
                enabled_optional: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
        )?;
        let game = original.game_dir();
        let previous = manifest(
            "preview",
            "1.20.1",
            json!([
                download_entry("mods/old-name.jar", b"reusable"),
                download_entry("mods/obsolete.jar", b"old"),
                download_entry("mods/local-change.jar", b"previous version"),
            ]),
        );
        fs::write(
            original.path.join("mrpack").join(INDEX_NAME),
            serde_json::to_vec(&previous)?,
        )?;
        fs::create_dir(game.join("mods"))?;
        fs::write(game.join("mods/old-name.jar.disabled"), b"reusable")?;
        fs::write(game.join("mods/obsolete.jar"), b"old")?;
        fs::write(game.join("mods/local-change.jar"), b"local modification")?;
        fs::write(game.join("mods/untracked.jar"), b"user mod")?;
        write_config_value(&original.path, "notes", "User notes")?;
        write_config_value(
            &original.path,
            "ManagedPackURL",
            "https://example.invalid/custom.mrpack",
        )?;

        let next = manifest(
            "release",
            "1.21.1",
            json!([download_entry("mods/new-name.jar", b"reusable")]),
        );
        let updated = store.update_mrpack(
            &original,
            pack(
                &next,
                &[
                    ("overrides/config/new.txt", "common"),
                    ("client-overrides/config/new.txt", "client"),
                    ("overrides/saves/World/level.dat", "bundled world"),
                ],
            )?,
            update_options(),
        )?;
        assert_eq!(updated.id, original.id);
        assert_eq!(updated.path, original.path);
        assert_eq!(updated.path.parent(), Some(extra.canonicalize()?.as_path()));
        assert_eq!(updated.group, original.group);
        assert_eq!(updated.icon, original.icon);
        assert_eq!(updated.name, original.name);
        assert_eq!(updated.version, "1.21.1");
        assert_eq!(fs::read(game.join("mods/new-name.jar"))?, b"reusable");
        assert_eq!(fs::read(game.join("mods/untracked.jar"))?, b"user mod");
        assert_eq!(
            fs::read(game.join("mods/local-change.jar"))?,
            b"local modification"
        );
        assert_eq!(
            fs::read(game.join("saves/World/level.dat"))?,
            b"player world"
        );
        assert_eq!(fs::read(game.join("config/new.txt"))?, b"client");
        assert!(!game.join("mods/old-name.jar.disabled").exists());
        assert!(!game.join("mods/obsolete.jar").exists());
        assert!(!game.join("config/obsolete.txt").exists());
        let config = read_config(&updated.path)?;
        assert_eq!(config.get("notes").as_deref(), Some("User notes"));
        assert_eq!(config.get("ManagedPackID").as_deref(), Some("project-id"));
        assert_eq!(
            config.get("ManagedPackVersionID").as_deref(),
            Some("release")
        );
        assert_eq!(
            config.get("ManagedPackURL").as_deref(),
            Some("https://example.invalid/custom.mrpack")
        );
        assert_eq!(
            fs::read_to_string(updated.path.join("mrpack/overrides.txt"))?,
            "config/new.txt\n"
        );
        assert_eq!(store.list()?.len(), 1);
        Ok(())
    }

    #[test]
    fn reused_mod_bytes_refresh_the_generated_packwiz_sidecar() -> Result<()> {
        use crate::instances::resources::{ResourceKind, scan_resources};

        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Metadata fixture", "", "1.20.1", "default")?;
        let filename = "mods/fixture.jar";
        let payload = b"identical mod content";
        let tracked = |version: &str| {
            let mut file = download_entry(filename, payload);
            file["downloads"] = json!([format!(
                "https://cdn.modrinth.com/data/project/versions/{version}/fixture.jar"
            )]);
            file
        };
        let before = manifest("old", "1.20.1", json!([tracked("old-file")]));
        let after = manifest("new", "1.21.1", json!([tracked("new-file")]));
        let mods = instance.game_dir().join("mods");
        fs::create_dir(&mods)?;
        let jar = instance.game_dir().join(filename);
        fs::write(&jar, payload)?;
        let provenance = instance.path.join("mrpack");
        fs::create_dir(&provenance)?;
        fs::write(provenance.join(INDEX_NAME), serde_json::to_vec(&before)?)?;
        let before_pack = pack(&before, &[])?;
        super::super::write_downloaded_pw_toml(&jar, &before_pack.downloads[0])?;

        store.update_mrpack(&instance, pack(&after, &[])?, update_options())?;
        assert_eq!(fs::read(&jar)?, payload);
        let resources = scan_resources(&mods, ResourceKind::Mods)?;
        let metadata = resources[0]
            .meta
            .as_ref()
            .context("Updated Packwiz metadata")?;
        assert_eq!(metadata.version_id, "new-file");

        let sidecar = crate::instances::resources::pw_toml_path(&mods, &metadata.slug)?;
        let custom_metadata = fs::read_to_string(&sidecar)? + "# Keep this user comment\n";
        fs::write(&sidecar, &custom_metadata)?;
        let next = manifest("newer", "1.21.1", json!([tracked("newer-file")]));
        let result = store.update_mrpack(&instance, pack(&next, &[])?, update_options());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("would overwrite an untracked file")
        );
        assert_eq!(fs::read_to_string(&sidecar)?, custom_metadata);
        assert_eq!(fs::read(&jar)?, payload);
        Ok(())
    }

    #[test]
    fn update_guard_conflicts_cancellation_and_failed_swap_leave_original() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Legacy", "", "1.20.1", "default")?;
        let user_file = instance.game_dir().join("options.txt");
        fs::write(&user_file, "user options")?;
        let next = manifest("next", "1.21.1", json!([]));
        let result = store.update_mrpack(&instance, pack(&next, &[])?, update_options());
        assert!(result.unwrap_err().to_string().contains("No index file"));
        let allow = || MrpackUpdateOptions {
            allow_missing_index: true,
            ..update_options()
        };
        let result = store.update_mrpack(
            &instance,
            pack(&next, &[("overrides/options.txt", "pack options")])?,
            allow(),
        );
        assert!(result.unwrap_err().to_string().contains("untracked file"));

        let cancelled = AtomicBool::new(false);
        let stop = |_, _| cancelled.store(true, Ordering::Relaxed);
        let result = store.update_mrpack(
            &instance,
            pack(&next, &[])?,
            MrpackUpdateOptions {
                cancelled: Some(&cancelled),
                on_progress: Some(&stop),
                ..allow()
            },
        );
        assert!(result.unwrap_err().to_string().contains("cancelled"));

        let external = instance.game_dir().join("external.txt");
        let change = |_, _| fs::write(&external, "external activity").unwrap();
        let result = store.update_mrpack(
            &instance,
            pack(&next, &[])?,
            MrpackUpdateOptions {
                on_progress: Some(&change),
                ..allow()
            },
        );
        assert!(result.unwrap_err().to_string().contains("changed during"));
        assert_eq!(fs::read_to_string(external)?, "external activity");
        assert!(
            store
                .replace_mrpack_instance(&root.path().join("missing-staged-path"), &instance.path)
                .is_err()
        );
        assert_eq!(fs::read_to_string(user_file)?, "user options");
        assert_eq!(store.list()?[0].version, "1.20.1");
        assert!(!instance.path.join("mrpack").exists());
        Ok(())
    }

    #[test]
    fn old_files_aborts_on_task_progress_even_with_independent_cancel_flag() -> Result<()> {
        let root = tempfile::tempdir()?;
        let game = root.path().join("minecraft");
        let provenance = root.path().join("mrpack");
        fs::create_dir_all(game.join("mods"))?;
        fs::create_dir_all(&provenance)?;
        let payload = b"mod-bytes";
        fs::write(game.join("mods/existing.jar"), payload)?;
        let index: Index = serde_json::from_value(manifest(
            "old",
            "1.20.1",
            json!([download_entry("mods/existing.jar", payload)]),
        ))?;

        let independent_cancel = AtomicBool::new(false);
        let progress = TaskProgress::noop();
        progress.abort();
        let options = MrpackUpdateOptions {
            cancelled: Some(&independent_cancel),
            ..update_options()
        };
        let err = old_files(index, &provenance, &game, &options, Some(&progress)).unwrap_err();
        assert!(!independent_cancel.load(Ordering::Relaxed));
        assert!(err.to_string().contains("cancelled"));
        Ok(())
    }

    fn update_options() -> MrpackUpdateOptions<'static> {
        MrpackUpdateOptions {
            name: None,
            managed: None,
            enabled_optional: &[],
            allow_untrusted: false,
            keep_saves: true,
            allow_missing_index: false,
            cancelled: None,
            on_progress: None,
        }
    }

    fn manifest(tag: &str, version: &str, files: Value) -> Value {
        json!({
            "formatVersion": 1, "game": "minecraft", "name": "Fixture", "versionId": tag,
            "dependencies": {"minecraft": version}, "files": files,
        })
    }

    fn download_entry(path: &str, bytes: &[u8]) -> Value {
        json!({
            "path": path, "hashes": {"sha512": format!("{:x}", Sha512::digest(bytes))},
            "fileSize": bytes.len(), "downloads": ["https://cdn.modrinth.com/data/fixture"]
        })
    }

    fn pack(manifest: &Value, overrides: &[(&str, &str)]) -> Result<PreparedMrpack> {
        let mut zip = ZipWriter::new(tempfile::tempfile()?);
        let options = SimpleFileOptions::default();
        zip.start_file(INDEX_NAME, options)?;
        zip.write_all(&serde_json::to_vec(manifest)?)?;
        for (path, content) in overrides {
            zip.start_file(*path, options)?;
            zip.write_all(content.as_bytes())?;
        }
        let mut file = zip.finish()?;
        file.rewind()?;
        Store::prepare_mrpack_file(file)
    }
}
