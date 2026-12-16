use super::*;

pub(super) const WIKI: &str = "https://prismlauncher.org/wiki/";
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
const MAX_CACHED_SCREENSHOT_THUMBS: usize = 128;
const MAX_CACHED_INSTANCE_TABS: usize = 16;

#[derive(Clone, Hash, Eq, PartialEq)]
pub(super) struct ResourceIconKey {
    pub(super) folder: PathBuf,
    pub(super) base_name_lower: String,
    pub(super) icon_hash: u64,
}

#[derive(Clone)]
pub(super) struct CachedResourceTab {
    pub(super) entries: Arc<Vec<crate::instances::resources::ResourceEntry>>,
    pub(super) cache: Arc<crate::instances::resources::ResourceScanCache>,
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

#[derive(Clone, Hash, Eq, PartialEq)]
pub(in crate::ui) struct ScreenshotThumbKey {
    pub(in crate::ui) path: PathBuf,
    pub(in crate::ui) modified: std::time::SystemTime,
    pub(in crate::ui) size_bytes: u64,
}

pub(in crate::ui) struct ScreenshotThumbnails {
    pub(in crate::ui) images: super::browser_ui::IconCache<ScreenshotThumbKey, Option<TextureHandle>>,
    pub(in crate::ui) loading: HashSet<ScreenshotThumbKey>,
}

impl Default for ScreenshotThumbnails {
    fn default() -> Self {
        Self {
            images: super::browser_ui::IconCache::new(MAX_CACHED_SCREENSHOT_THUMBS),
            loading: HashSet::new(),
        }
    }
}

#[derive(Clone, Default, Eq, PartialEq)]
pub(in crate::ui) struct PatchesDirStamp {
    pub(in crate::ui) dir_modified: (u64, u32),
    pub(in crate::ui) files: Vec<(std::ffi::OsString, u64, u32, u64)>,
}

fn modified_parts(meta: &fs::Metadata) -> (u64, u32) {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()))
}

pub(in crate::ui) fn file_stamp_parts(path: &Path) -> (u64, u32, u64) {
    fs::metadata(path).map_or((0, 0, 0), |meta| {
        let (secs, nanos) = modified_parts(&meta);
        (secs, nanos, meta.len())
    })
}

