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
mod custom_commands;
mod custom_icons;
mod flame_browser;
mod flame_install;
mod ftb_app;
mod ftb_browser;
mod ftb_legacy;
mod icon_picker;
mod icon_theme;
mod instance_java;
mod java_discovery;
mod managed_pack;
mod modpack_browser;
mod modpack_install;
mod pack_export;
mod project_item;
mod screenshot;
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
use technic_browser::{TechnicBrowser, TechnicBrowserEvent};
use world_browser::{WorldAction, WorldBrowser};

const WIKI: &str = "https://prismlauncher.org/wiki/";
const NEWS: &str = "https://prismlauncher.org/news/";
const MAX_LOG_LINES: usize = 2000;
const TOOLBAR_ROW_HEIGHT: f32 = 30.0;
const FOOTER_ROW_HEIGHT: f32 = 22.0;
const INSTANCE_TOOLBAR_WIDTH: f32 = 160.0;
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
    check_updates: bool,
    update_interval: String,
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
    permgen_mb: Option<u32>,
    warn_low_memory: bool,
    // Services
    pastebin_service: String,
    pastebin_base_url: String,
    metadata_server_url: String,
    assets_server_url: String,
    legacy_fml_libs_url: String,
    user_agent: String,
    #[serde(alias = "FlameKeyOverride", alias = "CFKeyOverride", skip_serializing_if = "String::is_empty")]
    flame_key_override: String,
    #[serde(alias = "TechnicClientID", skip_serializing_if = "String::is_empty")]
    technic_client_id: String,
    // Tools
    text_editor_path: String,
    mcedit_path: String,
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
            check_updates: true,
            update_interval: "Every 24 hours".into(),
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
            permgen_mb: Some(128),
            warn_low_memory: true,
            pastebin_service: "mclo.gs".into(),
            pastebin_base_url: "https://api.mclo.gs".into(),
            metadata_server_url: "https://meta.prismlauncher.org/v1/".into(),
            assets_server_url: "https://resources.download.minecraft.net/".into(),
            legacy_fml_libs_url: "https://files.prismlauncher.org/fmllibs/".into(),
            user_agent: "PrismLauncher/11.1.1".into(),
            flame_key_override: String::new(),
            technic_client_id: String::new(),
            text_editor_path: String::new(),
            mcedit_path: String::new(),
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
        let mut output = egui::TextEdit::singleline(&mut self.name)
            .desired_width(width)
            .char_limit(128)
            .show(ui);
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
    keep_playtime: bool,
    copy_mods: bool,
    copy_saves: bool,
    copy_respacks: bool,
    copy_shaderpacks: bool,
}

