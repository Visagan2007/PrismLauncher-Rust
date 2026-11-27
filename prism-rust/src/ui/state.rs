use serde::Deserialize;

use super::*;

pub(super) const WIKI: &str = "https://prismlauncher.org/wiki/";
pub(super) const NEWS: &str = "https://prismlauncher.org/news/";
pub(super) const MAX_LOG_LINES: usize = 2000;
pub(super) const TOOLBAR_ROW_HEIGHT: f32 = 30.0;
pub(super) const FOOTER_ROW_HEIGHT: f32 = 22.0;
pub(super) const INSTANCE_TOOLBAR_WIDTH: f32 = 120.0;
pub(super) const INSTANCE_ICON_SLOT_HEIGHT: f32 = 80.0;
pub(super) const ACTION_ROW_HEIGHT: f32 = 22.0;
/// Longest console line kept in memory; anything beyond this is cut off.
pub(super) const MAX_LOG_LINE_BYTES: usize = 16 * 1024;
/// Largest slice of a log file that the "Other Logs" viewer keeps in memory.
pub(super) const MAX_VIEWED_LOG_BYTES: u64 = 4 * 1024 * 1024;
/// Upper bound on cached custom instance-icon textures.
pub(super) const MAX_CUSTOM_ICONS: usize = 1024;
/// How long a directory listing or parsed `mmc-pack.json` is reused by the editor tabs.
pub(super) const IO_CACHE_TTL: Duration = Duration::from_millis(1500);
/// Minimum delay between repaints requested by streaming game output.
pub(super) const LOG_REPAINT_INTERVAL: Duration = Duration::from_millis(50);
/// How long a changed "last instance" setting waits before it is written to disk.
pub(super) const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
pub(super) const DISABLED_SUFFIX: &str = ".disabled";

pub(super) const LANGUAGES: &[(&str, &str)] = &[
    ("Afrikaans", "8.5%"),
    ("American English", "100.0%"),
    ("Australian English", "95.3%"),
    ("azb", "0.4%"),
    ("azərbaycan", "89.9%"),
    ("British English", "99.5%"),
    ("Canadian English", "99.8%"),
    ("català", "58.9%"),
    ("català (Valencian)", "4.7%"),
    ("Cebuano", "62.1%"),
    ("Cute Engwish", "47.1%"),
    ("Cymraeg", "7.7%"),
    ("dansk", "84.5%"),
    ("Deutsch", "99.1%"),
    ("eesti", "63.1%"),
    ("efi", "0.0%"),
    ("español", "34.7%"),
    ("español de España", "98.8%"),
    ("Español de Latinoamérica", "79.8%"),
    ("Esperanto", "29.2%"),
    ("euskara", "14.0%"),
    ("Filipino", "47.8%"),
    ("français", "99.7%"),
    ("français canadien", "58.4%"),
    ("Frysk", "0.2%"),
    ("furlan", "73.1%"),
    ("Gaeilge", "99.8%"),
    ("Gaelg", "0.6%"),
    ("galego", "99.7%"),
    ("Italiano", "99.7%"),
    ("Nederlands", "99.8%"),
    ("Norsk bokmål", "98.6%"),
    ("Polski", "99.8%"),
    ("Português", "99.8%"),
    ("Português brasileiro", "99.9%"),
    ("Русский", "99.8%"),
    ("Українська", "99.7%"),
    ("日本語", "99.9%"),
    ("한국어", "99.5%"),
    ("简体中文", "100.0%"),
    ("繁體中文", "99.7%"),
];

/// Bounded hand-off buffer for game output.
///
/// The launch thread pushes console lines here instead of into the unbounded
/// event channel. A chatty game, or a launcher window that is hidden and not
/// repainting, can therefore never queue more than `MAX_LOG_LINES` lines.
#[derive(Clone, Default)]
pub(super) struct LogSink(Arc<Mutex<LogSinkState>>);

#[derive(Default)]
pub(super) struct LogSinkState {
    pub(super) queue: VecDeque<String>,
    pub(super) paused: bool,
    pub(super) revision: u64,
}