pub(in crate::ui) fn patches_dir_stamp(dir: &Path) -> PatchesDirStamp {
    let Ok(dir_meta) = fs::metadata(dir) else {
        return PatchesDirStamp::default();
    };
    let dir_modified = modified_parts(&dir_meta);
    let Ok(entries) = fs::read_dir(dir) else {
        return PatchesDirStamp {
            dir_modified,
            files: Vec::new(),
        };
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !Path::new(&name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let (secs, nanos) = modified_parts(&meta);
        files.push((name, secs, nanos, meta.len()));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    PatchesDirStamp {
        dir_modified,
        files,
    }
}

#[derive(Clone)]
pub(in crate::ui) struct CachedInstanceTraitsEntry {
    pub(in crate::ui) mmc_pack_stamp: (u64, u32, u64),
    pub(in crate::ui) instance_cfg_stamp: (u64, u32, u64),
    pub(in crate::ui) patches_stamp: PatchesDirStamp,
    pub(in crate::ui) has_nilmods_dir: bool,
    pub(in crate::ui) has_forge: bool,
    pub(in crate::ui) mc_pre_1_6: bool,
    pub(in crate::ui) global_data_packs: bool,
    pub(in crate::ui) has_texturepacks_trait: bool,
    pub(in crate::ui) has_no_texturepacks_trait: bool,
    pub(in crate::ui) unresolved_pack_traits: bool,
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
    pub(in crate::ui) patches_dir_stamp: PatchesDirStamp,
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
    pub(in crate::ui) screenshot_thumbs: ScreenshotThumbnails,
    instance_tabs: HashMap<PathBuf, CachedInstanceTabs>,
    instance_tab_lru: VecDeque<PathBuf>,
}

fn touch_lru<K: Eq>(lru: &mut VecDeque<K>, key: &K) -> bool {
    if lru.back() == Some(key) {
        return false;
    }
    if let Some(pos) = lru.iter().position(|k| k == key) {
        lru.remove(pos);
    }
    true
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
        if touch_lru(&mut self.resource_lru, &key) {
            self.resource_lru.push_back(key);
        }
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
        if self.resources.contains_key(key) && touch_lru(&mut self.resource_lru, key) {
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
            tab.in_flight_request = None;
        }
    }

    pub(super) fn mark_folder_dirty(&mut self, folder: &Path) {
        for ((tab_folder, _), tab) in &mut self.resources {
            if tab_folder == folder {
                tab.dirty = true;
                tab.in_flight_request = None;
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
        if touch_lru(&mut self.resource_icon_lru, &key) {
            self.resource_icon_lru.push_back(key);
        }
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
        if touch_lru(&mut self.world_lru, &saves_dir) {
            self.world_lru.push_back(saves_dir);
        }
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
            tab.in_flight_request = None;
        }
    }

    pub(super) fn insert_world_icon(
        &mut self,
        key: WorldIconKey,
        tex: Option<egui::TextureHandle>,
    ) {
        self.world_icons.insert(key.clone(), tex);
        if touch_lru(&mut self.world_icon_lru, &key) {
            self.world_icon_lru.push_back(key);
        }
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
        if touch_lru(&mut self.screenshot_lru, &folder) {
            self.screenshot_lru.push_back(folder);
        }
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

}

/// How long a directory listing or parsed `mmc-pack.json` is reused by the editor tabs.
pub(super) const EDITOR_REPAINT_INTERVAL: Duration = Duration::from_millis(1500);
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
/// repainting, can therefore never queue more than the history limits.
#[derive(Clone, Default)]
pub(super) struct LogSink(Arc<Mutex<LogSinkState>>);

#[derive(Default)]
pub(super) struct LogSinkState {
    pub(super) queue: VecDeque<String>,
    pub(super) paused: bool,
    pub(super) revision: u64,
    limits: Option<(usize, bool)>,
    visible_lines: usize,
    visible_bytes: usize,
    queued_bytes: usize,
    overflowed: bool,
}

impl LogSink {
    pub(super) fn set_limits(&self, max_lines: u32, stop: bool) {
        let mut state = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let limits = (console_line_limit(max_lines), stop);
        if state.limits != Some(limits) {
            state.overflowed = false;
            state.limits = Some(limits);
        }
    }
    /// Returns whether the UI needs to be woken for this batch of game output.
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
        let (max_lines, stop) = state.limits.unwrap_or((MAX_LOG_LINES, false));
        let needs_repaint = state.queue.is_empty();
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
        if stop {
            let count = state.visible_lines + state.queue.len();
            if state.overflowed || count >= max_lines {
                return false;
            }
            let available = (MAX_VIEWED_LOG_BYTES as usize)
                .saturating_sub(state.visible_bytes + state.queued_bytes);
            if count == max_lines - 1 || line.len() + 128 > available {
                line = format!("[FATAL] Log history limit reached ({max_lines} lines or 12 MiB). Clear the log to resume.");
                state.overflowed = true;
            }
        } else {
            while state.queue.len() >= max_lines
                || state.queued_bytes + line.len() > MAX_VIEWED_LOG_BYTES as usize
            {
                if let Some(removed) = state.queue.pop_front() {
                    state.queued_bytes -= removed.len();
                }
            }
        }
        state.queued_bytes += line.len();
        state.queue.push_back(line);
        state.revision = state.revision.wrapping_add(1);
        needs_repaint
    }

    /// Moves every queued line into `target`, keeping at most `MAX_LOG_LINES` there.
    /// Returns the sink revision at the moment the queue was drained, if anything was moved.
    pub(super) fn drain_into(&self, target: &mut VecDeque<String>) -> Option<u64> {
        let mut state = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (max_lines, _) = state.limits.unwrap_or((MAX_LOG_LINES, false));
        let mut changed = !state.queue.is_empty();
        let mut retained_bytes = if target.len() == state.visible_lines {
            state.visible_bytes
        } else {
            target.iter().map(String::len).sum()
        };
        retained_bytes += state.queued_bytes;
        target.extend(state.queue.drain(..));
        state.queued_bytes = 0;
        while target.len() > max_lines || retained_bytes > MAX_VIEWED_LOG_BYTES as usize {
            if let Some(removed) = target.pop_front() {
                retained_bytes -= removed.len();
                changed = true;
            }
        }
        state.visible_lines = target.len();
        state.visible_bytes = retained_bytes;
        changed.then_some(state.revision)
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
        state.visible_lines = 0;
        state.visible_bytes = 0;
        state.queued_bytes = 0;
        state.overflowed = false;
        state.revision = state.revision.wrapping_add(1);
    }
}

pub(super) fn console_line_limit(value: u32) -> usize {
    if value == 0 { 1_000_000 } else { value.min(1_000_000) as usize }
}

/// The currently selected log file.
pub(super) struct CachedLog {
    pub(super) path: PathBuf,
    pub(super) lines: Vec<String>,
    pub(super) truncated: bool,
    pub(super) limits: (usize, bool),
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


#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WorldTaskKind {
    Import,
    Copy,
}

#[derive(Clone, Debug)]
pub(super) struct ComponentVersionEntry {
    pub(super) version: String,
    pub(super) kind: String,
    pub(super) released: String,
    pub(super) recommended: bool,
}

pub(super) enum InstanceTrashOutcome {
    Deleted { id: String, warnings: Vec<String> },
    Restored(crate::instances::RestoredInstance),
}

pub(super) enum Event {
    InstanceListingStamp { directory: PathBuf, result: Result<u64> },
    InstanceTrashFinished {
        restoring: bool,
        result: Result<InstanceTrashOutcome>,
    },
    ResourceImportFinished {
        kind: crate::instances::resource_import::ImportKind,
        result: Result<PathBuf>,
    },
    Versions(Result<Vec<Version>>),
    WorldJoinSupport(String, u64, Result<bool>),
    LoaderVersions(u64, Result<Vec<minecraft::LoaderVersionInfo>>),
    ComponentVersions(u64, Result<Vec<ComponentVersionEntry>>),
    DownloadAllFinished(String, Result<()>),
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
    CurseForgeKeyChecked(u64, Result<()>),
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
    InstanceCopied(Result<Instance>),
    NewsLoaded(Result<Vec<crate::news::NewsItem>>),
    UpdateChecked(Result<Option<crate::services::updater::AvailableUpdate>>),
    UpdateDownloaded(Result<crate::system::self_update::UpdateInstall>),
    JavaTestFinished(u64, bool, String),
    WizardJavaProbeFinished(
        u64,
        std::result::Result<crate::java_detector::JavaProbeResult, crate::java_detector::JavaProbeFailure>,
        bool,
    ),
    JavaDiscovered(u64, DiscoveryResult),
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
        key: ScreenshotThumbKey,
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
    MsaSkinSynced {
        request_id: u64,
        result: std::result::Result<crate::auth::Account, crate::system::msa::MsaSkinSyncError>,
    },
    CapeImageDownloaded {
        account_key: String,
        cape_id: String,
        path: PathBuf,
        image: image::RgbaImage,
    },
    CapesFetchFinished,
    WorldTaskFinished {
        saves_dir: PathBuf,
        kind: WorldTaskKind,
        imported: Vec<PathBuf>,
        errors: Vec<String>,
        aborted: bool,
    },
    MsaLoginProgress {
        branch_id: u64,
        progress: crate::system::msa::MsaProgress,
    },
    MsaLoginFinished {
        branch_id: u64,
        outcome: crate::system::msa::AuthFlowOutcome,
    },
    AccountRefreshFinished {
        original: Box<auth::Account>,
        request: Arc<AtomicBool>,
        outcome: crate::system::msa::AuthFlowOutcome,
    },
    ProfileNameChecked {
        request_id: u64,
        name: String,
        result: std::result::Result<crate::ui::profile_setup_dialog::NameAvailability, String>,
    },
    ProfileSetupFinished {
        request_id: u64,
        result: std::result::Result<crate::auth::Account, String>,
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

#[derive(Clone, Debug)]
pub(super) struct OfflineLaunchDraft {
    pub(super) instance: Instance,
    pub(super) target: Option<LaunchTarget>,
    pub(super) account_key: Option<String>,
    pub(super) reason: OfflineLaunchReason,
    pub(super) name: String,
    pub(super) allow_invalid: bool,
    pub(super) focus: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OfflineLaunchReason {
    Explicit,
    ConnectionLost,
    AuthenticationUnavailable,
}

#[derive(Clone)]
pub(super) struct PendingRefreshLaunch {
    pub(super) account_key: String,
    pub(super) instance: Instance,
    pub(super) target: Option<LaunchTarget>,
    pub(super) cancel: Arc<AtomicBool>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum LaunchSessionMode {
    Normal,
    Offline(Option<String>),
    Demo(String),
}

pub(super) enum ResolvedLaunchAccount {
    Stored { uuid: String, offline_name: Option<String> },
    Temporary { session: Box<crate::minecraft::Session>, demo: bool },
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

#[derive(Clone, Debug, Default)]
pub(super) struct AccountRuntimeState {
    pub(super) state: auth::AccountState,
    pub(super) error: Option<String>,
    pub(super) network_error: bool,
    pub(super) server_unavailable: bool,
    pub(super) validity: auth::Validity,
    pub(super) in_use: bool,
}

#[derive(Default)]
pub(super) struct AccountRefreshScheduler {
    pub(super) queue: std::collections::VecDeque<(String, bool)>,
    pub(super) active: Option<String>,
    pub(super) active_cancel: Option<Arc<AtomicBool>>,
    pub(super) next_allowed_at: Option<Instant>,
    pub(super) last_sweep_at: Option<Instant>,
}

impl AccountRefreshScheduler {
    const PER_ACCOUNT_PACING: Duration = Duration::from_secs(20);
    const HOURLY_SWEEP_INTERVAL: Duration = Duration::from_secs(3600);

    pub(super) fn enqueue_startup(
        &mut self,
        accounts: &[auth::Account],
        active_key: &str,
        states: &HashMap<String, AccountRuntimeState>,
        now_unix: i64,
        now: Instant,
    ) {
        self.last_sweep_at = Some(now);
        let mut ordered: Vec<&auth::Account> = Vec::with_capacity(accounts.len());
        if let Some(active) = accounts.iter().find(|a| a.matches_key(active_key)) {
            ordered.push(active);
        }
        for acc in accounts {
            if !ordered.iter().any(|existing| existing.account_key() == acc.account_key()) {
                ordered.push(acc);
            }
        }
        for acc in ordered {
            let key = acc.account_key();
            let runtime = states.get(key);
            let in_use = runtime.is_some_and(|st| st.in_use);
            let working = runtime.is_some_and(|st| st.state == auth::AccountState::Working);
            let mut check = acc.clone();
            if let Some(st) = runtime {
                check.validity = st.validity;
            }
            if !in_use
                && !working
                && check.should_refresh(now_unix, false)
                && self.active.as_deref() != Some(key)
                && !self.queue.iter().any(|(q, _)| q == key)
            {
                self.queue.push_back((key.to_owned(), false));
            }
        }
    }

    pub(super) fn request_manual(
        &mut self,
        key: &str,
        states: &HashMap<String, AccountRuntimeState>,
    ) {
        let busy = states
            .get(key)
            .is_some_and(|st| st.in_use || st.state == auth::AccountState::Working);
        if busy || self.active.as_deref() == Some(key) {
            return;
        }
        self.queue.retain(|(existing, _)| existing != key);
        self.queue.push_front((key.to_owned(), true));
    }

    pub(super) fn pop_ready(
        &mut self,
        now: Instant,
        accounts: &[auth::Account],
        states: &HashMap<String, AccountRuntimeState>,
        now_unix: i64,
    ) -> Option<String> {
        if self.active.is_some() {
            return None;
        }
        if self.next_allowed_at.is_some_and(|ready_at| now < ready_at) {
            return None;
        }
        while let Some((key, explicit)) = self.queue.pop_front() {
            let runtime = states.get(&key);
            let busy = runtime
                .is_some_and(|st| st.in_use || st.state == auth::AccountState::Working);
            if busy {
                continue;
            }
            let Some(account) = accounts.iter().find(|a| a.matches_key(&key)) else {
                continue;
            };
            if account.account_type != auth::AccountType::Msa {
                continue;
            }
            let mut check = account.clone();
            if let Some(st) = runtime {
                check.validity = st.validity;
            }
            if explicit || check.should_refresh(now_unix, false) {
                self.active = Some(key.clone());
                return Some(key);
            }
        }
        None
    }

    pub(super) fn on_finished(&mut self, key: &str, now: Instant) {
        if self.active.as_deref() == Some(key) {
            self.active = None;
            self.active_cancel = None;
            self.next_allowed_at = Some(now + Self::PER_ACCOUNT_PACING);
        }
    }

    pub(super) fn claim_active(&mut self, key: &str, cancel: Arc<AtomicBool>) {
        debug_assert!(self.active.as_deref().is_none_or(|active| active == key));
        self.queue.retain(|(existing, _)| existing != key);
        self.active = Some(key.to_owned());
        self.active_cancel = Some(cancel);
    }

    pub(super) fn owns_request(&self, key: &str, request: &Arc<AtomicBool>) -> bool {
        self.active.as_deref() == Some(key)
            && self.active_cancel.as_ref().is_some_and(|active| Arc::ptr_eq(active, request))
    }

    pub(super) fn cancel_active(&self, key: &str) {
        if self.active.as_deref() == Some(key)
            && let Some(flag) = &self.active_cancel
        {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn discard(&mut self, key: &str) {
        self.cancel_active(key);
        if self.active.as_deref() == Some(key) {
            self.active = None;
            self.active_cancel = None;
        }
        self.queue.retain(|(existing, _)| existing != key);
    }

    pub(super) fn next_wakeup_delay(&self, now: Instant) -> Option<Duration> {
        if self.active.is_some() {
            return None;
        }
        if !self.queue.is_empty() {
            return Some(self.next_allowed_at.map_or(Duration::ZERO, |ready_at| {
                ready_at.saturating_duration_since(now)
            }));
        }
        self.last_sweep_at.map(|prev| {
            prev.checked_add(Self::HOURLY_SWEEP_INTERVAL)
                .map_or(Self::HOURLY_SWEEP_INTERVAL, |due| {
                    due.saturating_duration_since(now)
                })
        })
    }

    pub(super) fn tick_hourly(
        &mut self,
        now: Instant,
        accounts: &[auth::Account],
        active_key: &str,
        states: &HashMap<String, AccountRuntimeState>,
        now_unix: i64,
    ) {
        if self.active.is_some() || !self.queue.is_empty() {
            return;
        }
        if self
            .last_sweep_at
            .is_none_or(|prev| now.duration_since(prev) >= Self::HOURLY_SWEEP_INTERVAL)
        {
            self.enqueue_startup(accounts, active_key, states, now_unix, now);
        }
    }
}

#[cfg(test)]
mod account_scheduler_tests {
    use super::*;

    #[test]
    fn scheduler_skips_claimed_and_already_working_accounts_and_prioritizes_default() {
        let now_unix = 1_700_000_000;
        let t0 = Instant::now();
        let offline = auth::Account {
            account_type: auth::AccountType::Offline,
            username: "Off".into(),
            uuid: "off-1".into(),
            validity: auth::Validity::Certain,
            ..Default::default()
        };
        let mut msa1 = auth::Account {
            id: "msa-1".into(),
            account_type: auth::AccountType::Msa,
            username: "Secondary".into(),
            uuid: "msa-1".into(),
            validity: auth::Validity::Assumed,
            ..Default::default()
        };
        let mut msa_def = msa1.clone();
        msa_def.id = "msa-def".into();
        msa_def.uuid = "msa-def".into();
        msa_def.username = "Primary".into();

        let mut states = HashMap::new();
        states.insert(
            "msa-1".into(),
            AccountRuntimeState {
                in_use: true,
                validity: auth::Validity::Assumed,
                ..Default::default()
            },
        );
        states.insert(
            "msa-def".into(),
            AccountRuntimeState {
                validity: auth::Validity::Assumed,
                ..Default::default()
            },
        );

        let mut sched = AccountRefreshScheduler::default();
        let accounts = vec![offline, msa1.clone(), msa_def.clone()];
        sched.enqueue_startup(&accounts, "msa-def", &states, now_unix, t0);
        // Active/default account is popped first; claimed msa-1 is skipped.
        assert_eq!(
            sched.pop_ready(t0, &accounts, &states, now_unix).as_deref(),
            Some("msa-def")
        );
        assert_eq!(sched.pop_ready(t0, &accounts, &states, now_unix), None);

        sched.on_finished("msa-def", t0);
        // Unclaim msa-1 and check 20s pacing gate.
        states.get_mut("msa-1").unwrap().in_use = false;
        msa1.validity = auth::Validity::Certain;
        msa1.yggdrasil_token = Some(auth::StoredToken {
            not_after: now_unix + 48 * 3600,
            ..Default::default()
        });
        let accounts_fresh = vec![msa1, msa_def];
        // Manual request jumps to front and runs even when ygg token isn't near expiry, after 20s wait.
        sched.request_manual("msa-1", &states);
        assert_eq!(
            sched.pop_ready(t0 + Duration::from_secs(19), &accounts_fresh, &states, now_unix),
            None
        );
        assert_eq!(
            sched
                .pop_ready(t0 + Duration::from_secs(20), &accounts_fresh, &states, now_unix)
                .as_deref(),
            Some("msa-1")
        );
    }
}
