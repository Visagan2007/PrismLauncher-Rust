use super::{
    Launcher, Preferences, ProgressDialogUiState,
    artwork::{Artwork, SvgTone},
    localization::{tr, tr_args},
    message_box::{MessageBoxIcon, MessageBoxState, message_viewport_title, paint_status_icon},
    progress_dialog::{PROGRESS_WIDTH, show_startup_progress},
    widgets::{DialogButtonGroup, paint_vector_chevron, platform_button_order, ui_bold_font},
};
use crate::{
    instances::{components::strip_windows_verbatim, ini, plain_copy_entry},
    system::progress::{BatchProgressThrottle, TaskProgress, format_transfer_details},
};
use anyhow::{Context as _, Result, ensure};
use eframe::{
    App,
    egui::{self, ViewportCommand},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    env, fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Instant,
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

    fn has_config(&self) -> bool {
        CONFIG_FILES[..3]
            .iter()
            .any(|file| self.root.join(file).is_file())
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
                if candidate.has_config() {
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

pub(crate) fn offer(destination: &Path) -> Result<VecDeque<Candidate>> {
    recover_publications(destination)?;
    let mut search = Vec::new();
    if let Some(parent) = destination.parent() {
        search.push(parent.to_owned());
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd"))]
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
    Ok(discover(destination, &search).into())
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

struct CopyItem {
    source: PathBuf,
    relative: PathBuf,
    length: u64,
    modified: Option<std::time::SystemTime>,
    runtime_log: bool,
}

// Keep the exception local to the launcher's own logs and each instance's
// game log directory. Worlds and mods can contain unrelated files named *.log.
fn runtime_log_directory(relative: &Path, instance_roots: &HashSet<PathBuf>) -> bool {
    relative == Path::new("imported-logs")
        || (relative.ends_with("minecraft/logs") || relative.ends_with(".minecraft/logs"))
            && relative
                .ancestors()
                .nth(3)
                .is_some_and(|root| root == Path::new("instances") || instance_roots.contains(root))
}

fn log_unavailable(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
        // Windows sharing and lock violations while the game is writing.
        || (cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)))
}

fn collect_directory(
    directory: &Path,
    relative: &Path,
    instance_roots: &HashSet<PathBuf>,
    allowed: &[PathBuf],
    destination: &Path,
    payload: &Path,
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
    // Create each staged directory once, including empty directories. File
    // workers never have to probe or race to create their parent directories.
    fs::create_dir_all(payload.join(relative))?;
    let external_instances = ancestors.len() == 1 && instance_roots.contains(relative);
    let log_directory = runtime_log_directory(relative, instance_roots);
    for entry in fs::read_dir(&directory)? {
        ensure!(!progress.is_cancelled(), "Migration cancelled");
        let entry = entry?;
        let name = entry.file_name();
        if external_instances
            && (name.to_string_lossy().starts_with(".prism-rust-") || name == ".tmp")
        {
            continue;
        }
        let source = entry.path();
        let runtime_log = log_directory
            && source
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("log"));
        // The parent is canonical. Windows already returns file metadata with
        // directory enumeration. Only links and reparse points need resolving.
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) if runtime_log && log_unavailable(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        let plain = plain_copy_entry(&metadata);
        let (target, metadata) = if plain {
            (source, metadata)
        } else {
            let target = source
                .canonicalize()
                .with_context(|| format!("Resolve {}", source.display()))?;
            ensure!(
                !target.starts_with(destination),
                "A migration link points into the destination"
            );
            let metadata = target.metadata()?;
            let within = allowed.iter().any(|root| target.starts_with(root))
                || external_instances && metadata.is_dir() && target.join("instance.cfg").is_file();
            ensure!(
                within || ancestors.iter().any(|root| target.starts_with(root)),
                "Linked file is outside the selected launcher data: {}",
                source.display()
            );
            (target, metadata)
        };
        let relative = relative.join(name);
        if metadata.is_dir() {
            collect_directory(
                &target,
                &relative,
                instance_roots,
                allowed,
                destination,
                payload,
                ancestors,
                items,
                progress,
            )?;
        } else {
            ensure!(
                metadata.is_file(),
                "Cannot migrate special file {}",
                target.display()
            );
            items.push(CopyItem {
                source: target,
                relative,
                length: metadata.len(),
                modified: metadata.modified().ok(),
                runtime_log: runtime_log && plain,
            });
        }
    }
    ancestors.pop();
    Ok(())
}

fn copy_status(relative: &Path) -> String {
    let path = relative.to_string_lossy();
    let len = path.chars().count();
    if len > 50 {
        let first = path.chars().take(20).collect::<String>();
        let last = path.chars().skip(len - 29).collect::<String>();
        format!("Copying {first}…{last}…")
    } else {
        format!("Copying {path}…")
    }
}

fn copy_file(
    item: &CopyItem,
    payload: &Path,
    buffer: &mut [u8],
    mut report: impl FnMut(u64, u64) -> Result<()>,
) -> Result<()> {
    let mut input = match fs::File::open(&item.source) {
        Ok(input) => input,
        Err(error) if item.runtime_log && log_unavailable(&error) => {
            log::warn!(
                "Skipping unavailable log {}: {error}",
                item.relative.display()
            );
            return report(0, item.length);
        }
        Err(error) => return Err(error.into()),
    };
    let mut output = fs::File::create_new(payload.join(&item.relative))?;
    // Never chase a running game's writes. Copy at most the bytes seen at
    // scan time, and allow an earlier EOF if the log was truncated.
    let mut remaining = item.length;
    while remaining > 0 {
        let chunk = remaining.min(buffer.len() as u64) as usize;
        let count = match input.read(&mut buffer[..chunk]) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if item.runtime_log && log_unavailable(&error) => {
                log::warn!(
                    "Log became unavailable {}: {error}",
                    item.relative.display()
                );
                break;
            }
            Err(error) => return Err(error.into()),
        };
        output.write_all(&buffer[..count])?;
        remaining -= count as u64;
        report(count as u64, 0)?;
    }
    let metadata = input.metadata()?;
    if item.runtime_log {
        if remaining > 0 {
            report(0, remaining)?;
        }
    } else {
        ensure!(
            remaining == 0
                && metadata.len() == item.length
                && metadata.modified().ok() == item.modified,
            "File changed during migration. Close the game and the original launcher, then try again."
        );
    }
    #[cfg(unix)]
    output.set_permissions(metadata.permissions())?;
    Ok(())
}

fn copy_items(items: &[CopyItem], payload: &Path, progress: &TaskProgress) -> Result<()> {
    let total = items
        .iter()
        .try_fold(0_u64, |sum, item| sum.checked_add(item.length))
        .context("Migration data size is too large")?;
    let Some(first) = items.first() else {
        return Ok(());
    };
    progress.set_status(copy_status(&first.relative));
    progress.set_progress(0, Some(total));
    let started = Instant::now();
    // Serialize only accounting so concurrent updates cannot move the bar backwards.
    let meter = Mutex::new((0_u64, total, BatchProgressThrottle::new(total, 0)));
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let worker = || -> Result<()> {
        let mut buffer = vec![0_u8; 256 * 1024];
        while !failed.load(Ordering::Relaxed) {
            ensure!(!progress.is_cancelled(), "Migration cancelled");
            let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) else {
                break;
            };
            let result = copy_file(item, payload, &mut buffer, |count, skipped| {
                ensure!(!progress.is_cancelled(), "Migration cancelled");
                ensure!(
                    !failed.load(Ordering::Relaxed),
                    "Another copy worker failed"
                );
                let mut meter = meter.lock().unwrap();
                let (copied, total, throttle) = &mut *meter;
                *copied += count;
                *total -= skipped;
                if throttle.should_emit_done(*copied, *total, false) {
                    let elapsed = started.elapsed();
                    progress.set_progress(*copied, Some(*total));
                    progress.set_status(copy_status(&item.relative));
                    progress.set_details(format_transfer_details(
                        *copied,
                        Some(*total),
                        elapsed,
                        *copied as f64 / elapsed.as_secs_f64(),
                    ));
                }
                Ok(())
            });
            // Stop other workers at the next chunk, but keep the first error.
            if let Err(error) = result
                && !failed.swap(true, Ordering::Relaxed)
            {
                return Err(error.context(format!("Could not copy {}", item.relative.display())));
            }
        }
        Ok(())
    };
    // Bound disk contention and reuse the migration thread as one worker.
    let workers = thread::available_parallelism()
        .map_or(2, usize::from)
        .min(4)
        .min(items.len());
    thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 1..workers {
            if let Ok(handle) = thread::Builder::new()
                .name("migration-copy".into())
                .spawn_scoped(scope, &worker)
            {
                handles.push(handle);
            }
        }
        worker()?;
        for handle in handles {
            handle
                .join()
                .map_err(|_| anyhow::anyhow!("Migration copy worker stopped"))??;
        }
        Ok(())
    })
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
    progress.set_abortable(true, false);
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
    progress.set_status("Scanning files...");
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
            &instance_roots,
            &allowed,
            &plan.destination,
            &payload,
            &mut Vec::new(),
            &mut items,
            progress,
        )?;
    }
    for file in CONFIG_FILES.iter().chain(DATA_FILES) {
        let source = plan.source.join(file);
        if let Ok(metadata) = source.symlink_metadata() {
            ensure!(
                metadata.is_file() && plain_copy_entry(&metadata),
                "Invalid launcher file {}",
                source.display()
            );
            let relative = if CONFIG_FILES.contains(file) {
                fs::create_dir_all(payload.join("imported-configuration"))?;
                PathBuf::from("imported-configuration").join(file)
            } else {
                PathBuf::from(file)
            };
            items.push(CopyItem {
                source,
                relative,
                length: metadata.len(),
                modified: metadata.modified().ok(),
                runtime_log: false,
            });
        }
    }
    copy_items(&items, &payload, progress)?;
    drop(items);
    ensure!(!progress.is_cancelled(), "Migration cancelled");
    progress.set_status("Updating launcher settings…");
    progress.set_details("");
    for root in instance_roots {
        let directory = payload.join(root);
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries {
            ensure!(!progress.is_cancelled(), "Migration cancelled");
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

const PROMPT_TITLE: &str = "Migrate launcher data";
const PROGRESS_TITLE: &str = "Migrating launcher data";

pub(crate) fn initial_window() -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title(message_viewport_title(PROMPT_TITLE))
        .with_inner_size([PROGRESS_WIDTH, 144.0])
        .with_resizable(false)
}

#[derive(Clone, Copy, PartialEq)]
enum MigrationChoice {
    Copy,
    Skip,
}

fn details_toggle(ui: &mut egui::Ui, expanded: &mut bool, failed: bool, color: egui::Color32) {
    let label = tr(match (failed, *expanded) {
        (false, false) => "Show folders",
        (false, true) => "Hide folders",
        (true, false) => "Show details",
        (true, true) => "Hide details",
    });
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = ui.painter().layout_no_wrap(label.to_string(), font, color);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(text.size().x + 22.0, 28.0), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label.as_ref())
    });
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        *expanded = !*expanded;
    }
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect.expand2(egui::vec2(5.0, 0.0)),
            4.0,
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    ui.painter().galley(
        rect.left_center() - egui::vec2(0.0, text.size().y / 2.0),
        text,
        color,
    );
    paint_vector_chevron(
        ui.painter(),
        rect.right_center() - egui::vec2(9.0, 0.0),
        4.0,
        2.0,
        color,
        !*expanded,
    );
}