impl LogSink {
    pub(super) fn push(&self, mut line: String) -> bool {
        let mut state = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.paused {
            return false;
        }
        if line.len() > MAX_LOG_LINE_BYTES {
            let mut end = MAX_LOG_LINE_BYTES;
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.truncate(end);
            line.push('…');
        }
        while state.queue.len() >= MAX_LOG_LINES {
            state.queue.pop_front();
        }
        state.queue.push_back(line);
        state.revision = state.revision.wrapping_add(1);
        true
    }

    /// Moves every queued line into `target`, keeping at most `MAX_LOG_LINES` there.
    /// Returns the sink revision at the moment the queue was drained, if anything was moved.
    pub(super) fn drain_into(&self, target: &mut VecDeque<String>) -> Option<u64> {
        let mut state = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.queue.is_empty() {
            return None;
        }
        let rev = state.revision;
        target.extend(state.queue.drain(..));
        drop(state);
        while target.len() > MAX_LOG_LINES {
            target.pop_front();
        }
        Some(rev)
    }

    pub(super) fn revision(&self) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .revision
    }

    pub(super) fn paused(&self) -> bool {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).paused
    }

    pub(super) fn set_paused(&self, paused: bool) {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).paused = paused;
    }

    pub(super) fn clear(&self) {
        let mut state = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.queue.clear();
        state.revision = state.revision.wrapping_add(1);
    }
}

/// Memoised matching indices for `Launcher::editor_log_tab` so steady 60fps
/// frames do not allocate or re-scan `Launcher::log`.
#[derive(Default)]
pub(super) struct LogFilterCache {
    pub(super) revision: Option<u64>,
    pub(super) raw_query: String,
    pub(super) query_lower: String,
    pub(super) indices: Vec<usize>,
}

impl LogFilterCache {
    /// Recomputes matching indices only when `revision` or `search` changes.
    /// Returns `true` when filtering was recomputed.
    pub(super) fn update(&mut self, log: &VecDeque<String>, revision: u64, search: &str) -> bool {
        if self.revision == Some(revision) && self.raw_query == search {
            return false;
        }
        self.revision = Some(revision);
        self.raw_query.clear();
        self.raw_query.push_str(search);
        self.indices.clear();
        if search.is_empty() {
            self.query_lower.clear();
        } else {
            self.query_lower.clear();
            for ch in search.chars() {
                self.query_lower.push(ch.to_ascii_lowercase());
            }
            self.indices.extend(
                log.iter()
                    .enumerate()
                    .filter(|(_, line)| contains_ignore_ascii_case(line, &self.query_lower))
                    .map(|(idx, _)| idx),
            );
        }
        true
    }

    pub(super) fn line_count(&self, log: &VecDeque<String>) -> usize {
        if self.raw_query.is_empty() {
            log.len()
        } else {
            self.indices.len()
        }
    }

    pub(super) fn line_at<'a>(&self, log: &'a VecDeque<String>, visible_idx: usize) -> Option<&'a String> {
        if self.raw_query.is_empty() {
            log.get(visible_idx)
        } else {
            self.indices
                .get(visible_idx)
                .and_then(|&line_idx| log.get(line_idx))
        }
    }
}

/// A directory listing that the editor tabs reuse for `IO_CACHE_TTL`.
pub(super) struct FolderListing {
    pub(super) instance: PathBuf,
    pub(super) path: PathBuf,
    pub(super) entries: Arc<Vec<FolderEntry>>,
    pub(super) at: Instant,
}

pub(super) struct CachedComponents {
    pub(super) instance: PathBuf,
    pub(super) at: Instant,
    pub(super) value: Vec<(String, String)>,
}

