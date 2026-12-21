use crate::ui::localization::tr;
use super::{Launcher, Preferences};
use crate::{
    instances::ini,
    system::progress::{BatchProgressThrottle, TaskProgress},
};
use anyhow::{Context as _, Result, ensure};
use eframe::{App, egui};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    env, fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
};

const STAGE_PREFIX: &str = ".prism-rust-migration-";
const JOURNAL: &str = "publication.json";
const CONFIG_FILES: &[&str] = &[
    "prismlauncher.cfg",
    "polymc.cfg",
    "multimc.cfg",
    "prismlauncher_update.cfg",
];
const DATA_DIRS: &[&str] = &[
    "accounts",
    "assets",
    "icons",
    "iconthemes",
    "instances",
    "libraries",
    "mods",
    "themes",
    "skins",
    "java",
    "meta",
    "versions",
    "loader-profiles",
    "translations",
    "templates",
    "downloads",
    "catpacks",
];
const DATA_FILES: &[&str] = &["accounts.json", "instgroups.json"];

#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    name: &'static str,
    root: PathBuf,
}

impl Candidate {
    fn marker(&self, destination: &Path) -> PathBuf {
        destination.join(format!("{}_nomigrate.txt", self.name))
    }
}

fn discover(destination: &Path, search_roots: &[PathBuf]) -> Vec<Candidate> {
    // Automatic migration can only publish into an empty profile. Once the
    // launcher has its own data, don't prompt about an unavailable migration.
    if populated(destination) {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let destination = destination
        .canonicalize()
        .unwrap_or_else(|_| destination.to_owned());
    let mut candidates = Vec::new();
    for (name, variants) in [
        ("PrismLauncher", ["PrismLauncher", "prismlauncher"]),
        ("PolyMC", ["PolyMC", "polymc"]),
        ("MultiMC", ["MultiMC", "multimc"]),
    ] {
        for parent in search_roots {
            for variant in variants {
                let Ok(root) = parent.join(variant).canonicalize() else {
                    continue;
                };
                if root == destination || !seen.insert(root.clone()) {
                    continue;
                }
                let candidate = Candidate { name, root };
                if candidate.marker(&destination).exists() {
                    continue;
                }
                if CONFIG_FILES[..3]
                    .iter()
                    .any(|file| candidate.root.join(file).is_file())
                {
                    candidates.push(candidate);
                }
            }
        }
    }
    candidates
}

fn populated(destination: &Path) -> bool {
    destination.join("prism-rust.json").exists()
        || CONFIG_FILES
            .iter()
            .chain(DATA_FILES)
            .any(|file| destination.join(file).exists())
        || DATA_DIRS.iter().any(
            |directory| match fs::read_dir(destination.join(directory)) {
                Ok(mut entries) => entries.next().is_some(),
                Err(error) => error.kind() != std::io::ErrorKind::NotFound,
            },
        )
}

pub(crate) fn offer(destination: &Path) -> Result<Option<Candidate>> {
    recover_publications(destination)?;
    let mut search = Vec::new();
    if let Some(parent) = destination.parent() {
        search.push(parent.to_owned());
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = env::var_os("HOME") {
        search.push(PathBuf::from(&home).join(".local/share"));
        search.push(PathBuf::from(&home).join(".local/share/PrismLauncher"));
        search.push(PathBuf::from(home).join(".var/app/org.prismlauncher.PrismLauncher/data"));
    }
    #[cfg(windows)]
    if let Some(appdata) = env::var_os("APPDATA") {
        search.push(PathBuf::from(appdata));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = env::var_os("HOME") {
        search.push(PathBuf::from(home).join("Library/Application Support"));
    }
    for candidate in discover(destination, &search) {
        let description = format!(
            "Existing {} data was found at {}. Copy the launcher profile, instances, compatible accounts, settings and downloaded game files into {}?",
            candidate.name,
            candidate.root.display(),
            destination.display()
        );
        let yes = rfd::MessageDialog::new()
            .set_title("Migrate launcher data")
            .set_level(rfd::MessageLevel::Info)
            .set_description(&description)
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
            == rfd::MessageDialogResult::Yes;
        if yes {
            return Ok(Some(candidate));
        }
        ini::write_atomic(&candidate.marker(destination), b"Migration declined\n")?;
    }
    Ok(None)
}

#[derive(Clone)]
struct DirectoryMapping {
    source: PathBuf,
    relative: PathBuf,
}

struct CopyPlan {
    source: PathBuf,
    destination: PathBuf,
    mappings: Vec<DirectoryMapping>,
}

impl CopyPlan {
    fn new(source: &Path, destination: &Path) -> Result<Self> {
        let source = source.canonicalize()?;
        let destination = destination.canonicalize()?;
        ensure!(
            !source.starts_with(&destination) && !destination.starts_with(&source),
            "The old and new launcher folders overlap"
        );
        Ok(Self {
            source,
            destination,
            mappings: Vec::new(),
        })
    }

    fn add_directory(&mut self, source: PathBuf, preferred: PathBuf) -> Result<PathBuf> {
        let source = match source.canonicalize() {
            Ok(source) => source,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(preferred),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            source.is_dir(),
            "Configured migration folder is not a directory: {}",
            source.display()
        );
        ensure!(
            !self.destination.starts_with(&source)
                && !source.starts_with(&self.destination)
                && source != self.source,
            "The migration folder overlaps launcher data: {}",
            source.display()
        );
        if let Some(relative) = self.relative_for(&source) {
            return Ok(relative);
        }
        let mut relative = preferred;
        if self.mappings.iter().any(|entry| {
            relative.starts_with(&entry.relative) || entry.relative.starts_with(&relative)
        }) {
            relative = PathBuf::from("migrated-directories")
                .join(format!("folder-{}", self.mappings.len() + 1));
        }
        self.mappings.push(DirectoryMapping {
            source,
            relative: relative.clone(),
        });
        Ok(relative)
    }

    fn relative_for(&self, source: &Path) -> Option<PathBuf> {
        self.mappings
            .iter()
            .filter_map(|entry| {
                source.strip_prefix(&entry.source).ok().map(|suffix| {
                    (
                        entry.source.components().count(),
                        entry.relative.join(suffix),
                    )
                })
            })
            .max_by_key(|(depth, _)| *depth)
            .map(|(_, path)| path)
    }

    fn configured_directory(&mut self, value: &str, default: &str, label: &str) -> Result<String> {
        let value = value.trim();
        if value.is_empty() && default.is_empty() {
            return Ok(String::new());
        }
        let source = self
            .source
            .join(if value.is_empty() { default } else { value });
        let canonical = source.canonicalize().unwrap_or_else(|_| source.clone());
        let relative = canonical
            .strip_prefix(&self.source)
            .ok()
            .filter(|path| safe_relative(path))
            .map(Path::to_owned)
            .unwrap_or_else(|| PathBuf::from("migrated-directories").join(label));
        let relative = self.add_directory(source, relative)?;
        Ok(relative.to_string_lossy().into_owned())
    }

    fn rebind_path(&self, path: &str) -> String {
        if path.trim().is_empty() {
            return path.to_owned();
        }
        let source = Path::new(path);
        let absolute = if source.is_absolute() {
            source.to_owned()
        } else {
            self.source.join(source)
        };
        let canonical = absolute.canonicalize().unwrap_or(absolute);
        self.relative_for(&canonical).map_or_else(
            || path.to_owned(),
            |relative| {
                crate::instances::components::strip_windows_verbatim(
                    self.destination.join(relative),
                )
                .to_string_lossy()
                .into_owned()
            },
        )
    }

    fn rebind_account_path(&self, path: &str) -> String {
        let source = Path::new(path);
        if !source.is_absolute() {
            return path.to_owned();
        }
        let canonical = source.canonicalize().unwrap_or_else(|_| source.to_owned());
        if let Some(relative) = self.relative_for(&canonical)
            && let Ok(suffix) = relative.strip_prefix("skins")
        {
            return suffix.to_string_lossy().replace('\\', "/");
        }
        self.rebind_path(path)
    }
}

fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.components().all(|part| {
        matches!(part, Component::Normal(name) if !name.to_string_lossy().starts_with(".prism-rust-"))
    })
}

#[derive(Clone)]
enum CopyItem {
    Directory(PathBuf),
    File {
        source: PathBuf,
        relative: PathBuf,
        length: u64,
        modified: Option<std::time::SystemTime>,
    },
}

fn collect_directory(
    directory: &Path,
    relative: &Path,
    external_instances: bool,
    allowed: &[PathBuf],
    destination: &Path,
    ancestors: &mut Vec<PathBuf>,
    items: &mut Vec<CopyItem>,
    progress: &TaskProgress,
) -> Result<()> {
    ensure!(!progress.is_cancelled(), "Migration cancelled");
    let directory = directory.canonicalize()?;
    ensure!(
        !directory.starts_with(destination) && !destination.starts_with(&directory),
        "A migration directory overlaps the destination: {}",
        directory.display()
    );
    ensure!(
        !ancestors.contains(&directory),
        "A directory link forms a cycle: {}",
        directory.display()
    );
    ancestors.push(directory.clone());
    items.push(CopyItem::Directory(relative.to_owned()));
    let mut entries = fs::read_dir(&directory)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        ensure!(!progress.is_cancelled(), "Migration cancelled");
        let name = entry.file_name();
        if external_instances
            && (name.to_string_lossy().starts_with(".prism-rust-") || name == ".tmp")
        {
            continue;
        }
        let source = entry.path();
        let target = source
            .canonicalize()
            .with_context(|| format!("Resolve {}", source.display()))?;
        ensure!(
            !target.starts_with(destination),
            "A migration link points into the destination"
        );
        let metadata = target.metadata()?;
        let relative = relative.join(name);
        let within = allowed.iter().any(|root| target.starts_with(root))
            || external_instances && metadata.is_dir() && target.join("instance.cfg").is_file();
        ensure!(
            within || ancestors.iter().any(|root| target.starts_with(root)),
            "Linked file is outside the selected launcher data: {}",
            source.display()
        );
        if metadata.is_dir() {
            collect_directory(
                &target,
                &relative,
                false,
                allowed,
                destination,
                ancestors,
                items,
                progress,
            )?;
        } else {
            ensure!(
                metadata.is_file(),
                "Cannot migrate special file {}",
                source.display()
            );
            items.push(CopyItem::File {
                source: target,
                relative,
                length: metadata.len(),
                modified: metadata.modified().ok(),
            });
        }
    }
    ancestors.pop();
    Ok(())
}

fn copy_items(items: &[CopyItem], payload: &Path, progress: &TaskProgress) -> Result<()> {
    let total = items
        .iter()
        .map(|entry| match entry {
            CopyItem::File { length, .. } => *length,
            _ => 0,
        })
        .try_fold(0_u64, |sum, size| sum.checked_add(size))
        .context("Migration data size is too large")?;
    progress.set_status("Copying existing launcher data…");
    progress.set_progress(0, Some(total));
    let mut throttle = BatchProgressThrottle::new(total, 0);
    let mut copied = 0;
    let mut buffer = vec![0_u8; 256 * 1024];
    for item in items {
        ensure!(!progress.is_cancelled(), "Migration cancelled");
        match item {
            CopyItem::Directory(relative) => fs::create_dir_all(payload.join(relative))?,
            CopyItem::File {
                source,
                relative,
                length,
                modified,
            } => {
                let destination = payload.join(relative);
                fs::create_dir_all(
                    destination
                        .parent()
                        .context("Missing migration file parent")?,
                )?;
                ensure!(
                    source.metadata()?.len() == *length,
                    "File changed during migration: {}",
                    source.display()
                );
                let mut input = fs::File::open(source)?;
                let mut output = fs::File::options()
                    .create_new(true)
                    .write(true)
                    .open(&destination)?;
                let mut remaining = *length;
                while remaining > 0 {
                    ensure!(!progress.is_cancelled(), "Migration cancelled");
                    let chunk = remaining.min(buffer.len() as u64) as usize;
                    let count = input.read(&mut buffer[..chunk])?;
                    ensure!(
                        count > 0,
                        "File changed during migration: {}",
                        source.display()
                    );
                    output.write_all(&buffer[..count])?;
                    remaining -= count as u64;
                    copied += count as u64;
                    if throttle.should_emit_done(copied, total, false) {
                        progress.set_progress(copied, Some(total));
                    }
                }
                let metadata = input.metadata()?;
                ensure!(
                    metadata.len() == *length && metadata.modified().ok() == *modified,
                    "File changed during migration: {}",
                    source.display()
                );
                #[cfg(unix)]
                fs::set_permissions(&destination, metadata.permissions())?;
            }
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Publication {
    names: Vec<String>,
}

fn regular_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.is_dir()
            && !meta.is_symlink()
            && path.canonicalize().is_ok_and(|canonical| canonical == path)
    })
}

fn undo_publication(root: &Path, stage: &Path, publication: &Publication) -> Result<()> {
    let payload = stage.join("payload");
    let backups = stage.join("backups");
    ensure!(
        regular_directory(&payload) && regular_directory(&backups),
        "Invalid migration recovery folders"
    );
    for name in publication.names.iter().rev() {
        ensure!(
            safe_relative(Path::new(name)) && Path::new(name).components().count() == 1,
            "Invalid migration publication record"
        );
        let target = root.join(name);
        let staged = payload.join(name);
        let backup = backups.join(name);
        if !staged.exists() && target.exists() {
            fs::rename(&target, &staged)?;
        }
        if backup.exists() {
            ensure!(
                !target.exists(),
                "Migration rollback destination is occupied"
            );
            fs::rename(backup, target)?;
        }
    }
    fs::remove_file(stage.join(JOURNAL))?;
    Ok(())
}

fn recover_publications(root: &Path) -> Result<()> {
    let root = root.canonicalize()?;
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let stage = entry.path();
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with(STAGE_PREFIX)
            || !regular_directory(&stage)
        {
            continue;
        }
        let journal = stage.join(JOURNAL);
        let Some(bytes) = ini::read_optional(&journal)? else {
            continue;
        };
        let publication: Publication = serde_json::from_str(&bytes)?;
        undo_publication(&root, &stage, &publication)?;
        log::warn!(
            "Recovered interrupted launcher profile migration; its staged data is retained at {}",
            stage.display()
        );
    }
    Ok(())
}

