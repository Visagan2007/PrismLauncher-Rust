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
/// Largest slice of a log file that the "Other Logs" viewer keeps in memory (12 MiB upstream cap).
pub(super) const MAX_VIEWED_LOG_BYTES: u64 = 12 * 1024 * 1024;
/// Upper bound on cached custom instance-icon textures.
pub(super) const MAX_CUSTOM_ICONS: usize = 1024;
/// Minimum delay between background resource folder validation on tab re-open.
pub(super) const RESOURCE_BG_REVALIDATE_AGE: Duration = Duration::from_secs(5);
const MAX_CACHED_RESOURCE_TABS: usize = 24;
const MAX_CACHED_RESOURCE_ICONS: usize = 2048;
const MAX_CACHED_WORLD_TABS: usize = 8;
const MAX_CACHED_WORLD_ICONS: usize = 256;
const MAX_CACHED_SCREENSHOT_TABS: usize = 12;
const MAX_CACHED_SCREENSHOT_THUMBS: usize = 512;
const MAX_CACHED_INSTANCE_TABS: usize = 16;

#[derive(Clone, Hash, Eq, PartialEq)]
pub(super) struct ResourceIconKey {
    pub(super) folder: PathBuf,
    pub(super) base_name_lower: String,
    pub(super) modified_epoch: u64,
    pub(super) size_bytes: u64,
}

#[derive(Clone)]
pub(super) struct CachedResourceTab {
    pub(super) entries: Arc<Vec<crate::instances::resources::ResourceEntry>>,
    pub(super) records: Arc<Vec<crate::instances::resources::CachedResourceRecord>>,
    pub(super) symlink_paths: Arc<HashSet<PathBuf>>,
    pub(super) scan_error: Option<String>,
    pub(super) last_checked: Instant,
    pub(super) dirty: bool,
    pub(super) has_unresolved: bool,
    pub(super) in_flight_request: Option<u64>,
    pub(super) scan_count: usize,
    pub(super) last_parsed_count: usize,
    pub(super) last_cached_count: usize,
    pub(super) revision: u64,
}

#[derive(Clone, Hash, Eq, PartialEq)]
pub(in crate::ui) struct WorldIconKey {
    pub(in crate::ui) world_path: PathBuf,
    pub(in crate::ui) modified_secs: u64,
    pub(in crate::ui) modified_nanos: u32,
    pub(in crate::ui) size_bytes: u64,
}

#[derive(Clone)]
pub(in crate::ui) struct CachedWorldsTab {
    pub(in crate::ui) worlds: Arc<Vec<crate::worlds::WorldInfo>>,
    pub(crate) records: Arc<Vec<crate::worlds::CachedWorldRecord>>,
    pub(in crate::ui) scan_error: Option<String>,
    pub(in crate::ui) last_checked: Instant,
    pub(in crate::ui) dirty: bool,
    pub(in crate::ui) force_full: bool,
    pub(in crate::ui) in_flight_request: Option<u64>,
    pub(in crate::ui) scan_count: usize,
}

#[derive(Clone)]
pub(in crate::ui) struct CachedScreenshotEntry {
    pub(in crate::ui) path: PathBuf,
    pub(in crate::ui) stem: String,
    pub(in crate::ui) modified: std::time::SystemTime,
    pub(in crate::ui) size_bytes: u64,
}

#[derive(Clone)]
pub(in crate::ui) struct CachedScreenshotsTab {
    pub(in crate::ui) entries: Arc<Vec<CachedScreenshotEntry>>,
    pub(in crate::ui) scan_error: Option<String>,
    pub(in crate::ui) dir_stamp: (u64, u32),
    pub(in crate::ui) dirty: bool,
}

#[derive(Clone)]
pub(in crate::ui) struct CachedInstanceTraitsEntry {
    pub(in crate::ui) mmc_pack_stamp: (u64, u32, u64),
    pub(in crate::ui) instance_cfg_stamp: (u64, u32, u64),
    pub(in crate::ui) has_nilmods_dir: bool,
    pub(in crate::ui) has_forge: bool,
    pub(in crate::ui) mc_pre_1_6: bool,
    pub(in crate::ui) global_data_packs: bool,
    pub(in crate::ui) has_texturepacks_trait: bool,
    pub(in crate::ui) has_no_texturepacks_trait: bool,
}

#[derive(Clone)]
pub(in crate::ui) struct CachedLogFileEntry {
    pub(in crate::ui) path: PathBuf,
    pub(in crate::ui) display: String,
    pub(in crate::ui) modified: std::time::SystemTime,
}