fn migration_error_summary(error: &anyhow::Error) -> String {
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        if cfg!(windows) && matches!(io.raw_os_error(), Some(32 | 33)) {
            return tr("A file is in use. Close Minecraft and the original launcher, then retry.")
                .into_owned();
        }
        match io.kind() {
            std::io::ErrorKind::StorageFull => return tr("There isn’t enough space in the destination folder. Free up some space, then retry.").into_owned(),
            std::io::ErrorKind::PermissionDenied => return tr("Access was denied. Check the permissions for both folders, then retry.").into_owned(),
            _ => {}
        }
    }
    let reason = error.root_cause().to_string();
    if reason.chars().count() > 160 || reason.lines().count() > 3 || reason.contains(r"\\?\") {
        return tr("Check the error details below, then retry or continue with Quick Setup.")
            .into_owned();
    }
    reason
}

fn migration_prompt(
    ui: &mut egui::Ui,
    candidate: &Candidate,
    destination: &Path,
    logo: Option<&egui::TextureHandle>,
    state: &mut MessageBoxState,
    failure: Option<&anyhow::Error>,
) -> Option<MigrationChoice> {
    use egui::{Align, Button, Frame, Layout, Margin, RichText, Vec2, vec2};

    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let name = match candidate.name {
        "PrismLauncher" => "Prism Launcher",
        name => name,
    };
    let failed = failure.is_some();
    let heading = if failed {
        tr_args("Couldn’t copy data from %1", &[name])
    } else {
        tr_args("Copy data from %1?", &[name])
    };
    ui.spacing_mut().item_spacing.y = 0.0;
    Frame::new().inner_margin(Margin::symmetric(18, 16)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        ui.horizontal_top(|ui| {
            if failed {
                paint_status_icon(ui, MessageBoxIcon::Critical, 40.0);
            } else if let Some(logo) = logo {
                ui.image((logo.id(), Vec2::splat(40.0)));
            }
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(heading)
                    .font(ui_bold_font(ui, 17.0)).color(theme.active.window_text));
                ui.add_space(5.0);
                let color = super::theme::rainbow::mix(theme.active.window_text, theme.active.window, 0.16);
                if let Some(error) = failure {
                    let reason = migration_error_summary(error);
                    ui.add(egui::Label::new(RichText::new(reason).color(color)).wrap().selectable(true));
                } else {
                    ui.label(RichText::new(tr("Your instances, settings, compatible accounts and game files will be copied. Your original files will stay in place.")).color(color));
                }
            });
        });
    });

    ui.add(egui::Separator::default().spacing(1.0));
    let mut choice = None;
    Frame::new()
        .fill(theme.active.alternate_base)
        .inner_margin(Margin::symmetric(16, 11))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 28.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    details_toggle(ui, &mut state.details_expanded, failed, theme.active.link);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let actions = [MigrationChoice::Copy, MigrationChoice::Skip];
                        for &action in platform_button_order(&actions, |action| match action {
                            MigrationChoice::Copy => DialogButtonGroup::Accept,
                            MigrationChoice::Skip => DialogButtonGroup::Reject,
                        }) {
                            let button = match action {
                                MigrationChoice::Copy => Button::new(
                                    RichText::new(tr(if failed { "Retry" } else { "Copy data" }))
                                        .color(theme.active.highlighted_text),
                                )
                                .fill(theme.active.highlight),
                                MigrationChoice::Skip => {
                                    Button::new(tr(if failed { "Quick Setup" } else { "Skip" }))
                                }
                            };
                            let response = ui.add(
                                button.min_size(vec2(if failed { 104.0 } else { 90.0 }, 28.0)),
                            );
                            if action == MigrationChoice::Copy
                                && !state.focus_applied
                                && !ui.is_sizing_pass()
                            {
                                response.request_focus();
                                state.focus_applied = true;
                            }
                            if response.clicked() {
                                choice = Some(action);
                            }
                        }
                    });
                },
            );
        });
    if state.details_expanded {
        ui.add(egui::Separator::default().spacing(1.0));
        Frame::new()
            .inner_margin(Margin::symmetric(18, 12))
            .show(ui, |ui| {
                // Measure both paths even while the viewport still has its collapsed height.
                egui::ScrollArea::vertical()
                    .min_scrolled_height(170.0)
                    .max_height(170.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if let Some(error) = failure {
                            ui.label(
                                RichText::new(tr("Migration error")).font(ui_bold_font(ui, 12.5)),
                            );
                            ui.add_space(2.0);
                            let details = format!("{error:#}");
                            #[cfg(windows)]
                            let details = details.replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "");
                            ui.add(egui::Label::new(details).selectable(true).wrap());
                            ui.add_space(10.0);
                        }
                        for (index, (label, path)) in [
                            ("Source folder", candidate.root.as_path()),
                            ("Destination folder", destination),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            if index > 0 {
                                ui.add_space(10.0);
                            }
                            ui.label(RichText::new(tr(label)).font(ui_bold_font(ui, 12.5)));
                            ui.add_space(2.0);
                            let path = strip_windows_verbatim(path.to_owned());
                            ui.add(
                                egui::Label::new(path.to_string_lossy())
                                    .selectable(true)
                                    .wrap(),
                            );
                        }
                    });
            });
    }
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        return Some(MigrationChoice::Skip);
    }
    choice
}