fn publish(root: &Path, stage: &Path, progress: &TaskProgress) -> Result<()> {
    let payload = stage.join("payload");
    let backups = stage.join("backups");
    fs::create_dir(&backups)?;
    let mut names = Vec::new();
    for entry in fs::read_dir(&payload)? {
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Invalid migrated folder name"))?;
        ensure!(
            safe_relative(Path::new(&name)),
            "Invalid migrated folder name"
        );
        let target = root.join(&name);
        if target.symlink_metadata().is_ok() {
            ensure!(
                regular_directory(&target) && fs::read_dir(&target)?.next().is_none(),
                "Migration destination already contains {}",
                target.display()
            );
        }
        names.push(name);
    }
    names.sort();
    let publication = Publication { names };
    ensure!(!progress.is_cancelled(), "Migration cancelled");
    progress.set_abortable(false, false);
    progress.set_status("Finishing migration…");
    ini::write_atomic(&stage.join(JOURNAL), &serde_json::to_vec(&publication)?)?;
    let result = (|| -> Result<()> {
        for name in &publication.names {
            let target = root.join(name);
            if target.exists() {
                ensure!(
                    regular_directory(&target) && fs::read_dir(&target)?.next().is_none(),
                    "Migration destination changed: {}",
                    target.display()
                );
                fs::rename(&target, backups.join(name))?;
            }
            fs::rename(payload.join(name), target)?;
        }
        fs::remove_file(stage.join(JOURNAL))?;
        Ok(())
    })();
    if let Err(error) = result {
        undo_publication(root, stage, &publication)
            .context("Restore the destination after a failed migration")?;
        return Err(error);
    }
    Ok(())
}