pub(super) type LoaderInfo = Result<(bool, Option<&'static str>), String>;

pub(super) struct CachedLoader {
    pub(super) instance: PathBuf,
    pub(super) at: Instant,
    pub(super) value: LoaderInfo,
}

/// Short-lived cache for filesystem reads that the editor tabs would otherwise
/// repeat on every frame. It is emptied whenever the editor closes or the
/// instance list is reloaded, so it never holds data for longer than needed.
#[derive(Default)]
pub(super) struct EditorIoCache {
    pub(super) listings: HashMap<String, FolderListing>,
    pub(super) components: Option<CachedComponents>,
    pub(super) loader: Option<CachedLoader>,
}

impl EditorIoCache {
    pub(super) fn invalidate(&mut self) {
        self.listings.clear();
        self.components = None;
        self.loader = None;
    }

    pub(super) fn is_empty(&self) -> bool {
        self.listings.is_empty() && self.components.is_none() && self.loader.is_none()
    }

    /// Drops entries older than `IO_CACHE_TTL * 10` so idle editor tabs do not
    /// keep directory listings or metadata cached past usefulness.
    pub(super) fn prune_stale(&mut self, now: Instant) {
        let max_age = IO_CACHE_TTL * 10;
        self.listings
            .retain(|_, entry| now.saturating_duration_since(entry.at) < max_age);
        if self
            .components
            .as_ref()
            .is_some_and(|entry| now.saturating_duration_since(entry.at) >= max_age)
        {
            self.components = None;
        }
        if self
            .loader
            .as_ref()
            .is_some_and(|entry| now.saturating_duration_since(entry.at) >= max_age)
        {
            self.loader = None;
        }
    }
}

/// The tail of a log file plus a memoised search result, shown by "Other Logs".
pub(super) struct CachedLog {
    pub(super) path: PathBuf,
    pub(super) lines: Vec<String>,
    pub(super) truncated: bool,
    pub(super) error: Option<String>,
    pub(super) stamp: (u64, Option<std::time::SystemTime>),
    pub(super) checked: Instant,
    pub(super) filter: String,
    pub(super) matches: Vec<usize>,
    pub(super) matched_lines: usize,
}

impl CachedLog {
    pub(super) fn load(path: &Path) -> Self {
        let stamp = file_stamp(path);
        let (lines, truncated, error) = match read_log_tail(path) {
            Ok((lines, truncated)) => (lines, truncated, None),
            Err(error) => (Vec::new(), false, Some(error.to_string())),
        };
        Self {
            path: path.to_path_buf(),
            lines,
            truncated,
            error,
            stamp,
            checked: Instant::now(),
            filter: String::new(),
            matches: Vec::new(),
            matched_lines: 0,
        }
    }

    /// Rebuilds the matching line indices only when the filter or the content changed.
    pub(super) fn update_matches(&mut self, filter: &str) {
        if self.filter == filter && self.matched_lines == self.lines.len() {
            return;
        }
        self.filter.clear();
        self.filter.push_str(filter);
        self.matched_lines = self.lines.len();
        self.matches.clear();
        if !filter.is_empty() {
            self.matches.extend(
                self.lines
                    .iter()
                    .enumerate()
                    .filter(|(_, line)| contains_ignore_ascii_case(line, filter))
                    .map(|(index, _)| index),
            );
        }
    }
}

pub(super) fn file_stamp(path: &Path) -> (u64, Option<std::time::SystemTime>) {
    fs::metadata(path)
        .map(|meta| (meta.len(), meta.modified().ok()))
        .unwrap_or((0, None))
}

/// Reads at most `MAX_VIEWED_LOG_BYTES` from the end of `path`.
pub(super) fn read_log_tail(path: &Path) -> std::io::Result<(Vec<String>, bool)> {
    use std::io::{Seek, SeekFrom};
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let truncated = len > MAX_VIEWED_LOG_BYTES;
    if truncated {
        file.seek(SeekFrom::Start(len - MAX_VIEWED_LOG_BYTES))?;
    }
    let mut bytes = Vec::with_capacity(len.min(MAX_VIEWED_LOG_BYTES) as usize);
    file.take(MAX_VIEWED_LOG_BYTES).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines();
    if truncated {
        // The first line is almost certainly cut in half.
        lines.next();
    }
    Ok((lines.map(String::from).collect(), truncated))
}

/// ASCII case-insensitive substring search that does not allocate.
/// `needle_lower` must already be lower-case.
pub(super) fn contains_ignore_ascii_case(haystack: &str, needle_lower: &str) -> bool {
    let needle = needle_lower.as_bytes();
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Runs `work`, turning a panic into an ordinary error.
///
/// Background threads report back through the event channel. If one of them
/// panicked silently the UI would wait forever (for instance with the launcher
/// stuck in its "running" state), so every worker goes through this wrapper.
pub(super) fn run_guarded<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| {
        Err(anyhow::anyhow!(
            "A background task stopped unexpectedly. See the launcher log for details."
        ))
    })
}