enum MigrationStep {
    Offer,
    Copying {
        dialog: Box<ProgressDialogUiState>,
        result: mpsc::Receiver<Result<MigrationOutcome>>,
    },
    Failed(anyhow::Error),
}

pub(crate) struct MigrationApp {
    candidates: VecDeque<Candidate>,
    destination: PathBuf,
    prompt: MessageBoxState,
    logo: Option<egui::TextureHandle>,
    size: Option<egui::Vec2>,
    step: MigrationStep,
    start_launcher: Option<Box<dyn FnOnce(&egui::Context) -> Result<Launcher>>>,
    launcher: Option<Launcher>,
    close_requested: bool,
}

impl MigrationApp {
    pub(crate) fn start(
        ctx: &egui::Context,
        candidates: VecDeque<Candidate>,
        destination: PathBuf,
        start_launcher: impl FnOnce(&egui::Context) -> Result<Launcher> + 'static,
    ) -> Self {
        Launcher::configure_fonts(ctx, &Preferences::default().console_font);
        Launcher::apply_startup_theme(ctx, &super::theme::ThemeRegistry::default());
        Self {
            candidates,
            destination,
            prompt: MessageBoxState::default(),
            logo: Artwork::load_svg_toned(
                ctx,
                "migration-logo",
                include_bytes!("../../assets/app-icon.svg"),
                SvgTone::Normal,
            ),
            size: None,
            step: MigrationStep::Offer,
            start_launcher: Some(Box::new(start_launcher)),
            launcher: None,
            close_requested: false,
        }
    }