struct MigrationOutcome {
    old_accounts: bool,
}

fn migrate(
    candidate: &Candidate,
    destination: &Path,
    progress: &TaskProgress,
) -> Result<MigrationOutcome> {
    let mut plan = CopyPlan::new(&candidate.root, destination)?;
    ensure!(
        !populated(&plan.destination),
        "The destination already contains a launcher profile"
    );
    let stage = tempfile::Builder::new()
        .prefix(STAGE_PREFIX)
        .tempdir_in(&plan.destination)?;
    let payload = stage.path().join("payload");
    fs::create_dir(&payload)?;
    let mut preferences = Preferences::read(&plan.source)?;
    for directory in DATA_DIRS {
        plan.add_directory(plan.source.join(directory), PathBuf::from(directory))?;
    }
    plan.add_directory(plan.source.join("logs"), PathBuf::from("imported-logs"))?;
    progress.set_status("Checking folders and settings…");
    preferences.instances_folder =
        plan.configured_directory(&preferences.instances_folder, "instances", "instances")?;
    preferences.icons_folder =
        plan.configured_directory(&preferences.icons_folder, "icons", "icons")?;
    preferences.mods_folder =
        plan.configured_directory(&preferences.mods_folder, "mods", "mods")?;
    preferences.auto_java_folder =
        plan.configured_directory(&preferences.auto_java_folder, "java", "java")?;
    preferences.skins_folder =
        plan.configured_directory(&preferences.skins_folder, "skins", "skins")?;
    preferences.template_folder =
        plan.configured_directory(&preferences.template_folder, "", "templates")?;
    for (index, directory) in preferences.additional_instance_dirs.iter_mut().enumerate() {
        *directory =
            plan.configured_directory(directory, "", &format!("instances-{}", index + 1))?;
    }
    let mut seen = HashSet::new();
    preferences.additional_instance_dirs.retain(|path| {
        !path.is_empty() && path != &preferences.instances_folder && seen.insert(path.clone())
    });
    let old_last_location = preferences.last_used_inst_dir.clone();
    preferences.last_used_inst_dir = if !old_last_location.is_empty() {
        plan.source
            .join(&old_last_location)
            .canonicalize()
            .ok()
            .and_then(|path| plan.relative_for(&path))
            .map(|path| path.to_string_lossy().into_owned())
            .filter(|path| preferences.additional_instance_dirs.contains(path))
            .unwrap_or_default()
    } else {
        String::new()
    };
    preferences.macos_folder_bookmarks.clear();
    let mut items = Vec::new();
    let allowed: Vec<_> = plan
        .mappings
        .iter()
        .map(|mapping| mapping.source.clone())
        .collect();
    let instance_roots = std::iter::once(&preferences.instances_folder)
        .chain(&preferences.additional_instance_dirs)
        .map(PathBuf::from)
        .collect::<HashSet<_>>();
    for entry in &plan.mappings {
        collect_directory(
            &entry.source,
            &entry.relative,
            instance_roots.contains(&entry.relative),
            &allowed,
            &plan.destination,
            &mut Vec::new(),
            &mut items,
            progress,
        )?;
    }
    for file in CONFIG_FILES.iter().chain(DATA_FILES) {
        let source = plan.source.join(file);
        if let Ok(metadata) = source.symlink_metadata() {
            ensure!(
                metadata.is_file() && !metadata.is_symlink(),
                "Invalid launcher file {}",
                source.display()
            );
            let relative = if CONFIG_FILES.contains(file) {
                PathBuf::from("imported-configuration").join(file)
            } else {
                PathBuf::from(file)
            };
            items.push(CopyItem::File {
                source,
                relative,
                length: metadata.len(),
                modified: metadata.modified().ok(),
            });
        }
    }
    copy_items(&items, &payload, progress)?;
    for root in instance_roots {
        let directory = payload.join(root);
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries {
            let config = entry?.path().join("instance.cfg");
            let Some(data) = ini::read_optional(&config)? else {
                continue;
            };
            let mut settings = ini::Ini::new(&data);
            for key in ["JavaPath", "GlobalDataPacksPath", "MinecraftPath"] {
                if let Some(path) = settings.get(key) {
                    settings.set(key, &plan.rebind_path(&path));
                }
            }
            // Directory/file links were materialized by the copy. The migrated
            // profile is independently editable without depending on the old launcher.
            settings.remove("linkedInstances");
            settings.save(&config)?;
            let game = config
                .parent()
                .context("Missing migrated instance folder")?;
            for directory in ["minecraft", ".minecraft"] {
                let allowlist = game.join(directory).join("allowed_symlinks.txt");
                if let Some(contents) = ini::read_optional(&allowlist)? {
                    let mut rewritten = String::new();
                    for line in contents.lines() {
                        if Path::new(line).is_absolute() {
                            rewritten.push_str(&plan.rebind_path(line));
                        } else {
                            rewritten.push_str(line);
                        }
                        rewritten.push('\n');
                    }
                    ini::write_atomic(&allowlist, rewritten.as_bytes())?;
                }
            }
        }
    }
    for path in [
        &mut preferences.java,
        &mut preferences.glfw_path,
        &mut preferences.openal_path,
        &mut preferences.sdl_path,
        &mut preferences.text_editor_path,
        &mut preferences.mcedit_path,
        &mut preferences.jprofiler_path,
        &mut preferences.visualvm_path,
        &mut preferences.downloads_folder,
    ] {
        *path = plan.rebind_path(path);
    }
    for path in preferences.pinned_java_paths.values_mut() {
        *path = plan.rebind_path(path);
    }
    let (order, active, old_accounts) = crate::system::auth::migrate_copied_accounts(
        &payload,
        &preferences.active_account,
        |path| plan.rebind_account_path(path),
    )?;
    preferences.account_order = order;
    preferences.active_account = active.unwrap_or_default();
    preferences.write(&payload)?;
    let result = publish(&plan.destination, stage.path(), progress);
    if let Err(error) = result {
        if stage.path().join(JOURNAL).exists() {
            let retained = stage.keep();
            return Err(error.context(format!(
                "Migration recovery data is at {}",
                retained.display()
            )));
        }
        return Err(error);
    }
    if let Err(error) = ini::write_atomic(
        &candidate.marker(&plan.destination),
        b"Migration completed\n",
    ) {
        log::warn!("Could not save migration reminder setting: {error:#}");
    }
    Ok(MigrationOutcome { old_accounts })
}