/// Enables or disables a mod/pack by adding or removing the `.disabled` suffix.
/// Never overwrites an existing file. Returns the file's new path.
pub(super) fn set_resource_enabled(path: &Path, enable: bool) -> Result<PathBuf> {
    let is_disabled = path.extension().and_then(|ext| ext.to_str()) == Some("disabled");
    if is_disabled != enable {
        return Ok(path.to_path_buf());
    }
    let destination = if enable {
        path.with_extension("")
    } else {
        let mut name = path.file_name().context("The selected file has no name")?.to_os_string();
        name.push(DISABLED_SUFFIX);
        path.with_file_name(name)
    };
    ensure!(
        !destination.exists(),
        "{} already exists; rename or remove it first.",
        destination.display()
    );
    fs::rename(path, &destination).with_context(|| format!("Renaming {}", path.display()))?;
    Ok(destination)
}


pub(super) enum Event {
    Versions(Result<Vec<Version>>),
    WorldJoinSupport(String, u64, Result<bool>),
    LoaderVersions(u64, Result<Vec<minecraft::LoaderVersionInfo>>),
    ModResults(u64, Result<Vec<modrinth::Project>>),
    ModInstalled(Result<String>),
    ModpackBrowser(BrowserEvent),
    AtlBrowser(AtlBrowserEvent),
    AtlReview(AtlReviewEvent),
    FlameBrowser(FlameBrowserEvent),
    FtbApp(FtbAppEvent),
    FtbBrowser(FtbBrowserEvent),
    LegacyFtbBrowser(LegacyFtbBrowserEvent),
    TechnicBrowser(TechnicBrowserEvent),
    FlameResolved(Result<(PreparedFlamePack, Vec<FlameResolvedFile>)>),
    FlameManualMatches(u64, BTreeMap<u32, PathBuf>),
    ManagedPack(ManagedPackEvent),
    ModpackPrepared(Result<PreparedArchive>),
    ModpackInstalled(Result<Instance>),
    PackExported(Result<()>),
    NewsLoaded(Result<Option<crate::news::NewsItem>>),
    JavaTestFinished(u64, bool, String),
    JavaDiscovered(u64, DiscoveryResult),
    #[cfg(all(windows, target_arch = "x86_64"))]
    ManagedJavaProgress(u64, crate::managed_java::InstallProgress),
    #[cfg(all(windows, target_arch = "x86_64"))]
    ManagedJavaFinished(u64, Result<crate::java_detector::JavaRuntime>),
    GameProcess(String, GameProcessState),
    Exited(String, Result<()>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TileBadge {
    Running,
    Crashed,
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    New,
    Settings,
    Accounts,
    Launch,
    Kill,
    Edit,
    Rename,
    Group,
    Icon,
    Folder,
    Copy,
    Delete,
    Export,
    Shortcut,
    Restore,
}

#[derive(Default)]
pub(super) struct LoaderPicker {
    pub(super) selected: Option<ModLoaderChoice>,
    pub(super) version: String,
    pub(super) available: Vec<String>,
    pub(super) working: bool,
    pub(super) request_id: u64,
}

#[derive(Default)]
pub(super) struct ModBrowser {
    pub(super) visible: bool,
    pub(super) query: String,
    pub(super) results: Vec<modrinth::Project>,
    pub(super) searching: bool,
    pub(super) installing: bool,
    pub(super) request_id: u64,
}

pub(super) struct InlineRename {
    pub(super) instance_id: String,
    pub(super) text: String,
    pub(super) focus: bool,
    pub(super) scroll_to: bool,
    pub(super) focus_seen: bool,
    pub(super) selected_once: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum LaunchSessionMode {
    Normal,
    Offline(Option<String>),
    Demo(String),
}

pub(super) enum ResolvedLaunchAccount {
    Stored { uuid: String },
    Temporary { session: crate::minecraft::Session, demo: bool },
}


pub(super) fn open_path(path: &Path) -> Result<()> {
    fs::metadata(path).with_context(|| format!("Opening {}", path.display()))?;
    let tool = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer.exe"
    } else {
        "xdg-open"
    };
    let mut child = Command::new(tool)
        .arg(path)
        .spawn()
        .with_context(|| format!("Opening {}", path.display()))?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Best guess of the LWJGL version for a Minecraft version that lists no LWJGL component.
pub(super) fn guessed_lwjgl_version(mc_ver: &str) -> &'static str {
    // Compare the minor version number: as a string prefix "1.2" also matches the
    // 2012-era 1.2.x releases, which use LWJGL 2.
    let minor = mc_ver
        .strip_prefix("1.")
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|digits| digits.parse::<u32>().ok());
    match minor {
        Some(minor) if minor >= 20 => "3.4.3",
        Some(minor) if minor >= 13 => "3.3.1",
        Some(_) => "2.9.4-nightly-20150209",
        // Year-based versions ("26.1") and 20xx snapshots.
        None if mc_ver.starts_with('2') => "3.4.3",
        None => "2.9.4-nightly-20150209",
    }
}

pub(super) fn components(instance: &Instance) -> Result<Vec<(String, String)>> {
    #[derive(Deserialize)]
    struct Pack {
        components: Vec<Component>,
    }
    #[derive(Deserialize)]
    struct Component {
        uid: String,
        version: Option<String>,
    }
    let pack: Pack = serde_json::from_slice(&fs::read(instance.path.join("mmc-pack.json"))?)?;
    let mut result = Vec::new();
    let mut has_lwjgl = false;
    let mut has_intermediary = false;
    let mut mc_ver = String::new();
    let mut is_fabric = false;

    for entry in &pack.components {
        if entry.uid == "net.minecraft" {
            mc_ver = entry.version.clone().unwrap_or_default();
        }
        if entry.uid == "org.lwjgl3" || entry.uid == "org.lwjgl" {
            has_lwjgl = true;
        }
        if entry.uid == "net.fabricmc.intermediary" {
            has_intermediary = true;
        }
        if entry.uid == "net.fabricmc.fabric-loader" {
            is_fabric = true;
        }
    }

    if !has_lwjgl && !mc_ver.is_empty() {
        let lwjgl_ver = guessed_lwjgl_version(&mc_ver);
        let lwjgl_name = if lwjgl_ver.starts_with('3') {
            "LWJGL 3"
        } else {
            "LWJGL 2"
        };
        result.push((lwjgl_name.to_owned(), lwjgl_ver.to_owned()));
    }

    for entry in pack.components {
        let label = match entry.uid.as_str() {
            "org.lwjgl3" => "LWJGL 3",
            "org.lwjgl" => "LWJGL 2",
            "net.minecraft" => "Minecraft",
            "net.fabricmc.intermediary" => "Intermediary Mappings",
            "org.quiltmc.hashed" => "Hashed Mappings",
            "net.fabricmc.fabric-loader" => "Fabric Loader",
            "net.minecraftforge" => "Forge",
            "net.neoforged" => "NeoForge",
            "org.quiltmc.quilt-loader" => "Quilt Loader",
            "com.mumfrey.liteloader" => "LiteLoader",
            uid => uid,
        };
        result.push((label.to_owned(), entry.version.unwrap_or_default()));
        if label == "Minecraft" && is_fabric && !has_intermediary && !mc_ver.is_empty() {
            result.push(("Intermediary Mappings".to_owned(), mc_ver.clone()));
        }
    }
    Ok(result)
}

pub(super) fn installed_loader(instance: &Instance) -> Result<Option<&'static str>> {
    let data: serde_json::Value =
        serde_json::from_slice(&fs::read(instance.path.join("mmc-pack.json"))?)?;
    let entries = data
        .get("components")
        .and_then(serde_json::Value::as_array)
        .context("Instance components are missing")?;
    Ok(entries.iter().find_map(|entry| {
        match entry.get("uid")?.as_str()? {
            "net.fabricmc.fabric-loader" => Some("fabric"),
            "org.quiltmc.quilt-loader" => Some("quilt"),
            _ => None,
        }
    }))
}