    fn begin_copy(&mut self, ctx: &egui::Context, candidate: Candidate) -> Result<()> {
        let wake = ctx.clone();
        let progress = TaskProgress::new(PROGRESS_TITLE, Arc::new(move || wake.request_repaint()));
        progress.set_abortable(true, true);
        let (tx, result) = mpsc::channel();
        let worker = progress.clone();
        let destination = self.destination.clone();
        let retry = matches!(self.step, MigrationStep::Failed(_));
        worker.set_status("Scanning files...");
        thread::Builder::new()
            .name("profile-migration".into())
            .spawn(move || {
                let outcome = super::run_guarded(|| {
                    // A previous publication may have left a rollback journal.
                    if retry {
                        recover_publications(&destination)?;
                    }
                    ensure!(candidate.has_config(), "The original launcher configuration is unavailable. Check the source folder and try again.");
                    migrate(&candidate, &destination, &worker)
                });
                let _ = tx.send(outcome);
                worker.finish();
            })?;
        self.step = MigrationStep::Copying {
            dialog: Box::new(ProgressDialogUiState::new(progress)),
            result,
        };
        self.size = None;
        ctx.send_viewport_cmd(ViewportCommand::Title(message_viewport_title(
            PROGRESS_TITLE,
        )));
        Ok(())
    }

    fn resize(&mut self, ctx: &egui::Context, size: egui::Vec2) {
        if self.size != Some(size) {
            self.size = Some(size);
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        }
    }

    fn show_prompt(&mut self, ctx: &egui::Context, step: MigrationStep) {
        self.step = step;
        self.prompt = MessageBoxState::default();
        ctx.send_viewport_cmd(ViewportCommand::Title(message_viewport_title(PROMPT_TITLE)));
        ctx.request_repaint();
    }