pub(crate) struct MigrationApp {
    progress: Arc<TaskProgress>,
    result: mpsc::Receiver<Result<MigrationOutcome>>,
    start_launcher: Option<Box<dyn FnOnce(&egui::Context) -> Result<Launcher>>>,
    launcher: Option<Launcher>,
    close_requested: bool,
}

impl MigrationApp {
    pub(crate) fn start(
        ctx: &egui::Context,
        candidate: Candidate,
        destination: PathBuf,
        start_launcher: impl FnOnce(&egui::Context) -> Result<Launcher> + 'static,
    ) -> Result<Self> {
        let wake = ctx.clone();
        let progress = TaskProgress::new(
            "Migrating launcher data",
            Arc::new(move || wake.request_repaint()),
        );
        progress.set_abortable(true, true);
        let (tx, result) = mpsc::channel();
        let worker = progress.clone();
        thread::Builder::new()
            .name("profile-migration".into())
            .spawn(move || {
                let outcome = super::run_guarded(|| migrate(&candidate, &destination, &worker));
                worker.finish();
                let _ = tx.send(outcome);
            })?;
        Ok(Self {
            progress,
            result,
            start_launcher: Some(Box::new(start_launcher)),
            launcher: None,
            close_requested: false,
        })
    }
}

impl App for MigrationApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(launcher) = &mut self.launcher {
            launcher.update(ctx, frame);
            return;
        }
        if ctx.input(|input| input.viewport().close_requested()) {
            self.close_requested = true;
            self.progress.abort();
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        let result = match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!(
                "Migration worker stopped unexpectedly"
            ))),
            Err(mpsc::TryRecvError::Empty) => None,
        };
        if let Some(result) = result {
            if self.close_requested {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            let Some(start) = self.start_launcher.take() else {
                return;
            };
            match start(ctx) {
                Ok(mut launcher) => {
                    match result {
                        Ok(outcome) if outcome.old_accounts => launcher.show_error_box(
                            "Accounts require sign-in", super::MessageBoxIcon::Information,
                            "The old account format is preserved in accounts-old.json. Sign in again to use these accounts."),
                        Err(error) if !self.progress.is_cancelled() => launcher.show_error(error.context("Launcher data migration")),
                        _ => {}
                    }
                    self.launcher = Some(launcher);
                }
                Err(error) => {
                    rfd::MessageDialog::new()
                        .set_title("Could not open launcher data")
                        .set_level(rfd::MessageLevel::Error)
                        .set_description(format!("{error:#}"))
                        .show();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            ctx.request_repaint();
            return;
        }
        let snapshot = self.progress.snapshot();
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(32.0);
                ui.heading(&snapshot.title);
                ui.add_space(20.0);
                ui.label(&snapshot.status);
                ui.add_space(12.0);
                if let Some(total) = snapshot.total.filter(|total| *total > 0) {
                    let ratio = snapshot.current as f32 / total as f32;
                    ui.add(
                        egui::ProgressBar::new(ratio.clamp(0.0, 1.0))
                            .show_percentage()
                            .desired_width(360.0),
                    );
                } else {
                    ui.spinner();
                }
                ui.add_space(16.0);
                if ui
                    .add_enabled(
                        snapshot.can_abort && !snapshot.cancelled,
                        egui::Button::new(tr("Cancel")),
                    )
                    .clicked()
                {
                    self.progress.abort();
                }
            });
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(launcher) = &mut self.launcher {
            launcher.on_exit(gl);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::Store;

    fn source_profile(parent: &Path) -> Result<(Candidate, PathBuf, PathBuf)> {
        let old = parent.join("PrismLauncher");
        let target = parent.join("PrismRust");
        let custom_instances = parent.join("External instances");
        fs::create_dir_all(&custom_instances)?;
        fs::create_dir_all(&target)?;
        let store = Store::new(old.clone())?;
        let first = store.create("Migrated world", "Original group", "1.21.1", "grass")?;
        fs::create_dir_all(first.game_dir().join("saves/World"))?;
        fs::write(
            first.game_dir().join("saves/World/level.dat"),
            b"world fixture",
        )?;
        let cfg = format!(
            "[General]\nInstanceDir=instances\nAdditionalInstanceDirs={}\nJavaPath=java/fixture/bin/java\nApplicationTheme=dark\n",
            serde_json::to_string(&vec![custom_instances.to_string_lossy().into_owned()])?
        );
        // Use the same quoting convention as Qt INI, including escaped path separators.
        let mut settings = ini::Ini::new(&cfg);
        settings.set(
            "AdditionalInstanceDirs",
            &serde_json::to_string(&vec![custom_instances.to_string_lossy().into_owned()])?,
        );
        settings.save(&old.join("prismlauncher.cfg"))?;
        let external = Store::new(old.clone())?.for_location(&custom_instances)?;
        let second = external.create("External modpack", "Extra", "1.20.1", "default")?;
        fs::write(second.game_dir().join("options.txt"), b"fixture settings")?;
        fs::create_dir_all(old.join("java/fixture/bin"))?;
        fs::write(old.join("java/fixture/bin/java"), b"java fixture")?;
        fs::create_dir_all(old.join("libraries/example"))?;
        fs::write(old.join("libraries/example/game.jar"), b"library fixture")?;
        fs::create_dir_all(old.join("logs"))?;
        fs::write(old.join("logs/old.log"), b"old log")?;
        let account = crate::system::auth::add_offline(&old, "MigratedPlayer")?;
        crate::system::auth::save_account_selection(
            &old,
            account.account_key(),
            &[account.account_key().to_owned()],
        )?;
        Ok((
            Candidate {
                name: "PrismLauncher",
                root: old,
            },
            target,
            custom_instances,
        ))
    }

    #[test]
    fn migrates_independent_profiles_settings_accounts_and_external_instance_roots() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, target, external) = source_profile(temp.path())?;
        fs::create_dir_all(target.join("logs"))?;
        fs::write(target.join("logs/current.log"), b"new launcher log")?;
        fs::create_dir_all(target.join("instances"))?;
        let discovered = discover(&target, &[temp.path().to_owned()]);
        assert_eq!(discovered.len(), 1);
        let previous_config = fs::read(candidate.root.join("prismlauncher.cfg"))?;
        let previous_accounts = fs::read(candidate.root.join("accounts.json"))?;
        let progress = TaskProgress::noop();
        let outcome = migrate(&candidate, &target, &progress)?;
        assert!(!outcome.old_accounts);
        assert!(discover(&target, &[temp.path().to_owned()]).is_empty());
        let new_store = Store::new(target.clone())?;
        let profiles = new_store.list()?;
        assert_eq!(profiles.len(), 2);
        let first = profiles
            .iter()
            .find(|instance| instance.name == "Migrated world")
            .context("Missing migrated world")?;
        let second = profiles
            .iter()
            .find(|instance| instance.name == "External modpack")
            .context("Missing migrated external instance")?;
        assert_eq!(first.group, "Original group");
        assert_eq!(second.group, "Extra");
        assert!(second.path.starts_with(target.canonicalize()?));
        assert_eq!(
            fs::read(first.game_dir().join("saves/World/level.dat"))?,
            b"world fixture"
        );
        assert_eq!(
            fs::read(second.game_dir().join("options.txt"))?,
            b"fixture settings"
        );
        assert_eq!(
            fs::read(target.join("libraries/example/game.jar"))?,
            b"library fixture"
        );
        assert_eq!(fs::read(target.join("imported-logs/old.log"))?, b"old log");
        assert_eq!(
            fs::read(target.join("logs/current.log"))?,
            b"new launcher log"
        );
        let preferences = Preferences::read(&target)?;
        assert!(Path::new(&preferences.java).is_file());
        assert!(
            target
                .join(&preferences.additional_instance_dirs[0])
                .is_dir()
        );
        let accounts = crate::system::auth::load_account_store(&target)?;
        assert_eq!(accounts.entries.len(), 1);
        assert_eq!(accounts.entries[0].username, "MigratedPlayer");
        assert_eq!(accounts.active, Some(preferences.active_account.clone()));
        new_store.rename(first, "Edited migrated world")?;
        assert_eq!(
            fs::read(candidate.root.join("prismlauncher.cfg"))?,
            previous_config
        );
        assert_eq!(
            fs::read(candidate.root.join("accounts.json"))?,
            previous_accounts
        );
        assert!(
            external
                .join("External modpack/minecraft/options.txt")
                .is_file()
        );
        assert!(
            Store::new(candidate.root.clone())?
                .list()?
                .iter()
                .any(|instance| instance.name == "Migrated world")
        );
        assert!(migrate(&candidate, &target, &progress).is_err());
        Ok(())
    }

    #[test]
    fn migration_cancellation_conflict_and_recovery_do_not_overwrite_original_data() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, target, _) = source_profile(temp.path())?;
        let original = fs::read(candidate.root.join("accounts.json"))?;
        let progress = TaskProgress::noop();
        progress.abort();
        assert!(migrate(&candidate, &target, &progress).is_err());
        assert!(!target.join("prism-rust.json").exists());
        assert_eq!(fs::read(candidate.root.join("accounts.json"))?, original);
        // Recreate an interrupted publication after moving one of two staged entries.
        let target = target.canonicalize()?;
        let stage = target.join(format!("{STAGE_PREFIX}fixture"));
        fs::create_dir_all(stage.join("payload"))?;
        fs::create_dir_all(stage.join("backups/instances"))?;
        fs::create_dir_all(target.join("instances"))?;
        fs::write(target.join("instances/temporary"), b"migrated instance")?;
        fs::write(stage.join("payload/prism-rust.json"), b"{}")?;
        ini::write_atomic(
            &stage.join(JOURNAL),
            &serde_json::to_vec(&Publication {
                names: vec!["instances".to_owned(), "prism-rust.json".to_owned()],
            })?,
        )?;
        recover_publications(&target)?;
        assert!(target.join("instances").is_dir());
        assert!(fs::read_dir(target.join("instances"))?.next().is_none());
        assert!(stage.join("payload/instances/temporary").is_file());
        assert!(!stage.join(JOURNAL).exists());
        fs::write(target.join("prism-rust.json"), b"{}")?;
        assert!(migrate(&candidate, &target, &TaskProgress::noop()).is_err());
        assert_eq!(fs::read(target.join("prism-rust.json"))?, b"{}");
        Ok(())
    }

    #[test]
    fn keeps_unsupported_legacy_accounts_and_remembers_decline() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("MultiMC");
        let target = temp.path().join("PrismRust");
        fs::create_dir(&source)?;
        fs::create_dir(&target)?;
        fs::write(
            source.join("multimc.cfg"),
            b"[General]\nInstanceDir=instances\n",
        )?;
        let old = br#"{"formatVersion":2,"accounts":[]}"#;
        fs::write(source.join("accounts.json"), old)?;
        let candidate = discover(&target, &[temp.path().to_owned()])
            .pop()
            .context("Missing MultiMC candidate")?;
        ini::write_atomic(&candidate.marker(&target), b"declined")?;
        assert!(discover(&target, &[temp.path().to_owned()]).is_empty());
        fs::remove_file(candidate.marker(&target))?;
        assert!(migrate(&candidate, &target, &TaskProgress::noop())?.old_accounts);
        assert_eq!(fs::read(target.join("accounts-old.json"))?, old);
        assert_eq!(fs::read(source.join("accounts.json"))?, old);
        assert!(!target.join("accounts.json").exists());
        Ok(())
    }

    #[test]
    fn existing_profiles_do_not_offer_repeated_migration_reminders() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, target, _) = source_profile(temp.path())?;
        let search = [temp.path().to_owned()];
        // Startup can create empty folders and local-peer files before the
        // offer. These must not prevent a first-time migration.
        fs::create_dir_all(target.join("instances"))?;
        fs::write(target.join(".prism-rust-local-peer.lock"), b"")?;
        assert_eq!(discover(&target, &search).len(), 1);

        // Even a previous version with no saved decline marker should now
        // start normally when its launcher profile already contains data.
        let preferences = b"{\"setup_completed\":true}";
        fs::write(target.join("prism-rust.json"), preferences)?;
        assert!(!candidate.marker(&target).exists());
        assert!(discover(&target, &search).is_empty());
        assert!(offer(&target)?.is_none());
        assert_eq!(fs::read(target.join("prism-rust.json"))?, preferences);
        assert!(candidate.root.join("prismlauncher.cfg").is_file());

        // Instances also make a profile populated before preferences exist.
        fs::remove_file(target.join("prism-rust.json"))?;
        fs::create_dir(target.join("instances/Existing"))?;
        assert!(discover(&target, &search).is_empty());
        Ok(())
    }
}