#[derive(Clone)]
pub(in crate::ui) struct CachedOtherLogsEntry {
    pub(in crate::ui) dir_stamps: [(u64, u32); 3],
    pub(in crate::ui) files: Arc<Vec<CachedLogFileEntry>>,
    pub(in crate::ui) dirty: bool,
}

#[derive(Clone)]
pub(in crate::ui) struct CachedVersionComponentsEntry {
    pub(in crate::ui) mmc_pack_stamp: (u64, u32, u64),
    pub(in crate::ui) patches_dir_stamp: (u64, u32),
    pub(in crate::ui) comps: Arc<Vec<crate::instances::components::ProfileComponent>>,
    pub(in crate::ui) error: Option<String>,
    pub(in crate::ui) dirty: bool,
}

#[derive(Default)]
pub(in crate::ui) struct CachedInstanceTabs {
    pub(in crate::ui) traits: Option<CachedInstanceTraitsEntry>,
    pub(in crate::ui) other_logs: Option<CachedOtherLogsEntry>,
    pub(in crate::ui) version_components: Option<CachedVersionComponentsEntry>,
}

#[derive(Default)]
pub(in crate::ui) struct EditorTabCaches {
    pub(in crate::ui) resources:
        HashMap<(PathBuf, crate::instances::resources::ResourceKind), CachedResourceTab>,
    pub(super) resource_lru: VecDeque<(PathBuf, crate::instances::resources::ResourceKind)>,
    pub(in crate::ui) resource_icons: HashMap<ResourceIconKey, egui::TextureHandle>,
    pub(super) resource_icon_lru: VecDeque<ResourceIconKey>,
    pub(super) failed_resource_icons: HashSet<ResourceIconKey>,
    pub(in crate::ui) worlds: HashMap<PathBuf, CachedWorldsTab>,
    pub(super) world_lru: VecDeque<PathBuf>,
    pub(in crate::ui) world_icons: HashMap<WorldIconKey, Option<egui::TextureHandle>>,
    pub(super) world_icon_lru: VecDeque<WorldIconKey>,
    pub(in crate::ui) screenshots: HashMap<PathBuf, CachedScreenshotsTab>,
    pub(super) screenshot_lru: VecDeque<PathBuf>,
    pub(in crate::ui) screenshot_thumbs: HashMap<(PathBuf, u64, u32, u64), egui::TextureHandle>,
    pub(super) screenshot_thumb_lru: VecDeque<(PathBuf, u64, u32, u64)>,
    instance_tabs: HashMap<PathBuf, CachedInstanceTabs>,
    instance_tab_lru: VecDeque<PathBuf>,
}

impl EditorTabCaches {
    pub(super) fn instance_tabs(&mut self, path: &Path) -> &mut CachedInstanceTabs {
        if self.instance_tab_lru.back().map(PathBuf::as_path) == Some(path) {
            return self.instance_tabs.get_mut(path).expect("most recent instance is cached");
        }

        self.instance_tab_lru.retain(|entry| entry.as_path() != path);
        let path = path.to_path_buf();
        self.instance_tab_lru.push_back(path.clone());
        if self.instance_tab_lru.len() > MAX_CACHED_INSTANCE_TABS
            && let Some(oldest) = self.instance_tab_lru.pop_front()
        {
            self.instance_tabs.remove(&oldest);
        }
        self.instance_tabs.entry(path).or_default()
    }

    #[cfg(test)]
    pub(super) fn has_instance_tabs(&self, path: &Path) -> bool {
        self.instance_tabs.contains_key(path)
    }

    pub(super) fn upsert_resource_tab(
        &mut self,
        key: (PathBuf, crate::instances::resources::ResourceKind),
        tab: CachedResourceTab,
    ) {
        self.resources.insert(key.clone(), tab);
        if let Some(pos) = self.resource_lru.iter().position(|k| k == &key) {
            self.resource_lru.remove(pos);
        }
        self.resource_lru.push_back(key);
        while self.resources.len() > MAX_CACHED_RESOURCE_TABS {
            if let Some(oldest) = self.resource_lru.pop_front() {
                self.resources.remove(&oldest);
            } else {
                break;
            }
        }
    }

    pub(super) fn touch_resource_tab(
        &mut self,
        key: &(PathBuf, crate::instances::resources::ResourceKind),
    ) -> Option<&CachedResourceTab> {
        if self.resources.contains_key(key) {
            if let Some(pos) = self.resource_lru.iter().position(|k| k == key) {
                self.resource_lru.remove(pos);
            }
            self.resource_lru.push_back(key.clone());
        }
        self.resources.get(key)
    }