#[allow(clippy::large_enum_variant)]
enum Dialog {
    New(NewForm),
    Settings(SettingPage),
    Edit(Instance, EditPage, NotesDraft),
    Demo(Instance, DemoNameDraft),
    GroupIcon(String, IconPickerDraft),
    InstanceIcon(Instance, IconPickerDraft),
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
        self.entries = SELECTABLE_ICONS.iter().copied()
            .chain(self.library.keys().filter(|key| !SELECTABLE_ICONS.contains(key)))
            .map(|key| {
                let removable = self.library.path(key).is_some();
                IconEntry {
                    key: key.to_owned(),
                    label: self.library.label(key).unwrap_or(key).to_owned(),
                    builtin: !removable && SELECTABLE_ICONS.contains(&key),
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
            _ => None,
        }
    }

    fn is_picking_icon(&self) -> bool {
        match self {
            Self::New(form) => form.icon_picker.is_some(),
            Self::Copy(form) => form.icon_picker.is_some(),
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


const SELECTABLE_ICONS: &[&str] = &[
    "prismlauncher",
    "grass",
    "dirt",
    "stone",
    "planks",
    "brick",
    "diamond",
    "gold",
    "iron",
    "creeper",
    "squarecreeper",
    "tnt",
    "steve",
    "herobrine",
    "enderpearl",
    "enderman",
    "chicken",
    "bee",
    "bee_legacy",
    "fox",
    "fox_legacy",
    "skeleton",
    "meat",
    "gear",
    "netherstar",
    "magitech",
    "fabricmc",
    "quiltmc",
    "neoforged",
    "flame",
    "ftb_logo",
    "modrinth",
    "atlauncher",
    "technic",
    "minecraft",
];

pub(super) struct Artwork {
    pub(super) glyphs: HashMap<&'static str, TextureHandle>,
    base_glyphs: HashMap<&'static str, TextureHandle>,
    icon_theme: IconTheme,
    custom: HashMap<String, TextureHandle>,
    failed_custom: HashSet<String>,
    icons_folder: Option<PathBuf>,
    icon_library: Option<IconLibrary>,
}

impl Artwork {
    fn new(ctx: &Context) -> Self {
        const GLYPHS: &[(&str, &[u8])] = &[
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
        ];
        let mut glyphs: HashMap<&'static str, TextureHandle> = GLYPHS
            .iter()
            .filter_map(|&(name, bytes)| Self::load_svg(ctx, name, bytes, false).map(|icon| (name, icon)))
            .collect();
        if let Some(disabled) = Self::load_svg(
            ctx,
            "grass-disabled",
            include_bytes!("../../assets/icons/grass.svg"),
            true,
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
            glyphs,
            icon_theme: IconTheme::default(),
            custom: HashMap::new(),
            failed_custom: HashSet::new(),
            icons_folder: None,
            icon_library: None,
        }
    }

    fn load_svg(ctx: &Context, name: &str, bytes: &[u8], grayscale: bool) -> Option<TextureHandle> {
        let tree = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()).ok()?;
        let size = tree.size();
        if size.width() <= 0.0 || size.height() <= 0.0 {
            return None;
        }
        let mut pixmap = resvg::tiny_skia::Pixmap::new(96, 96)?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(96.0 / size.width(), 96.0 / size.height()),
            &mut pixmap.as_mut(),
        );
        if grayscale {
            for rgba in pixmap.data_mut().as_chunks_mut::<4>().0 {
                let luminance = (11 * u16::from(rgba[0]) + 16 * u16::from(rgba[1]) + 5 * u16::from(rgba[2])) / 32;
                rgba[..3].fill(luminance as u8);
            }
        }
        let image = egui::ColorImage::from_rgba_premultiplied([96, 96], pixmap.data());
        Some(ctx.load_texture(name, image, egui::TextureOptions::LINEAR))
    }

    fn set_icon_theme(&mut self, ctx: &Context, setting: &str) {
        let theme = IconTheme::from_setting(setting);
        if theme == self.icon_theme {
            return;
        }
        self.glyphs.clone_from(&self.base_glyphs);
        for (name, bytes) in theme.glyphs() {
            if let Some(texture) = Self::load_svg(ctx, name, bytes, false) {
                self.glyphs.insert(name, texture);
            }
        }
        self.icon_theme = theme;
        ctx.request_repaint();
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
            ui.image((icon.id(), vec2(size, size)));
        } else if let Some(icon) = self.base_glyphs.get(key).or_else(|| self.base_glyphs.get("prismlauncher")) {
            ui.image((icon.id(), vec2(size, size)));
        } else {
            let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
            draw_prism(ui, rect);
        }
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
        Self::configure_styles(ctx);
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

    fn configure_styles(ctx: &Context) {
        ctx.all_styles_mut(|style| {
            let visuals = &mut style.visuals;
            let (chrome, canvas, text, selected, outline) = if visuals.dark_mode {
                (49, 34, 224, Color32::from_rgb(56, 149, 131), 60)
            } else {
                (240, 255, 33, Color32::from_rgb(198, 222, 251), 197)
            };
            visuals.panel_fill = Color32::from_gray(chrome);
            visuals.extreme_bg_color = Color32::from_gray(canvas);
            visuals.widgets.noninteractive.fg_stroke.color = Color32::from_gray(text);
            visuals.widgets.inactive.fg_stroke.color = Color32::from_gray(text);
            visuals.widgets.noninteractive.bg_stroke.color = Color32::from_gray(outline);
            visuals.selection.bg_fill = selected;
            visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_gray(text));
            if visuals.dark_mode {
                visuals.widgets.inactive.bg_fill = Color32::from_rgb(54, 54, 54);
                visuals.widgets.inactive.corner_radius = CornerRadius::same(4);
                visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(68, 68, 68));
                visuals.widgets.hovered.bg_fill = Color32::from_rgb(66, 66, 66);
                visuals.widgets.hovered.corner_radius = CornerRadius::same(4);
                visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(80, 80, 80));
                visuals.widgets.active.bg_fill = Color32::from_rgb(45, 128, 112);
                visuals.widgets.active.corner_radius = CornerRadius::same(4);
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
                if preferences.instance_sorting == "By last launched" {
                    instances.sort_by_cached_key(|instance| {
                        let timestamp = fs::read_to_string(instance.path.join("instance.cfg"))
                            .ok()
                            .and_then(|contents| last_launch_time(&contents));
                        Reverse(timestamp)
                    });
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
                        self.dialog =
                            Some(Dialog::Text(action, instance.clone(), instance.name, true));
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
                        let name = format!("{} (Copy)", instance.name);
                        let group = instance.group.clone();
                        let icon = instance.icon.clone();
                        self.dialog = Some(Dialog::Copy(CopyForm {
                            instance: instance.clone(),
                            name,
                            group,
                            icon,
                            icon_picker: None,
                            keep_playtime: false,
                            copy_mods: true,
                            copy_saves: true,
                            copy_respacks: true,
                            copy_shaderpacks: true,
                        }));
                    }
                    Action::Delete => self.dialog = Some(Dialog::Delete(instance)),
                    Action::Shortcut => {
                        let ext = shortcut::extension();
                        let output = format!("{}.{}", instance.id, ext);
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Instance shortcut", &[ext])
                            .set_file_name(output)
                            .save_file()
                        {
                            match shortcut::create(&path, &self.store.root, &instance.id) {
                                Ok(()) => {
                                    self.flash = format!("Created shortcut for {}.", instance.name)
                                }
                                Err(error) => self.show_error(error),
                            }
                        }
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
        let width = ui.available_width().max(160.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
        }
        if let Some(key) = icon_key {
            let icon_rect = egui::Rect::from_min_size(
                pos2(rect.left() + 6.0, rect.center().y - 8.0),
                vec2(16.0, 16.0),
            );
            if let Some(tex) = self.artwork.glyphs.get(key) {
                ui.painter().image(
                    tex.id(),
                    icon_rect,
                    egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        }
        let text_color = if resp.hovered() {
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
        ui.set_min_width(170.0);
        if self.folder_item(ui, "viewfolder", "Launcher Root").clicked() {
            self.open(&self.store.root.clone());
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Launcher Logs").clicked() {
            self.open_subfolder("logs");
            ui.close_menu();
        }
        ui.separator();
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
        ui.separator();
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

        ui.separator();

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
        ui.set_min_width(260.0);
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
        ui.separator();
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
        ui.separator();
        if self.menu_action(ui, Some("news"), "More News...").clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(NEWS));
            ui.close_menu();
        }
        if self.menu_action(ui, Some("help"), "Prism Launcher Wiki").clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(WIKI));
            ui.close_menu();
        }
        ui.separator();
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
                ui.spacing_mut().item_spacing.y = 2.0;
                let selected = self.selected_instance().cloned();
                ui.vertical_centered(|ui| {
                    ui.add_space(6.0);
                    let sense = if selected.is_some() {
                        Sense::click()
                    } else {
                        Sense::hover()
                    };
                    let (slot, icon_resp) = ui.allocate_exact_size(
                        vec2(ui.available_width(), INSTANCE_ICON_SLOT_HEIGHT),
                        sense,
                    );
                    let icon_size = 80.0_f32.min(slot.width());
                    let icon_rect = egui::Rect::from_center_size(
                        slot.center() - vec2(0.0, 5.0),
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
                            .layout(Layout::top_down(Align::Center)),
                    );
                    self.artwork
                        .instance_icon(&mut child, &self.store.root, icon_key, icon_size);

                    ui.add_space(4.0);
                    if let Some(instance) = &selected {
                        if icon_resp.hovered() {
                            ui.painter().rect_stroke(
                                slot,
                                4.0,
                                ui.visuals().selection.stroke,
                                egui::StrokeKind::Inside,
                            );
                        }
                        if icon_resp.clicked() {
                            self.act(ui.ctx(), Action::Icon);
                        }
                        icon_resp.on_hover_text("Click to change icon");
                        if ui
                            .add(
                                egui::Label::new(&instance.name)
                                    .truncate()
                                    .sense(Sense::click()),
                            )
                            .on_hover_text(&instance.name)
                            .double_clicked()
                        {
                            self.act(ui.ctx(), Action::Rename);
                        }
                    } else {
                        ui.label(RichText::new("No Instance Selected").weak());
                    }
                });
                ui.add_space(4.0);
                ui.separator();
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
                        ui.separator();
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
        let Some(instance) = self.instances.get(index) else {
            return;
        };
        let mut name_layout = egui::text::LayoutJob::simple(
            instance.name.clone(),
            egui::TextStyle::Body.resolve(ui.style()),
            Color32::PLACEHOLDER,
            (tile_width - 6.0).max(1.0),
        );
        name_layout.halign = Align::Center;
        let name = ui.fonts(|fonts| fonts.layout_job(name_layout));
        let label_height = if name.rows.len() > 1 { name.size().y + 6.0 } else { 22.0 };
        let (_, rect) = ui.allocate_space(vec2(tile_width, 53.0 + label_height));
        let id = Id::new(("instance_tile", &instance.id));
        let response = ui.interact(rect, id, Sense::click());
        let selected = self.selected.as_ref() == Some(&instance.id);
        // Tiles scrolled out of view are still registered above (so keyboard focus keeps
        // working) but are not painted, which also avoids decoding their icons.
        if ui.is_rect_visible(rect) {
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
            self.launch(ui.ctx(), instance);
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
                && (key != egui::Key::Enter || !ctx.wants_keyboard_input())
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
            Dialog::Settings(page) => {
                let content_height = (ui.available_height() - 44.0).max(100.0);
                self.settings(ui, page, content_height);
                let mut close_dialog = false;
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().button_padding = vec2(14.0, 4.0);
                        ui.spacing_mut().interact_size.x = 75.0;
                        ui.spacing_mut().interact_size.y = 24.0;
                        if ui.button("Help").clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(WIKI));
                        }
                        if ui.button("Cancel").clicked() {
                            self.restore_settings_backup(ui.ctx());
                            close_dialog = true;
                        }
                        if ui.button("OK").clicked() {
                            match self.preferences.write(&self.store.root) {
                                Ok(()) => {
                                    self.java_discovery = JavaDiscovery::default();
                                    let sorting_changed = self.settings_backup.take().is_some_and(|backup| {
                                        backup.instance_sorting != self.preferences.instance_sorting
                                    });
                                    self.apply_icons_folder();
                                    if sorting_changed {
                                        self.reload();
                                    }
                                    close_dialog = true;
                                }
                                Err(error) => self.show_error(error.context("Saving launcher settings")),
                            }
                        }
                    });
                });
                !close_dialog
            }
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
            Dialog::Copy(form) => {
                if let Some(draft) = &mut form.icon_picker {
                    if let Some(accepted) = self.show_icon_picker(ui, draft, body_height) {
                        if accepted {
                            form.icon = draft.picker.selected().to_owned();
                        }
                        form.icon_picker = None;
                    }
                    return true;
                }
                let mut enter = false;
                dialog_body(ui, body_height, |ui| {
                    ui.horizontal_top(|ui| {
                        let (rect, icon_resp) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::click());
                        if icon_resp.hovered() {
                            ui.painter().rect_stroke(rect, 4.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside);
                        }
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
                        );
                        self.artwork
                            .instance_icon(&mut child, &self.store.root, &form.icon, 56.0);
                        if icon_resp.clicked() {
                            form.icon_picker = self.open_icon_picker(&form.icon);
                        }
                        icon_resp.on_hover_text("Click to choose icon");
                        ui.vertical(|ui| {
                            let input_width = (ui.available_width() - 82.0).max(90.0);
                            egui::Grid::new("copy-instance-identity")
                                .num_columns(2)
                                .show(ui, |ui| {
                                    ui.label("Name:");
                                    let name = ui.add(
                                        egui::TextEdit::singleline(&mut form.name)
                                            .desired_width(input_width)
                                            .char_limit(128),
                                    );
                                    enter |= pressed_enter(ui, &name);
                                    ui.end_row();
                                    ui.label("Group:");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut form.group)
                                            .desired_width(input_width)
                                            .char_limit(128),
                                    );
                                    ui.end_row();
                                });
                        });
                    });
                    ui.add_space(8.0);
                    ui.group(|ui| {
                        ui.strong("Instance Copy Options");
                        ui.add_space(4.0);
                        egui::Grid::new("copy-options-grid")
                            .num_columns(2)
                            .spacing([20.0, 6.0])
                            .show(ui, |ui| {
                                ui.checkbox(&mut form.keep_playtime, "Keep play time");
                                ui.checkbox(&mut form.copy_mods, "Copy mods");
                                ui.end_row();
                                ui.checkbox(&mut form.copy_saves, "Copy saves");
                                ui.checkbox(&mut form.copy_respacks, "Copy resource packs");
                                ui.end_row();
                                ui.checkbox(&mut form.copy_shaderpacks, "Copy shader packs");
                                ui.end_row();
                            });
                    });
                });
                let ready = !form.name.trim().is_empty();
                let (ok, cancel) = dialog_buttons(ui, |ui| {
                    (
                        ui.add_enabled(ready, egui::Button::new("OK")).clicked(),
                        ui.button("Cancel").clicked(),
                    )
                });
                if cancel {
                    false
                } else if !(ok || (ready && enter)) {
                    true
                } else {
                    match self.store.copy(&form.instance, &form.name) {
                        Ok(new_instance) => {
                            let mut option_errors = Vec::new();
                            if let Err(err) = apply_copy_options(&new_instance, form) {
                                option_errors.push(format!("{err:#}"));
                            }
                            if form.group.trim() != form.instance.group.trim()
                                && let Err(err) = self.store.set_group(&new_instance, form.group.trim()) {
                                    option_errors.push(format!("Changing the group: {err:#}"));
                                }
                            if !form.icon.trim().is_empty() && form.icon != form.instance.icon
                                && let Err(err) = self.store.set_icon(&new_instance, &form.icon) {
                                    option_errors.push(format!("Changing the icon: {err:#}"));
                                }
                            self.reload();
                            self.select(new_instance.id);
                            if option_errors.is_empty() {
                                self.flash = format!("Copied to {}.", new_instance.name);
                            } else {
                                self.flash = format!("Copied {} with errors.", new_instance.name);
                                self.show_error(anyhow::anyhow!(
                                    "The copy was created. Some copy options could not be applied.\n{}",
                                    option_errors.join("\n")
                                ));
                            }
                            false
                        }
                        Err(err) => {
                            self.show_error(err);
                            true
                        }
                    }
                }
            }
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
            Dialog::New(_) => 730.0,
            Dialog::Settings(_) => 820.0,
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
            Dialog::New(_) => 630.0,
            Dialog::Settings(_) => 530.0,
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
                Dialog::New(_) => [730.0, 710.0],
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
                let fill = if matches!(dialog, Dialog::New(_)) {
                    style.visuals.panel_fill
                } else if style.visuals.dark_mode {
                    Color32::from_rgb(30, 30, 30)
                } else {
                    style.visuals.window_fill
                };
                let body_h = (vp_ctx.screen_rect().height() - 70.0).max(0.0);

                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::central_panel(&style)
                            .fill(fill)
                            .inner_margin(Margin { left: 16, right: 16, top: 12, bottom: 14 }),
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
                                | Dialog::GroupIcon(..)
                                | Dialog::InstanceIcon(..)
                                | Dialog::About(..)
                        );
                        let still_open = if is_multipane {
                            self.render_dialog_contents(ui, &mut dialog, body_h)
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
            let modal_fill = if matches!(dialog, Dialog::New(_)) {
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

            let modal_frame = egui::Frame::new()
                .fill(modal_fill)
                .stroke(modal_stroke)
                .corner_radius(8)
                .inner_margin(Margin { left: 16, right: 16, top: 10, bottom: 14 });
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
        ui.visuals_mut().selection.bg_fill = highlight_bg;

        // Top Section: 80x80 icon button + Name + Group + Location
        ui.horizontal(|ui| {
            let (rect, icon_resp) = ui.allocate_exact_size(vec2(84.0, 84.0), Sense::click());
            let bg = if icon_resp.hovered() {
                ui.visuals().widgets.hovered.bg_fill
            } else {
                ui.visuals().widgets.inactive.bg_fill
            };
            ui.painter().rect_filled(rect, 4.0, bg);
            ui.painter().rect_stroke(
                rect,
                4.0,
                ui.visuals().widgets.noninteractive.bg_stroke,
                egui::StrokeKind::Inside,
            );
            let mut icon_child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
            );
            self.artwork
                .instance_icon(&mut icon_child, &self.store.root, &form.icon, 74.0);
            if icon_resp.clicked() {
                form.icon_picker = self.open_icon_picker(&form.icon);
            }
            icon_resp.on_hover_text("Click to choose icon");

            ui.add_space(10.0);
            ui.vertical(|ui| {
                let field_width = (ui.available_width() - 62.0 - 8.0).max(90.0);
                // Name row
                ui.horizontal(|ui| {
                    ui.add_sized([62.0, 22.0], egui::Label::new("Name:"));
                    let name_edit = form.name_input(ui, (field_width - 8.0).max(80.0));
                    enter |= pressed_enter(ui, &name_edit);
                });
                ui.add_space(4.0);
                // Group row
                ui.horizontal(|ui| {
                    ui.add_sized([62.0, 22.0], egui::Label::new("Group:"));
                    let edit = new_instance_group_field(ui, &mut form.group, &self.instances, field_width);
                    enter |= pressed_enter(ui, &edit);
                });
                ui.add_space(4.0);
                // Location row (interactive instDirBox matching NewInstanceDialog.ui)
                ui.horizontal(|ui| {
                    ui.add_sized([62.0, 22.0], egui::Label::new("Location:"));
                    let directory = self.store.instances_dir();
                    let location = directory.strip_prefix(&self.store.root).unwrap_or(directory);
                    let default_label = format!("Default ({})", location.display());
                    let selected_label = if form.selected_inst_dir.is_empty() {
                        default_label.clone()
                    } else {
                        form.selected_inst_dir.clone()
                    };
                    egui::ComboBox::from_id_salt("new_instance_location")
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
            });
        });

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);

        // PageContainer Grid: Framed left sidebar spanning down alongside content + footer
        let container_height = (body_height - 112.0).max(290.0);
        let footer_height = if form.tab == NewInstanceTab::Custom { 56.0 } else { 32.0 };
        let tab_body_height = (container_height - footer_height).max(200.0);

        let mut footer_action = (false, false, false);
        let mut selected_template: Option<PathBuf> = None;

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), container_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                const PAGE_LIST_WIDTH: f32 = 140.0;
                egui::Frame::new()
                    .fill(base_bg)
                    .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                    .corner_radius(2.0)
                    .inner_margin(Margin::same(2))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            let inner_w = PAGE_LIST_WIDTH - 6.0;
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.set_min_height((container_height - 6.0).max(288.0));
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
                                    vec2(inner_w, 32.0),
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

                ui.add_space(8.0);

                // Right Column: Active Page Content + Right-Aligned Footer
                ui.vertical(|ui| {
                    let right_width = ui.available_width().max(100.0);
                    ui.set_width(right_width);
                    ui.set_max_width(right_width);

                    ui.allocate_ui_with_layout(
                        vec2(right_width, tab_body_height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(right_width);
                            ui.set_max_width(right_width);
                            match form.tab {
                                NewInstanceTab::Custom => {
                                    enter |= self.render_custom_tab(ui, form, tab_body_height);
                                }
                                NewInstanceTab::Import => {
                                    enter |= self.render_import_tab(ui, form);
                                }
                                NewInstanceTab::Modrinth => {
                                    form.modrinth.show(ui, &self.tx, &mut form.platform_search, tab_body_height);
                                    if !form.name_customized {
                                        form.name = form.modrinth.selection()
                                            .map(|(project, _)| project.title.clone())
                                            .unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::AtLauncher => {
                                    form.atl.show(ui, &self.tx, &mut form.platform_search, tab_body_height);
                                    if !form.name_customized {
                                        form.name = form.atl.selection()
                                            .map(|(pack, _)| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::CurseForge => match &mut form.flame {
                                    Ok(browser) => {
                                        browser.show(ui, &self.tx, &mut form.platform_search, tab_body_height);
                                        if !form.name_customized {
                                            form.name = browser.selected_pack()
                                                .map(|(project, _)| project.name.clone())
                                                .unwrap_or_default();
                                        }
                                    }
                                    Err(error) => {
                                        ui.label(error.as_str());
                                        configure_curseforge = ui.button("Open Services Settings").clicked();
                                    }
                                },
                                NewInstanceTab::FtbAppImport => {
                                    if form.ftb_app.show(ui, &self.tx, &mut form.platform_search,
                                        &mut self.preferences.ftb_app_instances_path, tab_body_height)
                                    {
                                        self.save_preferences();
                                    }
                                    if !form.name_customized {
                                        form.name = form.ftb_app.selection()
                                            .map(|pack| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::Ftb => {
                                    form.ftb.show(ui, &self.tx, &mut form.platform_search, tab_body_height);
                                    if !form.name_customized {
                                        form.name = form.ftb.selection()
                                            .map(|(pack, _)| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::FtbLegacy => {
                                    form.ftb_legacy.show(ui, &self.tx, &self.store.root, &mut form.platform_search, tab_body_height);
                                    if !form.name_customized {
                                        form.name = form.ftb_legacy.install_selection()
                                            .map(|(pack, _)| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::Technic => {
                                    form.technic.show(ui, &self.tx, &mut form.platform_search,
                                        &self.preferences.technic_client_id, tab_body_height);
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

                    if form.tab == NewInstanceTab::Custom {
                        let directory = self.instance_template_directory().filter(|path| path.is_dir());
                        ui.allocate_ui_with_layout(
                            vec2(right_width, 22.0),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                let mut selected = directory.is_some() && form.use_instance_template;
                                let checkbox = ui.add_enabled(
                                    directory.is_some(),
                                    egui::Checkbox::new(&mut selected, "Use instance template"),
                                );
                                if checkbox.changed() {
                                    form.use_instance_template = selected;
                                }
                                checkbox.on_disabled_hover_text("Template directory does not exist.");
                            },
                        );
                        selected_template = directory;
                        ui.add_space(4.0);
                    }

                    footer_action = ui.allocate_ui_with_layout(
                        vec2(right_width, 26.0),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            ui.spacing_mut().button_padding = vec2(14.0, 4.0);
                            ui.spacing_mut().interact_size.x = 75.0;
                            ui.spacing_mut().interact_size.y = 24.0;
                            let help = ui.button("Help").clicked();
                            let cancel = ui.button("Cancel").clicked();
                            let ok = ui.add_enabled(ready, egui::Button::new("OK")).clicked();
                            (help, cancel, ok && ready)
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
        ui.label(RichText::new("Custom").size(16.0).strong());
        ui.add_space(4.0);
        let content_height = (body_height - (ui.cursor().top() - top)).max(0.0);
        egui::ScrollArea::vertical()
            .id_salt("new_instance_custom_scroll")
            .auto_shrink([false, false])
            .max_height(content_height.min(ui.available_height()))
            .show(ui, |ui| self.render_custom_selection(ui, form))
            .inner
    }

    fn render_custom_selection(&mut self, ui: &mut Ui, form: &mut NewForm) -> bool {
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
        const PANEL_WIDTH: f32 = 118.0;
        const SECTION_HEIGHT: f32 = 202.0;
        let content_width = (ui.available_width() - 10.0).max(300.0);

        // Top Section: Minecraft VersionSelectWidget + Borderless Filter Column
        ui.horizontal_top(|ui| {
            let table_width = (content_width - PANEL_WIDTH - 10.0).max(180.0);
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
                SECTION_HEIGHT,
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

            ui.add_space(10.0);

            // Borderless Filter Column
            ui.vertical(|ui| {
                ui.set_width(PANEL_WIDTH);
                let col_top = ui.cursor().top();
                ui.vertical_centered(|ui| {
                    ui.label("Filter");
                });
                ui.add_space(4.0);
                ui.checkbox(&mut form.filter_releases, "Releases");
                ui.checkbox(&mut form.filter_snapshots, "Snapshots");
                ui.checkbox(&mut form.filter_betas, "Betas");
                ui.checkbox(&mut form.filter_alphas, "Alphas");
                ui.checkbox(&mut form.filter_experiments, "Experiments");
                let spacer = (col_top + SECTION_HEIGHT - ui.cursor().top() - 24.0).max(6.0);
                ui.add_space(spacer);
                if ui
                    .add_sized([PANEL_WIDTH, 24.0], egui::Button::new("Refresh"))
                    .clicked()
                {
                    self.load_versions(ui.ctx());
                }
            });
        });

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        // Bottom Section: Mod Loader VersionSelectWidget + Borderless Mod Loader Column
        ui.horizontal_top(|ui| {
            let table_width = (content_width - PANEL_WIDTH - 10.0).max(180.0);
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
                SECTION_HEIGHT,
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

            ui.add_space(10.0);

            // Borderless Mod Loader Column
            ui.vertical(|ui| {
                ui.set_width(PANEL_WIDTH);
                let col_top = ui.cursor().top();
                ui.vertical_centered(|ui| {
                    ui.label("Mod Loader");
                });
                ui.add_space(4.0);
                for loader in std::iter::once(ModLoaderChoice::None).chain(ModLoaderChoice::INSTALLABLE) {
                    let prev = form.mod_loader;
                    if ui
                        .radio_value(&mut form.mod_loader, loader, loader.name())
                        .changed()
                        && form.mod_loader != prev
                    {
                        self.load_loaders(ui.ctx(), form);
                    }
                }
                let spacer = (col_top + SECTION_HEIGHT - ui.cursor().top() - 24.0).max(6.0);
                ui.add_space(spacer);
                let can_refresh =
                    form.mod_loader.uid().is_some() && !form.version.trim().is_empty();
                let mut refresh_clicked = false;
                ui.add_enabled_ui(can_refresh, |ui| {
                    refresh_clicked = ui
                        .add_sized([PANEL_WIDTH, 24.0], egui::Button::new("Refresh"))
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
        const HEADER_H: f32 = 22.0;
        const ROW_H: f32 = 20.0;
        const SEARCH_H: f32 = 24.0;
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
            Color32::from_rgb(48, 48, 48)
        } else {
            Color32::from_rgb(240, 240, 240)
        };
        let table_height = (section_height - SEARCH_H - 4.0).max(110.0);

        ui.vertical(|ui| {
            ui.set_width(width);
            egui::Frame::new()
                .fill(base_bg)
                .stroke(border)
                .corner_radius(2.0)
                .inner_margin(Margin::ZERO)
                .show(ui, |ui| {
                    let inner_w = (width - 2.0).max(120.0);
                    let released_w = 100.0_f32.min(inner_w * 0.28);
                    let type_w = 82.0_f32.min(inner_w * 0.24);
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
                        let font = FontId::proportional(13.0);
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
                                let row_font = FontId::proportional(13.0);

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

            ui.add_space(4.0);

            // Inline full-width Search with "Search" placeholder and embedded clear button
            egui::Frame::new()
                .fill(base_bg)
                .stroke(border)
                .corner_radius(3.0)
                .inner_margin(Margin {
                    left: 6,
                    right: 4,
                    top: 2,
                    bottom: 2,
                })
                .show(ui, |ui| {
                    ui.set_width((width - 12.0).max(80.0));
                    ui.horizontal(|ui| {
                        let clear_w = if search.is_empty() { 0.0 } else { 18.0 };
                        let edit = ui.add(
                            egui::TextEdit::singleline(search)
                                .id(search_id)
                                .frame(false)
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
        ui.label(RichText::new("Import from Zip or Modpack").size(16.0).strong());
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

    fn settings(&mut self, ui: &mut Ui, page: &mut SettingPage, body_height: f32) {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), body_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                ui.vertical(|ui| {
                    ui.set_width(140.0);
                    let sections = [
                        (SettingPage::General, "General", "settings"),
                        (SettingPage::Language, "Language", "language"),
                        (SettingPage::Appearance, "Appearance", "appearance"),
                        (SettingPage::Minecraft, "Minecraft", "minecraft"),
                        (SettingPage::Java, "Java", "java"),
                        (SettingPage::Accounts, "Accounts", "accounts"),
                        (SettingPage::Services, "Services", "worlds"),
                        (SettingPage::Tools, "Tools", "externaltools"),
                        (SettingPage::Proxy, "Proxy", "proxy"),
                    ];
                    for (section, label, icon) in sections {
                        let is_selected = *page == section;
                        let (rect, resp) = ui.allocate_exact_size(vec2(136.0, 36.0), Sense::click());
                        if is_selected {
                            ui.painter().rect_filled(rect, 2.0, ui.visuals().selection.bg_fill);
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
                                1.0,
                                Color32::from_rgb(0, 120, 212),
                            );
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 2.0, ui.visuals().widgets.hovered.bg_fill);
                        }
                        if let Some(texture) = self.artwork.glyphs.get(icon) {
                            let icon_rect = egui::Rect::from_center_size(
                                pos2(rect.min.x + 18.0, rect.center().y),
                                vec2(20.0, 20.0),
                            );
                            ui.painter().image(
                                texture.id(),
                                icon_rect,
                                egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        let text_color = if is_selected || resp.hovered() {
                            ui.visuals().strong_text_color()
                        } else {
                            ui.visuals().text_color()
                        };
                        ui.painter().text(
                            pos2(rect.min.x + 38.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            label,
                            FontId::proportional(13.0),
                            text_color,
                        );
                        if resp.clicked() {
                            *page = section;
                        }
                    }
                });
                ui.add_space(8.0);
                vertical_separator(ui, body_height);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    let right_width = (ui.available_width() - 4.0).max(100.0);
                    ui.set_width(right_width);
                    ui.set_max_width(right_width);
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
                    ui.label(RichText::new(page_title).size(18.0).strong());
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical()
                        .id_salt(page_title)
                        .max_height((body_height - 60.0).max(100.0))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            match page {
                                SettingPage::General => self.general_settings(ui),
                                SettingPage::Language => self.language_settings(ui),
                                SettingPage::Appearance => self.appearance_settings(ui),
                                SettingPage::Minecraft => self.minecraft_settings(ui),
                                SettingPage::Java => self.java_settings(ui),
                                SettingPage::Accounts => self.account_settings(ui),
                                SettingPage::Services => self.services_settings(ui),
                                SettingPage::Tools => self.tools_settings(ui),
                                SettingPage::Proxy => self.proxy_settings(ui),
                            }
                        });
                });
            },
        );
    }

    fn general_settings(&mut self, ui: &mut Ui) {
        group_box(ui, "User Interface", |ui| {
            ui.label(RichText::new("Instance Sorting").strong());
            ui.radio_value(&mut self.preferences.instance_sorting, "By name".into(), "By name");
            ui.radio_value(&mut self.preferences.instance_sorting, "By last launched".into(), "By last launched");
            ui.add_space(6.0);
            ui.label(RichText::new("Instance Renaming").strong());
            ui.radio_value(&mut self.preferences.instance_renaming, "Ask what to do".into(), "Ask what to do");
            ui.radio_value(&mut self.preferences.instance_renaming, "Always rename the folder".into(), "Always rename the folder");
            ui.radio_value(&mut self.preferences.instance_renaming, "Never rename the folder".into(), "Never rename the folder");
            ui.add_space(6.0);
            ui.checkbox(&mut self.preferences.show_menu_bar, "Replace toolbar with menubar");
            ui.checkbox(&mut self.preferences.detach_dialogs, "Open dialogs in separate windows");
        });
        ui.add_space(8.0);
        group_box(ui, "Updater", |ui| {
            ui.checkbox(&mut self.preferences.check_updates, "Check for updates automatically");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("How Often?");
                egui::ComboBox::from_id_salt("updater_interval")
                    .selected_text(&self.preferences.update_interval)
                    .show_ui(ui, |ui| {
                        for opt in &["Every hour", "Every 6 hours", "Every 12 hours", "Every 24 hours", "Every week"] {
                            ui.selectable_value(&mut self.preferences.update_interval, (*opt).into(), *opt);
                        }
                    });
            });
        });
        ui.add_space(8.0);
        group_box(ui, "Folders", |ui| {
            egui::Grid::new("folders_grid")
                .num_columns(3)
                .spacing([8.0, 6.0])
                .show(ui, |ui| {
                    let folder_row = |ui: &mut Ui, label: &str, path: &mut String| {
                        ui.label(label);
                        let w = (ui.available_width() - 85.0).max(180.0);
                        ui.add(egui::TextEdit::singleline(path).desired_width(w));
                        if ui.button("Browse").clicked()
                            && let Some(picked) = rfd::FileDialog::new().pick_folder() {
                                *path = picked.to_string_lossy().into_owned();
                            }
                        ui.end_row();
                    };
                    folder_row(ui, "Instances:", &mut self.preferences.instances_folder);
                    folder_row(ui, "Instance Template:", &mut self.preferences.template_folder);
                    folder_row(ui, "Mods:", &mut self.preferences.mods_folder);
                    folder_row(ui, "Icons:", &mut self.preferences.icons_folder);
                    folder_row(ui, "Auto Java Download:", &mut self.preferences.auto_java_folder);
                    folder_row(ui, "Skins:", &mut self.preferences.skins_folder);
                    folder_row(ui, "Downloads:", &mut self.preferences.downloads_folder);
                });
        });
    }

    fn language_settings(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Language").strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("Completeness").strong());
            });
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .max_height(340.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (name, pct) in LANGUAGES {
                    let is_selected = self.preferences.language == *name;
                    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
                    if is_selected {
                        ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(0, 120, 212));
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 0.0, ui.visuals().widgets.hovered.bg_fill);
                    }
                    let text_color = if is_selected { Color32::WHITE } else { ui.visuals().text_color() };
                    ui.painter().text(
                        pos2(rect.min.x + 8.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        *name,
                        FontId::proportional(13.0),
                        text_color,
                    );
                    ui.painter().text(
                        pos2(rect.max.x - 8.0, rect.center().y),
                        Align2::RIGHT_CENTER,
                        *pct,
                        FontId::proportional(13.0),
                        text_color,
                    );
                    if resp.clicked() {
                        self.preferences.language = (*name).into();
                    }
                }
            });
        ui.add_space(8.0);
        ui.label("Don't see your language or the quality is poor?");
        let _ = ui.hyperlink_to("Help us with translations!", "https://crowdin.com/project/prismlauncher");
        ui.add_space(6.0);
        ui.checkbox(&mut self.preferences.use_system_locale, "Use system regional standards");
    }

    fn appearance_settings(&mut self, ui: &mut Ui) {
        group_box(ui, "", |ui| {
            egui::Grid::new("appearance_theme_grid")
                .num_columns(3)
                .spacing([8.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Theme:");
                    egui::ComboBox::from_id_salt("app_theme")
                        .selected_text(&self.preferences.theme_name)
                        .show_ui(ui, |ui| {
                            for opt in &["Windows 11", "Dark", "Light", "System"] {
                                if ui.selectable_value(&mut self.preferences.theme_name, (*opt).into(), *opt).clicked() {
                                    self.preferences.theme = match *opt {
                                        "Light" => Theme::Light,
                                        "Dark" | "Windows 11" => Theme::Dark,
                                        _ => Theme::System,
                                    };
                                    self.apply_theme(ui.ctx());
                                }
                            }
                        });
                    if ui.button("Open Folder").clicked() {
                        self.open_subfolder("themes");
                    }
                    ui.end_row();

                    ui.label("Icons:");
                    let mut icons_changed = false;
                    egui::ComboBox::from_id_salt("app_icons")
                        .selected_text(&self.preferences.icon_theme)
                        .show_ui(ui, |ui| {
                            for opt in &["Simple (Colored)", "Breeze Dark", "Breeze Light", "Flat", "Flat White", "pe_blue", "pe_colored", "pe_dark", "pe_light"] {
                                icons_changed |= ui
                                    .selectable_value(&mut self.preferences.icon_theme, (*opt).into(), *opt)
                                    .changed();
                            }
                        });
                    if icons_changed {
                        self.artwork.set_icon_theme(ui.ctx(), &self.preferences.icon_theme);
                    }
                    if ui.button("Open Folder").clicked() {
                        self.open_subfolder("iconthemes");
                    }
                    ui.end_row();

                });
            ui.add_space(6.0);
            if ui.button("Reload All").clicked() {
                self.artwork.clear_custom_cache();
                self.apply_theme(ui.ctx());
                self.flash = "Reloaded themes and icons.".into();
            }
        });
        ui.add_space(8.0);
        group_box(ui, "", |ui| {
            ui.horizontal(|ui| {
                ui.label("Console Font:");
                egui::ComboBox::from_id_salt("console_font")
                    .selected_text(&self.preferences.console_font)
                    .show_ui(ui, |ui| {
                        for font in &["Courier New", "Consolas", "Cascadia Code", "Lucida Console"] {
                            ui.selectable_value(&mut self.preferences.console_font, (*font).into(), *font);
                        }
                    });
                ui.add(egui::DragValue::new(&mut self.preferences.console_font_size).range(5..=24));
            });

        });
        ui.add_space(8.0);
        group_box(ui, "Preview", |ui| {
            // Miniature toolbar strip
            ui.horizontal(|ui| {
                for icon in &["new", "star", "viewfolder", "launch", "copy", "export", "delete", "about", "settings"] {
                    self.artwork.glyph(ui, icon, 16.0);
                    ui.add_space(4.0);
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                // Console box preview
                let console_width = (ui.available_width() - 8.0).max(280.0);
                appearance_preview::console(ui, console_width);
            });
        });
    }

    fn minecraft_settings(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (tab, label) in [
                (MinecraftSubTab::General, "General"),
                (MinecraftSubTab::Tweaks, "Tweaks"),
                (MinecraftSubTab::CustomCommands, "Custom Commands"),
                (MinecraftSubTab::EnvironmentVariables, "Environment Variables"),
            ] {
                let selected = self.minecraft_subtab == tab;
                let btn = egui::Button::new(
                    RichText::new(label)
                        .size(13.0)
                        .color(if selected {
                            ui.visuals().strong_text_color()
                        } else {
                            ui.visuals().text_color()
                        }),
                )
                .fill(if selected {
                    ui.visuals().selection.bg_fill
                } else {
                    ui.visuals().widgets.inactive.bg_fill
                });
                if ui.add(btn).clicked() {
                    self.minecraft_subtab = tab;
                }
            }
        });
        ui.add_space(8.0);
        match self.minecraft_subtab {
            MinecraftSubTab::General => {
                group_box(ui, "Game Window", |ui| {
                    ui.checkbox(&mut self.preferences.start_maximized, "Start Minecraft maximized");
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("Window Size:");
                        ui.add(egui::DragValue::new(&mut self.preferences.window_width).range(320..=7680));
                        ui.label("×");
                        ui.add(egui::DragValue::new(&mut self.preferences.window_height).range(240..=4320));
                        ui.label("pixels");
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.preferences.hide_launcher_on_launch, "When the game window opens, hide the launcher");
                    ui.checkbox(&mut self.preferences.quit_launcher_on_close, "When the game window closes, quit the launcher");
                });
                ui.add_space(8.0);
                group_box(ui, "Console Window", |ui| {
                    ui.checkbox(&mut self.preferences.show_console_on_launch, "When the game is launched, show the console window");
                    ui.checkbox(&mut self.preferences.show_console_on_crash, "When the game crashes, show the console window");
                    ui.checkbox(&mut self.preferences.hide_console_on_quit, "When the game quits, hide the console window");
                });
                ui.add_space(8.0);
                group_box(ui, "Game Time", |ui| {
                    ui.checkbox(&mut self.preferences.show_time_spent, "Show time spent playing instances");
                    ui.checkbox(&mut self.preferences.record_time_spent, "Record time spent playing instances");
                    ui.checkbox(&mut self.preferences.show_total_time, "Show the total time played across instances");
                    ui.checkbox(&mut self.preferences.durations_in_hours, "Always show durations in hours");
                });
            }
            MinecraftSubTab::Tweaks => {
                group_box(ui, "Legacy Tweaks", |ui| {
                    ui.checkbox(&mut self.preferences.online_fixes, "Enable online fixes (experimental)")
                        .on_hover_text("Emulates usages of old online services which are no longer operating.");
                });
                ui.add_space(8.0);
                group_box(ui, "Native library workarounds", |ui| {
                    ui.checkbox(&mut self.preferences.use_native_glfw, "Use system installation of GLFW");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.preferences.glfw_path).desired_width((ui.available_width() - 80.0).max(100.0)));
                        if ui.button("Browse").clicked()
                            && let Some(picked) = rfd::FileDialog::new().pick_file() {
                                self.preferences.glfw_path = picked.to_string_lossy().into_owned();
                            }
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.preferences.use_native_openal, "Use system installation of OpenAL");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.preferences.openal_path).desired_width((ui.available_width() - 80.0).max(100.0)));
                        if ui.button("Browse").clicked()
                            && let Some(picked) = rfd::FileDialog::new().pick_file() {
                                self.preferences.openal_path = picked.to_string_lossy().into_owned();
                            }
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.preferences.use_native_sdl, "Use system installation of SDL2");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.preferences.sdl_path).desired_width((ui.available_width() - 80.0).max(100.0)));
                        if ui.button("Browse").clicked()
                            && let Some(picked) = rfd::FileDialog::new().pick_file() {
                                self.preferences.sdl_path = picked.to_string_lossy().into_owned();
                            }
                    });
                });
                ui.add_space(8.0);
                group_box(ui, "Performance Tweaks", |ui| {
                    ui.checkbox(&mut self.preferences.use_discrete_gpu, "Use discrete GPU");
                    ui.checkbox(&mut self.preferences.use_zink, "Use Zink (Vulkan-based OpenGL)");
                });
            }
            MinecraftSubTab::CustomCommands => {
                self.global_custom_commands(ui);
            }
            MinecraftSubTab::EnvironmentVariables => {
                group_box(ui, "Environment Variables", |ui| {
                    if self.preferences.env_vars.is_empty() {
                        ui.label("No environment variables configured.");
                    } else {
                        let mut remove_idx = None;
                        for (i, (k, v)) in self.preferences.env_vars.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(k).hint_text("Variable").desired_width(140.0));
                                ui.label("=");
                                ui.add(egui::TextEdit::singleline(v).hint_text("Value").desired_width(200.0));
                                if ui.button("x").clicked() {
                                    remove_idx = Some(i);
                                }
                            });
                        }
                        if let Some(i) = remove_idx {
                            self.preferences.env_vars.remove(i);
                        }
                    }
                    ui.add_space(6.0);
                    if ui.button("Add Variable").clicked() {
                        self.preferences.env_vars.push((String::new(), String::new()));
                    }
                });
            }
        }
    }

    fn java_settings(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (tab, label) in [
                (JavaSubTab::General, "General"),
                (JavaSubTab::Installations, "Installations"),
            ] {
                let selected = self.java_subtab == tab;
                let btn = egui::Button::new(
                    RichText::new(label)
                        .size(13.0)
                        .color(if selected {
                            ui.visuals().strong_text_color()
                        } else {
                            ui.visuals().text_color()
                        }),
                )
                .fill(if selected {
                    ui.visuals().selection.bg_fill
                } else {
                    ui.visuals().widgets.inactive.bg_fill
                });
                if ui.add(btn).clicked() {
                    self.java_subtab = tab;
                }
            }
        });
        ui.add_space(8.0);
        match self.java_subtab {
            JavaSubTab::General => {
                group_box(ui, "Java Installation", |ui| {
                    ui.label("Java Executable");
                    if ui.add(egui::TextEdit::singleline(&mut self.preferences.java).desired_width(ui.available_width())).changed() {
                        self.java_test_request = None;
                        self.java_test_status = None;
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Detect").clicked() {
                            self.start_java_discovery(ui.ctx());
                            self.java_subtab = JavaSubTab::Installations;
                        }
                        if ui.button("Browse").clicked()
                            && let Some(picked) = rfd::FileDialog::new().pick_file() {
                                self.preferences.java = picked.to_string_lossy().into_owned();
                                self.java_test_request = None;
                                self.java_test_status = None;
                            }
                        if ui
                            .add_enabled(self.java_test_request.is_none(), egui::Button::new("Test Settings"))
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
                        ui.add_space(4.0);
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
                    ui.add_space(6.0);
                    ui.checkbox(&mut self.preferences.skip_java_checks, "Skip Java compatibility checks");
                    ui.checkbox(&mut self.preferences.skip_java_wizard, "Skip Java setup prompt on startup");
                    ui.checkbox(&mut self.preferences.autodetect_java, "Auto-detect Java version");
                    ui.checkbox(&mut self.preferences.autodownload_java, "Auto-download Mojang Java");
                });
                ui.add_space(8.0);
                group_box(ui, "Memory", |ui| {
                    let settings = self.preferences.launch_settings();
                    let mut max = settings.max_mb.min(1_048_576);
                    let mut min = settings.min_mb.min(max);
                    let mut permgen = self.preferences.permgen_mb.unwrap_or(128).clamp(32, 4096);
                    egui::Grid::new("mem_grid")
                        .num_columns(2)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Minimum Memory Usage:");
                            ui.horizontal(|ui| {
                                if ui.add(egui::DragValue::new(&mut min).range(128..=max).suffix(" MiB")).changed() {
                                    self.preferences.min_mb = Some(min);
                                    self.java_test_request = None;
                                    self.java_test_status = None;
                                }
                                ui.label("(-Xms)");
                            });
                            ui.end_row();

                            ui.label("Maximum Memory Usage:");
                            ui.horizontal(|ui| {
                                if ui.add(egui::DragValue::new(&mut max).range(min..=1_048_576).suffix(" MiB")).changed() {
                                    self.preferences.max_mb = Some(max);
                                    self.java_test_request = None;
                                    self.java_test_status = None;
                                }
                                ui.label("(-Xmx)");
                            });
                            ui.end_row();

                            ui.label("PermGen Size:");
                            ui.horizontal(|ui| {
                                if ui.add(egui::DragValue::new(&mut permgen).range(32..=4096).suffix(" MiB")).changed() {
                                    self.preferences.permgen_mb = Some(permgen);
                                }
                                ui.label("(-XX:PermSize)");
                            });
                            ui.end_row();
                        });
                    ui.add_space(6.0);
                    ui.checkbox(&mut self.preferences.warn_low_memory, "Warn when there is not enough free memory");
                });
                ui.add_space(8.0);
                group_box(ui, "Java Arguments", |ui| {
                    if ui.add(egui::TextEdit::multiline(&mut self.preferences.jvm_args).desired_rows(3).desired_width(ui.available_width())).changed() {
                        self.java_test_request = None;
                        self.java_test_status = None;
                    }
                });
            }
            JavaSubTab::Installations => self.java_installations(ui),
        }
    }

    fn account_settings(&mut self, ui: &mut Ui) {
        ui.horizontal_top(|ui| {
            // Left accounts table
            ui.vertical(|ui| {
                let table_width = (ui.available_width() - 142.0).max(220.0);
                ui.set_width(table_width);
                let type_x = (table_width * 0.56).max(120.0);
                let status_x = (table_width * 0.76).max(type_x + 56.0);
                let (header_rect, _) = ui.allocate_exact_size(vec2(table_width, 20.0), Sense::hover());
                let header_color = ui.visuals().strong_text_color();
                ui.painter().text(pos2(header_rect.min.x + 6.0, header_rect.center().y), Align2::LEFT_CENTER, "Username", FontId::proportional(13.0), header_color);
                ui.painter().text(pos2(header_rect.min.x + type_x, header_rect.center().y), Align2::LEFT_CENTER, "Type", FontId::proportional(13.0), header_color);
                ui.painter().text(pos2(header_rect.min.x + status_x, header_rect.center().y), Align2::LEFT_CENTER, "Status", FontId::proportional(13.0), header_color);
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("accounts_table")
                    .max_height(260.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (idx, account) in self.accounts.iter().enumerate() {
                            let is_sel = self.selected_account_idx == Some(idx);
                            let is_default = self.preferences.active_account == account.uuid;
                            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
                            if is_sel {
                                ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(0, 120, 212));
                            } else if resp.hovered() {
                                ui.painter().rect_filled(rect, 2.0, ui.visuals().widgets.hovered.bg_fill);
                            }
                            let text_color = if is_sel { Color32::WHITE } else { ui.visuals().text_color() };
                            // Avatar icon
                            if let Some(texture) = self.artwork.glyphs.get("accounts") {
                                let icon_rect = egui::Rect::from_center_size(pos2(rect.min.x + 14.0, rect.center().y), vec2(16.0, 16.0));
                                ui.painter().image(texture.id(), icon_rect, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                            }
                            let name_clip = egui::Rect::from_min_max(
                                pos2(rect.min.x + 28.0, rect.top()),
                                pos2((rect.min.x + type_x - 6.0).max(rect.min.x + 28.0), rect.bottom()),
                            );
                            ui.painter().with_clip_rect(name_clip).text(pos2(rect.min.x + 30.0, rect.center().y), Align2::LEFT_CENTER, &account.username, FontId::proportional(13.0), text_color);
                            ui.painter().with_clip_rect(rect).text(pos2(rect.min.x + type_x, rect.center().y), Align2::LEFT_CENTER, "Offline", FontId::proportional(13.0), text_color);
                            let status = if is_default { "Default ★" } else { "Ready" };
                            ui.painter().with_clip_rect(rect).text(pos2(rect.min.x + status_x, rect.center().y), Align2::LEFT_CENTER, status, FontId::proportional(13.0), text_color);
                            if resp.clicked() {
                                self.selected_account_idx = Some(idx);
                            }
                        }
                    });
                if self.show_offline_account_input {
                    ui.add_space(8.0);
                    group_box(ui, "Add Offline Account", |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Username:");
                            ui.add(egui::TextEdit::singleline(&mut self.offline_name_input).desired_width(140.0));
                            if ui.button("Add").clicked() && !self.offline_name_input.trim().is_empty() {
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
                            if ui.button("Cancel").clicked() {
                                self.show_offline_account_input = false;
                            }
                        });
                    });
                }
            });
            ui.add_space(8.0);
            // Right action buttons column
            ui.vertical(|ui| {
                ui.set_width(130.0);
                if ui.add_sized([128.0, 24.0], egui::Button::new("Add Offline")).clicked() {
                    self.show_offline_account_input = true;
                }
                if ui.add_sized([128.0, 24.0], egui::Button::new("Refresh")).clicked() {
                    self.load_accounts();
                }
                if ui.add_sized([128.0, 24.0], egui::Button::new("Remove")).clicked()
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
                if ui.add_sized([128.0, 24.0], egui::Button::new("Set Default")).clicked()
                    && let Some(idx) = self.selected_account_idx
                        && let Some(acc) = self.accounts.get(idx)
                    {
                        self.set_active_account(acc.uuid.clone());
                    }
                if ui.add_sized([128.0, 24.0], egui::Button::new("No Default")).clicked() {
                    self.set_active_account(String::new());
                }
                if ui.add_sized([128.0, 24.0], egui::Button::new("Move Up")).clicked() {
                    self.move_selected_account(-1);
                }
                if ui.add_sized([128.0, 24.0], egui::Button::new("Move Down")).clicked() {
                    self.move_selected_account(1);
                }
                ui.separator();
                if ui.add_sized([128.0, 24.0], egui::Button::new("Manage Skins")).clicked() {
                    let folder = self.preferences.skins_folder.clone();
                    self.open_configured_folder(&folder, "skins");
                }
            });
        });
    }

    fn services_settings(&mut self, ui: &mut Ui) {
        group_box(ui, "Pastebin Service", |ui| {
            ui.label("Paste Service Type");
            egui::ComboBox::from_id_salt("paste_type")
                .selected_text(&self.preferences.pastebin_service)
                .show_ui(ui, |ui| {
                    for opt in &["mclo.gs", "Pastebin", "Paste.ee", "hastebin", "nullpointer", "paste.gg"] {
                        ui.selectable_value(&mut self.preferences.pastebin_service, (*opt).into(), *opt);
                    }
                });
            ui.add_space(4.0);
            ui.label("Base URL");
            ui.add(egui::TextEdit::singleline(&mut self.preferences.pastebin_base_url).hint_text("Use Default").desired_width(ui.available_width()));
            ui.add_space(4.0);
            ui.label(RichText::new("Note: you probably want to change or clear the Base URL after changing the paste service type.").size(11.0).color(Color32::from_rgb(160, 160, 160)));
        });
        ui.add_space(8.0);
        group_box(ui, "Metadata Server", |ui| {
            ui.label("You can set this to a third-party metadata server to use patched libraries or other hacks.");
            ui.add_space(4.0);
            ui.add(egui::TextEdit::singleline(&mut self.preferences.metadata_server_url).hint_text("Use Default").desired_width(ui.available_width()));
        });
        ui.add_space(8.0);
        group_box(ui, "Assets Server", |ui| {
            ui.label("You can set this to another server if you have problems with downloading assets.");
            ui.add_space(4.0);
            ui.add(egui::TextEdit::singleline(&mut self.preferences.assets_server_url).hint_text("Use Default").desired_width(ui.available_width()));
        });
        ui.add_space(8.0);
        group_box(ui, "Legacy FML Libraries Server", |ui| {
            ui.label("You can set this to another server if you have problems with downloading legacy FML libraries (Minecraft 1.5.2 and earlier).");
            ui.add_space(4.0);
            ui.add(egui::TextEdit::singleline(&mut self.preferences.legacy_fml_libs_url).hint_text("Use Default").desired_width(ui.available_width()));
        });
        ui.add_space(8.0);
        group_box(ui, "User Agent", |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.preferences.user_agent).desired_width(ui.available_width()));
        });
        ui.add_space(8.0);
        group_box(ui, "CurseForge", |ui| {
            ui.label("API Key");
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.flame_key_override)
                    .password(true)
                    .hint_text("Use Default")
                    .desired_width(ui.available_width()),
            );
        });
        ui.add_space(8.0);
        group_box(ui, "Technic", |ui| {
            ui.label("Client ID");
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.technic_client_id)
                    .hint_text("Use Default")
                    .desired_width(ui.available_width()),
            );
            ui.label("Set a client ID to access private data.");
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
        group_box(ui, "Editors", |ui| {
            ui.label("Text Editor");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.preferences.text_editor_path).desired_width((ui.available_width() - 80.0).max(100.0)));
                if ui.button("Browse").clicked()
                    && let Some(picked) = rfd::FileDialog::new().pick_file() {
                        self.preferences.text_editor_path = picked.to_string_lossy().into_owned();
                    }
            });
            ui.label(RichText::new("Used to edit component JSON files.").size(11.0).color(ui.visuals().weak_text_color()));
            ui.add_space(8.0);
            ui.label("MCEdit");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.preferences.mcedit_path).desired_width((ui.available_width() - 140.0).max(100.0)));
                if ui.button("Browse").clicked()
                    && let Some(picked) = rfd::FileDialog::new().pick_file() {
                        self.preferences.mcedit_path = picked.to_string_lossy().into_owned();
                    }
                if ui.button("Check").clicked() {
                    self.flash = check_tool_path("MCEdit", &self.preferences.mcedit_path);
                }
            });
            let _ = ui.hyperlink_to("MCEdit is a World Editor for Minecraft.", "https://www.mcedit.net/");
        });
        ui.add_space(8.0);
        group_box(ui, "Profilers", |ui| {
            ui.label("JProfiler");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.preferences.jprofiler_path).desired_width((ui.available_width() - 140.0).max(100.0)));
                if ui.button("Browse").clicked()
                    && let Some(picked) = rfd::FileDialog::new().pick_file() {
                        self.preferences.jprofiler_path = picked.to_string_lossy().into_owned();
                    }
                if ui.button("Check").clicked() {
                    self.flash = check_tool_path("JProfiler", &self.preferences.jprofiler_path);
                }
            });
            let _ = ui.hyperlink_to("JProfiler is a Java profiler.", "https://www.ej-technologies.com/products/jprofiler/overview.html");
            ui.add_space(8.0);
            ui.label("VisualVM");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.preferences.visualvm_path).desired_width((ui.available_width() - 140.0).max(100.0)));
                if ui.button("Browse").clicked()
                    && let Some(picked) = rfd::FileDialog::new().pick_file() {
                        self.preferences.visualvm_path = picked.to_string_lossy().into_owned();
                    }
                if ui.button("Check").clicked() {
                    self.flash = check_tool_path("VisualVM", &self.preferences.visualvm_path);
                }
            });
            let _ = ui.hyperlink_to("VisualVM is a visual tool integrating commandline JDK tools.", "https://visualvm.github.io/");
        });
    }

    fn proxy_settings(&mut self, ui: &mut Ui) {
        ui.label("This only applies to the launcher. Minecraft does not accept proxy settings.");
        ui.add_space(4.0);
        group_box(ui, "Type", |ui| {
            ui.radio_value(&mut self.preferences.proxy_type, "Use system settings".into(), "Use system settings");
            ui.radio_value(&mut self.preferences.proxy_type, "None".into(), "None");
            ui.radio_value(&mut self.preferences.proxy_type, "SOCKS5".into(), "SOCKS5");
            ui.radio_value(&mut self.preferences.proxy_type, "HTTP".into(), "HTTP");
        });
        ui.add_space(8.0);
        group_box(ui, "Address and Port", |ui| {
            ui.horizontal(|ui| {
                ui.label("Address:");
                ui.add(egui::TextEdit::singleline(&mut self.preferences.proxy_addr).desired_width(180.0));
                ui.label("Port:");
                ui.add(egui::DragValue::new(&mut self.preferences.proxy_port).range(1..=65535));
            });
        });
        ui.add_space(8.0);
        group_box(ui, "Authentication", |ui| {
            ui.horizontal(|ui| {
                ui.label("Username:");
                ui.add(egui::TextEdit::singleline(&mut self.preferences.proxy_user).desired_width(200.0));
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Password:");
                ui.add(egui::TextEdit::singleline(&mut self.preferences.proxy_pass).password(true).desired_width(200.0));
            });
            ui.add_space(4.0);
            ui.label(RichText::new("Passwords are stored in plain text.").size(11.0).color(Color32::from_rgb(220, 180, 80)));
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

fn apply_copy_options(instance: &Instance, form: &CopyForm) -> Result<()> {
    if !form.keep_playtime {
        let cfg_path = instance.path.join("instance.cfg");
        if cfg_path.is_file() {
            let contents = fs::read_to_string(&cfg_path)
                .with_context(|| format!("Reading {}", cfg_path.display()))?;
            let filtered: String = contents
                .split_inclusive('\n')
                .filter(|line| {
                    !line.split_once('=').is_some_and(|(key, _)| {
                        matches!(key.trim(), "totalTimePlayed" | "lastTimePlayed" | "lastLaunchTime")
                    })
                })
                .collect();
            if filtered != contents {
                use std::io::Write;
                let mut staging = tempfile::NamedTempFile::new_in(&instance.path)?;
                staging.write_all(filtered.as_bytes())?;
                staging.as_file().sync_all()?;
                staging.persist(&cfg_path)
                    .with_context(|| format!("Updating {}", cfg_path.display()))?;
            }
        }
    }
    let options = [
        (form.copy_mods, "mods"),
        (form.copy_saves, "saves"),
        (form.copy_respacks, "resourcepacks"),
        (form.copy_shaderpacks, "shaderpacks"),
    ];
    if options.iter().all(|(keep, _)| *keep) {
        return Ok(());
    }
    let game_dir = instance.checked_game_dir()?;
    for (_, folder) in options.into_iter().filter(|(keep, _)| !keep) {
        let target = game_dir.join(folder);
        let meta = match fs::symlink_metadata(&target) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("Checking {}", target.display())),
        };
        ensure!(meta.is_dir(), "Expected a local directory at {}", target.display());
        fs::remove_dir_all(&target)
            .with_context(|| format!("Removing excluded folder {}", target.display()))?;
    }
    Ok(())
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

fn new_instance_group_field(
    ui: &mut Ui,
    group: &mut String,
    instances: &[Instance],
    width: f32,
) -> Response {
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let menu_width = 22.0;
    let mut edit_response: Option<Response> = None;
    let inner_w = (width - 10.0).max(80.0);
    egui::Frame::new()
        .fill(base_bg)
        .stroke(border)
        .corner_radius(3.0)
        .inner_margin(Margin {
            left: 6,
            right: 2,
            top: 2,
            bottom: 2,
        })
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let edit = ui.add(
                    egui::TextEdit::singleline(group)
                        .frame(false)
                        .desired_width((inner_w - menu_width - 2.0).max(40.0))
                        .hint_text("No group"),
                );
                edit_response = Some(edit);

                ui.scope(|ui| {
                    let visuals = ui.visuals_mut();
                    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
                    visuals.widgets.active.bg_stroke = Stroke::NONE;
                    egui::ComboBox::from_id_salt("new_instance_group")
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

fn toolbar_menu(ui: &mut Ui, id: &'static str, button: &Response, contents: impl FnOnce(&mut Ui)) {
    let popup_id = ui.make_persistent_id(id);
    if button.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(popup_id));
    }
    egui::popup_below_widget(
        ui,
        popup_id,
        button,
        egui::PopupCloseBehavior::CloseOnClick,
        contents,
    );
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
        selected,
        arrow,
    )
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
    icon_button_impl(ui, artwork, key, label, size, icon_size, false, DropdownArrow::None)
}

#[allow(clippy::too_many_arguments)]
fn icon_button_impl(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    size: Vec2,
    icon_size: f32,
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
    let mut label_x = rect.left() + 3.0;
    if let Some(icon) = artwork.glyphs.get(key) {
        let icon_x = if label.is_empty() {
            rect.center().x - icon_size / 2.0
        } else {
            label_x
        };
        let icon_rect = egui::Rect::from_min_size(
            pos2(icon_x, rect.center().y - icon_size / 2.0),
            Vec2::splat(icon_size),
        );
        let icon_tint = if ui.is_enabled() {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(70)
        };
        painter.image(
            icon.id(),
            icon_rect,
            egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            icon_tint,
        );
        label_x = icon_rect.right() + 6.0;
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
        let text_color = if ui.is_enabled() {
            visuals.text_color()
        } else {
            Color32::from_white_alpha(70)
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
                let arrow_x = rect.right() - 8.0;
                let arrow_y = rect.center().y;
                let p1 = pos2(arrow_x - 2.5, arrow_y - 1.5);
                let p2 = pos2(arrow_x + 2.5, arrow_y - 1.5);
                let p3 = pos2(arrow_x, arrow_y + 1.5);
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