    fn update_migration(&mut self, ctx: &egui::Context) -> Option<MigrationOutcome> {
        if let MigrationStep::Copying { dialog, result } = &mut self.step {
            if ctx.input(|input| input.viewport().close_requested()) {
                self.close_requested = true;
                dialog.progress.abort();
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            let outcome = match result.try_recv() {
                Ok(outcome) => outcome,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(anyhow::anyhow!("Migration worker stopped unexpectedly"))
                }
                Err(mpsc::TryRecvError::Empty) => {
                    let size = show_startup_progress(ctx, dialog);
                    if self.size.is_none() {
                        self.resize(ctx, size);
                    }
                    return None;
                }
            };
            if self.close_requested {
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return None;
            }
            let next = match outcome {
                Ok(outcome) => return Some(outcome),
                Err(_) if dialog.progress.is_cancelled() => MigrationStep::Offer,
                Err(error) => MigrationStep::Failed(error),
            };
            self.show_prompt(ctx, next);
            return None;
        }

        let Some(candidate) = self.candidates.front() else {
            return Some(MigrationOutcome {
                old_accounts: false,
            });
        };
        let failure = match &self.step {
            MigrationStep::Failed(error) => Some(error),
            _ => None,
        };
        // Dismissing an error must not implicitly accept Quick Setup.
        if failure.is_some()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.show_prompt(ctx, MigrationStep::Offer);
            return None;
        }
        let panel = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(ctx.style().visuals.window_fill))
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    migration_prompt(
                        ui,
                        candidate,
                        &self.destination,
                        self.logo.as_ref(),
                        &mut self.prompt,
                        failure,
                    )
                })
            })
            .inner;
        if let Some(answer) = panel.inner {
            // Keep the candidate at the front until the user explicitly skips
            // it. Retry must never switch to another discovered launcher.
            if answer == MigrationChoice::Copy {
                if let Err(error) = self.begin_copy(ctx, candidate.clone()) {
                    self.show_prompt(ctx, MigrationStep::Failed(error));
                }
            } else if failure.is_some() {
                return Some(MigrationOutcome {
                    old_accounts: false,
                });
            } else {
                if let Err(error) = ini::write_atomic(
                    &candidate.marker(&self.destination),
                    b"Migration declined\n",
                ) {
                    log::warn!("Could not save migration reminder setting: {error:#}");
                }
                self.candidates.pop_front();
                self.prompt = MessageBoxState::default();
            }
            ctx.request_repaint();
        } else {
            self.resize(
                ctx,
                egui::vec2(PROGRESS_WIDTH, panel.response.rect.height().ceil()),
            );
        }
        None
    }
}