    pub(super) fn mark_resource_dirty(
        &mut self,
        folder: &Path,
        kind: crate::instances::resources::ResourceKind,
    ) {
        if let Some(tab) = self.resources.get_mut(&(folder.to_path_buf(), kind)) {
            tab.dirty = true;
        }
    }

    pub(super) fn mark_folder_dirty(&mut self, folder: &Path) {
        for ((tab_folder, _), tab) in &mut self.resources {
            if tab_folder == folder {
                tab.dirty = true;
            }
        }
    }

    pub(super) fn insert_resource_icon(
        &mut self,
        key: ResourceIconKey,
        tex: egui::TextureHandle,
    ) {
        self.failed_resource_icons.remove(&key);
        self.resource_icons.insert(key.clone(), tex);
        if let Some(pos) = self.resource_icon_lru.iter().position(|k| k == &key) {
            self.resource_icon_lru.remove(pos);
        }
        self.resource_icon_lru.push_back(key);
        while self.resource_icons.len() > MAX_CACHED_RESOURCE_ICONS {
            if let Some(oldest) = self.resource_icon_lru.pop_front() {
                self.resource_icons.remove(&oldest);
            } else {
                break;
            }
        }
    }

    pub(super) fn upsert_worlds_tab(&mut self, saves_dir: PathBuf, tab: CachedWorldsTab) {
        self.worlds.insert(saves_dir.clone(), tab);
        if let Some(pos) = self.world_lru.iter().position(|k| k == &saves_dir) {
            self.world_lru.remove(pos);
        }
        self.world_lru.push_back(saves_dir);
        while self.worlds.len() > MAX_CACHED_WORLD_TABS {
            if let Some(oldest) = self.world_lru.pop_front() {
                self.worlds.remove(&oldest);
            } else {
                break;
            }
        }
    }

    pub(super) fn mark_worlds_dirty(&mut self, saves_dir: &Path, force_full: bool) {
        if let Some(tab) = self.worlds.get_mut(saves_dir) {
            tab.dirty = true;
            tab.force_full |= force_full;
        }
    }

    pub(super) fn insert_world_icon(
        &mut self,
        key: WorldIconKey,
        tex: Option<egui::TextureHandle>,
    ) {
        self.world_icons.insert(key.clone(), tex);
        if let Some(pos) = self.world_icon_lru.iter().position(|k| k == &key) {
            self.world_icon_lru.remove(pos);
        }
        self.world_icon_lru.push_back(key);
        while self.world_icons.len() > MAX_CACHED_WORLD_ICONS {
            if let Some(oldest) = self.world_icon_lru.pop_front() {
                self.world_icons.remove(&oldest);
            } else {
                break;
            }
        }
    }

    pub(super) fn upsert_screenshots_tab(&mut self, folder: PathBuf, tab: CachedScreenshotsTab) {
        self.screenshots.insert(folder.clone(), tab);
        if let Some(pos) = self.screenshot_lru.iter().position(|k| k == &folder) {
            self.screenshot_lru.remove(pos);
        }
        self.screenshot_lru.push_back(folder);
        while self.screenshots.len() > MAX_CACHED_SCREENSHOT_TABS {
            if let Some(oldest) = self.screenshot_lru.pop_front() {
                self.screenshots.remove(&oldest);
            } else {
                break;
            }
        }
    }

    pub(super) fn mark_screenshots_dirty(&mut self, folder: &Path) {
        if let Some(tab) = self.screenshots.get_mut(folder) {
            tab.dirty = true;
        }
    }

