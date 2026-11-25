use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use eframe::egui::{
    self, Align, Align2, Color32, Context, CornerRadius, FontId, Frame, Id, Layout, Margin, Pos2, pos2,
    Response, RichText, Sense, Stroke, TextureHandle, Ui, Vec2, vec2,
};
use serde::{Deserialize, Serialize};

use crate::archive_input::ArchiveInput;
use crate::auth::{self, Account};
use crate::commandline::{self, StartupAction};
use crate::curseforge::{CurseForgeClient, FlameApiError, FlameResolvedFile};
use crate::instances::{GameWindow, Instance, PreparedFlamePack, Store};
use crate::local_peer::LocalPeer;
#[cfg(target_os = "macos")]
use crate::macos_menu::NativeMenu;
use crate::minecraft::{self, GameProcessState, LaunchCommands, LaunchSettings, LaunchTarget, Version};
use crate::modrinth;
use crate::shortcut;

mod appearance_preview;
mod atl_browser;
mod atl_install;
mod browser_ui;
mod custom_commands;
mod custom_icons;
mod flame_browser;
mod flame_install;
mod ftb_app;
mod ftb_browser;
mod ftb_legacy;
mod icon_picker;
mod icon_theme;
mod instance_icons;
mod instance_java;
mod java_discovery;
mod managed_pack;
mod modpack_browser;
mod modpack_install;
mod pack_export;
mod project_item;
mod screenshot;
mod shortcut_dialog;
pub(super) mod rich_text;
mod technic_browser;
mod world_browser;

use atl_browser::{AtlBrowser, AtlBrowserEvent};
use atl_install::AtlReviewEvent;
use custom_commands::InstanceCommandsDraft;
use custom_icons::IconLibrary;
use flame_browser::{FlameBrowser, FlameBrowserEvent};
use ftb_app::{FtbAppBrowser, FtbAppEvent};
use ftb_browser::{FtbBrowser, FtbBrowserEvent};
use ftb_legacy::{LegacyFtbBrowser, LegacyFtbBrowserEvent};
use icon_picker::{IconEntry, IconPicker, IconPickerAction};
use icon_theme::IconTheme;
use instance_java::InstanceJavaDraft;
use java_discovery::{DiscoveryResult, JavaDiscovery};
#[cfg(all(windows, target_arch = "x86_64"))]
use java_discovery::ManagedJavaInstall;
use managed_pack::{ManagedPackEditor, ManagedPackEvent};
use modpack_browser::{BrowserEvent, ModpackBrowser};
use modpack_browser::{Request, spawn_request};
use modpack_install::{PackInstall, PreparedArchive};
pub(crate) use project_item::ProjectItem;
use pack_export::PackExportForm;
use shortcut_dialog::{ShortcutDestination, ShortcutDialogAction, ShortcutDraft, ShortcutRequest};
use technic_browser::{TechnicBrowser, TechnicBrowserEvent};
use world_browser::{WorldAction, WorldBrowser};

const WIKI: &str = "https://prismlauncher.org/wiki/";
const NEWS: &str = "https://prismlauncher.org/news/";
const MAX_LOG_LINES: usize = 2000;
const TOOLBAR_ROW_HEIGHT: f32 = 30.0;
const FOOTER_ROW_HEIGHT: f32 = 22.0;
const INSTANCE_TOOLBAR_WIDTH: f32 = 120.0;
const INSTANCE_ICON_SLOT_HEIGHT: f32 = 80.0;
const ACTION_ROW_HEIGHT: f32 = 22.0;
/// Longest console line kept in memory; anything beyond this is cut off.
const MAX_LOG_LINE_BYTES: usize = 16 * 1024;
/// Largest slice of a log file that the "Other Logs" viewer keeps in memory.
const MAX_VIEWED_LOG_BYTES: u64 = 4 * 1024 * 1024;
/// Upper bound on cached custom instance-icon textures.
const MAX_CUSTOM_ICONS: usize = 1024;
/// How long a directory listing or parsed `mmc-pack.json` is reused by the editor tabs.
const IO_CACHE_TTL: Duration = Duration::from_millis(1500);
/// Minimum delay between repaints requested by streaming game output.
const LOG_REPAINT_INTERVAL: Duration = Duration::from_millis(50);
/// How long a changed "last instance" setting waits before it is written to disk.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
const DISABLED_SUFFIX: &str = ".disabled";

const LANGUAGES: &[(&str, &str)] = &[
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
struct LogSink(Arc<Mutex<LogSinkState>>);

#[derive(Default)]
struct LogSinkState {
    queue: VecDeque<String>,
    paused: bool,
}

impl LogSink {
    fn push(&self, mut line: String) -> bool {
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
        true
    }

    /// Moves every queued line into `target`, keeping at most `MAX_LOG_LINES` there.
    fn drain_into(&self, target: &mut VecDeque<String>) {
        let mut state = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.queue.is_empty() {
            return;
        }
        target.extend(state.queue.drain(..));
        drop(state);
        while target.len() > MAX_LOG_LINES {
            target.pop_front();
        }
    }

    fn paused(&self) -> bool {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).paused
    }

    fn set_paused(&self, paused: bool) {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).paused = paused;
    }

    fn clear(&self) {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).queue.clear();
    }
}

/// A directory listing that the editor tabs reuse for `IO_CACHE_TTL`.
struct FolderListing {
    instance: PathBuf,
    path: PathBuf,
    entries: Arc<Vec<FolderEntry>>,
    at: Instant,
}

struct CachedComponents {
    instance: PathBuf,
    at: Instant,
    value: Vec<(String, String)>,
}

type LoaderInfo = Result<(bool, Option<&'static str>), String>;

struct CachedLoader {
    instance: PathBuf,
    at: Instant,
    value: LoaderInfo,
}

/// Short-lived cache for filesystem reads that the editor tabs would otherwise
/// repeat on every frame. It is emptied whenever the editor closes or the
/// instance list is reloaded, so it never holds data for longer than needed.
#[derive(Default)]
struct EditorIoCache {
    listings: HashMap<String, FolderListing>,
    components: Option<CachedComponents>,
    loader: Option<CachedLoader>,
}

impl EditorIoCache {
    fn invalidate(&mut self) {
        self.listings.clear();
        self.components = None;
        self.loader = None;
    }
}

/// The tail of a log file plus a memoised search result, shown by "Other Logs".
struct CachedLog {
    path: PathBuf,
    lines: Vec<String>,
    truncated: bool,
    error: Option<String>,
    stamp: (u64, Option<std::time::SystemTime>),
    checked: Instant,
    filter: String,
    matches: Vec<usize>,
    matched_lines: usize,
}

impl CachedLog {
    fn load(path: &Path) -> Self {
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
    fn update_matches(&mut self, filter: &str) {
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

fn file_stamp(path: &Path) -> (u64, Option<std::time::SystemTime>) {
    fs::metadata(path)
        .map(|meta| (meta.len(), meta.modified().ok()))
        .unwrap_or((0, None))
}

/// Reads at most `MAX_VIEWED_LOG_BYTES` from the end of `path`.
fn read_log_tail(path: &Path) -> std::io::Result<(Vec<String>, bool)> {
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
fn contains_ignore_ascii_case(haystack: &str, needle_lower: &str) -> bool {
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
fn run_guarded<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| {
        Err(anyhow::anyhow!(
            "A background task stopped unexpectedly. See the launcher log for details."
        ))
    })
}

/// Enables or disables a mod/pack by adding or removing the `.disabled` suffix.
/// Never overwrites an existing file. Returns the file's new path.
fn set_resource_enabled(path: &Path, enable: bool) -> Result<PathBuf> {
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

fn default_detach_dialogs() -> bool {
    !cfg!(test)
}

fn default_true() -> bool {
    true
}

fn default_mod_update_channel() -> String {
    "All (Release, Beta, Alpha)".into()
}

fn default_console_max_lines() -> u32 {
    100_000
}

fn default_concurrent_tasks() -> u32 {
    10
}

fn default_concurrent_downloads() -> u32 {
    6
}

fn default_retry_limit() -> u32 {
    2
}

fn default_http_timeout() -> u32 {
    15
}

fn format_update_interval_hours(hours: u32) -> String {
    match hours {
        0 => "On Launch".into(),
        1 => "Every 1 hour".into(),
        h => format!("Every {h} hours"),
    }
}

fn parse_update_interval_hours(value: &str) -> u32 {
    match value.trim() {
        "On Launch" => 0,
        "Every hour" | "Every 1 hour" => 1,
        "Every week" => 168,
        other => other
            .strip_prefix("Every ")
            .and_then(|rest| rest.strip_suffix(" hours").or_else(|| rest.strip_suffix(" hour")))
            .and_then(|num| num.trim().parse::<u32>().ok())
            .unwrap_or(24),
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
struct Preferences {
    java: String,
    min_mb: Option<u32>,
    max_mb: Option<u32>,
    jvm_args: String,
    active_account: String,
    account_order: Vec<String>,
    theme: Theme,
    hide_status: bool,
    show_menu_bar: bool,
    #[serde(default, alias = "ToolbarsLocked")]
    lock_toolbars: bool,
    show_news_toolbar: bool,
    #[serde(default)]
    hide_instance_toolbar: bool,
    #[serde(default = "default_detach_dialogs", alias = "DetachDialogs")]
    pub detach_dialogs: bool,
    last_instance: String,
    #[serde(alias = "LastUsedGroupForNewInstance")]
    last_new_instance_group: String,
    #[serde(default, alias = "AdditionalInstanceDirs", skip_serializing_if = "Vec::is_empty")]
    additional_instance_dirs: Vec<String>,
    #[serde(default, alias = "LastUsedInstDirForNewInstance", skip_serializing_if = "String::is_empty")]
    last_used_inst_dir: String,
    // General
    instance_sorting: String,
    instance_renaming: String,
    #[serde(default, alias = "EditInstanceOnDoubleClick")]
    edit_instance_on_double_click: bool,
    check_updates: bool,
    update_interval: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    update_interval_hours: Option<u32>,
    instances_folder: String,
    #[serde(alias = "TemplateDir")]
    template_folder: String,
    #[serde(alias = "FTBAppInstancesPath", skip_serializing_if = "Option::is_none")]
    ftb_app_instances_path: Option<PathBuf>,
    mods_folder: String,
    icons_folder: String,
    auto_java_folder: String,
    skins_folder: String,
    downloads_folder: String,
    #[serde(default, alias = "DownloadsDirWatchRecursive")]
    downloads_dir_watch_recursive: bool,
    #[serde(default, alias = "MoveModsFromDownloadsDir")]
    downloads_dir_move: bool,
    #[serde(default, alias = "ModMetadataDisabled")]
    mod_metadata_disabled: bool,
    #[serde(default, alias = "ModDependenciesDisabled")]
    mod_dependencies_disabled: bool,
    #[serde(default, alias = "ShowModIncompat")]
    show_mod_incompat: bool,
    #[serde(default, alias = "SkipModpackUpdatePrompt")]
    skip_modpack_update_prompt: bool,
    #[serde(default = "default_mod_update_channel")]
    mod_update_channel: String,
    #[serde(default = "default_true", alias = "DownloadGameFilesDuringInstanceCreation")]
    download_game_files: bool,
    #[serde(default = "default_console_max_lines", alias = "ConsoleMaxLines")]
    console_max_lines: u32,
    #[serde(default = "default_true", alias = "ConsoleOverflowStop")]
    console_overflow_stop: bool,
    #[serde(default = "default_concurrent_tasks", alias = "NumberOfConcurrentTasks")]
    concurrent_tasks: u32,
    #[serde(default = "default_concurrent_downloads", alias = "NumberOfConcurrentDownloads")]
    concurrent_downloads: u32,
    #[serde(default = "default_retry_limit", alias = "NetworkRetryLimit")]
    network_retry_limit: u32,
    #[serde(default = "default_http_timeout", alias = "RequestTimeout")]
    request_timeout_secs: u32,
    // Language
    language: String,
    use_system_locale: bool,
    // Appearance
    theme_name: String,
    icon_theme: String,
    console_font: String,
    console_font_size: u32,
    // Minecraft
    #[serde(alias = "LaunchMaximized", alias = "MCWindowMaximize")]
    start_maximized: bool,
    #[serde(alias = "MinecraftWinWidth", alias = "MCWindowWidth")]
    window_width: u32,
    #[serde(alias = "MinecraftWinHeight", alias = "MCWindowHeight")]
    window_height: u32,
    hide_launcher_on_launch: bool,
    quit_launcher_on_close: bool,
    show_console_on_launch: bool,
    show_console_on_crash: bool,
    hide_console_on_quit: bool,
    show_time_spent: bool,
    record_time_spent: bool,
    show_total_time: bool,
    durations_in_hours: bool,
    online_fixes: bool,
    use_native_glfw: bool,
    glfw_path: String,
    use_native_openal: bool,
    openal_path: String,
    use_native_sdl: bool,
    sdl_path: String,
    #[serde(default, alias = "EnableFeralGamemode")]
    enable_feral_gamemode: bool,
    #[serde(default, alias = "EnableMangoHud")]
    enable_mangohud: bool,
    use_discrete_gpu: bool,
    use_zink: bool,
    custom_commands_enabled: bool,
    #[serde(alias = "PreLoadCommand", alias = "PreLoadCmd")]
    pre_load_cmd: String,
    #[serde(alias = "PreLaunchCommand", alias = "PreLaunchCmd")]
    pre_launch_cmd: String,
    #[serde(alias = "WrapperCommand")]
    wrapper_cmd: String,
    #[serde(alias = "PostExitCommand", alias = "PostExitCmd")]
    post_exit_cmd: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    applied_instance_commands: BTreeMap<String, LaunchCommands>,
    env_vars: Vec<(String, String)>,
    // Java
    skip_java_checks: bool,
    skip_java_wizard: bool,
    autodetect_java: bool,
    autodownload_java: bool,
    #[serde(default, alias = "PinnedJavaPaths", skip_serializing_if = "BTreeMap::is_empty")]
    pinned_java_paths: BTreeMap<String, String>,
    permgen_mb: Option<u32>,
    warn_low_memory: bool,
    // Services
    pastebin_service: String,
    pastebin_base_url: String,
    metadata_server_url: String,
    assets_server_url: String,
    legacy_fml_libs_url: String,
    user_agent: String,
    #[serde(default, alias = "ModrinthToken", skip_serializing_if = "String::is_empty")]
    modrinth_token: String,
    #[serde(alias = "FlameKeyOverride", alias = "CFKeyOverride", skip_serializing_if = "String::is_empty")]
    flame_key_override: String,
    #[serde(default = "default_true", alias = "FallbackMRBlockedMods")]
    fallback_mr_blocked_mods: bool,
    #[serde(alias = "TechnicClientID", skip_serializing_if = "String::is_empty")]
    technic_client_id: String,
    // Tools
    text_editor_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    mcedit_path: String,
    #[serde(default, alias = "WorldTools", skip_serializing_if = "Vec::is_empty")]
    world_tools: Vec<(String, String)>,
    jprofiler_path: String,
    visualvm_path: String,
    // Proxy
    proxy_type: String,
    proxy_addr: String,
    proxy_port: u16,
    proxy_user: String,
    proxy_pass: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            java: String::new(),
            min_mb: Some(1096),
            max_mb: Some(10096),
            jvm_args: "-XX:+UnlockExperimentalVMOptions -XX:+UseG1GC -XX:G1NewSizePercent=20 -XX:G1ReservePercent=20 -XX:MaxGCPauseMillis=50 -XX:G1HeapRegionSize=32M".into(),
            active_account: String::new(),
            account_order: Vec::new(),
            theme: Theme::Dark,
            hide_status: false,
            show_menu_bar: false,
            lock_toolbars: false,
            show_news_toolbar: true,
            hide_instance_toolbar: false,
            detach_dialogs: default_detach_dialogs(),
            last_instance: String::new(),
            last_new_instance_group: String::new(),
            additional_instance_dirs: Vec::new(),
            last_used_inst_dir: String::new(),
            instance_sorting: "By name".into(),
            instance_renaming: "Ask what to do".into(),
            edit_instance_on_double_click: false,
            check_updates: true,
            update_interval: "Every 24 hours".into(),
            update_interval_hours: Some(24),
            instances_folder: "instances".into(),
            template_folder: "instance-template".into(),
            ftb_app_instances_path: None,
            mods_folder: "mods".into(),
            icons_folder: "icons".into(),
            auto_java_folder: "java".into(),
            skins_folder: "skins".into(),
            downloads_folder: std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|p| PathBuf::from(p).join("Downloads").to_string_lossy().into_owned())
                .unwrap_or_else(|| "Downloads".into()),
            downloads_dir_watch_recursive: false,
            downloads_dir_move: false,
            mod_metadata_disabled: false,
            mod_dependencies_disabled: false,
            show_mod_incompat: false,
            skip_modpack_update_prompt: false,
            mod_update_channel: default_mod_update_channel(),
            download_game_files: true,
            console_max_lines: default_console_max_lines(),
            console_overflow_stop: true,
            concurrent_tasks: default_concurrent_tasks(),
            concurrent_downloads: default_concurrent_downloads(),
            network_retry_limit: default_retry_limit(),
            request_timeout_secs: default_http_timeout(),
            language: "American English".into(),
            use_system_locale: true,
            theme_name: "Windows 11".into(),
            icon_theme: "Flat White".into(),
            console_font: "Courier New".into(),
            console_font_size: 10,
            start_maximized: false,
            window_width: 854,
            window_height: 480,
            hide_launcher_on_launch: true,
            quit_launcher_on_close: false,
            show_console_on_launch: false,
            show_console_on_crash: true,
            hide_console_on_quit: false,
            show_time_spent: true,
            record_time_spent: true,
            show_total_time: true,
            durations_in_hours: false,
            online_fixes: false,
            use_native_glfw: false,
            glfw_path: String::new(),
            use_native_openal: false,
            openal_path: String::new(),
            use_native_sdl: false,
            sdl_path: String::new(),
            enable_feral_gamemode: false,
            enable_mangohud: false,
            use_discrete_gpu: false,
            use_zink: false,
            custom_commands_enabled: false,
            pre_load_cmd: String::new(),
            pre_launch_cmd: String::new(),
            wrapper_cmd: String::new(),
            post_exit_cmd: String::new(),
            applied_instance_commands: BTreeMap::new(),
            env_vars: Vec::new(),
            skip_java_checks: false,
            skip_java_wizard: false,
            autodetect_java: true,
            autodownload_java: true,
            pinned_java_paths: BTreeMap::new(),
            permgen_mb: Some(128),
            warn_low_memory: true,
            pastebin_service: "mclo.gs".into(),
            pastebin_base_url: "https://api.mclo.gs".into(),
            metadata_server_url: "https://meta.prismlauncher.org/v1/".into(),
            assets_server_url: "https://resources.download.minecraft.net/".into(),
            legacy_fml_libs_url: "https://files.prismlauncher.org/fmllibs/".into(),
            user_agent: "PrismLauncher/11.1.1".into(),
            modrinth_token: String::new(),
            flame_key_override: String::new(),
            fallback_mr_blocked_mods: true,
            technic_client_id: String::new(),
            text_editor_path: String::new(),
            mcedit_path: String::new(),
            world_tools: Vec::new(),
            jprofiler_path: String::new(),
            visualvm_path: String::new(),
            proxy_type: "Use system settings".into(),
            proxy_addr: "127.0.0.1".into(),
            proxy_port: 8080,
            proxy_user: String::new(),
            proxy_pass: String::new(),
        }
    }
}

impl Preferences {
    fn effective_update_interval_hours(&self) -> u32 {
        self.update_interval_hours
            .unwrap_or_else(|| parse_update_interval_hours(&self.update_interval))
            .min(168)
    }

    fn set_update_interval_hours(&mut self, hours: u32) {
        let clamped = hours.min(168);
        self.update_interval_hours = Some(clamped);
        self.update_interval = format_update_interval_hours(clamped);
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Deserialize, Serialize)]
enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl Preferences {
    fn read(root: &Path) -> Result<Self> {
        let path = root.join("prism-rust.json");
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("Reading launcher settings"),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("Reading {}", path.display())),
        }
    }

    fn write(&self, root: &Path) -> Result<()> {
        use std::io::Write;
        let path = root.join("prism-rust.json");
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        match fs::read(&path) {
            Ok(bytes) if serde_json::from_slice::<Self>(&bytes).is_err() => {
                let mut backup = tempfile::Builder::new()
                    .prefix("prism-rust-invalid-")
                    .suffix(".json")
                    .tempfile_in(root)
                    .context("Creating a backup of unreadable launcher settings")?;
                backup.write_all(&bytes).context("Backing up unreadable launcher settings")?;
                backup.as_file().sync_all()?;
                backup.keep().context("Keeping the backup of unreadable launcher settings")?;
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("Reading {}", path.display())),
        }
        file.persist(path)?;
        Ok(())
    }

    fn sync_theme_name(&mut self) {
        match self.theme {
            Theme::Light => self.theme_name = "Light".into(),
            Theme::System => self.theme_name = "System".into(),
            Theme::Dark => {
                if self.theme_name != "Windows 11" && self.theme_name != "Dark" {
                    self.theme_name = "Dark".into();
                }
            }
        }
    }

    fn launch_settings(&self) -> LaunchSettings {
        let max_mb = self.max_mb.unwrap_or(4096).max(128);
        let min_mb = self.min_mb.unwrap_or(512).clamp(128, max_mb);
        LaunchSettings {
            java: if self.java.trim().is_empty() {
                "java".into()
            } else {
                self.java.trim().into()
            },
            min_mb,
            max_mb,
            jvm_args: self.jvm_args.clone(),
            ignore_java_compatibility: self.skip_java_checks,
            java_search_root: None,
            autodownload_java: self.autodownload_java,
            target: None,
            commands: if self.custom_commands_enabled {
                self.custom_commands()
            } else {
                LaunchCommands::default()
            },
            environment: self.env_vars.iter().cloned().collect(),
            demo: false,
            window_size: None,
            window_maximized: false,
        }
    }

    fn game_window(&self) -> GameWindow {
        GameWindow { width: self.window_width, height: self.window_height, maximized: self.start_maximized }
    }
}

enum Event {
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
    #[allow(dead_code)]
    Log(String),
    GameProcess(String, GameProcessState),
    Exited(String, Result<()>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TileBadge {
    Running,
    Crashed,
}

#[derive(Clone, Copy)]
enum Action {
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
struct LoaderPicker {
    selected: Option<ModLoaderChoice>,
    version: String,
    available: Vec<String>,
    working: bool,
    request_id: u64,
}

#[derive(Default)]
struct ModBrowser {
    visible: bool,
    query: String,
    results: Vec<modrinth::Project>,
    searching: bool,
    installing: bool,
    request_id: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NewInstanceTab {
    Custom,
    Import,
    AtLauncher,
    CurseForge,
    Ftb,
    FtbLegacy,
    FtbAppImport,
    Modrinth,
    Technic,
}

impl NewInstanceTab {
    fn title(self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::Import => "Import",
            Self::AtLauncher => "ATLauncher",
            Self::CurseForge => "CurseForge",
            Self::Ftb => "FTB",
            Self::FtbLegacy => "FTB Legacy",
            Self::FtbAppImport => "FTB App Import",
            Self::Modrinth => "Modrinth",
            Self::Technic => "Technic",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModLoaderChoice {
    None,
    NeoForge,
    Forge,
    Fabric,
    Quilt,
    LiteLoader,
}

impl ModLoaderChoice {
    const INSTALLABLE: [Self; 5] = [Self::NeoForge, Self::Forge, Self::Fabric, Self::Quilt, Self::LiteLoader];

    fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::NeoForge => "NeoForge",
            Self::Forge => "Forge",
            Self::Fabric => "Fabric",
            Self::Quilt => "Quilt",
            Self::LiteLoader => "LiteLoader",
        }
    }

    fn uid(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Fabric => Some("net.fabricmc.fabric-loader"),
            Self::Quilt => Some("org.quiltmc.quilt-loader"),
            Self::Forge => Some("net.minecraftforge"),
            Self::NeoForge => Some("net.neoforged"),
            Self::LiteLoader => Some("com.mumfrey.liteloader"),
        }
    }
}

struct NewForm {
    tab: NewInstanceTab,
    name: String,
    group: String,
    icon: String,
    icon_customized: bool,
    name_customized: bool,
    focus_name: bool,
    name_selected_once: bool,
    last_suggested_name: String,
    icon_picker: Option<IconPickerDraft>,

    // Custom tab:
    use_instance_template: bool,
    version: String,
    search: String,
    filter_releases: bool,
    filter_snapshots: bool,
    filter_betas: bool,
    filter_alphas: bool,
    filter_experiments: bool,

    mod_loader: ModLoaderChoice,
    loader_version: String,
    available_loaders: Vec<minecraft::LoaderVersionInfo>,
    loader_search: String,
    loaders_loading: bool,
    loader_request_id: u64,
    selected_inst_dir: String,

    // Import tab:
    archive: Option<ArchiveInput>,
    import_location: String,
    import_error: Option<String>,

    // Platform search:
    platform_search: String,
    modrinth: ModpackBrowser,
    atl: AtlBrowser,
    flame: Result<FlameBrowser, String>,
    ftb_app: FtbAppBrowser,
    ftb: FtbBrowser,
    ftb_legacy: LegacyFtbBrowser,
    technic: TechnicBrowser,
}

impl Default for NewForm {
    fn default() -> Self {
        Self {
            tab: NewInstanceTab::Custom,
            name: String::new(),
            group: String::new(),
            icon: "grass".into(),
            icon_customized: false,
            name_customized: false,
            focus_name: true,
            name_selected_once: false,
            last_suggested_name: String::new(),
            icon_picker: None,
            use_instance_template: true,
            version: String::new(),
            search: String::new(),
            filter_releases: true,
            filter_snapshots: false,
            filter_betas: false,
            filter_alphas: false,
            filter_experiments: false,
            mod_loader: ModLoaderChoice::None,
            loader_version: String::new(),
            available_loaders: Vec::new(),
            loader_search: String::new(),
            loaders_loading: false,
            loader_request_id: 0,
            selected_inst_dir: String::new(),
            archive: None,
            import_location: String::new(),
            import_error: None,
            platform_search: String::new(),
            modrinth: ModpackBrowser::default(),
            atl: AtlBrowser::default(),
            flame: Err(FlameApiError::MissingCredential.to_string()),
            ftb_app: FtbAppBrowser::default(),
            ftb: FtbBrowser::default(),
            ftb_legacy: LegacyFtbBrowser::default(),
            technic: TechnicBrowser::default(),
        }
    }
}

impl NewForm {
    fn name_input(&mut self, ui: &mut Ui, width: f32) -> Response {
        if !self.name_customized && self.last_suggested_name != self.name {
            self.last_suggested_name.clone_from(&self.name);
            self.name_selected_once = false;
        }
        let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
        let border = ui.visuals().widgets.inactive.bg_stroke;
        let inner_w = (width - 14.0).max(80.0);
        let mut output: Option<egui::text_edit::TextEditOutput> = None;
        egui::Frame::new()
            .fill(base_bg)
            .stroke(border)
            .corner_radius(2.0)
            .inner_margin(Margin {
                left: 6,
                right: 6,
                top: 2,
                bottom: 2,
            })
            .show(ui, |ui| {
                ui.spacing_mut().interact_size.y = 17.0;
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                ui.set_height(17.0);
                output = Some(
                    egui::TextEdit::singleline(&mut self.name)
                        .frame(false)
                        .margin(Margin::ZERO)
                        .desired_width(inner_w)
                        .char_limit(128)
                        .show(ui),
                );
            });
        let mut output = output.expect("name field renders edit");
        if output.response.changed() {
            self.name_customized = true;
        }
        if !ui.is_sizing_pass() {
            let initial_focus = self.focus_name;
            if initial_focus {
                output.response.request_focus();
                self.focus_name = false;
            }
            if !self.name_selected_once && (initial_focus || output.response.gained_focus()) {
                self.name_selected_once = true;
                if !output.response.changed() {
                    use egui::{text::CCursor, text_selection::CCursorRange};
                    output.state.cursor.set_char_range(Some(CCursorRange::two(
                        CCursor::new(0),
                        CCursor::new(self.name.chars().count()),
                    )));
                    output.state.store(ui.ctx(), output.response.id);
                    ui.ctx().request_repaint();
                }
            }
        }
        output.response
    }

    fn update_custom_name(&mut self) -> bool {
        if self.name_customized {
            return false;
        }
        let version = self.version.trim();
        let suggested = if !version.is_empty()
            && self.mod_loader.uid().is_some()
            && !self.loader_version.is_empty()
        {
            format!("{version} {}", self.mod_loader.name())
        } else {
            version.to_owned()
        };
        if self.name == suggested {
            return false;
        }
        self.name = suggested;
        true
    }

    fn set_archive_input(&mut self, input: ArchiveInput) {
        match &input {
            ArchiveInput::Modrinth(project) => {
                self.tab = NewInstanceTab::Modrinth;
                self.platform_search = format!("#{project}");
                self.archive = None;
                if !self.name_customized {
                    self.name.clear();
                }
            }
            source => {
                self.tab = NewInstanceTab::Import;
                self.import_error = None;
                self.import_location = match source {
                    ArchiveInput::Local(path) => path.to_string_lossy().into_owned(),
                    ArchiveInput::Remote(url) => url.to_string(),
                    ArchiveInput::CurseForge { project_id, file_id } => {
                        format!("curseforge://install?addonId={project_id}&fileId={file_id}")
                    }
                    ArchiveInput::Modrinth(_) => unreachable!(),
                };
                if !self.name_customized {
                    self.name = source.suggested_name();
                }
                if let ArchiveInput::Local(path) = source
                    && !path.is_file()
                {
                    self.import_error = Some("The selected archive does not exist.".into());
                    self.archive = None;
                } else {
                    self.archive = Some(input);
                }
            }
        }
    }

    fn suggested_icon_texture(&self) -> Option<&TextureHandle> {
        if self.icon_customized {
            return None;
        }
        match self.tab {
            NewInstanceTab::Modrinth => self.modrinth.selected_icon(),
            NewInstanceTab::AtLauncher => self.atl.selected_icon(),
            NewInstanceTab::CurseForge => {
                self.flame.as_ref().ok().and_then(FlameBrowser::selected_icon)
            }
            NewInstanceTab::Ftb => self.ftb.selected_icon(),
            NewInstanceTab::FtbLegacy => self.ftb_legacy.selected_icon(),
            NewInstanceTab::Technic => self.technic.selected_icon(),
            NewInstanceTab::Custom | NewInstanceTab::Import | NewInstanceTab::FtbAppImport => None,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum AboutTab {
    #[default]
    About,
    Credits,
    License,
}

struct CopyForm {
    instance: Instance,
    name: String,
    group: String,
    icon: String,
    icon_picker: Option<IconPickerDraft>,
    focus_name: bool,
    keep_playtime: bool,
    copy_mods: bool,
    copy_saves: bool,
    copy_respacks: bool,
    copy_shaderpacks: bool,
    copy_game_options: bool,
    copy_servers: bool,
    copy_screenshots: bool,
}

impl CopyForm {
    fn new(instance: Instance) -> Self {
        Self {
            name: instance.name.clone(),
            group: instance.group.clone(),
            icon: instance.icon.clone(),
            instance,
            icon_picker: None,
            focus_name: true,
            keep_playtime: true,
            copy_mods: true,
            copy_saves: true,
            copy_respacks: true,
            copy_shaderpacks: true,
            copy_game_options: true,
            copy_servers: true,
            copy_screenshots: true,
        }
    }

    fn options(&self) -> crate::instances::InstanceCopyOptions<'_> {
        crate::instances::InstanceCopyOptions {
            group: self.group.trim(),
            icon: if self.icon.is_empty() { "default" } else { self.icon.as_str() },
            keep_playtime: self.keep_playtime,
            copy_game_options: self.copy_game_options,
            copy_saves: self.copy_saves,
            copy_resource_packs: self.copy_respacks,
            copy_shader_packs: self.copy_shaderpacks,
            copy_servers: self.copy_servers,
            copy_mods: self.copy_mods,
            copy_screenshots: self.copy_screenshots,
        }
    }

    fn copy_options(&mut self) -> [(&mut bool, &'static str); 8] {
        [
            (&mut self.keep_playtime, "Keep play time"),
            (&mut self.copy_screenshots, "Copy screenshots"),
            (&mut self.copy_saves, "Copy saves"),
            (&mut self.copy_shaderpacks, "Copy shader packs"),
            (&mut self.copy_game_options, "Copy game options"),
            (&mut self.copy_servers, "Copy servers"),
            (&mut self.copy_respacks, "Copy resource packs"),
            (&mut self.copy_mods, "Copy mods"),
        ]
    }
}

#[allow(clippy::large_enum_variant)]
enum Dialog {
    New(NewForm),
    Settings(SettingPage),
    Edit(Instance, EditPage, NotesDraft),
    Demo(Instance, DemoNameDraft),
    GroupIcon(String, IconPickerDraft),
    InstanceIcon(Instance, IconPickerDraft),
    Shortcut(Instance, ShortcutDraft),
    Text(Action, Instance, String, bool),
    Copy(CopyForm),
    Delete(Instance),
    RenameGroup { group: String, name: String, focus: bool },
    RenameGroupWarning { message: String, focus: bool },
    DeleteGroup { group: String, focus: bool },
    About(AboutTab),
    Export(PackExportForm),
}

struct IconPickerDraft {
    picker: IconPicker,
    library: IconLibrary,
    entries: Vec<IconEntry>,
    last_scan: Instant,
}

impl IconPickerDraft {
    fn new(library: IconLibrary, key: String) -> Self {
        let mut draft = Self {
            picker: IconPicker::new(key),
            library,
            entries: Vec::new(),
            last_scan: Instant::now(),
        };
        draft.update_entries();
        draft
    }

    fn update_entries(&mut self) {
        self.entries = instance_icons::KEYS.iter().copied()
            .chain(self.library.keys().filter(|key| !instance_icons::KEYS.contains(key)))
            .map(|key| {
                let removable = self.library.path(key).is_some();
                IconEntry {
                    key: key.to_owned(),
                    label: self.library.label(key).unwrap_or(key).to_owned(),
                    builtin: !removable && instance_icons::KEYS.contains(&key),
                    removable,
                }
            })
            .collect();
        self.entries.sort_by_cached_key(|entry| {
            (entry.label != entry.key, entry.key.to_lowercase())
        });
    }
}

impl Dialog {
    fn nested_icon_picker(&mut self) -> Option<&mut Option<IconPickerDraft>> {
        match self {
            Self::New(form) => Some(&mut form.icon_picker),
            Self::Copy(form) => Some(&mut form.icon_picker),
            Self::Shortcut(_, form) => Some(&mut form.icon_picker),
            _ => None,
        }
    }

    fn is_picking_icon(&self) -> bool {
        match self {
            Self::New(form) => form.icon_picker.is_some(),
            Self::Copy(form) => form.icon_picker.is_some(),
            Self::Shortcut(_, form) => form.icon_picker.is_some(),
            Self::GroupIcon(..) | Self::InstanceIcon(..) => true,
            _ => false,
        }
    }

    fn cancel_nested_icon_picker(&mut self) -> bool {
        self.nested_icon_picker().is_some_and(|picker| picker.take().is_some())
    }
}

struct DemoNameDraft {
    name: String,
    allow_invalid: bool,
    focus: bool,
}

struct NotesDraft {
    saved: String,
    text: String,
    load_error: Option<String>,
}

impl NotesDraft {
    fn load(store: &Store, instance: &Instance) -> Self {
        match store.notes(instance) {
            Ok(text) => Self { saved: text.clone(), text, load_error: None },
            Err(error) => Self {
                saved: String::new(),
                text: String::new(),
                load_error: Some(format!("{error:#}")),
            },
        }
    }

    fn dirty(&self) -> bool {
        self.text != self.saved
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SettingPage {
    General,
    Language,
    Appearance,
    Minecraft,
    Java,
    Accounts,
    Services,
    Tools,
    Proxy,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum MinecraftSubTab {
    #[default]
    General,
    Tweaks,
    CustomCommands,
    EnvironmentVariables,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum JavaSubTab {
    #[default]
    General,
    Installations,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum EditPage {
    Log,
    Version,
    ManagedPack,
    Mods,
    ResourcePacks,
    ShaderPacks,
    Notes,
    Worlds,
    Servers,
    Screenshots,
    Settings,
    OtherLogs,
}


#[derive(Clone, Copy)]
enum SvgTone {
    Normal,
    Grayscale,
    Disabled,
}

pub(super) struct Artwork {
    pub(super) glyphs: HashMap<&'static str, TextureHandle>,
    base_glyphs: HashMap<&'static str, TextureHandle>,
    disabled_glyphs: HashMap<&'static str, TextureHandle>,
    base_disabled_glyphs: HashMap<&'static str, TextureHandle>,
    raster_icons: HashMap<(&'static str, u32), TextureHandle>,
    icon_theme: IconTheme,
    custom: HashMap<String, TextureHandle>,
    failed_custom: HashSet<String>,
    icons_folder: Option<PathBuf>,
    icon_library: Option<IconLibrary>,
}

impl Artwork {
    fn glyphs() -> &'static [(&'static str, &'static [u8])] {
        &[
            ("new", include_bytes!("../../assets/icons/new.svg")),
            (
                "viewfolder",
                include_bytes!("../../assets/icons/viewfolder.svg"),
            ),
            ("settings", include_bytes!("../../assets/icons/settings.svg")),
            ("help", include_bytes!("../../assets/icons/help.svg")),
            ("accounts", include_bytes!("../../assets/icons/accounts.svg")),
            ("news", include_bytes!("../../assets/icons/news.svg")),
            ("launch", include_bytes!("../../assets/icons/launch.svg")),
            ("about", include_bytes!("../../assets/icons/about.svg")),
            (
                "instance-settings",
                include_bytes!("../../assets/icons/instance-settings.svg"),
            ),
            ("tag", include_bytes!("../../assets/icons/tag.svg")),
            ("export", include_bytes!("../../assets/icons/export.svg")),
            ("copy", include_bytes!("../../assets/icons/copy.svg")),
            ("delete", include_bytes!("../../assets/icons/delete.svg")),
            ("log", include_bytes!("../../assets/icons/log.svg")),
            ("notes", include_bytes!("../../assets/icons/notes.svg")),
            (
                "screenshots",
                include_bytes!("../../assets/icons/screenshots.svg"),
            ),
            (
                "resourcepacks",
                include_bytes!("../../assets/icons/resourcepacks.svg"),
            ),
            (
                "shaderpacks",
                include_bytes!("../../assets/icons/shaderpacks.svg"),
            ),
            (
                "loadermods",
                include_bytes!("../../assets/icons/loadermods.svg"),
            ),
            ("worlds", include_bytes!("../../assets/icons/worlds.svg")),
            ("java", include_bytes!("../../assets/icons/java.svg")),
            (
                "appearance",
                include_bytes!("../../assets/icons/appearance.svg"),
            ),
            ("refresh", include_bytes!("../../assets/icons/refresh.svg")),
            ("shortcut", include_bytes!("../../assets/icons/shortcut.svg")),
            ("checkupdate", include_bytes!("../../assets/icons/checkupdate.svg")),
            ("rename", include_bytes!("../../assets/icons/rename.svg")),
            ("centralmods", include_bytes!("../../assets/icons/centralmods.svg")),
            ("minecraft", include_bytes!("../../assets/icons/minecraft.svg")),
            ("default", include_bytes!("../../assets/icons/prismlauncher.svg")),
            ("prismlauncher", include_bytes!("../../assets/icons/prismlauncher.svg")),
            ("grass", include_bytes!("../../assets/icons/grass.svg")),
            ("dirt", include_bytes!("../../assets/icons/dirt.svg")),
            ("stone", include_bytes!("../../assets/icons/stone.svg")),
            ("planks", include_bytes!("../../assets/icons/planks.svg")),
            ("brick", include_bytes!("../../assets/icons/brick.svg")),
            ("diamond", include_bytes!("../../assets/icons/diamond.svg")),
            ("gold", include_bytes!("../../assets/icons/gold.svg")),
            ("iron", include_bytes!("../../assets/icons/iron.svg")),
            ("creeper", include_bytes!("../../assets/icons/creeper.svg")),
            ("squarecreeper", include_bytes!("../../assets/icons/squarecreeper.svg")),
            ("tnt", include_bytes!("../../assets/icons/tnt.svg")),
            ("steve", include_bytes!("../../assets/icons/steve.svg")),
            ("herobrine", include_bytes!("../../assets/icons/herobrine.svg")),
            ("enderpearl", include_bytes!("../../assets/icons/enderpearl.svg")),
            ("enderman", include_bytes!("../../assets/icons/enderman.svg")),
            ("chicken", include_bytes!("../../assets/icons/chicken.svg")),
            ("bee", include_bytes!("../../assets/icons/bee.svg")),
            ("bee_legacy", include_bytes!("../../assets/icons/bee_legacy.svg")),
            ("fox", include_bytes!("../../assets/icons/fox.svg")),
            ("fox_legacy", include_bytes!("../../assets/icons/fox_legacy.svg")),
            ("skeleton", include_bytes!("../../assets/icons/skeleton.svg")),
            ("meat", include_bytes!("../../assets/icons/meat.svg")),
            ("gear", include_bytes!("../../assets/icons/gear.svg")),
            ("netherstar", include_bytes!("../../assets/icons/netherstar.svg")),
            ("magitech", include_bytes!("../../assets/icons/magitech.svg")),
            ("fabricmc", include_bytes!("../../assets/icons/fabricmc.svg")),
            ("quiltmc", include_bytes!("../../assets/icons/quiltmc.svg")),
            ("neoforged", include_bytes!("../../assets/icons/neoforged.svg")),
            ("modrinth", include_bytes!("../../assets/icons/modrinth.svg")),
            ("flame", include_bytes!("../../assets/icons/flame.svg")),
            ("ftb_logo", include_bytes!("../../assets/icons/ftb_logo.svg")),
            ("atlauncher", include_bytes!("../../assets/icons/atlauncher.svg")),
            ("technic", include_bytes!("../../assets/icons/technic.svg")),
            ("star", include_bytes!("../../assets/icons/star.svg")),
            ("cat", include_bytes!("../../assets/icons/cat.svg")),
            ("language", include_bytes!("../../assets/icons/language.svg")),
            ("externaltools", include_bytes!("../../assets/icons/externaltools.svg")),
            ("proxy", include_bytes!("../../assets/icons/proxy.svg")),
            ("status-bad", include_bytes!("../../assets/icons/status-bad.svg")),
            ("status-good", include_bytes!("../../assets/icons/status-good.svg")),
            ("status-yellow", include_bytes!("../../assets/icons/status-yellow.svg")),
            ("bug", include_bytes!("../../assets/icons/bug.svg")),
            ("server", include_bytes!("../../assets/icons/server.svg")),
            ("datapacks", include_bytes!("../../assets/icons/datapacks.svg")),
            ("discord", include_bytes!("../../assets/icons/discord.svg")),
            ("reddit-alien", include_bytes!("../../assets/icons/reddit-alien.svg")),
            ("matrix", include_bytes!("../../assets/icons/matrix.svg")),
        ]
    }

    fn new(ctx: &Context) -> Self {
        let mut glyphs: HashMap<&'static str, TextureHandle> = Self::glyphs()
            .iter()
            .filter_map(|&(name, bytes)| {
                Self::load_svg_toned(ctx, name, bytes, SvgTone::Normal).map(|icon| (name, icon))
            })
            .collect();
        let disabled_glyphs: HashMap<&'static str, TextureHandle> = Self::glyphs()
            .iter()
            .filter_map(|&(name, bytes)| {
                let disabled_name = format!("{name}-disabled");
                Self::load_svg_toned(ctx, &disabled_name, bytes, SvgTone::Disabled)
                    .map(|icon| (name, icon))
            })
            .collect();
        if let Some(disabled) = Self::load_svg_toned(
            ctx,
            "grass-disabled",
            include_bytes!("../../assets/icons/grass.svg"),
            SvgTone::Grayscale,
        ) {
            glyphs.insert("grass-disabled", disabled);
        }
        const PIXEL_GLYPHS: &[(&str, &[u8])] = &[
            ("cat", include_bytes!("../../assets/icons/cat.png")),
            ("noaccount", include_bytes!("../../assets/icon-themes/noaccount.png")),
            (
                "status-running",
                include_bytes!("../../assets/icon-themes/status-running.png"),
            ),
        ];
        for &(name, bytes) in PIXEL_GLYPHS {
            if let Ok(img) = image::load_from_memory(bytes) {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                glyphs.insert(name, ctx.load_texture(name, image, egui::TextureOptions::NEAREST));
            }
        }
        Self {
            base_glyphs: glyphs.clone(),
            base_disabled_glyphs: disabled_glyphs.clone(),
            disabled_glyphs,
            raster_icons: HashMap::new(),
            glyphs,
            icon_theme: IconTheme::default(),
            custom: HashMap::new(),
            failed_custom: HashSet::new(),
            icons_folder: None,
            icon_library: None,
        }
    }

    fn load_svg_toned(ctx: &Context, name: &str, bytes: &[u8], tone: SvgTone) -> Option<TextureHandle> {
        let mut pixmap = Self::rasterize_svg(bytes, 96)?;
        match tone {
            SvgTone::Normal => {}
            SvgTone::Grayscale => {
                for rgba in pixmap.data_mut().as_chunks_mut::<4>().0 {
                    let luminance =
                        (11 * u16::from(rgba[0]) + 16 * u16::from(rgba[1]) + 5 * u16::from(rgba[2])) / 32;
                    rgba[..3].fill(luminance as u8);
                }
            }
            SvgTone::Disabled => {
                // Match Qt QCommonStyle::generatedIconPixmap(QIcon::Disabled) grayscale curve
                // so dark-theme disabled icons stay pure neutral gray instead of tinted red/color.
                for rgba in pixmap.data_mut().as_chunks_mut::<4>().0 {
                    let luminance =
                        (11 * u16::from(rgba[0]) + 16 * u16::from(rgba[1]) + 5 * u16::from(rgba[2])) / 32;
                    let alpha = u16::from(rgba[3]);
                    let disabled_gray = ((luminance * 173 + 45 * alpha) / 255).min(alpha) as u8;
                    rgba[..3].fill(disabled_gray);
                }
            }
        }
        let image = egui::ColorImage::from_rgba_premultiplied([96, 96], pixmap.data());
        Some(ctx.load_texture(name, image, egui::TextureOptions::LINEAR))
    }

    fn rasterize_svg(bytes: &[u8], side: u32) -> Option<resvg::tiny_skia::Pixmap> {
        let tree = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()).ok()?;
        let size = tree.size();
        if size.width() <= 0.0 || size.height() <= 0.0 {
            return None;
        }
        let mut pixmap = resvg::tiny_skia::Pixmap::new(side, side)?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(side as f32 / size.width(), side as f32 / size.height()),
            &mut pixmap.as_mut(),
        );
        Some(pixmap)
    }

    fn set_icon_theme(&mut self, ctx: &Context, setting: &str) {
        let theme = IconTheme::from_setting(setting);
        if theme == self.icon_theme {
            return;
        }
        self.glyphs.clone_from(&self.base_glyphs);
        self.disabled_glyphs.clone_from(&self.base_disabled_glyphs);
        for (name, bytes) in theme.glyphs() {
            if let Some(texture) = Self::load_svg_toned(ctx, name, bytes, SvgTone::Normal) {
                self.glyphs.insert(name, texture);
            }
            let disabled_name = format!("{name}-disabled");
            if let Some(texture) = Self::load_svg_toned(ctx, &disabled_name, bytes, SvgTone::Disabled) {
                self.disabled_glyphs.insert(name, texture);
            }
        }
        self.icon_theme = theme;
        ctx.request_repaint();
    }

    fn glyph_for(&self, key: &str, enabled: bool) -> Option<&TextureHandle> {
        if !enabled {
            if let Some(disabled) = self.disabled_glyphs.get(key) {
                return Some(disabled);
            }
        }
        self.glyphs.get(key)
    }

    fn clear_custom_cache(&mut self) {
        self.custom.clear();
        self.failed_custom.clear();
        self.icon_library = None;
    }

    fn glyph(&self, ui: &mut Ui, name: &str, size: f32) {
        if let Some(icon) = self.glyphs.get(name) {
            ui.image((icon.id(), vec2(size, size)));
        }
    }

    fn instance_icon(&mut self, ui: &mut Ui, root: &Path, key: &str, size: f32) {
        let key = if key == "default" || key.is_empty() {
            "grass"
        } else {
            key
        };
        if !self.custom.contains_key(key) && !self.failed_custom.contains(key) {
            if self.custom.len() >= MAX_CUSTOM_ICONS
                && let Some(evicted) = self.custom.keys().next().cloned()
            {
                self.custom.remove(&evicted);
            }
            if self.failed_custom.len() >= MAX_CUSTOM_ICONS * 4 {
                self.failed_custom.clear();
            }

            let legacy_folder = root.join("icons");
            let folder = self.icons_folder.as_deref().unwrap_or(&legacy_folder);
            if self.icon_library.is_none() {
                self.icon_library = IconLibrary::read(folder.to_owned()).ok();
            }
            let path = self.icon_library.as_ref().and_then(|library| library.path(key)).map(Path::to_owned)
                .or_else(|| {
                    if folder == legacy_folder { None } else { custom_icons::find_icon(&legacy_folder, key) }
                });
            if let Some(rgba) = path.and_then(|path| custom_icons::load_image(&path).ok()) {
                let color = egui::ColorImage::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    rgba.as_raw(),
                );
                self.custom.insert(
                    key.to_owned(),
                    ui.ctx().load_texture(key, color, egui::TextureOptions::LINEAR),
                );
            } else {
                self.failed_custom.insert(key.to_owned());
            }
        }
        if let Some(icon) = self.custom.get(key) {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
            let source = icon.size_vec2();
            let image_rect = egui::Rect::from_center_size(rect.center(), source * (size / source.x.max(source.y)));
            ui.painter().image(
                icon.id(), image_rect,
                egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE,
            );
            return;
        }
        if self.paint_instance_bitmap(ui, key, size) {
            return;
        }
        if let Some(icon) = self.base_glyphs.get(key)
            .or_else(|| self.custom.get("grass"))
            .or_else(|| self.base_glyphs.get("grass"))
        {
            ui.image((icon.id(), vec2(size, size)));
        } else {
            let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
            draw_prism(ui, rect);
        }
    }

    fn paint_instance_bitmap(&mut self, ui: &mut Ui, key: &str, size: f32) -> bool {
        let dimension = (size * ui.ctx().pixels_per_point()).ceil() as u32;
        let Some((key, variant, bytes)) = instance_icons::bitmap(key, dimension) else { return false };
        let cache_key = (key, variant);
        if !self.raster_icons.contains_key(&cache_key) {
            let Ok(image) = image::load_from_memory(bytes) else { return false };
            let rgba = image.to_rgba8();
            let color = egui::ColorImage::from_rgba_unmultiplied(
                [rgba.width() as usize, rgba.height() as usize], rgba.as_raw(),
            );
            let texture = ui.ctx().load_texture(key, color, egui::TextureOptions::LINEAR);
            self.raster_icons.insert(cache_key, texture);
        }
        ui.image((self.raster_icons[&cache_key].id(), Vec2::splat(size)));
        true
    }
}

fn draw_prism(ui: &Ui, rect: egui::Rect) {
    let point = |x, y| rect.min + vec2(rect.width() * x, rect.height() * y);
    for (points, color) in [
        (
            [(0.50, 0.06), (0.93, 0.30), (0.50, 0.55), (0.07, 0.30)],
            Color32::from_rgb(114, 197, 232),
        ),
        (
            [(0.07, 0.30), (0.50, 0.55), (0.50, 0.95), (0.07, 0.70)],
            Color32::from_rgb(76, 121, 192),
        ),
        (
            [(0.50, 0.55), (0.93, 0.30), (0.93, 0.70), (0.50, 0.95)],
            Color32::from_rgb(124, 101, 186),
        ),
    ] {
        ui.painter().add(egui::Shape::convex_polygon(
            points.into_iter().map(|(x, y)| point(x, y)).collect(),
            color,
            Stroke::NONE,
        ));
    }
}

struct InlineRename {
    instance_id: String,
    text: String,
    focus: bool,
    scroll_to: bool,
    focus_seen: bool,
    selected_once: bool,
}

pub struct Launcher {
    store: Store,
    local_peer: Option<LocalPeer>,
    artwork: Artwork,
    #[cfg(target_os = "macos")]
    native_menu: Option<NativeMenu>,
    instances: Vec<Instance>,
    accounts: Vec<Account>,
    collapsed: HashSet<String>,
    group_icons: HashMap<String, String>,
    selected: Option<String>,
    preferences: Preferences,
    versions: Vec<Version>,
    versions_loading: bool,
    world_browser: WorldBrowser,
    world_join_support: HashMap<String, Request<bool>>,
    modpack_install: Option<PackInstall>,
    queued_imports: VecDeque<ArchiveInput>,
    pending_instance_editor: Option<String>,
    version_error: Option<String>,
    dialog: Option<Dialog>,
    inline_rename: Option<InlineRename>,
    flash: String,
    error: Option<String>,
    log: VecDeque<String>,
    log_sink: LogSink,
    launcher_cancel: Option<Arc<AtomicBool>>,
    instance_badges: HashMap<String, TileBadge>,
    selected_editor: Option<String>,
    instance_commands_draft: Option<InstanceCommandsDraft>,
    instance_java_draft: Option<InstanceJavaDraft>,
    instance_window_draft: Option<(String, bool, GameWindow)>,
    managed_pack: Option<ManagedPackEditor>,
    loader_picker: LoaderPicker,
    mods: ModBrowser,
    log_instance: Option<String>,
    editor_search: String,
    editor_selected_component: Option<usize>,
    editor_selected_item: Option<PathBuf>,
    editor_log_keep_updating: bool,
    editor_log_wrap_lines: bool,
    editor_log_color_lines: bool,
    editor_log_search: String,
    editor_show_mod_downloader: bool,
    editor_selected_log_file: Option<String>,
    editor_cached_other_log: Option<CachedLog>,
    io_cache: EditorIoCache,
    last_instance_dirty: Option<Instant>,
    selected_profiler: Option<String>,
    minecraft_subtab: MinecraftSubTab,
    java_subtab: JavaSubTab,
    selected_additional_inst_dir: Option<usize>,
    selected_env_var_idx: Option<usize>,
    selected_world_tool_idx: Option<usize>,
    settings_initial_pastebin: Option<String>,
    selected_account_idx: Option<usize>,
    offline_name_input: String,
    show_offline_account_input: bool,
    java_test_status: Option<String>,
    java_test_ok: bool,
    java_test_request: Option<u64>,
    java_discovery: JavaDiscovery,
    #[cfg(all(windows, target_arch = "x86_64"))]
    managed_java_install: ManagedJavaInstall,
    settings_backup: Option<Preferences>,
    new_instance_draft: Option<Box<NewForm>>,
    latest_news: Option<crate::news::NewsItem>,
    news_failed: bool,
    news_loading: bool,
    news_checked: bool,
    request_id: u64,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
}

impl Launcher {
    pub fn new(cc: &eframe::CreationContext<'_>, store: Store) -> Self {
        let launcher = Self::new_with_context(&cc.egui_ctx, store);
        #[cfg(target_os = "macos")]
        let launcher = Self {
            native_menu: NativeMenu::new(&cc.egui_ctx).ok(),
            ..launcher
        };
        launcher
    }

    fn new_with_context(ctx: &Context, store: Store) -> Self {
        let (tx, rx) = mpsc::channel();
        Self::configure_fonts(ctx);
        Self::configure_styles(ctx, "Windows 11");
        let mut launcher = Self {
            preferences: Preferences::default(),
            local_peer: None,
            artwork: Artwork::new(ctx),
            #[cfg(target_os = "macos")]
            native_menu: None,
            instances: Vec::new(),
            accounts: Vec::new(),
            collapsed: HashSet::new(),
            group_icons: HashMap::new(),
            selected: None,
            versions: Vec::new(),
            versions_loading: false,
            world_browser: WorldBrowser::default(),
            world_join_support: HashMap::new(),
            modpack_install: None,
            queued_imports: VecDeque::new(),
            pending_instance_editor: None,
            version_error: None,
            dialog: None,
            inline_rename: None,
            flash: String::new(),
            error: None,
            log: VecDeque::new(),
            log_sink: LogSink::default(),
            launcher_cancel: None,
            instance_badges: HashMap::new(),
            selected_editor: None,
            instance_commands_draft: None,
            instance_java_draft: None,
            instance_window_draft: None,
            managed_pack: None,
            loader_picker: LoaderPicker::default(),
            mods: ModBrowser::default(),
            log_instance: None,
            editor_search: String::new(),
            editor_selected_component: None,
            editor_selected_item: None,
            editor_log_keep_updating: true,
            editor_log_wrap_lines: false,
            editor_log_color_lines: true,
            editor_log_search: String::new(),
            editor_show_mod_downloader: false,
            editor_selected_log_file: None,
            editor_cached_other_log: None,
            io_cache: EditorIoCache::default(),
            last_instance_dirty: None,
            selected_profiler: None,
            minecraft_subtab: MinecraftSubTab::General,
            java_subtab: JavaSubTab::General,
            selected_additional_inst_dir: None,
            selected_env_var_idx: None,
            selected_world_tool_idx: None,
            settings_initial_pastebin: None,
            selected_account_idx: None,
            offline_name_input: String::new(),
            show_offline_account_input: false,
            java_test_status: None,
            java_test_ok: true,
            java_test_request: None,
            java_discovery: JavaDiscovery::default(),
            #[cfg(all(windows, target_arch = "x86_64"))]
            managed_java_install: ManagedJavaInstall::default(),
            settings_backup: None,
            new_instance_draft: None,
            latest_news: None,
            news_failed: false,
            news_loading: false,
            news_checked: false,
            request_id: 0,
            store,
            tx,
            rx,
        };
        match Preferences::read(&launcher.store.root) {
            Ok(mut preferences) => {
                preferences.sync_theme_name();
                launcher.preferences = preferences;
            }
            Err(error) => launcher.show_error(error),
        }
        launcher.apply_icons_folder();
        launcher.selected = (!launcher.preferences.last_instance.is_empty())
            .then(|| launcher.preferences.last_instance.clone());
        launcher.reload();
        launcher.load_accounts();
        launcher.apply_theme(ctx);
        launcher
    }

    fn configure_fonts(ctx: &Context) {
        let mut defs = egui::FontDefinitions::default();
        let fallback_fonts = load_system_cjk_fonts();
        let changed = !fallback_fonts.is_empty();
        for (name, data) in fallback_fonts {
            defs.font_data.insert(
                name.to_owned(),
                Arc::new(egui::FontData::from_owned(data)),
            );
            if let Some(family) = defs.families.get_mut(&egui::FontFamily::Proportional) {
                family.push(name.to_owned());
            }
            if let Some(family) = defs.families.get_mut(&egui::FontFamily::Monospace) {
                family.push(name.to_owned());
            }
        }
        #[cfg(windows)]
        let changed = add_windows_ui_fonts(&mut defs) || changed;
        if changed {
            ctx.set_fonts(defs);
        }
    }

    fn configure_styles(ctx: &Context, theme_name: &str) {
        let win11_palette = !theme_name.eq_ignore_ascii_case("Dark");
        ctx.all_styles_mut(|style| {
            let visuals = &mut style.visuals;
            let (chrome, canvas, text, selected, outline) = if visuals.dark_mode {
                if win11_palette {
                    (30, 25, 238, Color32::from_rgb(56, 149, 131), 44)
                } else {
                    (49, 34, 224, Color32::from_rgb(56, 149, 131), 60)
                }
            } else {
                (240, 255, 33, Color32::from_rgb(198, 222, 251), 197)
            };
            visuals.panel_fill = Color32::from_gray(chrome);
            visuals.window_fill = Color32::from_gray(chrome);
            visuals.extreme_bg_color = Color32::from_gray(canvas);
            visuals.widgets.noninteractive.fg_stroke.color = Color32::from_gray(text);
            visuals.widgets.inactive.fg_stroke.color = Color32::from_gray(text);
            visuals.widgets.noninteractive.bg_stroke.color = Color32::from_gray(outline);
            visuals.selection.bg_fill = selected;
            visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_gray(text));
            if visuals.dark_mode {
                if win11_palette {
                    visuals.widgets.inactive.bg_fill = Color32::from_rgb(45, 45, 45);
                    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);
                    visuals.widgets.inactive.bg_stroke =
                        Stroke::new(1.0_f32, Color32::from_rgb(57, 57, 57));
                    visuals.widgets.hovered.bg_fill = Color32::from_rgb(53, 53, 53);
                    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);
                    visuals.widgets.hovered.bg_stroke =
                        Stroke::new(1.0_f32, Color32::from_rgb(68, 68, 68));
                    visuals.widgets.active.bg_fill = Color32::from_rgb(45, 128, 112);
                    visuals.widgets.active.corner_radius = CornerRadius::same(4);
                } else {
                    visuals.widgets.inactive.bg_fill = Color32::from_rgb(54, 54, 54);
                    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);
                    visuals.widgets.inactive.bg_stroke =
                        Stroke::new(1.0_f32, Color32::from_rgb(68, 68, 68));
                    visuals.widgets.hovered.bg_fill = Color32::from_rgb(66, 66, 66);
                    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);
                    visuals.widgets.hovered.bg_stroke =
                        Stroke::new(1.0_f32, Color32::from_rgb(80, 80, 80));
                    visuals.widgets.active.bg_fill = Color32::from_rgb(45, 128, 112);
                    visuals.widgets.active.corner_radius = CornerRadius::same(4);
                }
            }
            style.spacing.item_spacing = vec2(7.0, 5.0);
        });
    }

    fn prism_highlight_colors(visuals: &egui::Visuals) -> (Color32, Color32) {
        if visuals.dark_mode {
            (Color32::from_rgb(150, 219, 89), Color32::BLACK)
        } else {
            (Color32::from_rgb(137, 207, 84), Color32::BLACK)
        }
    }

    fn prism_base_colors(visuals: &egui::Visuals) -> (Color32, Color32) {
        if visuals.dark_mode {
            (Color32::from_rgb(34, 34, 34), Color32::from_rgb(42, 42, 42))
        } else {
            (Color32::from_rgb(250, 250, 250), Color32::from_rgb(240, 240, 240))
        }
    }

    fn apply_theme(&mut self, ctx: &Context) {
        let (theme, window_theme) = match self.preferences.theme {
            Theme::System => (
                egui::ThemePreference::System,
                egui::SystemTheme::SystemDefault,
            ),
            Theme::Light => (egui::ThemePreference::Light, egui::SystemTheme::Light),
            Theme::Dark => (egui::ThemePreference::Dark, egui::SystemTheme::Dark),
        };
        Self::configure_styles(ctx, &self.preferences.theme_name);
        ctx.set_theme(theme);
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(window_theme));
        self.artwork.set_icon_theme(ctx, &self.preferences.icon_theme);
    }

    fn selected_instance(&self) -> Option<&Instance> {
        self.instances
            .iter()
            .find(|instance| Some(&instance.id) == self.selected.as_ref())
    }

    fn select(&mut self, id: String) {
        if self.selected.as_ref() != Some(&id) {
            self.selected = Some(id.clone());
            if self
                .inline_rename
                .as_ref()
                .is_some_and(|rename| rename.instance_id != id)
            {
                self.inline_rename = None;
            }
            if self.launcher_cancel.is_none() && self.modpack_install.is_none() && !self.mods.installing {
                self.flash.clear();
            }
        }
        if self.preferences.last_instance == id {
            return;
        }
        self.preferences.last_instance = id;
        if let Some(backup) = &mut self.settings_backup {
            backup.last_instance.clone_from(&self.preferences.last_instance);
            if let Err(error) = backup.write(&self.store.root) {
                self.show_error(error.context("Saving the selected instance"));
            }
        } else {
            // Selecting an instance happens on every click; writing and fsyncing the
            // settings file each time stalls the UI. Save shortly after the last change.
            self.last_instance_dirty = Some(Instant::now());
        }
    }

    /// Writes a pending "last instance" change once it has settled (or immediately when `force`).
    fn flush_pending_saves(&mut self, ctx: &Context, force: bool) {
        let Some(since) = self.last_instance_dirty else {
            return;
        };
        let remaining = SAVE_DEBOUNCE.saturating_sub(since.elapsed());
        if !force && !remaining.is_zero() {
            ctx.request_repaint_after(remaining);
            return;
        }
        self.last_instance_dirty = None;
        if let Some(backup) = &mut self.settings_backup {
            backup.last_instance.clone_from(&self.preferences.last_instance);
            if let Err(error) = backup.write(&self.store.root) {
                self.show_error(error.context("Saving the selected instance"));
            }
        } else {
            self.save_preferences();
        }
    }

    fn show_error(&mut self, error: anyhow::Error) {
        self.error = Some(format!("{error:#}"));
    }

    fn save_preferences(&mut self) {
        self.last_instance_dirty = None;
        if let Err(error) = self.preferences.write(&self.store.root) {
            self.show_error(error.context("Saving launcher settings"));
        }
    }

    fn apply_icons_folder(&mut self) {
        let folder = self.configured_folder(&self.preferences.icons_folder, "icons");
        if self.artwork.icons_folder.as_ref() != Some(&folder) {
            self.artwork.icons_folder = Some(folder);
            self.artwork.clear_custom_cache();
        }
    }

    fn reload(&mut self) {
        self.io_cache.invalidate();
        self.artwork.clear_custom_cache();
        match self.store.list_with_group_visibility() {
            Ok((mut instances, collapsed, icons)) => {
                let preferences = self.settings_backup.as_ref().unwrap_or(&self.preferences);
                match preferences.instance_sorting.as_str() {
                    "By last launched" => {
                        instances.sort_by_cached_key(|instance| {
                            let timestamp = fs::read_to_string(instance.path.join("instance.cfg"))
                                .ok()
                                .and_then(|contents| last_launch_time(&contents));
                            Reverse(timestamp)
                        });
                    }
                    "By total time played" => {
                        instances.sort_by_key(|instance| Reverse(instance.total_time_played));
                    }
                    _ => {}
                }
                if !self.instance_badges.is_empty() {
                    let current: HashSet<_> =
                        instances.iter().map(|instance| instance.id.as_str()).collect();
                    self.instance_badges
                        .retain(|id, _| current.contains(id.as_str()));
                }
                self.instances = instances;
                self.collapsed = collapsed;
                self.group_icons = icons;
                if self.selected_instance().is_none() {
                    self.selected = self.instances.first().map(|instance| instance.id.clone());
                }
            }
            Err(error) => self.show_error(error),
        }
    }

    fn load_accounts(&mut self) {
        match auth::accounts(&self.store.root) {
            Ok(mut accounts) => {
                let order: HashMap<_, _> = self
                    .preferences
                    .account_order
                    .iter()
                    .enumerate()
                    .map(|(idx, uuid)| (uuid.as_str(), idx))
                    .collect();
                accounts.sort_by_key(|account| order.get(account.uuid.as_str()).copied().unwrap_or(usize::MAX));
                self.selected_account_idx = self
                    .selected_account_idx
                    .and_then(|idx| self.accounts.get(idx))
                    .and_then(|selected| {
                        accounts.iter().position(|account| account.uuid == selected.uuid)
                    });
                self.accounts = accounts;
                if !self.preferences.active_account.is_empty()
                    && !self.accounts.iter().any(|account| {
                        account.uuid == self.preferences.active_account
                    })
                {
                    let uuid = self
                        .accounts
                        .first()
                        .map(|account| account.uuid.clone())
                        .unwrap_or_default();
                    self.set_active_account(uuid);
                }
            }
            Err(error) => self.show_error(error),
        }
    }

    fn set_active_account(&mut self, uuid: String) {
        self.preferences.active_account = uuid;
        self.save_account_preferences();
    }

    fn move_selected_account(&mut self, offset: isize) {
        let Some(index) = self.selected_account_idx else {
            return;
        };
        if let Some(next) = index.checked_add_signed(offset)
            && next < self.accounts.len()
        {
            self.accounts.swap(index, next);
            self.selected_account_idx = Some(next);
            self.preferences.account_order = self.accounts.iter().map(|account| account.uuid.clone()).collect();
            self.save_account_preferences();
        }
    }

    fn save_account_preferences(&mut self) {
        if let Some(backup) = &mut self.settings_backup {
            backup.active_account.clone_from(&self.preferences.active_account);
            backup.account_order.clone_from(&self.preferences.account_order);
            if let Err(error) = backup.write(&self.store.root) {
                self.show_error(error.context("Saving account preferences"));
            }
        } else {
            self.save_preferences();
        }
    }

    fn clear_editor_state(&mut self) {
        self.instance_commands_draft = None;
        self.instance_java_draft = None;
        self.instance_window_draft = None;
        self.selected_editor = None;
        self.managed_pack = None;
        self.loader_picker = LoaderPicker::default();
        self.mods = ModBrowser {
            installing: self.mods.installing,
            ..Default::default()
        };
        self.editor_search.clear();
        self.editor_selected_component = None;
        self.editor_selected_item = None;
        self.editor_show_mod_downloader = false;
        self.editor_selected_log_file = None;
        self.editor_cached_other_log = None;
        self.io_cache = EditorIoCache::default();
    }

    fn clear_settings_ui_state(&mut self) {
        self.show_offline_account_input = false;
        self.offline_name_input.clear();
        self.selected_additional_inst_dir = None;
        self.selected_env_var_idx = None;
        self.selected_world_tool_idx = None;
        self.settings_initial_pastebin = None;
        self.java_test_status = None;
        self.java_test_ok = true;
        self.java_test_request = None;
        self.java_discovery = JavaDiscovery::default();
        #[cfg(all(windows, target_arch = "x86_64"))]
        self.managed_java_install.close();
    }

    fn restore_settings_backup(&mut self, ctx: &Context) {
        if let Some(backup) = self.settings_backup.take() {
            self.preferences = backup;
            self.apply_theme(ctx);
        }
        self.clear_settings_ui_state();
    }

    fn resume_new_instance(&mut self) {
        if let Some(mut form) = self.new_instance_draft.take() {
            form.flame = self
                .curseforge_client()
                .map(FlameBrowser::new)
                .map_err(|error| format!("{error:#}"));
            self.dialog = Some(Dialog::New(*form));
        }
    }

    fn load_versions(&mut self, ctx: &Context) {
        if self.versions_loading {
            return;
        }
        self.versions_loading = true;
        self.version_error = None;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(Event::Versions(run_guarded(minecraft::versions)));
            ctx.request_repaint();
        });
    }

    fn next_request_id(&mut self) -> u64 {
        self.request_id = self.request_id.wrapping_add(1);
        self.request_id
    }

    fn load_loaders(&mut self, ctx: &Context, form: &mut NewForm) {
        form.available_loaders.clear();
        form.loader_version.clear();
        let Some(uid) = form.mod_loader.uid() else {
            form.loaders_loading = false;
            return;
        };
        let game_ver = form.version.trim().to_string();
        if game_ver.is_empty() {
            form.loaders_loading = false;
            return;
        }
        form.loaders_loading = true;
        let id = self.next_request_id();
        form.loader_request_id = id;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = run_guarded(|| minecraft::loader_version_details(uid, &game_ver));
            let _ = tx.send(Event::LoaderVersions(id, result));
            ctx.request_repaint();
        });
    }

    fn launch(&mut self, ctx: &Context, instance: Instance) {
        self.launch_with_target(ctx, instance, None, None);
    }

    fn launch_offline(&mut self, ctx: &Context, instance: Instance) {
        self.launch_with_mode(ctx, instance, None, None, None);
    }

    fn launch_demo(&mut self, instance: Instance) {
        if self.launcher_cancel.is_none() {
            self.dialog = Some(Dialog::Demo(instance, DemoNameDraft {
                name: "Player".into(), allow_invalid: false, focus: true,
            }));
        }
    }

    fn launch_with_target(
        &mut self,
        ctx: &Context,
        instance: Instance,
        target: Option<LaunchTarget>,
        profile: Option<&str>,
    ) {
        self.launch_with_mode(ctx, instance, target, profile, None);
    }

    fn launch_with_mode(
        &mut self,
        ctx: &Context,
        instance: Instance,
        target: Option<LaunchTarget>,
        profile: Option<&str>,
        demo_name: Option<String>,
    ) {
        if self.launcher_cancel.is_some() {
            return;
        }
        let account = self.accounts.iter().find(|account| match profile {
            Some(profile) => account.username == profile,
            None => account.uuid == self.preferences.active_account,
        });
        if let Some(profile) = profile
            && account.is_none()
            && demo_name.is_none()
        {
            self.show_error(anyhow::anyhow!("Account {profile} was not found."));
            return;
        }
        if account.is_none() && demo_name.is_none() {
            if self.shell_busy() {
                self.show_error(anyhow::anyhow!(
                    "Select a default account in Settings → Accounts before launching Minecraft."
                ));
                return;
            }
            self.settings_backup = Some(self.preferences.clone());
            self.dialog = Some(Dialog::Settings(SettingPage::Accounts));
            self.flash = if self.accounts.is_empty() {
                "Add an offline account to launch Minecraft.".into()
            } else {
                "Select a default account to launch Minecraft.".into()
            };
            return;
        }
        let (tx, ctx, root, uuid) = (
            self.tx.clone(),
            ctx.clone(),
            self.store.root.clone(),
            account.map(|account| account.uuid.clone()),
        );
        let preferences = self.settings_backup.as_ref().unwrap_or(&self.preferences);
        let mut settings = preferences.launch_settings();
        if preferences.autodetect_java {
            settings.java_search_root = Some(preferences.java_managed_directory(&root));
        }
        match instance.launch_overrides() {
            Ok(overrides) => {
                settings.apply_java_overrides(&overrides);
                settings.target = target.or(overrides.target);
                let window = overrides.window.unwrap_or_else(|| preferences.game_window());
                let bounds = ctx.input(|input| input.viewport().monitor_size);
                settings.window_maximized = window.maximized;
                settings.window_size = Some(match bounds {
                    Some(bounds) if window.maximized && bounds.x > 0.0 && bounds.y > 0.0 => {
                        (bounds.x.round() as u32, bounds.y.round() as u32)
                    }
                    _ => (window.width.clamp(1, 16_384), window.height.clamp(1, 16_384)),
                });
                if let Some(commands) = overrides.commands
                    && preferences.instance_commands_allow(&instance.id, &commands)
                {
                    settings.commands = commands;
                }
            }
            Err(error) => {
                self.show_error(error);
                return;
            }
        }
        settings.demo = demo_name.is_some();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.launcher_cancel = Some(cancelled.clone());
        self.instance_badges.remove(&instance.id);
        let profiler_msg = if let Some(p) = &self.selected_profiler {
            format!(" with {p}")
        } else {
            String::new()
        };
        self.flash = format!("Preparing {}{}…", instance.name, profiler_msg);
        self.log.clear();
        self.log_sink.clear();
        self.log_instance = Some(instance.id.clone());
        let sink = self.log_sink.clone();
        thread::spawn(move || {
            // `run_guarded` guarantees `Exited` is always sent, even if launching panics.
            // Without it the launcher would stay "running" forever and refuse new launches.
            let result = run_guarded(|| {
                let session = if let Some(name) = demo_name {
                    Ok(auth::demo_session(&name))
                } else {
                    auth::session(&root, uuid.as_deref().context("No account selected")?)
                };
                session.and_then(|session| {
                    minecraft::launch_with_game_state(
                        &root,
                        &instance,
                        &settings,
                        &session,
                        &cancelled,
                        |line| {
                            if sink.push(line) {
                                ctx.request_repaint_after(LOG_REPAINT_INTERVAL);
                            }
                        },
                        |state| {
                            let _ = tx.send(Event::GameProcess(instance.id.clone(), state));
                            ctx.request_repaint();
                        },
                    )
                })
            });
            let _ = tx.send(Event::Exited(instance.id, result));
            ctx.request_repaint();
        });
    }

    fn events(&mut self, ctx: &Context) {
        self.log_sink.drain_into(&mut self.log);
        for _ in 0..300 {
            let Ok(event) = self.rx.try_recv() else {
                return;
            };
            let new_form = match &mut self.dialog {
                Some(Dialog::New(form)) => Some(form),
                Some(Dialog::Settings(_)) => self.new_instance_draft.as_deref_mut(),
                _ => None,
            };
            match event {
                Event::WorldJoinSupport(version, id, result) => {
                    if let Some(request) = self.world_join_support.get_mut(&version) {
                        request.receive(id, result);
                    }
                }
                Event::Versions(result) => {
                    self.versions_loading = false;
                    match result {
                        Ok(versions) => {
                            if let Some(form) = new_form
                                && form.version.is_empty()
                                && let Some(first_release) = versions.iter().find(|v| v.kind == "release")
                            {
                                form.version.clone_from(&first_release.id);
                                if form.tab == NewInstanceTab::Custom && !form.name_customized {
                                    form.name.clone_from(&first_release.id);
                                }
                            }
                            self.versions = versions;
                        }
                        Err(error) => self.version_error = Some(format!("{error:#}")),
                    }
                }
                Event::LoaderVersions(id, result) => {
                    if let Some(form) = new_form
                        && form.loaders_loading
                        && form.loader_request_id == id
                    {
                        form.loaders_loading = false;
                        match result {
                            Ok(versions) => {
                                form.loader_version = versions
                                    .iter()
                                    .find(|v| v.recommended)
                                    .or_else(|| versions.first())
                                    .map(|v| v.version.clone())
                                    .unwrap_or_default();
                                form.available_loaders = versions;
                            }
                            Err(error) => self.show_error(error),
                        }
                    } else if matches!(self.dialog, Some(Dialog::Edit(..)))
                        && self.loader_picker.working
                        && self.loader_picker.request_id == id
                    {
                        self.loader_picker.working = false;
                        match result {
                            Ok(versions) => {
                                let version_ids: Vec<String> =
                                    versions.into_iter().map(|v| v.version).collect();
                                self.loader_picker.version =
                                    version_ids.first().cloned().unwrap_or_default();
                                self.loader_picker.available = version_ids;
                            }
                            Err(error) => self.show_error(error),
                        }
                    }
                }
                Event::ModResults(id, result) => {
                    if matches!(self.dialog, Some(Dialog::Edit(..)))
                        && self.mods.searching
                        && self.mods.request_id == id
                    {
                        self.mods.searching = false;
                        match result {
                            Ok(items) => self.mods.results = items,
                            Err(error) => self.show_error(error),
                        }
                    }
                }
                Event::ModpackBrowser(event) => {
                    if let Some(form) = new_form {
                        form.modrinth.receive(event, ctx, &self.tx);
                    }
                }
                Event::FlameBrowser(event) => {
                    if let Some(form) = new_form
                        && let Ok(browser) = &mut form.flame
                    {
                        browser.receive(event, ctx, &self.tx);
                    }
                }
                Event::AtlBrowser(event) => {
                    if let Some(form) = new_form {
                        form.atl.receive(event, ctx);
                    }
                }
                Event::AtlReview(event) => self.receive_atlauncher_review(event),
                Event::FlameResolved(result) => self.finish_curseforge_resolution(ctx, result),
                Event::FlameManualMatches(id, found) => self.receive_curseforge_matches(id, found),
                Event::FtbApp(event) => {
                    if let Some(form) = new_form {
                        form.ftb_app.receive(event, ctx);
                    }
                }
                Event::FtbBrowser(event) => {
                    if let Some(form) = new_form {
                        form.ftb.receive(event, ctx);
                    }
                }
                Event::LegacyFtbBrowser(event) => {
                    if let Some(form) = new_form {
                        form.ftb_legacy.apply_event(event);
                    }
                }
                Event::TechnicBrowser(event) => {
                    if let Some(form) = new_form {
                        form.technic.apply_event(event);
                    }
                }
                Event::ManagedPack(event) => {
                    if matches!(self.dialog, Some(Dialog::Edit(..)))
                        && let Some(editor) = &mut self.managed_pack
                    {
                        editor.receive(event);
                    }
                }
                Event::ModpackPrepared(result) => self.finish_archive_preparation(ctx, result),
                Event::ModpackInstalled(result) => self.finish_modpack_install(result),
                Event::PackExported(result) => self.finish_pack_export(result),
                Event::NewsLoaded(res) => {
                    self.news_loading = false;
                    match res {
                        Ok(item) => self.latest_news = item,
                        Err(_) => self.news_failed = true,
                    }
                    ctx.request_repaint();
                }
                Event::JavaTestFinished(id, ok, status) => {
                    if self.java_test_request == Some(id) {
                        self.java_test_request = None;
                        self.java_test_ok = ok;
                        self.java_test_status = Some(status);
                    } else if let Some(draft) = &mut self.instance_java_draft {
                        draft.receive_test(id, ok, status);
                    }
                }
                Event::JavaDiscovered(id, result) => self.java_discovery.finish(id, result),
                #[cfg(all(windows, target_arch = "x86_64"))]
                Event::ManagedJavaProgress(id, progress) => self.managed_java_install.progress(id, progress),
                #[cfg(all(windows, target_arch = "x86_64"))]
                Event::ManagedJavaFinished(id, result) => {
                    if self.managed_java_install.finish(id, result) {
                        self.java_discovery = JavaDiscovery::default();
                    }
                }
                Event::ModInstalled(result) => {
                    self.mods.installing = false;
                    match result {
                        Ok(name) => self.flash = format!("Installed {name}."),
                        Err(error) => self.show_error(error),
                    }
                }
                Event::Log(line) => {
                    if self.log_sink.push(line) {
                        self.log_sink.drain_into(&mut self.log);
                    }
                }
                Event::GameProcess(instance, state) => match state {
                    GameProcessState::Started => {
                        self.instance_badges.insert(instance, TileBadge::Running);
                    }
                    GameProcessState::Exited { success: true } => {
                        self.instance_badges.remove(&instance);
                    }
                    GameProcessState::Exited { success: false } => {
                        self.instance_badges.insert(instance, TileBadge::Crashed);
                    }
                },
                Event::Exited(instance, result) => {
                    if self.instance_badges.get(&instance) == Some(&TileBadge::Running) {
                        self.instance_badges.remove(&instance);
                    }
                    // Pick up the last lines written just before the game exited.
                    self.log_sink.drain_into(&mut self.log);
                    let cancelled = self
                        .launcher_cancel
                        .take()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed));
                    self.reload();
                    self.flash = if cancelled {
                        "Game stopped.".into()
                    } else {
                        "Game exited.".into()
                    };
                    if let Err(error) = result
                        && !cancelled
                    {
                        self.flash = "Launch failed.".into();
                        self.show_error(error);
                    }
                }
            }
        }
        ctx.request_repaint();
    }

    fn check_news(&mut self, ctx: &Context) {
        if self.news_checked || self.news_loading {
            return;
        }
        self.news_checked = true;
        self.news_failed = false;
        self.news_loading = true;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let res = run_guarded(|| {
                crate::news::NewsService::default()
                    .fetch_news()
                    .map(|items| items.into_iter().next())
            });
            let _ = tx.send(Event::NewsLoaded(res));
            ctx.request_repaint();
        });
    }

    /// Lists `name` inside the instance's game directory, reusing the result for `IO_CACHE_TTL`.
    ///
    /// The editor tabs redraw every frame; they used to re-read the directory and stat every
    /// file in it on each of those frames.
    fn folder_listing(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        name: &str,
    ) -> (PathBuf, Arc<Vec<FolderEntry>>) {
        // Keep the listing live without needing user input.
        ctx.request_repaint_after(IO_CACHE_TTL);
        if let Some(cached) = self.io_cache.listings.get(name)
            && cached.instance == instance.path
            && cached.at.elapsed() < IO_CACHE_TTL
        {
            return (cached.path.clone(), Arc::clone(&cached.entries));
        }
        let path = instance_folder(instance, name)
            .unwrap_or_else(|_| instance.path.join(format!(".minecraft/{name}")));
        let entries = Arc::new(folder_file_entries(&path).unwrap_or_default());
        if self.io_cache.listings.len() > 8 {
            self.io_cache.listings.clear();
        }
        self.io_cache.listings.insert(
            name.to_owned(),
            FolderListing {
                instance: instance.path.clone(),
                path: path.clone(),
                entries: Arc::clone(&entries),
                at: Instant::now(),
            },
        );
        (path, entries)
    }

    fn cached_components(&mut self, instance: &Instance) -> Vec<(String, String)> {
        if let Some(cached) = &self.io_cache.components
            && cached.instance == instance.path
            && cached.at.elapsed() < IO_CACHE_TTL
        {
            return cached.value.clone();
        }
        let value = components(instance).unwrap_or_default();
        self.io_cache.components = Some(CachedComponents {
            instance: instance.path.clone(),
            at: Instant::now(),
            value: value.clone(),
        });
        value
    }

    /// `(has an installable loader, Fabric/Quilt loader name)` read from `mmc-pack.json`.
    fn cached_loader_info(&mut self, instance: &Instance) -> LoaderInfo {
        if let Some(cached) = &self.io_cache.loader
            && cached.instance == instance.path
            && cached.at.elapsed() < IO_CACHE_TTL
        {
            return cached.value.clone();
        }
        let value = has_installed_loader(instance)
            .and_then(|has_loader| installed_loader(instance).map(|loader| (has_loader, loader)))
            .map_err(|error| format!("{error:#}"));
        self.io_cache.loader = Some(CachedLoader {
            instance: instance.path.clone(),
            at: Instant::now(),
            value: value.clone(),
        });
        value
    }

    /// Deletes the file selected in the editor and reports failures instead of ignoring them.
    fn remove_selected_item(&mut self) {
        let Some(target) = self.editor_selected_item.take() else {
            return;
        };
        match fs::remove_file(&target) {
            Ok(()) => self.io_cache.invalidate(),
            Err(error) => {
                let context = format!("Removing {}", target.display());
                self.editor_selected_item = Some(target);
                self.show_error(anyhow::Error::from(error).context(context));
            }
        }
    }

    /// Loads the tail of the selected log and re-reads it when it changes while "Keep updating" is on.
    fn refresh_other_log(&mut self, ctx: &Context, path: &Path) {
        let mut reload = false;
        match &mut self.editor_cached_other_log {
            Some(cached) if cached.path.as_path() == path => {
                if self.editor_log_keep_updating {
                    ctx.request_repaint_after(IO_CACHE_TTL);
                    if cached.checked.elapsed() >= IO_CACHE_TTL {
                        cached.checked = Instant::now();
                        reload = file_stamp(path) != cached.stamp;
                    }
                }
            }
            _ => reload = true,
        }
        if reload {
            self.editor_cached_other_log = Some(CachedLog::load(path));
        }
    }

    fn open(&mut self, path: &Path) {
        if let Err(error) = open_path(path) {
            self.show_error(error);
        }
    }

    fn open_subfolder(&mut self, name: &str) {
        let folder = self.store.root.join(name);
        if let Err(error) = fs::create_dir_all(&folder) {
            self.show_error(error.into());
        } else {
            self.open(&folder);
        }
    }

    fn configured_folder(&self, configured: &str, fallback: &str) -> PathBuf {
        let trimmed = configured.trim();
        self.store.root.join(if trimmed.is_empty() { fallback } else { trimmed })
    }

    fn instance_template_directory(&self) -> Option<PathBuf> {
        let path = self.preferences.template_folder.trim();
        (!path.is_empty()).then(|| self.store.root.join(path))
    }

    fn open_configured_folder(&mut self, configured: &str, fallback: &str) {
        let target = self.configured_folder(configured, fallback);
        if let Err(error) = fs::create_dir_all(&target) {
            self.show_error(error.into());
        } else {
            self.open(&target);
        }
    }

    fn act(&mut self, ctx: &Context, action: Action) {
        match action {
            Action::New => {
                let group = self.preferences.last_new_instance_group.clone();
                self.open_new_instance(ctx, group);
            }
            Action::Settings => {
                self.settings_backup = Some(self.preferences.clone());
                self.dialog = Some(Dialog::Settings(SettingPage::General));
            }
            Action::Accounts => {
                self.settings_backup = Some(self.preferences.clone());
                self.dialog = Some(Dialog::Settings(SettingPage::Accounts));
            }
            Action::Restore => match self.store.restore_last_deleted() {
                Ok(instance) => {
                    self.reload();
                    self.select(instance.id);
                    self.flash = format!("Restored {}.", instance.name);
                }
                Err(error) => self.show_error(error),
            },
            Action::Kill => {
                if let Some(cancelled) = &self.launcher_cancel {
                    cancelled.store(true, Ordering::Relaxed);
                    self.flash = "Stopping Minecraft…".into();
                }
            }
            action => {
                let Some(instance) = self.selected_instance().cloned() else {
                    return;
                };
                match action {
                    Action::Launch => self.launch(ctx, instance),
                    Action::Edit => {
                        self.selected_editor = Some(instance.id.clone());
                        self.managed_pack = match ManagedPackEditor::open(&instance) {
                            Ok(editor) => editor,
                            Err(error) => {
                                self.show_error(error.context("Read managed pack metadata"));
                                None
                            }
                        };
                        self.loader_picker = LoaderPicker::default();
                        self.mods = ModBrowser {
                            installing: self.mods.installing,
                            ..Default::default()
                        };
                        let notes = NotesDraft::load(&self.store, &instance);
                        self.dialog = Some(Dialog::Edit(instance, EditPage::Log, notes));
                    }
                    Action::Rename => {
                        if let Some(rename) = &mut self.inline_rename
                            && rename.instance_id == instance.id
                        {
                            rename.focus = true;
                            rename.scroll_to = true;
                            rename.focus_seen = false;
                        } else {
                            self.inline_rename = Some(InlineRename {
                                instance_id: instance.id,
                                text: instance.name,
                                focus: true,
                                scroll_to: true,
                                focus_seen: false,
                                selected_once: false,
                            });
                        }
                    }
                    Action::Group => {
                        self.dialog =
                            Some(Dialog::Text(action, instance.clone(), instance.group, true));
                    }
                    Action::Icon => {
                        if let Some(picker) = self.open_icon_picker(&instance.icon) {
                            self.dialog = Some(Dialog::InstanceIcon(instance, picker));
                        }
                    }
                    Action::Folder => self.open(&instance.path),
                    Action::Copy => {
                        self.dialog = Some(Dialog::Copy(CopyForm::new(instance)));
                    }
                    Action::Delete => self.dialog = Some(Dialog::Delete(instance)),
                    Action::Shortcut => {
                        let destinations = [
                            ShortcutDestination::Desktop,
                            ShortcutDestination::Applications,
                        ]
                        .into_iter()
                        .filter(|&destination| destination.folder().is_some())
                        .chain([ShortcutDestination::Other])
                        .collect();
                        let default = self.accounts.iter()
                            .position(|account| account.uuid == self.preferences.active_account);
                        let mut form = ShortcutDraft::new(instance.icon.clone(), destinations, default);
                        if let Ok(game) = instance.checked_game_dir() {
                            form.scan_worlds(ctx, game);
                        }
                        self.dialog = Some(Dialog::Shortcut(instance, form));
                    }
                    Action::Export => {
                        self.dialog = Some(Dialog::Export(PackExportForm::new(instance)));
                    }
                    _ => {}
                }
            }
        }
    }

    fn menu_bar(&mut self, ui: &mut Ui) {
        egui::menu::bar(ui, |ui| {
            ui.menu_button("File", |ui| {
                self.action_item(ui, "Add Instance...", Action::New);
                ui.separator();
                let can_launch = self.enabled(Action::Launch);
                ui.add_enabled_ui(can_launch, |ui| {
                    if let Some(instance) = self.selected_instance().cloned() {
                        let resp = ui.menu_button("", |ui| {
                            self.launch_menu(ui, instance);
                        });
                        self.paint_submenu_label(ui, resp.response.rect, Some("launch"), None, "Launch");
                    } else {
                        self.action_item(ui, "Launch", Action::Launch);
                    }
                });
                self.action_item(ui, "Kill", Action::Kill);
                ui.separator();
                self.action_item(ui, "Edit...", Action::Edit);
                self.action_item(ui, "Rename", Action::Rename);
                self.action_item(ui, "Change Icon...", Action::Icon);
                self.action_item(ui, "Change Group...", Action::Group);
                self.action_item(ui, "Folder", Action::Folder);
                let can_export = self.enabled(Action::Export);
                ui.add_enabled_ui(can_export, |ui| {
                    if let Some(instance) = self.selected_instance().cloned() {
                        let resp = ui.menu_button("", |ui| {
                            self.export_menu(ui, instance);
                        });
                        self.paint_submenu_label(ui, resp.response.rect, Some("export"), None, "Export...");
                    } else {
                        self.action_item(ui, "Export...", Action::Export);
                    }
                });
                self.action_item(ui, "Copy...", Action::Copy);
                self.action_item(ui, "Delete", Action::Delete);
                self.action_item(ui, "Create Shortcut", Action::Shortcut);
                ui.separator();
                self.action_item(ui, "Settings...", Action::Settings);
                if ui.button("Close Window").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                self.action_item(ui, "Undo Last Instance Deletion", Action::Restore)
            });
            ui.menu_button("View", |ui| {
                if ui.button("Show Launcher Toolbar").clicked() {
                    self.preferences.show_menu_bar = false;
                    self.save_preferences();
                    ui.close_menu();
                }
                ui.menu_button("Theme", |ui| {
                    for (name, theme) in [
                        ("System", Theme::System),
                        ("Light", Theme::Light),
                        ("Dark", Theme::Dark),
                    ] {
                        if ui
                            .selectable_value(&mut self.preferences.theme, theme, name)
                            .changed()
                        {
                            self.preferences.sync_theme_name();
                            self.apply_theme(ui.ctx());
                            self.save_preferences();
                            ui.close_menu();
                        }
                    }
                });
                ui.separator();
                if self.menu_check_item(ui, "News Toolbar", self.preferences.show_news_toolbar).clicked() {
                    self.preferences.show_news_toolbar = !self.preferences.show_news_toolbar;
                    self.save_preferences();
                    ui.close_menu();
                }
                if self.menu_check_item(ui, "Instance Toolbar", !self.preferences.hide_instance_toolbar).clicked() {
                    self.preferences.hide_instance_toolbar = !self.preferences.hide_instance_toolbar;
                    self.save_preferences();
                    ui.close_menu();
                }
                if self.menu_check_item(ui, "Status Bar", !self.preferences.hide_status).clicked() {
                    self.preferences.hide_status = !self.preferences.hide_status;
                    self.save_preferences();
                    ui.close_menu();
                }
                if self.menu_check_item(ui, "Lock Toolbars", self.preferences.lock_toolbars).clicked() {
                    self.preferences.lock_toolbars = !self.preferences.lock_toolbars;
                    self.save_preferences();
                    ui.close_menu();
                }
            });
            ui.menu_button("Folders", |ui| self.folder_menu(ui));
            ui.menu_button("Accounts", |ui| self.account_menu(ui));
            ui.menu_button("Help", |ui| self.help_menu(ui));
        });
    }

    fn action_item(&mut self, ui: &mut Ui, label: &str, action: Action) {
        self.action_item_with_icon_override(ui, label, action, None);
    }

    fn action_item_with_icon_override(
        &mut self,
        ui: &mut Ui,
        label: &str,
        action: Action,
        icon_override: Option<egui::TextureId>,
    ) {
        let enabled = self.enabled(action);
        let width = ui.available_width().max(160.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
        if enabled && resp.hovered() {
            ui.painter().rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
        }
        let icon_rect = egui::Rect::from_min_size(
            pos2(rect.left() + 6.0, rect.center().y - 8.0),
            vec2(16.0, 16.0),
        );
        let tint = if enabled { Color32::WHITE } else { Color32::from_white_alpha(100) };
        if let Some(tex_id) = icon_override {
            ui.painter().image(
                tex_id,
                icon_rect,
                egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                tint,
            );
        } else {
            let icon_key = match action {
                Action::New => Some("new"),
                Action::Launch => Some("launch"),
                Action::Kill => Some("status-bad"),
                Action::Edit => Some("instance-settings"),
                Action::Rename => Some("rename"),
                Action::Icon => Some("instance-settings"),
                Action::Group => Some("tag"),
                Action::Folder => Some("viewfolder"),
                Action::Export => Some("export"),
                Action::Copy => Some("copy"),
                Action::Delete => Some("delete"),
                Action::Shortcut => Some("shortcut"),
                Action::Settings => Some("settings"),
                Action::Restore => Some("refresh"),
                _ => None,
            };
            if let Some(key) = icon_key
                && let Some(tex) = self.artwork.glyphs.get(key)
            {
                ui.painter().image(
                    tex.id(),
                    icon_rect,
                    egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                    tint,
                );
            }
        }
        let text_color = if !enabled {
            ui.visuals().widgets.noninteractive.fg_stroke.color
        } else if resp.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        let text_x = rect.left() + 28.0;
        ui.painter().text(
            pos2(text_x, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.0),
            text_color,
        );
        if enabled && resp.clicked() {
            self.act(ui.ctx(), action);
            ui.close_menu();
        }
    }

    fn paint_submenu_label(
        &self,
        ui: &mut Ui,
        rect: egui::Rect,
        icon_key: Option<&str>,
        icon_override: Option<egui::TextureId>,
        label: &str,
    ) {
        let enabled = ui.is_enabled();

        let icon_rect = egui::Rect::from_min_size(
            pos2(rect.left() + 10.0, rect.center().y - 8.0),
            vec2(16.0, 16.0),
        );
        let tint = if enabled { Color32::WHITE } else { Color32::from_white_alpha(100) };
        if let Some(tex_id) = icon_override {
            ui.painter().image(
                tex_id,
                icon_rect,
                egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                tint,
            );
        } else if let Some(key) = icon_key
            && let Some(tex) = self.artwork.glyphs.get(key)
        {
            ui.painter().image(
                tex.id(),
                icon_rect,
                egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                tint,
            );
        }

        let text_color = if !enabled {
            ui.visuals().widgets.noninteractive.fg_stroke.color
        } else if ui.rect_contains_pointer(rect) {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        let text_x = rect.left() + 32.0;
        ui.painter().text(
            pos2(text_x, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.0),
            text_color,
        );
    }

    fn shell_busy(&self) -> bool {
        self.dialog.is_some() || self.error.is_some() || self.modpack_install.is_some()
    }

    fn disable_shell_input(&self, ui: &mut Ui) {
        if self.shell_busy() {
            ui.disable();
        }
    }

    fn enabled(&self, action: Action) -> bool {
        if self.shell_busy() {
            return false;
        }
        match action {
            Action::New | Action::Settings | Action::Accounts | Action::Restore => true,
            Action::Kill => self.launcher_cancel.is_some(),
            Action::Launch => {
                self.selected_instance().is_some() && self.launcher_cancel.is_none()
            }
            Action::Delete => {
                self.selected_instance().is_some() && self.launcher_cancel.is_none()
                    && !self.mods.installing
            }
            _ => self.selected_instance().is_some(),
        }
    }

    fn menu_action(&mut self, ui: &mut Ui, icon_key: Option<&str>, label: &str) -> Response {
        let enabled = ui.is_enabled();
        let font = FontId::proportional(12.5);
        let text_w = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x;
        let width = ui.available_width().max((29.0 + text_w + 13.0).ceil());
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
        if enabled && resp.hovered() {
            ui.painter().rect_filled(rect, 2.0, ui.visuals().widgets.hovered.bg_fill);
        }
        let tint = if enabled {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(100)
        };
        if let Some(key) = icon_key {
            let icon_rect = egui::Rect::from_min_size(
                pos2(rect.left() + 8.0, rect.center().y - 8.0),
                vec2(16.0, 16.0),
            );
            if let Some(tex) = self.artwork.glyphs.get(key) {
                ui.painter().image(
                    tex.id(),
                    icon_rect,
                    egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                    tint,
                );
            }
        }
        let text_color = if !enabled {
            ui.visuals().weak_text_color()
        } else if resp.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        let text_x = rect.left() + 29.0;
        ui.painter().text(
            pos2(text_x, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            text_color,
        );
        resp
    }

    fn menu_check_item(&self, ui: &mut Ui, label: &str, checked: bool) -> Response {
        let width = 136.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 20.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
        }
        let text_color = if resp.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        if checked {
            let p1 = pos2(rect.left() + 6.0, rect.center().y);
            let p2 = pos2(rect.left() + 9.0, rect.center().y + 3.0);
            let p3 = pos2(rect.left() + 14.0, rect.center().y - 3.0);
            ui.painter().line_segment([p1, p2], Stroke::new(1.3_f32, text_color));
            ui.painter().line_segment([p2, p3], Stroke::new(1.3_f32, text_color));
        }
        ui.painter().text(
            pos2(rect.left() + 20.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.0),
            text_color,
        );
        resp
    }

    fn folder_item(&mut self, ui: &mut Ui, icon_key: &str, label: &str) -> Response {
        self.menu_action(ui, Some(icon_key), label)
    }

    fn folder_menu(&mut self, ui: &mut Ui) {
        let width = compact_menu_width(
            ui,
            &[
                "Launcher Root",
                "Launcher Logs",
                "Instances",
                "Templates",
                "Instance Icons",
                "Central Mods",
                "Skins",
                "Java",
                "Widget Themes",
                "Icon Themes",
            ],
        );
        ui.set_width(width);
        ui.set_max_width(width);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        if self.folder_item(ui, "viewfolder", "Launcher Root").clicked() {
            self.open(&self.store.root.clone());
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Launcher Logs").clicked() {
            self.open_subfolder("logs");
            ui.close_menu();
        }
        menu_separator(ui);
        if self.folder_item(ui, "viewfolder", "Instances").clicked() {
            if let Err(error) = open_path(self.store.instances_dir()) {
                self.show_error(error);
            }
            ui.close_menu();
        }
        let template = self.instance_template_directory();
        if ui.add_enabled_ui(template.is_some(), |ui| {
            self.folder_item(ui, "viewfolder", "Templates").clicked()
        }).inner && let Some(directory) = template {
            if let Err(error) = fs::create_dir_all(&directory) {
                self.show_error(error.into());
            } else {
                self.open(&directory);
            }
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Instance Icons").clicked() {
            let folder = self.preferences.icons_folder.clone();
            self.open_configured_folder(&folder, "icons");
            ui.close_menu();
        }
        if self.folder_item(ui, "centralmods", "Central Mods").clicked() {
            let folder = self.preferences.mods_folder.clone();
            self.open_configured_folder(&folder, "mods");
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Skins").clicked() {
            let folder = self.preferences.skins_folder.clone();
            self.open_configured_folder(&folder, "skins");
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Java").clicked() {
            let folder = self.preferences.auto_java_folder.clone();
            self.open_configured_folder(&folder, "java");
            ui.close_menu();
        }
        menu_separator(ui);
        if self.folder_item(ui, "viewfolder", "Widget Themes").clicked() {
            self.open_subfolder("themes");
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Icon Themes").clicked() {
            self.open_subfolder("iconthemes");
            ui.close_menu();
        }
    }

    fn menu_item_with_shortcut(
        &self,
        ui: &mut Ui,
        checked: bool,
        label: &str,
        shortcut: &str,
    ) -> Response {
        let width = ui.available_width().max(220.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.bg_fill);
        }
        let text_color = if resp.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        if checked {
            let p1 = pos2(rect.left() + 8.0, rect.center().y);
            let p2 = pos2(rect.left() + 11.5, rect.center().y + 3.5);
            let p3 = pos2(rect.left() + 17.0, rect.center().y - 3.5);
            ui.painter().line_segment([p1, p2], Stroke::new(1.4_f32, text_color));
            ui.painter().line_segment([p2, p3], Stroke::new(1.4_f32, text_color));
        }
        ui.painter().text(
            pos2(rect.left() + 24.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.0),
            text_color,
        );
        if !shortcut.is_empty() {
            ui.painter().text(
                pos2(rect.right() - 10.0, rect.center().y),
                Align2::RIGHT_CENTER,
                shortcut,
                FontId::proportional(12.0),
                ui.visuals().weak_text_color(),
            );
        }
        resp
    }

    fn account_menu_item(
        &mut self,
        ui: &mut Ui,
        icon_key: Option<&str>,
        checked: bool,
        label: &str,
        shortcut: &str,
    ) -> Response {
        let width = 210.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
        }
        let text_color = if resp.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        if checked {
            let p1 = pos2(rect.left() + 6.0, rect.center().y);
            let p2 = pos2(rect.left() + 9.0, rect.center().y + 3.0);
            let p3 = pos2(rect.left() + 14.0, rect.center().y - 3.0);
            ui.painter().line_segment([p1, p2], Stroke::new(1.3_f32, text_color));
            ui.painter().line_segment([p2, p3], Stroke::new(1.3_f32, text_color));
        }
        if let Some(key) = icon_key
            && let Some(tex) = self.artwork.glyphs.get(key) {
                let icon_rect = egui::Rect::from_min_size(
                    pos2(rect.left() + 18.0, rect.center().y - 8.0),
                    vec2(16.0, 16.0),
                );
                ui.painter().image(
                    tex.id(),
                    icon_rect,
                    egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        ui.painter().text(
            pos2(rect.left() + 38.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.0),
            text_color,
        );
        if !shortcut.is_empty() {
            ui.painter().text(
                pos2(rect.right() - 8.0, rect.center().y),
                Align2::RIGHT_CENTER,
                shortcut,
                FontId::proportional(12.0),
                ui.visuals().weak_text_color(),
            );
        }
        resp
    }

    fn account_menu(&mut self, ui: &mut Ui) {
        ui.set_width(210.0);
        ui.set_max_width(210.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 1.0);
        let mut changed_account = None;
        let active = self.preferences.active_account.clone();

        let accounts: Vec<(String, String)> = self
            .accounts
            .iter()
            .map(|a| (a.uuid.clone(), a.username.clone()))
            .collect();

        for (idx, (uuid, username)) in accounts.into_iter().enumerate() {
            let is_active = active == uuid;
            let shortcut = format!("Ctrl+{}", idx + 1);
            let resp = self.account_menu_item(
                ui,
                Some("steve"),
                is_active,
                &username,
                &shortcut,
            );
            if resp.clicked() {
                changed_account = Some(uuid);
                ui.close_menu();
            }
        }

        let is_no_default = active.is_empty();
        let resp = self.account_menu_item(
            ui,
            Some("steve"),
            is_no_default,
            "No Default Account",
            "Ctrl+0",
        );
        if resp.clicked() {
            changed_account = Some(String::new());
            ui.close_menu();
        }

        if let Some(uuid) = changed_account {
            self.set_active_account(uuid);
        }

        menu_separator(ui);

        let resp = self.account_menu_item(
            ui,
            Some("accounts"),
            false,
            "Manage Accounts...",
            "",
        );
        if resp.clicked() {
            self.act(ui.ctx(), Action::Accounts);
            ui.close_menu();
        }
    }

    fn help_menu(&mut self, ui: &mut Ui) {
        let width = compact_menu_width(
            ui,
            &[
                "Check for Updates…",
                "Clear Metadata Cache",
                "Report a Bug or Suggest a Feature",
                "View logs",
                "Matrix Space",
                "Discord Guild",
                "Reddit",
                "More News...",
                "Prism Launcher Wiki",
                "About Prism Launcher",
            ],
        );
        ui.set_width(width);
        ui.set_max_width(width);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        if self.menu_action(ui, Some("checkupdate"), "Check for Updates…").clicked() {
            self.show_update_status();
            ui.close_menu();
        }
        if self.menu_action(ui, Some("refresh"), "Clear Metadata Cache").clicked() {
            if self.launcher_cancel.is_some() {
                self.show_error(anyhow::anyhow!(
                    "Wait for Minecraft to finish before clearing the metadata cache."
                ));
                ui.close_menu();
                return;
            }
            let meta_dir = self.store.root.join("meta");
            match fs::remove_dir_all(&meta_dir) {
                Ok(()) => self.flash = "Metadata cache cleared.".into(),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    self.flash = "Metadata cache is already clear.".into();
                }
                Err(error) => self.show_error(
                    anyhow::Error::from(error).context("Clearing the metadata cache"),
                ),
            }
            ui.close_menu();
        }
        if self.menu_action(ui, Some("bug"), "Report a Bug or Suggest a Feature").clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab("https://github.com/PrismLauncher/PrismLauncher/issues"));
            ui.close_menu();
        }
        if self.menu_action(ui, Some("log"), "View logs").clicked() {
            self.open_subfolder("logs");
            ui.close_menu();
        }
        menu_separator(ui);
        if self.menu_action(ui, Some("matrix"), "Matrix Space").clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab("https://matrix.to/#/#prismlauncher:matrix.org"));
            ui.close_menu();
        }
        if self.menu_action(ui, Some("discord"), "Discord Guild").clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab("https://discord.gg/prismlauncher"));
            ui.close_menu();
        }
        if self.menu_action(ui, Some("reddit-alien"), "Reddit").clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab("https://www.reddit.com/r/PrismLauncher"));
            ui.close_menu();
        }
        menu_separator(ui);
        if self.menu_action(ui, Some("news"), "More News...").clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(NEWS));
            ui.close_menu();
        }
        if self.menu_action(ui, Some("help"), "Prism Launcher Wiki").clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(WIKI));
            ui.close_menu();
        }
        menu_separator(ui);
        if self.menu_action(ui, Some("about"), "About Prism Launcher").clicked() {
            self.dialog = Some(Dialog::About(AboutTab::About));
            ui.close_menu();
        }
    }

    fn show_update_status(&mut self) {
        self.show_error(anyhow::anyhow!(
            "Update status is unavailable for this build. Installed version: {}.",
            env!("CARGO_PKG_VERSION")
        ));
    }

    fn toolbar_context_menu(&mut self, ui: &mut Ui) {
        ui.set_width(136.0);
        ui.set_max_width(136.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 1.0);
        ui.spacing_mut().button_padding = vec2(2.0, 1.0);
        let mut changed = false;

        let news_resp = self.menu_check_item(ui, "News Toolbar", self.preferences.show_news_toolbar);
        if news_resp.clicked() {
            self.preferences.show_news_toolbar = !self.preferences.show_news_toolbar;
            changed = true;
            ui.close_menu();
        }

        let instance_resp = self.menu_check_item(ui, "Instance Toolbar", !self.preferences.hide_instance_toolbar);
        if instance_resp.clicked() {
            self.preferences.hide_instance_toolbar = !self.preferences.hide_instance_toolbar;
            changed = true;
            ui.close_menu();
        }

        let status_resp = self.menu_check_item(ui, "Status Bar", !self.preferences.hide_status);
        if status_resp.clicked() {
            self.preferences.hide_status = !self.preferences.hide_status;
            changed = true;
            ui.close_menu();
        }

        let lock_resp = self.menu_check_item(ui, "Lock Toolbars", self.preferences.lock_toolbars);
        if lock_resp.clicked() {
            self.preferences.lock_toolbars = !self.preferences.lock_toolbars;
            changed = true;
            ui.close_menu();
        }

        if changed {
            self.save_preferences();
        }
    }

    fn toolbars(&mut self, ui: &mut Ui) {
        let bg_resp = ui.interact(ui.max_rect(), ui.id().with("toolbar_bg"), Sense::click());
        bg_resp.context_menu(|ui| self.toolbar_context_menu(ui));

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), TOOLBAR_ROW_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if !self.preferences.lock_toolbars {
                    let (grip_rect, grip_resp) = ui.allocate_exact_size(vec2(8.0, 20.0), Sense::hover());
                    grip_resp.context_menu(|ui| self.toolbar_context_menu(ui));
                    let grip_color = ui.visuals().weak_text_color();
                    let cy = grip_rect.center().y;
                    let cx = grip_rect.center().x;
                    for dy in [-6.0, -2.0, 2.0, 6.0] {
                        ui.painter().circle_filled(pos2(cx - 1.5, cy + dy), 1.0, grip_color);
                        ui.painter().circle_filled(pos2(cx + 1.5, cy + dy), 1.0, grip_color);
                    }
                    ui.add_space(2.0);
                }
                let add_btn = top_button(ui, &self.artwork, "new", "Add Instance");
                add_btn.context_menu(|ui| self.toolbar_context_menu(ui));
                if add_btn.clicked() {
                    self.act(ui.ctx(), Action::New);
                }
                ui.separator();
                let folders = top_dropdown_button(ui, &self.artwork, "viewfolder", "Folders");
                folders.context_menu(|ui| self.toolbar_context_menu(ui));
                toolbar_menu(ui, "toolbar-folders", &folders, |ui| self.folder_menu(ui));
                let settings_btn = top_button(ui, &self.artwork, "settings", "Settings");
                settings_btn.context_menu(|ui| self.toolbar_context_menu(ui));
                if settings_btn.clicked() {
                    self.act(ui.ctx(), Action::Settings);
                }
                let help = top_dropdown_button(ui, &self.artwork, "help", "Help");
                help.context_menu(|ui| self.toolbar_context_menu(ui));
                toolbar_menu(ui, "toolbar-help", &help, |ui| self.help_menu(ui));
                let update_btn = top_button(ui, &self.artwork, "checkupdate", "Update");
                update_btn.context_menu(|ui| self.toolbar_context_menu(ui));
                if update_btn.clicked() {
                    self.show_update_status();
                }

                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), TOOLBAR_ROW_HEIGHT),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let account = self
                            .accounts
                            .iter()
                            .find(|account| account.uuid == self.preferences.active_account);
                        let (icon, label) = account.map_or(("noaccount", "Accounts"), |account| {
                            ("steve", account.username.as_str())
                        });
                        let accounts = top_dropdown_button(ui, &self.artwork, icon, label);
                        accounts.context_menu(|ui| self.toolbar_context_menu(ui));
                        toolbar_menu(ui, "toolbar-accounts", &accounts, |ui| {
                            self.account_menu(ui)
                        });
                    },
                );
            },
        );
    }

    fn instance_tools(&mut self, ui: &mut Ui) {
        let bg_resp = ui.interact(ui.max_rect(), ui.id().with("sidebar_bg"), Sense::click());
        bg_resp.context_menu(|ui| self.toolbar_context_menu(ui));
        if !self.preferences.lock_toolbars {
            let (grip_rect, grip_resp) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
            grip_resp.context_menu(|ui| self.toolbar_context_menu(ui));
            let grip_color = ui.visuals().weak_text_color();
            let cx = grip_rect.center().x;
            let cy = grip_rect.center().y;
            for dx in [-12.0, -8.0, -4.0, 0.0, 4.0, 8.0, 12.0] {
                ui.painter().circle_filled(pos2(cx + dx, cy), 1.0, grip_color);
            }
            ui.add_space(2.0);
        }
        egui::ScrollArea::vertical()
            .id_salt("instance_actions")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Body, FontId::proportional(12.5));
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Button, FontId::proportional(12.5));
                ui.spacing_mut().item_spacing.y = 0.0;
                let selected = self.selected_instance().cloned();
                ui.vertical_centered(|ui| {
                    ui.add_space(2.0);
                    let sense = if selected.is_some() {
                        Sense::click()
                    } else {
                        Sense::hover()
                    };
                    let (slot, icon_resp) = ui.allocate_exact_size(
                        vec2((ui.available_width() - 4.0).max(1.0), INSTANCE_ICON_SLOT_HEIGHT),
                        sense,
                    );
                    if selected.is_some() && (icon_resp.hovered() || icon_resp.has_focus()) {
                        paint_sidebar_info_highlight(ui, slot);
                    }
                    let icon_size = 80.0_f32.min(slot.width());
                    let icon_rect = egui::Rect::from_center_size(
                        slot.center(),
                        Vec2::splat(icon_size),
                    );
                    let icon_key = selected.as_ref().map_or("grass-disabled", |instance| {
                        match instance.icon.as_str() {
                            "" | "default" => "grass",
                            key => key,
                        }
                    });
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(icon_rect)
                            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
                    );
                    self.artwork
                        .instance_icon(&mut child, &self.store.root, icon_key, icon_size);

                    ui.add_space(6.0);
                    if let Some(instance) = &selected {
                        if icon_resp.clicked() {
                            self.act(ui.ctx(), Action::Icon);
                        }
                        icon_resp.on_hover_text("Click to change icon");
                        let renaming_here = self
                            .inline_rename
                            .as_ref()
                            .is_some_and(|rename| rename.instance_id == instance.id);
                        let name_size = vec2((ui.available_width() - 4.0).max(1.0), 20.0);
                        let (name_rect, name_resp) = ui.allocate_exact_size(name_size, Sense::click());
                        if name_resp.hovered() || name_resp.has_focus() || renaming_here {
                            paint_sidebar_info_highlight(ui, name_rect);
                        }
                        let name_galley = egui::WidgetText::from(&instance.name).into_galley(
                            ui,
                            Some(egui::TextWrapMode::Truncate),
                            (name_rect.width() - 8.0).max(0.0),
                            egui::TextStyle::Body,
                        );
                        let galley_pos = pos2(
                            name_rect.center().x - name_galley.size().x / 2.0,
                            name_rect.center().y - name_galley.size().y / 2.0,
                        );
                        ui.painter()
                            .with_clip_rect(name_rect)
                            .galley(galley_pos, name_galley, ui.visuals().text_color());
                        if name_resp.on_hover_text("Click to rename").clicked() {
                            self.act(ui.ctx(), Action::Rename);
                        }
                    } else {
                        ui.add(
                            egui::Label::new(RichText::new("No Instance Selected").weak())
                                .selectable(false)
                                .truncate(),
                        );
                    }
                });
                ui.add_space(4.0);
                for (key, label, action, is_dropdown) in [
                    ("launch", "Launch", Action::Launch, true),
                    ("status-bad", "Kill", Action::Kill, false),
                    ("settings", "Edit", Action::Edit, false),
                    ("tag", "Change Group", Action::Group, false),
                    ("viewfolder", "Folder", Action::Folder, false),
                    ("export", "Export", Action::Export, true),
                    ("copy", "Copy", Action::Copy, false),
                    ("delete", "Delete", Action::Delete, false),
                    ("shortcut", "Create Shortcut", Action::Shortcut, false),
                ] {
                    if matches!(action, Action::Edit) {
                        sidebar_separator(ui);
                    }
                    let enabled = self.enabled(action);
                    ui.add_enabled_ui(enabled, |ui| {
                        let resp = if is_dropdown {
                            sidebar_dropdown_button(ui, &self.artwork, key, label)
                        } else {
                            sidebar_button(ui, &self.artwork, key, label)
                        };
                        resp.context_menu(|ui| self.toolbar_context_menu(ui));
                        let arrow_clicked = is_dropdown
                            && resp.clicked()
                            && resp.interact_pointer_pos().is_some_and(|pos| pos.x >= resp.rect.right() - 16.0);
                        if is_dropdown && enabled {
                            let popup_id = ui.make_persistent_id(("instance-action", key));
                            if arrow_clicked {
                                ui.memory_mut(|memory| memory.toggle_popup(popup_id));
                            }
                            egui::popup_below_widget(
                                ui,
                                popup_id,
                                &resp,
                                egui::PopupCloseBehavior::CloseOnClick,
                                |ui| self.instance_action_menu(ui, action),
                            );
                        }
                        if resp.clicked() && !arrow_clicked {
                            self.act(ui.ctx(), action);
                        }
                    });
                }
            });
    }

    fn launch_menu(&mut self, ui: &mut Ui, instance: Instance) {
        ui.set_width(220.0);
        ui.set_max_width(220.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 1.0);

        if self.menu_item_with_shortcut(ui, false, "Launch", "Ctrl+O").clicked() {
            self.launch(ui.ctx(), instance.clone());
            ui.close_menu();
        }
        if self.menu_item_with_shortcut(ui, false, "Launch Offline", "Ctrl+Shift+O").clicked() {
            self.launch_offline(ui.ctx(), instance.clone());
            ui.close_menu();
        }
        if self.menu_item_with_shortcut(ui, false, "Launch Demo", "Ctrl+Alt+O").clicked() {
            self.launch_demo(instance.clone());
            ui.close_menu();
        }

        let mut launch_target_profile = None;
        if self.accounts.len() > 1 {
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            ui.label(RichText::new("Launch As").small().color(ui.visuals().weak_text_color()));
            let accounts: Vec<(String, String)> = self
                .accounts
                .iter()
                .map(|a| (a.uuid.clone(), a.username.clone()))
                .collect();
            let active = self.preferences.active_account.clone();
            for (uuid, username) in accounts {
                let is_active = active == uuid;
                let resp = self.account_menu_item(
                    ui,
                    Some("steve"),
                    is_active,
                    &username,
                    "",
                );
                if resp.clicked() {
                    launch_target_profile = Some(username);
                    ui.close_menu();
                }
            }
        }
        if let Some(profile) = launch_target_profile {
            self.launch_with_target(ui.ctx(), instance.clone(), None, Some(&profile));
        }

        ui.add_space(2.0);
        ui.separator();
        ui.add_space(2.0);

        let profilers = ["No Profiler", "Generic", "JProfiler", "VisualVM"];
        for profiler in profilers {
            let is_sel = self.selected_profiler.as_deref().unwrap_or("No Profiler") == profiler;
            if self.menu_item_with_shortcut(ui, is_sel, profiler, "").clicked() {
                self.selected_profiler = if profiler == "No Profiler" {
                    None
                } else {
                    Some(profiler.to_string())
                };
                ui.close_menu();
            }
        }
    }

    fn export_menu(&mut self, ui: &mut Ui, instance: Instance) {
        ui.set_width(180.0);
        ui.set_max_width(180.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 1.0);

        if self.menu_action(ui, Some("prismlauncher"), "Prism Launcher (zip)").clicked() {
            self.dialog = Some(Dialog::Export(PackExportForm::new_with_format(
                instance.clone(),
                pack_export::Format::PrismZip,
            )));
            ui.close_menu();
        }
        if self.menu_action(ui, Some("modrinth"), "Modrinth (mrpack)").clicked() {
            self.dialog = Some(Dialog::Export(PackExportForm::new_with_format(
                instance.clone(),
                pack_export::Format::Modrinth,
            )));
            ui.close_menu();
        }
        if self.menu_action(ui, Some("flame"), "CurseForge (zip)").clicked() {
            self.dialog = Some(Dialog::Export(PackExportForm::new_with_format(
                instance,
                pack_export::Format::CurseForge,
            )));
            ui.close_menu();
        }
    }

    fn instance_action_menu(&mut self, ui: &mut Ui, action: Action) {
        match action {
            Action::Launch => {
                if let Some(instance) = self.selected_instance().cloned() {
                    self.launch_menu(ui, instance);
                }
            }
            Action::Export => {
                if let Some(instance) = self.selected_instance().cloned() {
                    self.export_menu(ui, instance);
                }
            }
            _ => {}
        }
    }

    fn footer(&mut self, ui: &mut Ui) {
        let bg_resp = ui.interact(ui.max_rect(), ui.id().with("footer_bg"), Sense::click());
        bg_resp.context_menu(|ui| self.toolbar_context_menu(ui));

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), FOOTER_ROW_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                if !self.preferences.hide_status {
                    let right_widgets_width = if self.preferences.show_total_time { 200.0 } else { 0.0 };
                    let status_width = (ui.available_width() - right_widgets_width).max(0.0);
                    ui.allocate_ui_with_layout(
                        vec2(status_width, FOOTER_ROW_HEIGHT),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            if self.launcher_cancel.is_some()
                                || self.modpack_install.is_some()
                                || self.mods.installing
                            {
                                ui.spinner();
                            }
                            let status = if !self.flash.is_empty() {
                                self.flash.clone()
                            } else if let Some(instance) = self.selected_instance() {
                                instance.statusbar_description(
                                    self.preferences.show_time_spent,
                                    self.preferences.durations_in_hours,
                                )
                            } else {
                                "No instance selected".into()
                            };
                            ui.add(egui::Label::new(&status).truncate())
                                .on_hover_text(status);
                        },
                    );
                }
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), FOOTER_ROW_HEIGHT),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if self.preferences.show_total_time {
                            let total_playtime = self.instances.iter().fold(0_i64, |total, instance| {
                                total.saturating_add(instance.total_time_played)
                            });
                            let playtime = if total_playtime <= 0 {
                                "0s".into()
                            } else {
                                crate::instances::prettify_duration(total_playtime, self.preferences.durations_in_hours)
                            };
                            let text = format!("Total playtime: {playtime}");
                            ui.add(egui::Label::new(RichText::new(&text).size(12.0)).truncate())
                                .on_hover_text(text);
                        }
                    },
                );
            },
        );
    }

    fn news_toolbar(&mut self, ui: &mut Ui) {
        self.check_news(ui.ctx());
        let bg_resp = ui.interact(ui.max_rect(), ui.id().with("news_bg"), Sense::click());
        bg_resp.context_menu(|ui| self.toolbar_context_menu(ui));

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                if !self.preferences.lock_toolbars {
                    let (grip_rect, grip_resp) = ui.allocate_exact_size(vec2(8.0, 18.0), Sense::hover());
                    grip_resp.context_menu(|ui| self.toolbar_context_menu(ui));
                    let grip_color = ui.visuals().weak_text_color();
                    let cy = grip_rect.center().y;
                    let cx = grip_rect.center().x;
                    for dy in [-5.0, -1.0, 3.0] {
                        ui.painter().circle_filled(pos2(cx - 1.5, cy + dy), 1.0, grip_color);
                        ui.painter().circle_filled(pos2(cx + 1.5, cy + dy), 1.0, grip_color);
                    }
                    ui.add_space(2.0);
                } else {
                    ui.add_space(4.0);
                }

                let width = ui.available_width();
                if let Some(news) = &self.latest_news {
                    let more_width = 92.0;
                    let headline_width = (width - more_width - ui.spacing().item_spacing.x).max(0.0);
                    let headline = icon_button(ui, &self.artwork, "news", &news.title, vec2(headline_width, 24.0), 16.0);
                    if headline.clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(&news.link));
                    }
                    headline.context_menu(|ui| self.toolbar_context_menu(ui));
                    let more = icon_button(ui, &self.artwork, "news", "More News", vec2(more_width, 24.0), 16.0);
                    if more.clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(NEWS));
                    }
                    more.context_menu(|ui| self.toolbar_context_menu(ui));
                } else if self.news_failed {
                    let retry = icon_button(ui, &self.artwork, "news", "Retry loading news", vec2(width, 24.0), 16.0);
                    if retry.clicked() {
                        self.news_checked = false;
                        self.check_news(ui.ctx());
                    }
                    retry.context_menu(|ui| self.toolbar_context_menu(ui));
                } else {
                    let label = if self.news_loading { "Loading news..." } else { "No news available." };
                    ui.add_enabled_ui(false, |ui| {
                        icon_button(ui, &self.artwork, "news", label, vec2(width, 24.0), 16.0);
                    });
                }
            },
        );
    }

    fn open_new_instance(&mut self, ctx: &Context, group: String) {
        let version = self.versions.iter()
            .find(|version| version.kind == "release")
            .map(|version| version.id.clone())
            .unwrap_or_default();
        let selected_inst_dir = if !self.preferences.last_used_inst_dir.is_empty()
            && self
                .preferences
                .additional_instance_dirs
                .iter()
                .any(|dir| dir == &self.preferences.last_used_inst_dir)
        {
            self.preferences.last_used_inst_dir.clone()
        } else {
            String::new()
        };
        self.dialog = Some(Dialog::New(NewForm {
            group,
            name: version.clone(),
            version,
            selected_inst_dir,
            flame: self.curseforge_client().map(FlameBrowser::new)
                .map_err(|error| format!("{error:#}")),
            ..Default::default()
        }));
        if self.versions.is_empty() {
            self.load_versions(ctx);
        }
    }

    fn instance_grid(&mut self, ui: &mut Ui) {
        let fill = ui.visuals().extreme_bg_color;
        Frame::new()
            .fill(fill)
            .show(ui, |ui| {
                if self.instances.is_empty() {
                    let (grid_rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click());
                    resp.context_menu(|ui| self.instance_grid_menu(ui, None));
                    paint_info_label(
                        ui,
                        grid_rect,
                        fill,
                        "Welcome!\nClick \"Add Instance\" to get started.",
                        20.0 * 96.0 / 72.0,
                    );
                    return;
                }
                let background = ui.interact(ui.max_rect(), ui.id().with("grid_background"), Sense::click());
                background.context_menu(|ui| self.instance_grid_menu(ui, None));
                egui::ScrollArea::vertical()
                    .id_salt("instances_grid_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::new().inner_margin(Margin::same(5)).show(ui, |ui| {
                            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                            // Group by index so rendering does not clone every instance.
                            let mut grouped = BTreeMap::<String, Vec<usize>>::new();
                            for (index, instance) in self.instances.iter().enumerate() {
                                match grouped.get_mut(instance.group.as_str()) {
                                    Some(indices) => indices.push(index),
                                    None => {
                                        grouped.insert(instance.group.clone(), vec![index]);
                                    }
                                }
                            }
                            let tile_width = ui.available_width().min(100.0);
                            let spacing = ui.spacing().item_spacing.x;
                            let columns = (ui.available_width() / (tile_width + spacing)).floor().max(1.0) as usize;
                            for (group, indices) in grouped {
                                let collapsed = self.collapsed.contains(&group);
                                let label = if group.is_empty() { "Ungrouped" } else { &group };
                                let group_icon = self.group_icons.get(&group);
                                let response = instance_group_header(
                                    ui, label, collapsed, group_icon.is_some(), |ui, rect| {
                                        if let Some(icon) = group_icon {
                                            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                                            child.set_clip_rect(ui.clip_rect().intersect(rect));
                                            self.artwork.instance_icon(&mut child, &self.store.root, icon, rect.width());
                                        }
                                    },
                                );
                                response.context_menu(|ui| self.instance_grid_menu(ui, Some(&group)));
                                if response.clicked() {
                                    match self.store.set_group_collapsed(&group, !collapsed) {
                                        Ok(()) if collapsed => {
                                            self.collapsed.remove(&group);
                                        }
                                        Ok(()) => {
                                            self.collapsed.insert(group.clone());
                                        }
                                        Err(error) => self.show_error(error.context("Saving group visibility")),
                                    }
                                }
                                if collapsed {
                                    continue;
                                }
                                ui.scope_builder(egui::UiBuilder::new().id_salt(("group_body", &group)).sense(Sense::click()), |ui| {
                                    ui.set_min_width(ui.available_width());
                                    for row in indices.chunks(columns) {
                                        ui.horizontal_top(|ui| {
                                            for &index in row {
                                                self.instance_tile(ui, index, tile_width);
                                            }
                                        });
                                    }
                                }).response.context_menu(|ui| self.instance_grid_menu(ui, Some(&group)));
                                ui.add_space(6.0);
                            }
                        });
                    });
            });
    }

    fn instance_grid_menu(&mut self, ui: &mut Ui, group: Option<&str>) {
        let label = match group {
            None => "Prism Launcher",
            Some("") => "Ungrouped",
            Some(name) => name,
        };
        ui.add_enabled(false, egui::Label::new(RichText::new(label).strong()));
        ui.separator();
        if ui.button("Create instance").clicked() {
            let group = group.filter(|group| !group.is_empty())
                .unwrap_or(&self.preferences.last_new_instance_group);
            self.open_new_instance(ui.ctx(), group.to_owned());
            ui.close_menu();
        }
        let Some(group) = group.filter(|group| !group.is_empty()) else { return };
        if ui.button("Delete group").clicked() {
            self.dialog = Some(Dialog::DeleteGroup { group: group.to_owned(), focus: true });
            ui.close_menu();
        }
        if ui.button("Rename group").clicked() {
            self.dialog = Some(Dialog::RenameGroup { group: group.to_owned(), name: group.to_owned(), focus: true });
            ui.close_menu();
        }
        if ui.button("Change group icon").clicked() {
            self.choose_group_icon(group);
            ui.close_menu();
        }
        if self.group_icons.contains_key(group) && ui.button("Delete group icon").clicked() {
            self.remove_group_icon(group);
            ui.close_menu();
        }
    }

    fn instance_tile(&mut self, ui: &mut Ui, index: usize, tile_width: f32) {
        let Some(instance) = self.instances.get(index).cloned() else {
            return;
        };
        let renaming = self
            .inline_rename
            .as_ref()
            .is_some_and(|rename| rename.instance_id == instance.id);
        let display_name = if renaming {
            self.inline_rename
                .as_ref()
                .map_or(instance.name.as_str(), |rename| rename.text.as_str())
        } else {
            instance.name.as_str()
        };
        let mut name_layout = egui::text::LayoutJob::simple(
            display_name.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            Color32::PLACEHOLDER,
            (tile_width - 6.0).max(1.0),
        );
        name_layout.halign = Align::Center;
        let name = ui.fonts(|fonts| fonts.layout_job(name_layout));
        let label_height = if name.rows.len() > 1 { name.size().y + 6.0 } else { 22.0 };
        let (_, rect) = ui.allocate_space(vec2(tile_width, 53.0 + label_height));
        if renaming
            && let Some(rename) = &mut self.inline_rename
            && rename.scroll_to
        {
            ui.scroll_to_rect(rect, Some(Align::Center));
            rename.scroll_to = false;
        }
        let id = Id::new(("instance_tile", &instance.id));
        let hit_rect = if renaming {
            egui::Rect::from_min_max(rect.min, pos2(rect.max.x, rect.min.y + 53.0))
        } else {
            rect
        };
        let response = ui.interact(hit_rect, id, Sense::click());
        let selected = self.selected.as_ref() == Some(&instance.id);
        // Tiles scrolled out of view are still registered above (so keyboard focus keeps
        // working) but are not painted, which also avoids decoding their icons.
        if ui.is_rect_visible(rect) || renaming {
            // Drawing the tile contents must not advance the grid cursor a second time.
            let mut content = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(&instance.id)
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Center)),
            );
            content.set_clip_rect(ui.clip_rect().intersect(rect));
            self.artwork
                .instance_icon(&mut content, &self.store.root, &instance.icon, 48.0);
            let label_rect = egui::Rect::from_min_max(rect.min + vec2(0.0, 53.0), rect.max);
            if renaming {
                let editor_fill = if ui.visuals().dark_mode {
                    Color32::from_gray(30)
                } else {
                    ui.visuals().extreme_bg_color
                };
                let focus_accent = Color32::from_rgb(0, 120, 212);
                content.painter().rect(
                    label_rect,
                    3.0,
                    editor_fill,
                    Stroke::new(1.5_f32, focus_accent),
                    egui::StrokeKind::Inside,
                );
                if let Some(mut rename) = self.inline_rename.take() {
                    let mut editor_ui = content.new_child(
                        egui::UiBuilder::new()
                            .max_rect(label_rect.shrink2(vec2(2.0, 1.0)))
                            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
                    );
                    editor_ui.style_mut().visuals.selection.bg_fill = focus_accent;
                    editor_ui.style_mut().visuals.selection.stroke =
                        Stroke::new(1.0_f32, Color32::WHITE);
                    let mut output = egui::TextEdit::singleline(&mut rename.text)
                        .id_salt(("inline_instance_rename", &instance.id))
                        .frame(false)
                        .horizontal_align(Align::Center)
                        .vertical_align(Align::Center)
                        .margin(Margin::symmetric(2, 2))
                        .desired_width((label_rect.width() - 4.0).max(16.0))
                        .char_limit(128)
                        .show(&mut editor_ui);
                    if !ui.is_sizing_pass() {
                        if rename.focus {
                            output.response.request_focus();
                            rename.focus = false;
                        }
                        if output.response.has_focus() {
                            rename.focus_seen = true;
                        }
                        if !rename.selected_once
                            && (output.response.has_focus() || output.response.gained_focus())
                        {
                            rename.selected_once = true;
                            use egui::{text::CCursor, text_selection::CCursorRange};
                            output.state.cursor.set_char_range(Some(CCursorRange::two(
                                CCursor::new(0),
                                CCursor::new(rename.text.chars().count()),
                            )));
                            output.state.store(ui.ctx(), output.response.id);
                            ui.ctx().request_repaint();
                        }
                    }
                    let escaped = (output.response.has_focus() || output.response.lost_focus())
                        && ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                        });
                    let enter = (output.response.has_focus() || output.response.lost_focus())
                        && ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                        });
                    if escaped {
                        // Pressing Escape cancels inline editing without changing the name.
                    } else if enter || (rename.focus_seen && output.response.lost_focus()) {
                        let trimmed = rename.text.trim();
                        if !trimmed.is_empty() && trimmed != instance.name {
                            self.apply_text(Action::Rename, &instance, trimmed);
                        }
                    } else {
                        self.inline_rename = Some(rename);
                    }
                }
            } else {
                let (fill, text) = if selected && ui.visuals().dark_mode {
                    (Color32::from_rgb(152, 219, 92), Color32::from_gray(22))
                } else if selected {
                    (ui.visuals().selection.bg_fill, ui.visuals().text_color())
                } else {
                    (ui.visuals().panel_fill.gamma_multiply_u8(160), ui.visuals().text_color())
                };
                content.painter().rect_filled(label_rect, 0.0, fill);
                if response.has_focus() {
                    content.painter().rect_stroke(
                        label_rect,
                        0.0,
                        ui.visuals().selection.stroke,
                        egui::StrokeKind::Inside,
                    );
                }
                let position = label_rect.center() - name.rect.center().to_vec2();
                content.painter().galley(position, name, text);
            }
            if let Some(badge) = self.instance_badges.get(&instance.id) {
                let key = match badge {
                    TileBadge::Running => "status-running",
                    TileBadge::Crashed => "status-bad",
                };
                if let Some(icon) = self.artwork.glyphs.get(key) {
                    let badge_rect = egui::Rect::from_min_size(
                        rect.right_top() - vec2(24.0, 0.0),
                        Vec2::splat(24.0),
                    );
                    content.painter().image(
                        icon.id(),
                        badge_rect,
                        egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
            }
        }

        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, &instance.name)
        });
        // `on_hover_ui` only builds the text while the tile is actually hovered.
        let response = response.on_hover_ui(|ui| {
            ui.label(format!("{}\nMinecraft {}", instance.name, instance.version));
        });
        let can_launch = !self.shell_busy() && self.launcher_cancel.is_none();
        let keyboard_launch = can_launch
            && response.has_focus()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        if response.clicked() || response.secondary_clicked() || keyboard_launch {
            let id = instance.id.clone();
            self.select(id);
        }
        if can_launch && (response.double_clicked() || keyboard_launch)
            && let Some(instance) = self.instances.get(index).cloned()
        {
            if response.double_clicked() && self.preferences.edit_instance_on_double_click {
                self.select(instance.id);
                self.act(ui.ctx(), Action::Edit);
            } else {
                self.launch(ui.ctx(), instance);
            }
        }
        response.context_menu(|ui| {
            // Re-read the instance here: the closure needs `&mut self`, so it cannot
            // hold a reference into `self.instances`.
            let Some(instance) = self.instances.get(index).cloned() else {
                return;
            };
            ui.set_min_width(160.0);
            ui.set_max_width(220.0);
            ui.add_enabled(
                false,
                egui::Label::new(RichText::new(&instance.name).strong()).truncate(),
            );
            ui.separator();
            self.action_item(ui, "Rename", Action::Rename);
            self.action_item(ui, "Change Icon...", Action::Icon);
            ui.separator();
            let can_launch = self.enabled(Action::Launch);
            ui.add_enabled_ui(can_launch, |ui| {
                let resp = ui.menu_button("", |ui| {
                    self.launch_menu(ui, instance.clone());
                });
                self.paint_submenu_label(ui, resp.response.rect, Some("launch"), None, "Launch");
            });
            self.action_item(ui, "Kill", Action::Kill);
            ui.separator();
            self.action_item(ui, "Edit...", Action::Edit);
            self.action_item(ui, "Change Group...", Action::Group);
            self.action_item(ui, "Folder", Action::Folder);
            let can_export = self.enabled(Action::Export);
            ui.add_enabled_ui(can_export, |ui| {
                let resp = ui.menu_button("", |ui| {
                    self.export_menu(ui, instance.clone());
                });
                self.paint_submenu_label(ui, resp.response.rect, Some("export"), None, "Export...");
            });
            self.action_item(ui, "Copy...", Action::Copy);
            self.action_item(ui, "Delete", Action::Delete);
            self.action_item(ui, "Create Shortcut", Action::Shortcut);
        });
    }

    pub(crate) fn launch_on_startup(
        &mut self,
        ctx: &Context,
        id: String,
        target: Option<LaunchTarget>,
        profile: Option<&str>,
    ) {
        if let Some(instance) = self.instances.iter().find(|item| item.id == id).cloned() {
            self.select(instance.id.clone());
            self.launch_with_target(ctx, instance, target, profile);
        } else {
            self.show_error(anyhow::anyhow!(
                "Instance {id} was not found in this launcher data directory."
            ));
        }
    }

    pub(crate) fn show_instance_on_startup(&mut self, ctx: &Context, id: String) {
        if self.instances.iter().any(|instance| instance.id == id) {
            if self.shell_busy() {
                self.pending_instance_editor = Some(id);
            } else {
                self.pending_instance_editor = None;
                self.select(id);
                self.act(ctx, Action::Edit);
            }
        } else {
            self.show_error(anyhow::anyhow!(
                "Instance {id} was not found in this launcher data directory."
            ));
        }
    }

    pub(crate) fn queue_imports(&mut self, imports: Vec<ArchiveInput>) {
        self.queued_imports.extend(imports);
    }

    pub(crate) fn attach_local_peer(&mut self, peer: LocalPeer, ctx: &Context) {
        let ctx = ctx.clone();
        peer.set_waker(move || ctx.request_repaint());
        self.local_peer = Some(peer);
    }

    fn process_forwarded_startup(&mut self, ctx: &Context) {
        while let Some(request) = self.local_peer.as_ref().and_then(LocalPeer::try_recv) {
            let result = (|| {
                let mut command = commandline::parse(request.argv().iter().cloned())?;
                ensure!(command.action == StartupAction::Run, "Invalid forwarded startup action");
                let imports = crate::startup_imports(&mut command, request.working_dir())?;
                let show_window = command.show_window || command.launch.is_none();
                crate::apply_startup(self, ctx, command, imports);
                if show_window {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                Ok::<_, anyhow::Error>(())
            })();
            match result {
                Ok(()) => request.reply(0),
                Err(error) => {
                    self.show_error(error);
                    request.reply(1);
                }
            }
        }
    }

    fn handle_archive_input(&mut self, ctx: &Context) {
        if self.dialog.as_ref().is_some_and(Dialog::is_picking_icon) {
            return;
        }
        let dropped = ctx.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
        for path in dropped.into_iter().filter_map(|file| file.path) {
            if is_dropped_archive(&path) {
                self.queued_imports.push_back(ArchiveInput::Local(path));
            }
        }
        if self.shell_busy() {
            return;
        }
        let Some(input) = self.queued_imports.pop_front() else { return };
        self.act(ctx, Action::New);
        if let Some(Dialog::New(form)) = &mut self.dialog {
            form.set_archive_input(input);
        }
    }

    #[cfg(target_os = "macos")]
    fn native_menu_events(&mut self, ctx: &Context) {
        let Some(menu) = &self.native_menu else {
            return;
        };
        let blocked = self.shell_busy();
        menu.set_instance_actions(
            !blocked && self.selected_instance().is_some(),
            self.enabled(Action::Launch),
            self.enabled(Action::Kill),
        );
        for id in menu.events() {
            if id == "close" {
                if !self.request_close_dialog(ctx) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                continue;
            }
            if self.shell_busy() {
                continue;
            }
            let action = match id.as_str() {
                "new" => Some(Action::New),
                "launch" => Some(Action::Launch),
                "kill" => Some(Action::Kill),
                "edit" => Some(Action::Edit),
                "rename" => Some(Action::Rename),
                "group" => Some(Action::Group),
                "folder" => Some(Action::Folder),
                "export" => Some(Action::Export),
                "copy" => Some(Action::Copy),
                "delete" => Some(Action::Delete),
                "shortcut" => Some(Action::Shortcut),
                "settings" => Some(Action::Settings),
                "restore" => Some(Action::Restore),
                "accounts" => Some(Action::Accounts),
                "system-theme" | "light-theme" | "dark-theme" => {
                    self.preferences.theme = match id.as_str() {
                        "light-theme" => Theme::Light,
                        "dark-theme" => Theme::Dark,
                        _ => Theme::System,
                    };
                    self.preferences.sync_theme_name();
                    self.apply_theme(ctx);
                    self.save_preferences();
                    None
                }
                "status" => {
                    self.preferences.hide_status = !self.preferences.hide_status;
                    self.save_preferences();
                    None
                }
                "root" => {
                    self.open(&self.store.root.clone());
                    None
                }
                "instances" => {
                    if let Err(error) = open_path(self.store.instances_dir()) {
                        self.show_error(error);
                    }
                    None
                }
                "icons" => {
                    let folder = self.preferences.icons_folder.clone();
                    self.open_configured_folder(&folder, "icons");
                    None
                }
                "logs" => {
                    self.open_subfolder("logs");
                    None
                }
                "wiki" | "news" => {
                    ctx.open_url(egui::OpenUrl::new_tab(if id == "wiki" {
                        WIKI
                    } else {
                        NEWS
                    }));
                    None
                }
                "about" => {
                    self.dialog = Some(Dialog::About(AboutTab::About));
                    None
                }
                _ => None,
            };
            if let Some(action) = action
                && self.enabled(action)
            {
                self.act(ctx, action);
            }
        }
    }

    fn protect_dialog_on_close(&mut self, ctx: &Context) {
        if ctx.input(|input| input.viewport().close_requested()) {
            self.flush_pending_saves(ctx, true);
        }
        if ctx.input(|input| input.viewport().close_requested()) && self.request_close_dialog(ctx) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        if self.shell_busy() || ctx.memory(|memory| memory.any_popup_open()) {
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F5)) {
            self.reload();
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F10)) {
            self.preferences.show_menu_bar = !self.preferences.show_menu_bar;
            self.save_preferences();
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Num0)) {
            self.set_active_account(String::new());
        }
        let num_keys = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ];
        for (idx, &num_key) in num_keys.iter().enumerate() {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, num_key)) {
                if let Some(account) = self.accounts.get(idx) {
                    self.set_active_account(account.uuid.clone());
                }
                break;
            }
        }
        let keys = [
            (egui::Modifiers::COMMAND, egui::Key::N, Action::New),
            (egui::Modifiers::COMMAND, egui::Key::O, Action::Launch),
            (egui::Modifiers::COMMAND, egui::Key::I, Action::Edit),
            (egui::Modifiers::COMMAND, egui::Key::G, Action::Group),
            (egui::Modifiers::COMMAND, egui::Key::D, Action::Copy),
            (egui::Modifiers::COMMAND, egui::Key::K, Action::Kill),
            (egui::Modifiers::NONE, egui::Key::Enter, Action::Launch),
            (egui::Modifiers::NONE, egui::Key::F2, Action::Rename),
            (egui::Modifiers::NONE, egui::Key::Delete, Action::Delete),
        ];
        for (modifiers, key, action) in keys {
            if self.enabled(action)
                && (modifiers != egui::Modifiers::NONE || !ctx.wants_keyboard_input())
                && ctx.input_mut(|input| input.consume_key(modifiers, key))
            {
                self.act(ctx, action);
                break;
            }
        }
        if self.enabled(Action::Launch) && !ctx.wants_keyboard_input() {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::O)) {
                if let Some(instance) = self.selected_instance().cloned() {
                    self.launch_offline(ctx, instance);
                }
            } else if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::O))
                && let Some(instance) = self.selected_instance().cloned() {
                    self.launch_demo(instance);
                }
        }
    }

    fn request_close_dialog(&mut self, ctx: &Context) -> bool {
        if self.error.take().is_some() {
            return true;
        }
        if let Some(job) = &self.modpack_install {
            if job.request_close() {
                self.modpack_install = None;
            }
            return true;
        }
        if self.dialog.as_mut().is_some_and(Dialog::cancel_nested_icon_picker) {
            return true;
        }
        match &mut self.dialog {
            Some(Dialog::Export(form)) if form.cancel_if_working() => true,
            Some(Dialog::Edit(_, _, notes)) if notes.dirty() => {
                // Used to do nothing at all, which looked like a frozen dialog.
                self.flash = "You have unsaved notes. Click Save Notes, or Close to save and exit.".into();
                true
            }
            Some(_) => {
                if let Some(dialog) = self.dialog.take() {
                    match dialog {
                        Dialog::Settings(_) => {
                            self.restore_settings_backup(ctx);
                            self.resume_new_instance();
                        }
                        Dialog::Edit(..) => self.clear_editor_state(),
                        Dialog::New(mut form) => form.ftb.close_page(),
                        _ => {}
                    }
                }
                true
            }
            None => false,
        }
    }

    fn render_dialog_contents(
        &mut self,
        ui: &mut Ui,
        dialog: &mut Dialog,
        body_height: f32,
    ) -> bool {
        match dialog {
            Dialog::New(form) => self.new_instance(ui, form, body_height),
            Dialog::Export(form) => self.pack_export_dialog(ui, form, body_height),
            Dialog::Demo(instance, draft) => {
                ui.label("Player name");
                let input = ui.add(egui::TextEdit::singleline(&mut draft.name).desired_width(ui.available_width()));
                if draft.focus && !ui.is_sizing_pass() {
                    input.request_focus();
                    draft.focus = false;
                }
                ui.checkbox(&mut draft.allow_invalid, "Allow invalid usernames")
                    .on_hover_text("Valid names use 3–16 English letters, numbers, or underscores.");
                let valid = auth::valid_demo_name(&draft.name, draft.allow_invalid);
                let (play, cancel) = dialog_buttons(ui, |ui| (
                    ui.add_enabled(valid, egui::Button::new("Play Demo")).clicked(),
                    ui.button("Cancel").clicked(),
                ));
                if valid && (play || pressed_enter(ui, &input)) && !ui.is_sizing_pass() {
                    self.launch_with_mode(ui.ctx(), instance.clone(), None, None, Some(draft.name.clone()));
                    false
                } else {
                    !cancel
                }
            }
            Dialog::Settings(page) => self.settings(ui, page, body_height),
            Dialog::Edit(instance, page, notes) => {
                self.edit(ui, instance, page, notes, body_height)
            }
            Dialog::GroupIcon(group, draft) => match self.show_icon_picker(ui, draft, body_height) {
                Some(true) => !self.save_group_icon(group, draft.picker.selected()),
                Some(false) => false,
                None => true,
            },
            Dialog::InstanceIcon(instance, draft) => match self.show_icon_picker(ui, draft, body_height) {
                Some(true) => {
                    let selected = draft.picker.selected();
                    let key = if selected.is_empty() { "default" } else { selected };
                    !self.apply_text(Action::Icon, instance, key)
                }
                Some(false) => false,
                None => true,
            },
            Dialog::Shortcut(instance, form) => {
                self.shortcut_dialog(ui, instance, form, body_height)
            }
            Dialog::Text(action, instance, value, focus) => {
                let prompt = if matches!(action, Action::Group) { "Group" } else { "Name" };
                ui.label(prompt);
                let edit = ui.add(egui::TextEdit::singleline(value)
                    .desired_width(ui.available_width())
                    .char_limit(128));
                if *focus && !ui.is_sizing_pass() {
                    edit.request_focus();
                    *focus = false;
                }
                let ready = matches!(action, Action::Group) || !value.trim().is_empty();
                let enter = ready && pressed_enter(ui, &edit);
                let (ok, cancel) = dialog_buttons(ui, |ui| (
                    ui.add_enabled(ready, egui::Button::new("OK")).clicked(),
                    ui.button("Cancel").clicked(),
                ));
                !cancel && (!(ok || enter) || !self.apply_text(*action, instance, value))
            }
            Dialog::Copy(form) => self.copy_dialog(ui, form, body_height),
            Dialog::Delete(instance) => {
                ui.label(format!("Delete the instance ‘{}’?", instance.name));
                ui.label("You can restore it from the Edit menu.");
                let (delete, cancel) = dialog_buttons(ui, |ui| {
                    (ui.button("Delete").clicked(), ui.button("Cancel").clicked())
                });
                if delete {
                    match self.store.delete(instance) {
                        Ok(()) => {
                            if self.preferences.applied_instance_commands.remove(&instance.id).is_some() {
                                self.save_preferences();
                            }
                            self.reload();
                            return false;
                        }
                        Err(error) => self.show_error(error),
                    }
                }
                !cancel
            }
            Dialog::RenameGroup { group, name, focus } => {
                ui.label("Enter a new group name.");
                let input = ui.add(egui::TextEdit::singleline(name).desired_width(ui.available_width()));
                if *focus && !ui.is_sizing_pass() {
                    input.request_focus();
                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), input.id) {
                        let end = egui::text::CCursor::new(name.chars().count());
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::default(), end)));
                        state.store(ui.ctx(), input.id);
                    }
                    *focus = false;
                }
                let (ok, cancel) = group_dialog_buttons(ui, "OK", "Cancel");
                if cancel.clicked() {
                    return false;
                }
                if ok.clicked() || pressed_enter(ui, &input) {
                    match self.store.rename_group(group, name) {
                        Ok(()) => self.reload(),
                        Err(error) => self.dialog = Some(Dialog::RenameGroupWarning {
                            message: format!("{error:#}"),
                            focus: true,
                        }),
                    }
                    return false;
                }
                true
            }
            Dialog::RenameGroupWarning { message, focus } => {
                ui.label(message.as_str());
                let ok = dialog_buttons(ui, |ui| ui.button("OK"));
                if *focus && !ui.is_sizing_pass() {
                    ok.request_focus();
                    *focus = false;
                }
                !ok.clicked()
            }
            Dialog::DeleteGroup { group, focus } => {
                ui.label(format!("Are you sure you want to delete the group '{group}'?"));
                let (yes, no) = group_dialog_buttons(ui, "Yes", "No");
                if *focus && !ui.is_sizing_pass() {
                    yes.request_focus();
                    *focus = false;
                }
                if yes.clicked() {
                    match self.store.delete_group(group) {
                        Ok(()) => {
                            self.reload();
                            return false;
                        }
                        Err(error) => self.show_error(error),
                    }
                }
                !no.clicked()
            }
            Dialog::About(tab) => {
                ui.vertical_centered(|ui| {
                    self.artwork
                        .instance_icon(ui, &self.store.root, "prismlauncher", 64.0);
                    ui.add_space(4.0);
                    ui.heading("Prism Launcher");
                    ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).weak());
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    page_tab(ui, tab, AboutTab::About, "About");
                    page_tab(ui, tab, AboutTab::Credits, "Credits");
                    page_tab(ui, tab, AboutTab::License, "License");
                });
                ui.separator();
                match tab {
                    AboutTab::About => {
                        ui.label(
                            "A custom launcher that makes managing Minecraft easier by allowing \
                            you to have multiple instances of Minecraft at once.",
                        );
                        ui.add_space(6.0);
                        ui.label(RichText::new(format!("Platform: {} / {}", std::env::consts::OS, std::env::consts::ARCH)).small());
                        ui.add_space(6.0);
                        ui.hyperlink_to("Upstream Prism Launcher", "https://prismlauncher.org/");
                        ui.hyperlink_to("Prism Launcher Wiki", WIKI);
                        ui.hyperlink_to("Prism Launcher News", NEWS);
                        ui.hyperlink_to("Discord", "https://discord.gg/prismlauncher");
                        ui.hyperlink_to("GitHub Repository", "https://github.com/PrismLauncher/PrismLauncher");
                    }
                    AboutTab::Credits => {
                        egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                            ui.label(RichText::new("Prism Launcher Contributors & Maintainers").strong());
                            ui.label("Sefa Eyeoglu (scrumplex), TheKodeToad, and all Prism Launcher contributors.");
                            ui.add_space(6.0);
                            ui.label(RichText::new("MultiMC Contributors").strong());
                            ui.label("Petr Mrázek (peterix), flow86, and the MultiMC team.");
                            ui.add_space(6.0);
                            ui.label(RichText::new("Prism Rust").strong());
                            ui.label("Unofficial Rust reimplementation for high performance and native desktop integration.");
                        });
                    }
                    AboutTab::License => {
                        egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                            ui.label(RichText::new("GNU General Public License v3.0 (GPL-3.0-only)").strong());
                            ui.add_space(4.0);
                            ui.label("This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, version 3.");
                            ui.hyperlink_to("View License Online", "https://www.gnu.org/licenses/gpl-3.0.html");
                        });
                    }
                }
                !dialog_buttons(ui, |ui| ui.button("Close").clicked())
            }
        }
    }

    fn show_dialog(&mut self, ctx: &Context) -> bool {
        let Some(mut dialog) = self.dialog.take() else {
            return false;
        };
        let (label, id, wide) = match &dialog {
            Dialog::New(_) => ("New Instance".into(), "new-instance", true),
            Dialog::Settings(_) => ("Settings".into(), "settings", true),
            Dialog::Edit(instance, _, _) => (
                format!("Edit Instance – {}", instance.name),
                "edit-instance",
                true,
            ),
            Dialog::GroupIcon(..) | Dialog::InstanceIcon(..) => ("Pick icon".into(), "pick-icon", true),
            Dialog::Text(action, _, _, _) => (
                match action {
                    Action::Rename => "Rename Instance",
                    Action::Group => "Change Group",
                    _ => "Instance",
                }
                .into(),
                "instance-text",
                false,
            ),
            Dialog::Copy(_) => ("Copy Instance".into(), "copy-instance", true),
            Dialog::Shortcut(..) => ("Create Instance Shortcut".into(), "create-shortcut", true),
            Dialog::Demo(..) => ("Choose Demo Player Name".into(), "demo-name", false),
            Dialog::Delete(_) => ("Delete Instance".into(), "delete-instance", false),
            Dialog::RenameGroup { .. } => ("Rename group".into(), "rename-group", false),
            Dialog::RenameGroupWarning { .. } => ("Cannot rename group".into(), "rename-group-warning", false),
            Dialog::DeleteGroup { .. } => ("Delete group".into(), "delete-group", false),
            Dialog::About(_) => ("About Prism Launcher".into(), "about", false),
            Dialog::Export(form) => (
                match form.format() {
                    pack_export::Format::PrismZip => {
                        format!("Export Instance - Prism Launcher {}", env!("CARGO_PKG_VERSION"))
                    }
                    pack_export::Format::Modrinth => "Export Modrinth Pack".to_string(),
                    pack_export::Format::CurseForge => "Export CurseForge Pack".to_string(),
                },
                "export-instance",
                true,
            ),
        };
        let target_max_width = match &dialog {
            Dialog::GroupIcon(..) | Dialog::InstanceIcon(..) => 636.0,
            Dialog::Copy(_) => 535.0,
            Dialog::Shortcut(..) => 410.0,
            Dialog::New(_) => 730.0,
            Dialog::Settings(_) => 640.0,
            Dialog::Edit(_, _, _) => 880.0,
            Dialog::About(_) => 460.0,
            Dialog::Export(form) => match form.format() {
                pack_export::Format::PrismZip => 720.0,
                pack_export::Format::Modrinth | pack_export::Format::CurseForge => 650.0,
            },
            _ if wide => 560.0,
            _ => 360.0,
        };
        let target_body_height = match &dialog {
            Dialog::GroupIcon(..) | Dialog::InstanceIcon(..) => 475.0,
            Dialog::Copy(_) => 312.0,
            Dialog::Shortcut(..) => 290.0,
            Dialog::New(_) => 604.0,
            Dialog::Settings(_) => 610.0,
            Dialog::Edit(_, _, _) => 540.0,
            Dialog::Export(form) => match form.format() {
                pack_export::Format::PrismZip => 625.0,
                pack_export::Format::Modrinth | pack_export::Format::CurseForge => 532.0,
            },
            _ => 280.0,
        };

        let mut keep_open = true;
        let mut escape_requested = false;
        let mut error_shown = false;

        let detach_dialog = match (&dialog, &self.settings_backup) {
            (Dialog::Settings(_), Some(backup)) => backup.detach_dialogs,
            _ => self.preferences.detach_dialogs,
        };
        if detach_dialog {
            let vp_id = egui::ViewportId::from_hash_of(id);
            let inner_size = match &dialog {
                Dialog::New(_) => {
                    let max_h = ctx
                        .input(|i| i.viewport().monitor_size)
                        .map_or(626.0, |m| (m.y - 98.0).clamp(540.0, 626.0));
                    [730.0, max_h]
                }
                Dialog::Settings(_) => {
                    let max_h = ctx
                        .input(|i| i.viewport().monitor_size)
                        .map_or(680.0, |m| (m.y - 98.0).clamp(520.0, 680.0));
                    [640.0, max_h]
                }
                _ => [target_max_width + 40.0, target_body_height + 80.0],
            };
            let builder = egui::ViewportBuilder::default()
                .with_title(&label)
                .with_inner_size(inner_size)
                .with_min_inner_size([380.0, 260.0])
                .with_resizable(true);

            ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, _class| {
                let close_requested = vp_ctx.input(|i| i.viewport().close_requested());
                if close_requested && self.error.take().is_some() {
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                } else if close_requested && dialog.cancel_nested_icon_picker() {
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                } else if close_requested {
                    match &mut dialog {
                        Dialog::Export(form) if form.cancel_if_working() => {
                            vp_ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                        }
                        Dialog::Edit(_, _, notes) if notes.dirty() => {
                            vp_ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                        }
                        Dialog::Settings(_) => {
                            self.restore_settings_backup(vp_ctx);
                            keep_open = false;
                        }
                        _ => {
                            keep_open = false;
                        }
                    }
                }
                if keep_open
                    && !close_requested
                    && self.error.is_none()
                    && !vp_ctx.memory(|memory| memory.any_popup_open())
                    && vp_ctx.input_mut(|input| {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                    })
                    && !dialog.cancel_nested_icon_picker()
                {
                    match &mut dialog {
                        Dialog::Export(form) if form.cancel_if_working() => {}
                        Dialog::Edit(_, _, notes) if notes.dirty() => {}
                        Dialog::Settings(_) => {
                            self.restore_settings_backup(vp_ctx);
                            keep_open = false;
                        }
                        _ => {
                            keep_open = false;
                        }
                    }
                }
                if !keep_open {
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }

                let style = vp_ctx.style();
                let fill = if matches!(dialog, Dialog::New(_) | Dialog::Settings(_)) {
                    style.visuals.panel_fill
                } else if style.visuals.dark_mode {
                    Color32::from_rgb(30, 30, 30)
                } else {
                    style.visuals.window_fill
                };
                let body_h = (vp_ctx.screen_rect().height() - 70.0).max(0.0);

                let panel_margin = match &dialog {
                    Dialog::Settings(_) => Margin::ZERO,
                    Dialog::New(_) => Margin::same(11),
                    _ => Margin { left: 16, right: 16, top: 12, bottom: 14 },
                };

                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::central_panel(&style)
                            .fill(fill)
                            .inner_margin(panel_margin),
                    )
                    .show(vp_ctx, |ui| {
                        if self.error.is_some() {
                            ui.disable();
                        }
                        let is_multipane = matches!(
                            dialog,
                            Dialog::Edit(..)
                                | Dialog::Settings(..)
                                | Dialog::New(..)
                                | Dialog::Export(..)
                                | Dialog::Copy(..)
                                | Dialog::Shortcut(..)
                                | Dialog::GroupIcon(..)
                                | Dialog::InstanceIcon(..)
                                | Dialog::About(..)
                        );
                        let still_open = if is_multipane {
                            let avail_h = ui.available_height();
                            self.render_dialog_contents(ui, &mut dialog, avail_h)
                        } else {
                            let panel_height = ui.available_height();
                            dialog_body(ui, panel_height, |ui| {
                                self.render_dialog_contents(ui, &mut dialog, body_h)
                            })
                        };
                        if !still_open {
                            keep_open = false;
                            vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                if keep_open && self.error.is_some() {
                    error_shown = true;
                    self.show_error_dialog(vp_ctx);
                }
            });
        } else {
            let available = ctx.screen_rect().size();
            let width = (available.x - 56.0).clamp(100.0, target_max_width);
            let body_height = target_body_height.min((available.y - 140.0).max(100.0));

            let style = ctx.style();
            let modal_fill = if matches!(dialog, Dialog::New(_) | Dialog::Settings(_)) {
                style.visuals.panel_fill
            } else if style.visuals.dark_mode {
                Color32::from_rgb(30, 30, 30)
            } else {
                style.visuals.window_fill
            };
            let modal_stroke = if style.visuals.dark_mode {
                Stroke::new(1.0_f32, Color32::from_rgb(55, 55, 55))
            } else {
                style.visuals.widgets.noninteractive.bg_stroke
            };
            let backdrop = if style.visuals.dark_mode {
                Color32::from_black_alpha(180)
            } else {
                Color32::from_black_alpha(110)
            };

            let modal_margin = match &dialog {
                Dialog::Settings(_) => Margin::ZERO,
                Dialog::New(_) => Margin::same(11),
                _ => Margin { left: 16, right: 16, top: 10, bottom: 14 },
            };
            let modal_frame = egui::Frame::new()
                .fill(modal_fill)
                .stroke(modal_stroke)
                .corner_radius(8)
                .inner_margin(modal_margin);
            let modal_area = egui::Modal::default_area(Id::new(id)).constrain(true);
            let modal = egui::Modal::new(Id::new(id))
                .area(modal_area)
                .backdrop_color(backdrop)
                .frame(modal_frame)
                .show(ctx, |ui| {
                    ui.set_width(width);
                    ui.set_max_width(width);
                    if self.error.is_some() {
                        ui.disable();
                    }
                    if matches!(dialog, Dialog::RenameGroup { .. } | Dialog::RenameGroupWarning { .. } | Dialog::DeleteGroup { .. }) {
                        ui.heading(&label);
                    }
                    let is_multipane = matches!(
                        dialog,
                        Dialog::Edit(..)
                            | Dialog::Settings(..)
                            | Dialog::New(..)
                            | Dialog::Export(..)
                            | Dialog::Copy(..)
                            | Dialog::Shortcut(..)
                            | Dialog::GroupIcon(..)
                            | Dialog::InstanceIcon(..)
                            | Dialog::About(..)
                    );
                    let k = if is_multipane {
                        self.render_dialog_contents(ui, &mut dialog, body_height)
                    } else {
                        let height = (available.y - 40.0).max(100.0);
                        dialog_body(ui, height, |ui| {
                            self.render_dialog_contents(ui, &mut dialog, body_height)
                        })
                    };
                    if !k {
                        keep_open = false;
                    }
                });

            escape_requested = keep_open && self.error.is_none() && dialog_escape(ctx, &modal);
        }

        if keep_open {
            self.dialog = Some(dialog);
            if escape_requested {
                self.request_close_dialog(ctx);
            }
        } else {
            match dialog {
                Dialog::Edit(..) => self.clear_editor_state(),
                Dialog::Settings(_) => {
                    self.clear_settings_ui_state();
                    self.resume_new_instance();
                }
                Dialog::New(mut form) => {
                    form.ftb.close_page();
                    if matches!(self.dialog, Some(Dialog::Settings(SettingPage::Services))) {
                        self.new_instance_draft = Some(Box::new(form));
                    }
                }
                _ => {}
            }
        }
        error_shown
    }

    fn show_error_dialog(&mut self, ctx: &Context) {
        let Some(error) = &self.error else {
            return;
        };
        let available = ctx.screen_rect().size();
        let modal_area = egui::Modal::default_area(Id::new("launch-error"))
            .constrain(true);
        let modal = egui::Modal::new(Id::new("launch-error"))
            .area(modal_area)
            .show(ctx, |ui| {
            ui.set_width((available.x - 56.0).clamp(100.0, 410.0));
            ui.set_max_height((available.y - 40.0).max(100.0));
            ui.heading("Prism Launcher");
            ui.separator();
            dialog_body(ui, (available.y - 126.0).max(100.0), |ui| {
                ui.label(error);
            });
            dialog_buttons(ui, |ui| ui.button("OK").clicked())
        });
        if modal.inner || dialog_escape(ctx, &modal) {
            self.error = None;
        }
    }

    fn apply_text(&mut self, action: Action, instance: &Instance, value: &str) -> bool {
        let result = match action {
            Action::Rename => self
                .store
                .rename(instance, value)
                .map(|()| instance.id.clone()),
            Action::Group => self
                .store
                .set_group(instance, value)
                .map(|()| instance.id.clone()),
            Action::Icon => self
                .store
                .set_icon(instance, value)
                .map(|()| instance.id.clone()),
            Action::Copy => self.store.copy(instance, value).map(|copy| copy.id),
            _ => return true,
        };
        match result {
            Ok(id) => {
                self.reload();
                self.select(id);
                true
            }
            Err(error) => {
                self.show_error(error);
                false
            }
        }
    }

    fn copy_dialog(&mut self, ui: &mut Ui, form: &mut CopyForm, body_height: f32) -> bool {
        if let Some(draft) = &mut form.icon_picker {
            if let Some(accepted) = self.show_icon_picker(ui, draft, body_height) {
                if accepted {
                    form.icon = draft.picker.selected().to_owned();
                }
                form.icon_picker = None;
            }
            return true;
        }

        let enter = dialog_body(ui, (body_height - 46.0).max(90.0), |ui| {
            ui.vertical_centered(|ui| {
                let (rect, button) = ui.allocate_exact_size(vec2(86.0, 86.0), Sense::click());
                let style = ui.style().interact(&button);
                ui.painter().rect(rect, 4.0, style.bg_fill, style.bg_stroke, egui::StrokeKind::Inside);
                let mut preview = ui.new_child(egui::UiBuilder::new().max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)));
                self.artwork.instance_icon(&mut preview, &self.store.root, &form.icon, 80.0);
                if button.clicked() {
                    form.icon_picker = self.open_icon_picker(&form.icon);
                }
                button.on_hover_text("Choose icon");
            });

            let name = ui.add(egui::TextEdit::singleline(&mut form.name)
                .desired_width(ui.available_width()).hint_text("Name"));
            if form.focus_name && !ui.is_sizing_pass() {
                name.request_focus();
                form.focus_name = false;
            }
            ui.separator();
            let group_enter = ui.horizontal(|ui| {
                ui.label("Group");
                let width = ui.available_width();
                let field = new_instance_group_field(ui, &mut form.group, &self.instances, width);
                pressed_enter(ui, &field)
            }).inner;

            group_box(ui, "Instance Copy Options", |ui| {
                let mut options = form.copy_options();
                egui::Grid::new("copy-options-grid")
                    .num_columns(2)
                    .spacing([20.0, 6.0])
                    .min_col_width((ui.available_width() - 20.0) * 0.5)
                    .show(ui, |ui| {
                        for (index, (option, label)) in options.iter_mut().enumerate() {
                            let checkbox = ui.checkbox(option, *label);
                            match *label {
                                "Copy game options" => {
                                    checkbox.on_hover_text("Copy the in-game options like FOV, max framerate, etc.");
                                }
                                "Copy mods" => {
                                    checkbox.on_hover_text("Disabling this keeps the mod loader but omits mods and their configs.");
                                }
                                _ => {}
                            }
                            if index % 2 == 1 { ui.end_row(); }
                        }

                        let mut selected_all = options.iter().all(|(value, _)| **value);
                        ui.label("");
                        if ui.checkbox(&mut selected_all, "Select all").changed() {
                            for (value, _) in options { *value = selected_all; }
                        }
                    });
            });
            group_enter || pressed_enter(ui, &name)
        });

        let name = form.name.trim();
        let ready = !name.is_empty();
        let (ok, cancel, help) = dialog_buttons(ui, |ui| {
            if cfg!(target_os = "macos") {
                let ok = ui.add_enabled(ready, egui::Button::new("OK")).clicked();
                (ok, ui.button("Cancel").clicked(), ui.button("Help").clicked())
            } else {
                let help = ui.button("Help").clicked();
                let cancel = ui.button("Cancel").clicked();
                (ui.add_enabled(ready, egui::Button::new("OK")).clicked(), cancel, help)
            }
        });
        if help {
            ui.ctx().open_url(egui::OpenUrl::new_tab("https://prismlauncher.org/wiki/help-pages/instance-copy"));
        }
        if cancel { return false; }
        if !ready || !(ok || enter) || ui.is_sizing_pass() { return true; }
        match self.store.copy_with_options(&form.instance, name, form.options()) {
            Ok(instance) => {
                self.reload();
                self.select(instance.id);
                self.flash = format!("Copied to {}.", instance.name);
                false
            }
            Err(error) => {
                self.show_error(error);
                true
            }
        }
    }

    fn shortcut_dialog(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        form: &mut ShortcutDraft,
        height: f32,
    ) -> bool {
        if let Some(picker) = &mut form.icon_picker {
            if let Some(accepted) = self.show_icon_picker(ui, picker, height) {
                if accepted {
                    form.icon = picker.picker.selected().to_owned();
                }
                form.icon_picker = None;
            }
            return true;
        }

        let (supported, checking) = if form.has_worlds() {
            let request = self.world_join_support.entry(instance.version.clone()).or_default();
            if matches!(request, Request::Idle) && !ui.is_sizing_pass() {
                let (root, version) = (self.store.root.clone(), instance.version.clone());
                *request = spawn_request(ui.ctx(), &self.tx, move |id| {
                    let result = minecraft::supports_world_join(&root, &version);
                    Event::WorldJoinSupport(version, id, result)
                });
            }
            (request.ready() == Some(&true), matches!(request, Request::Loading(_)))
        } else {
            (false, false)
        };

        match form.show(ui, &instance.name, &self.accounts, supported, checking, |ui, key| {
            self.artwork.instance_icon(ui, &self.store.root, key, 80.0);
        }) {
            ShortcutDialogAction::KeepOpen => true,
            ShortcutDialogAction::Cancel => false,
            ShortcutDialogAction::PickIcon => {
                form.icon_picker = self.open_icon_picker(&form.icon);
                true
            }
            ShortcutDialogAction::Create(request) => match self.create_instance_shortcut(instance, request) {
                Ok(created) => !created,
                Err(error) => {
                    self.show_error(error);
                    true
                }
            },
        }
    }

    fn create_instance_shortcut(&mut self, instance: &Instance, request: ShortcutRequest) -> Result<bool> {
        let Some(path) = request.output_path()? else { return Ok(false) };
        let icons = self.configured_folder(&self.preferences.icons_folder, "icons");
        let icon = shortcut_dialog::save_icon(&self.store.root, &icons, &request.icon)?;
        shortcut::create_with_options(
            &path,
            &self.store.root,
            &instance.id,
            shortcut::ShortcutOptions {
                name: &request.name,
                target: request.target.as_ref(),
                profile: request.profile.as_deref(),
                icon: icon.as_deref(),
            },
        )?;
        self.flash = format!("Created shortcut for {}.", instance.name);
        Ok(true)
    }

    fn choose_group_icon(&mut self, group: &str) {
        let icon = self.group_icons.get(group).cloned().unwrap_or_default();
        if let Some(picker) = self.open_icon_picker(&icon) {
            self.dialog = Some(Dialog::GroupIcon(group.to_owned(), picker));
        }
    }

    fn open_icon_picker(&mut self, key: &str) -> Option<IconPickerDraft> {
        let folder = self.configured_folder(&self.preferences.icons_folder, "icons");
        match IconLibrary::read(folder) {
            Ok(library) => {
                self.artwork.clear_custom_cache();
                let key = if key == "default" { "grass" } else { key };
                Some(IconPickerDraft::new(library, key.to_owned()))
            }
            Err(error) => {
                self.show_error(error.context("Reading instance icons"));
                None
            }
        }
    }

    fn refresh_icon_picker(&mut self, draft: &mut IconPickerDraft) {
        draft.last_scan = Instant::now();
        self.artwork.clear_custom_cache();
        match IconLibrary::read(draft.library.root().to_owned()) {
            Ok(library) => {
                draft.library = library;
                draft.update_entries();
            }
            Err(error) => self.show_error(error.context("Reading instance icons")),
        }
    }

    fn import_picker_icons(&mut self, draft: &mut IconPickerDraft, paths: Vec<PathBuf>) {
        let mut first = None;
        let mut errors = Vec::new();
        for path in paths {
            match draft.library.import(&path) {
                Ok(key) => { first.get_or_insert(key); }
                Err(error) => errors.push(format!("{}: {error:#}", path.display())),
            }
        }
        if let Some(key) = first {
            self.refresh_icon_picker(draft);
            draft.picker.select(key);
        }
        if !errors.is_empty() {
            self.show_error(anyhow::anyhow!("Could not add icons\n{}", errors.join("\n")));
        }
    }

    fn show_icon_picker(&mut self, ui: &mut Ui, draft: &mut IconPickerDraft, height: f32) -> Option<bool> {
        // Reconcile edits made from Open Folder without scanning on every frame.
        if draft.last_scan.elapsed() >= Duration::from_secs(1) {
            draft.last_scan = Instant::now();
            if let Ok(library) = IconLibrary::read(draft.library.root().to_owned())
                && library != draft.library
            {
                draft.library = library;
                draft.update_entries();
                self.artwork.clear_custom_cache();
            }
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let action = draft.picker.show(ui, &draft.entries, height, |ui, key, size| {
            self.artwork.instance_icon(ui, &self.store.root, key, size);
        })?;
        match action {
            IconPickerAction::Accept => return Some(true),
            IconPickerAction::Cancel => return Some(false),
            IconPickerAction::Add => {
                if let Some(paths) = rfd::FileDialog::new()
                    .set_title("Select Icons")
                    .add_filter("Icons", &["svg", "png", "ico", "gif", "jpg", "jpeg", "webp"])
                    .pick_files()
                {
                    self.import_picker_icons(draft, paths);
                }
            }
            IconPickerAction::Drop(paths) => self.import_picker_icons(draft, paths),
            IconPickerAction::Remove => {
                match draft.library.remove(draft.picker.selected()) {
                    Ok(()) => {
                        self.refresh_icon_picker(draft);
                        if !draft.entries.iter().any(|entry| entry.key == draft.picker.selected()) {
                            draft.picker.select(String::new());
                        }
                    }
                    Err(error) => self.show_error(error.context("Removing icon")),
                }
            }
            IconPickerAction::OpenFolder => match draft.library.open_directory(draft.picker.selected()) {
                Ok(directory) => self.open(&directory),
                Err(error) => self.show_error(error.context("Opening icon folder")),
            },
        }
        None
    }

    fn remove_group_icon(&mut self, group: &str) {
        self.save_group_icon(group, "");
    }

    fn save_group_icon(&mut self, group: &str, icon: &str) -> bool {
        match self.store.set_group_icon(group, icon) {
            Ok(()) => {
                if icon.is_empty() {
                    self.group_icons.remove(group);
                } else {
                    self.group_icons.insert(group.to_owned(), icon.to_owned());
                }
                true
            }
            Err(error) => {
                self.show_error(error.context("Saving group icon"));
                false
            }
        }
    }

    fn new_instance(&mut self, ui: &mut Ui, form: &mut NewForm, body_height: f32) -> bool {
        let mut enter = false;
        let mut configure_curseforge = false;
        if let Some(draft) = &mut form.icon_picker {
            if let Some(accepted) = self.show_icon_picker(ui, draft, body_height) {
                if accepted {
                    form.icon = draft.picker.selected().to_owned();
                    form.icon_customized = true;
                }
                form.icon_picker = None;
            }
            return true;
        }

        let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let dark = ui.visuals().dark_mode;
        let frame_border = Stroke::new(
            1.0_f32,
            if dark {
                Color32::from_rgb(76, 76, 76)
            } else {
                Color32::from_rgb(197, 197, 197)
            },
        );
        let control_border = Stroke::new(
            1.0_f32,
            if dark {
                Color32::from_rgb(92, 92, 92)
            } else {
                Color32::from_rgb(165, 165, 165)
            },
        );
        {
            let style = ui.style_mut();
            style
                .text_styles
                .insert(egui::TextStyle::Body, FontId::proportional(12.5));
            style
                .text_styles
                .insert(egui::TextStyle::Button, FontId::proportional(12.5));
            let visuals = &mut style.visuals;
            visuals.selection.bg_fill = highlight_bg;
            visuals.widgets.noninteractive.bg_stroke = frame_border;
            visuals.widgets.inactive.bg_fill = if dark {
                Color32::from_rgb(56, 56, 56)
            } else {
                Color32::from_rgb(245, 245, 245)
            };
            visuals.widgets.inactive.bg_stroke = control_border;
            visuals.widgets.inactive.corner_radius = CornerRadius::same(2);
            visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, highlight_bg);
            visuals.widgets.hovered.corner_radius = CornerRadius::same(2);
            visuals.widgets.active.corner_radius = CornerRadius::same(2);
        }
        let dialog_top = ui.cursor().top();
        let show_location = !self.preferences.additional_instance_dirs.is_empty();

        // Top Section: 80x80 icon button + Name + Group (+ Location when additional dirs configured)
        ui.horizontal(|ui| {
            let (rect, icon_resp) = ui.allocate_exact_size(vec2(86.0, 86.0), Sense::click());
            let bg = if icon_resp.hovered() {
                ui.visuals().widgets.hovered.bg_fill
            } else {
                ui.visuals().widgets.inactive.bg_fill
            };
            ui.painter().rect_filled(rect, 3.0, bg);
            ui.painter().rect_stroke(
                rect,
                3.0,
                control_border,
                egui::StrokeKind::Inside,
            );
            let mut icon_child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
            );
            if let Some(tex) = form.suggested_icon_texture() {
                let size = tex.size_vec2();
                let scale = (72.0 / size.x.max(size.y).max(1.0)).min(72.0);
                let draw_size = size * scale;
                let draw_rect = egui::Rect::from_center_size(icon_child.max_rect().center(), draw_size);
                icon_child.painter().image(
                    tex.id(),
                    draw_rect,
                    egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            } else {
                self.artwork
                    .instance_icon(&mut icon_child, &self.store.root, &form.icon, 76.0);
            }
            if icon_resp.clicked() {
                form.icon_picker = self.open_icon_picker(&form.icon);
            }
            icon_resp.on_hover_text("Click to choose icon");

            ui.add_space(2.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                // Center 2 rows (52px) or 3 rows (81px) vertically beside the 86x86 icon
                let top_pad = if show_location { 2.0 } else { 15.0 };
                ui.add_space(top_pad);
                let label_w = if show_location { 54.0 } else { 42.0 };
                let field_width = (ui.available_width() - label_w - 6.0).max(90.0);
                // Name row
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_sized([label_w, 23.0], egui::Label::new("Name:"));
                    let name_edit = form.name_input(ui, field_width);
                    enter |= pressed_enter(ui, &name_edit);
                });
                // Group row
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_sized([label_w, 23.0], egui::Label::new("Group:"));
                    let edit = new_instance_group_field(ui, &mut form.group, &self.instances, field_width);
                    enter |= pressed_enter(ui, &edit);
                });
                // Location row (NewInstanceDialog.cpp: hidden unless AdditionalInstanceDirs is non-empty)
                if show_location {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.spacing_mut().interact_size.y = 23.0;
                        ui.add_sized([label_w, 23.0], egui::Label::new("Location:"));
                        let directory = self.store.instances_dir();
                        let location = directory.strip_prefix(&self.store.root).unwrap_or(directory);
                        let default_label = format!("Default ({})", location.display());
                        let selected_label = if form.selected_inst_dir.is_empty() {
                            default_label.clone()
                        } else {
                            form.selected_inst_dir.clone()
                        };
                        egui::ComboBox::from_id_salt("new_instance_location")
                            .icon(crate::ui::browser_ui::combo_chevron_icon)
                            .width(field_width)
                            .selected_text(selected_label)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut form.selected_inst_dir,
                                    String::new(),
                                    &default_label,
                                );
                                for dir in &self.preferences.additional_instance_dirs {
                                    ui.selectable_value(&mut form.selected_inst_dir, dir.clone(), dir);
                                }
                            })
                            .response
                            .on_hover_text(if form.selected_inst_dir.is_empty() {
                                directory.display().to_string()
                            } else {
                                form.selected_inst_dir.clone()
                            });
                    });
                }
            });
        });

        ui.add_space(5.0);
        ui.separator();
        ui.add_space(5.0);

        // PageContainer Grid: Framed left sidebar spanning down alongside content + footer
        let header_used = (ui.cursor().top() - dialog_top).max(90.0);
        let container_height = (body_height - header_used).max(364.0);
        let footer_height = 29.0;
        let tab_body_height = (container_height - footer_height).max(200.0);

        let mut footer_action = (false, false, false);
        let mut selected_template: Option<PathBuf> = None;

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), container_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                const PAGE_LIST_WIDTH: f32 = 134.0;
                const PAGE_ROW_HEIGHT: f32 = 40.0;
                egui::Frame::new()
                    .fill(base_bg)
                    .stroke(frame_border)
                    .corner_radius(0.0)
                    .inner_margin(Margin::same(1))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            let inner_w = PAGE_LIST_WIDTH - 4.0;
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.set_min_height((container_height - 4.0).max(360.0));
                            for (tab, name, icon_key) in [
                                (NewInstanceTab::Custom, "Custom", "minecraft"),
                                (NewInstanceTab::Import, "Import", "viewfolder"),
                                (NewInstanceTab::AtLauncher, "ATLauncher", "atlauncher"),
                                (NewInstanceTab::CurseForge, "CurseForge", "flame"),
                                (NewInstanceTab::Ftb, "FTB", "ftb_logo"),
                                (NewInstanceTab::FtbLegacy, "FTB Legacy", "ftb_logo"),
                                (NewInstanceTab::FtbAppImport, "FTB App Import", "ftb_logo"),
                                (NewInstanceTab::Modrinth, "Modrinth", "modrinth"),
                                (NewInstanceTab::Technic, "Technic", "technic"),
                            ] {
                                let is_selected = form.tab == tab;
                                let (rect, resp) = ui.allocate_exact_size(
                                    vec2(inner_w, PAGE_ROW_HEIGHT),
                                    Sense::click(),
                                );
                                let painter = ui.painter().with_clip_rect(rect);
                                if is_selected {
                                    painter.rect_filled(rect, 0.0, highlight_bg);
                                } else if resp.hovered() {
                                    painter.rect_filled(rect, 0.0, ui.visuals().widgets.hovered.bg_fill);
                                }
                                let icon_rect = egui::Rect::from_min_size(
                                    pos2(rect.left() + 6.0, rect.center().y - 12.0),
                                    vec2(24.0, 24.0),
                                );
                                if let Some(tex) = self.artwork.glyphs.get(icon_key) {
                                    painter.image(
                                        tex.id(),
                                        icon_rect,
                                        egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                        Color32::WHITE,
                                    );
                                }
                                let text_color = if is_selected {
                                    highlight_fg
                                } else {
                                    ui.visuals().text_color()
                                };
                                painter.text(
                                    pos2(rect.left() + 36.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    name,
                                    FontId::proportional(12.5),
                                    text_color,
                                );
                                if resp.clicked() {
                                    if form.tab == NewInstanceTab::Ftb && tab != NewInstanceTab::Ftb {
                                        form.ftb.close_page();
                                    }
                                    form.tab = tab;
                                    if !form.name_customized {
                                        form.name = match tab {
                                            NewInstanceTab::Custom => form.version.clone(),
                                            NewInstanceTab::Import => form.archive.as_ref()
                                                .map(ArchiveInput::suggested_name)
                                                .unwrap_or_default(),
                                            _ => String::new(),
                                        };
                                    }
                                }
                            }
                        });
                    });

                // Right Column: Active Page Content + Right-Aligned Footer
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let right_width = ui.available_width().max(100.0);
                    ui.set_width(right_width);
                    ui.set_max_width(right_width);

                    ui.allocate_ui_with_layout(
                        vec2(right_width, tab_body_height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(right_width);
                            ui.set_max_width(right_width);
                            ui.set_min_height(tab_body_height);
                            ui.set_max_height(tab_body_height);
                            let header_top = ui.cursor().top();
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add_space(4.0);
                            ui.label(RichText::new(form.tab.title()).size(15.0).strong());
                            ui.add_space(4.0);
                            let body_height = (tab_body_height - (ui.cursor().top() - header_top)).max(160.0);
                            match form.tab {
                                NewInstanceTab::Custom => {
                                    enter |= self.render_custom_tab(ui, form, body_height);
                                }
                                NewInstanceTab::Import => {
                                    ui.add_space(4.0);
                                    enter |= self.render_import_tab(ui, form);
                                }
                                NewInstanceTab::Modrinth => {
                                    form.modrinth.show(ui, &self.tx, &mut form.platform_search, body_height);
                                    if !form.name_customized {
                                        form.name = form.modrinth.selection()
                                            .map(|(project, _)| project.title.clone())
                                            .unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::AtLauncher => {
                                    form.atl.show(ui, &self.tx, &mut form.platform_search, body_height);
                                    if !form.name_customized {
                                        form.name = form.atl.selection()
                                            .map(|(pack, _)| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::CurseForge => match &mut form.flame {
                                    Ok(browser) => {
                                        browser.show(ui, &self.tx, &mut form.platform_search, body_height);
                                        if !form.name_customized {
                                            form.name = browser.selected_pack()
                                                .map(|(project, _)| project.name.clone())
                                                .unwrap_or_default();
                                        }
                                    }
                                    Err(error) => {
                                        ui.add_space(6.0);
                                        ui.label(error.as_str());
                                        ui.add_space(6.0);
                                        configure_curseforge = ui.button("Open Services Settings").clicked();
                                    }
                                },
                                NewInstanceTab::FtbAppImport => {
                                    let folder_icon = self.artwork.glyphs.get("viewfolder");
                                    if form.ftb_app.show(ui, &self.tx, &mut form.platform_search,
                                        &mut self.preferences.ftb_app_instances_path, folder_icon, body_height)
                                    {
                                        self.save_preferences();
                                    }
                                    if !form.name_customized {
                                        form.name = form.ftb_app.selection()
                                            .map(|pack| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::Ftb => {
                                    form.ftb.show(ui, &self.tx, &mut form.platform_search, body_height);
                                    if !form.name_customized {
                                        form.name = form.ftb.selection()
                                            .map(|(pack, _)| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::FtbLegacy => {
                                    form.ftb_legacy.show(ui, &self.tx, &self.store.root, &mut form.platform_search, body_height);
                                    if !form.name_customized {
                                        form.name = form.ftb_legacy.install_selection()
                                            .map(|(pack, _)| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::Technic => {
                                    form.technic.show(ui, &self.tx, &mut form.platform_search,
                                        &self.preferences.technic_client_id, body_height);
                                    if !form.name_customized {
                                        form.name = form.technic.install_selection()
                                            .map(|(pack, _)| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                            }
                        },
                    );

                    if configure_curseforge {
                        return;
                    }

                    let ready = self.modpack_install.is_none() && match form.tab {
                        NewInstanceTab::Custom => {
                            !form.name.trim().is_empty()
                                && !form.version.trim().is_empty()
                                && (form.mod_loader == ModLoaderChoice::None
                                    || (!form.loaders_loading
                                        && (!form.loader_version.trim().is_empty()
                                            || form.available_loaders.is_empty())))
                        }
                        NewInstanceTab::Import => form.archive.is_some(),
                        NewInstanceTab::Modrinth => form.modrinth.selection().is_some(),
                        NewInstanceTab::AtLauncher => form.atl.install_selection().is_some(),
                        NewInstanceTab::CurseForge => form.flame.as_ref().ok().and_then(FlameBrowser::selected_pack).is_some(),
                        NewInstanceTab::FtbAppImport => form.ftb_app.selection().is_some(),
                        NewInstanceTab::Ftb => form.ftb.selection().is_some(),
                        NewInstanceTab::FtbLegacy => form.ftb_legacy.install_selection().is_some(),
                        NewInstanceTab::Technic => form.technic.install_selection().is_some(),
                    };

                    ui.add_space(5.0);
                    footer_action = ui.allocate_ui_with_layout(
                        vec2(right_width, 24.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            if form.tab == NewInstanceTab::Custom {
                                let directory = self.instance_template_directory().filter(|path| path.is_dir());
                                let mut selected = directory.is_some() && form.use_instance_template;
                                let resp = ui.add_enabled_ui(directory.is_some(), |ui| {
                                    let r = prism_checkbox(ui, &mut selected, "Use instance template");
                                    if r.changed() {
                                        form.use_instance_template = selected;
                                    }
                                    r
                                }).inner;
                                resp.on_disabled_hover_text("Template directory does not exist.");
                                selected_template = directory;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.spacing_mut().button_padding = vec2(8.0, 4.0);
                                let btn_size = vec2(78.0, 24.0);
                                let help = ui.add(egui::Button::new("Help").min_size(btn_size)).clicked();
                                let cancel = ui.add(egui::Button::new("Cancel").min_size(btn_size)).clicked();
                                let ok = ui
                                    .add_enabled(ready, egui::Button::new("OK").min_size(btn_size))
                                    .clicked();
                                (help, cancel, ok && ready)
                            })
                            .inner
                        },
                    ).inner;
                });
            },
        );

        if configure_curseforge && !ui.is_sizing_pass() {
            self.settings_backup = Some(self.preferences.clone());
            self.dialog = Some(Dialog::Settings(SettingPage::Services));
            return false;
        }

        let ready = self.modpack_install.is_none() && match form.tab {
            NewInstanceTab::Custom => {
                !form.name.trim().is_empty()
                    && !form.version.trim().is_empty()
                    && (form.mod_loader == ModLoaderChoice::None
                        || (!form.loaders_loading
                            && (!form.loader_version.trim().is_empty()
                                || form.available_loaders.is_empty())))
            }
            NewInstanceTab::Import => form.archive.is_some(),
            NewInstanceTab::Modrinth => form.modrinth.selection().is_some(),
            NewInstanceTab::AtLauncher => form.atl.install_selection().is_some(),
            NewInstanceTab::CurseForge => form.flame.as_ref().ok().and_then(FlameBrowser::selected_pack).is_some(),
            NewInstanceTab::FtbAppImport => form.ftb_app.selection().is_some(),
            NewInstanceTab::Ftb => form.ftb.selection().is_some(),
            NewInstanceTab::FtbLegacy => form.ftb_legacy.install_selection().is_some(),
            NewInstanceTab::Technic => form.technic.install_selection().is_some(),
        };
        let template = selected_template;
        let (help, cancel, ok) = footer_action;

        if help {
            let url = match form.tab {
                NewInstanceTab::Modrinth => "https://prismlauncher.org/wiki/help-pages/Modrinth-platform",
                NewInstanceTab::AtLauncher => "https://prismlauncher.org/wiki/help-pages/ATL-platform",
                NewInstanceTab::CurseForge => "https://prismlauncher.org/wiki/help-pages/Flame-platform",
                NewInstanceTab::FtbAppImport => "https://prismlauncher.org/wiki/help-pages/FTB-import",
                NewInstanceTab::Ftb => "https://prismlauncher.org/wiki/help-pages/FTB-platform",
                NewInstanceTab::FtbLegacy => "https://prismlauncher.org/wiki/help-pages/FTB-legacy",
                NewInstanceTab::Technic => "https://prismlauncher.org/wiki/help-pages/Technic-platform",
                _ => WIKI,
            };
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
        if cancel {
            return false;
        }
        if !(ok || ready && enter) {
            return true;
        }
        let mut prefs_dirty = false;
        if self.preferences.last_new_instance_group != form.group {
            self.preferences.last_new_instance_group.clone_from(&form.group);
            prefs_dirty = true;
        }
        if self.preferences.last_used_inst_dir != form.selected_inst_dir {
            self.preferences.last_used_inst_dir.clone_from(&form.selected_inst_dir);
            prefs_dirty = true;
        }
        if prefs_dirty {
            self.save_preferences();
        }

        if form.tab == NewInstanceTab::Import {
            let Some(input) = form.archive.take() else {
                return true;
            };
            let name = form.name.trim().to_owned();
            let group = form.group.clone();
            let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
            match input {
                ArchiveInput::Local(path) => self.start_local_import(ui.ctx(), path, name, group, icon),
                ArchiveInput::Remote(url) => self.confirm_remote_import(url, name, group, icon),
                ArchiveInput::CurseForge { project_id, file_id } => {
                    let name = if form.name_customized { name } else { String::new() };
                    self.import_curseforge_link(ui.ctx(), project_id, file_id, name, group, icon);
                }
                ArchiveInput::Modrinth(_) => {
                    form.set_archive_input(input);
                    return true;
                }
            }
            return false;
        }

        if form.tab == NewInstanceTab::Modrinth {
            let Some((project, version)) = form.modrinth.selection() else { return true };
            let name = if form.name.trim().is_empty() {
                project.title.clone()
            } else {
                form.name.trim().to_owned()
            };
            let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
            self.start_modrinth_install(
                ui.ctx(), name, form.group.clone(), icon, project, version,
            );
            return false;
        }
        if form.tab == NewInstanceTab::CurseForge {
            let Some((project, version)) = form.flame.as_ref().ok().and_then(FlameBrowser::selected_pack) else {
                return true;
            };
            let name = if form.name.trim().is_empty() {
                project.name.clone()
            } else {
                form.name.trim().to_owned()
            };
            self.start_curseforge_install(
                ui.ctx(), name, form.group.clone(),
                if form.icon_customized { form.icon.clone() } else { Default::default() },
                project, version,
            );
            return false;
        }
        if form.tab == NewInstanceTab::AtLauncher {
            let Some((pack, release, source)) = form.atl.install_selection() else { return true };
            let name = if form.name.trim().is_empty() { pack.name.clone() } else { form.name.trim().to_owned() };
            let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
            self.start_atlauncher_install(
                ui.ctx(), name, form.group.clone(), icon, pack.clone(), release.clone(), source.clone(),
            );
            return false;
        }
        if form.tab == NewInstanceTab::FtbAppImport {
            let Some(pack) = form.ftb_app.selection() else { return true };
            let name = if form.name.trim().is_empty() { pack.name.clone() } else { form.name.trim().to_owned() };
            let icon = form.icon_customized.then(|| form.icon.clone());
            self.start_ftb_app_import(ui.ctx(), pack.clone(), name, form.group.clone(), icon);
            return false;
        }
        if form.tab == NewInstanceTab::Ftb {
            let Some((pack, release)) = form.ftb.selection() else { return true };
            let name = if form.name.trim().is_empty() { pack.name.clone() } else { form.name.trim().to_owned() };
            let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
            self.start_ftb_install(ui.ctx(), name, form.group.clone(), icon, pack.clone(), release.clone());
            return false;
        }
        if form.tab == NewInstanceTab::FtbLegacy {
            let Some((pack, version)) = form.ftb_legacy.install_selection() else { return true };
            let name = if form.name.trim().is_empty() {
                pack.name.clone()
            } else {
                form.name.trim().to_owned()
            };
            let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
            self.start_legacy_ftb_install(ui.ctx(), name, form.group.clone(), icon, pack.clone(), version.to_owned());
            return false;
        }
        if form.tab == NewInstanceTab::Technic {
            let Some((pack, version)) = form.technic.install_selection() else { return true };
            let name = if form.name.trim().is_empty() { pack.name.clone() } else { form.name.trim().to_owned() };
            let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
            self.start_technic_install(ui.ctx(), name, form.group.clone(), icon, pack.clone(), version.to_owned());
            return false;
        }

        let loader = form
            .mod_loader
            .uid()
            .filter(|_| !form.loader_version.trim().is_empty())
            .map(|uid| (uid, form.loader_version.trim()));
        let template = template.as_deref().filter(|_| form.use_instance_template);
        let result = if form.selected_inst_dir.trim().is_empty() {
            self.store.create_with_loader(
                form.name.trim(), &form.group, form.version.trim(), &form.icon, loader, template,
            )
        } else {
            let custom_dir = PathBuf::from(form.selected_inst_dir.trim());
            Store::with_instances_dir(self.store.root.clone(), custom_dir).and_then(|target_store| {
                target_store.create_with_loader(
                    form.name.trim(), &form.group, form.version.trim(), &form.icon, loader, template,
                )
            })
        };
        match result {
            Ok(instance) => {
                self.reload();
                self.select(instance.id);
                self.flash = format!("Added {}.", instance.name);
                false
            }
            Err(error) => {
                self.show_error(error);
                true
            }
        }
    }

    fn render_custom_tab(&mut self, ui: &mut Ui, form: &mut NewForm, body_height: f32) -> bool {
        let top = ui.cursor().top();
        ui.spacing_mut().item_spacing.y = 0.0;
        let frame_avail = (body_height - (ui.cursor().top() - top)).max(0.0);
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        egui::Frame::new()
            .fill(ui.visuals().panel_fill)
            .stroke(border)
            .corner_radius(0.0)
            .inner_margin(Margin::same(7))
            .show(ui, |ui| {
                let content_height = (frame_avail - 16.0).max(0.0);
                ui.set_min_height(content_height);
                let section_height = ((content_height - 16.0) * 0.5).clamp(158.0, 280.0);
                egui::ScrollArea::vertical()
                    .id_salt("new_instance_custom_scroll")
                    .auto_shrink([false, false])
                    .min_scrolled_height(content_height)
                    .max_height(content_height.min(ui.available_height()))
                    .show(ui, |ui| self.render_custom_selection(ui, form, section_height))
                    .inner
            })
            .inner
    }

    fn render_custom_selection(&mut self, ui: &mut Ui, form: &mut NewForm, section_height: f32) -> bool {
        if form.loader_request_id == 0
            && !self.versions.is_empty()
            && !form.version.trim().is_empty()
            && form.mod_loader.uid().is_some()
            && !ui.is_sizing_pass()
        {
            self.load_loaders(ui.ctx(), form);
        }
        let mut enter = false;
        let star_tex_id = self.artwork.glyphs.get("star").map(|t| t.id());
        const PANEL_WIDTH: f32 = 108.0;
        let content_width = (ui.available_width() - 2.0).max(290.0);
        let right_pitch_gap = ((section_height - 156.0) / 8.0).clamp(2.0, 5.0);
        ui.spacing_mut().item_spacing.y = 0.0;

        // Top Section: Minecraft VersionSelectWidget + Filter QGroupBox + Refresh
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let table_width = (content_width - PANEL_WIDTH - 6.0).max(170.0);
            let visible: Vec<usize> = self.filter_versions(form);
            let latest_release_id = self
                .versions
                .iter()
                .find(|v| v.kind == "release")
                .map(|v| v.id.as_str());
            let prev_version = form.version.clone();

            let outcome = Self::render_version_select_widget(
                ui,
                "custom_versions_table",
                table_width,
                section_height,
                &mut form.version,
                &mut form.search,
                visible.len(),
                |idx| {
                    let v = &self.versions[visible[idx]];
                    VersionTableCell {
                        version: &v.id,
                        release_time: &v.release_time,
                        kind: &v.kind,
                        recommended: latest_release_id == Some(v.id.as_str()),
                    }
                },
                self.versions_loading,
                self.version_error.as_deref(),
                "No versions are currently available.",
                star_tex_id,
                self.version_error.is_some() && self.versions.is_empty(),
            );
            enter |= outcome.manual_enter;
            if outcome.retry_clicked {
                self.load_versions(ui.ctx());
            }
            if outcome.search_changed {
                let updated = self.filter_versions(form);
                if let Some(&first_idx) = updated.first() {
                    form.version = self.versions[first_idx].id.clone();
                }
            }
            if form.version != prev_version && form.mod_loader.uid().is_some() {
                self.load_loaders(ui.ctx(), form);
            }

            // Filter QGroupBox + Refresh Column
            ui.vertical(|ui| {
                ui.set_width(PANEL_WIDTH);
                ui.spacing_mut().item_spacing.y = 0.0;
                let col_top = ui.cursor().top();
                prism_group_box(ui, "Filter", PANEL_WIDTH, right_pitch_gap, |ui| {
                    prism_checkbox(ui, &mut form.filter_releases, "Releases");
                    prism_checkbox(ui, &mut form.filter_snapshots, "Snapshots");
                    prism_checkbox(ui, &mut form.filter_betas, "Betas");
                    prism_checkbox(ui, &mut form.filter_alphas, "Alphas");
                    prism_checkbox(ui, &mut form.filter_experiments, "Experiments");
                });
                let spacer = (col_top + section_height - ui.cursor().top() - 23.0).max(5.0);
                ui.add_space(spacer);
                if ui
                    .add_sized([PANEL_WIDTH, 23.0], egui::Button::new("Refresh"))
                    .clicked()
                {
                    self.load_versions(ui.ctx());
                }
            });
        });

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        // Bottom Section: Mod Loader VersionSelectWidget + Mod Loader QGroupBox + Refresh
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let table_width = (content_width - PANEL_WIDTH - 6.0).max(170.0);
            let visible_loaders: Vec<usize> = if form.mod_loader == ModLoaderChoice::None
                || form.version.trim().is_empty()
            {
                Vec::new()
            } else {
                filter_loader_versions(&form.available_loaders, &form.loader_search)
            };
            let empty_msg = if form.version.trim().is_empty() {
                "No Minecraft version is selected.".to_owned()
            } else if form.mod_loader == ModLoaderChoice::None {
                "No mod loader is selected.".to_owned()
            } else {
                format!(
                    "No versions are currently available for Minecraft {}",
                    form.version.trim()
                )
            };

            let loader_outcome = Self::render_version_select_widget(
                ui,
                "custom_loader_versions_table",
                table_width,
                section_height,
                &mut form.loader_version,
                &mut form.loader_search,
                visible_loaders.len(),
                |idx| {
                    let info = &form.available_loaders[visible_loaders[idx]];
                    VersionTableCell {
                        version: &info.version,
                        release_time: &info.release_time,
                        kind: &info.kind,
                        recommended: info.recommended,
                    }
                },
                form.loaders_loading,
                None,
                &empty_msg,
                star_tex_id,
                false,
            );
            if loader_outcome.search_changed {
                let updated = filter_loader_versions(&form.available_loaders, &form.loader_search);
                form.loader_version = updated
                    .first()
                    .map(|&idx| form.available_loaders[idx].version.clone())
                    .unwrap_or_default();
            }

            // Mod Loader QGroupBox + Refresh Column
            ui.vertical(|ui| {
                ui.set_width(PANEL_WIDTH);
                ui.spacing_mut().item_spacing.y = 0.0;
                let col_top = ui.cursor().top();
                prism_group_box(ui, "Mod Loader", PANEL_WIDTH, right_pitch_gap, |ui| {
                    for loader in std::iter::once(ModLoaderChoice::None).chain(ModLoaderChoice::INSTALLABLE) {
                        let prev = form.mod_loader;
                        if prism_radio(ui, &mut form.mod_loader, loader, loader.name()).changed()
                            && form.mod_loader != prev
                        {
                            self.load_loaders(ui.ctx(), form);
                        }
                    }
                });
                let spacer = (col_top + section_height - ui.cursor().top() - 23.0).max(5.0);
                ui.add_space(spacer);
                let can_refresh =
                    form.mod_loader.uid().is_some() && !form.version.trim().is_empty();
                let mut refresh_clicked = false;
                ui.add_enabled_ui(can_refresh, |ui| {
                    refresh_clicked = ui
                        .add_sized([PANEL_WIDTH, 23.0], egui::Button::new("Refresh"))
                        .clicked();
                });
                if refresh_clicked {
                    self.load_loaders(ui.ctx(), form);
                }
            });
        });

        if form.update_custom_name() {
            ui.ctx().request_repaint();
        }
        enter
    }

    #[allow(clippy::too_many_arguments)]
    fn render_version_select_widget<'a>(
        ui: &mut Ui,
        id_salt: &str,
        width: f32,
        section_height: f32,
        selected_version: &mut String,
        search: &mut String,
        row_count: usize,
        row_at: impl Fn(usize) -> VersionTableCell<'a>,
        loading: bool,
        error: Option<&str>,
        empty_message: &str,
        star_tex_id: Option<egui::TextureId>,
        allow_manual_entry: bool,
    ) -> VersionSelectOutcome {
        const HEADER_H: f32 = 21.0;
        const ROW_H: f32 = 19.0;
        const SEARCH_H: f32 = 23.0;
        const ICON_SLOT_W: f32 = 20.0;

        let mut outcome = VersionSelectOutcome::default();
        let search_id = Id::new(format!("{id_salt}_search"));
        let scroll_reset_id = Id::new((id_salt, "scroll_reset"));
        let mut reset_scroll = ui
            .ctx()
            .data_mut(|d| d.get_temp::<bool>(scroll_reset_id).unwrap_or(false));
        if reset_scroll {
            ui.ctx().data_mut(|d| d.insert_temp(scroll_reset_id, false));
        }

        let mut key_selected: Option<String> = None;
        if row_count > 0 && ui.ctx().memory(|m| m.has_focus(search_id)) {
            let mut arrow_delta: isize = 0;
            ui.ctx().input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    arrow_delta = 1;
                } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    arrow_delta = -1;
                }
            });
            if arrow_delta != 0 {
                let current_idx = (0..row_count).find(|&idx| row_at(idx).version == *selected_version);
                let next_idx = match current_idx {
                    Some(idx) => (idx as isize + arrow_delta).clamp(0, row_count as isize - 1) as usize,
                    None => 0,
                };
                let next_ver = row_at(next_idx).version.to_owned();
                if *selected_version != next_ver {
                    *selected_version = next_ver.clone();
                    key_selected = Some(next_ver);
                }
            }
        }

        let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());
        let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        let header_bg = if ui.visuals().dark_mode {
            Color32::from_rgb(58, 58, 58)
        } else {
            Color32::from_rgb(240, 240, 240)
        };
        let table_height = (section_height - SEARCH_H - 7.0).max(106.0);

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            ui.set_width(width);
            egui::Frame::new()
                .fill(base_bg)
                .stroke(border)
                .corner_radius(0.0)
                .inner_margin(Margin::ZERO)
                .show(ui, |ui| {
                    let inner_w = (width - 2.0).max(120.0);
                    let released_w = 78.0_f32.min(inner_w * 0.24);
                    let type_w = 58.0_f32.min(inner_w * 0.18);
                    let version_w = (inner_w - released_w - type_w).max(60.0);

                    ui.set_width(inner_w);
                    ui.set_min_height((table_height - 2.0).max(80.0));
                    ui.spacing_mut().item_spacing.y = 0.0;

                    // Header Strip (Version | Released | Type)
                    let (header_rect, _) =
                        ui.allocate_exact_size(vec2(inner_w, HEADER_H), Sense::hover());
                    let col0_x = header_rect.left();
                    let col1_x = col0_x + version_w;
                    let col2_x = col1_x + released_w;
                    {
                        let hp = ui.painter().with_clip_rect(header_rect);
                        hp.rect_filled(header_rect, 0.0, header_bg);
                        hp.hline(header_rect.x_range(), header_rect.bottom(), border);
                        let div_y = (header_rect.top() + 3.0)..=(header_rect.bottom() - 3.0);
                        hp.vline(col1_x, div_y.clone(), border);
                        hp.vline(col2_x, div_y, border);
                        let header_fg = ui.visuals().text_color();
                        let font = FontId::proportional(12.5);
                        for (x, max_x, title) in [
                            (col0_x, col1_x - 4.0, "Version"),
                            (col1_x, col2_x - 4.0, "Released"),
                            (col2_x, header_rect.right() - 4.0, "Type"),
                        ] {
                            let clip = egui::Rect::from_min_max(
                                pos2(x, header_rect.top()),
                                pos2(max_x.max(x + 1.0), header_rect.bottom()),
                            );
                            ui.painter().with_clip_rect(clip).text(
                                pos2(x + 6.0, header_rect.center().y),
                                Align2::LEFT_CENTER,
                                title,
                                font.clone(),
                                header_fg,
                            );
                        }
                    }

                    let body_h = (table_height - HEADER_H - 2.0).max(60.0);
                    let mut clicked: Option<String> = None;

                    if row_count == 0 {
                        let (body_rect, _) =
                            ui.allocate_exact_size(vec2(inner_w, body_h), Sense::hover());
                        if let Some(err) = error {
                            let mut err_ui = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(body_rect.shrink(8.0))
                                    .layout(Layout::top_down(Align::Center)),
                            );
                            err_ui.colored_label(ui.visuals().error_fg_color, err);
                            err_ui.add_space(4.0);
                            if err_ui.button("Retry loading Minecraft versions").clicked() {
                                outcome.retry_clicked = true;
                            }
                            if allow_manual_entry {
                                err_ui.add_space(4.0);
                                err_ui.horizontal(|ui| {
                                    ui.label("Version:");
                                    let edit = ui.add(
                                        egui::TextEdit::singleline(selected_version)
                                            .hint_text("e.g. 1.21.4"),
                                    );
                                    outcome.manual_enter |= pressed_enter(ui, &edit);
                                });
                            }
                        } else if !loading {
                            paint_info_label(ui, body_rect, base_bg, empty_message, 16.5);
                        }
                    } else {
                        let mut scroll = egui::ScrollArea::vertical()
                            .id_salt(id_salt)
                            .max_height(body_h)
                            .min_scrolled_height(body_h)
                            .auto_shrink([false, false]);
                        if reset_scroll {
                            scroll = scroll.vertical_scroll_offset(0.0);
                            reset_scroll = false;
                        }
                        let _ = reset_scroll;
                        scroll.show_rows(ui, ROW_H, row_count, |ui, range| {
                            ui.set_width(inner_w);
                            for idx in range {
                                let cell = row_at(idx);
                                let is_selected = *selected_version == cell.version;
                                let (row_rect, resp) =
                                    ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                                if key_selected.as_deref() == Some(cell.version) {
                                    resp.scroll_to_me(Some(Align::Center));
                                }
                                let painter = ui.painter().with_clip_rect(row_rect);
                                let row_bg = if is_selected {
                                    highlight_bg
                                } else if resp.hovered() {
                                    ui.visuals().widgets.hovered.bg_fill
                                } else if idx % 2 == 1 {
                                    alt_bg
                                } else {
                                    base_bg
                                };
                                painter.rect_filled(row_rect, 0.0, row_bg);

                                let fg = if is_selected {
                                    highlight_fg
                                } else {
                                    ui.visuals().text_color()
                                };
                                let row_font = FontId::proportional(12.5);

                                // Reserved 16x16 icon column so non-starred rows align cleanly
                                if cell.recommended
                                    && let Some(tex_id) = star_tex_id
                                {
                                    let star_rect = egui::Rect::from_min_size(
                                        pos2(col0_x + 6.0, row_rect.center().y - 7.0),
                                        vec2(14.0, 14.0),
                                    );
                                    painter.image(
                                        tex_id,
                                        star_rect,
                                        egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                        Color32::WHITE,
                                    );
                                }

                                let c0_clip = egui::Rect::from_min_max(
                                    pos2(col0_x, row_rect.top()),
                                    pos2((col1_x - 4.0).max(col0_x + 1.0), row_rect.bottom()),
                                );
                                ui.painter().with_clip_rect(c0_clip).text(
                                    pos2(col0_x + 6.0 + ICON_SLOT_W, row_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    cell.version,
                                    row_font.clone(),
                                    fg,
                                );

                                let date_str = format_date(cell.release_time);
                                let c1_clip = egui::Rect::from_min_max(
                                    pos2(col1_x, row_rect.top()),
                                    pos2((col2_x - 4.0).max(col1_x + 1.0), row_rect.bottom()),
                                );
                                ui.painter().with_clip_rect(c1_clip).text(
                                    pos2(col1_x + 6.0, row_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    date_str,
                                    row_font.clone(),
                                    fg,
                                );

                                let c2_clip = egui::Rect::from_min_max(
                                    pos2(col2_x, row_rect.top()),
                                    pos2((row_rect.right() - 4.0).max(col2_x + 1.0), row_rect.bottom()),
                                );
                                ui.painter().with_clip_rect(c2_clip).text(
                                    pos2(col2_x + 6.0, row_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    cell.kind,
                                    row_font,
                                    fg,
                                );

                                let resp = if cell.recommended {
                                    resp.on_hover_text("Recommended")
                                } else if !cell.version.is_empty() {
                                    resp.on_hover_text(cell.version)
                                } else {
                                    resp
                                };
                                if resp.clicked() {
                                    clicked = Some(cell.version.to_owned());
                                }
                            }
                        });
                    }

                    if let Some(new_ver) = clicked {
                        *selected_version = new_ver;
                    }
                });

            // Inline full-width Search with "Search" placeholder and embedded clear button
            let search_border = ui.visuals().widgets.inactive.bg_stroke;
            egui::Frame::new()
                .fill(base_bg)
                .stroke(search_border)
                .corner_radius(2.0)
                .inner_margin(Margin {
                    left: 6,
                    right: 4,
                    top: 2,
                    bottom: 2,
                })
                .show(ui, |ui| {
                    ui.spacing_mut().interact_size.y = 17.0;
                    ui.set_width((width - 12.0).max(80.0));
                    ui.set_height(17.0);
                    ui.horizontal(|ui| {
                        let clear_w = if search.is_empty() { 0.0 } else { 18.0 };
                        let edit = ui.add(
                            egui::TextEdit::singleline(search)
                                .id(search_id)
                                .frame(false)
                                .margin(Margin::ZERO)
                                .hint_text("Search")
                                .desired_width((width - clear_w - 16.0).max(40.0)),
                        );
                        if edit.changed() {
                            outcome.search_changed = true;
                            ui.ctx().data_mut(|d| d.insert_temp(scroll_reset_id, true));
                        }
                        if !search.is_empty() && ui.small_button("×").clicked() {
                            search.clear();
                            outcome.search_changed = true;
                            ui.ctx().data_mut(|d| d.insert_temp(scroll_reset_id, true));
                        }
                    });
                });

            if loading {
                ui.add_space(3.0);
                let (bar_rect, _) = ui.allocate_exact_size(vec2(width, 4.0), Sense::hover());
                let bp = ui.painter().with_clip_rect(bar_rect);
                bp.rect_filled(bar_rect, 2.0, base_bg);
                let t = ui.input(|i| i.time) as f32;
                let span = (bar_rect.width() * 0.28).max(24.0);
                let travel = (bar_rect.width() - span).max(1.0);
                let phase = ((t * 1.4).sin() * 0.5 + 0.5) * travel;
                let pill = egui::Rect::from_min_size(
                    pos2(bar_rect.left() + phase, bar_rect.top()),
                    vec2(span, bar_rect.height()),
                );
                bp.rect_filled(pill, 2.0, highlight_bg);
                ui.ctx().request_repaint();
            }
        });

        outcome
    }

    /// Returns the indices (into `self.versions`) of the versions that pass the filters.
    fn filter_versions(&self, form: &NewForm) -> Vec<usize> {
        let search = form.search.trim().to_ascii_lowercase();
        self.versions
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                if !search.is_empty() && !contains_ignore_ascii_case(&v.id, &search) {
                    return false;
                }
                match v.kind.as_str() {
                    "release" => form.filter_releases,
                    "snapshot" => form.filter_snapshots,
                    "old_beta" => form.filter_betas,
                    "old_alpha" => form.filter_alphas,
                    "experiment" => form.filter_experiments,
                    _ => form.filter_snapshots,
                }
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn render_import_tab(&mut self, ui: &mut Ui, form: &mut NewForm) -> bool {
        ui.label("Local file or link to a direct download:");
        ui.add_space(6.0);
        ui.label("Import an exported instance or a Modrinth, CurseForge, or Technic modpack.");
        ui.add_space(8.0);
        let mut enter = false;
        let changed = ui.horizontal(|ui| {
            let location = ui.add(
                egui::TextEdit::singleline(&mut form.import_location)
                    .hint_text("Archive path or URL")
                    .desired_width((ui.available_width() - 90.0).max(100.0)),
            );
            enter = pressed_enter(ui, &location);
            if ui.button("Browse...").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Instance archives", &["zip", "mrpack"])
                    .pick_file()
            {
                form.import_location = path.to_string_lossy().into_owned();
                form.archive = Some(ArchiveInput::Local(path));
                form.import_error = None;
                true
            } else if location.changed() {
                form.import_error = None;
                form.archive = if form.import_location.trim().is_empty() {
                    None
                } else {
                    match ArchiveInput::parse(form.import_location.trim().into()) {
                        Ok(ArchiveInput::Local(path)) if !path.is_file() => {
                            form.import_error = Some("The selected archive does not exist.".into());
                            None
                        }
                        Ok(input) => Some(input),
                        Err(error) => {
                            form.import_error = Some(format!("{error:#}"));
                            None
                        }
                    }
                };
                true
            } else {
                false
            }
        }).inner;
        if changed && !form.name_customized {
            form.name = form.archive.as_ref().map(ArchiveInput::suggested_name)
                .unwrap_or_default();
        }
        if let Some(error) = &form.import_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        enter
    }

    fn settings(&mut self, ui: &mut Ui, page: &mut SettingPage, body_height: f32) -> bool {
        if self.settings_initial_pastebin.is_none() {
            self.settings_initial_pastebin = Some(self.preferences.pastebin_service.clone());
        }
        let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let frame_border = ui.visuals().widgets.noninteractive.bg_stroke;
        let container_height = body_height.max(364.0);
        let footer_block_h = 36.0;
        let mut footer_action = (false, false, false);

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), container_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                const PAGE_LIST_WIDTH: f32 = 118.0;
                const PAGE_ROW_HEIGHT: f32 = 32.0;
                egui::Frame::new()
                    .fill(base_bg)
                    .stroke(frame_border)
                    .corner_radius(0.0)
                    .inner_margin(Margin::same(1))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            let inner_w = PAGE_LIST_WIDTH - 4.0;
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.set_min_height((container_height - 4.0).max(360.0));
                            for (section, label, icon) in [
                                (SettingPage::General, "General", "settings"),
                                (SettingPage::Language, "Language", "language"),
                                (SettingPage::Appearance, "Appearance", "appearance"),
                                (SettingPage::Minecraft, "Minecraft", "minecraft"),
                                (SettingPage::Java, "Java", "java"),
                                (SettingPage::Accounts, "Accounts", "accounts"),
                                (SettingPage::Services, "Services", "worlds"),
                                (SettingPage::Tools, "Tools", "externaltools"),
                                (SettingPage::Proxy, "Proxy", "proxy"),
                            ] {
                                let is_selected = *page == section;
                                let (rect, resp) = ui.allocate_exact_size(
                                    vec2(inner_w, PAGE_ROW_HEIGHT),
                                    Sense::click(),
                                );
                                let painter = ui.painter().with_clip_rect(rect);
                                if is_selected {
                                    painter.rect_filled(rect, 0.0, highlight_bg);
                                } else if resp.hovered() {
                                    painter.rect_filled(rect, 0.0, ui.visuals().widgets.hovered.bg_fill);
                                }
                                let icon_rect = egui::Rect::from_min_size(
                                    pos2(rect.left() + 4.0, rect.center().y - 12.0),
                                    vec2(24.0, 24.0),
                                );
                                if let Some(texture) = self.artwork.glyphs.get(icon) {
                                    painter.image(
                                        texture.id(),
                                        icon_rect,
                                        egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                        Color32::WHITE,
                                    );
                                }
                                let text_color = if is_selected {
                                    highlight_fg
                                } else {
                                    ui.visuals().text_color()
                                };
                                painter.text(
                                    pos2(rect.left() + 32.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    label,
                                    FontId::proportional(12.5),
                                    text_color,
                                );
                                if resp.clicked() {
                                    *page = section;
                                }
                            }
                        });
                    });

                let right_width = (ui.available_width() - 6.0).max(240.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.set_width(right_width);
                    ui.set_max_width(right_width);
                    let right_top = ui.cursor().top();
                    let page_title = match page {
                        SettingPage::General => "General",
                        SettingPage::Language => "Language",
                        SettingPage::Appearance => "Appearance",
                        SettingPage::Minecraft => "Minecraft",
                        SettingPage::Java => "Java",
                        SettingPage::Accounts => "Accounts",
                        SettingPage::Services => "Services",
                        SettingPage::Tools => "Tools",
                        SettingPage::Proxy => "Proxy",
                    };
                    ui.add_space(6.0);
                    ui.label(RichText::new(page_title).size(15.0).strong());
                    ui.add_space(6.0);

                    let header_used = (ui.cursor().top() - right_top).max(28.0);
                    let page_height = (container_height - header_used - footer_block_h).max(160.0);
                    ui.allocate_ui_with_layout(
                        vec2(right_width, page_height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_min_height(page_height);
                            ui.set_max_height(page_height);
                            ui.set_width(right_width);
                            ui.set_max_width(right_width);
                            ui.spacing_mut().item_spacing.y = 5.0;
                            match page {
                                SettingPage::General => {
                                    settings_scroll_frame(ui, "settings_general_scroll", right_width, page_height, |ui| {
                                        self.general_settings(ui);
                                    });
                                }
                                SettingPage::Services => {
                                    settings_scroll_frame(ui, "settings_services_scroll", right_width, page_height, |ui| {
                                        self.services_settings(ui);
                                    });
                                }
                                SettingPage::Tools => {
                                    settings_scroll_frame(ui, "settings_tools_scroll", right_width, page_height, |ui| {
                                        self.tools_settings(ui);
                                    });
                                }
                                SettingPage::Language => self.language_settings(ui, right_width, page_height),
                                SettingPage::Appearance => self.appearance_settings(ui),
                                SettingPage::Minecraft => self.minecraft_settings(ui, right_width, page_height),
                                SettingPage::Java => self.java_settings(ui, right_width, page_height),
                                SettingPage::Accounts => self.account_settings(ui, right_width, page_height),
                                SettingPage::Proxy => self.proxy_settings(ui),
                            }
                        },
                    );

                    ui.add_space(6.0);
                    footer_action = ui.allocate_ui_with_layout(
                        vec2(right_width, 24.0),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.spacing_mut().button_padding = vec2(8.0, 4.0);
                            let btn_size = vec2(78.0, 24.0);
                            let help = ui.add(egui::Button::new("Help").min_size(btn_size)).clicked();
                            let cancel = ui.add(egui::Button::new("Cancel").min_size(btn_size)).clicked();
                            let ok = ui.add(egui::Button::new("OK").min_size(btn_size)).clicked();
                            (help, cancel, ok)
                        },
                    ).inner;
                    ui.add_space(6.0);
                });
            },
        );

        let (help, cancel, ok) = footer_action;
        if help {
            let slug = match page {
                SettingPage::General | SettingPage::Appearance => "Launcher-settings",
                SettingPage::Language => "Language-settings",
                SettingPage::Minecraft => "Minecraft-settings",
                SettingPage::Java => "Java-settings",
                SettingPage::Accounts => "getting-started/adding-an-account",
                SettingPage::Services => "APIs",
                SettingPage::Tools => "Tools",
                SettingPage::Proxy => "Proxy-settings",
            };
            ui.ctx()
                .open_url(egui::OpenUrl::new_tab(format!("https://prismlauncher.org/wiki/help-pages/{slug}")));
        }
        if cancel {
            self.restore_settings_backup(ui.ctx());
            return false;
        }
        if ok {
            match self.preferences.write(&self.store.root) {
                Ok(()) => {
                    self.java_discovery = JavaDiscovery::default();
                    let sorting_changed = self.settings_backup.take().is_some_and(|backup| {
                        backup.instance_sorting != self.preferences.instance_sorting
                    });
                    self.clear_settings_ui_state();
                    self.apply_icons_folder();
                    if sorting_changed {
                        self.reload();
                    }
                    return false;
                }
                Err(error) => self.show_error(error.context("Saving launcher settings")),
            }
        }
        true
    }

    fn general_settings(&mut self, ui: &mut Ui) {
        settings_group_box(ui, "User Interface", |ui| {
            ui.label("Instance Sorting");
            for (val, label) in [
                ("By name", "By name"),
                ("By last launched", "By last launched"),
                ("By total time played", "By total time played"),
            ] {
                let mut current = self.preferences.instance_sorting.as_str();
                if prism_radio(ui, &mut current, val, label).changed() {
                    self.preferences.instance_sorting = val.into();
                }
            }
            ui.add_space(4.0);
            ui.label("Instance Renaming");
            for (val, label) in [
                ("Ask what to do", "Ask what to do"),
                ("Always rename the folder", "Always rename the folder"),
                ("Never rename the folder", "Never rename the folder"),
            ] {
                let mut current = self.preferences.instance_renaming.as_str();
                if prism_radio(ui, &mut current, val, label).changed() {
                    self.preferences.instance_renaming = val.into();
                }
            }
            ui.add_space(4.0);
            prism_checkbox(ui, &mut self.preferences.show_menu_bar, "Replace toolbar with menubar")
                .on_hover_text("The menubar is more friendly for keyboard-driven interaction.");
            prism_checkbox(
                ui,
                &mut self.preferences.edit_instance_on_double_click,
                "Open Edit window on instance double-click",
            )
            .on_hover_text("Opens the edit instance window on double-clicking an instance instead of running the instance.");
            prism_checkbox(
                ui,
                &mut self.preferences.detach_dialogs,
                "Open dialogs in separate windows",
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Updater", |ui| {
            prism_checkbox(
                ui,
                &mut self.preferences.check_updates,
                "Check for updates automatically",
            );
            ui.add_space(2.0);
            ui.add_enabled_ui(self.preferences.check_updates, |ui| {
                ui.horizontal(|ui| {
                    ui.label("How Often?");
                    let mut hours = self.preferences.effective_update_interval_hours();
                    if settings_spinbox(
                        ui,
                        &mut hours,
                        0..=168,
                        1,
                        136.0,
                        "Every ",
                        " hours",
                        Some("On Launch"),
                    ) {
                        self.preferences.set_update_interval_hours(hours);
                    }
                })
                .response
                .on_hover_text("Set to 0 to only check on launch");
            });
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Folders", |ui| {
            let inner_w = ui.available_width();
            let label_w = 136.0_f32;
            let btn_w = 75.0_f32;
            let field_w = (inner_w - label_w - btn_w - 16.0).max(120.0);
            let mut folder_row = |label: &str, tooltip: Option<&str>, path: &mut String| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let lbl = ui.add_sized([label_w, 22.0], egui::Label::new(label));
                    if let Some(tip) = tooltip {
                        lbl.on_hover_text(tip);
                    }
                    ui.add_sized([field_w, 22.0], egui::TextEdit::singleline(path));
                    if ui.add_sized([btn_w, 22.0], egui::Button::new("Browse")).clicked()
                        && let Some(picked) = rfd::FileDialog::new().pick_folder()
                    {
                        *path = picked.to_string_lossy().into_owned();
                    }
                });
            };
            folder_row("Instances:", None, &mut self.preferences.instances_folder);
            folder_row(
                "Instance Template:",
                Some("Folder that may get copied to new instances on creation, can be toggled per instance. Useful for options.txt."),
                &mut self.preferences.template_folder,
            );
            folder_row("Instance Icons:", None, &mut self.preferences.icons_folder);
            folder_row("Mods (Quick Access):", None, &mut self.preferences.mods_folder);
            folder_row(
                "Auto Downloaded Java:",
                Some("Folder where Prism Launcher stores automatically downloaded Java versions. Do NOT set this to your system Java installation."),
                &mut self.preferences.auto_java_folder,
            );
            folder_row("Skins:", None, &mut self.preferences.skins_folder);
            folder_row("Downloads:", None, &mut self.preferences.downloads_folder);
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Additional Instance Folders", |ui| {
            let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());
            let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
            let border = ui.visuals().widgets.noninteractive.bg_stroke;
            let list_w = ui.available_width().max(120.0);
            egui::Frame::new()
                .fill(base_bg)
                .stroke(border)
                .corner_radius(0.0)
                .inner_margin(Margin::same(1))
                .show(ui, |ui| {
                    ui.set_width((list_w - 4.0).max(80.0));
                    ui.set_height(92.0);
                    egui::ScrollArea::vertical()
                        .id_salt("additional_inst_dirs_list")
                        .auto_shrink([false, false])
                        .max_height(90.0)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            if self.preferences.additional_instance_dirs.is_empty() {
                                ui.allocate_ui_with_layout(
                                    vec2(ui.available_width(), 88.0),
                                    Layout::centered_and_justified(egui::Direction::TopDown),
                                    |ui| {
                                        ui.label(RichText::new("No additional instance folders.").weak());
                                    },
                                );
                            } else {
                                for (idx, dir) in self.preferences.additional_instance_dirs.iter().enumerate() {
                                    let is_sel = self.selected_additional_inst_dir == Some(idx);
                                    let (rect, resp) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), 22.0),
                                        Sense::click(),
                                    );
                                    let bg = if is_sel {
                                        highlight_bg
                                    } else if resp.hovered() {
                                        ui.visuals().widgets.hovered.bg_fill
                                    } else if idx % 2 == 1 {
                                        alt_bg
                                    } else {
                                        base_bg
                                    };
                                    ui.painter().rect_filled(rect, 0.0, bg);
                                    let fg = if is_sel { highlight_fg } else { ui.visuals().text_color() };
                                    ui.painter().with_clip_rect(rect).text(
                                        pos2(rect.left() + 6.0, rect.center().y),
                                        Align2::LEFT_CENTER,
                                        dir,
                                        FontId::proportional(12.0),
                                        fg,
                                    );
                                    if resp.clicked() {
                                        self.selected_additional_inst_dir = Some(idx);
                                    }
                                }
                            }
                        });
                });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_remove = self
                        .selected_additional_inst_dir
                        .is_some_and(|i| i < self.preferences.additional_instance_dirs.len());
                    if ui
                        .add_enabled(can_remove, egui::Button::new("Remove").min_size(vec2(75.0, 22.0)))
                        .clicked()
                        && let Some(idx) = self.selected_additional_inst_dir.take()
                        && idx < self.preferences.additional_instance_dirs.len()
                    {
                        self.preferences.additional_instance_dirs.remove(idx);
                    }
                    if ui.add(egui::Button::new("Add").min_size(vec2(75.0, 22.0))).clicked()
                        && let Some(picked) = rfd::FileDialog::new().pick_folder()
                    {
                        let cooked = picked.to_string_lossy().into_owned();
                        if !cooked.is_empty()
                            && !self
                                .preferences
                                .additional_instance_dirs
                                .iter()
                                .any(|d| d.eq_ignore_ascii_case(&cooked))
                        {
                            self.preferences.additional_instance_dirs.push(cooked);
                            self.selected_additional_inst_dir =
                                Some(self.preferences.additional_instance_dirs.len() - 1);
                        }
                    }
                });
            });
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Mods and Modpacks", |ui| {
            prism_checkbox(
                ui,
                &mut self.preferences.downloads_dir_watch_recursive,
                "Check subfolders for blocked mods",
            )
            .on_hover_text("When enabled, in addition to the downloads folder, its sub folders will also be searched when looking for resources (e.g. when looking for blocked mods on CurseForge).");
            prism_checkbox(
                ui,
                &mut self.preferences.downloads_dir_move,
                "Move blocked mods instead of copying them",
            )
            .on_hover_text("When enabled, it will move blocked resources instead of copying them.");
            let mut keep_meta = !self.preferences.mod_metadata_disabled;
            if prism_checkbox(ui, &mut keep_meta, "Keep track of mod metadata")
                .on_hover_text("Store version information provided by mod providers (like Modrinth or CurseForge) for mods.")
                .changed()
            {
                self.preferences.mod_metadata_disabled = !keep_meta;
            }
            if self.preferences.mod_metadata_disabled {
                let warn = if ui.visuals().dark_mode {
                    Color32::from_rgb(245, 194, 17)
                } else {
                    Color32::from_rgb(166, 108, 0)
                };
                ui.colored_label(
                    warn,
                    "Warning: Disabling mod metadata may also disable some QoL features, such as mod updating!",
                );
            }
            let mut auto_deps = !self.preferences.mod_dependencies_disabled;
            if prism_checkbox(ui, &mut auto_deps, "Install dependencies automatically")
                .on_hover_text("Automatically detect, install, and update mod dependencies.")
                .changed()
            {
                self.preferences.mod_dependencies_disabled = !auto_deps;
            }
            prism_checkbox(
                ui,
                &mut self.preferences.show_mod_incompat,
                "Detect and show mod incompatibilities (experimental)",
            )
            .on_hover_text("Currently this just shows mods which are not marked as compatible with the current Minecraft version.");
            let mut prompt_update = !self.preferences.skip_modpack_update_prompt;
            if prism_checkbox(
                ui,
                &mut prompt_update,
                "Suggest to update an existing instance during modpack installation",
            )
            .on_hover_text("When creating a new modpack instance, suggest updating an existing instance instead.")
            .changed()
            {
                self.preferences.skip_modpack_update_prompt = !prompt_update;
            }
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label("Mod Update Channel:");
                egui::ComboBox::from_id_salt("mod_update_channel")
                    .selected_text(&self.preferences.mod_update_channel)
                    .width(210.0)
                    .show_ui(ui, |ui| {
                        for opt in &[
                            "All (Release, Beta, Alpha)",
                            "Release only",
                            "Release and Beta",
                        ] {
                            ui.selectable_value(&mut self.preferences.mod_update_channel, (*opt).into(), *opt);
                        }
                    });
            });
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Instance Creation", |ui| {
            prism_checkbox(
                ui,
                &mut self.preferences.download_game_files,
                "Download game files during instance creation",
            )
            .on_hover_text("Downloads required game files while creating the instance. Disable this to skip the initial download and fetch files when the instance is launched instead.");
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Console", |ui| {
            ui.horizontal(|ui| {
                ui.label("Log History Limit:");
                settings_spinbox(
                    ui,
                    &mut self.preferences.console_max_lines,
                    0..=1_000_000,
                    1000,
                    136.0,
                    "",
                    " lines",
                    None,
                );
            });
            prism_checkbox(
                ui,
                &mut self.preferences.console_overflow_stop,
                "Stop logging when log overflows",
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Tasks", |ui| {
            let label_w = 180.0_f32;
            let spin_w = 96.0_f32;
            let mut task_row = |label: &str, val: &mut u32, range: std::ops::RangeInclusive<u32>, suffix: &str, tip: Option<&str>| {
                ui.horizontal(|ui| {
                    let lbl = ui.add_sized([label_w, 22.0], egui::Label::new(label));
                    if let Some(tip) = tip {
                        lbl.on_hover_text(tip);
                    }
                    settings_spinbox(ui, val, range, 1, spin_w, "", suffix, None);
                });
            };
            task_row("Concurrent Task Limit:", &mut self.preferences.concurrent_tasks, 1..=50, "", None);
            task_row("Concurrent Download Limit:", &mut self.preferences.concurrent_downloads, 1..=50, "", None);
            task_row("Network Retry Limit:", &mut self.preferences.network_retry_limit, 0..=10, "", None);
            task_row(
                "HTTP Timeout:",
                &mut self.preferences.request_timeout_secs,
                1..=600,
                "s",
                Some("Seconds to wait until the requests are terminated"),
            );
        });
    }

    fn language_settings(&mut self, ui: &mut Ui, width: f32, height: f32) {
        let table_h = (height - 54.0).max(140.0);
        let col_comp = 108.0_f32;
        let col_lang = (width - col_comp - 8.0).max(120.0);
        let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
        let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());

        settings_table_frame(
            ui,
            "language_table",
            width,
            table_h,
            &[("Language", col_lang), ("Completeness", col_comp)],
            None,
            LANGUAGES.len(),
            22.0,
            |ui, idx, row_w| {
                let (name, pct) = LANGUAGES[idx];
                let is_selected = self.preferences.language == name;
                let (rect, resp) = ui.allocate_exact_size(vec2(row_w, 22.0), Sense::click());
                let bg = if is_selected {
                    highlight_bg
                } else if resp.hovered() {
                    ui.visuals().widgets.hovered.bg_fill
                } else if idx % 2 == 1 {
                    alt_bg
                } else {
                    base_bg
                };
                ui.painter().rect_filled(rect, 0.0, bg);
                let fg = if is_selected { highlight_fg } else { ui.visuals().text_color() };
                ui.painter().text(
                    pos2(rect.left() + 6.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    name,
                    FontId::proportional(12.0),
                    fg,
                );
                ui.painter().text(
                    pos2(rect.left() + col_lang + 6.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    pct,
                    FontId::proportional(12.0),
                    fg,
                );
                if resp.clicked() {
                    self.preferences.language = name.into();
                }
            },
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label("Don't see your language or the quality is poor?");
            let _ = ui.hyperlink_to("Help us with translations!", "https://crowdin.com/project/prismlauncher");
        });
        ui.add_space(4.0);
        prism_checkbox(
            ui,
            &mut self.preferences.use_system_locale,
            "Use system regional standards",
        );
    }

    fn appearance_settings(&mut self, ui: &mut Ui) {
        settings_group_box(ui, "", |ui| {
            let inner_w = ui.available_width();
            let label_w = 52.0_f32;
            let btn_w = 92.0_f32;
            let combo_w = (inner_w - label_w - btn_w - 16.0).max(140.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add_sized([label_w, 22.0], egui::Label::new("Theme:"));
                egui::ComboBox::from_id_salt("app_theme")
                    .selected_text(&self.preferences.theme_name)
                    .width(combo_w)
                    .show_ui(ui, |ui| {
                        for opt in &["Windows 11", "Dark", "Light", "System"] {
                            if ui
                                .selectable_value(&mut self.preferences.theme_name, (*opt).into(), *opt)
                                .clicked()
                            {
                                self.preferences.theme = match *opt {
                                    "Light" => Theme::Light,
                                    "Dark" | "Windows 11" => Theme::Dark,
                                    _ => Theme::System,
                                };
                                self.apply_theme(ui.ctx());
                            }
                        }
                    });
                if ui.add_sized([btn_w, 22.0], egui::Button::new("Open Folder")).clicked() {
                    self.open_subfolder("themes");
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add_sized([label_w, 22.0], egui::Label::new("Icons:"));
                let mut icons_changed = false;
                egui::ComboBox::from_id_salt("app_icons")
                    .selected_text(&self.preferences.icon_theme)
                    .width(combo_w)
                    .show_ui(ui, |ui| {
                        for opt in &[
                            "Simple (Colored)",
                            "Breeze Dark",
                            "Breeze Light",
                            "Flat",
                            "Flat White",
                            "pe_blue",
                            "pe_colored",
                            "pe_dark",
                            "pe_light",
                        ] {
                            icons_changed |= ui
                                .selectable_value(&mut self.preferences.icon_theme, (*opt).into(), *opt)
                                .changed();
                        }
                    });
                if icons_changed {
                    self.artwork.set_icon_theme(ui.ctx(), &self.preferences.icon_theme);
                }
                if ui.add_sized([btn_w, 22.0], egui::Button::new("Open Folder")).clicked() {
                    self.open_subfolder("iconthemes");
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(label_w + 6.0);
                if ui.add_sized([btn_w, 22.0], egui::Button::new("Reload All")).clicked() {
                    self.artwork.clear_custom_cache();
                    self.apply_theme(ui.ctx());
                    self.flash = "Reloaded themes and icons.".into();
                }
            });
        });
        ui.add_space(8.0);
        settings_group_box(ui, "", |ui| {
            ui.horizontal(|ui| {
                ui.label("Console Font:");
                egui::ComboBox::from_id_salt("console_font")
                    .selected_text(&self.preferences.console_font)
                    .width(190.0)
                    .show_ui(ui, |ui| {
                        for font in &["Courier New", "Consolas", "Cascadia Code", "Lucida Console"] {
                            ui.selectable_value(&mut self.preferences.console_font, (*font).into(), *font);
                        }
                    });
                settings_spinbox(
                    ui,
                    &mut self.preferences.console_font_size,
                    5..=16,
                    1,
                    58.0,
                    "",
                    "",
                    None,
                );
            });
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Preview", |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for icon in &[
                    "new",
                    "centralmods",
                    "viewfolder",
                    "launch",
                    "copy",
                    "export",
                    "delete",
                    "about",
                    "settings",
                    "cat",
                ] {
                    self.artwork.glyph(ui, icon, 18.0);
                }
            });
            ui.add_space(6.0);
            let console_width = (ui.available_width() - 4.0).max(240.0);
            appearance_preview::console_with_font(
                ui,
                console_width,
                &self.preferences.console_font,
                self.preferences.console_font_size as f32,
            );
        });
    }

    fn minecraft_settings(&mut self, ui: &mut Ui, width: f32, height: f32) {
        ui.spacing_mut().item_spacing.y = 0.0;
        settings_tab_bar(
            ui,
            &mut self.minecraft_subtab,
            &[
                (MinecraftSubTab::General, "General"),
                (MinecraftSubTab::Tweaks, "Tweaks"),
                (MinecraftSubTab::CustomCommands, "Custom Commands"),
                (MinecraftSubTab::EnvironmentVariables, "Environment Variables"),
            ],
            width,
        );
        let pane_h = (height - 25.0).max(120.0);
        settings_tab_pane(ui, width, pane_h, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            let inner_h = ui.available_height().max(100.0);
            let inner_w = ui.available_width().max(100.0);
            match self.minecraft_subtab {
                MinecraftSubTab::General => {
                    settings_scroll_frame(ui, "mc_general_scroll", inner_w, inner_h, |ui| {
                        settings_group_box(ui, "Game Window", |ui| {
                            prism_checkbox(
                                ui,
                                &mut self.preferences.start_maximized,
                                "Start Minecraft maximized",
                            );
                            if self.preferences.start_maximized {
                                let warn = if ui.visuals().dark_mode {
                                    Color32::from_rgb(245, 194, 17)
                                } else {
                                    Color32::from_rgb(166, 108, 0)
                                };
                                ui.colored_label(
                                    warn,
                                    "Warning: The maximized option may not be fully supported on all Minecraft versions.",
                                );
                            }
                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                ui.label("Window Size:");
                                settings_spinbox(
                                    ui,
                                    &mut self.preferences.window_width,
                                    1..=65_536,
                                    1,
                                    76.0,
                                    "",
                                    "",
                                    None,
                                );
                                ui.label("×");
                                settings_spinbox(
                                    ui,
                                    &mut self.preferences.window_height,
                                    1..=65_536,
                                    1,
                                    76.0,
                                    "",
                                    "",
                                    None,
                                );
                                ui.label("pixels");
                            });
                            ui.add_space(4.0);
                            prism_checkbox(
                                ui,
                                &mut self.preferences.hide_launcher_on_launch,
                                "When the game window opens, hide the launcher",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.quit_launcher_on_close,
                                "When the game window closes, quit the launcher",
                            );
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Console Window", |ui| {
                            prism_checkbox(
                                ui,
                                &mut self.preferences.show_console_on_launch,
                                "When the game is launched, show the console window",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.show_console_on_crash,
                                "When the game crashes, show the console window",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.hide_console_on_quit,
                                "When the game quits, hide the console window",
                            );
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Game Time", |ui| {
                            prism_checkbox(
                                ui,
                                &mut self.preferences.show_time_spent,
                                "Show time spent playing instances",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.record_time_spent,
                                "Record time spent playing instances",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.show_total_time,
                                "Show the total time played across instances",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.durations_in_hours,
                                "Always show durations in hours",
                            );
                        });
                    });
                }
                MinecraftSubTab::Tweaks => {
                    settings_scroll_frame(ui, "mc_tweaks_scroll", inner_w, inner_h, |ui| {
                        settings_group_box(ui, "Legacy Tweaks", |ui| {
                            prism_checkbox(
                                ui,
                                &mut self.preferences.online_fixes,
                                "Enable online fixes (experimental)",
                            )
                            .on_hover_text("Emulates usages of old online services which are no longer operating. Current fixes include: skin and online mode support.");
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Native Libraries", |ui| {
                            let label_w = 134.0_f32;
                            let btn_w = 74.0_f32;
                            let field_w = (ui.available_width() - label_w - btn_w - 14.0).max(100.0);
                            let native_row = |ui: &mut Ui,
                                              check_label: &str,
                                              enabled: &mut bool,
                                              path_label: &str,
                                              path: &mut String,
                                              hint: &str| {
                                prism_checkbox(ui, enabled, check_label);
                                ui.add_enabled_ui(*enabled, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.add_sized([label_w, 22.0], egui::Label::new(path_label));
                                        ui.add_sized(
                                            [field_w, 22.0],
                                            egui::TextEdit::singleline(path).hint_text(hint),
                                        );
                                        if ui.add_sized([btn_w, 22.0], egui::Button::new("Browse")).clicked()
                                            && let Some(picked) = rfd::FileDialog::new().pick_file()
                                        {
                                            *path = picked.to_string_lossy().into_owned();
                                        }
                                    });
                                });
                            };
                            native_row(
                                ui,
                                "Use system installation of GLFW",
                                &mut self.preferences.use_native_glfw,
                                "GLFW library path:",
                                &mut self.preferences.glfw_path,
                                "Path to GLFW library file",
                            );
                            ui.add_space(4.0);
                            native_row(
                                ui,
                                "Use system installation of OpenAL",
                                &mut self.preferences.use_native_openal,
                                "OpenAL library path:",
                                &mut self.preferences.openal_path,
                                "Path to OpenAL library file",
                            );
                            ui.add_space(4.0);
                            native_row(
                                ui,
                                "Use system installation of SDL",
                                &mut self.preferences.use_native_sdl,
                                "SDL library path:",
                                &mut self.preferences.sdl_path,
                                "Path to SDL library file",
                            );
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Performance", |ui| {
                            prism_checkbox(
                                ui,
                                &mut self.preferences.use_discrete_gpu,
                                "Use discrete GPU",
                            )
                            .on_hover_text("Use the discrete GPU instead of the primary GPU.");
                            prism_checkbox(ui, &mut self.preferences.use_zink, "Use Zink")
                                .on_hover_text("Use Zink, a Mesa OpenGL driver that implements OpenGL on top of Vulkan. Performance may vary depending on the situation.");
                        });
                    });
                }
                MinecraftSubTab::CustomCommands => {
                    egui::ScrollArea::vertical()
                        .id_salt("mc_commands_scroll")
                        .max_height(inner_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.global_custom_commands(ui));
                }
                MinecraftSubTab::EnvironmentVariables => {
                    ui.horizontal(|ui| {
                        let btn_size = vec2(74.0, 22.0);
                        if ui.add(egui::Button::new("Add").min_size(btn_size)).clicked() {
                            self.preferences.env_vars.push(("ENV_VAR".into(), "value".into()));
                            self.selected_env_var_idx = Some(self.preferences.env_vars.len() - 1);
                        }
                        let can_remove = self
                            .selected_env_var_idx
                            .is_some_and(|i| i < self.preferences.env_vars.len());
                        if ui
                            .add_enabled(can_remove, egui::Button::new("Remove").min_size(btn_size))
                            .clicked()
                            && let Some(idx) = self.selected_env_var_idx.take()
                            && idx < self.preferences.env_vars.len()
                        {
                            self.preferences.env_vars.remove(idx);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    !self.preferences.env_vars.is_empty(),
                                    egui::Button::new("Clear").min_size(btn_size),
                                )
                                .clicked()
                            {
                                self.preferences.env_vars.clear();
                                self.selected_env_var_idx = None;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    let table_h = (inner_h - 28.0).max(100.0);
                    let col_name = 175.0_f32;
                    let col_val = (inner_w - col_name - 8.0).max(120.0);
                    let (highlight_bg, _) = Self::prism_highlight_colors(ui.visuals());
                    let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());
                    let env_len = self.preferences.env_vars.len();
                    settings_table_frame(
                        ui,
                        "env_vars_table",
                        inner_w,
                        table_h,
                        &[("Name", col_name), ("Value", col_val)],
                        Some("No environment variables configured."),
                        env_len,
                        24.0,
                        |ui, idx, row_w| {
                            let is_sel = self.selected_env_var_idx == Some(idx);
                            let bg = if is_sel {
                                highlight_bg.gamma_multiply(0.25)
                            } else if idx % 2 == 1 {
                                alt_bg
                            } else {
                                base_bg
                            };
                            let (k, v) = &mut self.preferences.env_vars[idx];
                            egui::Frame::new().fill(bg).inner_margin(Margin::symmetric(2, 1)).show(ui, |ui| {
                                ui.set_width((row_w - 6.0).max(80.0));
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    let r1 = ui.add_sized([col_name - 8.0, 20.0], egui::TextEdit::singleline(k));
                                    let r2 = ui.add_sized([col_val - 12.0, 20.0], egui::TextEdit::singleline(v));
                                    if r1.gained_focus() || r2.gained_focus() || r1.clicked() || r2.clicked() {
                                        self.selected_env_var_idx = Some(idx);
                                    }
                                });
                            });
                        },
                    );
                }
            }
        });
    }

    fn java_settings(&mut self, ui: &mut Ui, width: f32, height: f32) {
        ui.spacing_mut().item_spacing.y = 0.0;
        settings_tab_bar(
            ui,
            &mut self.java_subtab,
            &[
                (JavaSubTab::General, "General"),
                (JavaSubTab::Installations, "Installations"),
            ],
            width,
        );
        let pane_h = (height - 25.0).max(120.0);
        settings_tab_pane(ui, width, pane_h, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            let inner_h = ui.available_height().max(100.0);
            let inner_w = ui.available_width().max(100.0);
            match self.java_subtab {
                JavaSubTab::General => {
                    settings_scroll_frame(ui, "java_general_scroll", inner_w, inner_h, |ui| {
                        settings_group_box(ui, "Java Installation", |ui| {
                            ui.label("Java Executable");
                            if ui
                                .add(egui::TextEdit::singleline(&mut self.preferences.java).desired_width(ui.available_width()))
                                .changed()
                            {
                                self.java_test_request = None;
                                self.java_test_status = None;
                            }
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if ui.add(egui::Button::new("Detect").min_size(vec2(75.0, 22.0))).clicked() {
                                    self.start_java_discovery(ui.ctx());
                                    self.java_subtab = JavaSubTab::Installations;
                                }
                                if ui.add(egui::Button::new("Browse").min_size(vec2(75.0, 22.0))).clicked()
                                    && let Some(picked) = rfd::FileDialog::new().pick_file()
                                {
                                    self.preferences.java = picked.to_string_lossy().into_owned();
                                    self.java_test_request = None;
                                    self.java_test_status = None;
                                }
                            });
                            ui.add_space(4.0);
                            prism_checkbox(
                                ui,
                                &mut self.preferences.skip_java_checks,
                                "Skip Java compatibility checks",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.skip_java_wizard,
                                "Skip Java setup prompt on startup",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.autodetect_java,
                                "Auto-detect Java version",
                            );
                            ui.add_enabled_ui(self.preferences.autodetect_java, |ui| {
                                if !self.preferences.autodetect_java {
                                    self.preferences.autodownload_java = false;
                                }
                                prism_checkbox(
                                    ui,
                                    &mut self.preferences.autodownload_java,
                                    "Auto-download Mojang Java",
                                )
                                .on_hover_text("Automatically downloads and selects the Java build recommended by Mojang.");
                            });
                            ui.add_space(4.0);
                            ui.add_enabled_ui(self.preferences.autodetect_java, |ui| {
                                settings_group_box(ui, "Pinned Java Installations", |ui| {
                                    let label_w = 58.0_f32;
                                    let btn_w = 66.0_f32;
                                    let field_w = (ui.available_width() - label_w - btn_w * 2.0 - 18.0).max(80.0);
                                    for major in [8_u32, 17, 21, 25] {
                                        let key = major.to_string();
                                        let mut path = self
                                            .preferences
                                            .pinned_java_paths
                                            .get(&key)
                                            .cloned()
                                            .unwrap_or_default();
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 5.0;
                                            ui.add_sized([label_w, 22.0], egui::Label::new(format!("Java {major}:")));
                                            if ui.add_sized([field_w, 22.0], egui::TextEdit::singleline(&mut path)).changed() {
                                                if path.trim().is_empty() {
                                                    self.preferences.pinned_java_paths.remove(&key);
                                                } else {
                                                    self.preferences.pinned_java_paths.insert(key.clone(), path.clone());
                                                }
                                            }
                                            if ui.add_sized([btn_w, 22.0], egui::Button::new("Browse")).clicked()
                                                && let Some(picked) = rfd::FileDialog::new().pick_file()
                                            {
                                                self.preferences.pinned_java_paths.insert(
                                                    key.clone(),
                                                    picked.to_string_lossy().into_owned(),
                                                );
                                            }
                                            if ui.add_sized([btn_w, 22.0], egui::Button::new("Detect")).clicked() {
                                                self.start_java_discovery(ui.ctx());
                                                self.java_subtab = JavaSubTab::Installations;
                                            }
                                        });
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(
                                        self.java_test_request.is_none(),
                                        egui::Button::new("Test Settings").min_size(vec2(105.0, 22.0)),
                                    )
                                    .clicked()
                                {
                                    let id = self.start_java_test(ui.ctx(), self.preferences.launch_settings());
                                    self.java_test_request = Some(id);
                                    self.java_test_status = None;
                                }
                            });
                            if self.java_test_request.is_some() {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Testing Java…");
                                });
                            } else if let Some(status) = &self.java_test_status {
                                ui.add_space(2.0);
                                let color = if self.java_test_ok {
                                    if ui.visuals().dark_mode {
                                        Color32::from_rgb(120, 210, 120)
                                    } else {
                                        Color32::from_rgb(24, 128, 56)
                                    }
                                } else {
                                    ui.visuals().error_fg_color
                                };
                                ui.colored_label(color, status);
                            }
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Memory", |ui| {
                            let settings = self.preferences.launch_settings();
                            let mut max = self.preferences.max_mb.unwrap_or(settings.max_mb).clamp(8, 1_048_576);
                            let mut min = self.preferences.min_mb.unwrap_or(settings.min_mb).clamp(8, 1_048_576);
                            let mut permgen = self.preferences.permgen_mb.unwrap_or(128).clamp(4, 1_048_576);
                            let label_w = 175.0_f32;
                            ui.horizontal(|ui| {
                                ui.add_sized([label_w, 22.0], egui::Label::new("Minimum Memory Usage:"));
                                if settings_spinbox(ui, &mut min, 8..=1_048_576, 128, 118.0, "", " MiB", None) {
                                    self.preferences.min_mb = Some(min);
                                    self.java_test_request = None;
                                    self.java_test_status = None;
                                }
                                ui.label("(-Xms)");
                            });
                            ui.horizontal(|ui| {
                                ui.add_sized([label_w, 22.0], egui::Label::new("Maximum Memory Usage:"));
                                if settings_spinbox(ui, &mut max, 8..=1_048_576, 128, 118.0, "", " MiB", None) {
                                    self.preferences.max_mb = Some(max);
                                    self.java_test_request = None;
                                    self.java_test_status = None;
                                }
                                ui.label("(-Xmx)");
                            });
                            ui.horizontal(|ui| {
                                ui.add_sized([label_w, 22.0], egui::Label::new("PermGen Size:"));
                                if settings_spinbox(ui, &mut permgen, 4..=1_048_576, 8, 118.0, "", " MiB", None) {
                                    self.preferences.permgen_mb = Some(permgen);
                                }
                                ui.label("(-XX:PermSize)");
                            });
                            ui.add_space(4.0);
                            prism_checkbox(
                                ui,
                                &mut self.preferences.warn_low_memory,
                                "Warn when there is not enough free memory",
                            );
                            if max < min {
                                let warn = if ui.visuals().dark_mode {
                                    Color32::from_rgb(245, 194, 17)
                                } else {
                                    Color32::from_rgb(166, 108, 0)
                                };
                                ui.colored_label(
                                    warn,
                                    "Your maximum memory allocation is below the minimum memory allocation.",
                                );
                            }
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Java Arguments", |ui| {
                            if ui
                                .add(
                                    egui::TextEdit::multiline(&mut self.preferences.jvm_args)
                                        .desired_rows(3)
                                        .desired_width(ui.available_width()),
                                )
                                .changed()
                            {
                                self.java_test_request = None;
                                self.java_test_status = None;
                            }
                        });
                    });
                }
                JavaSubTab::Installations => self.java_installations(ui),
            }
        });
    }

    fn account_settings(&mut self, ui: &mut Ui, width: f32, height: f32) {
        let btn_col_w = 102.0_f32;
        let table_w = (width - btn_col_w - 6.0).max(180.0);
        let offline_panel_h = if self.show_offline_account_input { 84.0 } else { 0.0 };
        let table_h = (height - offline_panel_h).max(120.0);
        let col_type = 54.0_f32;
        let col_status = 60.0_f32;
        let col_user = (table_w - col_type - col_status - 8.0).max(90.0);
        let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
        let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());
        let dark = ui.visuals().dark_mode;

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.vertical(|ui| {
                ui.set_width(table_w);
                ui.set_max_width(table_w);
                let active_uuid = self.preferences.active_account.clone();
                let acct_len = self.accounts.len();
                let mut toggle_default_uuid: Option<String> = None;
                let mut set_default_uuid: Option<String> = None;
                settings_table_frame(
                    ui,
                    "accounts_table",
                    table_w,
                    table_h,
                    &[
                        ("Username", col_user),
                        ("Type", col_type),
                        ("Status", col_status),
                    ],
                    Some("Welcome!\nIf you're new here, select \"Add Offline\" to add an offline account."),
                    acct_len,
                    24.0,
                    |ui, idx, row_w| {
                        let account = &self.accounts[idx];
                        let is_sel = self.selected_account_idx == Some(idx);
                        let is_default = active_uuid == account.uuid;
                        let (rect, resp) = ui.allocate_exact_size(vec2(row_w, 24.0), Sense::click());
                        let bg = if is_sel {
                            highlight_bg
                        } else if resp.hovered() {
                            ui.visuals().widgets.hovered.bg_fill
                        } else if idx % 2 == 1 {
                            alt_bg
                        } else {
                            base_bg
                        };
                        ui.painter().rect_filled(rect, 0.0, bg);

                        let check_rect = egui::Rect::from_min_size(
                            pos2(rect.min.x + 6.0, rect.center().y - 6.5),
                            vec2(13.0, 13.0),
                        );
                        let check_resp = ui.interact(
                            check_rect.expand(2.0),
                            ui.make_persistent_id(("acct_default_check", idx)),
                            Sense::click(),
                        );
                        let p = ui.painter();
                        if is_default {
                            p.rect_filled(check_rect, 2.0, highlight_bg);
                            p.rect_stroke(
                                check_rect,
                                2.0,
                                Stroke::new(1.0_f32, highlight_bg),
                                egui::StrokeKind::Inside,
                            );
                            p.line_segment(
                                [check_rect.left_top() + vec2(3.0, 6.8), check_rect.left_top() + vec2(5.6, 9.6)],
                                Stroke::new(1.8_f32, Color32::BLACK),
                            );
                            p.line_segment(
                                [check_rect.left_top() + vec2(5.6, 9.6), check_rect.left_top() + vec2(10.2, 3.6)],
                                Stroke::new(1.8_f32, Color32::BLACK),
                            );
                        } else {
                            let outline = if check_resp.hovered() {
                                highlight_bg
                            } else if dark {
                                Color32::from_rgb(132, 132, 132)
                            } else {
                                Color32::from_rgb(120, 120, 120)
                            };
                            p.rect_filled(check_rect, 2.0, base_bg);
                            p.rect_stroke(
                                check_rect,
                                2.0,
                                Stroke::new(1.0_f32, outline),
                                egui::StrokeKind::Inside,
                            );
                        }

                        let fg = if is_sel { highlight_fg } else { ui.visuals().text_color() };
                        if let Some(texture) = self.artwork.glyphs.get("accounts") {
                            let icon_rect = egui::Rect::from_center_size(
                                pos2(rect.min.x + 32.0, rect.center().y),
                                vec2(16.0, 16.0),
                            );
                            ui.painter().image(
                                texture.id(),
                                icon_rect,
                                egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        let name_clip = egui::Rect::from_min_max(
                            pos2(rect.min.x + 44.0, rect.top()),
                            pos2((rect.min.x + col_user - 4.0).max(rect.min.x + 44.0), rect.bottom()),
                        );
                        let font = FontId::proportional(12.0);
                        ui.painter().with_clip_rect(name_clip).text(
                            pos2(rect.min.x + 44.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            &account.username,
                            font.clone(),
                            fg,
                        );
                        ui.painter().with_clip_rect(rect).text(
                            pos2(rect.min.x + col_user + 6.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            "Offline",
                            font.clone(),
                            fg,
                        );
                        ui.painter().with_clip_rect(rect).text(
                            pos2(rect.min.x + col_user + col_type + 6.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            "Ready",
                            font,
                            fg,
                        );
                        if check_resp.clicked() {
                            toggle_default_uuid = Some(if is_default { String::new() } else { account.uuid.clone() });
                            self.selected_account_idx = Some(idx);
                        } else if resp.clicked() {
                            self.selected_account_idx = Some(idx);
                        }
                        if resp.double_clicked() {
                            set_default_uuid = Some(account.uuid.clone());
                        }
                    },
                );
                if let Some(uuid) = toggle_default_uuid.or(set_default_uuid) {
                    self.set_active_account(uuid);
                }
                if self.show_offline_account_input {
                    ui.add_space(6.0);
                    settings_group_box(ui, "Add Offline Account", |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Username:");
                            let field_w = (ui.available_width() - 190.0).max(110.0);
                            let edit = ui.add(
                                egui::TextEdit::singleline(&mut self.offline_name_input).desired_width(field_w),
                            );
                            let enter = pressed_enter(ui, &edit);
                            if (ui.add(egui::Button::new("Add").min_size(vec2(56.0, 22.0))).clicked() || enter)
                                && !self.offline_name_input.trim().is_empty()
                            {
                                match auth::add_offline(&self.store.root, &self.offline_name_input) {
                                    Ok(acc) => {
                                        self.load_accounts();
                                        if self.accounts.len() == 1
                                            && self.accounts[0].uuid == acc.uuid
                                            && self.preferences.active_account.is_empty()
                                        {
                                            self.set_active_account(acc.uuid);
                                        }
                                        self.offline_name_input.clear();
                                        self.show_offline_account_input = false;
                                        self.flash = "Offline account added.".into();
                                    }
                                    Err(err) => self.show_error(err),
                                }
                            }
                            if ui.add(egui::Button::new("Cancel").min_size(vec2(58.0, 22.0))).clicked() {
                                self.show_offline_account_input = false;
                            }
                        });
                    });
                }
            });

            ui.vertical(|ui| {
                ui.set_width(btn_col_w);
                ui.spacing_mut().item_spacing.y = 2.0;
                let has_selection = self
                    .selected_account_idx
                    .is_some_and(|i| i < self.accounts.len());
                let can_move_up = self.selected_account_idx.is_some_and(|i| i > 0);
                let can_move_down = self
                    .selected_account_idx
                    .is_some_and(|i| i + 1 < self.accounts.len());
                let has_default = !self.preferences.active_account.is_empty();

                let widebar_btn = |ui: &mut Ui, enabled: bool, label: &str| -> bool {
                    let (rect, resp) = ui.allocate_exact_size(vec2(btn_col_w, 24.0), Sense::click());
                    if enabled && resp.hovered() {
                        ui.painter()
                            .rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
                    }
                    let fg = if enabled {
                        ui.visuals().text_color()
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(12.5),
                        fg,
                    );
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label)
                    });
                    enabled && resp.clicked()
                };

                if widebar_btn(ui, true, "Add Offline") {
                    self.show_offline_account_input = true;
                }
                if widebar_btn(ui, has_selection, "Refresh") {
                    self.load_accounts();
                }
                if widebar_btn(ui, has_selection, "Remove")
                    && let Some(idx) = self.selected_account_idx
                    && let Some(acc) = self.accounts.get(idx)
                {
                    let uuid = acc.uuid.clone();
                    match auth::remove(&self.store.root, &uuid) {
                        Ok(()) => {
                            self.preferences.account_order.retain(|id| *id != uuid);
                            if self.preferences.active_account == uuid {
                                self.set_active_account(String::new());
                            } else {
                                self.save_account_preferences();
                            }
                            self.load_accounts();
                            self.selected_account_idx = None;
                        }
                        Err(err) => self.show_error(err),
                    }
                }
                if widebar_btn(ui, has_selection, "Set Default")
                    && let Some(idx) = self.selected_account_idx
                    && let Some(acc) = self.accounts.get(idx)
                {
                    self.set_active_account(acc.uuid.clone());
                }
                if widebar_btn(ui, has_default, "No Default") {
                    self.set_active_account(String::new());
                }
                if widebar_btn(ui, can_move_up, "Move Up") {
                    self.move_selected_account(-1);
                }
                if widebar_btn(ui, can_move_down, "Move Down") {
                    self.move_selected_account(1);
                }
                ui.add_space(2.0);
                ui.separator();
                ui.add_space(2.0);
                if widebar_btn(ui, true, "Manage Skins") {
                    let folder = self.preferences.skins_folder.clone();
                    self.open_configured_folder(&folder, "skins");
                }
            });
        });
    }

    fn services_settings(&mut self, ui: &mut Ui) {
        settings_group_box(ui, "Pastebin Service", |ui| {
            ui.label("Paste Service Type");
            let paste_changed_from_initial = self
                .settings_initial_pastebin
                .as_deref()
                .is_some_and(|orig| orig != self.preferences.pastebin_service);
            let default_base = match self.preferences.pastebin_service.as_str() {
                "0x0.st" | "nullpointer" => "https://0x0.st",
                "hastebin" => "https://hst.sh",
                "paste.gg" => "https://paste.gg",
                _ => "https://api.mclo.gs",
            };
            egui::ComboBox::from_id_salt("paste_type")
                .selected_text(&self.preferences.pastebin_service)
                .width(160.0)
                .show_ui(ui, |ui| {
                    for opt in &["mclo.gs", "0x0.st", "paste.gg", "hastebin"] {
                        ui.selectable_value(&mut self.preferences.pastebin_service, (*opt).into(), *opt);
                    }
                    if !["mclo.gs", "0x0.st", "paste.gg", "hastebin"]
                        .contains(&self.preferences.pastebin_service.as_str())
                    {
                        let existing = self.preferences.pastebin_service.clone();
                        ui.selectable_value(&mut self.preferences.pastebin_service, existing.clone(), existing);
                    }
                });
            ui.add_space(4.0);
            ui.label("Base URL");
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.pastebin_base_url)
                    .hint_text(default_base)
                    .desired_width(ui.available_width()),
            );
            if paste_changed_from_initial && !self.preferences.pastebin_base_url.trim().is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Note: you probably want to change or clear the Base URL after changing the paste service type.")
                        .size(11.5)
                        .color(ui.visuals().weak_text_color()),
                );
            }
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Metadata Server", |ui| {
            ui.label("You can set this to a third-party metadata server to use patched libraries or other hacks.");
            ui.add_space(2.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.metadata_server_url)
                    .hint_text("https://meta.prismlauncher.org/v1/")
                    .desired_width(ui.available_width()),
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Assets Server", |ui| {
            ui.label("You can set this to another server if you have problems with downloading assets.");
            ui.add_space(2.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.assets_server_url)
                    .hint_text("https://resources.download.minecraft.net/")
                    .desired_width(ui.available_width()),
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Legacy FML Libraries Server", |ui| {
            ui.label("You can set this to another server if you have problems with downloading legacy FML libraries (Minecraft 1.5.2 and earlier).");
            ui.add_space(2.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.legacy_fml_libs_url)
                    .hint_text("https://files.prismlauncher.org/fmllibs/")
                    .desired_width(ui.available_width()),
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "User Agent", |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.user_agent)
                    .hint_text("Use Default")
                    .desired_width(ui.available_width()),
            );
            ui.add_space(2.0);
            ui.label("Enter a custom User Agent here. The special string $LAUNCHER_VER will be replaced with the version of the launcher.");
        });
        ui.add_space(8.0);
        settings_group_box(ui, "API Keys", |ui| {
            ui.label("Modrinth");
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.modrinth_token)
                    .password(true)
                    .hint_text("Use None")
                    .desired_width(ui.available_width()),
            );
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(
                    RichText::new("Note: you only need to set this to access private data. Read the")
                        .color(ui.visuals().weak_text_color()),
                );
                let _ = ui.hyperlink_to("documentation", "https://docs.modrinth.com/api/#authentication");
                ui.label(RichText::new("for more information.").color(ui.visuals().weak_text_color()));
            });
            ui.add_space(6.0);

            ui.label("CurseForge");
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.flame_key_override)
                    .password(true)
                    .hint_text("Use Default")
                    .desired_width(ui.available_width()),
            );
            ui.label(
                RichText::new("Note: you probably don't need to set this if CurseForge already works.")
                    .color(ui.visuals().weak_text_color()),
            );
            prism_checkbox(
                ui,
                &mut self.preferences.fallback_mr_blocked_mods,
                "Enable fallback to Modrinth for blocked mods",
            );
            ui.add_space(6.0);

            ui.label("Technic");
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.technic_client_id)
                    .hint_text("Use Default")
                    .desired_width(ui.available_width()),
            );
            ui.label(
                RichText::new("Note: you only need to set this to access private data.")
                    .color(ui.visuals().weak_text_color()),
            );
        });
    }

    fn curseforge_client(&self) -> Result<CurseForgeClient> {
        let key = self.preferences.flame_key_override.trim();
        if key.is_empty() {
            CurseForgeClient::from_config()
        } else {
            CurseForgeClient::new(key)
        }
    }

    fn tools_settings(&mut self, ui: &mut Ui) {
        settings_group_box(ui, "Editors", |ui| {
            ui.label("Text Editor");
            let inner_w = ui.available_width();
            let btn_w = 75.0_f32;
            let field_w = (inner_w - btn_w - 8.0).max(120.0);
            ui.horizontal(|ui| {
                ui.add_sized(
                    [field_w, 22.0],
                    egui::TextEdit::singleline(&mut self.preferences.text_editor_path),
                );
                if ui.add_sized([btn_w, 22.0], egui::Button::new("Browse")).clicked()
                    && let Some(picked) = rfd::FileDialog::new().pick_file()
                {
                    self.preferences.text_editor_path = picked.to_string_lossy().into_owned();
                }
            });
            ui.label(
                RichText::new("Used to edit component JSON files.")
                    .color(ui.visuals().weak_text_color()),
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Profilers", |ui| {
            ui.label("Profilers are accessible through the Launch dropdown menu.");
            ui.add_space(4.0);
            let label_w = 68.0_f32;
            let btn_w = 75.0_f32;
            let field_w = (ui.available_width() - label_w - btn_w - 14.0).max(110.0);

            ui.horizontal(|ui| {
                ui.add_sized([label_w, 22.0], egui::Label::new("JProfiler"));
                ui.add_sized(
                    [field_w, 22.0],
                    egui::TextEdit::singleline(&mut self.preferences.jprofiler_path),
                );
                if ui.add_sized([btn_w, 22.0], egui::Button::new("Browse")).clicked()
                    && let Some(picked) = rfd::FileDialog::new().pick_folder()
                {
                    self.preferences.jprofiler_path = picked.to_string_lossy().into_owned();
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(label_w + 6.0);
                if ui.add_sized([btn_w, 22.0], egui::Button::new("Check")).clicked() {
                    self.flash = check_tool_path("JProfiler", &self.preferences.jprofiler_path);
                }
                ui.add_space(6.0);
                let _ = ui.hyperlink_to(
                    "JProfiler Website",
                    "https://www.ej-technologies.com/products/jprofiler/overview.html",
                );
            });
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.add_sized([label_w, 22.0], egui::Label::new("VisualVM"));
                ui.add_sized(
                    [field_w, 22.0],
                    egui::TextEdit::singleline(&mut self.preferences.visualvm_path),
                );
                if ui.add_sized([btn_w, 22.0], egui::Button::new("Browse")).clicked()
                    && let Some(picked) = rfd::FileDialog::new().pick_file()
                {
                    self.preferences.visualvm_path = picked.to_string_lossy().into_owned();
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(label_w + 6.0);
                if ui.add_sized([btn_w, 22.0], egui::Button::new("Check")).clicked() {
                    self.flash = check_tool_path("VisualVM", &self.preferences.visualvm_path);
                }
                ui.add_space(6.0);
                let _ = ui.hyperlink_to("VisualVM Website", "https://visualvm.github.io/");
            });
        });
        ui.add_space(8.0);
        settings_group_box(ui, "World Tools", |ui| {
            ui.label(
                "Custom tools launchable on worlds from the instance Worlds menu. \
                Command supports the ${WORLD_PATH} placeholder.",
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new("Add").min_size(vec2(75.0, 22.0))).clicked() {
                    self.preferences.world_tools.push((String::new(), String::new()));
                    self.selected_world_tool_idx = Some(self.preferences.world_tools.len() - 1);
                }
                let can_remove = self
                    .selected_world_tool_idx
                    .is_some_and(|i| i < self.preferences.world_tools.len());
                if ui
                    .add_enabled(can_remove, egui::Button::new("Remove").min_size(vec2(75.0, 22.0)))
                    .clicked()
                    && let Some(idx) = self.selected_world_tool_idx.take()
                    && idx < self.preferences.world_tools.len()
                {
                    self.preferences.world_tools.remove(idx);
                }
            });
            ui.add_space(4.0);
            let table_w = ui.available_width().max(160.0);
            let col_browse = 36.0_f32;
            let col_name = 136.0_f32;
            let col_cmd = (table_w - col_name - col_browse - 8.0).max(100.0);
            let (highlight_bg, _) = Self::prism_highlight_colors(ui.visuals());
            let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());
            let tool_len = self.preferences.world_tools.len();
            settings_table_frame(
                ui,
                "world_tools_table",
                table_w,
                128.0,
                &[("Name", col_name), ("Command", col_cmd), ("", col_browse)],
                Some("No world tools configured."),
                tool_len,
                24.0,
                |ui, idx, row_w| {
                    let is_sel = self.selected_world_tool_idx == Some(idx);
                    let bg = if is_sel {
                        highlight_bg.gamma_multiply(0.25)
                    } else if idx % 2 == 1 {
                        alt_bg
                    } else {
                        base_bg
                    };
                    let (name, cmd) = &mut self.preferences.world_tools[idx];
                    egui::Frame::new().fill(bg).inner_margin(Margin::symmetric(2, 1)).show(ui, |ui| {
                        ui.set_width((row_w - 6.0).max(80.0));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let r1 = ui.add_sized([col_name - 6.0, 20.0], egui::TextEdit::singleline(name));
                            let r2 = ui.add_sized([col_cmd - 10.0, 20.0], egui::TextEdit::singleline(cmd));
                            if r1.gained_focus() || r2.gained_focus() || r1.clicked() || r2.clicked() {
                                self.selected_world_tool_idx = Some(idx);
                            }
                            if ui.add_sized([30.0, 20.0], egui::Button::new("...")).clicked()
                                && let Some(picked) = rfd::FileDialog::new().pick_file()
                            {
                                *cmd = format!("{} ${{WORLD_PATH}}", picked.to_string_lossy());
                                if name.trim().is_empty()
                                    && let Some(stem) = picked.file_stem()
                                {
                                    *name = stem.to_string_lossy().into_owned();
                                }
                            }
                        });
                    });
                },
            );
        });
    }

    fn proxy_settings(&mut self, ui: &mut Ui) {
        ui.label("This only applies to the launcher. Minecraft does not accept proxy settings.");
        ui.add_space(4.0);
        settings_group_box(ui, "Type", |ui| {
            for (val, label, tip) in [
                (
                    "Use system settings",
                    "Use system settings",
                    Some("Uses your system's default proxy settings."),
                ),
                ("None", "None", None),
                ("SOCKS5", "SOCKS5", None),
                ("HTTP", "HTTP", None),
            ] {
                let mut current = self.preferences.proxy_type.as_str();
                let resp = prism_radio(ui, &mut current, val, label);
                if let Some(tip) = tip {
                    resp.on_hover_text(tip);
                }
                if current != self.preferences.proxy_type {
                    self.preferences.proxy_type = val.into();
                }
            }
        });
        ui.add_space(8.0);
        let enable_editing = matches!(self.preferences.proxy_type.as_str(), "SOCKS5" | "HTTP");
        ui.add_enabled_ui(enable_editing, |ui| {
            settings_group_box(ui, "Address and Port", |ui| {
                let inner_w = ui.available_width();
                let port_w = 82.0_f32;
                let addr_w = (inner_w - port_w - 8.0).max(160.0);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [addr_w, 22.0],
                        egui::TextEdit::singleline(&mut self.preferences.proxy_addr).hint_text("127.0.0.1"),
                    );
                    let mut port = u32::from(self.preferences.proxy_port);
                    if settings_spinbox(ui, &mut port, 0..=65_535, 1, port_w, "", "", None) {
                        self.preferences.proxy_port = port as u16;
                    }
                });
            });
            ui.add_space(8.0);
            settings_group_box(ui, "Authentication", |ui| {
                let label_w = 82.0_f32;
                let field_w = (ui.available_width() - label_w - 8.0).max(140.0);
                ui.horizontal(|ui| {
                    ui.add_sized([label_w, 22.0], egui::Label::new("Username:"));
                    ui.add_sized([field_w, 22.0], egui::TextEdit::singleline(&mut self.preferences.proxy_user));
                });
                ui.horizontal(|ui| {
                    ui.add_sized([label_w, 22.0], egui::Label::new("Password:"));
                    ui.add_sized(
                        [field_w, 22.0],
                        egui::TextEdit::singleline(&mut self.preferences.proxy_pass).password(true),
                    );
                });
                ui.add_space(2.0);
                ui.label("Note: Proxy username and password are stored in plain text inside the launcher's configuration file!");
            });
        });
    }

    fn edit(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        page: &mut EditPage,
        notes: &mut NotesDraft,
        _body_height: f32,
    ) -> bool {
        let content_height = (ui.available_height() - 48.0).max(100.0);
        let mut close_dialog = false;

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), content_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                ui.vertical(|ui| {
                    ui.set_width(148.0);
                    ui.set_max_width(148.0);
                    egui::ScrollArea::vertical()
                        .id_salt("editor_sidebar_scroll")
                        .auto_shrink([false, false])
                        .max_height(content_height)
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(144.0);
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let sections = [
                                    (EditPage::Log, "Minecraft Log", "log"),
                                    (EditPage::Version, "Version", "star"),
                                    (EditPage::ManagedPack, "Managed Pack", "modrinth"),
                                    (EditPage::Mods, "Mods", "loadermods"),
                                    (EditPage::ResourcePacks, "Resource Packs", "resourcepacks"),
                                    (EditPage::ShaderPacks, "Shader Packs", "shaderpacks"),
                                    (EditPage::Notes, "Notes", "notes"),
                                    (EditPage::Worlds, "Worlds", "worlds"),
                                    (EditPage::Servers, "Servers", "server"),
                                    (EditPage::Screenshots, "Screenshots", "screenshots"),
                                    (EditPage::Settings, "Settings", "settings"),
                                    (EditPage::OtherLogs, "Other Logs", "log"),
                                ];
                                for (section, label, icon_key) in sections {
                                    if section == EditPage::ManagedPack && self.managed_pack.is_none() {
                                        continue;
                                    }
                                    let is_selected = *page == section;
                                    let (rect, resp) = ui.allocate_exact_size(vec2(144.0, 28.0), Sense::click());
                                    if is_selected {
                                        let fill = if resp.hovered() {
                                            Color32::from_rgb(55, 145, 128)
                                        } else {
                                            Color32::from_rgb(45, 128, 112)
                                        };
                                        ui.painter().rect_filled(rect, 4.0, fill);
                                    } else if resp.hovered() {
                                        ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(56, 56, 56));
                                    }

                                    if let Some(tex) = self.artwork.glyphs.get(icon_key) {
                                        let icon_rect = egui::Rect::from_min_size(
                                            pos2(rect.left() + 6.0, rect.center().y - 8.0),
                                            vec2(16.0, 16.0),
                                        );
                                        ui.painter().image(
                                            tex.id(),
                                            icon_rect,
                                            egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                            Color32::WHITE,
                                        );
                                    }

                                    let text_color = if is_selected || resp.hovered() {
                                        Color32::WHITE
                                    } else {
                                        Color32::from_gray(210)
                                    };
                                    ui.painter().text(
                                        pos2(rect.left() + 28.0, rect.center().y),
                                        Align2::LEFT_CENTER,
                                        label,
                                        FontId::proportional(12.0),
                                        text_color,
                                    );
                                    if resp.clicked() {
                                        *page = section;
                                    }
                                }
                            });
                        });
                });
                ui.add_space(6.0);
                vertical_separator(ui, content_height);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    let right_width = (ui.available_width() - 4.0).max(100.0);
                    ui.set_width(right_width);
                    ui.set_max_width(right_width);
                    match page {
                        EditPage::Version => self.editor_version_tab(ui, instance, content_height),
                        EditPage::ManagedPack => self.managed_pack_page(ui, instance),
                        EditPage::Log => self.editor_log_tab(ui, instance, content_height),
                        EditPage::Mods => self.editor_mods_tab(ui, instance, content_height),
                        EditPage::ResourcePacks => {
                            self.editor_packs_tab(ui, instance, "Resource Packs", "resourcepacks", "zip", content_height)
                        }
                        EditPage::ShaderPacks => {
                            self.editor_packs_tab(ui, instance, "Shader Packs", "shaderpacks", "zip", content_height)
                        }
                        EditPage::Notes => self.editor_notes_tab(ui, instance, notes, content_height),
                        EditPage::Worlds => self.worlds_page(ui, instance),
                        EditPage::Servers => self.editor_servers_tab(ui, instance, content_height),
                        EditPage::Screenshots => self.editor_screenshots_tab(ui, instance, content_height),
                        EditPage::Settings => self.editor_settings_tab(ui, instance, content_height),
                        EditPage::OtherLogs => self.editor_other_logs_tab(ui, instance, content_height),
                    }
                });
            },
        );

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        ui.horizontal(|ui| {
            if ui.button("Help").clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(WIKI));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().button_padding = vec2(12.0, 4.0);
                if ui.button("Close").clicked() {
                    // Closing used to throw away unsaved notes without a word.
                    // Save them first; stay open if saving fails (the error is shown).
                    close_dialog = !notes.dirty() || self.save_notes(instance, notes);
                }
                let is_running = self.launcher_cancel.is_some();
                if ui
                    .add_enabled(is_running, egui::Button::new("Kill"))
                    .clicked()
                {
                    self.act(ui.ctx(), Action::Kill);
                }
                let launch_popup_id = ui.make_persistent_id("editor_launch_menu");
                let (launch_rect, launch_resp) = ui.allocate_exact_size(vec2(84.0, 24.0), Sense::click());
                let btn_bg = if is_running {
                    ui.visuals().widgets.inactive.bg_fill
                } else if launch_resp.hovered() {
                    ui.visuals().widgets.hovered.bg_fill
                } else {
                    ui.visuals().widgets.inactive.bg_fill
                };
                ui.painter().rect_filled(launch_rect, 4.0, btn_bg);
                ui.painter().rect_stroke(
                    launch_rect,
                    4.0,
                    ui.visuals().widgets.inactive.bg_stroke,
                    egui::StrokeKind::Inside,
                );

                let arrow_w = 18.0;
                let sep_x = launch_rect.right() - arrow_w;
                let arrow_clicked = !is_running
                    && launch_resp.clicked()
                    && launch_resp.interact_pointer_pos().is_some_and(|pos| pos.x >= sep_x);
                let main_clicked = !is_running && launch_resp.clicked() && !arrow_clicked;

                let text_color = if is_running {
                    ui.visuals().weak_text_color()
                } else {
                    ui.visuals().text_color()
                };
                ui.painter().text(
                    pos2(launch_rect.left() + 10.0, launch_rect.center().y),
                    Align2::LEFT_CENTER,
                    "Launch",
                    FontId::proportional(12.0),
                    text_color,
                );
                ui.painter().text(
                    pos2(launch_rect.right() - 8.0, launch_rect.center().y),
                    Align2::CENTER_CENTER,
                    "▾",
                    FontId::proportional(10.0),
                    text_color,
                );

                if !is_running {
                    if arrow_clicked {
                        ui.memory_mut(|m| m.toggle_popup(launch_popup_id));
                    }
                    if main_clicked {
                        self.launch(ui.ctx(), instance.clone());
                    }
                    egui::popup_above_or_below_widget(
                        ui,
                        launch_popup_id,
                        &launch_resp,
                        egui::AboveOrBelow::Above,
                        egui::PopupCloseBehavior::CloseOnClick,
                        |ui| {
                            self.launch_menu(ui, instance.clone());
                        },
                    );
                }
            });
        });

        !close_dialog
    }

    fn editor_version_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 150.0).max(180.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.heading("Version");
                    ui.separator();
                    ui.add_space(2.0);
                    let comps = self.cached_components(instance);
                    if self.editor_selected_component.is_none() && !comps.is_empty() {
                        self.editor_selected_component = Some(0);
                    }
                    let filter = self.editor_search.to_ascii_lowercase();
                    let scroll_h = (height - 80.0).max(80.0);

                    // Table Header
                    let col_name_w = (left_width - 90.0).max(120.0);
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.add_sized([col_name_w - 24.0, 18.0], egui::Label::new(RichText::new("Name").strong()));
                        ui.add_sized([60.0, 18.0], egui::Label::new(RichText::new("Version").strong()));
                    });
                    ui.separator();

                    egui::ScrollArea::vertical()
                        .id_salt("editor_version_scroll")
                        .auto_shrink([false, false])
                        .max_height(scroll_h)
                        .show(ui, |ui| {
                            let table_w = left_width - 8.0;
                            for (idx, (name, version)) in comps.iter().enumerate() {
                                if !filter.is_empty()
                                    && !contains_ignore_ascii_case(name, &filter)
                                    && !contains_ignore_ascii_case(version, &filter)
                                {
                                    continue;
                                }
                                let is_sel = self.editor_selected_component == Some(idx);
                                let (row_rect, row_resp) = ui.allocate_exact_size(vec2(table_w, 22.0), Sense::click());
                                if is_sel {
                                    ui.painter().rect_filled(row_rect, 2.0, Color32::from_rgb(0, 120, 212));
                                } else if row_resp.hovered() {
                                    ui.painter().rect_filled(row_rect, 2.0, ui.visuals().widgets.hovered.bg_fill);
                                }
                                if row_resp.clicked() {
                                    self.editor_selected_component = Some(idx);
                                }

                                // Checkbox [✓]
                                let cb_rect = egui::Rect::from_center_size(
                                    pos2(row_rect.left() + 12.0, row_rect.center().y),
                                    vec2(14.0, 14.0),
                                );
                                ui.painter().rect_filled(
                                    cb_rect,
                                    2.0,
                                    if is_sel { Color32::from_rgb(0, 90, 180) } else { Color32::from_rgb(30, 140, 90) },
                                );
                                ui.painter().rect_stroke(
                                    cb_rect,
                                    2.0,
                                    Stroke::new(1.0_f32, Color32::from_gray(180)),
                                    egui::StrokeKind::Inside,
                                );
                                let p1 = pos2(cb_rect.left() + 3.0, cb_rect.center().y);
                                let p2 = pos2(cb_rect.left() + 6.0, cb_rect.center().y + 3.0);
                                let p3 = pos2(cb_rect.left() + 11.0, cb_rect.center().y - 3.0);
                                ui.painter().line_segment([p1, p2], Stroke::new(1.4_f32, Color32::WHITE));
                                ui.painter().line_segment([p2, p3], Stroke::new(1.4_f32, Color32::WHITE));

                                let text_color = if is_sel {
                                    Color32::WHITE
                                } else {
                                    ui.visuals().text_color()
                                };
                                ui.painter().text(
                                    pos2(row_rect.left() + 26.0, row_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    name,
                                    FontId::proportional(12.0),
                                    text_color,
                                );
                                ui.painter().text(
                                    pos2(row_rect.right() - 8.0, row_rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    version,
                                    FontId::proportional(12.0),
                                    text_color,
                                );
                            }
                        });

                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.editor_search)
                            .hint_text("Search")
                            .desired_width(left_width - 8.0),
                    );

                    if self.loader_picker.selected.is_some() {
                        self.loader_settings(ui, instance);
                    }
                },
            );

            ui.add_space(6.0);
            vertical_separator(ui, height);
            ui.add_space(6.0);

            ui.vertical(|ui| {
                ui.set_width(136.0);
                egui::ScrollArea::vertical()
                    .id_salt("editor_version_actions_scroll")
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(136.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let btn_w = 132.0;

                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Change Version")).clicked() {
                                self.flash = "Change Version clicked.".into();
                            }
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Move Up")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Move Down")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Remove")).clicked();

                            ui.separator();

                            ui.add_sized([btn_w, 24.0], egui::Button::new("Customize")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Edit")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Revert")).clicked();

                            ui.separator();

                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Install Loader")).clicked() {
                                if self.loader_picker.selected.is_none() {
                                    self.loader_picker.selected = Some(ModLoaderChoice::Fabric);
                                } else {
                                    self.loader_picker = LoaderPicker::default();
                                }
                            }
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Add to Minecraft.jar")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Replace Minecraft.jar")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Add Agents")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Add Empty")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Import Components")).clicked();

                            ui.separator();

                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Open .minecraft")).clicked()
                                && let Ok(dir) = instance.checked_game_dir() {
                                    self.open(&dir);
                                }
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Open libraries")).clicked() {
                                self.open(&self.store.root.join("libraries"));
                            }

                            ui.separator();

                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Reload")).clicked() {
                                self.reload();
                            }
                            ui.add_enabled(false, egui::Button::new("Download all").min_size(vec2(btn_w, 24.0)))
                                .on_disabled_hover_text("Not available in this build.");
                        });
                    });
            });
        });
    }

    fn editor_log_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        let owns_log = self.log_instance.as_ref() == Some(&instance.id);
        ui.horizontal(|ui| {
            ui.heading("Minecraft Log");
            ui.add_space(8.0);
            let mut updating = !self.log_sink.paused();
            if ui.add_enabled(
                owns_log || self.log_instance.is_none(),
                egui::Checkbox::new(&mut updating, "Keep updating"),
            ).changed() {
                self.log_sink.set_paused(!updating);
            }
            ui.checkbox(&mut self.editor_log_wrap_lines, "Wrap lines");
            ui.checkbox(&mut self.editor_log_color_lines, "Color lines");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().button_padding = vec2(10.0, 3.0);
                if ui.add_enabled(owns_log, egui::Button::new("Clear")).clicked() {
                    self.log_sink.clear();
                    self.log.clear();
                }
                ui.add_enabled(false, egui::Button::new("Upload"))
                    .on_disabled_hover_text("Uploading logs is not available in this build.");
                if ui.add_enabled(owns_log, egui::Button::new("Copy")).clicked() {
                    let mut text = String::with_capacity(self.log.iter().map(|line| line.len() + 1).sum());
                    for (index, line) in self.log.iter().enumerate() {
                        if index > 0 {
                            text.push('\n');
                        }
                        text.push_str(line);
                    }
                    ui.ctx().copy_text(text);
                    self.flash = "Log copied to clipboard.".into();
                }
            });
        });

        ui.add_space(4.0);
        let log_h = (height - 75.0).max(60.0);
        let filter = self.editor_log_search.to_ascii_lowercase();

        let log_resp = egui::Frame::new()
            .fill(Color32::from_rgb(18, 18, 18))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(45, 45, 45)))
            .corner_radius(4.0)
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                if self.log.is_empty() || !owns_log {
                    ui.colored_label(
                        Color32::from_gray(140),
                        "Launch an instance to see its console output here.",
                    );
                    None
                } else {
                    let matching: Vec<&String> = if filter.is_empty() {
                        self.log.iter().collect()
                    } else {
                        self.log.iter().filter(|l| contains_ignore_ascii_case(l, &filter)).collect()
                    };
                    let row_h = ui.text_style_height(&egui::TextStyle::Monospace).max(15.0);
                    let count = matching.len();
                    let scroll = egui::ScrollArea::both()
                        .id_salt(("editor_log_view", &instance.id))
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .max_height(log_h)
                        .show_rows(ui, row_h, count, |ui, row_range| {
                            for idx in row_range {
                                let Some(line) = matching.get(idx) else { continue };
                                let color = if self.editor_log_color_lines {
                                    use minecraft::LogLevel;
                                    match LogLevel::guess(line, LogLevel::Unknown) {
                                        LogLevel::Error | LogLevel::Fatal => Color32::from_rgb(255, 85, 85),
                                        LogLevel::Warning => Color32::from_rgb(255, 170, 0),
                                        LogLevel::Debug => Color32::from_rgb(85, 255, 255),
                                        _ => Color32::from_rgb(215, 215, 215),
                                    }
                                } else {
                                    Color32::from_rgb(215, 215, 215)
                                };
                                let rich = RichText::new(*line).monospace().color(color);
                                if self.editor_log_wrap_lines {
                                    ui.label(rich);
                                } else {
                                    ui.add(egui::Label::new(rich).truncate());
                                }
                            }
                        });
                    Some(scroll)
                }
            });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let search_w = (ui.available_width() - 140.0).max(100.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.editor_log_search)
                    .hint_text("Search")
                    .desired_width(search_w),
            );
            ui.button("Find").clicked();
            if ui.add_enabled(log_resp.inner.is_some(), egui::Button::new("Bottom")).clicked()
                && let Some(scroll) = log_resp.inner
            {
                let mut state = scroll.state;
                state.offset.y = (scroll.content_size.y - scroll.inner_rect.height()).max(0.0);
                state.store(ui.ctx(), scroll.id);
                ui.ctx().request_repaint();
            }
        });
    }

    fn editor_mods_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        let (mods_path, entries) = self.folder_listing(ui.ctx(), instance, "mods");
        let total = entries.len();
        let enabled_count = entries.iter().filter(|e| !e.name.ends_with(".disabled")).count();

        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 146.0).max(180.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.heading("Mods");
                    ui.separator();
                    ui.label(format!("{total} installed, {enabled_count} enabled"));
                    ui.add_space(2.0);

                    if self.editor_show_mod_downloader {
                        self.mod_browser(ui, instance);
                        ui.add_space(4.0);
                    }

                    let filter = self.editor_search.to_ascii_lowercase();
                    egui::ScrollArea::vertical()
                        .id_salt("editor_mods_scroll")
                        .auto_shrink([false, false])
                        .max_height((height - 75.0).max(60.0))
                        .show(ui, |ui| {
                            egui::Grid::new("editor_mods_grid")
                                .striped(true)
                                .min_col_width(80.0)
                                .spacing([16.0, 4.0])
                                .show(ui, |ui| {
                                    ui.strong("Enable");
                                    ui.strong("Name");
                                    ui.strong("Last Modified");
                                    ui.end_row();

                                    for entry in entries.iter() {
                                        if !filter.is_empty() && !contains_ignore_ascii_case(&entry.name, &filter) {
                                            continue;
                                        }

                                        let mut enabled = !entry.name.ends_with(".disabled");

                                        if ui.checkbox(&mut enabled, "").changed() {
                                            match set_resource_enabled(&entry.path, enabled) {
                                                Ok(new_path) => {
                                                    if self.editor_selected_item.as_ref() == Some(&entry.path) {
                                                        self.editor_selected_item = Some(new_path);
                                                    }
                                                    self.io_cache.invalidate();
                                                }
                                                Err(error) => self.show_error(error),
                                            }
                                        }

                                        let is_sel = self.editor_selected_item.as_ref() == Some(&entry.path);
                                        let clean_name = if entry.name.ends_with(".disabled") {
                                            entry.name.trim_end_matches(".disabled")
                                        } else {
                                            &entry.name
                                        };

                                        if ui.selectable_label(is_sel, clean_name).clicked() {
                                            self.editor_selected_item = Some(entry.path.clone());
                                        }

                                        ui.label(&entry.modified);
                                        ui.end_row();
                                    }
                                });
                        });

                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.editor_search)
                            .hint_text("Search")
                            .desired_width(left_width - 8.0),
                    );
                },
            );

            ui.add_space(4.0);
            vertical_separator(ui, height);
            ui.add_space(4.0);

            ui.vertical(|ui| {
                ui.set_width(136.0);
                egui::ScrollArea::vertical()
                    .id_salt("editor_mods_actions_scroll")
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(136.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let btn_w = 132.0;

                            let dl_label = if self.editor_show_mod_downloader {
                                "Hide Download"
                            } else {
                                "Download Mods"
                            };
                            if ui.add_sized([btn_w, 24.0], egui::Button::new(dl_label)).clicked() {
                                self.editor_show_mod_downloader = !self.editor_show_mod_downloader;
                            }
                            ui.add_enabled(false, egui::Button::new("Check for Updates ▾").min_size(vec2(btn_w, 24.0)))
                                .on_disabled_hover_text("Not available in this build.");
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Change Version")).clicked();
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Add File")).clicked()
                                && let Some(picked) = rfd::FileDialog::new()
                                    .add_filter("Mods (*.jar;*.zip)", &["jar", "zip"])
                                    .pick_file()
                                {
                                    self.io_cache.invalidate();
                                    if let Err(e) = add_resource(&picked, &mods_path) {
                                        self.show_error(e);
                                    } else {
                                        self.flash = "Added mod.".into();
                                    }
                                }

                            ui.separator();

                            let has_sel = self.editor_selected_item.is_some();
                            if ui.add_enabled(has_sel, egui::Button::new("Remove").min_size(vec2(btn_w, 24.0))).clicked() {
                                self.remove_selected_item();
                            }
                            for (label, enable) in [("Enable", true), ("Disable", false)] {
                                if ui.add_enabled(has_sel, egui::Button::new(label).min_size(vec2(btn_w, 24.0))).clicked()
                                    && let Some(target) = self.editor_selected_item.clone()
                                {
                                    match set_resource_enabled(&target, enable) {
                                        Ok(new_path) => {
                                            self.editor_selected_item = Some(new_path);
                                            self.io_cache.invalidate();
                                        }
                                        Err(error) => self.show_error(error),
                                    }
                                }
                            }

                            ui.separator();

                            ui.add_sized([btn_w, 24.0], egui::Button::new("View Homepage")).clicked();
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Export List")).clicked() {
                                let list = entries
                                    .iter()
                                    .map(|e| e.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                ui.ctx().copy_text(list);
                                self.flash = "Mod list copied to clipboard.".into();
                            }
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("View Folder")).clicked() {
                                let _ = fs::create_dir_all(&mods_path);
                                self.open(&mods_path);
                            }
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("View Configs")).clicked()
                                && let Ok(cfg_path) = instance_folder(instance, "config") {
                                    let _ = fs::create_dir_all(&cfg_path);
                                    self.open(&cfg_path);
                                }
                        });
                    });
            });
        });
    }

    fn editor_packs_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        label: &str,
        folder: &str,
        ext: &str,
        height: f32,
    ) {
        let (pack_path, entries) = self.folder_listing(ui.ctx(), instance, folder);
        let total = entries.len();
        let enabled_count = entries.iter().filter(|e| !e.name.ends_with(".disabled")).count();

        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 146.0).max(180.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.heading(label);
                    ui.separator();
                    ui.label(format!("{total} installed, {enabled_count} enabled"));
                    ui.add_space(2.0);

                    let filter = self.editor_search.to_ascii_lowercase();
                    egui::ScrollArea::vertical()
                        .id_salt(format!("editor_{folder}_scroll"))
                        .auto_shrink([false, false])
                        .max_height((height - 75.0).max(60.0))
                        .show(ui, |ui| {
                            egui::Grid::new(format!("editor_{folder}_grid"))
                                .striped(true)
                                .min_col_width(80.0)
                                .spacing([16.0, 4.0])
                                .show(ui, |ui| {
                                    ui.strong("Enable");
                                    ui.strong("Name");
                                    ui.strong("Last Modified");
                                    ui.end_row();

                                    for entry in entries.iter() {
                                        if !filter.is_empty() && !contains_ignore_ascii_case(&entry.name, &filter) {
                                            continue;
                                        }

                                        let mut enabled = !entry.name.ends_with(".disabled");

                                        if ui.checkbox(&mut enabled, "").changed() {
                                            match set_resource_enabled(&entry.path, enabled) {
                                                Ok(new_path) => {
                                                    if self.editor_selected_item.as_ref() == Some(&entry.path) {
                                                        self.editor_selected_item = Some(new_path);
                                                    }
                                                    self.io_cache.invalidate();
                                                }
                                                Err(error) => self.show_error(error),
                                            }
                                        }

                                        let is_sel = self.editor_selected_item.as_ref() == Some(&entry.path);
                                        let clean_name = if entry.name.ends_with(".disabled") {
                                            entry.name.trim_end_matches(".disabled")
                                        } else {
                                            &entry.name
                                        };

                                        if ui.selectable_label(is_sel, clean_name).clicked() {
                                            self.editor_selected_item = Some(entry.path.clone());
                                        }

                                        ui.label(&entry.modified);
                                        ui.end_row();
                                    }
                                });
                        });

                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.editor_search)
                            .hint_text("Search")
                            .desired_width(left_width - 8.0),
                    );
                },
            );

            ui.add_space(4.0);
            vertical_separator(ui, height);
            ui.add_space(4.0);

            ui.vertical(|ui| {
                ui.set_width(136.0);
                egui::ScrollArea::vertical()
                    .id_salt(format!("editor_{folder}_actions_scroll"))
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(136.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let btn_w = 132.0;

                            ui.add_sized([btn_w, 24.0], egui::Button::new(format!("Download {label}"))).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Check for Updates ▾")).clicked();
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Add File")).clicked()
                                && let Some(picked) = rfd::FileDialog::new()
                                    .add_filter(label, &[ext])
                                    .pick_file()
                                {
                                    self.io_cache.invalidate();
                                    if let Err(e) = add_resource(&picked, &pack_path) {
                                        self.show_error(e);
                                    } else {
                                        self.flash = "Added pack.".into();
                                    }
                                }

                            ui.separator();

                            let has_sel = self.editor_selected_item.is_some();
                            if ui.add_enabled(has_sel, egui::Button::new("Remove").min_size(vec2(btn_w, 24.0))).clicked() {
                                self.remove_selected_item();
                            }
                            for (label, enable) in [("Enable", true), ("Disable", false)] {
                                if ui.add_enabled(has_sel, egui::Button::new(label).min_size(vec2(btn_w, 24.0))).clicked()
                                    && let Some(target) = self.editor_selected_item.clone()
                                {
                                    match set_resource_enabled(&target, enable) {
                                        Ok(new_path) => {
                                            self.editor_selected_item = Some(new_path);
                                            self.io_cache.invalidate();
                                        }
                                        Err(error) => self.show_error(error),
                                    }
                                }
                            }

                            ui.separator();

                            ui.add_sized([btn_w, 24.0], egui::Button::new("View Homepage")).clicked();
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("View Folder")).clicked() {
                                let _ = fs::create_dir_all(&pack_path);
                                self.open(&pack_path);
                            }
                        });
                    });
            });
        });
    }

    fn editor_notes_tab(&mut self, ui: &mut Ui, instance: &Instance, notes: &mut NotesDraft, height: f32) {
        ui.heading("Notes");
        ui.separator();
        if let Some(error) = &notes.load_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.button("Retry loading notes").clicked() {
                *notes = NotesDraft::load(&self.store, instance);
            }
            return;
        }
        let _edit_h = (height - 80.0).max(100.0);
        ui.add(
            egui::TextEdit::multiline(&mut notes.text)
                .desired_rows(15)
                .desired_width(ui.available_width()),
        );
        ui.add_space(6.0);
        if ui
            .add_enabled(notes.dirty(), egui::Button::new("Save Notes").min_size(vec2(100.0, 26.0)))
            .clicked()
        {
            self.save_notes(instance, notes);
        }
    }

    fn editor_servers_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        let game_dir = instance.checked_game_dir().unwrap_or_else(|_| instance.path.clone());
        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 146.0).max(180.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.heading("Servers");
                    ui.separator();
                    ui.label("Manage multiplayer servers configured for this instance.");
                    ui.add_space(6.0);

                    let list_h = (height - 180.0).max(60.0);
                    group_box(ui, "Server List", |ui| {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), list_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.label("No servers configured or servers.dat is managed in-game.");
                            },
                        );
                    });

                    ui.add_space(6.0);
                    group_box(ui, "Server Details", |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Name:");
                            let mut name = String::new();
                            ui.add(egui::TextEdit::singleline(&mut name).desired_width(180.0));
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Address:");
                            let mut addr = String::new();
                            ui.add(egui::TextEdit::singleline(&mut addr).desired_width(180.0));
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Resources:");
                            let mut choice = "Ask to download";
                            egui::ComboBox::from_id_salt("server_res_combo")
                                .selected_text(choice)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut choice, "Ask to download", "Ask to download");
                                    ui.selectable_value(&mut choice, "Always download", "Always download");
                                    ui.selectable_value(&mut choice, "Never download", "Never download");
                                });
                        });
                    });
                },
            );

            ui.add_space(4.0);
            vertical_separator(ui, height);
            ui.add_space(4.0);

            ui.vertical(|ui| {
                ui.set_width(136.0);
                egui::ScrollArea::vertical()
                    .id_salt("editor_servers_actions_scroll")
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(136.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let btn_w = 132.0;

                            ui.add_sized([btn_w, 24.0], egui::Button::new("Add")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Remove")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Move Up")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Move Down")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Join")).clicked();

                            ui.separator();

                            ui.add_sized([btn_w, 24.0], egui::Button::new("Refresh")).clicked();
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("View Folder")).clicked() {
                                self.open(&game_dir);
                            }
                        });
                    });
            });
        });
    }

    fn editor_screenshots_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        let (shots_path, entries) = self.folder_listing(ui.ctx(), instance, "screenshots");
        let total = entries.len();

        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 146.0).max(180.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.heading("Screenshots");
                    ui.separator();
                    ui.label(format!("{total} available"));
                    ui.add_space(2.0);

                    if entries.is_empty() {
                        ui.label("No screenshots captured yet. Press F2 in-game to take screenshots.");
                    } else {
                        let filter = self.editor_search.to_ascii_lowercase();
                        egui::ScrollArea::vertical()
                            .id_salt("editor_screenshots_scroll")
                            .auto_shrink([false, false])
                            .max_height((height - 75.0).max(60.0))
                            .show(ui, |ui| {
                                egui::Grid::new("editor_screenshots_grid")
                                    .striped(true)
                                    .min_col_width(120.0)
                                    .spacing([16.0, 4.0])
                                    .show(ui, |ui| {
                                        ui.strong("Filename");
                                        ui.strong("Date Modified");
                                        ui.end_row();

                                        for entry in entries.iter() {
                                            if !filter.is_empty() && !contains_ignore_ascii_case(&entry.name, &filter) {
                                                continue;
                                            }

                                            let is_sel = self.editor_selected_item.as_ref() == Some(&entry.path);
                                            if ui.selectable_label(is_sel, &entry.name).clicked() {
                                                self.editor_selected_item = Some(entry.path.clone());
                                            }
                                            ui.label(&entry.modified);
                                            ui.end_row();
                                        }
                                    });
                            });

                        ui.add_space(4.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.editor_search)
                                .hint_text("Search")
                                .desired_width(left_width - 8.0),
                        );
                    }
                },
            );

            ui.add_space(4.0);
            vertical_separator(ui, height);
            ui.add_space(4.0);

            ui.vertical(|ui| {
                ui.set_width(136.0);
                egui::ScrollArea::vertical()
                    .id_salt("editor_screenshots_actions_scroll")
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(136.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let btn_w = 132.0;

                            let has_sel = self.editor_selected_item.is_some();
                            let image_to_copy = entries.iter().find(|entry| {
                                self.editor_selected_item.as_ref() == Some(&entry.path)
                                    && screenshot::is_png(&entry.path)
                            });
                            ui.add_enabled(false, egui::Button::new("Upload").min_size(vec2(btn_w, 24.0)))
                                .on_disabled_hover_text("Uploading screenshots is not available in this build.");
                            if ui.add_enabled(image_to_copy.is_some(), egui::Button::new("Copy Image").min_size(vec2(btn_w, 24.0))).clicked()
                                && let Some(entry) = image_to_copy {
                                    let result = instance_folder(instance, "screenshots").and_then(|folder| {
                                        ensure!(entry.path.parent() == Some(folder.as_path()), "Select an image in this instance's screenshots folder");
                                        screenshot::copy_image(ui.ctx(), &entry.path)
                                    });
                                    match result {
                                        Ok(()) => self.flash = "Screenshot copied to clipboard.".into(),
                                        Err(error) => self.show_error(error.context("Copy screenshot image")),
                                    }
                                }
                            if ui.add_enabled(has_sel, egui::Button::new("Copy File(s)").min_size(vec2(btn_w, 24.0))).clicked()
                                && let Some(target) = &self.editor_selected_item {
                                    ui.ctx().copy_text(target.display().to_string());
                                    self.flash = "File path copied to clipboard.".into();
                                }
                            if ui.add_enabled(has_sel, egui::Button::new("Delete").min_size(vec2(btn_w, 24.0))).clicked() {
                                self.remove_selected_item();
                            }
                            ui.add_enabled(false, egui::Button::new("Rename").min_size(vec2(btn_w, 24.0)))
                                .on_disabled_hover_text("Not available in this build.");

                            ui.separator();

                            if ui.add_sized([btn_w, 24.0], egui::Button::new("View Folder")).clicked() {
                                let _ = fs::create_dir_all(&shots_path);
                                self.open(&shots_path);
                            }
                        });
                    });
            });
        });
    }

    fn editor_settings_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        egui::ScrollArea::vertical()
            .id_salt(("editor_settings_scroll", &instance.id))
            .max_height(height)
            .show(ui, |ui| {
                ui.heading("Settings");
                ui.separator();
                ui.add_space(2.0);

                ui.horizontal(|ui| {
                    if ui.button("Open Global Settings").clicked() {
                        self.dialog = Some(Dialog::Settings(SettingPage::General));
                    }
                    ui.label(RichText::new("The settings here are overrides for global settings.").italics());
                });
                ui.add_space(6.0);

                self.editor_game_window_settings(ui, instance);

                ui.add_space(8.0);

                self.instance_java_settings(ui, instance);

                ui.add_space(8.0);

                self.instance_custom_commands(ui, instance);
                ui.add_space(8.0);
                group_box(ui, "Game Time", |ui| {
                    let total_dur = crate::instances::prettify_duration(instance.total_time_played, true);
                    ui.label(format!("Total playtime for this instance: {total_dur}"));
                });
            });
    }

    fn editor_game_window_settings(&mut self, ui: &mut Ui, instance: &Instance) {
        if self.instance_window_draft.as_ref().is_none_or(|(id, _, _)| id != &instance.id) {
            match instance.launch_overrides() {
                Ok(overrides) => {
                    let window = overrides.window.unwrap_or_else(|| self.preferences.game_window());
                    self.instance_window_draft = Some((instance.id.clone(), overrides.window.is_some(), window));
                }
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                    return;
                }
            }
        }
        let (_, enabled, window) = self.instance_window_draft.as_mut().unwrap();
        let save = group_box(ui, "Game Window", |ui| {
            ui.checkbox(enabled, "Override global window settings");
            ui.add_enabled_ui(*enabled, |ui| {
                ui.checkbox(&mut window.maximized, "Start Minecraft maximized");
                ui.add_enabled_ui(!window.maximized, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Window size");
                        ui.add(egui::DragValue::new(&mut window.width).range(1..=16_384));
                        ui.label("×");
                        ui.add(egui::DragValue::new(&mut window.height).range(1..=16_384));
                    });
                });
            });
            ui.button("Save Window Settings").clicked()
        });
        if save && !ui.is_sizing_pass() {
            let window = (*enabled).then_some(*window);
            match self.store.set_game_window_override(instance, window) {
                Ok(()) => self.flash = "Window settings saved.".into(),
                Err(error) => self.show_error(error),
            }
        }
    }

    fn editor_other_logs_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        ui.heading("Other Logs");
        ui.separator();
        ui.add_space(4.0);
        let (logs_folder, log_entries) = self.folder_listing(ui.ctx(), instance, "logs");
        let (_, crash_entries) = self.folder_listing(ui.ctx(), instance, "crash-reports");
        let has_logs = !log_entries.is_empty() || !crash_entries.is_empty();

        ui.horizontal(|ui| {
            let selected_label = self
                .editor_selected_log_file
                .as_deref()
                .unwrap_or(if has_logs { "Select a log file" } else { "No log files found" });

            egui::ComboBox::from_id_salt("other_logs_combo")
                .selected_text(selected_label)
                .width(220.0)
                .show_ui(ui, |ui| {
                    for (prefix, entries) in [("logs", &log_entries), ("crash-reports", &crash_entries)] {
                        for entry in entries.iter() {
                            let label = format!("{prefix}/{}", entry.name);
                            let is_sel = self.editor_selected_log_file.as_deref() == Some(label.as_str());
                            if ui.selectable_label(is_sel, &label).clicked() {
                                self.editor_selected_item = Some(entry.path.clone());
                                self.editor_selected_log_file = Some(label);
                            }
                        }
                    }
                });

            let has_sel = self.editor_selected_item.is_some();
            if ui.add_enabled(has_sel, egui::Button::new("Delete Selected")).clicked() {
                self.remove_selected_item();
                if self.editor_selected_item.is_none() {
                    self.editor_selected_log_file = None;
                    self.editor_cached_other_log = None;
                }
            }
            if ui.button("Delete All").clicked() {
                let mut failures = Vec::new();
                for entry in log_entries.iter().chain(crash_entries.iter()) {
                    if let Err(error) = fs::remove_file(&entry.path) {
                        failures.push(format!("{}: {error}", entry.name));
                    }
                }
                self.io_cache.invalidate();
                self.editor_selected_item = None;
                self.editor_selected_log_file = None;
                self.editor_cached_other_log = None;
                if !failures.is_empty() {
                    self.show_error(anyhow::anyhow!(
                        "Some files could not be removed:\n{}",
                        failures.join("\n")
                    ));
                }
            }
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.editor_log_keep_updating, "Keep updating");
            ui.checkbox(&mut self.editor_log_wrap_lines, "Wrap lines");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled(false, egui::Button::new("Upload"))
                    .on_disabled_hover_text("Uploading logs is not available in this build.");
                if ui.button("Copy").clicked()
                    && let Some(path) = self.editor_selected_item.clone()
                {
                    match fs::read_to_string(&path) {
                        Ok(content) => {
                            ui.ctx().copy_text(content);
                            self.flash = "Log copied to clipboard.".into();
                        }
                        Err(error) => {
                            let context = format!("Reading {}", path.display());
                            self.show_error(anyhow::Error::from(error).context(context));
                        }
                    }
                }
                if ui.button("Open Folder").clicked() {
                    self.open(&logs_folder);
                }
            });
        });

        ui.add_space(4.0);
        let log_h = (height - 110.0).max(60.0);
        let filter = self.editor_log_search.to_ascii_lowercase();

        match self.editor_selected_item.clone() {
            Some(path) => self.refresh_other_log(ui.ctx(), &path),
            None => self.editor_cached_other_log = None,
        }

        let wrap_lines = self.editor_log_wrap_lines;
        let keep_updating = self.editor_log_keep_updating;
        let log_resp = egui::Frame::new()
            .fill(Color32::from_rgb(18, 18, 18))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(45, 45, 45)))
            .corner_radius(4.0)
            .inner_margin(Margin::same(6))
            .show(ui, |ui| match &mut self.editor_cached_other_log {
                None => {
                    ui.colored_label(Color32::from_gray(140), "Select a log file above to view its contents.");
                }
                Some(cached) => {
                    if let Some(error) = &cached.error {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            format!("Could not read the selected log file: {error}"),
                        );
                        return;
                    }
                    if cached.truncated {
                        ui.label(RichText::new("Only the last 4 MiB of this file is shown.").weak());
                    }
                    // The search result is memoised, so typing in the box does not rescan
                    // every line on every frame.
                    cached.update_matches(&filter);
                    let cached = &*cached;
                    let row_h = ui.text_style_height(&egui::TextStyle::Monospace).max(15.0);
                    let count = if filter.is_empty() { cached.lines.len() } else { cached.matches.len() };
                    egui::ScrollArea::both()
                        .id_salt("other_log_view_scroll")
                        .auto_shrink([false, false])
                        .stick_to_bottom(keep_updating)
                        .max_height(log_h)
                        .show_rows(ui, row_h, count, |ui, row_range| {
                            for idx in row_range {
                                let line_index = if filter.is_empty() {
                                    idx
                                } else {
                                    match cached.matches.get(idx) {
                                        Some(&line_index) => line_index,
                                        None => continue,
                                    }
                                };
                                let Some(line) = cached.lines.get(line_index) else { continue };
                                let rich = RichText::new(line.as_str())
                                    .monospace()
                                    .color(Color32::from_rgb(215, 215, 215));
                                if wrap_lines {
                                    ui.label(rich);
                                } else {
                                    ui.add(egui::Label::new(rich).truncate());
                                }
                            }
                        });
                }
            });

        if log_resp.response.hovered()
            && ui.input(|i| i.raw_scroll_delta.y > 0.0 || i.smooth_scroll_delta.y > 0.0)
        {
            self.editor_log_keep_updating = false;
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.editor_log_search)
                    .hint_text("Search")
                    .desired_width(180.0),
            );
            ui.button("Find").clicked();
            ui.separator();
            if ui.button("Bottom").clicked() {
                self.editor_log_keep_updating = true;
            }
        });
    }

    fn save_notes(&mut self, instance: &Instance, notes: &mut NotesDraft) -> bool {
        match self.store.set_notes(instance, &notes.text) {
            Ok(()) => {
                notes.saved.clone_from(&notes.text);
                self.flash = "Saved notes.".into();
                true
            }
            Err(error) => {
                self.show_error(error);
                false
            }
        }
    }

    fn worlds_page(&mut self, ui: &mut Ui, instance: &Instance) {
        let game_dir = match instance.checked_game_dir() {
            Ok(path) => path,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                return;
            }
        };
        let request = self.world_join_support.entry(instance.version.clone()).or_default();
        let retry = match request {
            Request::Idle => true,
            Request::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking Quick Play support…");
                });
                false
            }
            Request::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                ui.button("Retry Quick Play check").clicked()
            }
            Request::Ready(_) => false,
        };
        if retry && !ui.is_sizing_pass() {
            let (root, version) = (self.store.root.clone(), instance.version.clone());
            *request = spawn_request(ui.ctx(), &self.tx, move |id| {
                let result = minecraft::supports_world_join(&root, &version);
                Event::WorldJoinSupport(version, id, result)
            });
        }
        let show_join = request.ready() == Some(&true) && self.launcher_cancel.is_none();
        match self.world_browser.show(ui, &game_dir, show_join) {
            Some(WorldAction::Join(target)) => {
                if self.accounts.iter().any(|account| account.uuid == self.preferences.active_account) {
                    self.launch_with_target(ui.ctx(), instance.clone(), Some(target), None);
                } else {
                    self.show_error(anyhow::anyhow!(
                        "Select a default account in Settings → Accounts before joining a world."
                    ));
                }
            }
            Some(WorldAction::OpenFolder(path)) => {
                if path == game_dir.join("saves")
                    && let Err(error) = fs::create_dir_all(&path)
                {
                    self.show_error(error.into());
                } else {
                    self.open(&path);
                }
            }
            None => {}
        }
    }

    fn loader_settings(&mut self, ui: &mut Ui, instance: &Instance) {
        ui.add_space(9.0);
        ui.separator();
        let has_loader = match self.cached_loader_info(instance) {
            Ok((found, _)) => found,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return;
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for loader in ModLoaderChoice::INSTALLABLE {
                let Some(uid) = loader.uid() else { continue };
                if ui
                    .add_enabled(
                        self.launcher_cancel.is_none() && !self.mods.installing,
                        egui::Button::new(format!("Install {}...", loader.name())).min_size(vec2(0.0, 24.0)),
                    )
                    .clicked()
                {
                    let id = self.next_request_id();
                    self.loader_picker = LoaderPicker {
                        selected: Some(loader),
                        working: true,
                        request_id: id,
                        ..Default::default()
                    };
                    let (tx, ctx, version) = (
                        self.tx.clone(),
                        ui.ctx().clone(),
                        instance.version.clone(),
                    );
                    thread::spawn(move || {
                        let result = run_guarded(|| minecraft::loader_version_details(uid, &version));
                        let _ = tx.send(Event::LoaderVersions(id, result));
                        ctx.request_repaint();
                    });
                }
            }
            if has_loader
                && ui
                    .add_enabled(
                        self.launcher_cancel.is_none() && !self.mods.installing,
                        egui::Button::new("Remove Loader").min_size(vec2(0.0, 24.0)),
                    )
                    .clicked()
            {
                match self.store.set_loader(instance, None) {
                    Ok(()) => {
                        self.loader_picker = LoaderPicker::default();
                        self.mods = ModBrowser::default();
                        self.reload();
                        self.flash = "Removed loader.".into();
                    }
                    Err(error) => self.show_error(error),
                }
            }
        });
        let Some(loader) = self.loader_picker.selected else {
            return;
        };
        let Some(uid) = loader.uid() else {
            return;
        };
        if self.loader_picker.working {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading compatible versions…");
            });
        } else if self.loader_picker.available.is_empty() {
            ui.label("No compatible loader versions were found.");
        } else {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("loader-version")
                    .height(190.0)
                    .selected_text(&self.loader_picker.version)
                    .show_ui(ui, |ui| {
                        for version in &self.loader_picker.available {
                            ui.selectable_value(
                                &mut self.loader_picker.version,
                                version.clone(),
                                version,
                            );
                        }
                    });
                if ui
                    .add_enabled(
                        self.launcher_cancel.is_none() && !self.mods.installing,
                        egui::Button::new("Install"),
                    )
                    .clicked()
                {
                    match self.store.set_loader(
                        instance,
                        Some((uid, &self.loader_picker.version)),
                    ) {
                        Ok(()) => {
                            self.flash = format!(
                                "Installed {} {}.",
                                loader.name(), self.loader_picker.version
                            );
                            self.loader_picker = LoaderPicker::default();
                            self.mods = ModBrowser::default();
                            self.reload();
                        }
                        Err(error) => self.show_error(error),
                    }
                }
            });
        }
    }

    fn mod_browser(&mut self, ui: &mut Ui, instance: &Instance) {
        if ui
            .button(if self.mods.visible {
                "Close Modrinth"
            } else {
                "Download Mods..."
            })
            .clicked()
        {
            self.mods.visible = !self.mods.visible;
        }
        if !self.mods.visible {
            return;
        }
        let loader = match self.cached_loader_info(instance) {
            Ok((_, Some(loader))) => loader,
            Ok((_, None)) => {
                ui.label("Install Fabric or Quilt on the Version page to download compatible mods.");
                return;
            }
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return;
            }
        };
        ui.horizontal_wrapped(|ui| {
            let input = ui.add(
                egui::TextEdit::singleline(&mut self.mods.query)
                    .hint_text("Search Modrinth")
                    .desired_width((ui.available_width() - 96.0).max(100.0)),
            );
            let enter = pressed_enter(ui, &input);
            if ui
                .add_enabled(!self.mods.searching, egui::Button::new("Search"))
                .clicked()
                || (enter && !self.mods.searching)
            {
                let id = self.next_request_id();
                self.mods.searching = true;
                self.mods.request_id = id;
                self.mods.results.clear();
                let (tx, ctx, version, query) = (
                    self.tx.clone(),
                    ui.ctx().clone(),
                    instance.version.clone(),
                    self.mods.query.clone(),
                );
                thread::spawn(move || {
                    let result = run_guarded(|| modrinth::search(&query, &version, loader));
                    let _ = tx.send(Event::ModResults(id, result));
                    ctx.request_repaint();
                });
            }
            if self.mods.searching || self.mods.installing {
                ui.spinner();
            }
        });
        let mut selection = None;
        egui::ScrollArea::vertical()
            .id_salt("modrinth-search")
            .max_height(155.0)
            .show(ui, |ui| {
                for project in &self.mods.results {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.mods.installing && self.launcher_cancel.is_none(),
                                egui::Button::new("Install"),
                            )
                            .clicked()
                        {
                            selection = Some(project.id.clone());
                        }
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&project.title).strong()).truncate(),
                            )
                            .on_hover_text(&project.description);
                            ui.add(egui::Label::new(&project.author).truncate());
                        });
                    });
                }
            });
        if let Some(project_id) = selection {
            self.mods.installing = true;
            let (tx, ctx, instance) = (self.tx.clone(), ui.ctx().clone(), instance.clone());
            thread::spawn(move || {
                let result = run_guarded(|| modrinth::install(&instance, &project_id, loader));
                let _ = tx.send(Event::ModInstalled(result));
                ctx.request_repaint();
            });
        }
        ui.separator();
    }
}

impl eframe::App for Launcher {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.process_forwarded_startup(ctx);
        self.events(ctx);
        self.flush_pending_saves(ctx, false);
        if !self.shell_busy() && let Some(id) = self.pending_instance_editor.take() {
            self.show_instance_on_startup(ctx, id);
        }
        self.handle_archive_input(ctx);
        self.protect_dialog_on_close(ctx);
        #[cfg(target_os = "macos")]
        self.native_menu_events(ctx);
        #[cfg(target_os = "macos")]
        let show_local_menu = self.native_menu.is_none() && self.preferences.show_menu_bar;
        #[cfg(not(target_os = "macos"))]
        let show_local_menu = self.preferences.show_menu_bar;
        if show_local_menu {
            egui::TopBottomPanel::top("menus").show(ctx, |ui| {
                self.disable_shell_input(ui);
                self.menu_bar(ui);
            });
        }
        if !self.preferences.show_menu_bar {
            egui::TopBottomPanel::top("launcher_toolbar")
                .exact_height(38.0)
                .frame(Frame::side_top_panel(&ctx.style()).inner_margin(Margin::symmetric(3, 4)))
                .show(ctx, |ui| {
                    self.disable_shell_input(ui);
                    self.toolbars(ui);
                });
        }
        if !self.preferences.hide_status {
            egui::TopBottomPanel::bottom("status")
                .exact_height(FOOTER_ROW_HEIGHT + 2.0)
                .frame(Frame::side_top_panel(&ctx.style()).inner_margin(Margin::symmetric(2, 1)))
                .show(ctx, |ui| {
                    self.disable_shell_input(ui);
                    self.footer(ui);
                });
        }
        if self.preferences.show_news_toolbar {
            egui::TopBottomPanel::bottom("news_toolbar")
                .exact_height(29.0)
                .frame(Frame::side_top_panel(&ctx.style()).inner_margin(Margin { left: 2, right: 3, top: 2, bottom: 3 }))
                .show(ctx, |ui| {
                    self.disable_shell_input(ui);
                    self.news_toolbar(ui);
                });
        }
        if !self.preferences.hide_instance_toolbar {
            egui::SidePanel::right("instance_toolbar")
                .resizable(false)
                .exact_width(INSTANCE_TOOLBAR_WIDTH)
                .frame(
                    Frame::new()
                        .fill(ctx.style().visuals.panel_fill)
                        .inner_margin(Margin::symmetric(2, 4)),
                )
                .show(ctx, |ui| {
                    self.disable_shell_input(ui);
                    self.instance_tools(ui);
                });
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(ctx.style().visuals.extreme_bg_color))
            .show(ctx, |ui| {
                self.disable_shell_input(ui);
                self.instance_grid(ui);
            });
        self.shortcuts(ctx);
        let error_shown = self.show_dialog(ctx);
        self.show_modpack_install(ctx);
        if !error_shown {
            self.show_error_dialog(ctx);
        }
        if !self.shell_busy()
            && (!self.queued_imports.is_empty() || self.pending_instance_editor.is_some())
        {
            ctx.request_repaint();
        }
    }
}

fn vertical_separator(ui: &mut Ui, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(1.0, height), Sense::hover());
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter().vline(rect.center().x, rect.top()..=rect.bottom(), stroke);
}

fn dialog_body<R>(ui: &mut Ui, max_height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::ScrollArea::vertical()
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, add)
        .inner
}

fn dialog_buttons<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(6.0);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 26.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().button_padding = vec2(14.0, 4.0);
            ui.spacing_mut().interact_size.x = 75.0;
            ui.spacing_mut().interact_size.y = 24.0;
            add(ui)
        },
    )
    .inner
}

fn group_dialog_buttons(ui: &mut Ui, confirm: &str, cancel: &str) -> (Response, Response) {
    dialog_buttons(ui, |ui| {
        // The footer is laid out from the right. Qt places the affirmative action
        // first on Windows and the default Linux layout, and last on macOS.
        if cfg!(target_os = "macos") {
            (ui.button(confirm), ui.button(cancel))
        } else {
            let cancel = ui.button(cancel);
            (ui.button(confirm), cancel)
        }
    })
}

fn last_launch_time(config: &str) -> Option<u64> {
    config.lines().find_map(|line| {
        let (key, value) = line.trim_start_matches('\u{feff}').split_once('=')?;
        if key.trim() != "lastLaunchTime" {
            return None;
        }
        value.trim().parse::<u64>().ok().filter(|&timestamp| timestamp > 0)
    })
}

fn format_date(iso: &str) -> String {
    let date = iso.split_once('T').map_or(iso, |(date, _)| date);
    if let Some((year, month_day)) = date.split_once('-')
        && let Some((month, day)) = month_day.split_once('-')
        && year.len() == 4
        && year.bytes().all(|digit| digit.is_ascii_digit())
        && month.len() == 2
        && month.bytes().all(|digit| digit.is_ascii_digit())
        && month.parse::<u8>().is_ok_and(|month| (1..=12).contains(&month))
        && day.len() == 2
        && day.bytes().all(|digit| digit.is_ascii_digit())
        && day.parse::<u8>().is_ok_and(|day| (1..=31).contains(&day))
    {
        return format!("{day}-{month}-{year}");
    }
    iso.to_string()
}

struct VersionTableCell<'a> {
    version: &'a str,
    release_time: &'a str,
    kind: &'a str,
    recommended: bool,
}

#[derive(Default)]
struct VersionSelectOutcome {
    search_changed: bool,
    retry_clicked: bool,
    manual_enter: bool,
}

fn filter_loader_versions(versions: &[minecraft::LoaderVersionInfo], query: &str) -> Vec<usize> {
    let search = query.trim().to_ascii_lowercase();
    versions
        .iter()
        .enumerate()
        .filter(|(_, info)| search.is_empty() || contains_ignore_ascii_case(&info.version, &search))
        .map(|(idx, _)| idx)
        .collect()
}

fn paint_info_label(ui: &Ui, rect: egui::Rect, fill: Color32, message: &str, font_size: f32) {
    let padding = 10.0;
    let background = if ui.visuals().dark_mode {
        Color32::WHITE
    } else {
        ui.visuals().text_color()
    };
    let foreground = fill.gamma_multiply_u8(190);
    let text_color = background.blend(foreground);
    let bold = egui::FontFamily::Name(Arc::from(WINDOWS_WELCOME_BOLD));
    let real_bold = ui.fonts(|fonts| fonts.families().contains(&bold));
    let font_family = if real_bold {
        bold
    } else {
        egui::FontFamily::Proportional
    };
    let mut layout = egui::text::LayoutJob::simple(
        message.to_owned(),
        FontId::new(font_size, font_family),
        text_color,
        (rect.width() - 2.0 * padding).max(1.0),
    );
    layout.halign = Align::Center;
    let text = ui.fonts(|fonts| fonts.layout_job(layout));
    let origin = rect.center() - text.rect.center().to_vec2();
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect(
        text.rect.translate(origin.to_vec2()).expand(padding),
        5,
        background,
        Stroke::new(1.0_f32, foreground),
        egui::StrokeKind::Inside,
    );
    if real_bold {
        painter.galley(origin, text, text_color);
    } else {
        let offset = vec2(0.5, 0.0);
        painter.galley(origin - offset, text.clone(), text_color);
        painter.galley(origin + offset, text, text_color);
    }
}

const WINDOWS_WELCOME_BOLD: &str = "Tahoma Bold";

#[cfg(windows)]
fn windows_fonts_dir() -> PathBuf {
    std::env::var_os("WINDIR")
        .map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from)
        .join("Fonts")
}

#[cfg(windows)]
fn add_windows_ui_fonts(defs: &mut egui::FontDefinitions) -> bool {
    let directory = windows_fonts_dir();
    let proportional = defs
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    let regular = fs::read(directory.join("segoeui.ttf")).ok();
    let has_regular = regular.is_some();
    if let Some(data) = regular {
        let name = "Segoe UI".to_owned();
        defs.font_data
            .insert(name.clone(), Arc::new(egui::FontData::from_owned(data)));
        proportional.insert(0, name);
    }
    let Ok(bold) = fs::read(directory.join("tahomabd.ttf")) else {
        return has_regular;
    };
    let name = WINDOWS_WELCOME_BOLD.to_owned();
    defs.font_data
        .insert(name.clone(), Arc::new(egui::FontData::from_owned(bold)));
    let mut bold_family = proportional.clone();
    bold_family.insert(0, name);
    defs.families.insert(
        egui::FontFamily::Name(Arc::from(WINDOWS_WELCOME_BOLD)),
        bold_family,
    );
    true
}

fn load_system_cjk_fonts() -> Vec<(&'static str, Vec<u8>)> {
    let mut fonts = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let font_dir = windows_fonts_dir();
        for candidate in ["msyh.ttc", "msyh.ttf", "simsun.ttc", "malgun.ttf", "msgothic.ttc", "meiryo.ttc"] {
            let path = font_dir.join(candidate);
            if path.exists()
                && let Ok(data) = fs::read(&path)
            {
                fonts.push((candidate, data));
                if candidate.starts_with("msyh") {
                    let malgun_path = font_dir.join("malgun.ttf");
                    if malgun_path.exists() && let Ok(malgun_data) = fs::read(&malgun_path) {
                        fonts.push(("malgun.ttf", malgun_data));
                    }
                }
                break;
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        for candidate in [
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
            "/Library/Fonts/Arial Unicode.ttf",
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        ] {
            let path = Path::new(candidate);
            if path.exists() && let Ok(data) = fs::read(path) {
                fonts.push((candidate, data));
                break;
            }
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        for candidate in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/wqy-zenhei/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ] {
            let path = Path::new(candidate);
            if path.exists() && let Ok(data) = fs::read(path) {
                fonts.push((candidate, data));
                break;
            }
        }
    }
    fonts
}

fn dialog_escape<T>(ctx: &Context, modal: &egui::ModalResponse<T>) -> bool {
    modal.is_top_modal
        && !modal.any_popup_open
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
}

fn group_box<R>(ui: &mut Ui, title: &str, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let margin = egui::Margin {
        left: 12,
        right: 12,
        top: 8,
        bottom: 10,
    };
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    let title_color = ui.visuals().strong_text_color();
    egui::Frame::new()
        .stroke(stroke)
        .corner_radius(4)
        .inner_margin(margin)
        .show(ui, |ui| {
            if !title.is_empty() {
                ui.label(RichText::new(title).size(13.0).strong().color(title_color));
                ui.add_space(6.0);
            }
            add_contents(ui)
        })
        .inner
}

fn check_tool_path(name: &str, configured: &str) -> String {
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        format!("{name} path is not configured.")
    } else if Path::new(trimmed).exists() {
        format!("{name} found at {trimmed}.")
    } else {
        format!("{name} was not found at {trimmed}.")
    }
}

fn is_dropped_archive(path: &Path) -> bool {
    let extension = path.extension();
    if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("jar")) || !path.is_file() {
        return false;
    }
    if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("mrpack")) {
        return true;
    }
    let mut signature = [0; 4];
    fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut signature))
        .is_ok()
        && matches!(&signature, b"PK\x03\x04" | b"PK\x05\x06")
}

fn page_tab<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, value: T, label: &str) {
    let is_selected = *current == value;
    let (rect, resp) = ui.allocate_exact_size(vec2(80.0, 26.0), Sense::click());
    if is_selected {
        ui.painter().rect_filled(rect, 4.0, ui.visuals().selection.bg_fill);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.bg_fill);
    }
    let text_color = if is_selected || resp.hovered() {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(13.0),
        text_color,
    );
    if resp.clicked() {
        *current = value;
    }
}

fn instance_group_header(
    ui: &mut Ui,
    label: &str,
    collapsed: bool,
    has_icon: bool,
    paint_icon: impl FnOnce(&mut Ui, egui::Rect),
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 29.0), Sense::click());
    let painter = ui.painter().with_clip_rect(rect);
    let center = rect.min + vec2(11.0, 15.0);
    let color = ui.visuals().text_color().gamma_multiply_u8(153);
    let path = if collapsed {
        [vec2(-3.0, -6.0), vec2(3.0, 0.0), vec2(-3.0, 6.0)]
    } else {
        [vec2(-6.0, -3.0), vec2(0.0, 3.0), vec2(6.0, -3.0)]
    };
    painter.add(egui::Shape::line(path.map(|offset| center + offset).into(), Stroke::new(1.5_f32, color)));
    let font = egui::TextStyle::Body.resolve(ui.style());
    let icon_size = ui.fonts(|fonts| fonts.row_height(&font)) * 1.2;
    if has_icon && ui.is_rect_visible(rect) {
        paint_icon(ui, egui::Rect::from_min_size(
            pos2(rect.left() + 25.0, center.y - icon_size * 0.5),
            vec2(icon_size, icon_size),
        ));
    }
    let text_offset = if has_icon { 25.0 + icon_size + 3.0 } else { 25.0 };
    let text = painter.text(
        rect.min + vec2(text_offset, 15.0),
        Align2::LEFT_CENTER,
        label,
        font,
        color,
    );
    if text.right() + 8.0 < rect.right() {
        painter.hline(text.right() + 8.0..=rect.right(), center.y + 1.0, Stroke::new(1.0_f32, color.gamma_multiply_u8(32)));
    }
    if response.has_focus() {
        painter.rect_stroke(rect, 0.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    response
}

fn fusion_group_box_impl<R>(
    ui: &mut Ui,
    title: &str,
    width: f32,
    item_gap: f32,
    align_left: bool,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let title_font = FontId::proportional(12.5);
    let text_color = if ui.is_enabled() {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let title_galley = (!title.is_empty())
        .then(|| ui.painter().layout_no_wrap(title.to_owned(), title_font, text_color));
    let title_size = title_galley.as_ref().map_or(Vec2::ZERO, |g| g.size());
    let title_h = if title_galley.is_some() {
        title_size.y.max(15.0)
    } else {
        0.0
    };
    let left_x = ui.cursor().left();
    let top_y = ui.cursor().top();
    let border_top_y = if title_galley.is_some() {
        top_y + title_h * 0.5
    } else {
        top_y + 2.0
    };
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let pad_x = if align_left { 9.0 } else { 6.0 };

    ui.add_space(if title_galley.is_some() {
        title_h + 2.0
    } else {
        9.0
    });
    let inner = ui
        .horizontal(|ui| {
            ui.add_space(pad_x);
            ui.vertical(|ui| {
                let inner_w = (width - pad_x * 2.0).max(40.0);
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                ui.spacing_mut().item_spacing.y = item_gap;
                body(ui)
            })
            .inner
        })
        .inner;
    let bottom_pad = if align_left { 8.0 } else { 5.0 };
    let box_bottom = ui.cursor().top() + bottom_pad;
    ui.add_space(bottom_pad);

    let right_x = left_x + width;
    let p = ui.painter();
    if let Some(galley) = title_galley {
        let title_x = if align_left {
            left_x + 8.0
        } else {
            (left_x + (width - title_size.x) * 0.5).max(left_x + 8.0)
        };
        let gap_left = (title_x - 4.0).max(left_x + 3.0);
        let gap_right = (title_x + title_size.x + 4.0).min(right_x - 3.0);
        p.hline(left_x..=gap_left, border_top_y, border);
        p.hline(gap_right..=right_x, border_top_y, border);
        p.galley(
            pos2(title_x, border_top_y - title_size.y * 0.5),
            galley,
            text_color,
        );
    } else {
        p.hline(left_x..=right_x, border_top_y, border);
    }
    p.vline(left_x, border_top_y..=box_bottom, border);
    p.vline(right_x, border_top_y..=box_bottom, border);
    p.hline(left_x..=right_x, box_bottom, border);
    inner
}

fn prism_group_box(
    ui: &mut Ui,
    title: &str,
    width: f32,
    item_gap: f32,
    body: impl FnOnce(&mut Ui),
) {
    fusion_group_box_impl(ui, title, width, item_gap, false, body);
}

pub(super) fn settings_group_box<R>(
    ui: &mut Ui,
    title: &str,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let width = ui.available_width().max(80.0);
    fusion_group_box_impl(ui, title, width, 5.0, true, body)
}

fn prism_checkbox(ui: &mut Ui, checked: &mut bool, label: &str) -> Response {
    let enabled = ui.is_enabled();
    let (highlight_bg, _) = Launcher::prism_highlight_colors(ui.visuals());
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let dark = ui.visuals().dark_mode;
    let row_h = 16.5_f32;
    let font = FontId::proportional(12.5);
    let text_color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text_color);
    let desired_w = (13.0 + 6.0 + galley.size().x + 2.0).max(20.0);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(desired_w, row_h), Sense::click());
    if resp.clicked() && enabled {
        *checked = !*checked;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, *checked, label));
    let indicator = egui::Rect::from_min_size(
        pos2(rect.left(), rect.center().y - 6.5),
        vec2(13.0, 13.0),
    );
    let outline = if !enabled {
        Color32::from_rgb(80, 80, 80)
    } else if resp.hovered() {
        highlight_bg
    } else if dark {
        Color32::from_rgb(132, 132, 132)
    } else {
        Color32::from_rgb(120, 120, 120)
    };
    let p = ui.painter();
    if *checked {
        let fill = if enabled { highlight_bg } else { highlight_bg.gamma_multiply(0.45) };
        p.rect_filled(indicator, 2.0, fill);
        p.rect_stroke(indicator, 2.0, Stroke::new(1.0_f32, fill), egui::StrokeKind::Inside);
        let check_fg = if enabled { Color32::BLACK } else { Color32::from_gray(45) };
        p.line_segment(
            [indicator.left_top() + vec2(3.0, 6.8), indicator.left_top() + vec2(5.6, 9.6)],
            Stroke::new(1.8_f32, check_fg),
        );
        p.line_segment(
            [indicator.left_top() + vec2(5.6, 9.6), indicator.left_top() + vec2(10.2, 3.6)],
            Stroke::new(1.8_f32, check_fg),
        );
    } else {
        p.rect_filled(indicator, 2.0, base_bg);
        p.rect_stroke(indicator, 2.0, Stroke::new(1.0_f32, outline), egui::StrokeKind::Inside);
    }
    p.galley(
        pos2(indicator.right() + 6.0, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    resp
}

fn prism_radio<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, value: T, label: &str) -> Response {
    let enabled = ui.is_enabled();
    let selected = *current == value;
    let (highlight_bg, _) = Launcher::prism_highlight_colors(ui.visuals());
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let dark = ui.visuals().dark_mode;
    let row_h = 16.5_f32;
    let font = FontId::proportional(12.5);
    let text_color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text_color);
    let desired_w = (13.0 + 6.0 + galley.size().x + 2.0).max(20.0);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(desired_w, row_h), Sense::click());
    if resp.clicked() && enabled && !selected {
        *current = value;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, enabled, selected, label));
    let center = pos2(rect.left() + 6.5, rect.center().y);
    let ring = if !enabled {
        Color32::from_rgb(80, 80, 80)
    } else if selected || resp.hovered() {
        highlight_bg
    } else if dark {
        Color32::from_rgb(132, 132, 132)
    } else {
        Color32::from_rgb(120, 120, 120)
    };
    let p = ui.painter();
    p.circle_filled(center, 6.5, base_bg);
    p.circle_stroke(center, 6.5, Stroke::new(1.2_f32, ring));
    if selected {
        let dot_fill = if enabled {
            highlight_bg
        } else {
            highlight_bg.gamma_multiply(0.45)
        };
        p.circle_filled(center, 3.2, dot_fill);
    }
    p.galley(
        pos2(rect.left() + 19.0, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    resp
}

fn settings_spinbox(
    ui: &mut Ui,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    step: u32,
    width: f32,
    prefix: &str,
    suffix: &str,
    zero_label: Option<&str>,
) -> bool {
    let min = *range.start();
    let max = *range.end();
    let mut changed = false;
    let enabled = ui.is_enabled();
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let step_w = 15.0_f32;
    let inner_w = width.max(54.0);
    let text_w = (inner_w - step_w - 6.0).max(28.0);
    let fill = if enabled { base_bg } else { ui.visuals().panel_fill };
    let text_color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };

    egui::Frame::new()
        .fill(fill)
        .stroke(border)
        .corner_radius(2.0)
        .inner_margin(Margin {
            left: 5,
            right: 0,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.set_width(inner_w - 6.0);
            ui.set_height(22.0);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.scope(|ui| {
                    let visuals = ui.visuals_mut();
                    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                    visuals.widgets.hovered.weak_bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.hovered.bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
                    let mut drag = egui::DragValue::new(value)
                        .range(min..=max)
                        .speed(step.max(1) as f64 * 0.2);
                    if let Some(zlabel) = zero_label {
                        let z = zlabel.to_owned();
                        let p = prefix.to_owned();
                        let s = suffix.to_owned();
                        drag = drag.custom_formatter(move |n, _| {
                            let v = n.round().clamp(min as f64, max as f64) as u32;
                            if v == 0 {
                                z.clone()
                            } else {
                                format!("{p}{v}{s}")
                            }
                        });
                    } else {
                        if !prefix.is_empty() {
                            drag = drag.prefix(prefix);
                        }
                        if !suffix.is_empty() {
                            drag = drag.suffix(suffix);
                        }
                    }
                    changed |= ui.add_sized([text_w, 20.0], drag).changed();
                });

                let (step_rect, _) = ui.allocate_exact_size(vec2(step_w, 22.0), Sense::hover());
                let up_rect = egui::Rect::from_min_max(
                    step_rect.min,
                    pos2(step_rect.right(), step_rect.center().y),
                );
                let dn_rect = egui::Rect::from_min_max(
                    pos2(step_rect.left(), step_rect.center().y),
                    step_rect.max,
                );
                let up_resp = ui.interact(up_rect, ui.make_persistent_id(("spin_up", step_rect.min.x as i32, step_rect.min.y as i32)), Sense::click());
                let dn_resp = ui.interact(dn_rect, ui.make_persistent_id(("spin_dn", step_rect.min.x as i32, step_rect.min.y as i32)), Sense::click());
                if enabled && up_resp.clicked() {
                    let next = value.saturating_add(step).min(max);
                    if next != *value {
                        *value = next;
                        changed = true;
                    }
                }
                if enabled && dn_resp.clicked() {
                    let next = value.saturating_sub(step).max(min);
                    if next != *value {
                        *value = next;
                        changed = true;
                    }
                }
                let p = ui.painter();
                let btn_hover = ui.visuals().widgets.hovered.bg_fill;
                if enabled && up_resp.hovered() {
                    p.rect_filled(up_rect, 0.0, btn_hover);
                }
                if enabled && dn_resp.hovered() {
                    p.rect_filled(dn_rect, 0.0, btn_hover);
                }
                p.vline(step_rect.left(), step_rect.y_range(), border);
                p.hline(step_rect.x_range(), step_rect.center().y, border);
                let up_c = up_rect.center();
                let dn_c = dn_rect.center();
                let tri = Stroke::new(1.2_f32, text_color);
                p.line_segment([up_c + vec2(-3.0, 1.5), up_c + vec2(0.0, -1.5)], tri);
                p.line_segment([up_c + vec2(0.0, -1.5), up_c + vec2(3.0, 1.5)], tri);
                p.line_segment([dn_c + vec2(-3.0, -1.5), dn_c + vec2(0.0, 1.5)], tri);
                p.line_segment([dn_c + vec2(0.0, 1.5), dn_c + vec2(3.0, -1.5)], tri);
            });
        });
    changed
}

fn settings_scroll_frame<R>(
    ui: &mut Ui,
    id_salt: &str,
    width: f32,
    height: f32,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let margin = Margin::same(6);
    egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(border)
        .corner_radius(0.0)
        .inner_margin(margin)
        .show(ui, |ui| {
            let inner_w = (width - 14.0).max(80.0);
            let inner_h = (height - 14.0).max(80.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_min_height(inner_h);
            egui::ScrollArea::vertical()
                .id_salt(id_salt)
                .auto_shrink([false, false])
                .min_scrolled_height(inner_h)
                .max_height(inner_h)
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 4.0).max(60.0));
                    body(ui)
                })
                .inner
        })
        .inner
}

fn settings_tab_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    tabs: &[(T, &str)],
    width: f32,
) {
    let dark = ui.visuals().dark_mode;
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let active_bg = ui.visuals().panel_fill;
    let inactive_bg = if dark {
        Color32::from_rgb(38, 38, 38)
    } else {
        Color32::from_rgb(225, 225, 225)
    };
    let bar_h = 25.0_f32;
    let (bar_rect, _) = ui.allocate_exact_size(vec2(width, bar_h), Sense::hover());
    let mut x = bar_rect.left();
    for (tab, label) in tabs {
        let selected = *current == *tab;
        let galley = ui.painter().layout_no_wrap(
            (*label).to_owned(),
            FontId::proportional(12.5),
            if selected {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            },
        );
        let tab_w = galley.size().x + 18.0;
        let top_offset = if selected { 0.0 } else { 2.0 };
        let tab_rect = egui::Rect::from_min_max(
            pos2(x, bar_rect.top() + top_offset),
            pos2(x + tab_w, bar_rect.bottom()),
        );
        let resp = ui.interact(tab_rect, ui.make_persistent_id(("tab", *label)), Sense::click());
        if resp.clicked() {
            *current = *tab;
        }
        let bg = if selected {
            active_bg
        } else if resp.hovered() {
            ui.visuals().widgets.hovered.bg_fill
        } else {
            inactive_bg
        };
        let p = ui.painter();
        p.rect_filled(tab_rect, 0.0, bg);
        p.hline(tab_rect.x_range(), tab_rect.top(), border);
        p.vline(tab_rect.left(), tab_rect.y_range(), border);
        p.vline(tab_rect.right(), tab_rect.y_range(), border);
        if !selected {
            p.hline(tab_rect.x_range(), bar_rect.bottom(), border);
        }
        p.galley(
            pos2(tab_rect.center().x - galley.size().x * 0.5, tab_rect.center().y - galley.size().y * 0.5),
            galley,
            if selected {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            },
        );
        x += tab_w;
    }
    if x < bar_rect.right() {
        ui.painter().hline(x..=bar_rect.right(), bar_rect.bottom(), border);
    }
}

fn settings_tab_pane<R>(
    ui: &mut Ui,
    width: f32,
    height: f32,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let margin = Margin::same(6);
    let inner = egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(Stroke::NONE)
        .corner_radius(0.0)
        .inner_margin(margin)
        .show(ui, |ui| {
            let inner_w = (width - 14.0).max(80.0);
            let inner_h = (height - 14.0).max(80.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_min_height(inner_h);
            body(ui)
        });
    let r = inner.response.rect;
    let p = ui.painter();
    p.vline(r.left(), r.y_range(), border);
    p.vline(r.right(), r.y_range(), border);
    p.hline(r.x_range(), r.bottom(), border);
    inner.inner
}

pub(super) fn settings_table_frame(
    ui: &mut Ui,
    id_salt: &str,
    width: f32,
    height: f32,
    headers: &[(&str, f32)],
    empty_hint: Option<&str>,
    row_count: usize,
    row_height: f32,
    mut draw_row: impl FnMut(&mut Ui, usize, f32),
) {
    let (base_bg, alt_bg) = Launcher::prism_base_colors(ui.visuals());
    let dark = ui.visuals().dark_mode;
    let header_bg = if dark {
        Color32::from_rgb(56, 56, 56)
    } else {
        Color32::from_rgb(232, 232, 232)
    };
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let inner_w = (width - 4.0).max(80.0);
    let total_h = height.max(60.0);
    let header_h = 22.0_f32;
    let inner_total_h = (total_h - 4.0).max(56.0);
    let body_h = (inner_total_h - header_h - 1.0).max(32.0);

    egui::Frame::new()
        .fill(base_bg)
        .stroke(border)
        .corner_radius(0.0)
        .inner_margin(Margin::same(1))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_height(inner_total_h);

            let (hdr_rect, _) = ui.allocate_exact_size(vec2(inner_w, header_h), Sense::hover());
            let p = ui.painter();
            p.rect_filled(hdr_rect, 0.0, header_bg);
            p.hline(hdr_rect.x_range(), hdr_rect.bottom(), border);
            let mut x = hdr_rect.left();
            for (idx, (title, col_w)) in headers.iter().enumerate() {
                let w = if idx + 1 == headers.len() {
                    (hdr_rect.right() - x).max(10.0)
                } else {
                    *col_w
                };
                if !title.is_empty() {
                    p.text(
                        pos2(x + 6.0, hdr_rect.center().y),
                        Align2::LEFT_CENTER,
                        *title,
                        FontId::proportional(12.0),
                        ui.visuals().text_color(),
                    );
                }
                x += w;
                if idx + 1 < headers.len() {
                    p.vline(x, hdr_rect.top() + 3.0..=hdr_rect.bottom() - 3.0, border);
                }
            }

            egui::ScrollArea::vertical()
                .id_salt(id_salt)
                .auto_shrink([false, false])
                .min_scrolled_height(body_h)
                .max_height(body_h)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if row_count == 0
                        && let Some(hint) = empty_hint
                    {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), body_h),
                            Layout::centered_and_justified(egui::Direction::TopDown),
                            |ui| {
                                ui.label(RichText::new(hint).weak().size(12.5));
                            },
                        );
                    } else {
                        for row in 0..row_count {
                            let row_w = ui.available_width();
                            draw_row(ui, row, row_w);
                            let _ = (row_height, alt_bg);
                        }
                    }
                });
        });
}

fn new_instance_group_field(
    ui: &mut Ui,
    group: &mut String,
    instances: &[Instance],
    width: f32,
) -> Response {
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let border = ui.visuals().widgets.inactive.bg_stroke;
    let menu_width = 18.0;
    let mut edit_response: Option<Response> = None;
    let inner_w = (width - 10.0).max(80.0);
    egui::Frame::new()
        .fill(base_bg)
        .stroke(border)
        .corner_radius(2.0)
        .inner_margin(Margin {
            left: 6,
            right: 2,
            top: 2,
            bottom: 2,
        })
        .show(ui, |ui| {
            ui.spacing_mut().interact_size.y = 17.0;
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_height(17.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let edit = ui.add(
                    egui::TextEdit::singleline(group)
                        .frame(false)
                        .margin(Margin::ZERO)
                        .desired_width((inner_w - menu_width - 2.0).max(40.0))
                        .hint_text("No group"),
                );
                edit_response = Some(edit);

                ui.scope(|ui| {
                    ui.spacing_mut().button_padding = vec2(2.0, 0.0);
                    ui.spacing_mut().interact_size.y = 17.0;
                    ui.spacing_mut().icon_spacing = 0.0;
                    let visuals = ui.visuals_mut();
                    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
                    visuals.widgets.active.bg_stroke = Stroke::NONE;
                    egui::ComboBox::from_id_salt("new_instance_group")
                        .icon(crate::ui::browser_ui::combo_chevron_icon)
                        .width(menu_width)
                        .show_ui(ui, |ui| {
                            ui.set_min_width(width);
                            if ui.selectable_label(group.is_empty(), "No group").clicked() {
                                group.clear();
                            }
                            let groups: BTreeSet<&str> = instances
                                .iter()
                                .map(|instance| instance.group.as_str())
                                .filter(|group| !group.is_empty())
                                .collect();
                            for existing in groups {
                                if ui.selectable_label(group.as_str() == existing, existing).clicked() {
                                    *group = existing.to_owned();
                                }
                            }
                        })
                        .response
                        .on_hover_text("Choose an existing group");
                });
            });
        });
    edit_response.expect("group field renders edit")
}

fn pressed_enter(ui: &Ui, edit: &Response) -> bool {
    edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))
}

fn compact_menu_width(ui: &Ui, labels: &[&str]) -> f32 {
    let font = FontId::proportional(12.5);
    let max_label = labels
        .iter()
        .map(|label| ui.painter().layout_no_wrap((*label).to_owned(), font.clone(), Color32::WHITE).size().x)
        .fold(0.0_f32, f32::max);
    (29.0 + max_label + 13.0).ceil()
}

fn menu_separator(ui: &mut Ui) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 3.0), Sense::hover());
    ui.painter().hline(
        (rect.left() - 2.0)..=(rect.right() + 2.0),
        rect.center().y,
        Stroke::new(
            1.0_f32,
            if ui.visuals().dark_mode {
                Color32::from_gray(46)
            } else {
                Color32::from_gray(200)
            },
        ),
    );
}

fn toolbar_menu(ui: &mut Ui, id: &'static str, button: &Response, contents: impl FnOnce(&mut Ui)) {
    let popup_id = ui.make_persistent_id(id);
    if button.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(popup_id));
    }
    ui.scope(|ui| {
        let dark = ui.visuals().dark_mode;
        let style = ui.style_mut();
        style.spacing.menu_margin = Margin::symmetric(4, 3);
        style.spacing.item_spacing = vec2(0.0, 0.0);
        style.visuals.menu_corner_radius = CornerRadius::same(3);
        if dark {
            style.visuals.window_fill = Color32::from_rgb(24, 24, 24);
            style.visuals.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(56, 56, 56));
        }
        egui::popup_below_widget(
            ui,
            popup_id,
            button,
            egui::PopupCloseBehavior::CloseOnClick,
            contents,
        );
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DropdownArrow {
    None,
    OpenChevron,
    SolidTriangleRight,
}

fn top_button(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str) -> Response {
    top_button_full(ui, artwork, key, label, false, DropdownArrow::None)
}

fn top_dropdown_button(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str) -> Response {
    top_button_full(ui, artwork, key, label, false, DropdownArrow::OpenChevron)
}

fn top_button_full(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    selected: bool,
    arrow: DropdownArrow,
) -> Response {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let icon_width = if artwork.glyphs.contains_key(key) { 24.0 } else { 0.0 };
    let width = if label.is_empty() {
        icon_width + 8.0
    } else {
        let text_width = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font_id, Color32::WHITE).size().x);
        let spacing = if icon_width > 0.0 { 6.0 } else { 0.0 };
        let arrow_width = match arrow {
            DropdownArrow::OpenChevron => 10.0,
            DropdownArrow::SolidTriangleRight => 12.0,
            DropdownArrow::None => 0.0,
        };
        icon_width + spacing + text_width + arrow_width + 6.0
    };
    icon_button_impl(
        ui,
        artwork,
        key,
        label,
        vec2(width.min(ui.available_width().max(0.0)), TOOLBAR_ROW_HEIGHT),
        24.0,
        3.0,
        6.0,
        selected,
        arrow,
    )
}

fn paint_sidebar_info_highlight(ui: &Ui, rect: egui::Rect) {
    ui.painter().rect(
        rect,
        3.0,
        if ui.visuals().dark_mode {
            Color32::from_gray(40)
        } else {
            ui.visuals().widgets.hovered.bg_fill
        },
        ui.visuals().widgets.inactive.bg_stroke,
        egui::StrokeKind::Inside,
    );
}

fn sidebar_separator(ui: &mut Ui) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let color = if ui.visuals().dark_mode {
        Color32::from_gray(40)
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke.color
    };
    ui.painter().hline(
        (rect.left() + 4.0)..=(rect.right() - 4.0),
        rect.center().y,
        Stroke::new(1.0_f32, color),
    );
}

fn sidebar_button(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str) -> Response {
    sidebar_button_full(ui, artwork, key, label, DropdownArrow::None)
}

fn sidebar_dropdown_button(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str) -> Response {
    sidebar_button_full(ui, artwork, key, label, DropdownArrow::SolidTriangleRight)
}

fn sidebar_button_full(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    arrow: DropdownArrow,
) -> Response {
    icon_button_impl(
        ui,
        artwork,
        key,
        label,
        vec2(ui.available_width(), ACTION_ROW_HEIGHT),
        16.0,
        4.0,
        3.0,
        false,
        arrow,
    )
}

#[allow(dead_code)]
fn icon_button(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    size: Vec2,
    icon_size: f32,
) -> Response {
    icon_button_impl(ui, artwork, key, label, size, icon_size, 3.0, 6.0, false, DropdownArrow::None)
}

#[allow(clippy::too_many_arguments)]
fn icon_button_impl(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    size: Vec2,
    icon_size: f32,
    icon_inset: f32,
    icon_gap: f32,
    selected: bool,
    arrow: DropdownArrow,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter().with_clip_rect(rect);
    let visuals = ui.style().interact(&response);
    if selected {
        painter.rect_filled(rect, 3.0, ui.visuals().selection.bg_fill);
    } else if response.hovered() || response.has_focus() || response.is_pointer_button_down_on() {
        painter.rect_filled(rect, 3.0, visuals.bg_fill);
    }
    let enabled = ui.is_enabled();
    let mut label_x = rect.left() + icon_inset;
    if let Some(icon) = artwork.glyph_for(key, enabled) {
        let icon_x = if label.is_empty() {
            rect.center().x - icon_size / 2.0
        } else {
            label_x
        };
        let icon_rect = egui::Rect::from_min_size(
            pos2(icon_x, rect.center().y - icon_size / 2.0),
            Vec2::splat(icon_size),
        );
        let icon_tint = if enabled {
            Color32::WHITE
        } else if artwork.disabled_glyphs.contains_key(key) {
            if ui.visuals().dark_mode {
                Color32::WHITE
            } else {
                Color32::from_white_alpha(150)
            }
        } else {
            Color32::from_white_alpha(70)
        };
        painter.image(
            icon.id(),
            icon_rect,
            egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            icon_tint,
        );
        label_x = icon_rect.right() + icon_gap;
    }
    if !label.is_empty() {
        let extra_right = match arrow {
            DropdownArrow::SolidTriangleRight => 12.0,
            DropdownArrow::OpenChevron => 10.0,
            DropdownArrow::None => 3.0,
        };
        let galley = egui::WidgetText::from(label).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (rect.right() - label_x - extra_right).max(0.0),
            egui::TextStyle::Button,
        );
        let elided = galley.elided;
        let galley_pos = pos2(label_x, rect.center().y - galley.size().y / 2.0);
        let galley_rect = egui::Rect::from_min_size(galley_pos, galley.size());
        let text_color = if enabled {
            visuals.text_color()
        } else if ui.visuals().dark_mode {
            Color32::from_white_alpha(55)
        } else {
            Color32::from_black_alpha(95)
        };
        painter.galley(
            galley_pos,
            galley,
            text_color,
        );

        match arrow {
            DropdownArrow::OpenChevron => {
                let arrow_x = galley_rect.right() + 3.5;
                let arrow_mid_y = rect.center().y + 1.0;
                let p1 = pos2(arrow_x, arrow_mid_y - 2.5);
                let p2 = pos2(arrow_x + 2.5, arrow_mid_y + 0.5);
                let p3 = pos2(arrow_x + 5.0, arrow_mid_y - 2.5);
                let stroke = Stroke::new(1.3_f32, text_color);
                painter.line_segment([p1, p2], stroke);
                painter.line_segment([p2, p3], stroke);
            }
            DropdownArrow::SolidTriangleRight => {
                let arrow_x = rect.right() - 7.0;
                let arrow_y = rect.center().y;
                let p1 = pos2(arrow_x - 3.0, arrow_y - 1.5);
                let p2 = pos2(arrow_x + 3.0, arrow_y - 1.5);
                let p3 = pos2(arrow_x, arrow_y + 2.0);
                painter.add(egui::Shape::convex_polygon(
                    vec![p1, p2, p3],
                    text_color,
                    Stroke::NONE,
                ));
            }
            DropdownArrow::None => {}
        }

        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
        });
        if elided {
            response.on_hover_text(label)
        } else {
            response
        }
    } else {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), key)
        });
        response
    }
}

fn open_path(path: &Path) -> Result<()> {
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
fn guessed_lwjgl_version(mc_ver: &str) -> &'static str {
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

fn components(instance: &Instance) -> Result<Vec<(String, String)>> {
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

fn installed_loader(instance: &Instance) -> Result<Option<&'static str>> {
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

fn has_installed_loader(instance: &Instance) -> Result<bool> {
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

fn instance_folder(instance: &Instance, name: &str) -> Result<PathBuf> {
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

#[allow(dead_code)]
fn folder_entries(folder: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("Reading {}", folder.display())),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_symlink() && !entry.file_name().to_string_lossy().starts_with('.')
        {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

fn add_resource(source: &Path, folder: &Path) -> Result<()> {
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
struct FolderEntry {
    path: PathBuf,
    name: String,
    modified: String,
}

fn folder_file_entries(folder: &Path) -> Result<Vec<FolderEntry>> {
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

fn format_system_time(time: std::time::SystemTime) -> String {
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

#[cfg(test)]
mod shell_layout_tests {
    use super::*;
    use eframe::App;
    use egui::containers::panel::PanelState;

    #[test]
    fn custom_icon_drop_updates_the_picker_and_applies_to_the_instance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("orchid.png");
        image::RgbaImage::from_pixel(16, 16, image::Rgba([127, 48, 155, 255])).save(&source)?;
        let store = Store::new(root.path().join("profile"))?;
        let instance = store.create("Fixture", "", "1.21.1", "default")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.select(instance.id.clone());
        launcher.act(&ctx, Action::Icon);
        let mut dialog = launcher.dialog.take().context("Missing icon picker")?;
        assert!(dialog.is_picking_icon());

        let _ = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(675.0, 555.0))),
            events: vec![egui::Event::PointerMoved(pos2(180.0, 120.0))],
            dropped_files: vec![egui::DroppedFile { path: Some(source), ..Default::default() }],
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(launcher.render_dialog_contents(ui, &mut dialog, 450.0));
            });
        });

        let Dialog::InstanceIcon(_, draft) = dialog else { anyhow::bail!("Unexpected dialog") };
        assert!(draft.library.path("orchid").is_some());
        assert_eq!(draft.picker.selected(), "orchid");
        assert!(launcher.apply_text(Action::Icon, &instance, draft.picker.selected()));
        assert_eq!(launcher.store.list()?[0].icon, "orchid");
        assert!(launcher.queued_imports.is_empty());
        Ok(())
    }

    #[test]
    fn group_icon_chooser_and_header_follow_persisted_selection() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        store.create("A world", "Worlds", "1.21.1", "grass")?;
        store.set_group_icon("Worlds", "creeper")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.choose_group_icon("Worlds");
        assert!(matches!(&launcher.dialog, Some(Dialog::GroupIcon(_, draft))
            if draft.picker.selected() == "creeper" && draft.entries.iter().any(|entry| entry.key == "creeper")));
        launcher.dialog = None;
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0));
        let render = |launcher: &mut Launcher| {
            ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| launcher.instance_grid(ui));
            })
        };
        let icon = launcher.artwork.base_glyphs["creeper"].id();
        let has_icon = |output: egui::FullOutput| {
            output.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(rect) if rect.brush.as_ref().is_some_and(|brush| brush.fill_texture_id == icon)))
        };
        assert!(has_icon(render(&mut launcher)));
        launcher.remove_group_icon("Worlds");
        assert!(!has_icon(render(&mut launcher)));
        assert!(launcher.store.list_with_group_visibility()?.2.is_empty());
        Ok(())
    }

    #[test]
    fn custom_template_uses_the_saved_folder_and_is_checked_by_default() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let default = launcher.store.root.join("instance-template");
        assert_eq!(launcher.instance_template_directory(), Some(default.clone()));
        assert!(!default.exists());
        assert!(NewForm::default().use_instance_template);
        launcher.preferences.template_folder = "fixtures/world template".to_owned();
        launcher.preferences.write(&launcher.store.root)?;
        launcher.preferences = Preferences::read(&launcher.store.root)?;
        assert_eq!(
            launcher.instance_template_directory(),
            Some(launcher.store.root.join("fixtures/world template"))
        );
        launcher.preferences.template_folder.clear();
        assert_eq!(launcher.instance_template_directory(), None);
        Ok(())
    }

    #[test]
    fn custom_template_checkbox_controls_what_creation_copies() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let template = store.root.join("instance-template");
        fs::create_dir(&template)?;
        fs::write(template.join("options.txt"), "music:0.5")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 650.0));
        let mut render = |form: &mut NewForm, events| {
            ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, form, 555.0));
            })
        };
        let find = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            }).with_context(|| format!("Missing {label}"))
        };
        let click = |pos, pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
        };
        for (name, copy) in [("Omit template", false), ("Use template", true)] {
            let mut form = NewForm {
                version: "1.21.1".into(),
                name: name.into(),
                name_customized: true,
                ..Default::default()
            };
            let _ = render(&mut form, vec![]);
            let output = render(&mut form, vec![]);
            if !copy {
                let checkbox = find(&output, "Use instance template")?;
                let _ = render(&mut form, vec![egui::Event::PointerMoved(checkbox), click(checkbox, true)]);
                let _ = render(&mut form, vec![click(checkbox, false)]);
                assert!(!form.use_instance_template);
            }
            let ok = find(&output, "OK")?;
            let _ = render(&mut form, vec![egui::Event::PointerMoved(ok), click(ok, true)]);
            let _ = render(&mut form, vec![click(ok, false)]);
        }
        let instances = launcher.store.list()?;
        assert_eq!(instances.len(), 2);
        for instance in instances {
            assert_eq!(instance.game_dir().join("options.txt").is_file(), instance.name == "Use template");
        }
        Ok(())
    }

    #[test]
    fn grid_context_actions_follow_the_clicked_region() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        store.create("Fixture instance", "Worlds", "1.21.1", "default")?;
        store.set_group_icon("Worlds", "grass")?;
        for (pos, expected, excluded) in [
            (pos2(80.0, 18.0), "Rename group", "Rename"),
            (pos2(250.0, 70.0), "Delete group icon", "Rename"),
            (pos2(40.0, 65.0), "Rename", "Rename group"),
            (pos2(250.0, 400.0), "Create instance", "Rename group"),
        ] {
            let ctx = Context::default();
            let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
            let mut render = |events| ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(640.0, 500.0))),
                events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().frame(Frame::new()).show(ctx, |ui| launcher.instance_grid(ui));
            });
            let right_button = |pressed| egui::Event::PointerButton {
                pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE,
            };
            let _ = render(Vec::new());
            let _ = render(vec![egui::Event::PointerMoved(pos), right_button(true)]);
            let _ = render(vec![right_button(false)]);
            let menu = render(Vec::new());
            let has_label = |label: &str| menu.shapes.iter().any(|item| {
                matches!(&item.shape, egui::Shape::Text(text) if text.galley.job.text == label)
            });
            assert!(has_label(expected), "Missing {expected} at {pos:?}");
            assert!(!has_label(excluded), "Unexpected {excluded} at {pos:?}");
        }
        Ok(())
    }

    #[test]
    fn group_rename_selects_the_previous_name_and_validates_the_submitted_name() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        store.create("Fixture", "Worlds", "1.21.1", "default")?;
        store.create("Second", "Other", "1.21.1", "default")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);

        for (replacement, warning) in [
            (None, Some("Cannot set empty name.")),
            (Some(" oTHER "), Some("Group already exists. :/")),
            (Some(" World   Saves  "), None),
        ] {
            launcher.dialog = Some(Dialog::RenameGroup {
                group: "Worlds".into(),
                name: "Worlds".into(),
                focus: true,
            });
            group_dialog_frame(&ctx, &mut launcher, vec![]);
            let output = group_dialog_frame(&ctx, &mut launcher, vec![]);
            let ok = group_dialog_label(&output, "OK")?;
            let cancel = group_dialog_label(&output, "Cancel")?;
            assert_eq!(ok.x > cancel.x, cfg!(target_os = "macos"));
            let edit = replacement.map_or_else(
                || group_dialog_key(egui::Key::Backspace, true),
                |name| egui::Event::Text(name.to_owned()),
            );
            group_dialog_frame(&ctx, &mut launcher, vec![edit]);
            group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
            if let Some(expected) = warning {
                assert!(matches!(&launcher.dialog, Some(Dialog::RenameGroupWarning { message, .. }) if message == expected));
                let output = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
                let output = if group_dialog_label(&output, expected).is_ok() {
                    output
                } else {
                    group_dialog_frame(&ctx, &mut launcher, vec![])
                };
                group_dialog_label(&output, expected)?;
                group_dialog_label(&output, "Cannot rename group")?;
                group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
                assert!(launcher.dialog.is_none());
                group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
                assert_eq!(launcher.store.list()?.iter().find(|instance| instance.name == "Fixture").unwrap().group, "Worlds");
            }
        }
        assert!(launcher.dialog.is_none());
        assert_eq!(launcher.store.list()?.iter().find(|instance| instance.name == "Fixture").unwrap().group, "World Saves");
        Ok(())
    }

    #[test]
    fn group_delete_confirm_or_dismiss_updates_membership_only_when_accepted() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Fixture", "Worlds", "1.21.1", "default")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        for action in ["No", "Escape", "Enter"] {
            launcher.dialog = Some(Dialog::DeleteGroup { group: instance.group.clone(), focus: true });
            group_dialog_frame(&ctx, &mut launcher, vec![]);
            let output = group_dialog_frame(&ctx, &mut launcher, vec![]);
            group_dialog_label(&output, "Are you sure you want to delete the group 'Worlds'?")?;
            let yes = group_dialog_label(&output, "Yes")?;
            let no = group_dialog_label(&output, "No")?;
            assert_eq!(yes.x > no.x, cfg!(target_os = "macos"));
            if action == "No" {
                let click = |pressed| egui::Event::PointerButton {
                    pos: no,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(no), click(true)]);
                group_dialog_frame(&ctx, &mut launcher, vec![click(false)]);
            } else {
                let key = if action == "Escape" { egui::Key::Escape } else { egui::Key::Enter };
                group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(key, true)]);
                group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(key, false)]);
            }
            assert!(launcher.dialog.is_none());
            let saved = launcher.store.list()?;
            assert_eq!(saved.len(), 1);
            assert_eq!(saved[0].group, if action == "Enter" { "" } else { "Worlds" });
            assert!(saved[0].path.is_dir());
        }
        Ok(())
    }

    fn group_dialog_frame(ctx: &Context, launcher: &mut Launcher, events: Vec<egui::Event>) -> egui::FullOutput {
        ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            events,
            ..Default::default()
        }, |ctx| {
            launcher.show_dialog(ctx);
        })
    }

    fn group_dialog_label(output: &egui::FullOutput, label: &str) -> Result<Pos2> {
        output.shapes.iter().find_map(|item| match &item.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        }).with_context(|| format!("Missing {label}"))
    }

    fn group_dialog_key(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn ungrouped_instances_show_a_header_and_name_only_selection() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Parity Fixture", "", "1.21.1", "default")?;
        let long_name = "This Minecraft instance has a longer name";
        store.create(long_name, "", "1.21.1", "default")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.select(instance.id);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(640.0, 500.0));
        let mut render = |events| ctx.run(
            egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
            |ctx| {
                egui::CentralPanel::default().frame(Frame::new()).show(ctx, |ui| launcher.instance_grid(ui));
            },
        );
        let first = render(vec![]);
        let header = first.shapes.iter().find_map(|item| match &item.shape {
            egui::Shape::Text(text) if text.galley.job.text == "Ungrouped" => Some(text.pos),
            _ => None,
        }).context("Missing Ungrouped header")?;
        assert!(first.shapes.iter().any(|item| matches!(&item.shape, egui::Shape::Rect(rect)
            if rect.fill == Color32::from_rgb(152, 219, 92) && rect.rect.size() == vec2(100.0, 22.0))));
        assert!(first.shapes.iter().any(|item| matches!(&item.shape, egui::Shape::Text(text)
            if text.galley.job.text == long_name && text.galley.rows.len() > 1 && !text.galley.elided)));

        let pos = header + vec2(12.0, 4.0);
        let left_button = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        let _ = render(vec![egui::Event::PointerMoved(pos), left_button(true)]);
        let _ = render(vec![left_button(false)]);
        let collapsed = render(vec![]);
        assert!(!collapsed.shapes.iter().any(|item| matches!(&item.shape, egui::Shape::Text(text)
            if text.galley.job.text == "Parity Fixture")));
        let (_, saved_visibility, _) = Store::new(root.path().to_owned())?.list_with_group_visibility()?;
        assert!(saved_visibility.contains(""));
        Ok(())
    }

    #[test]
    fn new_instance_name_selects_once_until_the_suggestion_changes() {
        let ctx = Context::default();
        let mut form = NewForm { name: "München 世界".into(), ..Default::default() };
        let render = |form: &mut NewForm, focus: Option<(Id, bool)>, events| {
            let mut id = None;
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                if let Some((id, focused)) = focus {
                    ctx.memory_mut(|memory| {
                        if focused { memory.request_focus(id); } else { memory.surrender_focus(id); }
                    });
                }
                egui::CentralPanel::default().show(ctx, |ui| {
                    id = Some(form.name_input(ui, 300.0).id);
                });
            });
            id.unwrap()
        };
        let id = render(&mut form, None, vec![]);
        let selection = || egui::TextEdit::load_state(&ctx, id).unwrap()
            .cursor.char_range().unwrap().sorted().map(|cursor| cursor.index);
        assert_eq!(selection(), [0, form.name.chars().count()]);

        render(&mut form, None, vec![egui::Event::Key {
            key: egui::Key::ArrowLeft, physical_key: None, pressed: true,
            repeat: false, modifiers: egui::Modifiers::NONE,
        }]);
        let caret = selection();
        assert_eq!(caret[0], caret[1]);
        render(&mut form, Some((id, false)), vec![]);
        render(&mut form, Some((id, true)), vec![]);
        assert_eq!(selection(), caret);

        render(&mut form, Some((id, false)), vec![]);
        form.name = "1.21.1 Fabric".into();
        render(&mut form, Some((id, true)), vec![]);
        assert_eq!(selection(), [0, form.name.chars().count()]);
        render(&mut form, None, vec![egui::Event::Text("Personal".into())]);
        assert_eq!(form.name, "Personal");
        assert!(form.name_customized);
    }

    #[test]
    fn refresh_shortcut_reloads_instances_and_keeps_selection() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let first = store.create("First", "", "1.21.1", "default")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.select(first.id.clone());
        let second = launcher.store.create("Second", "", "1.21.1", "default")?;
        assert_eq!(launcher.instances.len(), 1);

        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::F5,
                    physical_key: Some(egui::Key::F5),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| launcher.shortcuts(ctx),
        );
        assert_eq!(launcher.selected.as_deref(), Some(first.id.as_str()));
        assert!(launcher.instances.iter().any(|instance| instance.id == second.id));
        Ok(())
    }

    #[test]
    fn new_instance_group_accepts_and_persists_a_new_group() -> Result<()> {
        let ctx = Context::default();
        let mut form = NewForm::default();
        for (focus, events) in [
            (true, vec![]),
            (false, vec![egui::Event::Text("New worlds".into())]),
        ] {
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        let edit = new_instance_group_field(ui, &mut form.group, &[], 220.0);
                        if focus {
                            edit.request_focus();
                        }
                    });
                });
            });
        }
        assert_eq!(form.group, "New worlds");

        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().into())?;
        store.create("New instance", &form.group, "1.21.1", "default")?;
        let reloaded = store.list()?;
        assert_eq!(reloaded[0].group, "New worlds");
        Ok(())
    }

    #[test]
    fn custom_instance_suggestion_tracks_a_selected_loader_and_preserves_edits() {
        let mut form = NewForm {
            version: "1.21.1".to_owned(),
            mod_loader: ModLoaderChoice::Fabric,
            ..Default::default()
        };
        assert!(form.update_custom_name());
        assert_eq!(form.name, "1.21.1");

        form.loader_version = "0.16.10".to_owned();
        assert!(form.update_custom_name());
        assert_eq!(form.name, "1.21.1 Fabric");
        assert!(!form.update_custom_name());

        form.mod_loader = ModLoaderChoice::None;
        form.loader_version.clear();
        assert!(form.update_custom_name());
        assert_eq!(form.name, "1.21.1");

        form.name = "My worlds".to_owned();
        form.name_customized = true;
        form.version = "1.20.1".to_owned();
        form.mod_loader = ModLoaderChoice::Forge;
        form.loader_version = "47.2.6".to_owned();
        assert!(!form.update_custom_name());
        assert_eq!(form.name, "My worlds");
    }

    #[test]
    fn custom_instance_page_scrolls_to_the_bottom_loader_controls() -> Result<()> {
        fn visible_label(output: &egui::FullOutput, label: &str) -> Option<Pos2> {
            output.shapes.iter().find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    let center = text.pos + text.galley.rect.center().to_vec2();
                    clipped.clip_rect.contains(center).then_some(center)
                }
                _ => None,
            })
        }

        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
        launcher.versions = serde_json::from_value(serde_json::json!([{
            "id": "1.21.1", "type": "release", "url": "https://example.invalid/version.json",
            "releaseTime": "2024-08-08T00:00:00Z"
        }]))?;
        let mut form = NewForm { version: "1.21.1".into(), ..Default::default() };
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(700.0, 460.0));
        let pointer = pos2(660.0, 150.0);
        let mut render = |time, events| {
            ctx.run(egui::RawInput { screen_rect: Some(screen), time: Some(time), events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    launcher.render_custom_tab(ui, &mut form, 245.0);
                    ui.label("Dialog footer");
                });
            })
        };
        let first = render(0.0, vec![egui::Event::PointerMoved(pointer)]);
        assert!(visible_label(&first, "LiteLoader").is_none());
        let footer = visible_label(&first, "Dialog footer").context("Missing footer")?;
        let _ = render(0.1, vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -800.0),
            modifiers: egui::Modifiers::NONE,
        }]);
        let after = render(0.6, Vec::new());
        let bottom = visible_label(&after, "LiteLoader").context("Bottom loader control stayed clipped")?;
        assert!(bottom.y < footer.y);
        assert_eq!(visible_label(&after, "Dialog footer"), Some(footer));
        Ok(())
    }

    #[test]
    fn new_instance_shell_renders_location_combobox_full_height_sidebar_and_recommended_loader() -> Result<()> {
        let root = tempfile::tempdir()?;
        let alt_dir = root.path().join("alt-instances");
        fs::create_dir_all(&alt_dir)?;
        let alt_dir_str = alt_dir.display().to_string();

        let store = Store::new(root.path().join("profile"))?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.preferences.additional_instance_dirs = vec![alt_dir_str.clone()];
        launcher.preferences.last_used_inst_dir = alt_dir_str.clone();
        launcher.versions = serde_json::from_value(serde_json::json!([{
            "id": "1.21.1", "type": "release", "url": "https://example.invalid/version.json",
            "releaseTime": "2024-08-08T00:00:00Z"
        }]))?;

        launcher.open_new_instance(&ctx, String::new());
        let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
            anyhow::bail!("Expected New dialog");
        };
        assert_eq!(form.selected_inst_dir, alt_dir_str);

        // Event::LoaderVersions must select the recommended version rather than blindly taking index 0
        form.mod_loader = ModLoaderChoice::Forge;
        form.loaders_loading = true;
        form.loader_request_id = 77;
        launcher.dialog = Some(Dialog::New(form));
        launcher.tx.send(Event::LoaderVersions(
            77,
            Ok(vec![
                minecraft::LoaderVersionInfo {
                    version: "47.2.9".into(),
                    release_time: "2024-08-10T00:00:00Z".into(),
                    kind: "release".into(),
                    recommended: false,
                },
                minecraft::LoaderVersionInfo {
                    version: "47.2.6".into(),
                    release_time: "2024-08-01T00:00:00Z".into(),
                    kind: "release".into(),
                    recommended: true,
                },
            ]),
        ))?;
        launcher.events(&ctx);
        let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
            anyhow::bail!("Expected New dialog after event");
        };
        assert_eq!(form.loader_version, "47.2.6");

        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(730.0, 710.0));
        let output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
        });

        // Sidebar spans full height beside the footer buttons ("Technic" left of "OK") and has no blue bar
        let find_text_rect = |label: &str| {
            output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == label => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
        };
        let ok_rect = find_text_rect("OK").context("Missing OK button")?;
        let custom_tab_rect = find_text_rect("Custom").context("Missing Custom sidebar tab")?;
        let import_tab_rect = find_text_rect("Import").context("Missing Import sidebar tab")?;
        let technic_tab_rect = find_text_rect("Technic").context("Missing Technic sidebar tab")?;
        assert!(import_tab_rect.top() > custom_tab_rect.bottom(), "Sidebar items must stack vertically");
        assert!(technic_tab_rect.top() > import_tab_rect.bottom(), "Sidebar items must stack vertically");
        assert!(technic_tab_rect.right() < 160.0, "Sidebar must stay constrained inside left column");

        let location_text = find_text_rect(&alt_dir_str).context("Missing Location ComboBox value")?;
        assert!(location_text.width() > 0.0);

        let has_blue_bar = output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Rect(r) => r.fill == Color32::from_rgb(0, 120, 212),
            _ => false,
        });
        assert!(!has_blue_bar, "Unexpected Windows blue accent inside New Instance dialog");

        let has_prism_green = output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Rect(r) => r.fill == Color32::from_rgb(150, 219, 89),
            _ => false,
        });
        assert!(has_prism_green, "Expected upstream #96DB59 green selection highlight");
        assert!(ok_rect.bottom() > 500.0);

        // Verify Name, Group, and Location right edges align within 2px and Location hides when additional_instance_dirs is empty
        fn push_rects(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT || r.stroke != Stroke::NONE => {
                    out.push(r.rect);
                }
                egui::Shape::Vec(items) => {
                    for item in items {
                        push_rects(item, out);
                    }
                }
                _ => {}
            }
        }
        let mut all_rects = Vec::new();
        for s in &output.shapes {
            push_rects(&s.shape, &mut all_rects);
        }
        let mut header_input_rects: Vec<egui::Rect> = all_rects
            .iter()
            .copied()
            .filter(|r| {
                (r.height() - 23.0).abs() <= 2.0 && r.width() > 300.0 && r.top() < 110.0
            })
            .collect();
        header_input_rects.sort_by(|a, b| a.top().total_cmp(&b.top()));
        header_input_rects.dedup_by(|a, b| (a.top() - b.top()).abs() < 2.0);
        assert_eq!(
            header_input_rects.len(),
            3,
            "Expected Name, Group, and Location 23px header rects, got {:?}; wide header rects: {:?}",
            header_input_rects,
            all_rects.iter().copied().filter(|r| r.width() > 300.0 && r.top() < 120.0).collect::<Vec<_>>()
        );
        let name_right = header_input_rects[0].right();
        for rect in &header_input_rects[1..] {
            assert!(
                (rect.right() - name_right).abs() <= 2.0,
                "Header input right edges misaligned: expected {name_right}, got {}",
                rect.right()
            );
        }

        launcher.preferences.additional_instance_dirs.clear();
        let no_loc_output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
        });
        let has_location_label = no_loc_output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Text(t) => t.galley.job.text == "Location:",
            _ => false,
        });
        assert!(!has_location_label, "Location row must stay hidden unless additional_instance_dirs is non-empty");
        Ok(())
    }

    #[test]
    fn custom_page_renders_dual_version_select_widgets_with_aligned_rows_and_full_visibility() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("profile"))?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.versions = serde_json::from_value(serde_json::json!([
            {
                "id": "26.3", "type": "release", "url": "https://example.invalid/26.3.json",
                "releaseTime": "2026-09-15T12:00:00Z"
            },
            {
                "id": "26.2", "type": "release", "url": "https://example.invalid/26.2.json",
                "releaseTime": "2026-06-16T12:00:00Z"
            }
        ]))?;

        let mut form = NewForm {
            version: "26.3".into(),
            mod_loader: ModLoaderChoice::Forge,
            loader_version: "66.1.8".into(),
            loader_request_id: 1,
            available_loaders: vec![
                minecraft::LoaderVersionInfo {
                    version: "66.1.8".into(),
                    release_time: "2026-09-16T10:00:00Z".into(),
                    kind: "release".into(),
                    recommended: true,
                },
                minecraft::LoaderVersionInfo {
                    version: "66.1.9".into(),
                    release_time: "2026-09-18T10:00:00Z".into(),
                    kind: "release".into(),
                    recommended: false,
                },
            ],
            ..Default::default()
        };

        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(730.0, 710.0));
        let output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
        });

        let find_all = |label: &str| -> Vec<(Pos2, egui::Rect)> {
            output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == label => {
                        let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                        s.clip_rect.contains(rect.center()).then_some((t.pos, rect))
                    }
                    _ => None,
                })
                .collect()
        };

        // Both top and bottom tables render "Version", "Released", "Type" headers and NO "<Loader> Versions for ..." label
        assert_eq!(find_all("Version").len(), 2, "Expected 2 Version column headers");
        assert_eq!(find_all("Released").len(), 2, "Expected 2 Released column headers");
        assert_eq!(find_all("Type").len(), 2, "Expected 2 Type column headers");
        assert!(find_all("Forge Versions for 26.3").is_empty(), "Must remove old non-upstream header");
        assert!(find_all("Search").len() == 2 && output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Text(t) => t.galley.job.text == "Search",
            _ => false,
        }));

        // Starred recommended row ("26.3") and non-starred row ("26.2") must align horizontally at exact same X
        let mc_top = find_all("26.3");
        let mc_second = find_all("26.2");
        assert!(!mc_top.is_empty() && !mc_second.is_empty());
        assert!((mc_top[0].0.x - mc_second[0].0.x).abs() < 0.5, "Non-starred MC row X must match starred row X");

        let loader_rec = find_all("66.1.8");
        let loader_second = find_all("66.1.9");
        assert!(!loader_rec.is_empty() && !loader_second.is_empty());
        assert!((loader_rec[0].0.x - loader_second[0].0.x).abs() < 0.5, "Non-starred loader row X must match starred row X");

        // All Filter + Mod Loader controls + both Refresh buttons + full cell text are visible unclipped at 730x710
        assert_eq!(find_all("Releases").len(), 1);
        assert_eq!(find_all("Snapshots").len(), 1);
        assert_eq!(find_all("Experiments").len(), 1);
        assert_eq!(find_all("LiteLoader").len(), 1);
        assert_eq!(find_all("Mod Loader").len(), 1);
        assert_eq!(find_all("Refresh").len(), 2);
        assert!(!find_all("08-08-2024").is_empty() || !find_all("15-09-2026").is_empty());
        assert!(!find_all("release").is_empty());

        // Strict 1:1 pixel geometry assertions for footer buttons, sidebar, and Search vs table right edge
        for btn_label in ["OK", "Cancel", "Help"] {
            let text_pos = find_all(btn_label).into_iter().next().expect("footer button text").1;
            let btn_rect = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.rect.contains(text_pos.center()) && r.rect.width() < 120.0 && r.rect.height() < 40.0 => Some(r.rect),
                    _ => None,
                })
                .next()
                .expect("footer button rect");
            assert!(
                (btn_rect.width() - 78.0).abs() <= 2.0 && (btn_rect.height() - 24.0).abs() <= 2.0,
                "Footer button {btn_label} expected ~78x24, got {:?}",
                btn_rect.size()
            );
        }
        let sidebar_ftb = find_all("FTB App Import");
        assert_eq!(sidebar_ftb.len(), 1, "FTB App Import must fit unclipped inside 134px sidebar");
        assert!(sidebar_ftb[0].1.right() <= 146.0, "Sidebar label overflowed 134px column");
        fn collect_rects(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT || r.stroke != Stroke::NONE => {
                    out.push(r.rect);
                }
                egui::Shape::Vec(items) => {
                    for item in items {
                        collect_rects(item, out);
                    }
                }
                _ => {}
            }
        }
        let mut painted_rects = Vec::new();
        for s in &output.shapes {
            collect_rects(&s.shape, &mut painted_rects);
        }
        let top_search = find_all("Search")[0].1;
        let search_frame = painted_rects
            .iter()
            .copied()
            .find(|r| r.contains(top_search.center()) && (r.height() - 23.0).abs() <= 2.0)
            .unwrap_or_else(|| {
                let near: Vec<_> = painted_rects.iter().copied().filter(|r| r.contains(top_search.center())).collect();
                panic!("Missing 23px top Search frame rect; containing rects: {near:?}");
            });
        let top_table_header = find_all("Version")[0].1;
        let table_frame = painted_rects
            .iter()
            .copied()
            .filter(|r| r.contains(top_table_header.center()) && r.height() > 100.0 && r.left() > 100.0)
            .min_by(|a, b| a.width().total_cmp(&b.width()))
            .expect("top table frame rect");
        assert!(
            (search_frame.right() - table_frame.right()).abs() <= 1.0,
            "Search box right ({}) must align flush with Version table right ({})",
            search_frame.right(),
            table_frame.right()
        );

        // Even on compact 555px body heights (e.g. 125%-150% DPI displays), all 6 loader radios + Refresh stay visible
        let compact = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(730.0, 580.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 540.0));
            },
        );
        let compact_liteloader = compact.shapes.iter().filter(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == "LiteLoader" => {
                s.clip_rect.contains(t.pos + t.galley.size() * 0.5)
            }
            _ => false,
        }).count();
        let compact_refreshes = compact.shapes.iter().filter(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == "Refresh" => {
                s.clip_rect.contains(t.pos + t.galley.size() * 0.5)
            }
            _ => false,
        }).count();
        let compact_searches = compact.shapes.iter().filter(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == "Search" => {
                s.clip_rect.contains(t.pos + t.galley.size() * 0.5)
            }
            _ => false,
        }).count();
        assert_eq!(compact_liteloader, 1, "LiteLoader must remain visible even at compact 580px window height");
        assert_eq!(compact_refreshes, 2, "Both Refresh buttons must remain visible even at compact 580px window height");
        assert_eq!(compact_searches, 2, "Both Search boxes must remain visible even at compact 580px window height");

        // At Prism Launcher's 730x626 window height, sidebar bottom and OK button align flush with zero dead void below Custom frame
        let exact_screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(730.0, 626.0));
        let exact_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(exact_screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(Margin::same(11)))
                    .show(ctx, |ui| {
                        let avail_h = ui.available_height();
                        launcher.new_instance(ui, &mut form, avail_h)
                    });
            },
        );
        let mut exact_rects = Vec::new();
        for s in &exact_out.shapes {
            collect_rects(&s.shape, &mut exact_rects);
        }
        let exact_find = |label: &str| -> Vec<egui::Rect> {
            exact_out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == label => {
                        let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                        s.clip_rect.contains(rect.center()).then_some(rect)
                    }
                    _ => None,
                })
                .collect()
        };
        assert_eq!(exact_find("Refresh").len(), 2, "Both Refresh buttons must be unclipped at 730x626");
        assert_eq!(exact_find("Search").len(), 2, "Both Search bars must be unclipped at 730x626");
        assert_eq!(exact_find("LiteLoader").len(), 1, "LiteLoader must be unclipped at 730x626");
        let custom_tab_y = exact_find("Custom")[0].center().y;
        let technic_tab_y = exact_find("Technic")[0].center().y;
        assert!(
            (technic_tab_y - custom_tab_y - 320.0).abs() <= 4.0,
            "Sidebar items must use 40px row pitch (expected ~320px span across 8 steps, got {})",
            technic_tab_y - custom_tab_y
        );
        let sidebar_rect = exact_rects
            .iter()
            .copied()
            .find(|r| (r.width() - 134.0).abs() <= 2.0 && r.height() > 360.0)
            .expect("sidebar frame rect at 730x626");
        let ok_text = exact_find("OK")[0];
        let ok_btn = exact_rects
            .iter()
            .copied()
            .find(|r| r.contains(ok_text.center()) && (r.height() - 24.0).abs() <= 2.0)
            .expect("OK button rect at 730x626");
        assert!(
            (sidebar_rect.bottom() - ok_btn.bottom()).abs() <= 3.0,
            "Sidebar bottom ({}) must align flush with OK button bottom ({})",
            sidebar_rect.bottom(),
            ok_btn.bottom()
        );
        let custom_frame = exact_rects
            .iter()
            .copied()
            .find(|r| r.left() > 140.0 && r.width() > 500.0 && r.height() > 300.0)
            .expect("Custom ScrollArea frame rect at 730x626");
        assert!(
            (ok_btn.top() - custom_frame.bottom()).abs() <= 9.0,
            "Custom frame bottom ({}) should sit right above OK ({}) without dead void",
            custom_frame.bottom(),
            ok_btn.top()
        );
        let template_label = exact_find("Use instance template")
            .into_iter()
            .next()
            .expect("Use instance template checkbox on footer row");
        assert!(
            (template_label.center().y - ok_btn.center().y).abs() <= 3.0 && template_label.right() < ok_btn.left(),
            "Use instance template ({template_label:?}) must sit on the left of the footer row left of OK ({ok_btn:?})"
        );

        // Selecting None renders rounded paintInfoLabel plaque with "No mod loader is selected."
        form.mod_loader = ModLoaderChoice::None;
        form.available_loaders.clear();
        form.loader_version.clear();
        let none_output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
        });
        assert!(none_output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Text(t) => t.galley.job.text == "No mod loader is selected.",
            _ => false,
        }));
        assert!(none_output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Rect(r) => r.corner_radius == egui::CornerRadius::same(5),
            _ => false,
        }));
        Ok(())
    }

    #[test]
    fn toolbar_folders_dropdown_matches_compact_upstream_menu_metrics() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 500.0));

        let closed = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::TopBottomPanel::top("tb").show(ctx, |ui| launcher.toolbars(ui));
        });
        let folders_pos = closed
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == "Folders" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .context("Missing Folders toolbar button")?;

        let click = |pressed| egui::Event::PointerButton {
            pos: folders_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(folders_pos), click(true)],
                ..Default::default()
            },
            |ctx| {
                egui::TopBottomPanel::top("tb").show(ctx, |ui| launcher.toolbars(ui));
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![click(false)],
                ..Default::default()
            },
            |ctx| {
                egui::TopBottomPanel::top("tb").show(ctx, |ui| launcher.toolbars(ui));
            },
        );
        let open = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::TopBottomPanel::top("tb").show(ctx, |ui| launcher.toolbars(ui));
            },
        );

        let text_center_y = |label: &str| -> Result<f32> {
            open.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == label => {
                        Some(t.pos.y + t.galley.size().y * 0.5)
                    }
                    _ => None,
                })
                .with_context(|| format!("Missing menu item {label}"))
        };

        let y_root = text_center_y("Launcher Root")?;
        let y_logs = text_center_y("Launcher Logs")?;
        let y_inst = text_center_y("Instances")?;
        assert!((y_logs - y_root - 24.0).abs() <= 0.5, "Row pitch expected 24px, got {}", y_logs - y_root);
        assert!((y_inst - y_logs - 27.0).abs() <= 0.5, "Separator pitch expected 27px, got {}", y_inst - y_logs);

        fn collect_popup_rects(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT || r.stroke != Stroke::NONE => out.push(r.rect),
                egui::Shape::Vec(items) => items.iter().for_each(|s| collect_popup_rects(s, out)),
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for s in &open.shapes {
            collect_popup_rects(&s.shape, &mut rects);
        }
        let popup_rect = rects
            .into_iter()
            .find(|r| r.height() > 200.0 && r.width() > 90.0 && r.width() < 200.0)
            .context("Missing Folders dropdown popup rect")?;
        assert!(popup_rect.width() <= 145.0, "Folders dropdown too wide: {}", popup_rect.width());
        assert!(popup_rect.height() <= 262.0, "Folders dropdown too tall: {}", popup_rect.height());
        Ok(())
    }

    #[test]
    fn custom_page_search_filters_and_routes_arrow_keys_with_empty_loader_fallback() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("profile"))?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.versions = serde_json::from_value(serde_json::json!([
            {
                "id": "26.3", "type": "release", "url": "https://example.invalid/26.3.json",
                "releaseTime": "2026-09-15T12:00:00Z"
            },
            {
                "id": "26.2", "type": "release", "url": "https://example.invalid/26.2.json",
                "releaseTime": "2026-06-16T12:00:00Z"
            }
        ]))?;

        let mut form = NewForm {
            version: "26.3".into(),
            mod_loader: ModLoaderChoice::LiteLoader,
            loaders_loading: false,
            loader_request_id: 2,
            ..Default::default()
        };

        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(730.0, 710.0));
        let first_out = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
        });

        // Empty loader list after loading finishes keeps <mc> name & allows Vanilla creation
        assert!(first_out.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Text(t) => t.galley.job.text.contains("No versions are currently available for Minecraft 26.3"),
            _ => false,
        }));
        assert_eq!(form.name, "26.3");

        // Pressing Down Arrow while top Search box has focus moves selection from 26.3 -> 26.2
        let top_search_id = Id::new("custom_versions_table_search");
        ctx.memory_mut(|m| m.request_focus(top_search_id));
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Key {
                    key: egui::Key::ArrowDown,
                    physical_key: Some(egui::Key::ArrowDown),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
            },
        );
        assert_eq!(form.version, "26.2");

        // Loader fetch started when switching 26.3 -> 26.2; complete it with 0 builds
        let req_id = form.loader_request_id;
        launcher.dialog = Some(Dialog::New(form));
        launcher.tx.send(Event::LoaderVersions(req_id, Ok(Vec::new())))?;
        launcher.events(&ctx);
        let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
            anyhow::bail!("Expected New dialog after loader event");
        };

        // Search filtering updates the filtered visible list cleanly
        form.search = "26.2".into();
        let filtered_indices = launcher.filter_versions(&form);
        assert_eq!(filtered_indices, vec![1]);
        form.search.clear();

        // Clicking OK creates a Vanilla instance when loader has 0 compatible builds
        let ready_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
            },
        );
        let ok_pos = ready_out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == "OK" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .context("Missing OK button")?;
        let click = |pressed| egui::Event::PointerButton {
            pos: ok_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(ok_pos), click(true)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![click(false)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
            },
        );
        let created = launcher.store.list()?;
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].version, "26.2");
        Ok(())
    }

    #[test]
    fn empty_instance_grid_centers_and_wraps_the_welcome_plaque() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);

        for width in [640.0, 260.0] {
            let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(width, 400.0));
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| launcher.instance_grid(ui));
            });
            let text = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text.starts_with("Welcome!") => Some(text),
                _ => None,
            }).context("Missing welcome text")?;
            let plaque = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.corner_radius == egui::CornerRadius::same(5) => Some(rect),
                _ => None,
            }).context("Missing welcome plaque")?;

            assert_eq!(text.galley.job.text, "Welcome!\nClick \"Add Instance\" to get started.");
            #[cfg(windows)]
            if fs::File::open(windows_fonts_dir().join("tahomabd.ttf")).is_ok() {
                assert_eq!(text.galley.job.sections[0].format.font_id.family,
                    egui::FontFamily::Name(Arc::from(WINDOWS_WELCOME_BOLD)));
                let passes = output.shapes.iter().filter(|shape| matches!(&shape.shape,
                    egui::Shape::Text(text) if text.galley.job.text.starts_with("Welcome!"))).count();
                assert_eq!(passes, 1);
            }
            assert!((plaque.rect.center() - screen.center()).length() < 1.0);
            assert!((plaque.rect.size() - text.galley.size() - vec2(20.0, 20.0)).length() < 1.0);
            assert!(screen.contains_rect(plaque.rect));
            if width < 300.0 {
                assert!(text.galley.rows.len() > 2);
            }
        }
        Ok(())
    }

    #[test]
    fn curseforge_tab_and_key_guidance_are_visible_without_a_client() -> Result<()> {
        fn find_text(shape: &egui::Shape, text: &str, exact: bool) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(shape) => {
                    let label = &shape.galley.job.text;
                    let matches = if exact { label == text } else { label.contains(text) };
                    matches.then(|| shape.pos + shape.galley.size() * 0.5)
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find_text(shape, text, exact)),
                _ => None,
            }
        }

        let temporary = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(temporary.path().into())?);
        launcher.dialog = Some(Dialog::New(NewForm {
            tab: NewInstanceTab::CurseForge,
            name: "Draft modpack".to_owned(),
            name_customized: true,
            ..Default::default()
        }));
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let mut positions = [None; 3];
        for _ in 0..2 {
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            }, |ctx| {
                launcher.show_dialog(ctx);
            });
            for (position, (text, exact)) in positions.iter_mut().zip([
                ("CurseForge", true),
                ("requires a configured API key", false),
                ("Open Services Settings", true),
            ]) {
                if let Some(found) = output.shapes.iter().find_map(|shape| find_text(&shape.shape, text, exact)) {
                    *position = Some(found);
                }
            }
        }
        assert!(positions.iter().all(Option::is_some));
        let button = positions[2].unwrap();
        for pressed in [true, false] {
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(button),
                    egui::Event::PointerButton {
                        pos: button,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            }, |ctx| {
                launcher.show_dialog(ctx);
            });
        }
        assert!(matches!(launcher.dialog, Some(Dialog::Settings(SettingPage::Services))));
        assert!(launcher.request_close_dialog(&ctx));
        assert!(matches!(&launcher.dialog, Some(Dialog::New(form))
            if form.tab == NewInstanceTab::CurseForge && form.name == "Draft modpack"));
        Ok(())
    }

    #[test]
    fn saved_curseforge_key_is_loaded_on_launcher_startup() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let key = "fixture-cf-key";
        for alias in ["FlameKeyOverride", "CFKeyOverride"] {
            fs::write(
                temporary.path().join("prism-rust.json"),
                serde_json::to_vec(&BTreeMap::from([(alias, key)]))?,
            )?;
            let preferences = Preferences::read(temporary.path())?;
            assert_eq!(preferences.flame_key_override, key);
            preferences.write(temporary.path())?;
        }

        let launcher = Launcher::new_with_context(
            &Context::default(),
            Store::new(temporary.path().into())?,
        );
        assert_eq!(launcher.preferences.flame_key_override, key);
        assert!(launcher.curseforge_client().is_ok());
        Ok(())
    }

    #[test]
    fn new_instance_all_tabs_render_headers_pinned_footer_and_framed_panes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_path_buf())?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(780.0, 620.0));

        let find_all_in = |shapes: &[egui::epaint::ClippedShape], needle: &str, exact: bool| -> Vec<egui::Rect> {
            shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t)
                        if (exact && t.galley.job.text == needle)
                            || (!exact && t.galley.job.text.contains(needle)) =>
                    {
                        let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                        s.clip_rect.contains(r.center()).then_some(r)
                    }
                    _ => None,
                })
                .collect()
        };

        let tabs = [
            NewInstanceTab::Custom,
            NewInstanceTab::Import,
            NewInstanceTab::AtLauncher,
            NewInstanceTab::CurseForge,
            NewInstanceTab::Ftb,
            NewInstanceTab::FtbLegacy,
            NewInstanceTab::FtbAppImport,
            NewInstanceTab::Modrinth,
            NewInstanceTab::Technic,
        ];
        let mut baseline_ok_top: Option<f32> = None;

        for tab in tabs {
            let mut form = NewForm {
                tab,
                ..Default::default()
            };
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        launcher.new_instance(ui, &mut form, 540.0);
                    });
                },
            );

            let ok_rects = find_all_in(&output.shapes, "OK", true);
            assert_eq!(ok_rects.len(), 1, "Expected 1 OK button on {:?}", tab.title());
            let ok_rect = ok_rects[0];
            if let Some(expected_y) = baseline_ok_top {
                assert!(
                    (ok_rect.top() - expected_y).abs() <= 1.5,
                    "Tab {:?} footer OK shifted vertically ({} vs {})",
                    tab.title(),
                    ok_rect.top(),
                    expected_y
                );
            } else {
                baseline_ok_top = Some(ok_rect.top());
            }

            let headers = find_all_in(&output.shapes, tab.title(), true);
            assert!(
                headers.iter().any(|r| r.left() > 140.0 && r.top() < 155.0),
                "Missing PageContainer header '{}' in right column (found: {headers:?})",
                tab.title()
            );

            match tab {
                NewInstanceTab::Import => {
                    assert!(
                        !find_all_in(&output.shapes, "Local file or link to a direct download:", false).is_empty(),
                        "Import tab missing upstream label"
                    );
                    assert!(
                        find_all_in(&output.shapes, "Import from Zip or Modpack", true).is_empty(),
                        "Import tab kept stale non-upstream heading"
                    );
                }
                NewInstanceTab::Ftb => {
                    assert!(
                        !find_all_in(&output.shapes, "Many recent FTB modpacks", false).is_empty(),
                        "FTB tab missing upstream CurseForge note"
                    );
                }
                NewInstanceTab::FtbAppImport => {
                    assert!(
                        !find_all_in(&output.shapes, "Sort by Game Version", true).is_empty(),
                        "FTB App Import missing Sort by Game Version combo"
                    );
                    assert!(
                        find_all_in(&output.shapes, "Refresh", true).is_empty(),
                        "FTB App Import should not have a Refresh button"
                    );
                }
                _ => {}
            }

            if matches!(
                tab,
                NewInstanceTab::AtLauncher
                    | NewInstanceTab::Ftb
                    | NewInstanceTab::FtbLegacy
                    | NewInstanceTab::Modrinth
                    | NewInstanceTab::Technic
            ) {
                let ver_labels = find_all_in(&output.shapes, "Version selected:", true);
                assert_eq!(
                    ver_labels.len(),
                    1,
                    "Expected visible 'Version selected:' label even unselected on {}",
                    tab.title()
                );
                assert!(
                    ver_labels[0].bottom() < ok_rect.top(),
                    "Tab {} 'Version selected:' overlapped footer OK ({} vs {})",
                    tab.title(),
                    ver_labels[0].bottom(),
                    ok_rect.top()
                );
            }
        }

        // Verify Modrinth seeded with 2 packs stacks list items & description vertically,
        // keeps left-pane items strictly inside the left pane, and aligns Search flush with right edge.
        let mut form = NewForm {
            tab: NewInstanceTab::Modrinth,
            ..Default::default()
        };
        form.modrinth.seed_test_state(
            "",
            vec![
                modrinth::PackProject {
                    id: "fo".into(),
                    title: "Fabulously Optimized".into(),
                    description: "Performance pack".into(),
                    slug: Some("fabulously-optimized".into()),
                    icon_url: None,
                    author: Some("robotkoer".into()),
                    body: Some("A simple Minecraft modpack.".into()),
                    status: None,
                    issues_url: None,
                    source_url: None,
                    wiki_url: None,
                    discord_url: None,
                    donation_urls: Vec::new(),
                },
                modrinth::PackProject {
                    id: "spartan".into(),
                    title: "Spartan Pack".into(),
                    description: "Second pack".into(),
                    slug: Some("spartan-pack".into()),
                    icon_url: None,
                    author: Some("tester".into()),
                    body: None,
                    status: None,
                    issues_url: None,
                    source_url: None,
                    wiki_url: None,
                    discord_url: None,
                    donation_urls: Vec::new(),
                },
            ],
            Some("Cobblemon Official Modpack [Fabric] 1.8.4 for 1.21.1 — [Release]"),
        );
        let mr_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    launcher.new_instance(ui, &mut form, 540.0);
                });
            },
        );
        let fo_texts = find_all_in(&mr_out.shapes, "Fabulously Optimized", true);
        let spartan_texts = find_all_in(&mr_out.shapes, "Spartan Pack", true);
        let author_texts = find_all_in(&mr_out.shapes, "by robotkoer", true);
        let load_more_texts = find_all_in(&mr_out.shapes, "Load more", true);
        assert_eq!(fo_texts.len(), 2, "Expected Fabulously Optimized in list AND description");
        assert_eq!(spartan_texts.len(), 1, "Expected Spartan Pack in list");
        assert_eq!(author_texts.len(), 1, "Expected 'by robotkoer' in description");
        assert_eq!(load_more_texts.len(), 1, "Expected 'Load more' button below packs");

        let (fo_list, fo_desc) = if fo_texts[0].left() < fo_texts[1].left() {
            (fo_texts[0], fo_texts[1])
        } else {
            (fo_texts[1], fo_texts[0])
        };
        assert!(
            (fo_list.left() - spartan_texts[0].left()).abs() <= 1.0
                && fo_list.bottom() < spartan_texts[0].top(),
            "Pack rows must stack strictly vertically (fo: {fo_list:?}, spartan: {:?})",
            spartan_texts[0]
        );
        assert!(
            spartan_texts[0].bottom() < load_more_texts[0].top()
                && load_more_texts[0].right() < fo_desc.left(),
            "'Load more' must sit below packs in left pane ({:?} vs desc {:?})",
            load_more_texts[0],
            fo_desc
        );
        assert!(
            fo_desc.bottom() <= author_texts[0].top()
                && (fo_desc.left() - author_texts[0].left()).abs() <= 2.0,
            "Description title and author must stack vertically (title: {fo_desc:?}, author: {:?})",
            author_texts[0]
        );
        let search_hint = find_all_in(&mr_out.shapes, "Search and filter...", true)[0];
        let mut mr_rects = Vec::new();
        fn collect_mr_rects(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT || r.stroke != Stroke::NONE => {
                    out.push(r.rect);
                }
                egui::Shape::Vec(v) => {
                    for s in v {
                        collect_mr_rects(s, out);
                    }
                }
                _ => {}
            }
        }
        for s in &mr_out.shapes {
            collect_mr_rects(&s.shape, &mut mr_rects);
        }
        let search_box = mr_rects
            .iter()
            .copied()
            .find(|r| r.contains(search_hint.center()) && (r.height() - 23.0).abs() <= 2.0)
            .expect("Modrinth search frame rect");
        let desc_box = mr_rects
            .iter()
            .copied()
            .filter(|r| r.contains(fo_desc.center()) && r.height() > 150.0 && r.width() < 450.0)
            .min_by(|a, b| a.width().total_cmp(&b.width()))
            .expect("Modrinth description frame rect");
        assert!(
            (search_box.right() - desc_box.right()).abs() <= 2.0,
            "Search bar right ({}) must align flush with description box right ({})",
            search_box.right(),
            desc_box.right()
        );
        let sort_text = find_all_in(&mr_out.shapes, "Sort by Relevance", true)[0];
        let ver_label = find_all_in(&mr_out.shapes, "Version selected:", true)[0];
        assert!(
            sort_text.left() >= search_box.left() - 98.0,
            "Sort combo was pushed/clipped off the left edge: {sort_text:?}"
        );
        assert!(
            sort_text.right() + 18.0 <= ver_label.left(),
            "Long version string pushed 'Version selected:' ({ver_label:?}) into 'Sort by Relevance' ({sort_text:?})"
        );
        Ok(())
    }

    #[test]
    fn instance_tile_badge_follows_child_state_and_uses_the_top_right_corner() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Badge fixture", "", "1.21.1", "grass")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let running = launcher.artwork.glyphs["status-running"].id();
        let crashed = launcher.artwork.glyphs["status-bad"].id();
        let id = Id::new(("instance_tile", &instance.id));

        for (state, expected) in [
            (None, None),
            (Some(GameProcessState::Started), Some(running)),
            (
                Some(GameProcessState::Exited { success: false }),
                Some(crashed),
            ),
            (Some(GameProcessState::Exited { success: true }), None),
        ] {
            if let Some(state) = state {
                launcher.tx.send(Event::GameProcess(instance.id.clone(), state))?;
            }
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                launcher.events(ctx);
                egui::CentralPanel::default().show(ctx, |ui| launcher.instance_tile(ui, 0, 100.0));
            });
            let tile = ctx.read_response(id).expect("Tile response").rect;
            let badges: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) if [running, crashed].contains(&mesh.texture_id) => {
                    Some((mesh.texture_id, mesh.calc_bounds()))
                }
                _ => None,
            }).collect();
            let bounds =
                egui::Rect::from_min_size(tile.right_top() - vec2(24.0, 0.0), Vec2::splat(24.0));
            assert_eq!(badges, expected.map(|key| (key, bounds)).as_slice());
        }

        let cancelled = Arc::new(AtomicBool::new(true));
        launcher.launcher_cancel = Some(cancelled);
        launcher.tx.send(Event::GameProcess(instance.id.clone(), GameProcessState::Started))?;
        launcher.tx.send(Event::Exited(instance.id, Err(anyhow::anyhow!("Cancellation fixture"))))?;
        launcher.events(&ctx);
        assert!(launcher.instance_badges.is_empty());
        Ok(())
    }

    #[test]
    fn footer_leaves_the_instance_grid_room_at_default_and_minimum_sizes() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(temporary.path().into())?);
        launcher.preferences.show_news_toolbar = false;
        let mut frame = eframe::Frame::_new_kittest();

        for size in [vec2(800.0, 600.0), vec2(620.0, 430.0)] {
            for hide_status in [false, true] {
                launcher.preferences.hide_status = hide_status;
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    launcher.update(ctx, &mut frame);
                    let footer = PanelState::load(ctx, Id::new("status"));
                    let actions = PanelState::load(ctx, Id::new("instance_toolbar"))
                        .unwrap()
                        .rect;
                    let grid = ctx.available_rect();

                    if !hide_status {
                        let footer_rect = footer.unwrap().rect;
                        assert!(footer_rect.height() <= FOOTER_ROW_HEIGHT + 10.0);
                        assert!((footer_rect.bottom() - screen.bottom()).abs() <= 1.0);
                        assert!(actions.bottom() <= footer_rect.top() + 1.0);
                    } else {
                        assert!(actions.bottom() <= screen.bottom() + 1.0);
                    }
                    assert!(grid.height() >= screen.height() - 115.0);
                    assert!((actions.width() - INSTANCE_TOOLBAR_WIDTH).abs() <= 1.0);
                    assert!(grid.width() >= screen.width() - INSTANCE_TOOLBAR_WIDTH - 1.0);
                });
            }
        }
        Ok(())
    }

    #[test]
    fn instance_toolbar_matches_windows11_and_compact_layout() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let store = Store::new(temporary.path().into())?;
        let instance = store.create("26.3 Fabric", "", "1.21.1", "grass")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.select(instance.id.clone());
        launcher.preferences.lock_toolbars = true;
        launcher.preferences.hide_status = true;
        launcher.preferences.theme = Theme::Dark;
        launcher.preferences.theme_name = "Windows 11".into();
        launcher.apply_theme(&ctx);
        assert_eq!(ctx.style().visuals.panel_fill, Color32::from_gray(30));
        assert_eq!(ctx.style().visuals.extreme_bg_color, Color32::from_gray(25));

        assert!(launcher.artwork.disabled_glyphs.contains_key("status-bad"));
        let disabled_kill = launcher.artwork.disabled_glyphs["status-bad"].id();

        let mut frame = eframe::Frame::_new_kittest();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            launcher.update(ctx, &mut frame);
        });
        let toolbar = PanelState::load(&ctx, Id::new("instance_toolbar"))
            .unwrap()
            .rect;
        assert!((toolbar.width() - 120.0).abs() <= 1.0);

        let mut texts: Vec<(String, egui::Rect)> = Vec::new();
        let mut disabled_kill_drawn = false;
        for clipped in &output.shapes {
            match &clipped.shape {
                egui::Shape::Text(text) => {
                    texts.push((text.galley.text().to_string(), clipped.shape.visual_bounding_rect()));
                }
                egui::Shape::Mesh(mesh) if mesh.texture_id == disabled_kill => {
                    disabled_kill_drawn = true;
                }
                _ => {}
            }
        }
        assert!(disabled_kill_drawn, "Disabled Kill button should draw grayscale status-bad glyph");
        let launch_rect = texts.iter().find(|(t, _)| t == "Launch").map(|(_, r)| *r).unwrap();
        let kill_rect = texts.iter().find(|(t, _)| t == "Kill").map(|(_, r)| *r).unwrap();
        let edit_rect = texts.iter().find(|(t, _)| t == "Edit").map(|(_, r)| *r).unwrap();
        let shortcut_rect = texts
            .iter()
            .find(|(t, _)| t == "Create Shortcut")
            .map(|(_, r)| *r)
            .unwrap();
        assert!(((kill_rect.center().y - launch_rect.center().y) - ACTION_ROW_HEIGHT).abs() <= 1.0);
        assert!(
            (launch_rect.left() - (toolbar.left() + 25.0)).abs() <= 2.0,
            "Launch label x={} expected near toolbar.left()+25={}",
            launch_rect.left(),
            toolbar.left() + 25.0
        );
        assert!(shortcut_rect.right() <= toolbar.right());
        assert!(edit_rect.center().y - kill_rect.center().y <= 30.0);

        launcher.preferences.theme_name = "Dark".into();
        launcher.apply_theme(&ctx);
        assert_eq!(ctx.style().visuals.panel_fill, Color32::from_gray(49));
        assert_eq!(ctx.style().visuals.extreme_bg_color, Color32::from_gray(34));

        // Hovering the sidebar icon slot paints the same rounded highlight as the name box.
        let icon_center = pos2(toolbar.center().x, toolbar.top() + 46.0);
        let hovered_output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
                events: vec![egui::Event::PointerMoved(icon_center)],
                ..Default::default()
            },
            |ctx| launcher.update(ctx, &mut frame),
        );
        let has_icon_highlight = hovered_output.shapes.iter().any(|clipped| {
            matches!(
                &clipped.shape,
                egui::Shape::Rect(rect)
                    if rect.fill == Color32::from_gray(40)
                        && (rect.rect.height() - INSTANCE_ICON_SLOT_HEIGHT).abs() <= 1.0
                        && (rect.rect.width() - (toolbar.width() - 8.0)).abs() <= 2.0
            )
        });
        assert!(has_icon_highlight, "Sidebar icon hover should paint rounded highlight box");
        Ok(())
    }

    #[test]
    fn inline_instance_rename_edits_in_grid_without_opening_modal() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let store = Store::new(temporary.path().into())?;
        let instance = store.create("26.3 Fabric", "", "1.21.1", "grass")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.select(instance.id.clone());
        launcher.preferences.lock_toolbars = true;
        launcher.preferences.hide_status = true;

        let mut frame = eframe::Frame::_new_kittest();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| launcher.update(ctx, &mut frame),
        );
        let toolbar = PanelState::load(&ctx, Id::new("instance_toolbar"))
            .unwrap()
            .rect;
        let sidebar_name = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "26.3 Fabric" => {
                    let rect = clipped.shape.visual_bounding_rect();
                    (rect.left() >= toolbar.left()).then_some(rect.center())
                }
                _ => None,
            })
            .next()
            .expect("Sidebar instance name label");

        for pressed in [true, false] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(sidebar_name),
                        egui::Event::PointerButton {
                            pos: sidebar_name,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ctx| launcher.update(ctx, &mut frame),
            );
        }
        assert!(launcher.dialog.is_none(), "Renaming must stay inline without a separate modal");
        assert!(launcher.inline_rename.is_some());

        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| launcher.update(ctx, &mut frame),
        );
        assert!(ctx.wants_keyboard_input());

        // Escape cancels inline editing without changing the instance name.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| launcher.update(ctx, &mut frame),
        );
        assert!(launcher.inline_rename.is_none());
        assert_eq!(launcher.instances[0].name, "26.3 Fabric");

        // Trigger rename again via F2, type a new name, and press Enter.
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: if launcher.inline_rename.is_none() {
                        vec![egui::Event::Key {
                            key: egui::Key::F2,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        }]
                    } else {
                        vec![]
                    },
                    ..Default::default()
                },
                |ctx| launcher.update(ctx, &mut frame),
            );
        }
        assert!(launcher.dialog.is_none());
        assert!(launcher.inline_rename.is_some());

        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::Text("Dawn 1.21.11".into()),
                    egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| launcher.update(ctx, &mut frame),
        );
        assert!(launcher.inline_rename.is_none());
        assert!(launcher.dialog.is_none());
        assert_eq!(launcher.instances[0].name, "Dawn 1.21.11");
        Ok(())
    }

    #[test]
    fn detach_dialogs_preference_persists_and_can_be_toggled() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let mut preferences = Preferences::read(temporary.path())?;
        assert!(!preferences.detach_dialogs);
        preferences.detach_dialogs = true;
        preferences.write(temporary.path())?;

        let reloaded = Preferences::read(temporary.path())?;
        assert!(reloaded.detach_dialogs);
        Ok(())
    }

    #[test]
    fn settings_ignore_retired_cat_preferences() -> Result<()> {
        let root = tempfile::tempdir()?;
        let config = root.path().join("prism-rust.json");
        fs::write(
            &config,
            r#"{"EnableCat":true,"TheCat":true,"cat_pack":"Prism Cat","cat_opacity":0.5,"cat_scaling":"Center","language":"French"}"#,
        )?;
        let preferences = Preferences::read(root.path())?;
        assert_eq!(preferences.language, "French");
        preferences.write(root.path())?;
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&config)?)?;
        for key in ["EnableCat", "TheCat", "enable_cat", "the_cat", "cat_pack", "cat_opacity", "cat_scaling"] {
            assert!(saved.get(key).is_none(), "{key}");
        }
        Ok(())
    }

    #[test]
    fn replacing_unreadable_preferences_preserves_the_original_bytes() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        let unreadable = b"{\"theme\": \"Dar";
        fs::write(root.join("prism-rust.json"), unreadable)?;

        let preferences = Preferences::default();
        preferences.write(root)?;
        preferences.write(root)?;
        assert!(Preferences::read(root).is_ok());

        let backups: Vec<_> = fs::read_dir(root)?
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("prism-rust-invalid-"))
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(backups[0].path())?, unreadable.to_vec());
        Ok(())
    }

    #[test]
    fn toolbar_context_menu_toggles_and_news_loading() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(temporary.path().into())?);
        let mut frame = eframe::Frame::_new_kittest();

        // Default toolbar state
        assert!(launcher.preferences.show_news_toolbar);
        assert!(!launcher.preferences.hide_instance_toolbar);
        assert!(!launcher.preferences.hide_status);
        assert!(!launcher.preferences.lock_toolbars);

        launcher.news_checked = true;
        launcher.latest_news = Some(crate::news::NewsItem {
            title: "Test News Headline".into(),
            link: "https://example.com/news".into(),
            date: "2026-11-20".into(),
        });

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let _ = ctx.run(input.clone(), |ctx| {
            launcher.update(ctx, &mut frame);
            assert!(PanelState::load(ctx, Id::new("news_toolbar")).is_some());
            assert!(PanelState::load(ctx, Id::new("status")).is_some());
            assert!(PanelState::load(ctx, Id::new("instance_toolbar")).is_some());
        });

        // Hide status and instance toolbar with a fresh frame context
        launcher.preferences.hide_status = true;
        launcher.preferences.hide_instance_toolbar = true;
        let ctx2 = Context::default();
        let _ = ctx2.run(input, |ctx| {
            launcher.update(ctx, &mut frame);
            assert!(PanelState::load(ctx, Id::new("news_toolbar")).is_some());
            assert!(PanelState::load(ctx, Id::new("status")).is_none());
            assert!(PanelState::load(ctx, Id::new("instance_toolbar")).is_none());
        });

        Ok(())
    }

    #[test]
    fn settings_dialog_matches_upstream_page_container_and_general_layout() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("profile"))?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let mut page = SettingPage::General;

        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(640.0, 680.0));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::central_panel(&ctx.style())
                            .fill(ctx.style().visuals.panel_fill)
                            .inner_margin(Margin::ZERO),
                    )
                    .show(ctx, |ui| {
                        let avail_h = ui.available_height();
                        assert!(launcher.settings(ui, &mut page, avail_h));
                    });
            },
        );

        let find_text = |needle: &str| -> Option<egui::Rect> {
            output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == needle => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
        };

        // Left sidebar items stacked vertically and right-hand General controls visible without blue highlight
        let general_r = find_text("General").context("Missing General label")?;
        let proxy_r = find_text("Proxy").context("Missing Proxy label")?;
        assert!(proxy_r.top() > general_r.bottom());
        assert!(proxy_r.right() < 125.0);

        let ok_r = find_text("OK").context("Missing OK footer button")?;
        let help_r = find_text("Help").context("Missing Help footer button")?;
        assert!(ok_r.bottom() > 645.0 && ok_r.bottom() <= 680.0);
        assert!(help_r.left() > ok_r.right());

        assert!(find_text("By total time played").is_some(), "Missing playtime sort radio");
        assert!(find_text("Open Edit window on instance double-click").is_some());
        assert!(find_text("Every 24 hours").is_some(), "Missing Qt SpinBox updater interval");
        assert!(find_text("Additional Instance Folders").is_some());

        let has_blue_highlight = output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Rect(r) => r.fill == Color32::from_rgb(0, 120, 212),
            _ => false,
        });
        assert!(!has_blue_highlight, "Unexpected Windows #0078D4 accent inside Settings");

        let has_prism_green = output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Rect(r) => r.fill == Color32::from_rgb(150, 219, 89),
            _ => false,
        });
        assert!(has_prism_green, "Expected upstream #96DB59 green selection highlight");

        // Ensure Folder textboxes expand cleanly and never shrink-wrap into "instan"
        assert!(
            find_text("instan").is_none(),
            "Folders textbox must not truncate 'instances'"
        );
        Ok(())
    }

    #[test]
    fn settings_all_pages_and_tabs_render_with_upstream_controls() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("profile"))?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(640.0, 680.0));

        let collect_page = |ctx: &Context, launcher: &mut Launcher, mut page: SettingPage| -> (Vec<(String, egui::Rect)>, bool) {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::central_panel(&ctx.style())
                                .fill(ctx.style().visuals.panel_fill)
                                .inner_margin(Margin::ZERO),
                        )
                        .show(ctx, |ui| {
                            let h = ui.available_height();
                            launcher.settings(ui, &mut page, h);
                        });
                },
            );
            let mut texts = Vec::new();
            let mut has_blue = false;
            for shape in &output.shapes {
                match &shape.shape {
                    egui::Shape::Text(t) => texts.push((
                        t.galley.job.text.clone(),
                        egui::Rect::from_min_size(t.pos, t.galley.size()),
                    )),
                    egui::Shape::Rect(r) if r.fill == Color32::from_rgb(0, 120, 212) => {
                        has_blue = true;
                    }
                    _ => {}
                }
            }
            (texts, has_blue)
        };

        let (lang_texts, lang_blue) = collect_page(&ctx, &mut launcher, SettingPage::Language);
        assert!(!lang_blue);
        assert!(lang_texts.iter().any(|(t, _)| t == "Completeness"));
        assert!(lang_texts.iter().any(|(t, _)| t == "Use system regional standards"));

        let (app_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Appearance);
        assert!(app_texts.iter().any(|(t, _)| t == "Reload All"));
        assert!(app_texts.iter().any(|(t, _)| t == "Console Font:"));
        assert!(app_texts.iter().any(|(t, _)| t == "Preview"));

        launcher.minecraft_subtab = MinecraftSubTab::Tweaks;
        let (mc_tweaks_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Minecraft);
        assert!(mc_tweaks_texts.iter().any(|(t, _)| t == "Native Libraries"));
        assert!(mc_tweaks_texts.iter().any(|(t, _)| t == "Performance"));

        launcher.minecraft_subtab = MinecraftSubTab::CustomCommands;
        let (mc_cmd_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Minecraft);
        assert!(mc_cmd_texts.iter().any(|(t, _)| t == "Pre-load Command"));
        assert!(mc_cmd_texts.iter().any(|(t, _)| t.contains("$INST_NAME")));

        launcher.minecraft_subtab = MinecraftSubTab::EnvironmentVariables;
        let (mc_env_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Minecraft);
        assert!(mc_env_texts.iter().any(|(t, _)| t == "Clear"));

        launcher.java_subtab = JavaSubTab::General;
        let (java_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Java);
        assert!(java_texts.iter().any(|(t, _)| t == "Pinned Java Installations"));
        assert!(java_texts.iter().any(|(t, _)| t == "Java 25:"));

        let (acct_texts, acct_blue) = collect_page(&ctx, &mut launcher, SettingPage::Accounts);
        assert!(!acct_blue);
        assert!(!acct_texts.iter().any(|(t, _)| t.contains("Microsoft")));
        assert!(acct_texts.iter().any(|(t, _)| t == "Add Offline"));
        assert!(acct_texts.iter().any(|(t, _)| t == "Manage Skins"));
        let acct_ok_bottom = acct_texts
            .iter()
            .find(|(t, _)| t == "OK")
            .context("Accounts OK")?
            .1
            .bottom();
        assert!(
            acct_ok_bottom > 645.0 && acct_ok_bottom <= 680.0,
            "Accounts OK footer must align at bottom: {acct_ok_bottom}"
        );

        let (svc_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Services);
        assert!(svc_texts.iter().any(|(t, _)| t == "API Keys"));
        assert!(!svc_texts.iter().any(|(t, _)| t.contains("Microsoft")));
        assert!(svc_texts.iter().any(|(t, _)| t == "Enable fallback to Modrinth for blocked mods"));

        let (tools_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Tools);
        assert!(tools_texts.iter().any(|(t, _)| t == "World Tools"));
        assert!(!tools_texts.iter().any(|(t, _)| t == "MCEdit"));

        let (proxy_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Proxy);
        assert!(proxy_texts.iter().any(|(t, _)| t.contains("plain text")));
        let proxy_ok_bottom = proxy_texts
            .iter()
            .find(|(t, _)| t == "OK")
            .context("Proxy OK")?
            .1
            .bottom();
        assert!(
            (proxy_ok_bottom - acct_ok_bottom).abs() <= 2.0,
            "Proxy footer ({proxy_ok_bottom}) must align with Accounts footer ({acct_ok_bottom})"
        );
        Ok(())
    }

    #[test]
    fn settings_new_preferences_round_trip_and_playtime_sort_works() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let store = Store::new(temporary.path().to_owned())?;
        let mut a = store.create("Alpha", "", "1.21.1", "grass")?;
        let mut b = store.create("Beta", "", "1.21.1", "grass")?;
        a.total_time_played = 120;
        b.total_time_played = 3600;
        fs::write(a.path.join("instance.cfg"), "totalTimePlayed=120\n")?;
        fs::write(b.path.join("instance.cfg"), "totalTimePlayed=3600\n")?;

        let mut prefs = Preferences::default();
        prefs.instance_sorting = "By total time played".into();
        prefs.edit_instance_on_double_click = true;
        prefs.set_update_interval_hours(0);
        prefs.additional_instance_dirs = vec!["D:/ExtraInstances".into()];
        prefs.pinned_java_paths.insert("21".into(), "C:/Java21/bin/javaw.exe".into());
        prefs.world_tools = vec![("NBTExplorer".into(), "nbt.exe ${WORLD_PATH}".into())];
        prefs.mod_metadata_disabled = true;
        prefs.fallback_mr_blocked_mods = false;
        prefs.console_max_lines = 50_000;
        prefs.concurrent_tasks = 4;
        prefs.write(temporary.path())?;

        let reloaded_prefs = Preferences::read(temporary.path())?;
        assert_eq!(reloaded_prefs.effective_update_interval_hours(), 0);
        assert_eq!(reloaded_prefs.update_interval, "On Launch");
        assert!(reloaded_prefs.edit_instance_on_double_click);
        assert_eq!(reloaded_prefs.pinned_java_paths.get("21").map(String::as_str), Some("C:/Java21/bin/javaw.exe"));
        assert_eq!(reloaded_prefs.world_tools.len(), 1);
        assert!(reloaded_prefs.mod_metadata_disabled);
        assert!(!reloaded_prefs.fallback_mr_blocked_mods);
        assert_eq!(reloaded_prefs.console_max_lines, 50_000);
        assert_eq!(reloaded_prefs.concurrent_tasks, 4);

        let launcher = Launcher::new_with_context(&Context::default(), store);
        assert_eq!(launcher.instances[0].name, "Beta");
        assert_eq!(launcher.instances[1].name, "Alpha");
        let _ = (&a, &b);
        Ok(())
    }
}

#[cfg(test)]
mod helper_tests {
    use super::*;

    #[test]
    fn log_sink_is_bounded_and_truncates_long_lines() {
        let sink = LogSink::default();
        for i in 0..(MAX_LOG_LINES * 3) {
            sink.push(format!("line {i}"));
        }
        // Multi-byte characters must never be split when a line is cut.
        sink.push("é".repeat(MAX_LOG_LINE_BYTES));
        let mut drained = VecDeque::new();
        sink.drain_into(&mut drained);
        assert_eq!(drained.len(), MAX_LOG_LINES);
        let last = drained.back().expect("a line was pushed");
        assert!(last.ends_with('…'));
        assert!(last.len() <= MAX_LOG_LINE_BYTES + '…'.len_utf8());
        let mut again = VecDeque::new();
        sink.drain_into(&mut again);
        assert!(again.is_empty());
    }

    #[test]
    fn paused_log_sink_preserves_existing_lines_and_resumes_without_backlog() {
        let sink = LogSink::default();
        let producer = sink.clone();
        assert!(producer.push("before pause".into()));
        sink.set_paused(true);
        assert!(sink.paused());
        assert!(!producer.push("while paused".into()));

        let mut visible = VecDeque::new();
        sink.drain_into(&mut visible);
        assert_eq!(visible[0], "before pause");
        assert_eq!(visible.len(), 1);

        sink.set_paused(false);
        assert!(producer.push("after resume".into()));
        sink.drain_into(&mut visible);
        assert_eq!(visible.iter().map(String::as_str).collect::<Vec<_>>(), ["before pause", "after resume"]);
    }

    #[test]
    fn case_insensitive_search_does_not_need_allocation() {
        assert!(contains_ignore_ascii_case("Fabric-Loader 0.15", "fabric"));
        assert!(contains_ignore_ascii_case("anything", ""));
        assert!(!contains_ignore_ascii_case("ab", "abc"));
        assert!(!contains_ignore_ascii_case("", "a"));
    }

    #[test]
    fn disabling_and_enabling_a_resource_never_overwrites_a_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let jar = dir.path().join("mod.jar");
        fs::write(&jar, b"a")?;
        let disabled = set_resource_enabled(&jar, false)?;
        assert_eq!(disabled, dir.path().join("mod.jar.disabled"));
        assert!(!jar.exists());
        assert_eq!(set_resource_enabled(&disabled, false)?, disabled);
        fs::write(&jar, b"b")?;
        assert!(set_resource_enabled(&disabled, true).is_err());
        assert_eq!(fs::read(&jar)?, b"b");
        fs::remove_file(&jar)?;
        assert_eq!(set_resource_enabled(&disabled, true)?, jar);
        Ok(())
    }

    #[test]
    fn log_viewer_only_loads_the_tail_of_huge_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let big = dir.path().join("big.log");
        let line = "x".repeat(99) + "\n";
        let mut data = String::new();
        while (data.len() as u64) < MAX_VIEWED_LOG_BYTES + 10_000 {
            data.push_str(&line);
        }
        fs::write(&big, &data)?;
        let (lines, truncated) = read_log_tail(&big)?;
        assert!(truncated);
        assert!(lines.len() as u64 * 100 <= MAX_VIEWED_LOG_BYTES);
        assert!(lines.iter().all(|line| line.len() == 99), "the partial first line is dropped");

        let small = dir.path().join("small.log");
        fs::write(&small, "a\nb\n")?;
        assert_eq!(read_log_tail(&small)?, (vec!["a".to_owned(), "b".to_owned()], false));
        assert!(read_log_tail(&dir.path().join("missing.log")).is_err());
        Ok(())
    }

    #[test]
    fn log_search_results_are_memoised_per_filter() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a.log");
        fs::write(&path, "INFO a\nERROR b\ninfo c\n")?;
        let mut log = CachedLog::load(&path);
        log.update_matches("info");
        assert_eq!(log.matches, vec![0, 2]);
        log.update_matches("error");
        assert_eq!(log.matches, vec![1]);
        log.update_matches("");
        assert!(log.matches.is_empty());
        Ok(())
    }

    #[test]
    fn a_panicking_worker_becomes_an_error_instead_of_a_hang() {
        let failed: Result<()> = run_guarded(|| panic!("boom"));
        assert!(failed.is_err());
        assert_eq!(run_guarded(|| Ok(3)).expect("no panic"), 3);
    }

    #[test]
    fn lwjgl_is_not_guessed_from_a_string_prefix() {
        assert_eq!(guessed_lwjgl_version("1.2.5"), "2.9.4-nightly-20150209");
        assert_eq!(guessed_lwjgl_version("1.12.2"), "2.9.4-nightly-20150209");
        assert_eq!(guessed_lwjgl_version("1.16.5"), "3.3.1");
        assert_eq!(guessed_lwjgl_version("1.20.1"), "3.4.3");
        assert_eq!(guessed_lwjgl_version("1.21.4"), "3.4.3");
        assert_eq!(guessed_lwjgl_version("26.1"), "3.4.3");
        assert_eq!(guessed_lwjgl_version("b1.7.3"), "2.9.4-nightly-20150209");
    }

    #[test]
    fn test_font_definitions_with_system_cjk() {
        let ctx = egui::Context::default();
        Launcher::configure_fonts(&ctx);
        // Run a dummy frame to trigger font atlas building
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("丧尸围城 100 天 军备竞赛");
            });
        });
    }

    #[cfg(windows)]
    #[test]
    fn windows_ui_fonts_preserve_the_default_fallback_order() {
        let ctx = Context::default();
        Launcher::configure_fonts(&ctx);
        let defaults = egui::FontDefinitions::default();
        let directory = windows_fonts_dir();
        let has_regular = fs::File::open(directory.join("segoeui.ttf")).is_ok();
        let has_bold = fs::File::open(directory.join("tahomabd.ttf")).is_ok();
        let _ = ctx.run(Default::default(), |ctx| {
            ctx.fonts(|fonts| {
                let fonts = fonts.lock();
                let definitions = fonts.fonts.definitions();
                let proportional = &definitions.families[&egui::FontFamily::Proportional];
                if has_regular {
                    assert_eq!(proportional.first().map(String::as_str), Some("Segoe UI"));
                }
                let stock = &defaults.families[&egui::FontFamily::Proportional];
                assert!(proportional[usize::from(has_regular)..].starts_with(stock));
                let monospace = &definitions.families[&egui::FontFamily::Monospace];
                assert!(monospace.starts_with(&defaults.families[&egui::FontFamily::Monospace]));
                if has_bold {
                    let bold = &definitions.families[&egui::FontFamily::Name(Arc::from(WINDOWS_WELCOME_BOLD))];
                    assert_eq!(bold[0], WINDOWS_WELCOME_BOLD);
                    assert_eq!(&bold[1..], proportional);
                }
            });
        });
    }
}