impl App for MigrationApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(launcher) = &mut self.launcher {
            launcher.update(ctx, frame);
            return;
        }
        let Some(outcome) = self.update_migration(ctx) else {
            return;
        };
        let Some(start) = self.start_launcher.take() else {
            return;
        };
        match start(ctx) {
            Ok(mut launcher) => {
                let mut main = super::default_main_window().with_resizable(true);
                if let Some(saved) = launcher.preferences.native_windows.get("main") {
                    main = saved.apply(main);
                }
                for command in initial_window().patch(main).0 {
                    ctx.send_viewport_cmd(command);
                }
                if outcome.old_accounts {
                    launcher.show_error_box(
                        "Accounts require sign-in", super::MessageBoxIcon::Information,
                        "The old account format is preserved in accounts-old.json. Sign in again to use these accounts.");
                }
                self.launcher = Some(launcher);
            }
            Err(error) => {
                rfd::MessageDialog::new()
                    .set_title("Could not open launcher data")
                    .set_level(rfd::MessageLevel::Error)
                    .set_description(format!("{error:#}"))
                    .show();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        ctx.request_repaint();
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

    fn migration_frame(
        app: &mut MigrationApp,
        ctx: &egui::Context,
        key: Option<egui::Key>,
    ) -> Option<MigrationOutcome> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                app.size
                    .unwrap_or_else(|| initial_window().inner_size.unwrap()),
            )),
            events: key
                .into_iter()
                .map(|key| egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                })
                .collect(),
            ..Default::default()
        };
        let mut result = None;
        let _ = ctx.run(input, |ctx| result = app.update_migration(ctx));
        result
    }

    fn dialog_frame(
        app: &mut MigrationApp,
        ctx: &egui::Context,
        key: Option<egui::Key>,
    ) -> Result<()> {
        ensure!(
            migration_frame(app, ctx, key).is_none(),
            "Unexpected handoff to launcher"
        );
        Ok(())
    }

    fn finish_attempt(
        app: &mut MigrationApp,
        ctx: &egui::Context,
    ) -> Result<Option<MigrationOutcome>> {
        let MigrationStep::Copying { dialog, .. } = &app.step else {
            anyhow::bail!("No migration started");
        };
        let start = Instant::now();
        while !dialog.progress.is_finished() {
            ensure!(start.elapsed().as_secs() < 15, "Migration timed out");
            thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(migration_frame(app, ctx, None))
    }

    #[test]
    fn retry_keeps_the_source_and_rescans_before_handoff() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, target, _) = source_profile(temp.path())?;
        let other = Candidate {
            name: "MultiMC",
            root: temp.path().join("MultiMC"),
        };
        let ctx = egui::Context::default();
        let mut app = MigrationApp::start(
            &ctx,
            [candidate.clone(), other].into(),
            target.clone(),
            |_| unreachable!(),
        );
        let blocked = candidate.root.join("assets");
        fs::write(&blocked, b"not a folder")?;
        let mut previous = None;
        for _ in 0..2 {
            dialog_frame(&mut app, &ctx, None)?;
            dialog_frame(&mut app, &ctx, Some(egui::Key::Enter))?;
            let MigrationStep::Copying { dialog, .. } = &app.step else {
                anyhow::bail!("Expected a fresh copy attempt");
            };
            if let Some(old) = previous.replace(dialog.progress.clone()) {
                assert!(!Arc::ptr_eq(&old, &dialog.progress));
            }
            assert!(finish_attempt(&mut app, &ctx)?.is_none());
            assert!(matches!(app.step, MigrationStep::Failed(_)));
            assert_eq!(app.candidates.front().unwrap().root, candidate.root);
            assert!(!candidate.marker(&target).exists());
            assert!(fs::read_dir(&target)?.next().is_none());
        }
        fs::remove_file(&blocked)?;
        fs::create_dir(&blocked)?;
        fs::write(blocked.join("added-after-failure"), b"new")?;
        dialog_frame(&mut app, &ctx, None)?;
        dialog_frame(&mut app, &ctx, Some(egui::Key::Enter))?;
        assert!(finish_attempt(&mut app, &ctx)?.is_some());
        assert_eq!(fs::read(target.join("assets/added-after-failure"))?, b"new");
        assert!(candidate.marker(&target).is_file());
        Ok(())
    }

    #[test]
    fn disconnected_worker_allows_explicit_setup_without_marking_migration_complete() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let (candidate, target, _) = source_profile(temp.path())?;
        let ctx = egui::Context::default();
        let mut app = MigrationApp::start(
            &ctx,
            [candidate.clone()].into(),
            target.clone(),
            |_| unreachable!(),
        );
        let (tx, result) = mpsc::channel();
        drop(tx);
        app.step = MigrationStep::Copying {
            dialog: Box::new(ProgressDialogUiState::new(TaskProgress::noop())),
            result,
        };
        dialog_frame(&mut app, &ctx, None)?;
        assert!(matches!(app.step, MigrationStep::Failed(_)));
        dialog_frame(&mut app, &ctx, None)?;
        let compact = app.size.unwrap();
        app.prompt.details_expanded = true;
        dialog_frame(&mut app, &ctx, None)?;
        assert!(app.size.unwrap().y > compact.y);
        let x = if cfg!(target_os = "macos") {
            compact.x - 180.0
        } else {
            compact.x - 65.0
        };
        let pos = egui::pos2(x, compact.y - 25.0);
        assert!(click_prompt(&mut app, &ctx, pos).is_some());
        assert!(!candidate.marker(&target).exists());
        assert!(!populated(&target));
        Ok(())
    }

    fn click_prompt(
        app: &mut MigrationApp,
        ctx: &egui::Context,
        pos: egui::Pos2,
    ) -> Option<MigrationOutcome> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                app.size.unwrap(),
            )),
            events: std::iter::once(egui::Event::PointerMoved(pos))
                .chain([true, false].map(|pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }))
                .collect(),
            ..Default::default()
        };
        let mut result = None;
        let _ = ctx.run(input, |ctx| result = app.update_migration(ctx));
        result
    }

    #[test]
    fn folder_toggle_opens_both_paths_and_collapses_without_starting_a_copy() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, target, _) = source_profile(temp.path())?;
        let ctx = egui::Context::default();
        let mut app =
            MigrationApp::start(&ctx, [candidate].into(), target.clone(), |_| unreachable!());
        dialog_frame(&mut app, &ctx, None)?;
        let compact = app.size.unwrap();
        // Click the left side of the footer, which stays in place when expanded.
        let pos = egui::pos2(35.0, compact.y - 25.0);
        for expand in [true, false] {
            assert!(click_prompt(&mut app, &ctx, pos).is_none());
            assert_eq!(app.prompt.details_expanded, expand);
            dialog_frame(&mut app, &ctx, None)?;
            if expand {
                assert!(app.size.unwrap().y > compact.y + 90.0);
            } else {
                assert_eq!(app.size, Some(compact));
            }
            assert!(matches!(app.step, MigrationStep::Offer));
            assert!(!populated(&target));
        }
        Ok(())
    }

    #[test]
    fn startup_dialog_requires_consent_and_advances_to_next_launcher() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, target, _) = source_profile(temp.path())?;
        let other = Candidate {
            name: "PolyMC",
            root: temp.path().join("PolyMC"),
        };
        let ctx = egui::Context::default();
        let mut app = MigrationApp::start(
            &ctx,
            [other.clone(), candidate.clone()].into(),
            target.clone(),
            |_| unreachable!(),
        );
        dialog_frame(&mut app, &ctx, None)?;
        assert!(matches!(app.step, MigrationStep::Offer));
        assert!(!populated(&target));
        assert!(app.size.unwrap().y < 300.0);
        dialog_frame(&mut app, &ctx, Some(egui::Key::Escape))?;
        assert!(other.marker(&target).is_file());
        assert!(!candidate.marker(&target).exists());
        dialog_frame(&mut app, &ctx, None)?;
        dialog_frame(&mut app, &ctx, Some(egui::Key::Enter))?;
        assert!(finish_attempt(&mut app, &ctx)?.is_some());
        assert!(target.join("prism-rust.json").is_file());
        Ok(())
    }

    #[test]
    fn startup_progress_uses_prism_abort_and_shortens_unicode_paths() -> Result<()> {
        let ctx = egui::Context::default();
        let mut app =
            MigrationApp::start(&ctx, VecDeque::new(), PathBuf::new(), |_| unreachable!());
        let (_tx, rx) = mpsc::channel();
        let progress = TaskProgress::noop();
        progress.set_abortable(true, true);
        app.step = MigrationStep::Copying {
            dialog: Box::new(ProgressDialogUiState::new(progress.clone())),
            result: rx,
        };
        let path = format!("instances/{}/level.dat", "世界".repeat(40));
        let status = copy_status(Path::new(&path));
        assert!(status.starts_with("Copying instances/"));
        assert!(status.ends_with("/level.dat…"));
        assert_eq!(status.chars().count(), 59);
        progress.set_status("Scanning files...");
        dialog_frame(&mut app, &ctx, None)?;
        let fixed = app.size.unwrap();
        let mut previous = None;
        for (name, details) in [
            (
                format!("Copying\ninstances/\n{status}"),
                "4.62 GiB / 11.90 GiB\n458.61 MiB /s (16 s)",
            ),
            (
                "Copying options.txt…".to_owned(),
                "1 MiB / 2 MiB\n1 MiB /s (1 s)",
            ),
            (status, ""),
        ] {
            progress.set_status(name);
            progress.set_details(details);
            progress.set_progress(1, Some(2));
            dialog_frame(&mut app, &ctx, None)?;
            dialog_frame(&mut app, &ctx, None)?;
            assert_eq!(app.size, Some(fixed));
            let MigrationStep::Copying { dialog, .. } = &app.step else {
                unreachable!()
            };
            let abort = ctx.read_response(dialog.abort_button_id.unwrap()).unwrap();
            let gap = fixed.y - abort.rect.bottom();
            assert!((7.0..=9.0).contains(&gap), "bottom gap: {gap}");
            if let Some(rect) = previous.replace(abort.rect) {
                assert_eq!(rect, abort.rect);
            }
        }
        dialog_frame(&mut app, &ctx, Some(egui::Key::Escape))?;
        assert!(progress.is_cancelled());
        Ok(())
    }

    #[test]
    fn parallel_copy_preserves_empty_files_and_reports_exact_byte_count() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let payload = temp.path().join("payload");
        fs::create_dir(&payload)?;
        let mut items = Vec::new();
        let mut total = 0;
        for n in 0..12 {
            let relative = PathBuf::from(format!("file-{n}"));
            let source = temp.path().join(&relative);
            fs::write(&source, vec![n as u8; n * 50_000])?;
            let metadata = source.metadata()?;
            total += metadata.len();
            items.push(CopyItem {
                source,
                relative,
                length: metadata.len(),
                modified: metadata.modified().ok(),
                runtime_log: false,
            });
        }
        let progress = TaskProgress::noop();
        copy_items(&items, &payload, &progress)?;
        let snap = progress.snapshot();
        assert_eq!((snap.current, snap.total), (total, Some(total)));
        for file in &items {
            assert_eq!(
                fs::read(&file.source)?,
                fs::read(payload.join(&file.relative))?
            );
        }
        // A conflicting staged path must never be truncated by a worker.
        fs::write(payload.join("file-0"), b"keep")?;
        assert!(copy_items(&items, &payload, &progress).is_err());
        assert_eq!(fs::read(payload.join("file-0"))?, b"keep");
        let second = temp.path().join("second");
        fs::create_dir(&second)?;
        fs::write(&items[0].source, b"changed")?;
        assert!(copy_items(&items, &second, &progress).is_err());
        assert!(!progress.is_cancelled());
        Ok(())
    }

    // Change the source deterministically between enumeration and the first copy.
    fn on_copy_start(change: impl Fn() + Send + Sync + 'static) -> Arc<TaskProgress> {
        let watch = Arc::new(std::sync::OnceLock::<std::sync::Weak<TaskProgress>>::new());
        let handle = watch.clone();
        let changed = AtomicBool::new(false);
        let progress = TaskProgress::with_wake(Arc::new(move || {
            if let Some(task) = watch.get().and_then(std::sync::Weak::upgrade)
                && task.snapshot().status.starts_with("Copying ")
                && !changed.swap(true, Ordering::Relaxed)
            {
                change();
            }
        }));
        handle.set(Arc::downgrade(&progress)).unwrap();
        progress
    }

    #[test]
    fn migration_survives_an_active_minecraft_log() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, target, external) = source_profile(temp.path())?;
        let relative = Path::new("instances/Migrated world/minecraft/logs/latest.log");
        let log = candidate.root.join(relative);
        fs::create_dir_all(log.parent().unwrap())?;
        fs::write(&log, b"started\n")?;
        let legacy = Path::new("External modpack/.minecraft/logs/debug.log");
        let debug = external.join(legacy);
        fs::create_dir_all(debug.parent().unwrap())?;
        fs::write(&debug, b"previous contents")?;
        let rotated = candidate.root.join("logs/old.log");
        let source = log.clone();
        let progress = on_copy_start(move || {
            fs::OpenOptions::new()
                .append(true)
                .open(&source)
                .unwrap()
                .write_all(b"running\n")
                .unwrap();
            fs::write(&debug, b"new").unwrap();
            fs::remove_file(&rotated).unwrap();
        });
        migrate(&candidate, &target, &progress)?;
        assert_eq!(fs::read(log)?, b"started\nrunning\n");
        assert_eq!(fs::read(target.join(relative))?, b"started\n");
        let prefs = Preferences::read(&target)?;
        assert_eq!(
            fs::read(target.join(&prefs.additional_instance_dirs[0]).join(legacy))?,
            b"new"
        );
        assert!(!target.join("imported-logs/old.log").exists());
        assert_eq!(
            fs::read(target.join("instances/Migrated world/minecraft/saves/World/level.dat"))?,
            b"world fixture"
        );
        let snap = progress.snapshot();
        assert_eq!(Some(snap.current), snap.total);
        Ok(())
    }

    #[test]
    fn changing_a_log_inside_a_world_still_stops_migration() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, target, _) = source_profile(temp.path())?;
        let file = candidate
            .root
            .join("instances/Migrated world/minecraft/saves/World/logs/latest.log");
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(&file, b"before")?;
        let progress = on_copy_start(move || fs::write(&file, b"changed").unwrap());
        let error = migrate(&candidate, &target, &progress)
            .err()
            .context("Expected migration failure")?;
        let message = format!("{error:#}");
        assert!(message.contains("File changed during migration"));
        assert_eq!(message.matches("latest.log").count(), 1);
        assert!(!message.contains(r"\\?\"));
        assert!(fs::read_dir(target)?.next().is_none());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_sharing_violation_on_an_active_log_does_not_block_migration() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = tempfile::tempdir()?;
        let (candidate, target, _) = source_profile(temp.path())?;
        let log = candidate.root.join("logs/old.log");
        let _lock = fs::OpenOptions::new().read(true).share_mode(0).open(log)?;
        migrate(&candidate, &target, &TaskProgress::noop())?;
        assert!(!target.join("imported-logs/old.log").exists());
        assert!(target.join("prism-rust.json").is_file());
        Ok(())
    }

    #[test]
    fn cancellation_during_copy_discards_staged_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, target, _) = source_profile(temp.path())?;
        let data = candidate.root.join("libraries/large.jar");
        fs::write(&data, vec![42; 2 << 20])?;
        let handle = Arc::new(std::sync::OnceLock::<std::sync::Weak<TaskProgress>>::new());
        let watch = handle.clone();
        let progress = TaskProgress::with_wake(Arc::new(move || {
            if let Some(task) = watch.get().and_then(std::sync::Weak::upgrade)
                && !task.is_cancelled()
                && task.snapshot().current > 0
            {
                task.abort();
            }
        }));
        handle.set(Arc::downgrade(&progress)).unwrap();
        assert!(migrate(&candidate, &target, &progress).is_err());
        assert!(progress.is_cancelled());
        assert!(fs::read_dir(&target)?.next().is_none());
        assert_eq!(fs::read(data)?, vec![42; 2 << 20]);
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn rejects_links_outside_the_selected_data() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, target, _) = source_profile(temp.path())?;
        let outside = temp.path().join("outside");
        fs::create_dir(&outside)?;
        fs::write(outside.join("unrelated"), b"untouched")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, candidate.root.join("libraries/link"))?;
        #[cfg(windows)]
        {
            // Directory junctions are reparse points and need no symlink privilege.
            let result = std::process::Command::new("cmd.exe")
                .current_dir(temp.path())
                .args([
                    "/D",
                    "/C",
                    "mklink",
                    "/J",
                    r"PrismLauncher\libraries\link",
                    "outside",
                ])
                .output()?;
            assert!(result.status.success(), "mklink /J failed: {result:?}");
        }
        let error = migrate(&candidate, &target, &TaskProgress::noop())
            .err()
            .context("Migration followed an unselected directory")?;
        assert!(
            error
                .to_string()
                .contains("outside the selected launcher data")
        );
        assert!(fs::read_dir(&target)?.next().is_none());
        assert_eq!(fs::read(outside.join("unrelated"))?, b"untouched");
        Ok(())
    }

    #[test]
    #[ignore = "local filesystem benchmark, run with --ignored --nocapture"]
    fn benchmark_profile_migration() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (candidate, _, _) = source_profile(temp.path())?;
        let objects = candidate.root.join("assets/objects");
        for bucket in 0..64 {
            let folder = objects.join(format!("{bucket:02x}"));
            fs::create_dir_all(&folder)?;
            for index in 0..64 {
                fs::write(folder.join(format!("{index:040x}")), [index as u8; 4096])?;
            }
        }
        fs::write(
            candidate.root.join("libraries/large.jar"),
            vec![42; 64 << 20],
        )?;
        for _ in 0..3 {
            let target = tempfile::tempdir_in(temp.path())?;
            let start = std::time::Instant::now();
            migrate(&candidate, target.path(), &TaskProgress::noop())?;
            eprintln!("Profile migration took {:?}", start.elapsed());
            assert_eq!(
                fs::read(target.path().join("libraries/large.jar"))?,
                vec![42; 64 << 20]
            );
        }
        Ok(())
    }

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
        assert!(offer(&target)?.is_empty());
        assert_eq!(fs::read(target.join("prism-rust.json"))?, preferences);
        assert!(candidate.root.join("prismlauncher.cfg").is_file());

        // Instances also make a profile populated before preferences exist.
        fs::remove_file(target.join("prism-rust.json"))?;
        fs::create_dir(target.join("instances/Existing"))?;
        assert!(discover(&target, &search).is_empty());
        Ok(())
    }
}