    pub(super) fn insert_screenshot_thumb(
        &mut self,
        key: (PathBuf, u64, u32, u64),
        tex: egui::TextureHandle,
    ) {
        self.screenshot_thumbs.insert(key.clone(), tex);
        if let Some(pos) = self.screenshot_thumb_lru.iter().position(|k| k == &key) {
            self.screenshot_thumb_lru.remove(pos);
        }
        self.screenshot_thumb_lru.push_back(key);
        while self.screenshot_thumbs.len() > MAX_CACHED_SCREENSHOT_THUMBS {
            if let Some(oldest) = self.screenshot_thumb_lru.pop_front() {
                self.screenshot_thumbs.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

/// How long a directory listing or parsed `mmc-pack.json` is reused by the editor tabs.
pub(super) const IO_CACHE_TTL: Duration = Duration::from_millis(1500);
/// Minimum delay between repaints requested by streaming game output.
pub(super) const LOG_REPAINT_INTERVAL: Duration = Duration::from_millis(50);
/// How long a changed "last instance" setting waits before it is written to disk.
pub(super) const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
#[cfg(test)]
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
    pub(super) fn push(&self, line: String) -> bool {
        self.push_line(line, false)
    }

    pub(super) fn push_launcher_line(&self, line: String) {
        self.push_line(line, true);
    }

    fn push_line(&self, mut line: String, launcher_line: bool) -> bool {
        let mut state = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.paused && !launcher_line {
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
        if line.capacity() > MAX_LOG_LINE_BYTES + '…'.len_utf8() {
            line = line.into_boxed_str().into_string();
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

/// A directory listing that the editor tabs reuse for `IO_CACHE_TTL`.
#[allow(dead_code)]
pub(super) struct FolderListing {
    pub(super) instance: PathBuf,
    pub(super) path: PathBuf,
    pub(super) entries: Arc<Vec<FolderEntry>>,
    pub(super) at: Instant,
}

#[allow(dead_code)]
pub(super) struct CachedComponents {
    pub(super) instance: PathBuf,
    pub(super) at: Instant,
    pub(super) value: Vec<(String, String)>,
}

#[allow(dead_code)]
pub(super) type LoaderInfo = Result<(bool, Option<&'static str>), String>;

#[allow(dead_code)]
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

/// The currently selected log file.
pub(super) struct CachedLog {
    pub(super) path: PathBuf,
    pub(super) lines: Vec<String>,
    pub(super) truncated: bool,
    pub(super) error: Option<String>,
}

/// Reads at most `MAX_VIEWED_LOG_BYTES` from the end of `path`.
#[cfg(test)]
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
#[cfg(test)]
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


#[derive(Clone, Debug)]
pub(super) struct ComponentVersionEntry {
    pub(super) version: String,
    pub(super) kind: String,
    pub(super) released: String,
}

pub(super) enum Event {
    Versions(Result<Vec<Version>>),
    WorldJoinSupport(String, u64, Result<bool>),
    LoaderVersions(u64, Result<Vec<minecraft::LoaderVersionInfo>>),
    ComponentVersions(u64, Result<Vec<ComponentVersionEntry>>),
    DownloadAllFinished(Result<()>),
    VersionDepsResolved {
        instance_path: PathBuf,
        explicit_reload: bool,
        result: Result<bool>,
    },
    ResourceBrowser(crate::ui::resource_browser::ResourceBrowserEvent),
    ResourceUpdatesChecked(crate::ui::resource_browser::ResourceUpdateCheckEvent),
    ResourceUpdateApplied(Result<(String, Vec<String>)>),
    ResourceTabScanned {
        folder: PathBuf,
        kind: crate::instances::resources::ResourceKind,
        request_id: u64,
        result: std::result::Result<crate::instances::resources::ResourceScanOutcome, String>,
    },
    WorldsScanned {
        saves_dir: PathBuf,
        request_id: u64,
        result: std::result::Result<crate::worlds::WorldScanOutcome, String>,
    },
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
    UpdateChecked(Result<Option<crate::services::updater::AvailableUpdate>>),
    UpdateDownloaded(Result<crate::system::self_update::UpdateInstall>),
    JavaTestFinished(u64, bool, String),
    WizardJavaProbeFinished(
        u64,
        std::result::Result<crate::java_detector::JavaProbeResult, crate::java_detector::JavaProbeFailure>,
        bool,
    ),
    JavaDiscovered(u64, DiscoveryResult),
    #[cfg(all(windows, target_arch = "x86_64"))]
    ManagedJavaProgress(u64, crate::managed_java::InstallProgress),
    #[cfg(all(windows, target_arch = "x86_64"))]
    ManagedJavaFinished(u64, Result<crate::java_detector::JavaRuntime>),
    LogUploaded {
        instance_id: String,
        is_live_log: bool,
        result: Result<String>,
    },
    ServersPinged {
        instance_id: String,
        request_id: u64,
        row: usize,
        online: Option<u32>,
    },
    ScreenshotThumbReady {
        path: PathBuf,
        rgba: std::result::Result<(Vec<u8>, u32, u32), String>,
    },
    ScreenshotsUploaded(Result<String>),
    SkinUrlImported {
        request_id: u64,
        result: Result<(Vec<u8>, String, String)>,
    },
    SkinUserImported {
        request_id: u64,
        username: String,
        result: Result<crate::skins::requests::DownloadedUserSkin>,
    },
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
#[cfg(test)]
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

#[derive(Clone)]
#[allow(dead_code)]
pub(super) struct FolderEntry {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) modified: String,
}