pub(super) fn has_installed_loader(instance: &Instance) -> Result<bool> {
    let data: serde_json::Value =
        serde_json::from_slice(&fs::read(instance.path.join("mmc-pack.json"))?)?;
    let entries = data
        .get("components")
        .and_then(serde_json::Value::as_array)
        .context("Instance components are missing")?;
    Ok(entries.iter().any(|entry| {
        entry.get("uid").and_then(serde_json::Value::as_str).is_some_and(|uid| {
            ModLoaderChoice::INSTALLABLE.into_iter().any(|loader| loader.uid() == Some(uid))
        })
    }))
}

pub(super) fn instance_folder(instance: &Instance, name: &str) -> Result<PathBuf> {
    let folder = instance.checked_game_dir()?.join(name);
    match fs::symlink_metadata(&folder) {
        Ok(metadata) => ensure!(
            metadata.is_dir(),
            "Expected a local directory at {}",
            folder.display()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(folder)
}

pub(super) fn add_resource(source: &Path, folder: &Path) -> Result<()> {
    let name = source
        .file_name()
        .context("The selected file has no filename")?;
    ensure!(source.is_file(), "Select a regular file.");
    fs::create_dir_all(folder)?;
    let mut staging = tempfile::NamedTempFile::new_in(folder)?;
    std::io::copy(&mut fs::File::open(source)?, &mut staging)?;
    staging.as_file().sync_all()?;
    staging
        .persist_noclobber(folder.join(name))
        .context("Adding file; an existing file will be kept")?;
    Ok(())
}

#[derive(Clone)]
pub(super) struct FolderEntry {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) modified: String,
}

pub(super) fn folder_file_entries(folder: &Path) -> Result<Vec<FolderEntry>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("Reading {}", folder.display())),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let ft = entry.file_type()?;
        let file_name = entry.file_name();
        let name_lossy = file_name.to_string_lossy();
        if !ft.is_symlink() && !name_lossy.starts_with('.') {
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(format_system_time)
                .unwrap_or_else(|| "-".into());
            files.push(FolderEntry {
                path: entry.path(),
                name: name_lossy.into_owned(),
                modified,
            });
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

pub(super) fn format_system_time(time: std::time::SystemTime) -> String {
    if let Ok(duration) = time.duration_since(std::time::UNIX_EPOCH) {
        let mut secs = duration.as_secs();
        secs /= 60;
        let min = secs % 60;
        secs /= 60;
        let hour = secs % 24;
        let mut days = (secs / 24) as i64;
        let mut year = 1970;
        loop {
            let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
            let days_in_year = if leap { 366 } else { 365 };
            if days < days_in_year {
                break;
            }
            days -= days_in_year;
            year += 1;
        }
        let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
        let days_in_months = [
            31, if leap { 29 } else { 28 }, 31, 30, 31, 30,
            31, 31, 30, 31, 30, 31
        ];
        let mut month = 1;
        for dim in days_in_months {
            if days < dim {
                break;
            }
            days -= dim;
            month += 1;
        }
        let day = days + 1;
        return format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}");
    }
    "-".into()
}
