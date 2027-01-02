pub(in crate::ui) use std::cmp::Reverse;
pub(in crate::ui) use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
pub(in crate::ui) use std::fs;
pub(in crate::ui) use std::io::{ErrorKind, Read};
pub(in crate::ui) use std::path::{Path, PathBuf};
pub(in crate::ui) use std::process::Command;
pub(in crate::ui) use std::sync::atomic::{AtomicBool, Ordering};
pub(in crate::ui) use std::sync::{Arc, Mutex, mpsc};
pub(in crate::ui) use std::thread;
pub(in crate::ui) use std::time::{Duration, Instant};

pub(in crate::ui) use anyhow::{Context as _, Result, ensure};
pub(in crate::ui) use eframe::egui::{
    self, Align, Align2, Color32, Context, CornerRadius, FontId, Frame, Id, Layout, Margin, Pos2, pos2,
    Response, RichText, Sense, Stroke, TextureHandle, Ui, Vec2, vec2,
};

pub(in crate::ui) use crate::archive_input::ArchiveInput;
pub(in crate::ui) use crate::auth::{self, Account};
use crate::build_config::endpoints;
pub(in crate::ui) use crate::commandline::{self, StartupAction};
pub(in crate::ui) use crate::curseforge::{CurseForgeClient, FlameApiError, FlameResolvedFile};
pub(in crate::ui) use crate::instances::{GameWindow, Instance, PreparedFlamePack, Store};
pub(in crate::ui) use crate::local_peer::LocalPeer;
#[cfg(target_os = "macos")]
pub(in crate::ui) use crate::macos_menu::NativeMenu;
pub(in crate::ui) use crate::minecraft::{self, GameProcessState, LaunchCommands, LaunchSettings, LaunchTarget, Version};
pub(in crate::ui) use crate::shortcut;
pub(in crate::ui) use crate::system::progress::TaskProgress;

mod appearance_preview;
mod artwork;
mod atl_browser;
mod atl_install;
mod browser_ui;
mod custom_commands;
mod custom_icons;
mod update_dialog;
mod about_credits;
mod dialogs;
mod flame_browser;
mod flame_install;
mod ftb_app;
mod ftb_browser;
mod ftb_legacy;
#[cfg(test)]
mod helper_tests;
mod icon_picker;
mod icon_theme;
mod instance_editor;
mod instance_icons;
mod instance_java;
mod java_discovery;
mod managed_pack;
mod editor_windows;
mod message_box;
mod modpack_browser;
mod modpack_install;
mod msa_login_dialog;
mod new_instance_dialog;
mod pack_export;
mod preferences;
mod legacy_preferences;
mod instance_path_warning;
mod accessibility;
#[cfg(target_os = "macos")]
pub(crate) mod folder_access;
mod profile_setup_dialog;
pub(crate) mod profile_migration;
mod progress_dialog;
mod project_item;
mod resource_browser;
mod resource_import;
pub(super) mod rich_text;
mod screenshot;
mod settings_dialog;
mod setup_wizard;
#[cfg(test)]
mod shell_tests;
mod shortcut_dialog;
mod skin_dialog;
mod skin_preview;
mod state;
mod localization;
mod technic_browser;
mod theme;
mod widgets;

pub(in crate::ui) use artwork::*;
pub(in crate::ui) use atl_browser::{AtlBrowser, AtlBrowserEvent};
pub(in crate::ui) use atl_install::AtlReviewEvent;
pub(in crate::ui) use custom_icons::IconLibrary;
pub(in crate::ui) use dialogs::*;
pub(in crate::ui) use flame_browser::{FlameBrowser, FlameBrowserEvent};
pub(in crate::ui) use ftb_app::{FtbAppBrowser, FtbAppEvent};
pub(in crate::ui) use ftb_browser::{FtbBrowser, FtbBrowserEvent};
pub(in crate::ui) use ftb_legacy::{LegacyFtbBrowser, LegacyFtbBrowserEvent};
pub(in crate::ui) use icon_picker::{IconEntry, IconPicker, IconPickerAction};
pub(in crate::ui) use icon_theme::IconTheme;
pub(in crate::ui) use instance_editor::*;
pub(in crate::ui) use java_discovery::{DiscoveryResult, JavaDiscovery};
pub(in crate::ui) use java_discovery::ManagedJavaInstall;
pub(in crate::ui) use managed_pack::{ManagedPackEditor, ManagedPackEvent};
pub(in crate::ui) use message_box::*;
pub(in crate::ui) use modpack_browser::{BrowserEvent, ModpackBrowser};
pub(in crate::ui) use modpack_browser::{Request, spawn_request};
pub(in crate::ui) use modpack_install::{PackInstall, PreparedArchive};
pub(in crate::ui) use new_instance_dialog::*;
pub(in crate::ui) use pack_export::PackExportForm;
pub(in crate::ui) use preferences::*;
pub(in crate::ui) use progress_dialog::{ProgressDialogUiState, show_progress_dialog};
pub(crate) use project_item::ProjectItem;
pub(in crate::ui) use settings_dialog::*;
use setup_wizard::{SetupWizardState, WizardOutcome};
pub(in crate::ui) use shortcut_dialog::{ShortcutDestination, ShortcutDialogAction, ShortcutDraft, ShortcutRequest};
pub(in crate::ui) use skin_dialog::*;
pub(in crate::ui) use state::*;
use localization::{tr, tr_args};
pub(in crate::ui) use technic_browser::{TechnicBrowser, TechnicBrowserEvent};
pub(in crate::ui) use widgets::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::ui) enum MemoryPressureKind {
    #[cfg(any(test, not(target_os = "macos")))]
    LowFreeMemory {
        allocated_mib: u32,
        free_mib: u64,
        total_mib: u64,
    },
    #[cfg(any(test, target_os = "macos"))]
    MacWarning,
    #[cfg(any(test, target_os = "macos"))]
    MacCritical,
}

impl MemoryPressureKind {
    fn diagnostic(&self) -> String {
        match self {
            #[cfg(any(test, not(target_os = "macos")))]
            Self::LowFreeMemory { allocated_mib, free_mib, total_mib } => format!(
                "[WARN] Low free memory. Maximum allocated: {allocated_mib} MiB. Free: {free_mib} MiB out of {total_mib} MiB total."
            ),
            #[cfg(any(test, target_os = "macos"))]
            Self::MacWarning | Self::MacCritical => "[WARN] The system is under high memory pressure.".into(),
        }
    }

    fn prompt(&self) -> (&'static str, &'static str, String) {
        match self {
            #[cfg(any(test, not(target_os = "macos")))]
            Self::LowFreeMemory { allocated_mib, free_mib, total_mib } => (
                "low-free-memory", "Low free memory",
                format!(
                    "There might not be enough free RAM to launch this instance with the current memory settings.\n\n\
                     Maximum allocated: {allocated_mib} MiB\n\
                     Free: {free_mib} MiB (out of {total_mib} MiB total)\n\n\
                     Launch anyway? This may cause slowdowns in the game and your system."
                ),
            ),
            #[cfg(any(test, target_os = "macos"))]
            Self::MacWarning => (
                "high-memory-pressure", "High memory pressure",
                "The system is under increased memory pressure.\n\
                 This may lead to lag or slowdowns.\n\
                 If possible, close other applications before continuing.\n\nLaunch anyway?".into(),
            ),
            #[cfg(any(test, target_os = "macos"))]
            Self::MacCritical => (
                "high-memory-pressure", "High memory pressure",
                "Your system is under critical memory pressure.\n\
                 This may lead to severe slowdowns, crashes or system instability.\n\
                 It is recommended to close other applications or restart your system.\n\nLaunch anyway?".into(),
            ),
        }
    }
}

#[cfg(any(test, target_os = "macos"))]
fn macos_memory_pressure(value: &str) -> Option<MemoryPressureKind> {
    match value.trim().parse::<u32>().ok()? {
        2 => Some(MemoryPressureKind::MacWarning),
        4 => Some(MemoryPressureKind::MacCritical),
        _ => None,
    }
}

#[cfg(all(target_os = "macos", not(test)))]
fn launch_memory_pressure(_allocated_mib: u32) -> Option<MemoryPressureKind> {
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.memorystatus_vm_pressure_level"])
        .output().ok()?;
    output.status.success().then_some(())?;
    macos_memory_pressure(std::str::from_utf8(&output.stdout).ok()?)
}

#[cfg(any(test, not(target_os = "macos")))]
fn launch_memory_pressure(allocated_mib: u32) -> Option<MemoryPressureKind> {
    check_memory_pressure(allocated_mib, available_memory_mib(), total_memory_mib())
}

#[cfg(any(test, not(target_os = "macos")))]
pub(in crate::ui) fn check_memory_pressure(
    allocated_mib: u32,
    available_mib: Option<u64>,
    total_mib: Option<u64>,
) -> Option<MemoryPressureKind> {
    let free_mib = available_mib.filter(|&avail| avail > 0)?;
    if f64::from(allocated_mib) * 0.7 > free_mib as f64 {
        Some(MemoryPressureKind::LowFreeMemory {
            allocated_mib,
            free_mib,
            total_mib: total_mib.unwrap_or(0),
        })
    } else {
        None
    }
}

#[derive(Clone)]
pub(super) struct PendingLaunch {
    instance: Instance,
    resolved: ResolvedLaunchAccount,
    settings: LaunchSettings,
    close_after_launch: bool,
    quit_after_game_stop: bool,
    show_console_on_launch: bool,
    show_console_on_error: bool,
    auto_close_console: bool,
    record_game_time: bool,
    warn_low_memory: bool,
}

fn request_launch_permission(
    tx: &mpsc::Sender<Event>,
    ctx: &Context,
    cancelled: &AtomicBool,
    event: impl FnOnce(mpsc::Sender<bool>) -> Event,
) -> Result<bool> {
    let (reply, response) = mpsc::channel();
    tx.send(event(reply)).map_err(|_| anyhow::anyhow!("Launcher closed"))?;
    ctx.request_repaint_of(egui::ViewportId::ROOT);
    while !cancelled.load(Ordering::Acquire) {
        match response.recv_timeout(Duration::from_millis(50)) {
            Ok(allowed) => return Ok(allowed && !cancelled.load(Ordering::Acquire)),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(false)
}

#[derive(Clone, Debug)]
struct ActiveLaunchSession {
    instance_id: String,
    worker_instance_id: String,
    instance_uuid: Option<uuid::Uuid>,
    account_key: Option<String>,
    started_at: Option<Instant>,
    close_after_launch: bool,
    quit_after_game_stop: bool,
    show_console_on_launch: bool,
    show_console_on_error: bool,
    auto_close_console: bool,
    record_game_time: bool,
}

struct RunningLaunch {
    session: ActiveLaunchSession,
    cancelled: Arc<AtomicBool>,
    restart: Option<Instance>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GameWindowState {
    Visible,
    HiddenAfterLaunch,
    ClosedByUser,
    Closing,
}

impl GameWindowState {
    fn is_hidden(self) -> bool {
        matches!(self, Self::HiddenAfterLaunch | Self::ClosedByUser)
    }
}

const BUG_REPORT_LINK: (&str, &str) = (
    "PRISM_BUG_TRACKER_URL", "https://github.com/PrismLauncher/PrismLauncher/issues",
);
const COMMUNITY_LINKS: [(&str, &str, &str, &str); 3] = [
    ("PRISM_MATRIX_URL", "https://matrix.to/#/#prismlauncher:matrix.org", "matrix", "Matrix Space"),
    ("PRISM_DISCORD_URL", "https://discord.gg/ArX2nafFz2", "discord", "Discord Guild"),
    ("PRISM_SUBREDDIT_URL", "https://www.reddit.com/r/PrismLauncher", "reddit-alien", "Subreddit"),
];

const TOOLBAR_POP_DURATION_SECS: f32 = 0.19;
const TOOLBAR_SETTLE_DURATION_SECS: f32 = 0.22;

struct InstanceDrag(String);

fn grid_move(
    rows: &[&[usize]],
    current: Option<usize>,
    preferred_column: &mut Option<usize>,
    key: egui::Key,
) -> Option<usize> {
    use egui::Key;
    let Some((row, column)) = current.and_then(|current| rows.iter().enumerate().find_map(|(row, entries)| {
        entries.iter().position(|index| *index == current).map(|column| (row, column))
    })) else {
        *preferred_column = None;
        return rows.first().and_then(|row| row.first()).copied();
    };
    if matches!(key, Key::ArrowUp | Key::ArrowDown) {
        let next = row.checked_add_signed(if key == Key::ArrowUp { -1 } else { 1 })?;
        let entries = rows.get(next)?;
        let preferred = *preferred_column.get_or_insert(column);
        return entries.get(preferred.min(entries.len() - 1)).copied();
    }
    let (row, column) = match key {
        Key::Home => (row, 0),
        Key::End => (row, rows[row].len() - 1),
        Key::ArrowLeft if column > 0 => (row, column - 1),
        Key::ArrowLeft if row > 0 => (row - 1, rows[row - 1].len() - 1),
        Key::ArrowRight if column + 1 < rows[row].len() => (row, column + 1),
        Key::ArrowRight if row + 1 < rows.len() => (row + 1, 0),
        _ => return None,
    };
    *preferred_column = Some(column);
    rows[row].get(column).copied()
}

#[derive(Clone, Copy, Debug)]
struct ToolbarDropTarget {
    area: ToolbarArea,
    anchor: Option<(DockToolbar, bool)>,
    preview_rect: egui::Rect,
}

#[derive(Clone, Copy, Debug)]
struct ToolbarPreviewIcon {
    texture: egui::TextureId,
    label: &'static str,
}

#[derive(Clone, Debug)]
struct ToolbarDragState {
    toolbar: DockToolbar,
    grip_pos: Pos2,
    pointer_pos: Pos2,
    original_area: ToolbarArea,
    started_at: Instant,
    last_frame_at: Instant,
    animated_preview: Option<egui::Rect>,
    preview_opacity: f32,
    icons: Vec<ToolbarPreviewIcon>,
}

#[derive(Clone, Debug)]
struct ToolbarSettleState {
    toolbar: DockToolbar,
    from_rect: egui::Rect,
    lift: f32,
    icons: Vec<ToolbarPreviewIcon>,
    started_at: Instant,
}

struct ListingWorker {
    loaded: mpsc::Sender<u64>,
    changes: mpsc::Receiver<u64>,
}

impl ListingWorker {
    const INTERVAL: Duration = Duration::from_millis(1250);

    fn start(store: Store, ctx: Context, mut known: Option<u64>, mut next: Instant) -> Self {
        let (loaded, updates) = mpsc::channel();
        let (notify, changes) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut poll = store.listing_poller();
            loop {
                // Reloads update the comparison stamp without moving the deadline.
                match updates.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(stamp) => {
                        known = Some(stamp);
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                next = Instant::now() + Self::INTERVAL;
                if let Ok(stamp) = poll()
                    && known.replace(stamp) != Some(stamp)
                {
                    if notify.send(stamp).is_err() {
                        return;
                    }
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            }
        });
        Self { loaded, changes }
    }
}

pub struct Launcher {
    store: Store,
    local_peer: Option<LocalPeer>,
    artwork: Artwork,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    screenshot_clipboard: Option<arboard::Clipboard>,
    theme_registry: theme::ThemeRegistry,
    active_theme: theme::ResolvedTheme,
    konami: theme::rainbow::Konami,
    #[cfg(target_os = "macos")]
    native_menu: Option<NativeMenu>,
    #[cfg(windows)]
    windows_alt_menu: std::cell::OnceCell<Option<crate::system::windows_alt_menu::AltMenuListener>>,
    #[cfg(target_os = "linux")]
    file_drag: crate::system::linux_file_drag::FileDrag,
    #[cfg(not(target_os = "macos"))]
    menu_alt_held: bool,
    #[cfg(not(target_os = "macos"))]
    temporary_menu_bar: bool,
    instances: Vec<Instance>,
    instance_groups: std::cell::OnceCell<Arc<BTreeMap<String, Vec<usize>>>>,
    accounts: Vec<Account>,
    pub(in crate::ui) account_states: HashMap<String, AccountRuntimeState>,
    pub(in crate::ui) account_refresh: AccountRefreshScheduler,
    collapsed: HashSet<String>,
    group_icons: HashMap<String, String>,
    selected: Option<String>,
    selected_duration_hours: bool,
    instance_uuids: HashMap<String, uuid::Uuid>,
    instance_listing_stamp: Option<u64>,
    first_listing_deadline: Option<Instant>,
    listing_worker: Option<ListingWorker>,
    grid_preferred_column: Option<usize>,
    grid_focus_scroll: Option<String>,
    preferences: Preferences,
    localization: localization::LanguageManager,
    versions: Vec<Version>,
    versions_loading: bool,
    world_join_support: HashMap<String, Request<bool>>,
    modpack_install: Option<PackInstall>,
    queued_imports: VecDeque<ArchiveInput>,
    setup_wizard: Option<SetupWizardState>,
    standalone_exit: Option<Arc<std::sync::atomic::AtomicI32>>,
    game_window_state: GameWindowState,
    pending_startup_launch: Option<commandline::LaunchIntent>,
    pending_instance_editor: Option<String>,
    version_error: Option<String>,
    dialog: Option<Dialog>,
    native_editors: std::collections::BTreeMap<uuid::Uuid, editor_windows::EditorWindow>,
    rendering_editor: Option<uuid::Uuid>,
    editor_restore: Option<Dialog>,
    editor_modal_owner: Option<uuid::Uuid>,
    editor_error_owner: Option<uuid::Uuid>,
    inline_rename: Option<InlineRename>,
    flash: String,
    error: Option<String>,
    error_title: Option<String>,
    error_icon: MessageBoxIcon,
    error_state: MessageBoxState,
    log: VecDeque<String>,
    log_revision: u64,
    log_sink: LogSink,
    instance_consoles: HashMap<String, InstanceConsole>,
    launcher_cancel: Option<Arc<AtomicBool>>,
    active_launch: Option<ActiveLaunchSession>,
    running_launches: HashMap<String, RunningLaunch>,
    launch_recipes: HashMap<String, PendingLaunch>,
    waiting_restarts: VecDeque<(Instance, Option<PendingLaunch>)>,
    #[cfg(all(windows, not(test)))]
    background_efficiency: crate::system::efficiency::BackgroundEfficiency,
    pub(in crate::ui) active_progress: Option<ProgressDialogUiState>,
    pub(in crate::ui) active_launch_progress_instance: Option<String>,
    pub(in crate::ui) active_download_all_instance: Option<String>,
    instance_downloads: HashSet<String>,
    instance_badges: HashMap<String, TileBadge>,
    selected_editor: Option<String>,
    managed_pack: Option<ManagedPackEditor>,
    resource_browser: Option<resource_browser::ResourceBrowserModal>,
    resource_update_dialog: Option<resource_browser::ResourceUpdateDialog>,
    log_instance: Option<String>,
    editor_search: String,
    editor_selected_component: Option<usize>,
    editor_selected_item: Option<PathBuf>,
    editor_log_wrap_lines: bool,
    editor_log_color_lines: bool,
    editor_log_search: String,
    editor_log_scroll_to_match: bool,
    editor_log_scroll_to_bottom: bool,
    editor_log_focus_search: bool,
    editor_show_mod_downloader: bool,
    editor_selected_log_file: Option<String>,
    editor_cached_other_log: Option<CachedLog>,
    editor_other_log_wrap_lines: bool,
    editor_other_log_color_lines: bool,
    editor_other_log_search: String,
    editor_other_log_scroll_to_match: bool,
    editor_other_log_scroll_to_bottom: bool,
    editor_other_log_focus_search: bool,
    editor_other_log_confirm_delete_all: Option<(Vec<(PathBuf, String)>, MessageBoxState)>,
    editor_other_log_confirm_delete_one: Option<(PathBuf, MessageBoxState)>,
    log_upload_in_flight: bool,
    restart_queued: Option<Instance>,
    edit_return: Option<(String, EditPage)>,
    editor_page_state: EditInstanceState,
    pub(in crate::ui) editor_tab_caches: EditorTabCaches,
    last_instance_dirty: Option<Instant>,
    minecraft_subtab: MinecraftSubTab,
    java_subtab: JavaSubTab,
    selected_additional_inst_dir: Option<usize>,
    selected_env_var_idx: Option<usize>,
    selected_world_tool_idx: Option<usize>,
    settings_initial_pastebin: Option<String>,
    selected_account_idx: Option<usize>,
    offline_name_input: String,
    focus_offline_name: bool,
    offline_name_allow_invalid: bool,
    show_offline_account_input: bool,
    pub(in crate::ui) msa_login: Option<msa_login_dialog::MsaLoginDialog>,
    pub(in crate::ui) launch_refresh_wait: Option<PendingRefreshLaunch>,
    pub(in crate::ui) pending_reauth_launch: Option<(Instance, Option<LaunchTarget>, String)>,
    pending_account_launch: Option<Box<dialogs::AccountLaunchRequest>>,
    java_test_request: Option<u64>,
    pub(in crate::ui) pending_settings_modal: Option<SettingsMessageModal>,
    java_discovery: JavaDiscovery,
    managed_java_install: ManagedJavaInstall,
    settings_backup: Option<Preferences>,
    startup_warnings: VecDeque<MessageBoxSpec>,
    gamescope: bool,
    #[cfg(target_os = "macos")]
    pub(crate) folder_access: folder_access::FolderAccess,
    #[cfg(target_os = "macos")]
    mac_open_events: Option<crate::system::macos_open::MacOpenEvents>,
    new_instance_draft: Option<Box<NewForm>>,
    news_articles: Vec<crate::news::NewsItem>,
    news_failed: bool,
    news_loading: bool,
    news_checked: bool,
    toolbar_drag: Option<ToolbarDragState>,
    toolbar_settle: Option<ToolbarSettleState>,
    last_toolbar_rects: [Option<egui::Rect>; 3],
    updater: update_dialog::LauncherUpdater,
    request_id: u64,
    tx: mpsc::Sender<Event>,
    root_event_sender: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
}

impl Launcher {
    pub(crate) fn new_native(ctx: &Context, store: Store) -> Self {
        let launcher = Self::new_with_context(ctx, store);
        #[cfg(target_os = "macos")]
        let launcher = Self {
            native_menu: NativeMenu::new(ctx).ok(),
            ..launcher
        };
        launcher
    }

    fn apply_startup_theme(ctx: &Context, theme_registry: &theme::ThemeRegistry) -> theme::ResolvedTheme {
        let initial_os_dark = ctx
            .system_theme()
            .map_or_else(|| ctx.style().visuals.dark_mode, |t| t == egui::Theme::Dark);
        let initial_theme = theme_registry.resolve("system", initial_os_dark);
        ctx.all_styles_mut(|style| {
            initial_theme.apply_to_egui_visuals(&mut style.visuals);
            Self::apply_layout_style(&initial_theme, style);
        });
        initial_theme.store_in_ctx(ctx);
        initial_theme
    }

    pub(crate) fn new_with_context(ctx: &Context, store: Store) -> Self {
        let (tx, rx) = mpsc::channel();
        let theme_registry = theme::ThemeRegistry::default();
        let initial_theme = Self::apply_startup_theme(ctx, &theme_registry);
        let gamescope = std::env::var("XDG_CURRENT_DESKTOP").as_deref() == Ok("gamescope");
        if gamescope {
            ctx.all_styles_mut(|style| style.interaction.tooltip_delay = f32::INFINITY);
        }
        let has_saved_prefs = Preferences::file_path(&store.root).exists();
        let (preferences, preferences_error) = match Preferences::read(&store.root) {
            Ok(preferences) => (preferences, None),
            Err(error) => (Preferences::default(), Some(error)),
        };
        let mut launcher = Self {
            preferences,
            localization: localization::LanguageManager::default(),
            local_peer: None,
            artwork: Artwork::new(ctx),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            screenshot_clipboard: None,
            theme_registry,
            active_theme: initial_theme,
            konami: theme::rainbow::Konami::default(),
            #[cfg(target_os = "macos")]
            native_menu: None,
            #[cfg(windows)]
            windows_alt_menu: std::cell::OnceCell::new(),
            #[cfg(target_os = "linux")]
            file_drag: Default::default(),
            #[cfg(not(target_os = "macos"))]
            menu_alt_held: false,
            #[cfg(not(target_os = "macos"))]
            temporary_menu_bar: false,
            instances: Vec::new(),
            instance_groups: Default::default(),
            accounts: Vec::new(),
            account_states: HashMap::new(),
            account_refresh: AccountRefreshScheduler::default(),
            collapsed: HashSet::new(),
            group_icons: HashMap::new(),
            selected: None,
            selected_duration_hours: false,
            instance_uuids: HashMap::new(),
            instance_listing_stamp: None,
            first_listing_deadline: None,
            listing_worker: None,
            grid_preferred_column: None,
            grid_focus_scroll: None,
            versions: Vec::new(),
            versions_loading: false,
            world_join_support: HashMap::new(),
            modpack_install: None,
            queued_imports: VecDeque::new(),
            setup_wizard: None,
            standalone_exit: None,
            game_window_state: GameWindowState::Visible,
            pending_startup_launch: None,
            pending_instance_editor: None,
            version_error: None,
            dialog: None,
            native_editors: Default::default(),
            rendering_editor: None,
            editor_restore: None,
            editor_modal_owner: None,
            editor_error_owner: None,
            inline_rename: None,
            flash: String::new(),
            error: None,
            error_title: None,
            error_icon: MessageBoxIcon::Critical,
            error_state: MessageBoxState::default(),
            log: VecDeque::new(),
            log_revision: 0,
            log_sink: LogSink::default(),
            instance_consoles: HashMap::new(),
            launcher_cancel: None,
            active_launch: None,
            running_launches: HashMap::new(),
            launch_recipes: HashMap::new(),
            waiting_restarts: VecDeque::new(),
            #[cfg(all(windows, not(test)))]
            background_efficiency: Default::default(),
            active_progress: None,
            active_launch_progress_instance: None,
            active_download_all_instance: None,
            instance_downloads: HashSet::new(),
            instance_badges: HashMap::new(),
            selected_editor: None,
            managed_pack: None,
            resource_browser: None,
            resource_update_dialog: None,
            log_instance: None,
            editor_search: String::new(),
            editor_selected_component: None,
            editor_selected_item: None,
            editor_log_wrap_lines: true,
            editor_log_color_lines: true,
            editor_log_search: String::new(),
            editor_log_scroll_to_match: false,
            editor_log_scroll_to_bottom: false,
            editor_log_focus_search: false,
            editor_show_mod_downloader: false,
            editor_selected_log_file: None,
            editor_cached_other_log: None,
            editor_other_log_wrap_lines: true,
            editor_other_log_color_lines: true,
            editor_other_log_search: String::new(),
            editor_other_log_scroll_to_match: false,
            editor_other_log_scroll_to_bottom: false,
            editor_other_log_focus_search: false,
            editor_other_log_confirm_delete_all: None,
            editor_other_log_confirm_delete_one: None,
            log_upload_in_flight: false,
            restart_queued: None,
            edit_return: None,
            editor_page_state: EditInstanceState::default(),
            editor_tab_caches: EditorTabCaches::default(),
            last_instance_dirty: None,
            minecraft_subtab: MinecraftSubTab::General,
            java_subtab: JavaSubTab::General,
            selected_additional_inst_dir: None,
            selected_env_var_idx: None,
            selected_world_tool_idx: None,
            settings_initial_pastebin: None,
            selected_account_idx: None,
            offline_name_input: String::new(),
            focus_offline_name: false,
            offline_name_allow_invalid: false,
            show_offline_account_input: false,
            msa_login: None,
            launch_refresh_wait: None,
            pending_reauth_launch: None,
            pending_account_launch: None,
            java_test_request: None,
            pending_settings_modal: None,
            java_discovery: JavaDiscovery::default(),
            managed_java_install: ManagedJavaInstall::default(),
            settings_backup: None,
            startup_warnings: VecDeque::new(),
            gamescope,
            #[cfg(target_os = "macos")]
            folder_access: folder_access::FolderAccess::default(),
            #[cfg(target_os = "macos")]
            mac_open_events: None,
            new_instance_draft: None,
            news_articles: Vec::new(),
            news_failed: false,
            news_loading: false,
            news_checked: false,
            toolbar_drag: None,
            toolbar_settle: None,
            last_toolbar_rects: [None; 3],
            updater: update_dialog::LauncherUpdater::new(&store.root),
            request_id: 0,
            store,
            root_event_sender: tx.clone(),
            tx,
            rx,
        };
        if let Some(error) = preferences_error {
            launcher.show_error(error);
        } else {
            launcher.preferences.normalize_appearance();
        }
        let displayed_instances = launcher.configured_folder(&launcher.preferences.instances_folder, "instances");
        if !displayed_instances.canonicalize().is_ok_and(|path| path == launcher.store.instances_dir()) {
            let path = launcher.store.instances_dir();
            let display = path.strip_prefix(&launcher.store.root).unwrap_or(path);
            launcher.preferences.instances_folder = crate::instances::components::strip_windows_verbatim(display.to_path_buf())
                .to_string_lossy().into_owned();
        }
        launcher.reload_theme_registry();
        let automatic_language = !has_saved_prefs || launcher.preferences.language.trim().is_empty();
        launcher.localization.initialize(&launcher.store.root, &mut launcher.preferences.language, automatic_language);
        launcher.apply_icons_folder();
        if !cfg!(test)
            || launcher.preferences.http_config() != crate::system::http::HttpConfig::default()
        {
            launcher.apply_http_config();
        }
        launcher.selected_duration_hours = launcher.preferences.durations_in_hours;
        launcher.selected = (!launcher.preferences.last_instance.is_empty())
            .then(|| launcher.preferences.last_instance.clone());
        launcher.reload();
        launcher.load_accounts();
        launcher.account_refresh.enqueue_startup(
            &launcher.accounts,
            &launcher.preferences.active_account,
            &launcher.account_states,
            Self::now_unix_secs(),
            Instant::now(),
        );
        launcher.apply_theme(ctx);
        launcher
    }

    fn configure_fonts(ctx: &Context, console_font: &str) {
        let id = egui::Id::new("configured_console_font");
        if ctx.data(|data| data.get_temp::<String>(id)).as_deref() == Some(console_font) {
            return;
        }
        let mut defs = egui::FontDefinitions::default();
        for &(name, ref data) in load_system_cjk_fonts() {
            defs.font_data.insert(
                name.to_owned(),
                Arc::new(egui::FontData::from_static(data)),
            );
            if let Some(family) = defs.families.get_mut(&egui::FontFamily::Proportional) {
                family.push(name.to_owned());
            }
            if let Some(family) = defs.families.get_mut(&egui::FontFamily::Monospace) {
                family.push(name.to_owned());
            }
        }
        appearance_preview::add_language_fonts(&mut defs);
        #[cfg(windows)]
        add_windows_ui_fonts(&mut defs);
        #[cfg(target_os = "linux")]
        appearance_preview::add_linux_page_fonts(&mut defs);
        appearance_preview::add_console_font(&mut defs, console_font);
        ctx.data_mut(|data| data.insert_temp(id, console_font.to_owned()));
        ctx.set_fonts(defs);
    }

    fn apply_layout_style(resolved: &theme::ResolvedTheme, style: &mut egui::Style) {
        use theme::stylesheet::WidgetState;
        let radius = match resolved.widget_style.as_str() {
            "windows" => CornerRadius::same(1),
            "windowsvista" => CornerRadius::same(2),
            _ => CornerRadius::same(4),
        };
        for (state, visual) in [
            (WidgetState::default(), &mut style.visuals.widgets.inactive),
            (WidgetState::HOVER, &mut style.visuals.widgets.hovered),
            (WidgetState::HOVER.with(WidgetState::PRESSED, true), &mut style.visuals.widgets.active),
            (WidgetState::OPEN, &mut style.visuals.widgets.open),
        ] {
            visual.corner_radius = resolved.button_style(state).radius.unwrap_or(radius);
        }
        let defaults = egui::Spacing::default();
        let button = resolved.button_style(WidgetState::default());
        style.spacing.button_padding = button.padding.unwrap_or(defaults.button_padding);
        style.spacing.interact_size = button.minimum.map_or(defaults.interact_size, |minimum| defaults.interact_size.max(minimum));
        style.spacing.item_spacing = vec2(7.0, 5.0);
        if let Some(spacing) = resolved.widget(&["QWidget", "QDialog"], None, WidgetState::default()).spacing {
            style.spacing.item_spacing = vec2(spacing, spacing);
        }
    }

    fn reload_theme_registry(&mut self) {
        let themes_dir = self.store.root.join("themes");
        self.theme_registry.reload(Some(&themes_dir));
        let icons_dir = self.store.root.join("iconthemes");
        self.artwork.reload_icon_registry(Some(&icons_dir));
    }

    fn prism_highlight_colors(visuals: &egui::Visuals) -> (Color32, Color32) {
        (visuals.selection.bg_fill, visuals.selection.stroke.color)
    }

    /// Returns `(selection_bg, selection_fg, checkbox_fill)` for the Edit Instance pages.
    pub(in crate::ui) fn editor_accent_colors(&self, _visuals: &egui::Visuals) -> (Color32, Color32, Color32) {
        let (bg, fg) = self.active_theme.highlight_colors();
        let checkbox_fill = if self.active_theme.uses_windows11_controls()
            && cfg!(target_os = "windows")
            && self.active_theme.color_scheme == theme::ThemeColorScheme::Dark
        {
            Color32::from_rgb(76, 194, 255)
        } else {
            bg
        };
        (bg, fg, checkbox_fill)
    }

    fn prism_base_colors(visuals: &egui::Visuals) -> (Color32, Color32) {
        (visuals.extreme_bg_color, visuals.faint_bg_color)
    }

    fn is_os_adaptive_theme(id: &str) -> bool {
        matches!(id, "system" | "windows11" | "fusion" | "macos" | "breeze")
    }

    fn theme_pref_for_id(id: &str, color_scheme: theme::ThemeColorScheme) -> Theme {
        if Self::is_os_adaptive_theme(id) {
            Theme::System
        } else if color_scheme == theme::ThemeColorScheme::Dark {
            Theme::Dark
        } else {
            Theme::Light
        }
    }

    fn os_dark_mode(&self, ctx: &Context) -> bool {
        ctx.system_theme().map_or_else(
            || match self.preferences.theme {
                Theme::Dark => true,
                Theme::Light => false,
                Theme::System => ctx.style().visuals.dark_mode,
            },
            |theme| theme == egui::Theme::Dark,
        )
    }

    fn apply_theme(&mut self, ctx: &Context) {
        Self::configure_fonts(ctx, &self.preferences.console_font);
        let os_dark = self.os_dark_mode(ctx);
        let resolved = self.theme_registry.resolve(&self.preferences.theme_name, os_dark);
        let adaptive = Self::is_os_adaptive_theme(&resolved.id);

        if adaptive {
            let dark_variant = self.theme_registry.resolve(&resolved.id, true);
            let light_variant = self.theme_registry.resolve(&resolved.id, false);
            ctx.style_mut_of(egui::Theme::Dark, |style| {
                dark_variant.apply_to_egui_visuals(&mut style.visuals);
                Self::apply_layout_style(&dark_variant, style);
            });
            ctx.style_mut_of(egui::Theme::Light, |style| {
                light_variant.apply_to_egui_visuals(&mut style.visuals);
                Self::apply_layout_style(&light_variant, style);
            });
        } else {
            ctx.all_styles_mut(|style| {
                resolved.apply_to_egui_visuals(&mut style.visuals);
                Self::apply_layout_style(&resolved, style);
            });
        }

        let (theme_pref, window_theme) = if adaptive && (ctx.system_theme().is_some() || self.preferences.theme == Theme::System) {
            (
                egui::ThemePreference::System,
                egui::SystemTheme::SystemDefault,
            )
        } else if resolved.color_scheme == theme::ThemeColorScheme::Dark {
            (egui::ThemePreference::Dark, egui::SystemTheme::Dark)
        } else {
            (egui::ThemePreference::Light, egui::SystemTheme::Light)
        };

        ctx.set_theme(theme_pref);
        self.sync_native_window_themes(ctx, window_theme);
        resolved.store_in_ctx(ctx);
        self.active_theme = resolved;
        self.artwork.set_icon_theme(ctx, &self.preferences.icon_theme);
    }

    fn sync_os_adaptive_theme(&mut self, ctx: &Context) {
        if !Self::is_os_adaptive_theme(&self.active_theme.id) {
            return;
        }
        let current_dark = self.os_dark_mode(ctx);
        let active_dark = self.active_theme.color_scheme == theme::ThemeColorScheme::Dark;
        if current_dark != active_dark {
            self.apply_theme(ctx);
        }
    }

    fn sync_native_window_themes(&self, ctx: &Context, window_theme: egui::SystemTheme) {
        let id = Id::new("native-window-theme-state");
        let mut viewports = ctx.input(|input| input.raw.viewports.keys().copied().collect::<HashSet<_>>());
        viewports.insert(egui::ViewportId::ROOT);
        let previous = ctx.data(|data| data.get_temp::<(egui::SystemTheme, HashSet<egui::ViewportId>)>(id));
        for viewport in &viewports {
            if previous.as_ref().is_none_or(|(theme, shown)| *theme != window_theme || !shown.contains(viewport)) {
                ctx.send_viewport_cmd_to(*viewport, egui::ViewportCommand::SetTheme(window_theme));
            }
        }
        ctx.data_mut(|data| data.insert_temp(id, (window_theme, viewports)));
    }

    fn egui_monitor_pixels(ctx: &Context) -> Option<(u32, u32)> {
        let monitor_size = ctx.input(|input| input.viewport().monitor_size)?;
        let pixels_per_point = ctx.pixels_per_point();
        if !monitor_size.x.is_finite()
            || !monitor_size.y.is_finite()
            || !pixels_per_point.is_finite()
            || monitor_size.x <= 0.0
            || monitor_size.y <= 0.0
            || pixels_per_point <= 0.0
        {
            return None;
        }
        let width = (monitor_size.x * pixels_per_point).round();
        let height = (monitor_size.y * pixels_per_point).round();
        if width < 1.0 || height < 1.0 || width > u32::MAX as f32 || height > u32::MAX as f32 {
            return None;
        }
        Some((width as u32, height as u32))
    }

    fn selected_instance(&self) -> Option<&Instance> {
        let selected = self.selected.as_deref()?;
        self.instances.iter().find(|instance| instance.id == selected)
    }

    fn select(&mut self, id: String) {
        if self.selected.as_ref() != Some(&id) {
            self.selected = Some(id.clone());
            // Qt formats the instance status on selection. The total in the
            // other status field is independent and updates on preference save.
            self.selected_duration_hours = self.settings_backup.as_ref()
                .unwrap_or(&self.preferences).durations_in_hours;
            if self
                .inline_rename
                .as_ref()
                .is_some_and(|rename| rename.instance_id != id)
            {
                self.inline_rename = None;
            }
            if !self.any_launch_active()
                && self.modpack_install.is_none()
                && self.active_progress.is_none()
                && !self
                    .resource_browser
                    .as_ref()
                    .is_some_and(|b| b.downloading)
                && !self
                    .resource_update_dialog
                    .as_ref()
                    .is_some_and(|u| u.applying)
            {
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
        self.error_title = None;
        self.error_icon = MessageBoxIcon::Critical;
        self.error_state = MessageBoxState::default();
        self.error = Some(format!("{error:#}"));
    }

    pub(in crate::ui) fn show_error_box(
        &mut self,
        title: impl Into<String>,
        icon: MessageBoxIcon,
        message: impl Into<String>,
    ) {
        self.error_title = Some(title.into());
        self.error_icon = icon;
        self.error_state = MessageBoxState::default();
        self.error = Some(message.into());
    }

    pub(in crate::ui) fn clear_error(&mut self) -> bool {
        if self.error.take().is_some() {
            self.error_title = None;
            self.error_icon = MessageBoxIcon::Critical;
            self.error_state = MessageBoxState::default();
            true
        } else {
            false
        }
    }

    pub(in crate::ui) fn open_message_box(
        &mut self,
        spec: MessageBoxSpec,
        continuation: MessageContinuation,
    ) {
        self.dialog = Some(Dialog::Message(Box::new(QueuedMessageDialog {
            spec,
            state: MessageBoxState::default(),
            continuation,
        })));
    }

    fn request_delete_instance(&mut self, instance: Instance) {
        if self.instance_downloads.contains(&instance.id) {
            self.flash = "This instance is still downloading files.".into();
            return;
        }
        if self.is_instance_running(&instance) {
            let spec = MessageBoxSpec::warning(
                "cannot-delete-running-instance",
                "Cannot Delete Running Instance",
                "The selected instance is currently running and cannot be deleted. Please stop the instance before attempting to delete it.",
            )
            .with_buttons([MessageButton::ok()])
            .with_default("ok");
            self.open_message_box(spec, MessageContinuation::None);
        } else {
            let count = self.store.registered_shortcut_count(&instance);
            let shortcuts = match count {
                0 => String::new(),
                1 => " and its registered shortcut".to_owned(),
                _ => format!(" and its {count} registered shortcuts"),
            };
            let trash_name = if cfg!(windows) { "Recycle Bin" } else { "Trash" };
            let linked_warning = match self.linked_source_warning(&instance) {
                Ok(warning) => warning,
                Err(error) => { self.show_error(error); return; }
            };
            let spec = MessageBoxSpec::warning(
                "delete-instance",
                "Confirm Deletion",
                format!(
                    "You are about to delete \"{}\"{shortcuts}.\nThe instance will be sent to your {trash_name} if possible. If this fails the instance will be permanently deleted!{linked_warning}\n\nAre you sure?",
                    instance.name
                ),
            )
            .with_buttons([
                MessageButton::yes(),
                MessageButton::no(),
                MessageButton::custom("permanent", "Delete Permanently…", MessageButtonRole::Destructive),
            ])
            .with_default("no");
            self.open_message_box(spec, MessageContinuation::DeleteInstance(instance));
        }
    }

    fn save_preferences(&mut self) {
        self.last_instance_dirty = None;
        if let Err(error) = self.preferences.write(&self.store.root) {
            self.show_error(error.context("Saving launcher settings"));
        }
        self.apply_http_config();
    }

    fn apply_http_config(&self) {
        crate::system::http::configure(self.preferences.http_config());
    }

    fn apply_icons_folder(&mut self) {
        let folder = self.configured_folder(&self.preferences.icons_folder, "icons");
        if self.artwork.icons_folder.as_ref() != Some(&folder) {
            self.artwork.icons_folder = Some(folder);
            self.artwork.clear_custom_cache();
        }
    }

    fn reload(&mut self) {
        // The full load captures a listing stamp. Count that scan toward the
        // first poll interval, including time spent loading a large library.
        let started = Instant::now();
        self.artwork.clear_custom_cache();
        self.world_join_support.clear();
        let sorting = &self.settings_backup.as_ref().unwrap_or(&self.preferences).instance_sorting;
        let sort_by_playtime = sorting == "By total time played";
        match self.store.list_instances(sorting == "By last launched") {
            Ok(crate::instances::InstanceListing {
                mut instances,
                instance_uuids,
                collapsed_groups: collapsed,
                group_icons: icons,
                stamp,
            }) => {
                let mut current_ids = HashMap::new();
                for (index, instance) in instances.iter().enumerate() {
                    if let Some(uuid) = instance_uuids.get(&instance.id) {
                        current_ids.entry(*uuid).and_modify(|entry| *entry = None).or_insert(Some(index));
                    }
                }
                let mut moves = Vec::new();
                let visible_ids: HashSet<_> = instances.iter().map(|instance| instance.id.clone()).collect();
                for (prior_id, uuid) in &self.instance_uuids {
                    if visible_ids.contains(prior_id) {
                        continue;
                    }
                    if let Some(Some(index)) = current_ids.get(uuid)
                        && !self.instance_uuids.contains_key(&instances[*index].id)
                    {
                        moves.push((prior_id.clone(), *index, *uuid));
                    }
                }
                for launch in self.active_launch.iter().chain(self.running_launches.values().map(|entry| &entry.session)) {
                    if !visible_ids.contains(&launch.instance_id)
                    && !moves.iter().any(|(id, ..)| id == &launch.instance_id)
                    && let Some(uuid) = launch.instance_uuid
                    && let Some(Some(index)) = current_ids.get(&uuid)
                    {
                        moves.push((launch.instance_id.clone(), *index, uuid));
                    }
                }

                let mut new_selection = None;
                let mut persist = false;
                for (previous, index, uuid) in moves {
                    let moved = &mut instances[index];
                    match self.store.move_external_group_membership(&previous, moved, uuid) {
                        Ok(Some(group)) => moved.group = group,
                        Ok(None) => {}
                        Err(error) => log::warn!(target: "launcher::instances", "Could not update the group for {}: {error:#}", moved.name),
                    }
                    if self.selected.as_deref() == Some(previous.as_str()) {
                        new_selection = Some(moved.id.clone());
                    }
                    persist |= self.rebind_instance_folder(&previous, moved);
                }

                let previous_uuids = std::mem::replace(&mut self.instance_uuids, instance_uuids);
                let identities = &self.instance_uuids;
                let replaced = |id: &str| previous_uuids.get(id)
                    .is_some_and(|uuid| identities.get(id) != Some(uuid));
                let editor_replaced = matches!(&self.dialog, Some(Dialog::Edit(instance, ..)) if replaced(&instance.id));
                if self.edit_return.as_ref().is_some_and(|(id, _)| replaced(id)) {
                    self.edit_return = None;
                }
                let selected_replaced = self.selected.as_ref().is_some_and(|id| replaced(id));
                self.instance_badges.retain(|id, _| visible_ids.contains(id) && !replaced(id));
                self.instance_consoles.retain(|id, _| visible_ids.contains(id) && !replaced(id));
                if editor_replaced {
                    self.dialog = None;
                    self.clear_editor_state();
                }
                if sort_by_playtime {
                    instances.sort_by_key(|instance| Reverse(instance.total_time_played));
                }
                self.instances = instances;
                self.instance_groups.take();
                self.collapsed = collapsed;
                self.group_icons = icons;
                self.instance_listing_stamp = Some(stamp);
                if let Some(worker) = &self.listing_worker {
                    let _ = worker.loaded.send(stamp);
                } else {
                    self.first_listing_deadline = Some(started + ListingWorker::INTERVAL);
                }
                if let Some(id) = new_selection {
                    self.select(id);
                } else if self.selected.is_some() && (selected_replaced || self.selected_instance().is_none()) {
                    self.selected = None;
                    self.inline_rename = None;
                    self.preferences.last_instance.clear();
                    if let Some(backup) = &mut self.settings_backup {
                        backup.last_instance.clear();
                    }
                    self.last_instance_dirty = Some(Instant::now());
                }
                if persist {
                    self.save_instance_folder_preferences();
                }
            }
            Err(error) => self.show_error(error),
        }
    }

    fn rebind_instance_folder(&mut self, old: &str, new: &Instance) -> bool {
        self.rebind_native_editors(old, new);
        let update_preferences = |preferences: &mut Preferences| {
            let renamed_last = preferences.last_instance == old;
            if renamed_last {
                preferences.last_instance.clone_from(&new.id);
            }
            let commands = preferences.applied_instance_commands.remove(old);
            let moved_commands = commands.is_some();
            if let Some(commands) = commands {
                preferences.applied_instance_commands.insert(new.id.clone(), commands);
            }
            renamed_last || moved_commands
        };
        let mut persist = update_preferences(&mut self.preferences);
        if let Some(backup) = &mut self.settings_backup {
            persist |= update_preferences(backup);
        }
        if let Some(badge) = self.instance_badges.remove(old) {
            self.instance_badges.insert(new.id.clone(), badge);
        }
        if let Some(console) = self.instance_consoles.remove(old) {
            self.instance_consoles.insert(new.id.clone(), console);
        }
        for id in [
            &mut self.log_instance,
            &mut self.selected_editor,
            &mut self.active_launch_progress_instance,
            &mut self.pending_instance_editor,
        ] {
            if id.as_deref() == Some(old) {
                *id = Some(new.id.clone());
            }
        }
        if let Some((id, _)) = &mut self.edit_return && id == old {
            id.clone_from(&new.id);
        }
        if let Some(launch) = &mut self.active_launch && launch.instance_id == old {
            launch.instance_id.clone_from(&new.id);
            if launch.started_at.is_some() {
                self.instance_badges.insert(new.id.clone(), TileBadge::Running);
            }
        }
        for running in self.running_launches.values_mut() {
            if running.session.instance_id == old {
                running.session.instance_id.clone_from(&new.id);
                self.instance_badges.insert(new.id.clone(), TileBadge::Running);
            }
            if let Some(instance) = &mut running.restart && instance.id == old {
                instance.clone_from(new);
            }
        }
        for (instance, _) in &mut self.waiting_restarts {
            if instance.id == old {
                instance.clone_from(new);
            }
        }
        if let Some(instance) = &mut self.restart_queued && instance.id == old {
            instance.clone_from(new);
        }
        if let Some(wait) = &mut self.launch_refresh_wait && wait.instance.id == old {
            wait.instance.clone_from(new);
        }
        if let Some(Dialog::Edit(instance, ..)) = &mut self.dialog && instance.id == old {
            instance.clone_from(new);
            self.editor_page_state.settings_page.instance_moved(old, new);
            self.editor_page_state.servers_page.instance_moved(old, new);
            self.resource_browser = None;
            self.resource_update_dialog = None;
        }
        persist
    }

    fn current_launch_id(&self, worker_id: String) -> String {
        if let Some(launch) = &self.active_launch && launch.worker_instance_id == worker_id {
            launch.instance_id.clone()
        } else {
            self.running_launches.get(&worker_id)
                .map(|entry| entry.session.instance_id.clone()).unwrap_or(worker_id)
        }
    }

    fn save_instance_folder_preferences(&mut self) {
        if let Some(backup) = &self.settings_backup {
            if let Err(error) = backup.write(&self.store.root) {
                self.show_error(error.context("Saving the renamed instance folder"));
            }
        } else {
            self.save_preferences();
        }
    }

    fn launch_matches_profile(&self, id: &str) -> bool {
        self.launch_session(id)
            .and_then(|launch| launch.instance_uuid)
            .is_none_or(|uuid| self.instance_uuids.get(id) == Some(&uuid))
    }

    fn launch_is_preparing(&self, worker_id: &str) -> bool {
        self.active_launch.as_ref().is_some_and(|launch| {
            launch.worker_instance_id == worker_id && launch.started_at.is_none()
        }) && self.launcher_cancel.as_ref().is_some_and(|flag| !flag.load(Ordering::Acquire))
    }

    fn launch_session(&self, id: &str) -> Option<&ActiveLaunchSession> {
        self.active_launch.as_ref().filter(|session| session.instance_id == id)
            .or_else(|| self.running_launches.values().find(|entry| entry.session.instance_id == id).map(|entry| &entry.session))
    }

    fn any_launch_active(&self) -> bool {
        self.launcher_cancel.is_some() || self.active_launch.is_some() || !self.running_launches.is_empty()
    }

    fn launch_preparation_active(&self) -> bool {
        self.active_launch.as_ref().map_or(self.launcher_cancel.is_some(), |launch| launch.started_at.is_none())
            || self.launch_refresh_wait.is_some()
    }

    fn launch_cancel_for(&self, id: &str) -> Option<&Arc<AtomicBool>> {
        if self.active_launch.as_ref().is_some_and(|session| session.instance_id == id) {
            self.launcher_cancel.as_ref()
        } else {
            self.running_launches.values().find(|entry| entry.session.instance_id == id).map(|entry| &entry.cancelled)
        }
    }

    fn preserve_running_launch(&mut self) {
        if self.active_launch.as_ref().is_some_and(|session| session.started_at.is_some())
            && let Some(session) = self.active_launch.take()
            && let Some(cancelled) = self.launcher_cancel.take()
        {
            self.running_launches.insert(session.worker_instance_id.clone(), RunningLaunch {
                session, cancelled, restart: self.restart_queued.take(),
            });
        }
    }

    fn restart_requested(&self, id: &str) -> bool {
        self.restart_queued.as_ref().is_some_and(|instance| instance.id == id)
            || self.running_launches.values().any(|entry| entry.restart.as_ref().is_some_and(|instance| instance.id == id))
            || self.waiting_restarts.iter().any(|(instance, _)| instance.id == id)
    }

    fn request_instance_restart(&mut self, instance: Instance) {
        if self.restart_requested(&instance.id) { return; }
        if self.active_launch.as_ref().is_some_and(|session| session.instance_id == instance.id) {
            self.restart_queued = Some(instance.clone());
        } else if let Some(entry) = self.running_launches.values_mut().find(|entry| entry.session.instance_id == instance.id) {
            entry.restart = Some(instance.clone());
        } else {
            return;
        }
        if let Some(cancelled) = self.launch_cancel_for(&instance.id) {
            cancelled.store(true, Ordering::Relaxed);
            self.flash = format!("Restarting {}…", instance.name);
        }
    }

    fn request_next_restart(&mut self, ctx: &Context) {
        if self.launch_preparation_active() || self.updater.download.is_some() || self.updater.exiting {
            return;
        }
        let editor_only = matches!(&self.dialog, Some(Dialog::Edit(instance, ..))
            if self.waiting_restarts.front().is_some_and(|(next, _)| next.id == instance.id))
            && self.active_progress.is_none() && self.modpack_install.is_none() && self.error.is_none() && self.msa_login.is_none();
        if self.shell_busy() && !editor_only {
            return;
        }
        if let Some((instance, recipe)) = self.waiting_restarts.pop_front() {
            if self.game_window_state.is_hidden() {
                self.reveal_main_window(ctx);
            }
            match recipe {
                Some(mut pending) => {
                    let current = match self.store.refresh_for_launch(&instance) {
                        Ok(current) => current,
                        Err(error) => { self.show_error(error.context("Restart instance")); return; }
                    };
                    if let ResolvedLaunchAccount::Stored { uuid, offline_name } = pending.resolved {
                        let mode = if pending.settings.cache_only || offline_name.is_some() {
                            LaunchSessionMode::Offline(offline_name)
                        } else {
                            LaunchSessionMode::Normal
                        };
                        self.launch_with_mode(ctx, current, pending.settings.target.take(), Some(&uuid), mode);
                    } else {
                        pending.instance = current;
                        self.spawn_prepared_launch(ctx, pending);
                    }
                }
                None => self.launch(ctx, instance),
            }
        }
    }

    fn world_join_capability(&mut self, ui: &Ui, instance: &Instance) -> (bool, bool) {
        let request = self.world_join_support.entry(instance.id.clone()).or_default();
        if matches!(request, Request::Idle) && !ui.is_sizing_pass() {
            let root = self.store.root.clone();
            let instance = instance.clone();
            *request = spawn_request(ui.ctx(), &self.tx, move |id| {
                let result = minecraft::supports_world_join(&root, &instance);
                Event::WorldJoinSupport(instance.id, id, result)
            });
        }
        (request.ready() == Some(&true), matches!(request, Request::Loading(_)))
    }

    fn load_accounts(&mut self) {
        match auth::load_account_store(&self.store.root) {
            Ok(auth::AccountStore { entries: mut accounts, active, legacy }) => {
                if legacy {
                    accounts.sort_by_key(|account| {
                        self.preferences.account_order.iter().position(|key| account.matches_key(key)).unwrap_or(usize::MAX)
                    });
                }
                let legacy_active = legacy.then(|| self.preferences.active_account.clone());
                let selected_default = legacy_active.as_ref().or(active.as_ref());
                self.preferences.active_account = selected_default
                    .and_then(|key| accounts.iter().find(|account| account.matches_key(key)))
                    .map(|account| account.account_key().to_owned())
                    .unwrap_or_default();
                self.preferences.account_order = accounts.iter()
                    .map(|account| account.account_key().to_owned()).collect();
                if let Some(backup) = &mut self.settings_backup {
                    backup.active_account.clone_from(&self.preferences.active_account);
                    backup.account_order.clone_from(&self.preferences.account_order);
                }
                let selected_key = self
                    .selected_account_idx
                    .and_then(|idx| self.accounts.get(idx))
                    .map(|selected| selected.account_key().to_owned());
                self.selected_account_idx = selected_key
                    .as_deref()
                    .and_then(|key| accounts.iter().position(|account| account.matches_key(key)));
                self.accounts = accounts;
                self.account_states.retain(|key, _| {
                    self.accounts.iter().any(|account| account.account_key() == key)
                });
                for account in &self.accounts {
                    self.account_states
                        .entry(account.account_key().to_owned())
                        .or_insert_with(|| AccountRuntimeState {
                            state: if account.account_type == auth::AccountType::Offline {
                                auth::AccountState::Online
                            } else {
                                auth::AccountState::Unchecked
                            },
                            error: None,
                            network_error: false,
                            server_unavailable: false,
                            validity: account.validity,
                            in_use: false,
                        });
                }
                if legacy {
                    self.save_account_preferences();
                }
            }
            Err(error) => self.show_error(error),
        }
    }

    pub(in crate::ui) fn account_runtime_state(&self, account: &Account) -> auth::AccountState {
        if account.account_type == auth::AccountType::Offline {
            auth::AccountState::Online
        } else {
            self.account_states
                .get(account.account_key())
                .map_or(auth::AccountState::Unchecked, |state| state.state)
        }
    }

    pub(in crate::ui) fn account_in_use(&self, account: &Account) -> bool {
        self.account_states
            .get(account.account_key())
            .is_some_and(|state| state.in_use)
    }

    fn has_minecraft_owner(&self) -> bool {
        self.accounts.iter().any(|account| {
            account.owns_minecraft() && !self.account_runtime_state(account).is_warning()
        })
    }

    // A local account is sufficient on its own. Microsoft accounts still go through preflight.
    fn has_launch_account(&self) -> bool {
        self.accounts.iter().any(|account| {
            account.account_type == auth::AccountType::Offline || account.owns_minecraft()
        })
    }

    fn can_choose_launch_account(&self, account: &Account) -> bool {
        account.account_type == auth::AccountType::Offline
            || (account.owns_minecraft() && !self.account_runtime_state(account).is_warning())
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
            self.preferences.account_order = self
                .accounts
                .iter()
                .map(|account| account.account_key().to_owned())
                .collect();
            self.save_account_preferences();
        }
    }

    fn save_account_preferences(&mut self) {
        let result = auth::save_account_selection(
            &self.store.root,
            &self.preferences.active_account,
            &self.preferences.account_order,
        );
        if let Err(error) = result {
            self.show_error(error.context("Saving the account order and default"));
            return;
        }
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
        if self.editor_page_state.settings_page.java_downloader_open {
            self.managed_java_install.close();
        }
        self.selected_editor = None;
        self.managed_pack = None;
        self.resource_browser = None;
        self.resource_update_dialog = None;
        self.editor_page_state.resource_page.reset_view();
        self.editor_search.clear();
        self.editor_selected_component = None;
        self.editor_selected_item = None;
        self.editor_show_mod_downloader = false;
        self.editor_selected_log_file = None;
        self.editor_cached_other_log = None;
        self.editor_log_scroll_to_match = false;
        self.editor_log_scroll_to_bottom = false;
        self.editor_log_focus_search = false;
        self.editor_other_log_search.clear();
        self.editor_other_log_scroll_to_match = false;
        self.editor_other_log_scroll_to_bottom = false;
        self.editor_other_log_focus_search = false;
        self.editor_other_log_confirm_delete_all = None;
        self.editor_other_log_confirm_delete_one = None;
        self.editor_page_state = EditInstanceState::default();
    }

    pub(super) fn resume_after_settings(&mut self, ctx: &Context) {
        if let Some(request) = self.pending_account_launch.take() {
            self.continue_account_launch(ctx, *request);
            if self.dialog.is_some() {
                return;
            }
        }
        self.resume_new_instance();
        self.resume_edit_instance();
    }

    fn resume_edit_instance(&mut self) {
        if self.rendering_editor.is_some() {
            self.edit_return = None;
            return;
        }
        let Some((id, page)) = self.edit_return.take() else {
            return;
        };
        if let Some(instance) = self.instances.iter().find(|inst| inst.id == id).cloned() {
            self.selected_editor = Some(instance.id.clone());
            self.managed_pack = ManagedPackEditor::open(&instance).ok().flatten();
            let notes = NotesDraft::load(&self.store, &instance);
            self.dialog = Some(Dialog::Edit(instance, page, notes));
        }
    }

    fn clear_settings_ui_state(&mut self) {
        self.show_offline_account_input = false;
        self.offline_name_input.clear();
        self.offline_name_allow_invalid = false;
        self.selected_additional_inst_dir = None;
        self.selected_env_var_idx = None;
        self.selected_world_tool_idx = None;
        self.settings_initial_pastebin = None;
        self.java_test_request = None;
        self.pending_settings_modal = None;
        self.java_discovery = JavaDiscovery::default();
        self.managed_java_install.close();
    }

    fn restore_settings_backup(&mut self, ctx: &Context) {
        if let Some(backup) = self.settings_backup.take() {
            self.preferences = backup;
            self.apply_theme(ctx);
            self.apply_http_config();
        }
        self.clear_settings_ui_state();
    }

    fn resume_new_instance(&mut self) {
        if let Some(mut form) = self.new_instance_draft.take() {
            form.flame = self
                .curseforge_client()
                .map(FlameBrowser::new)
                .map_err(|error| format!("{error:#}"));
            self.dialog = Some(Dialog::New(form));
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
        if form.mod_loader == ModLoaderChoice::None {
            form.chosen_build = None;
        }
        form.loader_version.clear();
        form.loader_highlight_cleared = false;
        self.request_loader_versions(ctx, form);
    }

    fn request_loader_versions(&mut self, ctx: &Context, form: &mut NewForm) {
        form.available_loaders.clear();
        form.loader_error = None;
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

    fn ask_to_kill_instance(&mut self, instance_id: Option<String>) {
        let spec = MessageBoxSpec::question(
            "kill-minecraft",
            "Kill Minecraft?",
            "This can cause the instance to get corrupted and should only be used if Minecraft is frozen for some reason",
        )
        .with_buttons([MessageButton::yes(), MessageButton::no()])
        .with_default("yes");
        self.open_message_box(spec, MessageContinuation::KillMinecraft(instance_id));
    }

    fn is_instance_running(&self, instance: &Instance) -> bool {
        self.launch_session(&instance.id).is_some()
    }

    fn launch_offline(&mut self, ctx: &Context, instance: Instance) {
        self.launch_with_mode(ctx, instance, None, None, LaunchSessionMode::Offline(None));
    }

    fn launch_demo(&mut self, instance: Instance, target: Option<LaunchTarget>) {
        if !self.has_launch_account() && minecraft::supports_demo(&instance.version) {
            self.prompt_for_accounts(instance, target, LaunchSessionMode::Demo(String::new()));
            return;
        }
        self.choose_demo_name(instance, target);
    }

    fn prompt_for_accounts(&mut self, instance: Instance, target: Option<LaunchTarget>, mode: LaunchSessionMode) {
        let spec = MessageBoxSpec::information(
            "no-accounts", "No Accounts",
            "Would you like to open the account manager to add an offline or Microsoft account?",
        )
        .with_buttons([MessageButton::yes(), MessageButton::no()])
        .with_default("yes");
        self.open_message_box(spec, MessageContinuation::NoAccounts(Box::new(
            dialogs::AccountLaunchRequest { instance, target, mode },
        )));
    }

    fn continue_account_launch(&mut self, ctx: &Context, request: dialogs::AccountLaunchRequest) {
        let dialogs::AccountLaunchRequest { instance, target, mode } = request;
        if matches!(mode, LaunchSessionMode::Demo(_)) {
            self.choose_demo_name(instance, target);
        } else if self.has_launch_account() {
            self.launch_with_mode(ctx, instance, target, None, mode);
        } else if self.accounts.iter().any(|a| a.matches_key(&self.preferences.active_account)) {
            self.offer_no_entitlement_demo(instance, target);
        } else {
            self.offer_launch_demo(instance, target);
        }
    }

    fn choose_demo_name(&mut self, instance: Instance, target: Option<LaunchTarget>) {
        if !self.launch_preparation_active() && !self.is_instance_running(&instance)
            && minecraft::supports_demo(&instance.version) {
            self.dialog = Some(Dialog::Demo(instance, DemoNameDraft {
                target,
                name: self.offline_player_name(None).to_owned(),
                allow_invalid: false, focus: true,
            }));
        }
    }

    fn offer_launch_demo(&mut self, instance: Instance, target: Option<LaunchTarget>) {
        if minecraft::supports_demo(&instance.version) {
            let spec = MessageBoxSpec::warning(
                "launch-without-account",
                "Play demo?",
                "No account was selected for launch. Do you want to play the demo?",
            )
            .with_buttons([
                MessageButton { label: "Play Demo".into(), ..MessageButton::yes() },
                MessageButton::cancel(),
            ])
            .with_default("cancel");
            self.open_message_box(spec, MessageContinuation::OfferDemoLaunch(instance, target));
        } else {
            self.resume_edit_instance();
        }
    }

    pub(super) fn launch_with_target(
        &mut self,
        ctx: &Context,
        instance: Instance,
        target: Option<LaunchTarget>,
        profile: Option<&str>,
    ) {
        self.launch_with_mode(ctx, instance, target, profile, LaunchSessionMode::Normal);
    }

    fn resolve_launch_account(
        &self,
        profile: Option<&str>,
        mode: LaunchSessionMode,
    ) -> Result<Option<ResolvedLaunchAccount>> {
        if let LaunchSessionMode::Demo(name) = mode {
            return Ok(Some(ResolvedLaunchAccount::Temporary {
                session: Box::new(auth::demo_session(&name)),
                demo: true,
            }));
        }
        let account = self.accounts.iter()
            .find(|account| account.matches_key(profile.unwrap_or(&self.preferences.active_account)))
            .or_else(|| profile.filter(|name| !name.is_empty())
                .and_then(|name| self.accounts.iter().find(|account| account.username == name)));
        if let Some(profile) = profile
            && account.is_none()
        {
            anyhow::bail!("Account {profile} was not found.");
        }
        if let LaunchSessionMode::Offline(Some(raw_name)) = mode {
            if raw_name.chars().any(char::is_control) {
                anyhow::bail!("Offline player name contains invalid control characters.");
            }
            let trimmed = raw_name.trim();
            if !trimmed.is_empty() {
                if let Some(account) = account.filter(|a| a.account_type == auth::AccountType::Msa) {
                    return Ok(Some(ResolvedLaunchAccount::Stored {
                        uuid: account.account_key().to_owned(),
                        offline_name: Some(trimmed.to_owned()),
                    }));
                }
                return Ok(Some(ResolvedLaunchAccount::Temporary {
                    session: Box::new(auth::offline_session(trimmed)),
                    demo: false,
                }));
            }
        }
        Ok(account.map(|account| ResolvedLaunchAccount::Stored {
            uuid: account.account_key().to_owned(),
            offline_name: None,
        }))
    }

    pub(super) fn confirm_kill_minecraft(&mut self, instance_id: Option<&str>) {
        let instance_id = instance_id.map(str::to_owned);
        if self.restart_queued.as_ref().is_some_and(|instance| instance_id.as_deref() == Some(&instance.id)) {
            self.restart_queued = None;
        }
        for entry in self.running_launches.values_mut() {
            if instance_id.as_deref() == Some(entry.session.instance_id.as_str()) {
                entry.restart = None;
            }
        }
        self.waiting_restarts.retain(|(instance, _)| instance_id.as_deref() != Some(&instance.id));
        if self.active_launch_progress_instance.as_deref() == instance_id.as_deref()
            && self.active_launch_progress_instance.is_some()
            && let Some(state) = &self.active_progress
        {
            state.progress.abort();
            self.flash = "Stopping Minecraft…".into();
        } else if let Some(cancelled) = instance_id.as_deref().and_then(|id| self.launch_cancel_for(id))
            .or_else(|| self.active_launch.is_none().then_some(self.launcher_cancel.as_ref()).flatten().filter(|_| instance_id.is_none()))
        {
            cancelled.store(true, Ordering::Relaxed);
            self.flash = "Stopping Minecraft…".into();
        }
    }

    pub(super) fn perform_instance_folder_rename(&mut self, instance: &Instance, target_id: &str) {
        let warning = match self.linked_source_warning(instance) {
            Ok(warning) => warning,
            Err(error) => { self.show_error(error); return; }
        };
        if !warning.is_empty() {
            let spec = MessageBoxSpec::warning(
                "rename-linked-instance",
                "Rename Linked Instance Folder",
                format!("Renaming the folder will change its filesystem path.{warning}\n\nContinue?"),
            ).with_buttons([MessageButton::yes(), MessageButton::no()]).with_default("no");
            self.open_message_box(spec, MessageContinuation::RenameLinkedInstanceFolder {
                instance: instance.clone(), target_id: target_id.to_owned(),
            });
            return;
        }
        self.rename_instance_folder_confirmed(instance, target_id);
    }

    fn linked_source_warning(&self, instance: &Instance) -> Result<String> {
        let dependents = self.store.linked_dependents(&instance.id)?;
        Ok(if dependents.is_empty() {
            String::new()
        } else {
            format!("\n\nThis will break symbolic links in the following instances\n{}", dependents.join("\n"))
        })
    }

    pub(super) fn rename_instance_folder_confirmed(&mut self, instance: &Instance, target_id: &str) {
        match self.store.rename_instance_folder(instance, target_id) {
            Ok(renamed) => {
                if self.rebind_instance_folder(&instance.id, &renamed) {
                    self.save_instance_folder_preferences();
                }
                self.reload();
                self.select(renamed.id);
            }
            Err(error) => {
                self.reload();
                self.select(instance.id.clone());
                self.show_error(error);
            }
        }
    }

    fn launch_with_mode(
        &mut self,
        ctx: &Context,
        instance: Instance,
        target: Option<LaunchTarget>,
        profile: Option<&str>,
        mode: LaunchSessionMode,
    ) {
        if self.is_instance_running(&instance) {
            self.open_instance_editor(ctx, instance, true);
            return;
        }
        if self.instance_downloads.contains(&instance.id) {
            self.flash = "This instance is still downloading files.".into();
            return;
        }
        if self.launch_preparation_active()
            || self.updater.download.is_some()
            || self.updater.exiting || !self.save_edit_page_settings()
        {
            return;
        }
        if !self.flush_native_editor(&instance.id) {
            return;
        }
        let instance = match self.store.refresh_for_launch(&instance) {
            Ok(current) => current,
            Err(error) => {
                self.show_error(error.context(format!("Could not launch {}. Check the instance's Version page", instance.name)));
                return;
            }
        };
        let instance_overrides = match instance.launch_overrides() {
            Ok(overrides) => overrides,
            Err(error) => {
                self.show_error(error);
                return;
            }
        };
        let effective_profile = profile.or_else(|| {
            instance_overrides.account_id.as_deref().filter(|key| {
                self.accounts.iter().any(|account| account.matches_key(key))
            })
        });
        if profile.is_none()
            && matches!(mode, LaunchSessionMode::Normal | LaunchSessionMode::Offline(None))
            && !self.has_launch_account()
        {
            self.prompt_for_accounts(instance, target, mode);
            return;
        }
        let resolved = match self.resolve_launch_account(effective_profile, mode.clone()) {
            Ok(Some(resolved)) => resolved,
            Ok(None) => {
                if let Some(first) = self.accounts.iter().find(|account| self.can_choose_launch_account(account)) {
                    if self.shell_busy() {
                        self.show_error_box(
                            "No Default Account",
                            MessageBoxIcon::Information,
                            "No default account is selected for launch. Select a default account in Settings → Accounts before launching Minecraft.",
                        );
                    } else {
                        self.dialog = Some(Dialog::ChooseLaunchAccount(Box::new(dialogs::LaunchAccountDraft {
                            instance, target, mode, selected: Some(first.account_key().to_owned()), make_default: false,
                        })));
                    }
                    return;
                }
                self.offer_launch_demo(instance, target);
                return;
            }
            Err(error) => {
                self.show_error(error);
                return;
            }
        };
        if let ResolvedLaunchAccount::Stored { uuid: ref key, .. } = resolved
            && !self.check_msa_launch_preflight(ctx, &instance, target.clone(), key, &mode)
        {
            return;
        }
        let root = self.store.root.clone();
        let preferences = self.settings_backup.as_ref().unwrap_or(&self.preferences);
        let mut settings = preferences.launch_settings();
        let profiler_key = match instance.profiler() {
            Ok(key) => key,
            Err(error) => {
                self.show_error(error.context("Read instance profiler"));
                return;
            }
        };
        match preferences.configured_profiler(&profiler_key) {
            Ok(profiler) => settings.profiler = profiler,
            Err(error) => {
                self.show_error(error.context("Configure instance profiler"));
                return;
            }
        }
        if preferences.autodetect_java || preferences.autodownload_java {
            settings.java_search_root = Some(preferences.java_managed_directory(&root));
        }
        let overrides = instance_overrides;
        settings.apply_java_overrides(&overrides);
        if let Some(online_fixes) = overrides.online_fixes {
            settings.online_fixes = online_fixes;
        }
        if let Some(ref native_libs) = overrides.native_libs {
            settings.native_glfw = native_libs
                .glfw
                .as_deref()
                .map(str::trim)
                .map(PathBuf::from);
            settings.native_openal = native_libs
                .openal
                .as_deref()
                .map(str::trim)
                .map(PathBuf::from);
            settings.native_sdl = native_libs
                .sdl
                .as_deref()
                .map(str::trim)
                .map(PathBuf::from);
        }
        if let Some(perf) = overrides.performance {
            settings.enable_feral_gamemode = perf.enable_feral_gamemode;
            settings.enable_mangohud = perf.enable_mangohud;
            settings.use_discrete_gpu = perf.use_discrete_gpu;
            settings.use_zink = perf.use_zink;
        }
        let close_after_launch = overrides
            .close_after_launch
            .unwrap_or(preferences.hide_launcher_on_launch);
        let quit_after_game_stop = overrides
            .quit_after_game_stop
            .unwrap_or(preferences.quit_launcher_on_close);
        let (show_console_on_launch, show_console_on_error, auto_close_console) =
            match overrides.console {
                Some(console) => (
                    console.show_console,
                    console.show_console_on_error,
                    console.auto_close_console,
                ),
                None => (
                    preferences.show_console_on_launch,
                    preferences.show_console_on_crash,
                    preferences.hide_console_on_quit,
                ),
            };
        let record_game_time = overrides
            .record_game_time
            .unwrap_or(preferences.record_time_spent);
        let warn_enabled = overrides
            .low_mem_warning
            .unwrap_or(preferences.warn_low_memory);
        settings.target = target.or(overrides.target);
        let window = overrides.window.unwrap_or_else(|| preferences.game_window());
        settings.window_maximized = window.maximized;
        settings.window_icon = self.artwork.instance_window_icon(&root, &instance.icon)
            .and_then(|icon| image::RgbaImage::from_raw(icon.width, icon.height, icon.rgba));
        let configured_size = (window.width.clamp(1, 16_384), window.height.clamp(1, 16_384));
        settings.window_size = Some(if window.maximized {
            #[cfg(target_os = "linux")]
            let native_wayland = crate::system::display::wayland_game_content_size(ctx);
            #[cfg(not(target_os = "linux"))]
            let native_wayland = None;
            let display_size = native_wayland.or_else(|| ctx.input(|input| {
                #[cfg(windows)]
                let viewport = input.viewport();
                #[cfg(not(windows))]
                let viewport = &egui::ViewportInfo {
                    // Wayland omits the global origin. The local screen rect
                    // still provides the maximized client's usable dimensions.
                    inner_rect: input.viewport().inner_rect.or_else(|| Some(input.screen_rect())),
                    ..input.viewport().clone()
                };
                crate::system::display::maximized_game_content_size(
                    viewport,
                    input.pixels_per_point(),
                )
            }))
            .or_else(|| Self::egui_monitor_pixels(ctx));
            display_size.map_or(configured_size, |(width, height)| {
                (width.clamp(1, 16_384), height.clamp(1, 16_384))
            })
        } else {
            configured_size
        });
        if let Some(commands) = overrides.commands
            && preferences.instance_commands_allow(&instance.id, &commands)
        {
            settings.commands = commands;
        }
        if let Some(env_vars) = overrides.env {
            settings.environment = env_vars
                .into_iter()
                .filter(|(k, _)| !k.trim().is_empty())
                .collect();
        }
        if settings.commands.pre_load.trim().is_empty()
            && let Err(error) = minecraft::validate_launch_profile(&instance)
        {
            self.show_error(error.context(format!("Could not launch {}. Check the instance's Version page", instance.name)));
            return;
        }
        settings.demo = matches!(&resolved, ResolvedLaunchAccount::Temporary { demo: true, .. });
        settings.cache_only = matches!(mode, LaunchSessionMode::Offline(_));
        let pending = PendingLaunch {
            instance,
            resolved,
            settings,
            close_after_launch,
            quit_after_game_stop,
            show_console_on_launch,
            show_console_on_error,
            auto_close_console,
            record_game_time,
            warn_low_memory: warn_enabled,
        };
        self.spawn_prepared_launch(ctx, pending);
    }

    pub(super) fn spawn_prepared_launch(&mut self, ctx: &Context, pending: PendingLaunch) {
        if self.updater.download.is_some()
            || self.updater.exiting
            || self.instance_downloads.contains(&pending.instance.id)
            || self.launch_preparation_active()
            || self.is_instance_running(&pending.instance)
        {
            return;
        }
        #[cfg(all(windows, not(test)))]
        self.background_efficiency.restore();
        let recipe = pending.clone();
        let PendingLaunch {
            instance,
            resolved,
            settings,
            close_after_launch,
            quit_after_game_stop,
            show_console_on_launch,
            show_console_on_error,
            auto_close_console,
            record_game_time,
            warn_low_memory,
        } = pending;
        self.preserve_running_launch();
        log::info!(target: "launcher::launch", "Preparing instance launch");
        let progress = self.begin_active_progress(
            ctx,
            "Please wait...",
            format!("Preparing to launch {}...", instance.name),
        );
        progress.set_abortable(true, true);
        let (tx, ctx, root) = (self.root_event_sender.clone(), ctx.clone(), self.store.root.clone());
        let cancelled = progress.cancelled_arc();
        let worker_id = if self.running_launches.contains_key(&instance.id) {
            uuid::Uuid::new_v4().to_string()
        } else {
            instance.id.clone()
        };
        self.launch_recipes.insert(worker_id.clone(), recipe);
        self.launcher_cancel = Some(cancelled.clone());
        self.active_launch_progress_instance = Some(instance.id.clone());
        self.active_launch = Some(ActiveLaunchSession {
            instance_id: instance.id.clone(),
            worker_instance_id: worker_id.clone(),
            instance_uuid: instance.persisted_uuid(),
            account_key: None,
            started_at: None,
            close_after_launch,
            quit_after_game_stop,
            show_console_on_launch,
            show_console_on_error,
            auto_close_console,
            record_game_time,
        });
        self.instance_badges.remove(&instance.id);
        self.flash = format!("Preparing {}…", instance.name);
        self.begin_instance_console(&instance.id);
        if show_console_on_launch {
            self.open_instance_editor(&ctx, instance.clone(), true);
        }
        let sink = self.log_sink.clone();
        thread::spawn(move || {
            // `run_guarded` guarantees `Exited` is always sent, even if launching panics.
            // Without it the launcher would stay "running" forever and refuse new launches.
            let result = run_guarded(|| {
                let notify = |line| {
                    if sink.push(line) {
                        ctx.request_repaint_after_for(LOG_REPAINT_INTERVAL, egui::ViewportId::ROOT);
                    }
                };
                let (session, account_key) = match resolved {
                    ResolvedLaunchAccount::Temporary { mut session, demo } => {
                        if !demo {
                            auth::attach_skin_for_username(&root, &mut session);
                        }
                        (Ok(*session), None)
                    }
                    ResolvedLaunchAccount::Stored { uuid, offline_name: Some(name) } => {
                        (auth::offline_account_session(&root, &uuid, &name), None)
                    }
                    ResolvedLaunchAccount::Stored { uuid, offline_name: None } => {
                        (auth::session(&root, &uuid), Some(uuid))
                    }
                };
                let session = session.inspect_err(|error| notify(format!("Launch failed: {error:#}")))?;
                let claim = |_: &minecraft::Session| {
                    let Some(key) = &account_key else { return Ok(()) };
                    let claimed = request_launch_permission(&tx, &ctx, &cancelled, |reply| {
                        Event::ClaimLaunchAccount {
                            worker_id: worker_id.clone(),
                            key: key.clone(),
                            reply,
                        }
                    })?;
                    ensure!(claimed, "The launch account is no longer available");
                    Ok(())
                };
                let memory = || {
                    let allocated_mib = settings.min_mb.max(settings.max_mb);
                    let Some(pressure) = launch_memory_pressure(allocated_mib) else {
                        return Ok(None);
                    };
                    let diagnostic = pressure.diagnostic();
                    if warn_low_memory {
                        let allowed = request_launch_permission(&tx, &ctx, &cancelled, |reply| {
                            Event::LaunchMemoryWarning {
                                worker_id: worker_id.clone(),
                                pressure,
                                reply,
                            }
                        })?;
                        if !allowed {
                            progress.abort();
                            anyhow::bail!("Launch was canceled");
                        }
                    }
                    Ok(Some(diagnostic))
                };
                minecraft::launch_with_progress(
                    &root,
                    &instance,
                    &settings,
                    &session,
                    minecraft::LaunchChecks { claim: &claim, memory: &memory },
                    &cancelled,
                    notify,
                    |state| {
                        let _ = tx.send(Event::GameProcess(worker_id.clone(), state));
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                    },
                    Some(progress.clone()),
                )
            });
            progress.finish();
            if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                log::info!(target: "launcher::launch", "Instance launch was cancelled");
            } else {
                crate::system::launcher_log::job_result("Instance launch", &result);
            }
            let _ = tx.send(Event::Exited(worker_id, result));
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        });
    }

    fn open_edit_log(&mut self, instance: Instance) {
        self.edit_return = None;
        if let Some(Dialog::Edit(existing, page, _)) = &mut self.dialog
            && existing.id == instance.id
        {
            *page = EditPage::Log;
            return;
        }
        self.selected_editor = Some(instance.id.clone());
        self.managed_pack = match ManagedPackEditor::open(&instance) {
            Ok(editor) => editor,
            Err(error) => {
                self.show_error(error.context("Read managed pack metadata"));
                None
            }
        };
        self.resource_browser = None;
        self.resource_update_dialog = None;
        self.editor_page_state = EditInstanceState::default();
        let notes = NotesDraft::load(&self.store, &instance);
        self.dialog = Some(Dialog::Edit(instance, EditPage::Log, notes));
    }

    fn drain_log(&mut self) {
        self.log_sink.set_limits(self.preferences.console_max_lines, self.preferences.console_overflow_stop);
        if let Some(rev) = self.log_sink.drain_into(&mut self.log) {
            self.log_revision = rev;
        }
        for console in self.instance_consoles.values_mut() {
            console.sink.set_limits(self.preferences.console_max_lines, self.preferences.console_overflow_stop);
            if let Some(revision) = console.sink.drain_into(&mut console.lines) {
                console.revision = revision;
            }
        }
    }

    fn begin_instance_console(&mut self, id: &str) {
        self.drain_log();
        if let Some(previous) = self.log_instance.take() {
            self.instance_consoles.insert(previous, InstanceConsole {
                lines: std::mem::take(&mut self.log),
                revision: self.log_revision,
                sink: std::mem::take(&mut self.log_sink),
            });
        }
        self.instance_consoles.remove(id);
        self.log.clear();
        self.log_sink = LogSink::default();
        self.log_sink.set_limits(self.preferences.console_max_lines, self.preferences.console_overflow_stop);
        self.log_revision = self.log_sink.revision();
        self.log_instance = Some(id.to_owned());
    }

    fn poll_instance_listing(&mut self, ctx: &Context) {
        let worker = self.listing_worker.get_or_insert_with(|| {
            let deadline = self.first_listing_deadline.take().unwrap_or_else(Instant::now);
            ListingWorker::start(self.store.clone(), ctx.clone(), self.instance_listing_stamp, deadline)
        });
        match worker.changes.try_recv() {
            Ok(stamp) => self.receive_listing_stamp(stamp),
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.listing_worker = None;
                ctx.request_repaint();
            }
        }
    }

    fn receive_listing_stamp(&mut self, stamp: u64) {
        if self.instance_listing_stamp.replace(stamp) != Some(stamp) {
            self.reload();
        }
    }

    fn events(&mut self, ctx: &Context) {
        self.drain_log();
        for _ in 0..300 {
            let Ok(event) = self.rx.try_recv() else {
                return;
            };
            self.handle_event(ctx, event);
        }
        ctx.request_repaint();
    }

    fn handle_event(&mut self, ctx: &Context, event: Event) {
        for event in std::iter::once(event) {
            let new_form = match &mut self.dialog {
                Some(Dialog::New(form)) => Some(form.as_mut()),
                Some(Dialog::Settings(_)) => self.new_instance_draft.as_deref_mut(),
                _ => None,
            };
            let during_creation = matches!(&event, Event::CreationDownloadFinished(..));
            match event {
                Event::EditorScoped(id, event) => self.dispatch_editor_event(ctx, id, *event),
                Event::WorldJoinSupport(instance_id, id, result) => {
                    if let Some(request) = self.world_join_support.get_mut(&instance_id) {
                        request.receive(id, result);
                    }
                }
                Event::Versions(result) => {
                    crate::system::launcher_log::job_result("Minecraft version listing", &result);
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
                        crate::system::launcher_log::job_result("Mod loader version listing", &result);
                        form.loaders_loading = false;
                        match result {
                            Ok(mut versions) => {
                                if form.mod_loader == ModLoaderChoice::Quilt {
                                    versions.sort_by(|a, b| b.release_time.cmp(&a.release_time));
                                }
                                if let Some((game, loader, _)) = &form.chosen_build
                                    && game == &form.version && *loader != form.mod_loader
                                {
                                    // Keep the recommendation starred, without making it
                                    // look like an explicit selection in the other list.
                                    form.loader_highlight_cleared = true;
                                    form.loader_version.clear();
                                } else if let Some((game, loader, build)) = &form.chosen_build
                                    && game == &form.version && *loader == form.mod_loader
                                    && versions.iter().any(|v| v.version == *build)
                                {
                                    form.loader_version.clone_from(build);
                                } else if !form.loader_highlight_cleared || form.loader_version.is_empty() {
                                    form.chosen_build = None;
                                    let visible = widgets::filter_loader_versions(&versions, &form.loader_search);
                                    form.loader_version = visible.iter().copied().find(|&i| versions[i].recommended)
                                        .or_else(|| visible.first().copied())
                                        .map(|i| versions[i].version.clone())
                                        .unwrap_or_default();
                                }
                                form.available_loaders = versions;
                            }
                            Err(error) => form.loader_error = Some(format!("{error:#}")),
                        }
                    } else if matches!(self.dialog, Some(Dialog::Edit(..)))
                        && self.editor_page_state.version_page.has_loader_request(id)
                    {
                        self.editor_page_state
                            .version_page
                            .receive_loader_versions(id, result);
                    }
                }
                Event::ComponentVersions(id, result) => {
                    if matches!(self.dialog, Some(Dialog::Edit(..))) {
                        self.editor_page_state
                            .version_page
                            .receive_component_versions(id, result);
                    }
                }
                Event::DownloadAllFinished(instance_id, result)
                | Event::CreationDownloadFinished(instance_id, result) => {
                    if !self.instance_downloads.remove(&instance_id) {
                        continue;
                    }
                    let aborted = if self.active_download_all_instance.as_deref()
                        == Some(instance_id.as_str())
                    {
                        let cancelled = self
                            .active_progress
                            .as_ref()
                            .is_some_and(|state| state.progress.is_cancelled());
                        self.clear_active_progress();
                        cancelled
                    } else {
                        false
                    };
                    if !aborted {
                        crate::system::launcher_log::job_result("Download All", &result);
                    }
                    // Prism keeps the published instance even when the optional file download fails.
                    if during_creation {
                        if !aborted && let Err(error) = result {
                            self.show_error_box("Error", MessageBoxIcon::Warning,
                                format!("Could not download game files: {error:#}"));
                        }
                        continue;
                    }
                    match result {
                        Ok(()) => self.flash = "All instance files downloaded.".into(),
                        Err(_) if aborted => self.flash = "Download aborted.".into(),
                        Err(error) => self.show_error(error),
                    }
                }
                Event::ResourceBrowser(ev) => self.receive_resource_browser_event(ctx, ev),
                Event::ResourceUpdatesChecked(ev) => self.receive_resource_update_event(ctx, ev),
                Event::ResourceUpdateApplied(result) => self.receive_resource_update_applied(result),
                Event::ResourceImportFinished { kind, result } => self.receive_imported_resource(kind, result),
                Event::ResourceTabScanned {
                    folder,
                    kind,
                    request_id,
                    result,
                } => self.receive_resource_tab_scanned(ctx, folder, kind, request_id, result),
                Event::WorldsScanned {
                    saves_dir,
                    request_id,
                    result,
                } => self.receive_worlds_scanned(ctx, saves_dir, request_id, result),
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
                        form.ftb_legacy.apply_event(event, ctx);
                    }
                }
                Event::TechnicBrowser(event) => {
                    if let Some(form) = new_form {
                        form.technic.apply_event(event, ctx);
                    }
                }
                Event::ManagedPack(event) => {
                    if matches!(self.dialog, Some(Dialog::Edit(..)))
                        && let Some(editor) = &mut self.managed_pack
                    {
                        editor.receive(event);
                    }
                }
                Event::VersionDepsResolved {
                    id,
                    explicit_reload,
                    result,
                } => {
                    let current = self.editor_page_state
                        .version_page
                        .finish_deps_sync(id, result.as_ref().err().map(|error| format!("{error:#}")));
                    if !current {
                        ctx.request_repaint();
                        continue;
                    }
                    match result {
                        Ok(changed) => {
                            if changed || explicit_reload {
                                self.reload();
                            }
                            if explicit_reload {
                                self.flash = "Reloaded instance components.".into();
                            }
                        }
                        Err(err) => {
                            if explicit_reload {
                                self.show_error(err);
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                Event::ModpackPrepared(result) => {
                    crate::system::launcher_log::job_result("Pack archive preparation", &result);
                    self.finish_archive_preparation(ctx, result);
                }
                Event::ModpackInstalled(result) => {
                    crate::system::launcher_log::job_result("Pack installation", &result);
                    self.finish_modpack_install(ctx, result);
                }
                Event::PackExported(result) => {
                    crate::system::launcher_log::job_result("Pack export", &result);
                    self.finish_pack_export(result);
                }
                Event::InstanceCopied(result) => {
                    crate::system::launcher_log::job_result("Instance copy", &result);
                    self.finish_instance_copy(result);
                }
                Event::NewsLoaded(res) => {
                    self.news_loading = false;
                    match res {
                        Ok(items) => self.news_articles = items,
                        Err(_) => self.news_failed = true,
                    }
                    ctx.request_repaint();
                }
                Event::UpdateChecked(result) => self.finish_update_check(result),
                Event::UpdateDownloaded(result) => self.finish_update_download(ctx, result),
                Event::JavaTestFinished(id, ok, status) => {
                    if self.java_test_request == Some(id) {
                        self.java_test_request = None;
                        if matches!(self.dialog, Some(Dialog::Settings(_))) {
                            let (title, icon) = if ok {
                                ("Java test success", MessageBoxIcon::Information)
                            } else {
                                ("Java test failure", MessageBoxIcon::Warning)
                            };
                            self.pending_settings_modal = Some(SettingsMessageModal::Notice {
                                id: "settings-java-test-result",
                                title: title.to_owned(),
                                icon,
                                body: status.clone(),
                                state: MessageBoxState::default(),
                            });
                        }
                    } else {
                        self.editor_page_state
                            .settings_page
                            .receive_java_test(id, ok, status);
                    }
                }
                Event::WizardJavaProbeFinished(id, result, is_32bit) => {
                    self.receive_wizard_java_probe(id, result, is_32bit);
                }
                Event::JavaDiscovered(id, result) => self.java_discovery.finish(id, result),
                Event::ManagedJavaCatalog(id, result) => self.managed_java_install.finish_catalog(id, result),
                Event::ManagedJavaFinished(id, result) => {
                    if !self.managed_java_install.is_active_job(id) {
                        continue;
                    }
                    let aborted = self.managed_java_install.is_job_cancelled()
                        || self
                            .active_progress
                            .as_ref()
                            .is_some_and(|state| state.progress.is_cancelled());
                    self.clear_active_progress();
                    let installed_runtime = result.as_ref().ok().cloned();
                    let err_to_show = (!aborted)
                        .then(|| result.as_ref().err().map(|err| anyhow::anyhow!("{err:#}")))
                        .flatten();
                    if self.managed_java_install.finish(id, result) {
                        self.java_discovery = JavaDiscovery::default();
                        if let Some(runtime) = installed_runtime {
                            self.flash = format!("Installed Java {}.", runtime.version);
                            if self.setup_wizard.is_some() {
                                self.select_wizard_installed_java(ctx, &runtime);
                            } else if self.editor_page_state.settings_page.java_downloader_open {
                                self.editor_page_state.settings_page.select_java_runtime(&runtime);
                                self.save_edit_page_settings();
                            }
                        }
                    } else if aborted {
                        self.flash = "Java installation aborted.".into();
                    } else if let Some(error) = err_to_show {
                        self.show_error(error.context("Install Java"));
                    }
                }
                Event::LogUploaded {
                    instance_id,
                    is_live_log,
                    result,
                } => {
                    self.log_upload_in_flight = false;
                    match result {
                        Ok(url) => {
                            ctx.copy_text(url.clone());
                            self.flash = format!("Log uploaded to: {url}");
                            if is_live_log {
                                self.append_instance_log_line(&instance_id, format!("Log uploaded to: {url}"));
                            }
                            self.editor_page_state.log_upload_result =
                                Some((instance_id, url, MessageBoxState::default()));
                        }
                        Err(error) => {
                            if is_live_log {
                                self.append_instance_log_line(&instance_id, format!("Log upload failed: {error:#}"));
                            }
                            self.show_error(error.context("Uploading log"));
                        }
                    }
                }
                Event::ServersPinged {
                    instance_id,
                    request_id,
                    row,
                    online,
                } => {
                    self.editor_page_state
                        .servers_page
                        .apply_ping_result(&instance_id, request_id, row, online);
                }
                Event::ScreenshotThumbReady { key, rgba } => {
                    self.receive_screenshot_thumb(ctx, key, rgba);
                }
                Event::ScreenshotsUploaded(result) => {
                    self.editor_page_state.screenshots_upload_active = false;
                    let aborted = self
                        .active_progress
                        .as_ref()
                        .is_some_and(|s| s.progress.is_cancelled());
                    self.clear_active_progress();
                    if aborted && result.is_err() {
                        self.flash = "Screenshot upload cancelled.".into();
                    } else {
                        self.editor_page_state
                            .screenshots_page
                            .on_upload_finished(ctx, result);
                    }
                    ctx.request_repaint();
                }
                Event::SkinUrlImported { request_id, result } => {
                    let aborted = self
                        .active_progress
                        .as_ref()
                        .is_some_and(|s| s.progress.is_cancelled());
                    self.clear_active_progress();
                    let is_err = result.is_err();
                    let err = if let Some(Dialog::Skins(state)) = &mut self.dialog {
                        state.on_url_imported(request_id, result)
                    } else {
                        None
                    };
                    if aborted && is_err {
                        self.flash = "Skin import cancelled.".into();
                    } else if let Some(error) = err {
                        let text = format!("{error:#}");
                        if text.contains("Invalid skin URL") {
                            self.show_error_box("Invalid url", MessageBoxIcon::Critical, tr("Invalid url").into_owned());
                        } else {
                            self.show_error_box("URL is not a valid skin", MessageBoxIcon::Critical, text);
                        }
                    }
                    ctx.request_repaint();
                }
                Event::SkinUserImported {
                    request_id,
                    username,
                    result,
                } => {
                    let aborted = self
                        .active_progress
                        .as_ref()
                        .is_some_and(|s| s.progress.is_cancelled());
                    self.clear_active_progress();
                    let is_err = result.is_err();
                    let err = if let Some(Dialog::Skins(state)) = &mut self.dialog {
                        let account = state
                            .account_key
                            .as_deref()
                            .and_then(|key| self.accounts.iter().find(|a| a.matches_key(key)));
                        state.on_user_imported(request_id, &username, account, result)
                    } else {
                        None
                    };
                    if aborted && is_err {
                        self.flash = "Skin import cancelled.".into();
                    } else if let Some(error) = err {
                        self.show_error_box(
                            "Username not found",
                            MessageBoxIcon::Critical,
                            if error.to_string().starts_with("Unable to find Minecraft user") {
                                tr_args("Unable to find the skin for '%1'\n because: %2.", &[&username, &tr("failed to download skin")])
                            } else {
                                format!("{error:#}")
                            },
                        );
                    }
                    ctx.request_repaint();
                }
                Event::MsaSkinSynced { request_id, result } => {
                    let aborted = self
                        .active_progress
                        .as_ref()
                        .is_some_and(|s| s.progress.is_cancelled());
                    self.clear_active_progress();
                    let outcome = if let Some(Dialog::Skins(state)) = &mut self.dialog {
                        state.on_msa_skin_synced(request_id, result)
                    } else {
                        None
                    };
                    if let Some((res, gallery_skin_name)) = outcome {
                        match res {
                            Ok(saved) => {
                                if let Some(skin_name) = gallery_skin_name
                                    && let Some(Dialog::Skins(state)) = &mut self.dialog
                                    && let Some(saved_skin) = &saved.skin
                                    && let Some(entry) = state.list.get_mut(&skin_name)
                                {
                                    entry.url = saved_skin.url.clone();
                                    entry.cape_id = saved_skin.cape_id.clone();
                                    entry.set_model(crate::skins::model::SkinArmModel::from_api_str(
                                        &saved_skin.model,
                                    ));
                                    let _ = state.list.save();
                                }
                                let key = saved.account_key().to_owned();
                                let in_use = self.account_states.get(&key).is_some_and(|s| s.in_use);
                                self.account_states.insert(
                                    key,
                                    AccountRuntimeState {
                                        state: auth::AccountState::Online,
                                        error: None,
                                        network_error: false,
                                        server_unavailable: false,
                                        validity: saved.validity,
                                        in_use,
                                    },
                                );
                                self.load_accounts();
                                self.artwork.invalidate_account_faces();
                                self.flash = "Microsoft account skin updated.".into();
                                if let Some(Dialog::Skins(state)) = self.dialog.take()
                                    && state.return_to_settings
                                {
                                    self.dialog = Some(Dialog::Settings(SettingPage::Accounts));
                                }
                            }
                            Err(_) if aborted => {
                                self.load_accounts();
                                self.flash = "Skin update cancelled.".into();
                            }
                            Err(err) => {
                                if let Some(Dialog::Skins(state)) = &self.dialog
                                    && let Some(key) = &state.account_key
                                {
                                    let in_use =
                                        self.account_states.get(key).is_some_and(|s| s.in_use);
                                    if err.hard_failure {
                                        let _ = auth::clear_msa_tokens_on_hard_failure(
                                            &self.store.root,
                                            key,
                                        );
                                        self.account_states.insert(
                                            key.clone(),
                                            AccountRuntimeState {
                                                state: auth::AccountState::Expired,
                                                error: Some(err.message.clone()),
                                                network_error: err.network_error,
                                                server_unavailable: err.server_unavailable,
                                                validity: auth::Validity::None,
                                                in_use,
                                            },
                                        );
                                        self.load_accounts();
                                    } else {
                                        let st = if err.network_error {
                                            auth::AccountState::Offline
                                        } else {
                                            auth::AccountState::Errored
                                        };
                                        let validity = self
                                            .account_states
                                            .get(key)
                                            .map_or(auth::Validity::None, |s| s.validity);
                                        self.account_states.insert(
                                            key.clone(),
                                            AccountRuntimeState {
                                                state: st,
                                                error: Some(err.message.clone()),
                                                network_error: err.network_error,
                                                server_unavailable: err.server_unavailable,
                                                validity,
                                                in_use,
                                            },
                                        );
                                        self.load_accounts();
                                    }
                                }
                                self.show_error_box(
                                    "Skin Upload",
                                    MessageBoxIcon::Warning,
                                    err.message,
                                );
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                Event::CapeImageDownloaded {
                    account_key,
                    cape_id,
                    path,
                    image,
                } => {
                    if let Some(Dialog::Skins(state)) = &mut self.dialog
                        && state.account_key.as_deref() == Some(account_key.as_str())
                    {
                        state.on_cape_downloaded(&cape_id, path, image);
                    }
                    ctx.request_repaint();
                }
                Event::CapesFetchFinished => {
                    self.clear_active_progress();
                    ctx.request_repaint();
                }
                Event::InstanceTrashFinished { restoring, result } => {
                    self.receive_instance_trash(restoring, result);
                }
                Event::WorldTaskFinished {
                    saves_dir,
                    kind,
                    imported,
                    errors,
                    aborted: task_aborted,
                } => {
                    let aborted = task_aborted
                        || self
                            .active_progress
                            .as_ref()
                            .is_some_and(|s| s.progress.is_cancelled());
                    self.clear_active_progress();
                    if !imported.is_empty() && matches!(kind, WorldTaskKind::Copy) {
                        self.editor_page_state.worlds_page.clear_after_copy(&saves_dir);
                    }
                    if !imported.is_empty() || !aborted {
                        self.editor_tab_caches.mark_worlds_dirty(&saves_dir, false);
                        self.editor_page_state.worlds_page.invalidate();
                    }
                    if aborted {
                        self.flash = if imported.is_empty() {
                            "World operation cancelled.".into()
                        } else {
                            match kind {
                                WorldTaskKind::Import => format!(
                                    "Imported {} world(s); remaining import cancelled.",
                                    imported.len()
                                ),
                                WorldTaskKind::Copy => format!(
                                    "Copied world '{}'.",
                                    imported[0]
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("world")
                                ),
                            }
                        };
                    } else if !errors.is_empty() {
                        let ctx_label = match kind {
                            WorldTaskKind::Import => "Import world",
                            WorldTaskKind::Copy => "Copy world",
                        };
                        self.show_error(anyhow::anyhow!(errors.join("\n")).context(ctx_label));
                    } else if let [only] = imported.as_slice() {
                        let name = only
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("world");
                        self.flash = match kind {
                            WorldTaskKind::Import => format!("Imported world '{name}'."),
                            WorldTaskKind::Copy => format!("Copied world '{name}'."),
                        };
                    } else if !imported.is_empty() {
                        self.flash = format!("Imported {} world(s).", imported.len());
                    }
                    ctx.request_repaint();
                }
                Event::MsaLoginProgress {
                    branch_id,
                    progress,
                } => {
                    if let Some(login) = &mut self.msa_login {
                        login.on_progress(ctx, branch_id, progress);
                    }
                    ctx.request_repaint();
                }
                Event::MsaLoginFinished { branch_id, outcome } => {
                    if let Some(login) = &mut self.msa_login {
                        login.on_finished(branch_id, outcome);
                    }
                    ctx.request_repaint();
                }
                Event::AccountRefreshFinished { original, request, outcome } => {
                    let key = original.account_key();
                    if self.account_refresh.owns_request(key, &request) {
                        self.account_refresh.on_finished(key, Instant::now());
                        self.apply_account_refresh_outcome(ctx, &original, outcome);
                    }
                    ctx.request_repaint();
                }
                Event::ProfileNameChecked {
                    request_id,
                    name,
                    result,
                } => {
                    if let Some(Dialog::ProfileSetup(state)) = &mut self.dialog {
                        state.on_name_checked(request_id, &name, result);
                    }
                    ctx.request_repaint();
                }
                Event::ProfileSetupFinished { request_id, result } => {
                    let completed = if let Some(Dialog::ProfileSetup(state)) = &mut self.dialog {
                        state.on_profile_created(request_id, result)
                    } else {
                        None
                    };
                    if let Some(acct) = completed
                        && let Some(Dialog::ProfileSetup(mut state)) = self.dialog.take()
                    {
                        match auth::upsert_msa(&self.store.root, acct) {
                            Ok(saved) => {
                                self.load_accounts();
                                self.artwork.invalidate_account_faces();
                                let key = saved.account_key().to_owned();
                                self.account_states.insert(
                                    key.clone(),
                                    AccountRuntimeState {
                                        state: auth::AccountState::Online,
                                        error: None,
                                        network_error: false,
                                        server_unavailable: false,
                                        validity: saved.validity,
                                        in_use: false,
                                    },
                                );
                                self.flash = format!("Created profile {}.", saved.username);
                                if let Some((inst, target)) = state.resume.take() {
                                    self.launch_with_target(ctx, inst, target, Some(&key));
                                }
                            }
                            Err(err) => self.show_error(err),
                        }
                    }
                    ctx.request_repaint();
                }
                Event::ClaimLaunchAccount { worker_id, key, reply } => {
                    let available = self.launch_is_preparing(&worker_id)
                        && self.accounts.iter().any(|account| account.matches_key(&key))
                        && self.account_refresh.active.as_deref() != Some(&key)
                        && self.active_launch.as_ref().is_some_and(|launch| launch.account_key.as_ref().is_none_or(|leased| leased == &key));
                    if reply.send(available).is_ok() && available
                        && let Some(launch) = &mut self.active_launch
                    {
                        self.account_states.entry(key.clone()).or_default().in_use = true;
                        launch.account_key = Some(key);
                    }
                }
                Event::LaunchMemoryWarning { worker_id, pressure, reply } => {
                    self.receive_launch_memory_warning(worker_id, pressure, reply);
                }
                Event::GameProcess(worker_id, state) => {
                    if !self.active_launch.as_ref().is_some_and(|launch| launch.worker_instance_id == worker_id)
                        && !self.running_launches.contains_key(&worker_id)
                    {
                        if let GameProcessState::ProfilerReady(prompt) = state {
                            prompt.resolve(false);
                        }
                        continue;
                    }
                    let instance = self.current_launch_id(worker_id);
                    let same_profile = self.launch_matches_profile(&instance);
                    match state {
                    GameProcessState::AutomaticJavaSelected { path, previous_override } => {
                        if same_profile && let Some(instance) = self.instances.iter().find(|entry| entry.id == instance) {
                            match self.store.remember_automatic_java(instance, previous_override.as_deref(), &path) {
                                Ok(true) => {
                                    let instance_id = instance.id.clone();
                                    self.editor_page_state.settings_page.automatic_java_changed(&instance_id);
                                    self.native_editor_automatic_java_changed(&instance_id);
                                }
                                Ok(false) => {}
                                Err(error) => self.show_error(error.context("Save the automatically selected Java runtime")),
                            }
                        }
                    }
                    GameProcessState::Preparing(message) => {
                        if self.active_launch.as_ref().is_some_and(|session| {
                            session.instance_id == instance && session.started_at.is_none()
                        }) && self
                            .launcher_cancel
                            .as_ref()
                            .is_some_and(|flag| !flag.load(Ordering::Relaxed))
                        {
                            self.flash = message;
                        }
                    }
                    GameProcessState::ProfilerReady(prompt) => {
                        self.receive_profiler_prompt(instance, prompt);
                    }
                    GameProcessState::Started => {
                        if self.active_launch_progress_instance.as_deref() == Some(instance.as_str())
                        {
                            self.clear_active_progress();
                        }
                        if same_profile {
                            self.instance_badges.insert(instance.clone(), TileBadge::Running);
                        }
                        let mut should_hide = false;
                        let mut record_started = false;
                        let console_open = self.native_editor_log_open(&instance) || matches!(
                            &self.dialog,
                            Some(Dialog::Edit(inst, EditPage::Log, _)) if inst.id == instance
                        );
                        if let Some(session) = &mut self.active_launch
                            && session.instance_id == instance
                        {
                            self.flash.clear();
                            session.started_at = Some(Instant::now());
                            record_started = session.record_game_time;
                            should_hide = self.standalone_exit.is_none()
                                && session.close_after_launch
                                && !session.show_console_on_launch
                                && !console_open;
                        }
                        if record_started && same_profile
                            && let Some(inst) = self.instances.iter().find(|i| i.id == instance)
                            && let Ok(now_ms) = i64::try_from(
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_millis(),
                            )
                        {
                            let _ = self.store.record_launch_started(inst, now_ms);
                        }
                        if should_hide && self.game_window_state == GameWindowState::Visible {
                            self.hide_main_window(ctx, GameWindowState::HiddenAfterLaunch);
                        }
                    }
                    GameProcessState::Exited { .. } | GameProcessState::Aborted | GameProcessState::FailedToStart => {
                        if same_profile {
                            self.instance_badges.remove(&instance);
                        }
                    }
                    GameProcessState::Crashed => {
                        if same_profile {
                            self.instance_badges.insert(instance, TileBadge::Crashed);
                        }
                    }
                }
                }
                Event::Exited(worker_id, result) => {
                    let known = self.active_launch.as_ref().filter(|launch| launch.worker_instance_id == worker_id)
                        .or_else(|| self.running_launches.get(&worker_id).map(|entry| &entry.session));
                    if known.is_none() {
                        if let Some(status) = &self.standalone_exit && !self.any_launch_active() {
                            status.store(i32::from(result.is_err()), Ordering::Relaxed);
                        }
                        continue;
                    }
                    if let Some(launch) = known
                        && let Some(uuid) = launch.instance_uuid
                        && self.instances.iter().find(|entry| entry.id == launch.instance_id)
                            .is_none_or(|entry| entry.persisted_uuid() != Some(uuid))
                    {
                        self.reload();
                    }
                    let instance = self.current_launch_id(worker_id.clone());
                    let same_profile = self.launch_matches_profile(&instance);
                    let recipe = self.launch_recipes.remove(&worker_id);
                    if matches!(&self.dialog, Some(Dialog::Message(dialog))
                        if matches!(&dialog.continuation,
                            MessageContinuation::ProfilerLaunch { instance_id, .. } if instance_id == &instance)
                        || matches!(&dialog.continuation,
                            MessageContinuation::LaunchMemory { worker_id: pending, .. } if pending == &worker_id))
                    {
                        self.dialog = None;
                    }
                    if self.active_launch_progress_instance.as_deref() == Some(instance.as_str()) {
                        self.clear_active_progress();
                    }
                    if same_profile && self.instance_badges.get(&instance) == Some(&TileBadge::Running) {
                        self.instance_badges.remove(&instance);
                    }
                    // Pick up the last lines written just before the game exited.
                    self.drain_log();
                    let (active, cancelled, queued_restart) = if self.active_launch.as_ref()
                        .is_some_and(|launch| launch.worker_instance_id == worker_id)
                    {
                        (self.active_launch.take(), self.launcher_cancel.take().is_some_and(|flag| flag.load(Ordering::Relaxed)),
                            self.restart_queued.take())
                    } else if let Some(entry) = self.running_launches.remove(&worker_id) {
                        (Some(entry.session), entry.cancelled.load(Ordering::Relaxed), entry.restart)
                    } else {
                        continue;
                    };
                    if let Some(ref session) = active
                        && let Some(ref key) = session.account_key
                    {
                        let still_used = self.active_launch.iter().chain(self.running_launches.values().map(|entry| &entry.session))
                            .any(|launch| launch.account_key.as_ref() == Some(key));
                        if let Some(state) = self.account_states.get_mut(key) {
                            state.in_use = still_used;
                        }
                    }
                    if let Some(ref session) = active
                        && same_profile
                        && session.record_game_time
                        && let Some(started_at) = session.started_at
                        && let Some(inst) = self.instances.iter().find(|i| i.id == instance)
                    {
                        let elapsed = i64::try_from(started_at.elapsed().as_secs())
                            .unwrap_or(i64::MAX);
                        let _ = self.store.record_session_finished(inst, elapsed);
                    }
                    self.reload();
                    if let Some(next_instance) = queued_restart
                        && next_instance.id == instance
                        && same_profile
                    {
                        self.waiting_restarts.push_back((next_instance, recipe));
                        self.request_next_restart(ctx);
                        continue;
                    }
                    let failed = result.is_err() && !cancelled;
                    let should_quit = !failed
                        && !cancelled
                        && !self.any_launch_active() && self.waiting_restarts.is_empty()
                        && active.as_ref().is_some_and(|s| s.quit_after_game_stop);
                    if !should_quit && (self.game_window_state == GameWindowState::HiddenAfterLaunch
                        || failed && self.game_window_state == GameWindowState::ClosedByUser)
                    {
                        self.reveal_main_window(ctx);
                    }
                    if failed && same_profile {
                        if active.as_ref().is_none_or(|s| s.show_console_on_error)
                            && (self.dialog.is_none()
                                || matches!(&self.dialog, Some(Dialog::Edit(existing, _, _)) if existing.id == instance)
                                || (self.prefer_detached_dialogs() && !ctx.embed_viewports() && self.standalone_exit.is_none()))
                            && let Some(inst) =
                                self.instances.iter().find(|i| i.id == instance).cloned()
                        {
                            self.open_instance_editor(ctx, inst, true);
                        }
                    } else if active.as_ref().is_some_and(|s| s.auto_close_console)
                        && matches!(&self.dialog, Some(Dialog::Edit(inst, EditPage::Log, _)) if inst.id == instance)
                    {
                        self.dialog = None;
                        self.selected_editor = None;
                    } else if active.as_ref().is_some_and(|s| s.auto_close_console)
                        && self.native_editor_log_open(&instance)
                    {
                        self.close_native_editor(ctx, &instance);
                    }
                    self.flash = if cancelled {
                        if active.as_ref().is_some_and(|launch| launch.started_at.is_some()) {
                            "Game stopped.".into()
                        } else {
                            "Launch aborted.".into()
                        }
                    } else {
                        "Game exited.".into()
                    };
                    if let Err(error) = result
                        && !cancelled
                    {
                        self.flash = "Launch failed.".into();
                        let reported_in_log = same_profile && error.is::<minecraft::MissingJava>()
                            && (self.native_editor_log_open(&instance) || matches!(
                                &self.dialog, Some(Dialog::Edit(inst, EditPage::Log, _)) if inst.id == instance
                            ));
                        if !reported_in_log {
                            self.show_error(error);
                        }
                    }
                    if let Some(status) = &self.standalone_exit && !self.any_launch_active() {
                        status.store(i32::from(failed || cancelled), Ordering::Relaxed);
                    } else if should_quit && self.close_all_native_editors(ctx) {
                        self.game_window_state = GameWindowState::Closing;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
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
                crate::news::NewsService::default().fetch_news()
            });
            let _ = tx.send(Event::NewsLoaded(res));
            ctx.request_repaint();
        });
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

    pub(super) fn open_skin_manager(
        &mut self,
        ctx: &Context,
        account_key: Option<String>,
        return_to_settings: bool,
    ) {
        let skins_dir = self.configured_folder(&self.preferences.skins_folder, "skins");
        let account = account_key
            .as_deref()
            .and_then(|key| self.accounts.iter().find(|a| a.matches_key(key)))
            .cloned();
        match SkinManageState::open(skins_dir, account.as_ref(), return_to_settings) {
            Ok(state) => {
                if let Some(key) = state.account_key.clone() {
                    let capes_dir = state.list.capes_dir();
                    let missing_capes: Vec<(String, String, PathBuf)> = state
                        .capes
                        .iter()
                        .filter(|c| c.image.is_none() && !c.url.trim().is_empty())
                        .map(|c| {
                            let cape_file = crate::system::auth::cape_cache_filename(&c.id);
                            (c.id.clone(), c.url.clone(), capes_dir.join(cape_file))
                        })
                        .collect();
                    if !missing_capes.is_empty() {
                        let progress = self.begin_active_progress(
                            ctx,
                            "Please wait...",
                            "Fetching capes...",
                        );
                        progress.set_abortable(true, true);
                        let worker_progress = Arc::clone(&progress);
                        let cancel = progress.cancelled_arc();
                        let tx = self.tx.clone();
                        let worker_ctx = ctx.clone();
                        if let Err(err) = thread::Builder::new()
                            .name("fetch-capes".into())
                            .spawn(move || {
                                let _ = run_guarded(|| {
                                    let client = crate::system::http::asset_client()?;
                                    let options = crate::system::http::DownloadJobOptions::new(
                                        "Fetching capes...",
                                        true,
                                    );
                                    crate::system::http::run_download_job(
                                        &missing_capes,
                                        options,
                                        Some(&worker_progress),
                                        &cancel,
                                        |(_, url, _)| {
                                            reqwest::Url::parse(
                                                &crate::skins::requests::normalize_minecraft_texture_url(url),
                                            )
                                            .ok()
                                        },
                                        |(cape_id, url, dest), step, item_cancel| {
                                            let image = crate::skins::requests::download_cape_to_path_with_step(
                                                &client,
                                                url,
                                                dest,
                                                Some(step),
                                                item_cancel,
                                            )?;
                                            let _ = tx.send(Event::CapeImageDownloaded {
                                                account_key: key.clone(),
                                                cape_id: cape_id.clone(),
                                                path: dest.clone(),
                                                image,
                                            });
                                            worker_ctx.request_repaint();
                                            Ok(())
                                        },
                                    )
                                });
                                let _ = tx.send(Event::CapesFetchFinished);
                                worker_ctx.request_repaint();
                            })
                        {
                            self.clear_active_progress();
                            self.show_error(err.into());
                        }
                    }
                }
                self.dialog = Some(Dialog::Skins(Box::new(state)));
            }
            Err(error) => self.show_error(error.context("Opening Skin Manager")),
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
            Action::Restore => self.run_instance_trash_task(ctx, "Restoring instance…", true, |store| {
                store.restore_last_deleted().map(InstanceTrashOutcome::Restored)
            }),
            Action::Kill => {
                let instance_id = self.selected_instance().filter(|instance| self.is_instance_running(instance))
                    .map(|instance| instance.id.clone());
                if instance_id.is_some() || self.active_launch.is_none() && self.launcher_cancel.is_some() {
                    self.ask_to_kill_instance(instance_id);
                }
            }
            action => {
                let Some(instance) = self.selected_instance().cloned() else {
                    return;
                };
                match action {
                    Action::Launch => self.launch(ctx, instance),
                    Action::Edit => {
                        if self.store.can_edit_instance(&instance) {
                            self.open_instance_editor(ctx, instance, false);
                        } else {
                            let spec = MessageBoxSpec::critical(
                                "instance-not-editable",
                                "Instance not editable",
                                "This instance is not editable. It may be broken, invalid, or too old. Check logs for details.",
                            )
                            .with_buttons([MessageButton::ok()])
                            .with_default("ok");
                            self.open_message_box(spec, MessageContinuation::None);
                        }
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
                        match self.store.group_names() {
                            Ok(mut groups) => {
                                groups.insert(0, String::new());
                                let name = instance.group.clone();
                                self.dialog = Some(Dialog::ChangeGroup { instance, name, groups, focus: true });
                            }
                            Err(error) => self.show_error(error),
                        }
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
                    Action::Delete => self.request_delete_instance(instance),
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
                            .position(|account| account.matches_key(&self.preferences.active_account));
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
            ui.menu_button(tr("File"), |ui| {
                self.action_item(ui, "Add Instance...", Action::New);
                ui.separator();
                let can_launch = self.enabled(Action::Launch);
                ui.add_enabled_ui(can_launch, |ui| {
                    if let Some(instance) = self.selected_instance().cloned() {
                        let resp = ui.menu_button("", |ui| {
                            self.launch_menu(ui, instance);
                        });
                        self.paint_submenu_label(ui, &resp.response, resp.inner.is_some(), Some("launch"), None, "Launch");
                    } else {
                        self.action_item(ui, "Launch", Action::Launch);
                    }
                });
                self.action_item(ui, "Kill", Action::Kill);
                ui.separator();
                self.action_item(ui, "Edit...", Action::Edit);
                self.action_item(ui, "Change Group...", Action::Group);
                self.instance_folder_submenu(ui);
                let can_export = self.enabled(Action::Export);
                ui.add_enabled_ui(can_export, |ui| {
                    if let Some(instance) = self.selected_instance().cloned() {
                        let resp = ui.menu_button("", |ui| {
                            self.export_menu(ui, instance);
                        });
                        self.paint_submenu_label(ui, &resp.response, resp.inner.is_some(), Some("export"), None, "Export...");
                    } else {
                        self.action_item(ui, "Export...", Action::Export);
                    }
                });
                self.action_item(ui, "Copy...", Action::Copy);
                self.action_item(ui, "Delete", Action::Delete);
                self.action_item(ui, "Create Shortcut", Action::Shortcut);
                ui.separator();
                self.action_item(ui, "Settings...", Action::Settings);
                if self.menu_item_with_shortcut(ui, false, "Close Window", if cfg!(target_os = "macos") { "⌘W" } else if cfg!(windows) { "Ctrl+F4" } else { "Ctrl+W" }).clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button(tr("Edit"), |ui| {
                self.action_item(ui, "Undo Last Instance Deletion", Action::Restore)
            });
            ui.menu_button(tr("View"), |ui| {
                ui.menu_button(tr("Themes"), |ui| {
                    let active_id = self.active_theme.id.clone();
                    let os_dark = self.os_dark_mode(ui.ctx());
                    let descriptors = self.theme_registry.descriptors().to_vec();
                    for desc in descriptors {
                        let selected = desc.id == active_id;
                        let mut resp = ui.radio(selected, self.theme_registry.display_name(&desc));
                        if !desc.tooltip.is_empty() {
                            resp = resp.on_hover_text(tr(&desc.tooltip));
                        }
                        if resp.clicked() {
                            let resolved = self.theme_registry.resolve(&desc.id, os_dark);
                            self.preferences.theme_name = desc.name.clone();
                            self.preferences.theme =
                                Self::theme_pref_for_id(&desc.id, resolved.color_scheme);
                            self.apply_theme(ui.ctx());
                            self.save_preferences();
                            ui.close_menu();
                        }
                    }
                });
                ui.separator();
                if self.menu_check_item(ui, "Status Bar", !self.preferences.hide_status).clicked() {
                    self.preferences.hide_status = !self.preferences.hide_status;
                    self.save_preferences();
                    ui.close_menu();
                }
                if self.menu_check_item(ui, "Lock Toolbars", self.preferences.lock_toolbars).clicked() {
                    self.preferences.lock_toolbars = !self.preferences.lock_toolbars;
                    if self.preferences.lock_toolbars {
                        self.toolbar_drag = None;
                        self.toolbar_settle = None;
                    }
                    self.save_preferences();
                    ui.close_menu();
                }
            });
            ui.menu_button(tr("Folders"), |ui| self.folder_menu(ui));
            ui.menu_button(tr("Accounts"), |ui| self.account_menu(ui));
            ui.menu_button(tr("Help"), |ui| self.help_menu(ui, true));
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
        let label = tr(label);
        let label = label.as_ref();
        let enabled = self.enabled(action);
        let shortcut = match action {
            Action::Delete => "Del, Backspace",
            Action::Restore if !cfg!(target_os = "macos") => "Ctrl+Z",
            Action::Settings if cfg!(target_os = "macos") => "⌘,",
            Action::New if !cfg!(target_os = "macos") => "Ctrl+N",
            Action::Kill if !cfg!(target_os = "macos") => "Ctrl+K",
            Action::Edit if !cfg!(target_os = "macos") => "Ctrl+I",
            Action::Group if !cfg!(target_os = "macos") => "Ctrl+G",
            Action::Copy if !cfg!(target_os = "macos") => "Ctrl+D",
            _ => "",
        };
        let font = FontId::proportional(13.0);
        let content_width = if shortcut.is_empty() {
            160.0
        } else {
            ui.fonts(|fonts| {
                [label, shortcut].iter().map(|text| {
                    fonts.layout_no_wrap((*text).into(), font.clone(), Color32::WHITE).size().x
                }).sum::<f32>() + 60.0
            }).max(160.0)
        };
        let width = ui.available_width().max(content_width);
        let (rect, resp) = accessibility::menu_item(ui, width, 24.0, enabled, label);
        if enabled && (resp.hovered() || resp.has_focus()) {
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
            ui.visuals().text_color().gamma_multiply(0.45)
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
            font.clone(),
            text_color,
        );
        if !shortcut.is_empty() {
            ui.painter().text(
                pos2(rect.right() - 10.0, rect.center().y),
                Align2::RIGHT_CENTER,
                shortcut,
                font,
                ui.visuals().weak_text_color(),
            );
        }
        accessibility::paint_focus(ui, &resp);
        if enabled && resp.clicked() {
            self.act(ui.ctx(), action);
            ui.close_menu();
        }
    }

    fn paint_submenu_label(
        &self,
        ui: &mut Ui,
        response: &Response,
        expanded: bool,
        icon_key: Option<&str>,
        icon_override: Option<egui::TextureId>,
        label: &str,
    ) {
        let label = tr(label);
        let label = label.as_ref();
        accessibility::popup_trigger(response, label, expanded);
        accessibility::paint_focus(ui, response);
        let rect = response.rect;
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
        self.setup_wizard.is_some()
            || self.dialog.is_some()
            || self.msa_login.is_some()
            || self.launch_refresh_wait.is_some()
            || self.error.is_some()
            || self.modpack_install.is_some()
            || self.active_progress.is_some()
            || self.updater.download.is_some()
            || self.updater.exiting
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
            Action::New | Action::Settings | Action::Accounts => true,
            Action::Restore => self.store.has_instance_deletion(),
            Action::Kill => self.selected_instance().is_some_and(|instance| self.is_instance_running(instance)),
            Action::Launch => {
                !self.launch_preparation_active()
                    && self
                        .selected_instance()
                        .is_some_and(|instance| !instance.version.is_empty() && !self.instance_downloads.contains(&instance.id))
            }
            Action::Delete => {
                self.selected_instance()
                    .is_some_and(|instance| !self.instance_downloads.contains(&instance.id))
                    && !self
                        .resource_browser
                        .as_ref()
                        .is_some_and(|b| b.downloading)
            }
            _ => self.selected_instance().is_some(),
        }
    }

    fn menu_action(&mut self, ui: &mut Ui, icon_key: Option<&str>, label: &str) -> Response {
        use theme::stylesheet::WidgetState;
        let enabled = ui.is_enabled();
        let font = FontId::proportional(12.5);
        let text_w = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x;
        let state = WidgetState::default().with(WidgetState::DISABLED, !enabled);
        let base = self.active_theme.widget(&["QMenu"], Some("item"), state);
        let width = ui.available_width().max((29.0 + text_w + 13.0).ceil());
        let size = base.minimum.map_or(vec2(width, 24.0), |minimum| vec2(width, 24.0).max(minimum));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        let styled = self.active_theme.widget(&["QMenu"], Some("item"), state.with(WidgetState::HOVER, resp.hovered())
            .with(WidgetState::SELECTED, enabled && resp.hovered()));
        if let Some(fill) = styled.background {
            ui.painter().rect(rect, styled.radius.unwrap_or(CornerRadius::same(2)), fill, styled.stroke(Stroke::NONE), egui::StrokeKind::Inside);
        } else if enabled && resp.hovered() {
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
        let text_color = styled.foreground.unwrap_or(if !enabled {
            ui.visuals().weak_text_color()
        } else if resp.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        });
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
                "Launcher Data",
                "Launcher Logs",
                "Instances",
                "Instance Template",
                "Instance Icons",
                "Mods (Quick Access)",
                "Skins",
                "Auto Downloaded Java",
                "Widget Themes",
                "Icon Themes",
            ],
        );
        ui.set_width(width);
        ui.set_max_width(width);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        if self.folder_item(ui, "viewfolder", "Launcher Data").clicked() {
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
            self.folder_item(ui, "viewfolder", "Instance Template").clicked()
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
        if self.folder_item(ui, "centralmods", "Mods (Quick Access)").clicked() {
            let folder = self.preferences.mods_folder.clone();
            self.open_configured_folder(&folder, "mods");
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Skins").clicked() {
            let folder = self.preferences.skins_folder.clone();
            self.open_configured_folder(&folder, "skins");
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Auto Downloaded Java").clicked() {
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
        let label = tr(label);
        let label = label.as_ref();
        let content_width = ui.fonts(|fonts| {
            [label, shortcut].iter().map(|text| fonts.layout_no_wrap((*text).into(), FontId::proportional(13.0), Color32::WHITE).size().x).sum::<f32>()
        }) + 55.0;
        let width = ui.available_width().max(220.0).max(content_width);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.bg_fill);
        }
        let text_color = if !ui.is_enabled() {
            ui.visuals().weak_text_color()
        } else if resp.hovered() {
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
        self.account_menu_item_with_icon(ui, icon_key, None, checked, label, shortcut)
    }

    fn account_menu_item_with_icon(
        &mut self,
        ui: &mut Ui,
        icon_key: Option<&str>,
        icon_override: Option<egui::TextureId>,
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
            let backdrop = egui::Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), vec2(22.0,22.0));
            ui.painter().rect_filled(backdrop, 3.0, ui.visuals().selection.bg_fill);
        }
        let icon_rect = egui::Rect::from_min_size(
            pos2(rect.left() + 18.0, rect.center().y - 8.0),
            vec2(16.0, 16.0),
        );
        if let Some(tex_id) = icon_override {
            ui.painter().image(
                tex_id,
                icon_rect,
                egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else if let Some(key) = icon_key
            && let Some(tex) = self.artwork.glyphs.get(key)
        {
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
        let skins_dir = self.configured_folder(&self.preferences.skins_folder, "skins");
        let ctx = ui.ctx().clone();

        let accounts: Vec<Account> = self.accounts.clone();

        if accounts.is_empty() {
            ui.add_enabled_ui(false, |ui| {
                self.account_menu_item(ui, None, false, "No accounts added!", "");
            });
        }
        for (idx, account) in accounts.iter().enumerate() {
            let is_active = account.matches_key(&active);
            let state = self.account_runtime_state(account);
            let mut label = account.display_name(state);
            if self.account_in_use(account) {
                label.push_str(" (in use)");
            }
            let shortcut = if idx < 9 { format!("Ctrl+{}", idx + 1) } else { String::new() };
            let face_tex = self.artwork.account_face(&ctx, &skins_dir, account);
            let resp = self.account_menu_item_with_icon(
                ui,
                Some("steve"),
                face_tex,
                is_active,
                &label,
                &shortcut,
            );
            if resp.clicked() {
                changed_account = Some(account.account_key().to_owned());
                ui.close_menu();
            }
        }

        menu_separator(ui);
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

        let active_acct = self
            .accounts
            .iter()
            .find(|acc| acc.matches_key(&self.preferences.active_account))
            .cloned();
        let skins_enabled = active_acct.as_ref().is_some_and(|acc| self.can_manage_skins(acc));
        let skins_resp = ui
            .add_enabled_ui(skins_enabled, |ui| {
                self.account_menu_item(ui, Some("steve"), false, "Manage Skins...", "")
            })
            .inner;
        if skins_resp.clicked() && skins_enabled {
            let key = active_acct.map(|acc| acc.account_key().to_owned());
            self.open_skin_manager(ui.ctx(), key, false);
            ui.close_menu();
        }
        if self.account_menu_item(ui, Some("accounts"), false, "Manage Accounts...", "").clicked() {
            self.act(ui.ctx(), Action::Accounts);
            ui.close_menu();
        }
    }

    fn can_manage_skins(&self, account: &Account) -> bool {
        account.account_type == auth::AccountType::Msa
            && !self.account_in_use(account)
            && self.account_runtime_state(account) != auth::AccountState::Working
    }

    fn open_launcher_logs(&mut self) {
        if !self.shell_busy() {
            self.dialog = Some(Dialog::LauncherLogs(Box::new(
                instance_editor::LauncherLogsDraft::new(&self.store.root),
            )));
        }
    }

    fn clear_launcher_cache(&mut self) {
        if self.any_launch_active() || !self.instance_downloads.is_empty() {
            let spec = MessageBoxSpec::warning(
                "clear-metadata-running",
                "Error",
                "Wait for Minecraft to finish before clearing the metadata cache.",
            )
            .with_buttons([MessageButton::ok()])
            .with_default("ok");
            self.open_message_box(spec, MessageContinuation::None);
            return;
        }
        self.world_join_support.clear();
        self.editor_tab_caches = EditorTabCaches::default();
        rich_text::clear_image_cache();
        match crate::services::meta::clear_download_cache(&self.store.root) {
            Ok(()) => {
                self.versions.clear();
                self.news_articles.clear();
                self.news_checked = false;
                self.flash.clear();
            }
            Err(error) => self.show_error_box(
                "Error",
                MessageBoxIcon::Warning,
                format!("Metadata cache clear failed. Close the launcher before removing cache files manually.\n\n{error:#}"),
            ),
        }
    }

    fn help_menu(&mut self, ui: &mut Ui, include_update_action: bool) {
        let about = tr_args("About %1", &[crate::build_config::APP_DISPLAY_NAME]);
        let width = compact_menu_width(
            ui,
            &[
                "Check for Updates…",
                "Clear Metadata Cache",
                "Report a Bug or Suggest a Feature",
                "View logs",
                "Matrix Space",
                "Discord Guild",
                "Subreddit",
                "More News...",
                "Prism Launcher Wiki",
                &about,
            ],
        );
        ui.set_width(width);
        ui.set_max_width(width);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        if self.menu_action(ui, Some("refresh"), "Clear Metadata Cache").clicked() {
            self.clear_launcher_cache();
            ui.close_menu();
        }
        if let Some(url) = endpoints::support_url(BUG_REPORT_LINK.0, BUG_REPORT_LINK.1)
            && self.menu_action(ui, Some("bug"), "Report a Bug or Suggest a Feature").clicked()
        {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            ui.close_menu();
        }
        if self.menu_action(ui, Some("log"), "View logs").clicked() {
            self.open_launcher_logs();
            ui.close_menu();
        }
        menu_separator(ui);
        let mut has_community_actions = false;
        for (key, default, icon, label) in COMMUNITY_LINKS {
            if let Some(url) = endpoints::support_url(key, default) {
                has_community_actions = true;
                if self.menu_action(ui, Some(icon), label).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    ui.close_menu();
                }
            }
        }
        if has_community_actions {
            menu_separator(ui);
        }
        if self.menu_action(ui, Some("news"), "More News...").clicked() {
            self.dialog = Some(Dialog::News { selected: 0, show_articles: true });
            ui.close_menu();
        }
        if include_update_action && endpoints::updater_releases_api().is_ok()
            && ui.add_enabled_ui(self.updater.can_check(), |ui| {
                self.menu_action(ui, Some("checkupdate"), "Check for Updates…")
            }).inner.clicked()
        {
            self.trigger_manual_update_check(ui.ctx());
            ui.close_menu();
        }
        if self.menu_action(ui, Some("help"), "Prism Launcher Wiki").clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(WIKI));
            ui.close_menu();
        }
        menu_separator(ui);
        if self.menu_action(ui, Some("about"), &about).clicked() {
            self.dialog = Some(Dialog::About(AboutTab::About));
            ui.close_menu();
        }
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
            if self.preferences.lock_toolbars {
                self.toolbar_drag = None;
                self.toolbar_settle = None;
            }
            changed = true;
            ui.close_menu();
        }

        if changed {
            self.save_preferences();
        }
    }

    fn render_toolbar_grip(&mut self, ui: &mut Ui, toolbar: DockToolbar, horizontal_bar: bool) {
        let id = Id::new(("toolbar_grip", toolbar));
        let dragging = self
            .toolbar_drag
            .as_ref()
            .is_some_and(|drag| drag.toolbar == toolbar);
        let grip_resp = toolbar_drag_handle(ui, id, horizontal_bar, dragging);
        let show_menu = widgets::instance_context_menu_requested(&grip_resp) || (grip_resp.clicked() && grip_resp.interact_pointer_pos().is_none());
        widgets::instance_context_menu(ui, &grip_resp, show_menu, |ui| self.toolbar_context_menu(ui));
        if !self.shell_busy() && grip_resp.drag_started_by(egui::PointerButton::Primary) {
            let pointer_pos = grip_resp
                .interact_pointer_pos()
                .or_else(|| ui.ctx().pointer_latest_pos())
                .unwrap_or_else(|| grip_resp.rect.center());
            let now = Instant::now();
            let icons = self.floating_toolbar_icons(toolbar);
            self.toolbar_settle = None;
            self.toolbar_drag = Some(ToolbarDragState {
                toolbar,
                grip_pos: grip_resp.rect.center(),
                pointer_pos,
                original_area: self.preferences.toolbar_area(toolbar),
                started_at: now,
                last_frame_at: now,
                animated_preview: None,
                preview_opacity: 0.0,
                icons,
            });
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
                    self.render_toolbar_grip(ui, DockToolbar::Main, true);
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
                toolbar_menu(ui, "toolbar-help", &help, |ui| self.help_menu(ui, false));
                let update_btn = ui.add_enabled_ui(self.updater.can_check(), |ui| {
                    top_button(ui, &self.artwork, "checkupdate", "Update")
                }).inner;
                update_btn.context_menu(|ui| self.toolbar_context_menu(ui));
                if update_btn.clicked() {
                    self.trigger_manual_update_check(ui.ctx());
                }
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), TOOLBAR_ROW_HEIGHT),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if self.gamescope {
                            let close = top_button(ui, &self.artwork, "status-bad", "Close Window");
                            close.context_menu(|ui| self.toolbar_context_menu(ui));
                            if close.clicked() {
                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                        let account = self
                            .accounts
                            .iter()
                            .find(|account| account.matches_key(&self.preferences.active_account))
                            .cloned();
                        let skins_dir = self.configured_folder(&self.preferences.skins_folder, "skins");
                        let face_tex = account
                            .as_ref()
                            .and_then(|acc| self.artwork.account_face(ui.ctx(), &skins_dir, acc));
                        let (icon, label_owned) = account.as_ref().map_or(
                            ("noaccount", "Accounts".to_owned()),
                            |account| {
                                let state = self.account_runtime_state(account);
                                ("steve", account.display_name(state))
                            },
                        );
                        let accounts = top_dropdown_button_with_icon(
                            ui,
                            &self.artwork,
                            icon,
                            face_tex,
                            &label_owned,
                        );
                        if account.is_some() {
                            ui.ctx().accesskit_node_builder(accounts.id, |node| {
                                node.set_label(format!("Accounts, {label_owned}"));
                            });
                        }
                        accounts.context_menu(|ui| self.toolbar_context_menu(ui));
                        toolbar_menu(ui, "toolbar-accounts", &accounts, |ui| {
                            self.account_menu(ui)
                        });
                    },
                );
            },
        );
    }

    fn finish_instance_action_response(
        &mut self,
        ui: &mut Ui,
        resp: &Response,
        key: &str,
        action: Action,
        enabled: bool,
        is_dropdown: bool,
    ) {
        resp.context_menu(|ui| self.toolbar_context_menu(ui));
        let arrow_clicked = is_dropdown
            && (resp.clicked() && resp.interact_pointer_pos().is_some_and(|pos| pos.x >= resp.rect.right() - 16.0)
                || accessibility::has_action(resp, egui::accesskit::Action::ShowContextMenu)
                || (resp.has_focus() && ui.input_mut(|input| input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowDown))));
        if is_dropdown && enabled {
            let popup_id = ui.make_persistent_id(("instance-action", key));
            if arrow_clicked {
                ui.memory_mut(|memory| memory.toggle_popup(popup_id));
            }
            let expanded = ui.memory(|memory| memory.is_popup_open(popup_id));
            ui.ctx().accesskit_node_builder(resp.id, |node| {
                node.set_has_popup(egui::accesskit::HasPopup::Menu);
                node.set_expanded(expanded);
                node.add_action(egui::accesskit::Action::ShowContextMenu);
            });
            widgets::popup_menu_below_widget(
                ui,
                popup_id,
                resp,
                egui::PopupCloseBehavior::CloseOnClick,
                |ui| self.instance_action_menu(ui, action),
            );
        }
        if resp.clicked() && !arrow_clicked {
            self.act(ui.ctx(), action);
        }
    }

    fn instance_tools(&mut self, ui: &mut Ui, orientation_area: ToolbarArea) {
        if orientation_area.is_horizontal() {
            self.instance_tools_horizontal(ui);
            return;
        }
        let bg_resp = ui.interact(ui.max_rect(), ui.id().with("sidebar_bg"), Sense::click());
        bg_resp.context_menu(|ui| self.toolbar_context_menu(ui));
        ui.spacing_mut().item_spacing.y = 0.0;
        if !self.preferences.lock_toolbars {
            self.render_toolbar_grip(ui, DockToolbar::Instance, false);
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
                    icon_resp.widget_info(|| egui::WidgetInfo::labeled(
                        egui::WidgetType::Button, icon_resp.enabled() && selected.is_some(), "Change instance icon",
                    ));
                    if selected.is_some() && (icon_resp.hovered() || icon_resp.has_focus()) {
                        paint_sidebar_info_highlight(ui, slot);
                    }
                    accessibility::paint_focus(ui, &icon_resp);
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
                        icon_resp.on_hover_text(tr("Click to change icon"));
                        let renaming_here = self
                            .inline_rename
                            .as_ref()
                            .is_some_and(|rename| rename.instance_id == instance.id);
                        let name_size = vec2((ui.available_width() - 4.0).max(1.0), 20.0);
                        let (name_rect, name_resp) = ui.allocate_exact_size(name_size, Sense::click());
                        name_resp.widget_info(|| egui::WidgetInfo::labeled(
                            egui::WidgetType::Button, name_resp.enabled(), format!("Rename {}", instance.name),
                        ));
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
                        if name_resp.on_hover_text(tr("Click to rename")).clicked() {
                            self.act(ui.ctx(), Action::Rename);
                        }
                    } else {
                        ui.add(
                            egui::Label::new(RichText::new(tr("No Instance Selected")).weak())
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
                    ("viewfolder", "Folder", Action::Folder, !cfg!(windows)),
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
                        self.finish_instance_action_response(ui, &resp, key, action, enabled, is_dropdown);
                    });
                }
            });
    }

    fn instance_tools_horizontal(&mut self, ui: &mut Ui) {
        #[derive(Clone, Copy)]
        enum HorzEntry {
            Separator,
            Action {
                key: &'static str,
                label: &'static str,
                action: Action,
                is_dropdown: bool,
                use_instance_icon: bool,
            },
        }

        let bg_resp = ui.interact(ui.max_rect(), ui.id().with("sidebar_bg"), Sense::click());
        bg_resp.context_menu(|ui| self.toolbar_context_menu(ui));

        let selected = self.selected_instance().cloned();
        let inst_icon_key = selected.as_ref().map_or("grass-disabled", |inst| {
            match inst.icon.as_str() {
                "" | "default" => "grass",
                key => key,
            }
        });
        let inst_icon_tex = self
            .artwork
            .instance_icon_texture(ui.ctx(), &self.store.root, inst_icon_key, 16.0);

        const ENTRIES: &[HorzEntry] = &[
            HorzEntry::Action {
                key: "rename",
                label: "Rename",
                action: Action::Rename,
                is_dropdown: false,
                use_instance_icon: false,
            },
            HorzEntry::Action {
                key: "grass",
                label: "Change Icon",
                action: Action::Icon,
                is_dropdown: false,
                use_instance_icon: true,
            },
            HorzEntry::Separator,
            HorzEntry::Action {
                key: "launch",
                label: "Launch",
                action: Action::Launch,
                is_dropdown: true,
                use_instance_icon: false,
            },
            HorzEntry::Action {
                key: "status-bad",
                label: "Kill",
                action: Action::Kill,
                is_dropdown: false,
                use_instance_icon: false,
            },
            HorzEntry::Separator,
            HorzEntry::Action {
                key: "settings",
                label: "Edit",
                action: Action::Edit,
                is_dropdown: false,
                use_instance_icon: false,
            },
            HorzEntry::Action {
                key: "tag",
                label: "Change Group",
                action: Action::Group,
                is_dropdown: false,
                use_instance_icon: false,
            },
            HorzEntry::Action {
                key: "viewfolder",
                label: "Folder",
                action: Action::Folder,
                is_dropdown: !cfg!(windows),
                use_instance_icon: false,
            },
            HorzEntry::Action {
                key: "export",
                label: "Export",
                action: Action::Export,
                is_dropdown: true,
                use_instance_icon: false,
            },
            HorzEntry::Action {
                key: "copy",
                label: "Copy",
                action: Action::Copy,
                is_dropdown: false,
                use_instance_icon: false,
            },
            HorzEntry::Action {
                key: "delete",
                label: "Delete",
                action: Action::Delete,
                is_dropdown: false,
                use_instance_icon: false,
            },
            HorzEntry::Action {
                key: "shortcut",
                label: "Create Shortcut",
                action: Action::Shortcut,
                is_dropdown: false,
                use_instance_icon: false,
            },
        ];

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Button, FontId::proportional(12.5));
                ui.spacing_mut().item_spacing.x = 2.0;
                if !self.preferences.lock_toolbars {
                    self.render_toolbar_grip(ui, DockToolbar::Instance, true);
                    ui.add_space(2.0);
                }

                let widths: Vec<f32> = ENTRIES
                    .iter()
                    .map(|entry| match *entry {
                        HorzEntry::Separator => 5.0,
                        HorzEntry::Action {
                            key,
                            label,
                            is_dropdown,
                            use_instance_icon,
                            ..
                        } => {
                            let has_icon = (use_instance_icon && inst_icon_tex.is_some())
                                || self.artwork.glyphs.contains_key(key);
                            let arrow = if is_dropdown {
                                DropdownArrow::SolidTriangleRight
                            } else {
                                DropdownArrow::None
                            };
                            toolbar_button_width(ui, has_icon, label, 16.0, 4.0, 4.0, arrow)
                        }
                    })
                    .collect();

                let avail = ui.available_width();
                let item_gap = ui.spacing().item_spacing.x;
                let total_w: f32 = widths.iter().sum::<f32>()
                    + item_gap * widths.len().saturating_sub(1) as f32;

                let mut cutoff = ENTRIES.len();
                if total_w > avail + 0.5 {
                    let budget = (avail - 26.0).max(0.0);
                    let mut used = 0.0_f32;
                    cutoff = 0;
                    for (idx, &w) in widths.iter().enumerate() {
                        let gap = if idx > 0 { item_gap } else { 0.0 };
                        if used + gap + w <= budget {
                            used += gap + w;
                            cutoff = idx + 1;
                        } else {
                            break;
                        }
                    }
                    while cutoff > 0 && matches!(ENTRIES[cutoff - 1], HorzEntry::Separator) {
                        cutoff -= 1;
                    }
                }

                for entry in &ENTRIES[..cutoff] {
                    match *entry {
                        HorzEntry::Separator => {
                            ui.add_space(1.0);
                            vertical_separator(ui, 20.0);
                            ui.add_space(1.0);
                        }
                        HorzEntry::Action {
                            key,
                            label,
                            action,
                            is_dropdown,
                            use_instance_icon,
                        } => {
                            let enabled = self.enabled(action);
                            let icon_override = if use_instance_icon { inst_icon_tex } else { None };
                            let arrow = if is_dropdown {
                                DropdownArrow::SolidTriangleRight
                            } else {
                                DropdownArrow::None
                            };
                            ui.add_enabled_ui(enabled, |ui| {
                                let resp = top_small_button_with_icon(
                                    ui,
                                    &self.artwork,
                                    key,
                                    icon_override,
                                    label,
                                    arrow,
                                );
                                self.finish_instance_action_response(
                                    ui,
                                    &resp,
                                    key,
                                    action,
                                    enabled,
                                    is_dropdown,
                                );
                            });
                        }
                    }
                }

                if cutoff < ENTRIES.len() {
                    let overflow = &ENTRIES[cutoff..];
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), 24.0),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            let more_resp = top_small_button_with_icon(
                                ui,
                                &self.artwork,
                                "",
                                None,
                                "»",
                                DropdownArrow::None,
                            );
                            more_resp.context_menu(|ui| self.toolbar_context_menu(ui));
                            let menu_id = more_resp.id.with("instance-toolbar-overflow");
                            let mut menu = egui::menu::BarState::load(ui.ctx(), menu_id);
                            menu.bar_menu(&more_resp, |ui| {
                                    ui.set_width(180.0);
                                    for item in overflow {
                                        match *item {
                                            HorzEntry::Separator => {
                                                ui.separator();
                                            }
                                            HorzEntry::Action {
                                                key,
                                                label,
                                                action,
                                                is_dropdown: true,
                                                ..
                                            } => {
                                                ui.add_enabled_ui(self.enabled(action), |ui| {
                                                    let row = ui.menu_button("", |ui| self.instance_action_menu(ui, action));
                                                    self.paint_submenu_label(ui, &row.response, row.inner.is_some(), Some(key), None, label);
                                                });
                                            }
                                            HorzEntry::Action {
                                                label,
                                                action,
                                                use_instance_icon,
                                                ..
                                            } => {
                                                let icon_ovr = if use_instance_icon {
                                                    inst_icon_tex
                                                } else {
                                                    None
                                                };
                                                self.action_item_with_icon_override(
                                                    ui,
                                                    label,
                                                    action,
                                                    icon_ovr,
                                                );
                                            }
                                        }
                                    }
                            });
                            menu.store(ui.ctx(), menu_id);
                        },
                    );
                }
            },
        );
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
        if ui.add_enabled_ui(minecraft::supports_demo(&instance.version), |ui| {
            self.menu_item_with_shortcut(ui, false, "Launch Demo", "Ctrl+Alt+O").clicked()
        }).inner {
            self.launch_demo(instance.clone(), None);
            ui.close_menu();
        }

        let mut launch_target_profile = None;
        if self.accounts.len() > 1 {
            let accounts = self.accounts.clone();
            let active = self.preferences.active_account.clone();
            let skins_dir = self.configured_folder(&self.preferences.skins_folder, "skins");
            let ctx = ui.ctx().clone();
            ui.menu_button(tr("Launch As"), |ui| {
                for account in accounts {
                    let is_active = account.matches_key(&active);
                    let state = self.account_runtime_state(&account);
                    let label = account.display_name(state);
                    let face_tex = self.artwork.account_face(&ctx, &skins_dir, &account);
                    if self
                        .account_menu_item_with_icon(ui, Some("steve"), face_tex, is_active, &label, "")
                        .clicked()
                    {
                        launch_target_profile = Some(account.account_key().to_owned());
                        ui.close_menu();
                    }
                }
            });
        }
        if let Some(profile) = launch_target_profile {
            self.launch_with_target(ui.ctx(), instance.clone(), None, Some(&profile));
        }

        ui.add_space(2.0);
        ui.separator();
        ui.add_space(2.0);
        ui.label(RichText::new(tr("Profilers")).small());

        let selected_profiler = instance.profiler().unwrap_or_default();
        for (key, label) in [("", "No Profiler"), ("generic", "Generic"), ("jprofiler", "JProfiler"), ("jvisualvm", "VisualVM")] {
            // Match External Tools for picker availability. Launch preflight
            // still validates the attach executable and its configured port.
            let available = if key == "jprofiler" {
                settings_dialog::validate_profiler_path("JProfiler", &self.preferences.jprofiler_path)
            } else {
                self.preferences.configured_profiler(key).map(|_| ()).map_err(|error| error.to_string())
            };
            let mut response = ui.add_enabled_ui(available.is_ok(), |ui| {
                self.menu_item_with_shortcut(ui, selected_profiler == key, label, "")
            }).inner;
            if let Err(error) = available {
                response = response.on_disabled_hover_text(error.to_string());
            }
            if response.clicked() {
                if let Err(error) = self.store.set_instance_profiler(&instance, key) {
                    self.show_error(error);
                }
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

    fn instance_folder_submenu(&mut self, ui: &mut Ui) {
        // The audited Windows 12.0.0 release exposes only the root folder action.
        if cfg!(windows) {
            self.action_item(ui, "Folder", Action::Folder);
            return;
        }
        ui.add_enabled_ui(self.enabled(Action::Folder), |ui| {
            let menu = ui.menu_button("", |ui| self.instance_action_menu(ui, Action::Folder));
            self.paint_submenu_label(ui, &menu.response, menu.inner.is_some(), Some("viewfolder"), None, "Folder");
        });
    }

    fn instance_folders_menu(&mut self, ui: &mut Ui, instance: &Instance) {
        for (label, suffix) in [
            ("Instance Data", None),
            (".minecraft", Some("")),
            ("Mods", Some("mods")),
            ("Mod Configs", Some("config")),
            ("Screenshots", Some("screenshots")),
        ] {
            if self.menu_action(ui, Some("viewfolder"), label).clicked() {
                let folder = self.open_instance_folder_path(instance, suffix);
                match folder {
                    Ok(path) => self.open(&path),
                    Err(error) => self.show_error(error),
                }
                ui.close_menu();
                break;
            }
        }
    }

    fn open_instance_folder_path(&self, instance: &Instance, game_subfolder: Option<&str>) -> Result<PathBuf> {
        let root = self.store.checked_instance(instance)?;
        let Some(suffix) = game_subfolder else {
            return Ok(root);
        };
        let game = instance.checked_game_dir()?;
        let path = if suffix.is_empty() { game } else { game.join(suffix) };
        fs::create_dir_all(&path)
            .with_context(|| format!("Create instance folder {}", path.display()))?;
        Ok(path)
    }

    fn instance_action_menu(&mut self, ui: &mut Ui, action: Action) {
        match action {
            Action::Folder => {
                if let Some(instance) = self.selected_instance().cloned() {
                    self.instance_folders_menu(ui, &instance);
                }
            }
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
                            if self.any_launch_active()
                                || self.modpack_install.is_some()
                                || self.active_progress.is_some()
                                || self
                                    .resource_browser
                                    .as_ref()
                                    .is_some_and(|b| b.downloading)
                                || self
                                    .resource_update_dialog
                                    .as_ref()
                                    .is_some_and(|u| u.applying)
                            {
                                ui.spinner();
                            }
                            let status = if !self.flash.is_empty() {
                                self.flash.clone()
                            } else if let Some(instance) = self.selected_instance() {
                                localization::statusbar(
                                    &instance,
                                    self.preferences.show_time_spent,
                                    self.selected_duration_hours,
                                )
                            } else {
                                tr("No instance selected").into_owned()
                            };
                            let status = tr(&status);
                            let response = ui.add(egui::Label::new(status.as_ref()).truncate());
                            accessibility::status(&response, &status, true);
                            response.on_hover_text(status);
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
                                localization::duration(total_playtime, self.preferences.durations_in_hours)
                            };
                            let text = tr_args("Total playtime: %1", &[&playtime]);
                            let response = ui.add(egui::Label::new(RichText::new(&text).size(12.0)).truncate());
                            accessibility::status(&response, &text, false);
                            response.on_hover_text(text);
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
                    self.render_toolbar_grip(ui, DockToolbar::News, true);
                    ui.add_space(2.0);
                } else {
                    ui.add_space(4.0);
                }

                let width = ui.available_width();
                if let Some(news) = self.news_articles.first() {
                    let more_width = 92.0;
                    let headline_width = (width - more_width - ui.spacing().item_spacing.x).max(0.0);
                    let headline = icon_button(ui, &self.artwork, "news", &news.title, vec2(headline_width, 24.0), 16.0);
                    if headline.clicked() {
                        self.dialog = Some(Dialog::News { selected: 0, show_articles: true });
                    }
                    headline.context_menu(|ui| self.toolbar_context_menu(ui));
                    let more = icon_button(ui, &self.artwork, "news", "More News", vec2(more_width, 24.0), 16.0);
                    if more.clicked() {
                        self.dialog = Some(Dialog::News { selected: 0, show_articles: true });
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


    fn instance_grid(&mut self, ui: &mut Ui) {
        use egui::accesskit::{Action as AccessAction, Role};

        let styled = self.active_theme.scoped_widget(&["QWidget"], &[theme::stylesheet::WidgetAncestor {
            classes: &["QWidget", "QMainWindow"],
            name: Some("MainWindow"),
            state: theme::stylesheet::WidgetState::default(),
        }], None, Some("centralWidget"), theme::stylesheet::WidgetState::default());
        let fill = styled.background.unwrap_or(ui.visuals().extreme_bg_color);
        let mut group_drop = None;
        Frame::new()
            .fill(fill)
            .show(ui, |ui| {
                if styled.has_gradient() {
                    styled.paint_background(ui.painter(), ui.available_rect_before_wrap(), 0, fill);
                }
                if let Some(texture) = styled.image.as_deref().and_then(|path| theme::stylesheet::image_texture(ui.ctx(), path)) {
                    ui.painter().image(texture.id(), ui.available_rect_before_wrap(),
                        egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0,1.0)), Color32::WHITE);
                }
                if self.instances.is_empty() {
                    let (grid_rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click());
                    resp.widget_info(|| egui::WidgetInfo::labeled(
                        egui::WidgetType::Label, resp.enabled(), "Welcome. Use Add Instance to get started.",
                    ));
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
                let grid = ui.id().with("instance_grid_accessibility");
                let ctx = ui.ctx().clone();
                accessibility::container(&ctx, grid, Role::Grid, "Instances");
                ctx.with_accessibility_parent(grid, || {
                    egui::ScrollArea::vertical()
                        .id_salt("instances_grid_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            Frame::new().inner_margin(Margin::same(5)).show(ui, |ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                                let grouped = Arc::clone(self.instance_groups.get_or_init(|| {
                                    let mut grouped = BTreeMap::<String, Vec<usize>>::new();
                                    for (index, instance) in self.instances.iter().enumerate() {
                                        match grouped.get_mut(instance.group.as_str()) {
                                            Some(indices) => indices.push(index),
                                            None => {
                                                grouped.insert(instance.group.clone(), vec![index]);
                                            }
                                        }
                                    }
                                    Arc::new(grouped)
                                }));
                                let tile_width = ui.available_width().min(100.0);
                                let spacing = ui.spacing().item_spacing.x;
                                let columns = (ui.available_width() / (tile_width + spacing)).floor().max(1.0) as usize;
                                let visible_groups = || grouped.iter().filter(|(group, _)| !self.collapsed.contains(*group));
                                let row_count = visible_groups().map(|(_, entries)| entries.len().div_ceil(columns)).sum();
                                let max_columns = visible_groups().map(|(_, entries)| columns.min(entries.len())).max().unwrap_or(0);
                                ctx.accesskit_node_builder(grid, |node| {
                                    node.set_row_count(row_count);
                                    node.set_column_count(max_columns);
                                });
                                let navigation = [egui::Key::ArrowUp, egui::Key::ArrowDown, egui::Key::ArrowLeft,
                                    egui::Key::ArrowRight, egui::Key::Home, egui::Key::End];
                                if ui.is_enabled() && !self.shell_busy() && self.inline_rename.is_none()
                                    && ui.input(|input| navigation.iter().any(|key| input.key_pressed(*key)))
                                    && ui.memory(|memory| memory.focused().is_none_or(|focused| {
                                        focused == background.id || self.instances.iter().any(|instance| {
                                            focused == Id::new(("instance_tile", &instance.id))
                                        })
                                    }))
                                    && let Some(key) = ui.input_mut(|input| navigation.into_iter()
                                        .find(|key| input.consume_key(egui::Modifiers::NONE, *key)))
                                {
                                    let rows: Vec<_> = grouped.iter().filter(|(group, _)| !self.collapsed.contains(*group))
                                        .flat_map(|(_, indices)| indices.chunks(columns)).collect();
                                    let current = self.instances.iter().position(|instance| Some(&instance.id) == self.selected.as_ref());
                                    if let Some(index) = grid_move(&rows, current, &mut self.grid_preferred_column, key) {
                                        let id = self.instances[index].id.clone();
                                        self.select(id.clone());
                                        self.grid_focus_scroll = Some(id);
                                    }
                                }
                                let mut row_index = 0;
                                for (group, indices) in grouped.iter() {
                                    let collapsed = self.collapsed.contains(group);
                                    let label = if group.is_empty() { "Ungrouped" } else { group };
                                    let group_node = grid.with(group);
                                    accessibility::container(&ctx, group_node, Role::RowGroup, label);
                                    ctx.with_accessibility_parent(group_node, || {
                                        let group_icon = self.group_icons.get(group);
                                        let response = instance_group_header(
                                            ui, label, collapsed, group_icon.is_some(), |ui, rect| {
                                                if let Some(icon) = group_icon {
                                                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                                                    child.set_clip_rect(ui.clip_rect().intersect(rect));
                                                    self.artwork.instance_icon(&mut child, &self.store.root, icon, rect.width());
                                                }
                                            },
                                        );
                                        let show_menu = widgets::instance_context_menu_requested(&response);
                                        widgets::instance_context_menu(ui, &response, show_menu, |ui| self.instance_grid_menu(ui, Some(group)));
                                        if group_drop.is_none() {
                                            group_drop = self.instance_group_drop(ui, &response, group);
                                        }
                                        let group_action = if collapsed { AccessAction::Expand } else { AccessAction::Collapse };
                                        if response.clicked() || accessibility::has_action(&response, group_action) {
                                            match self.store.set_group_collapsed(group, !collapsed) {
                                                Ok(()) if collapsed => {
                                                    self.collapsed.remove(group);
                                                }
                                                Ok(()) => {
                                                    self.collapsed.insert(group.clone());
                                                    if self.selected_instance().is_some_and(|item| item.group == *group) {
                                                        self.selected = None;
                                                        self.inline_rename = None;
                                                        self.grid_focus_scroll = None;
                                                    }
                                                }
                                                Err(error) => self.show_error(error.context("Saving group visibility")),
                                            }
                                        }
                                        if collapsed {
                                            return;
                                        }
                                        let body = ui.scope_builder(egui::UiBuilder::new().id_salt(("group_body", group)).sense(Sense::click()), |ui| {
                                            ui.set_min_width(ui.available_width());
                                            for row in indices.chunks(columns) {
                                                let row_node = group_node.with(row[0]);
                                                ctx.accesskit_node_builder(row_node, |node| {
                                                    node.set_role(Role::Row);
                                                    node.set_row_index(row_index);
                                                });
                                                ctx.with_accessibility_parent(row_node, || {
                                                    ui.horizontal_top(|ui| {
                                                        for (column, &index) in row.iter().enumerate() {
                                                            self.instance_tile(ui, index, tile_width, (row_index, column));
                                                        }
                                                    });
                                                });
                                                row_index += 1;
                                            }
                                        }).response;
                                        body.context_menu(|ui| self.instance_grid_menu(ui, Some(group)));
                                        if group_drop.is_none() {
                                            group_drop = self.instance_group_drop(ui, &body, group);
                                        }
                                        ui.add_space(6.0);
                                    });
                                }
                            });
                        });
                });
            });
        if let Some((id, group)) = group_drop
            && let Some(instance) = self.instances.iter().find(|instance| instance.id == id)
        {
            match self.store.set_group(instance, &group) {
                Ok(()) => {
                    self.reload();
                    self.select(id);
                }
                Err(error) => self.show_error(error.context("Move instance to group")),
            }
        }
    }

    fn instance_group_drop(&self, ui: &Ui, target: &Response, group: &str) -> Option<(String, String)> {
        if !ui.is_enabled() || self.shell_busy() {
            return None;
        }
        let dragged = target.dnd_hover_payload::<InstanceDrag>()?;
        let source = self.instances.iter().find(|instance| instance.id == dragged.0)?;
        if source.group == group || self.is_instance_running(source) || self.instance_downloads.contains(&source.id) {
            return None;
        }
        ui.painter().rect_stroke(target.rect, 2.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside);
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        target.dnd_release_payload::<InstanceDrag>().map(|instance| (instance.0.clone(), group.to_owned()))
    }

    fn instance_grid_menu(&mut self, ui: &mut Ui, group: Option<&str>) {
        let label = match group {
            None => "Prism Launcher",
            Some("") => "Ungrouped",
            Some(name) => name,
        };
        ui.add_enabled(false, egui::Label::new(RichText::new(label).strong()));
        ui.separator();
        if ui.button(tr("Create instance")).clicked() {
            let group = group.filter(|group| !group.is_empty())
                .unwrap_or(&self.preferences.last_new_instance_group);
            self.open_new_instance(ui.ctx(), group.to_owned());
            ui.close_menu();
        }
        let Some(group) = group.filter(|group| !group.is_empty()) else { return };
        if ui.button(tr("Delete group")).clicked() {
            self.dialog = Some(Dialog::DeleteGroup { group: group.to_owned(), focus: true });
            ui.close_menu();
        }
        if ui.button(tr("Rename group")).clicked() {
            self.dialog = Some(Dialog::RenameGroup { group: group.to_owned(), name: group.to_owned(), focus: true });
            ui.close_menu();
        }
        if ui.button(tr("Change group icon")).clicked() {
            self.choose_group_icon(group);
            ui.close_menu();
        }
        if self.group_icons.contains_key(group) && ui.button(tr("Delete group icon")).clicked() {
            self.remove_group_icon(group);
            ui.close_menu();
        }
    }

    fn instance_tile(&mut self, ui: &mut Ui, index: usize, tile_width: f32, position: (usize, usize)) {
        const ICON_HEIGHT: f32 = 53.0;
        const LABEL_HEIGHT: f32 = 22.0;
        let Some(instance) = self.instances.get(index) else {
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
        let wrap_width = if renaming {
            (tile_width - 8.0).max(24.0)
        } else {
            (tile_width - 6.0).max(1.0)
        };
        // Measure even offscreen labels so wrapped rows keep their height while scrolling.
        let mut layout = egui::text::LayoutJob::simple(
            display_name.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            Color32::PLACEHOLDER,
            wrap_width,
        );
        layout.halign = Align::Center;
        let name = ui.fonts(|fonts| fonts.layout_job(layout));
        let label_height = if name.rows.len() > 1 {
            (name.size().y + 6.0).max(LABEL_HEIGHT)
        } else {
            LABEL_HEIGHT
        };
        let (_, rect) = ui.allocate_space(vec2(tile_width, ICON_HEIGHT + label_height));
        if renaming
            && let Some(rename) = &mut self.inline_rename
            && rename.scroll_to
        {
            ui.scroll_to_rect(rect, Some(Align::Center));
            rename.scroll_to = false;
        }
        let id = Id::new(("instance_tile", &instance.id));
        let hit_rect = if renaming {
            egui::Rect::from_min_max(rect.min, pos2(rect.max.x, rect.min.y + ICON_HEIGHT))
        } else {
            rect
        };
        let can_drag = self.inline_rename.is_none() && !self.shell_busy()
            && !self.is_instance_running(instance) && !self.instance_downloads.contains(&instance.id);
        let cell = id.with("grid_cell");
        let ctx = ui.ctx().clone();
        ctx.accesskit_node_builder(cell, |node| {
            node.set_role(egui::accesskit::Role::Cell);
            node.set_row_index(position.0);
            node.set_column_index(position.1);
        });
        let response = ctx.with_accessibility_parent(cell, || {
            ui.interact(hit_rect, id, if can_drag { Sense::click_and_drag() } else { Sense::click() })
        });
        if can_drag && response.drag_started_by(egui::PointerButton::Primary) {
            response.dnd_set_drag_payload(InstanceDrag(instance.id.clone()));
        }
        if self.grid_focus_scroll.as_deref() == Some(&instance.id) {
            response.request_focus();
            response.scroll_to_me(None);
            self.grid_focus_scroll = None;
        }
        let selected = self.selected.as_ref() == Some(&instance.id);
        let mut committed_rename: Option<String> = None;
        // Tiles scrolled out of view are still registered above (so keyboard focus keeps
        // working) but are not painted, which also avoids decoding their icons.
        if renaming || ui.is_rect_visible(rect) {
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
            let label_rect = egui::Rect::from_min_max(rect.min + vec2(0.0, ICON_HEIGHT), rect.max);
            if renaming {
                let editor_fill = self.active_theme.active.base;
                let (focus_accent, _, _) = self.editor_accent_colors(content.visuals());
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
                    let mut output = egui::TextEdit::multiline(&mut rename.text)
                        .id_salt(("inline_instance_rename", &instance.id))
                        .frame(false)
                        .desired_rows(1)
                        .return_key(None)
                        .horizontal_align(Align::Center)
                        .vertical_align(Align::Center)
                        .margin(Margin::symmetric(2, 2))
                        .desired_width((label_rect.width() - 4.0).max(16.0))
                        .char_limit(128)
                        .show(&mut editor_ui);
                    rename.text.retain(|ch| !matches!(ch, '\r' | '\n'));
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
                    if !editor_ui.is_enabled() {
                        self.inline_rename = Some(rename);
                    } else {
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
                                committed_rename = Some(trimmed.to_owned());
                            }
                        } else {
                            self.inline_rename = Some(rename);
                        }
                    }
                }
            } else {
                let (fill, text) = if selected {
                    self.active_theme.highlight_colors()
                } else {
                    (
                        self.active_theme.active.window.gamma_multiply_u8(160),
                        self.active_theme.active.text,
                    )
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

        // UI Automation exposes the selection pattern for list items. Keep the
        // grid coordinates on the surrounding cell and selection on this control.
        accessibility::selectable(&response, egui::accesskit::Role::ListItem, &instance.name, selected);
        ui.ctx().accesskit_node_builder(response.id, |node| {
            if !instance.version.is_empty() {
                node.set_description(format!("Minecraft {}", instance.version));
            }
        });
        // egui checks scroll timing and pointer state before testing hover.
        // Keep an open tooltip alive even if it covers the tile itself.
        let response = if response.hovered() || response.is_tooltip_open()
            || ui.memory(|memory| memory.everything_is_visible())
        {
            response.on_hover_ui(|ui| {
                ui.label(&instance.name);
                if instance.version.is_empty() {
                    ui.label(tr("Minecraft version unavailable"));
                } else {
                    ui.label(localization::tr_args("Minecraft %1", &[&instance.version]));
                }
            })
        } else {
            response
        };
        let can_launch = !self.shell_busy() && !self.launch_preparation_active();
        let keyboard_launch = can_launch
            && response.has_focus()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let show_menu = !self.shell_busy() && widgets::instance_context_menu_requested(&response);
        let select_id = (response.clicked() || response.secondary_clicked() || keyboard_launch || show_menu)
            .then(|| instance.id.clone());

        if let Some(new_name) = committed_rename
            && let Some(instance) = self.instances.get(index).cloned()
        {
            self.apply_text(Action::Rename, &instance, &new_name);
        }
        if let Some(id) = select_id {
            if response.clicked() || response.secondary_clicked() {
                self.grid_preferred_column = None;
            }
            self.select(id);
        }
        if can_launch && (response.double_clicked() || keyboard_launch)
            && let Some(instance) = self.instances.get(index).cloned()
        {
            if self.preferences.edit_instance_on_double_click {
                self.select(instance.id);
                self.act(ui.ctx(), Action::Edit);
            } else {
                self.launch(ui.ctx(), instance);
            }
        }
        widgets::instance_context_menu(ui, &response, show_menu, |ui| {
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
                self.paint_submenu_label(ui, &resp.response, resp.inner.is_some(), Some("launch"), None, "Launch");
            });
            self.action_item(ui, "Kill", Action::Kill);
            ui.separator();
            self.action_item(ui, "Edit...", Action::Edit);
            self.action_item(ui, "Change Group...", Action::Group);
            self.instance_folder_submenu(ui);
            let can_export = self.enabled(Action::Export);
            ui.add_enabled_ui(can_export, |ui| {
                let resp = ui.menu_button("", |ui| {
                    self.export_menu(ui, instance.clone());
                });
                self.paint_submenu_label(ui, &resp.response, resp.inner.is_some(), Some("export"), None, "Export...");
            });
            self.action_item(ui, "Copy...", Action::Copy);
            self.action_item(ui, "Delete", Action::Delete);
            self.action_item(ui, "Create Shortcut", Action::Shortcut);
        });
    }

    pub(crate) fn dispatch_startup_launch(
        &mut self,
        ctx: &Context,
        launch: commandline::LaunchIntent,
        show_window: bool,
    ) {
        if show_window && self.setup_wizard.is_some() {
            self.pending_startup_launch = Some(launch);
            return;
        }
        let commandline::LaunchIntent {
            instance_id: id,
            target,
            profile,
            offline_name,
        } = launch;
        let instance = match self.resolve_startup_instance(&id) {
            Ok(instance) => instance.clone(),
            Err(error) => return self.show_error(error),
        };
        self.select(instance.id.clone());
        let mode = match offline_name {
            Some(name) => LaunchSessionMode::Offline(Some(name)),
            None => LaunchSessionMode::Normal,
        };
        self.launch_with_mode(ctx, instance, target, profile.as_deref(), mode);
    }

    pub(crate) fn begin_standalone_startup(
        &mut self,
        ctx: &Context,
        launching: bool,
        status: Arc<std::sync::atomic::AtomicI32>,
    ) {
        status.store(i32::from(launching), Ordering::Relaxed);
        self.standalone_exit = Some(status);
        ctx.request_repaint();
    }

    fn hide_main_window(&mut self, ctx: &Context, state: GameWindowState) {
        self.game_window_state = state;
        #[cfg(windows)]
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        #[cfg(not(windows))]
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    }

    fn reveal_main_window(&mut self, ctx: &Context) {
        if let Some(status) = self.standalone_exit.take() {
            status.store(0, Ordering::Relaxed);
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Transparent(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(crate::build_config::app_window_title()));
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(MAIN_WINDOW_MIN_SIZE.into()));
            let builder = restore_main_window(&self.store.root);
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(builder.inner_size.unwrap_or(vec2(800.0, 600.0))));
            if let Some(position) = builder.position {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
            }
            if builder.maximized == Some(true) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            }
        }
        if self.game_window_state.is_hidden() {
            self.game_window_state = GameWindowState::Visible;
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    pub(crate) fn show_instance_on_startup(&mut self, ctx: &Context, id: String) {
        let id = match self.resolve_startup_instance(&id) {
            Ok(instance) => instance.id.clone(),
            Err(error) => return self.show_error(error),
        };
        if self.focus_native_editor(ctx, &id, false) {
            return;
        }
        if matches!(&self.dialog, Some(Dialog::Edit(open, ..)) if open.id == id) {
            let viewport = if self.prefer_detached_dialogs() {
                egui::ViewportId::from_hash_of("edit-instance")
            } else {
                egui::ViewportId::ROOT
            };
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
            return;
        }
        if self.shell_busy() {
            self.pending_instance_editor = Some(id);
        } else {
            self.pending_instance_editor = None;
            self.select(id);
            self.act(ctx, Action::Edit);
            if self.standalone_exit.is_some()
                && !matches!(&self.dialog, Some(Dialog::Edit(..)))
                && let Some(status) = &self.standalone_exit
            {
                status.store(1, Ordering::Relaxed);
            }
        }
    }

    fn resolve_startup_instance(&self, key: &str) -> Result<&Instance> {
        if let Some(instance) = self.instances.iter().find(|instance| instance.id == key) {
            return Ok(instance);
        }
        if let Ok(uuid) = uuid::Uuid::parse_str(key)
            && let Some(instance) = self.instances.iter().find(|instance| instance.persisted_uuid() == Some(uuid))
        {
            return Ok(instance);
        }
        let mut names = self.instances.iter().filter(|instance| instance.name == key);
        let Some(instance) = names.next() else {
            anyhow::bail!("Instance {key} was not found in this launcher data directory.");
        };
        ensure!(names.next().is_none(), "More than one instance is named {key}. Use its folder ID or UUID.");
        Ok(instance)
    }

    pub(crate) fn queue_imports(&mut self, imports: Vec<ArchiveInput>) {
        if !imports.is_empty() {
            log::info!(target: "launcher::jobs", "Queued {} instance archive imports", imports.len());
        }
        self.queued_imports.extend(imports);
    }

    pub(crate) fn attach_local_peer(&mut self, peer: LocalPeer, ctx: &Context) {
        let ctx = ctx.clone();
        peer.set_waker(move || ctx.request_repaint());
        self.local_peer = Some(peer);
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn attach_mac_open_events(
        &mut self, events: crate::system::macos_open::MacOpenEvents, ctx: &Context,
    ) {
        events.wake(ctx);
        self.mac_open_events = Some(events);
    }

    #[cfg(target_os = "macos")]
    fn process_mac_open_events(&mut self, ctx: &Context) {
        while let Some(request) = self.mac_open_events.as_ref().and_then(|events| events.try_recv()) {
            self.handle_desktop_open(ctx, request);
        }
    }

    #[cfg(any(test, target_os = "macos"))]
    fn handle_desktop_open(&mut self, ctx: &Context, request: crate::system::desktop_open::DesktopOpen) {
        use crate::system::desktop_open::DesktopOpen;

        self.reveal_main_window(ctx);
        if let DesktopOpen::Import(items) = request {
            let mut imports = Vec::new();
            let mut error = None;
            for item in items {
                match ArchiveInput::parse(item) {
                    Ok(input) => imports.push(input),
                    Err(reason) if error.is_none() => error = Some(reason),
                    Err(_) => {}
                }
            }
            self.queue_imports(imports);
            if let Some(error) = error {
                self.show_error(error.context("Open instance archive"));
            }
        }
    }

    fn process_forwarded_startup(&mut self, ctx: &Context) {
        while let Some(request) = self.local_peer.as_ref().and_then(LocalPeer::try_recv) {
            let result = (|| {
                let mut command = commandline::parse(request.argv().iter().cloned())?;
                ensure!(command.action == StartupAction::Run, "Invalid forwarded startup action");
                if let Some(launch) = &mut command.launch {
                    let instance = self.resolve_startup_instance(&launch.instance_id)?;
                    let id = instance.id.clone();
                    if (self.launch_preparation_active() && !self.is_instance_running(instance))
                        || self.updater.download.is_some() || self.updater.exiting
                    {
                        return Ok(1);
                    }
                    if self.instance_downloads.contains(&id) {
                        return Ok(1);
                    }
                    launch.instance_id = id;
                }
                if let Some(id) = &mut command.show_instance {
                    *id = self.resolve_startup_instance(id)?.id.clone();
                }
                let imports = crate::startup_imports(&mut command, request.working_dir())?;
                let show_window = crate::startup_shows_main_window(&command, &imports);
                if show_window {
                    self.reveal_main_window(ctx);
                }
                crate::apply_startup(self, ctx, command, imports);
                Ok::<_, anyhow::Error>(0)
            })();
            match result {
                Ok(status) => request.reply(status),
                Err(error) => {
                    self.show_error(error);
                    request.reply(1);
                }
            }
        }
    }

    fn handle_archive_input(&mut self, ctx: &Context) {
        if self
            .dialog
            .as_ref()
            .is_some_and(|d| d.is_picking_icon() || matches!(d, Dialog::Edit(..) | Dialog::Skins(..)))
            || self.active_progress.is_some()
        {
            return;
        }
        let dropped = ctx.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
        for path in dropped.into_iter().filter_map(|file| file.path) {
            if is_dropped_archive(&path) || resource_import::is_mod_drop(&path) {
                self.queued_imports.push_back(ArchiveInput::Local(path));
            }
        }
        if self.shell_busy() {
            return;
        }
        let Some(input) = self.queued_imports.pop_front() else { return };
        if let ArchiveInput::Local(path) = &input
            && self.route_local_resource(path)
        {
            return;
        }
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
        menu.sync_language(|source| tr(source).into_owned());
        let blocked = self.shell_busy();
        let can_launch = self.enabled(Action::Launch);
        menu.set_update_check_enabled(
            !blocked && self.updater.can_check() && endpoints::updater_releases_api().is_ok(),
        );
        let support_links: [Option<String>; 4] = std::array::from_fn(|index| {
            let (key, default) = if index == 0 {
                BUG_REPORT_LINK
            } else {
                let (key, default, _, _) = COMMUNITY_LINKS[index - 1];
                (key, default)
            };
            endpoints::support_url(key, default)
        });
        menu.sync_support_links(std::array::from_fn(|index| {
            !blocked && support_links[index].is_some()
        }));
        menu.set_instance_actions(
            !blocked && self.selected_instance().is_some(),
            can_launch,
            self.enabled(Action::Kill),
            self.enabled(Action::Delete),
        );
        let themes: Vec<_> = self.theme_registry.descriptors().iter()
            .map(|theme| (theme.id.as_str(), self.theme_registry.display_name(theme).into_owned()))
            .collect();
        menu.sync_themes(&themes, &self.active_theme.id, !blocked);
        let mut accounts: Vec<_> = self.accounts.iter().map(|account| {
            let mut label = account.display_name(self.account_runtime_state(account));
            if self.account_in_use(account) {
                label.push_str(" (in use)");
            }
            (account.account_key(), label)
        }).collect();
        let active_key = self.accounts.iter()
            .find(|account| account.matches_key(&self.preferences.active_account))
            .map_or("", Account::account_key);
        menu.sync_launch_modes(&accounts, active_key, can_launch,
            self.selected_instance().is_some_and(|instance| minecraft::supports_demo(&instance.version)));
        accounts.push(("", tr("No Default Account").into_owned()));
        menu.sync_accounts(&accounts, active_key, !blocked);
        menu.sync_view([
            self.preferences.show_news_toolbar,
            !self.preferences.hide_instance_toolbar,
            !self.preferences.hide_status,
            self.preferences.lock_toolbars,
        ], !blocked && self.instance_template_directory().is_some(), !blocked);
        for id in menu.events() {
            if id == "close" {
                if !self.has_unfinished_progress() && !self.request_close_dialog(ctx) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                continue;
            }
            if self.shell_busy() {
                continue;
            }
            let action = match id.as_str() {
                "add-to-path" => {
                    match crate::system::macos_menu::add_to_path() {
                        Ok(path) => {
                            let command = path.file_name().unwrap_or_default().to_string_lossy();
                            let spec = MessageBoxSpec::information(
                                "add-to-path-success",
                                "Added Prism Launcher to PATH",
                                format!("The launcher is available at {}. You can start it with {command}.", path.display()),
                            )
                            .with_buttons([MessageButton::ok()])
                            .with_default("ok");
                            self.open_message_box(spec, MessageContinuation::None);
                        }
                        Err(error) => self.show_error_box(
                            "Failed to add Prism Launcher to PATH",
                            MessageBoxIcon::Critical,
                            format!("Could not install the launcher command in /usr/local/bin.\n\n{error:#}"),
                        ),
                    }
                    None
                }
                "check-launcher-update" => {
                    self.trigger_manual_update_check(ctx);
                    None
                }
                "choose-launcher-version" => {
                    self.trigger_version_picker(ctx);
                    None
                }
                "new" => Some(Action::New),
                "launch" => Some(Action::Launch),
                "launch-offline" | "launch-demo" if self.enabled(Action::Launch) => {
                    if let Some(instance) = self.selected_instance().cloned() {
                        if id == "launch-offline" {
                            self.launch_offline(ctx, instance);
                        } else if minecraft::supports_demo(&instance.version) {
                            self.launch_demo(instance, None);
                        }
                    }
                    None
                }
                _ if id.starts_with("launch-as:") && self.enabled(Action::Launch) => {
                    let key = &id["launch-as:".len()..];
                    if self.accounts.iter().any(|account| account.account_key() == key)
                        && let Some(instance) = self.selected_instance().cloned()
                    {
                        self.launch_with_target(ctx, instance, None, Some(key));
                    }
                    None
                }
                "kill" => Some(Action::Kill),
                "edit" => Some(Action::Edit),
                "rename" => Some(Action::Rename),
                "group" => Some(Action::Group),
                _ if id.starts_with("instance-folder:") => {
                    if let Some(instance) = self.selected_instance().cloned() {
                        let relative = &id["instance-folder:".len()..];
                        let suffix = match relative {
                            "data" => None,
                            "game" => Some(""),
                            other => Some(other),
                        };
                        match self.open_instance_folder_path(&instance, suffix) {
                            Ok(path) => self.open(&path),
                            Err(error) => self.show_error(error),
                        }
                    }
                    None
                }
                "export-prism" | "export-modrinth" | "export-curseforge" => {
                    if let Some(instance) = self.selected_instance().cloned() {
                        let format = match id.as_str() {
                            "export-modrinth" => pack_export::Format::Modrinth,
                            "export-curseforge" => pack_export::Format::CurseForge,
                            _ => pack_export::Format::PrismZip,
                        };
                        self.dialog = Some(Dialog::Export(PackExportForm::new_with_format(instance, format)));
                    }
                    None
                }
                "copy" => Some(Action::Copy),
                "delete" => Some(Action::Delete),
                "shortcut" => Some(Action::Shortcut),
                "settings" => Some(Action::Settings),
                "restore" => Some(Action::Restore),
                "accounts" => Some(Action::Accounts),
                _ if id.starts_with("account:") => {
                    let key = &id["account:".len()..];
                    if key.is_empty() || self.accounts.iter().any(|account| account.account_key() == key) {
                        self.set_active_account(key.to_owned());
                    }
                    None
                }
                "system-theme" | "light-theme" | "dark-theme" => {
                    let target_id = match id.as_str() {
                        "light-theme" => "bright",
                        "dark-theme" => "dark",
                        _ => "system",
                    };
                    let resolved = self
                        .theme_registry
                        .resolve(target_id, self.os_dark_mode(ctx));
                    self.preferences.theme_name = resolved.name;
                    self.preferences.theme =
                        Self::theme_pref_for_id(&resolved.id, resolved.color_scheme);
                    self.apply_theme(ctx);
                    self.save_preferences();
                    None
                }
                _ if id.starts_with("theme:") => {
                    let target_id = &id["theme:".len()..];
                    let resolved = self
                        .theme_registry
                        .resolve(target_id, self.os_dark_mode(ctx));
                    self.preferences.theme_name = resolved.name;
                    self.preferences.theme =
                        Self::theme_pref_for_id(&resolved.id, resolved.color_scheme);
                    self.apply_theme(ctx);
                    self.save_preferences();
                    None
                }
                "status" => {
                    self.preferences.hide_status = !self.preferences.hide_status;
                    self.save_preferences();
                    None
                }
                "news-toolbar" => {
                    self.preferences.show_news_toolbar = !self.preferences.show_news_toolbar;
                    self.save_preferences();
                    None
                }
                "instance-toolbar" => {
                    self.preferences.hide_instance_toolbar = !self.preferences.hide_instance_toolbar;
                    self.save_preferences();
                    None
                }
                "lock-toolbars" => {
                    self.preferences.lock_toolbars = !self.preferences.lock_toolbars;
                    if self.preferences.lock_toolbars {
                        self.toolbar_drag = None;
                        self.toolbar_settle = None;
                    }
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
                "templates" => {
                    if let Some(directory) = self.instance_template_directory() {
                        if let Err(error) = fs::create_dir_all(&directory) {
                            self.show_error(error.into());
                        } else {
                            self.open(&directory);
                        }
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
                "central-mods" | "skins-folder" | "java-folder" => {
                    let (folder, fallback) = match id.as_str() {
                        "central-mods" => (&self.preferences.mods_folder, "mods"),
                        "skins-folder" => (&self.preferences.skins_folder, "skins"),
                        _ => (&self.preferences.auto_java_folder, "java"),
                    };
                    self.open_configured_folder(&folder.clone(), fallback);
                    None
                }
                "widget-themes" | "icon-themes" => {
                    self.open_subfolder(if id == "widget-themes" { "themes" } else { "iconthemes" });
                    None
                }
                "clear-metadata" => {
                    self.clear_launcher_cache();
                    None
                }
                "report-bug" | "community-matrix" | "community-discord" | "community-reddit" => {
                    let index = match id.as_str() {
                        "community-matrix" => 1,
                        "community-discord" => 2,
                        "community-reddit" => 3,
                        _ => 0,
                    };
                    if let Some(url) = &support_links[index] {
                        ctx.open_url(egui::OpenUrl::new_tab(url.clone()));
                    }
                    None
                }
                "view-launcher-log" => {
                    self.open_launcher_logs();
                    None
                }
                "wiki" | "news" => {
                    let url = if id == "wiki" {
                        WIKI.to_owned()
                    } else {
                        endpoints::news_page()
                    };
                    ctx.open_url(egui::OpenUrl::new_tab(url));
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

}

impl eframe::App for Launcher {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.standalone_exit.is_some() {
            [0.0; 4]
        } else {
            // Match eframe's default for regular launcher windows.
            Color32::from_rgba_unmultiplied(12, 12, 12, 180).to_normalized_gamma_f32()
        }
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        #[cfg(target_os = "linux")]
        {
            crate::system::display::capture_x11_window(_frame);
            self.file_drag.update(ctx);
        }
        #[cfg(windows)]
        self.windows_alt_menu.get_or_init(|| {
            crate::system::windows_alt_menu::AltMenuListener::install(_frame, ctx)
        });
        self.capture_main_window(ctx);
        #[cfg(all(windows, not(test)))]
        {
            // Preparing a game can start Java and helper processes. Keep the
            // original launcher policy until the game process has started.
            let preparing_game = self.active_launch.as_ref().is_some_and(|launch| launch.started_at.is_none());
            self.background_efficiency.sync(!preparing_game && !self.updater.exiting);
        }
        self.update_shell(ctx);
        #[cfg(target_os = "macos")]
        theme::sync_titlebars(self.active_theme.active.window);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        #[cfg(windows)]
        self.windows_alt_menu.take();
        let saved = self.settings_backup.as_ref().unwrap_or(&self.preferences);
        if !saved.native_windows.is_empty() && Preferences::read(&self.store.root).is_ok()
            && let Err(error) = saved.write(&self.store.root)
        {
            log::warn!(target: "launcher::startup", "Could not persist native window state: {error:#}");
        }
    }
}

const MAIN_WINDOW_MIN_SIZE: [f32; 2] = [620.0, 430.0];

fn default_main_window() -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title(crate::build_config::app_window_title())
        .with_inner_size([800.0, 600.0])
        .with_min_inner_size(MAIN_WINDOW_MIN_SIZE)
}

pub(crate) fn restore_main_window(root: &Path) -> egui::ViewportBuilder {
    main_window_from_preferences(Preferences::read(root).ok())
}

pub(crate) fn initial_main_window(
    root: &Path,
    saved: Option<serde_json::Map<String, serde_json::Value>>,
) -> egui::ViewportBuilder {
    // Only native settings contain window geometry. The UI reads live
    // preferences after window creation, including any intervening edits.
    if saved.as_ref().is_some_and(|settings| settings.contains_key("native_windows")) {
        main_window_from_preferences(Preferences::from_saved(root, saved).ok())
    } else {
        default_main_window()
    }
}

fn main_window_from_preferences(preferences: Option<Preferences>) -> egui::ViewportBuilder {
    let builder = default_main_window();
    match preferences.and_then(|preferences| preferences.native_windows.get("main").copied()) {
        Some(state) => state.apply(builder),
        None => builder,
    }
}

impl Launcher {
    pub(crate) fn queue_startup_instance_path_check(&mut self) {
        if let Some(body) = instance_path_warning::noexec_warning(&self.preferences.jvm_args) {
            self.startup_warnings.push_back(MessageBoxSpec::information(
                "tmp-noexec-warning", "Incompatible system configuration", body,
            ));
        }
        if let Some(body) = instance_path_warning::startup_warning(
            self.store.instances_dir(),
            &std::env::temp_dir(),
        ) {
            self.startup_warnings.push_back(MessageBoxSpec::warning(
                "instance-path-warning", "Instance folder", body,
            ));
        }
    }

    fn capture_main_window(&mut self, ctx: &Context) {
        if self.setup_wizard.is_none() && self.standalone_exit.is_none()
            && ctx.input(|input| input.viewport().inner_rect
                .is_some_and(|rect| window_size_valid(rect.size(), MAIN_WINDOW_MIN_SIZE.into())))
        {
            self.capture_native_window("main", ctx);
        }
    }

    fn capture_native_window(&mut self, key: &str, ctx: &Context) {
        let state = self.preferences.native_windows.entry(key.to_owned()).or_default();
        ctx.input(|input| state.capture(input.viewport()));
        if let Some(backup) = &mut self.settings_backup {
            backup.native_windows.insert(key.to_owned(), *state);
        }
    }

    fn update_shell(&mut self, ctx: &Context) {
        if self.updater.exiting {
            return;
        }
        let previous_language = self.preferences.language.clone();
        self.localization.sync(ctx, &mut self.preferences.language, !cfg!(test));
        if self.preferences.language != previous_language
            && self.preferences.setup_completed
            && self.setup_wizard.is_none()
            && self.settings_backup.is_none()
        {
            self.save_preferences();
        }
        let _locale = self.localization.activate(&self.preferences.language, self.preferences.use_system_locale);
        #[cfg(not(windows))]
        if self.game_window_state.is_hidden()
            && ctx.input(|input| input.viewport().minimized == Some(false) && input.focused)
        {
            self.game_window_state = GameWindowState::Visible;
        }
        self.sync_os_adaptive_theme(ctx);
        self.sync_native_window_themes(ctx, if Self::is_os_adaptive_theme(&self.active_theme.id)
            && (ctx.system_theme().is_some() || self.preferences.theme == Theme::System) {
            egui::SystemTheme::SystemDefault
        } else if self.active_theme.color_scheme == theme::ThemeColorScheme::Dark {
            egui::SystemTheme::Dark
        } else {
            egui::SystemTheme::Light
        });
        #[cfg(target_os = "macos")]
        self.process_mac_open_events(ctx);
        self.process_forwarded_startup(ctx);
        self.events(ctx);
        self.request_next_restart(ctx);
        if self.updater.exiting {
            return;
        }
        if self.setup_wizard.is_none() && self.dialog.is_none()
            && let Some(spec) = self.startup_warnings.pop_front()
        {
            self.open_message_box(spec, MessageContinuation::None);
        }
        if !cfg!(test) {
            self.poll_instance_listing(ctx);
        }
        self.pump_account_refresh(ctx);
        if self.setup_wizard.is_some() {
            if !ctx.input(|input| input.viewport().close_requested()) {
                self.tick_updater(ctx);
            }
            if self.msa_login.is_some() && !ctx.input(|input| input.viewport().close_requested()) {
                // Keep wizard state, but never draw the setup form behind the login.
                let separate = self.prefer_detached_dialogs() && !ctx.embed_viewports();
                if separate {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
                if !self.show_msa_login_dialog_layered(ctx, true) {
                    self.show_error_dialog(ctx);
                }
                if self.msa_login.is_none() {
                    if separate {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    }
                    ctx.request_repaint();
                }
                return;
            }
            match self.show_setup_wizard(ctx) {
                WizardOutcome::Active => {
                    let mut error_shown = self.show_active_progress(ctx, self.msa_login.is_none());
                    error_shown |= self.show_msa_login_dialog_layered(ctx, true);
                    if !error_shown {
                        self.show_error_dialog(ctx);
                    }
                }
                WizardOutcome::Completed => self.finish_setup_wizard(ctx, true),
                WizardOutcome::Dismissed => {
                    self.msa_login = None;
                    self.finish_setup_wizard(ctx, false);
                }
            }
            return;
        }
        self.flush_pending_saves(ctx, false);
        if !self.shell_busy() && let Some(id) = self.pending_instance_editor.take() {
            self.show_instance_on_startup(ctx, id);
        }
        self.handle_archive_input(ctx);
        if self.standalone_exit.is_some() {
            self.update_standalone_startup(ctx);
            return;
        }
        if self.shell_busy() || self.inline_rename.is_some() || ctx.memory(|memory| memory.any_popup_open()) {
            self.konami.reset_sequence();
        } else {
            ctx.input(|input| {
                for event in &input.events {
                    if let egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } = event
                        && modifiers.is_none()
                    {
                        self.konami.key_pressed(*key);
                    }
                }
            });
        }
        self.protect_dialog_on_close(ctx);
        #[cfg(target_os = "macos")]
        self.native_menu_events(ctx);
        if self.game_window_state.is_hidden() {
            self.show_shell_dialogs(ctx);
            if self.game_window_state == GameWindowState::ClosedByUser
                && !self.any_launch_active() && !self.shell_busy() && self.native_editors.is_empty()
            {
                self.game_window_state = GameWindowState::Closing;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        #[cfg(target_os = "macos")]
        let show_local_menu = self.native_menu.is_none() && self.preferences.show_menu_bar;
        #[cfg(not(target_os = "macos"))]
        let show_local_menu = {
            let (modifiers, focused) = ctx.input(|input| (input.modifiers, input.focused));
            #[cfg(windows)]
            let native_toggle = self.windows_alt_menu.get().and_then(Option::as_ref)
                .map(crate::system::windows_alt_menu::AltMenuListener::take_toggle);
            #[cfg(not(windows))]
            let native_toggle: Option<bool> = None;
            if self.preferences.show_menu_bar {
                self.temporary_menu_bar = false;
                self.menu_alt_held = false;
            } else if !focused || modifiers.ctrl || self.shell_busy() {
                self.menu_alt_held = false;
            } else if let Some(toggle) = native_toggle {
                self.menu_alt_held = false;
                self.temporary_menu_bar ^= toggle;
            } else if modifiers.alt {
                self.menu_alt_held = true;
            } else if std::mem::take(&mut self.menu_alt_held) {
                self.temporary_menu_bar = !self.temporary_menu_bar;
            }
            self.preferences.show_menu_bar || self.temporary_menu_bar
        };
        let screen = ctx.available_rect();
        if show_local_menu {
            egui::TopBottomPanel::top("menus").show(ctx, |ui| {
                self.disable_shell_input(ui);
                self.menu_bar(ui);
            });
        }
        let dock_top_start = ctx.available_rect().top();
        if !self.preferences.hide_status {
            egui::TopBottomPanel::bottom("status")
                .exact_height(FOOTER_ROW_HEIGHT + 2.0)
                .frame(Frame::side_top_panel(&ctx.style()).inner_margin(Margin::symmetric(2, 1)))
                .show(ctx, |ui| {
                    self.disable_shell_input(ui);
                    if self.konami.enabled {
                        theme::rainbow::paint_secret_gradient(ui, false, false);
                    }
                    self.footer(ui);
                });
        }
        let dock_bottom_end = ctx.available_rect().bottom();
        let dock_bounds = egui::Rect::from_min_max(
            pos2(screen.left(), dock_top_start),
            pos2(screen.right(), dock_bottom_end),
        );

        let order = self.preferences.normalized_toolbar_order();
        let toolbar_visible = |tb: DockToolbar, prefs: &Preferences| match tb {
            DockToolbar::Main => !prefs.show_menu_bar,
            DockToolbar::News => prefs.show_news_toolbar,
            DockToolbar::Instance => !prefs.hide_instance_toolbar,
        };

        let mut next_toolbar_rects = [None; 3];
        let mut top_bars = [(DockToolbar::Instance, egui::Rect::NOTHING); 3];
        let mut top_len = 0_usize;
        for tb in order {
            if toolbar_visible(tb, &self.preferences)
                && self.preferences.toolbar_area(tb) == ToolbarArea::Top
            {
                let rect = self.show_horizontal_toolbar(ctx, tb, ToolbarArea::Top);
                next_toolbar_rects[tb.index()] = Some(rect);
                top_bars[top_len] = (tb, rect);
                top_len += 1;
            }
        }

        let mut bottom_ordered = [DockToolbar::Instance; 3];
        let mut bottom_len = 0_usize;
        for tb in order {
            if toolbar_visible(tb, &self.preferences)
                && self.preferences.toolbar_area(tb) == ToolbarArea::Bottom
            {
                bottom_ordered[bottom_len] = tb;
                bottom_len += 1;
            }
        }
        let mut bottom_bars = [(DockToolbar::Instance, egui::Rect::NOTHING); 3];
        for (slot, &tb) in bottom_ordered[..bottom_len].iter().rev().enumerate() {
            let rect = self.show_horizontal_toolbar(ctx, tb, ToolbarArea::Bottom);
            next_toolbar_rects[tb.index()] = Some(rect);
            bottom_bars[bottom_len - 1 - slot] = (tb, rect);
        }

        if toolbar_visible(DockToolbar::Instance, &self.preferences) {
            let inst_area = self.preferences.toolbar_area(DockToolbar::Instance);
            if !inst_area.is_horizontal() {
                let panel = match inst_area {
                    ToolbarArea::Left => egui::SidePanel::left("instance_toolbar"),
                    _ => egui::SidePanel::right("instance_toolbar"),
                };
                let resp = panel
                    .resizable(false)
                    .exact_width(INSTANCE_TOOLBAR_WIDTH)
                    .frame(
                        Frame::new()
                            .fill(ctx.style().visuals.panel_fill)
                            .inner_margin(Margin::symmetric(2, 4)),
                    )
                    .show(ctx, |ui| {
                        self.disable_shell_input(ui);
                        ui.multiply_opacity(self.docked_toolbar_opacity(ctx, DockToolbar::Instance));
                        if self.konami.enabled {
                            theme::rainbow::paint_secret_gradient(ui, true, false);
                        }
                        self.instance_tools(ui, inst_area);
                    });
                next_toolbar_rects[DockToolbar::Instance.index()] = Some(resp.response.rect);
            }
        }
        self.last_toolbar_rects = next_toolbar_rects;

        self.handle_toolbar_drag(
            ctx,
            screen,
            dock_bounds,
            &top_bars[..top_len],
            &bottom_bars[..bottom_len],
        );
        self.handle_toolbar_settle(ctx, screen);

        egui::CentralPanel::default()
            .frame(Frame::new().fill(ctx.style().visuals.extreme_bg_color))
            .show(ctx, |ui| {
                self.disable_shell_input(ui);
                if self.konami.enabled {
                    theme::rainbow::paint_secret_gradient(ui, false, true);
                }
                self.instance_grid(ui);
            });
        self.shortcuts(ctx);
        self.show_shell_dialogs(ctx);
        if !ctx.input(|input| input.viewport().close_requested()) {
            self.tick_updater(ctx);
        }
        if !self.shell_busy()
            && (!self.queued_imports.is_empty() || self.pending_instance_editor.is_some())
        {
            ctx.request_repaint();
        }
    }

    fn show_shell_dialogs(&mut self, ctx: &Context) {
        let native_editor_error = self.show_native_editors(ctx);
        let dialog_child_active = self.active_progress.is_some()
            || self.modpack_install.is_some()
            || self.msa_login.is_some();
        let mut error_shown = native_editor_error |
            self.show_editor_owned_dialog(ctx, !dialog_child_active && !native_editor_error, dialog_child_active);
        error_shown |= self.show_msa_login_dialog_layered(
            ctx,
            self.active_progress.is_none() && self.modpack_install.is_none(),
        );
        error_shown |= self.show_modpack_install_layered(
            ctx,
            self.active_progress.is_none(),
            self.active_progress.is_some(),
        );
        error_shown |= self.show_active_progress(ctx, true);
        self.poll_launch_refresh_abort();
        if !error_shown {
            if let Some(status) = &self.standalone_exit {
                if let Some(error) = &self.error {
                    eprintln!("{error}");
                    log::error!(target: "launcher::startup", "{error}");
                    status.store(1, Ordering::Relaxed);
                    self.clear_error();
                }
            } else {
                self.show_error_dialog(ctx);
            }
        }
    }

    fn update_standalone_startup(&mut self, ctx: &Context) {
        self.show_shell_dialogs(ctx);
        if !self.shell_busy() && !self.any_launch_active()
            && self.pending_startup_launch.is_none() && self.pending_instance_editor.is_none()
            && self.queued_imports.is_empty()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn prefer_detached_dialogs(&self) -> bool {
        self.standalone_exit.is_some() || self.preferences.detach_dialogs
    }

    fn download_created_instance(&mut self, ctx: &Context, instance: &Instance) {
        if self.preferences.download_game_files {
            self.begin_instance_file_download(ctx, instance, true);
        }
    }

    fn begin_instance_file_download(&mut self, ctx: &Context, instance: &Instance, during_creation: bool) {
        if !self.instance_downloads.insert(instance.id.clone()) {
            return;
        }
        let status = if during_creation {
            "Downloading game files".to_owned()
        } else {
            self.flash = "Downloading instance files…".into();
            format!("Downloading files for {}...", instance.name)
        };
        let progress = self.begin_active_progress(ctx, "Please wait...", status);
        if during_creation {
            progress.set_abort_label("Skip");
        }
        progress.set_abortable(true, true);
        self.active_download_all_instance = Some(instance.id.clone());
        let cancel = progress.cancelled_arc();
        let workers = self.preferences.concurrent_downloads as usize;
        let (root, inst, tx, ctx) = (self.store.root.clone(), instance.clone(), self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = run_guarded(|| minecraft::download_instance_files_with_progress(
                &root, &inst, &cancel, workers, |_| {}, Some(&progress),
            ));
            let event = if during_creation {
                Event::CreationDownloadFinished(inst.id, result)
            } else {
                Event::DownloadAllFinished(inst.id, result)
            };
            let _ = tx.send(event);
            ctx.request_repaint();
        });
    }

    pub(in crate::ui) fn begin_active_progress(
        &mut self,
        ctx: &Context,
        title: impl Into<String>,
        status: impl Into<String>,
    ) -> Arc<TaskProgress> {
        let wake_ctx = ctx.clone();
        let wake = Arc::new(move || wake_ctx.request_repaint());
        let progress = TaskProgress::new(title, wake);
        let status = status.into();
        if !status.is_empty() {
            progress.set_status(status);
        }
        self.attach_active_progress(ctx, Arc::clone(&progress));
        progress
    }

    pub(in crate::ui) fn attach_active_progress(
        &mut self,
        ctx: &Context,
        progress: Arc<TaskProgress>,
    ) {
        self.active_launch_progress_instance = None;
        self.active_download_all_instance = None;
        if let Some(prev) = self.active_progress.take() {
            prev.progress.finish();
        }
        self.active_progress = Some(ProgressDialogUiState::new(progress));
        ctx.request_repaint();
    }

    pub(in crate::ui) fn clear_active_progress(&mut self) {
        self.active_launch_progress_instance = None;
        self.active_download_all_instance = None;
        if let Some(state) = self.active_progress.take() {
            state.progress.finish();
        }
    }

    fn show_active_progress(&mut self, ctx: &Context, allow_error_host: bool) -> bool {
        let Some(mut state) = self.active_progress.take() else {
            return false;
        };
        let detach = self.prefer_detached_dialogs();
        let app_icon = self.artwork.app_window_icon();
        let mut hosted_error = false;
        show_progress_dialog(
            ctx,
            &mut state,
            detach,
            allow_error_host,
            app_icon,
            |vp_ctx| {
                if self.error.is_some() {
                    self.show_error_dialog(vp_ctx);
                    hosted_error = true;
                }
            },
        );
        if self.active_progress.is_none() {
            self.active_progress = Some(state);
        }
        hosted_error
    }

    pub(in crate::ui) fn start_msa_login(
        &mut self,
        ctx: &Context,
        client_id: String,
        origin: msa_login_dialog::MsaLoginContext,
    ) {
        let tx = self.tx.clone();
        let http = self.preferences.http_config();
        let next_id = &mut self.request_id;
        let dialog = msa_login_dialog::MsaLoginDialog::start(
            ctx,
            &self.store.root,
            http,
            client_id,
            origin,
            &tx,
            || {
                *next_id = next_id.wrapping_add(1);
                *next_id
            },
        );
        self.msa_login = Some(dialog);
        ctx.request_repaint();
    }

    #[cfg(test)]
    fn show_msa_login_dialog(&mut self, ctx: &Context) {
        let _ = self.show_msa_login_dialog_layered(
            ctx,
            self.active_progress.is_none() && self.modpack_install.is_none(),
        );
    }

    fn show_msa_login_dialog_layered(&mut self, ctx: &Context, allow_error_host: bool) -> bool {
        let Some(mut login) = self.msa_login.take() else {
            return false;
        };
        let mut result = msa_login_dialog::MsaLoginResult::Active;
        let mut error_shown = false;
        if self.prefer_detached_dialogs() {
            let vp_id = egui::ViewportId::from_hash_of("msa-login-dialog");
            let builder = egui::ViewportBuilder::default()
                .with_title(tr("Add Microsoft Account"))
                .with_inner_size([460.0, 480.0])
                .with_min_inner_size([440.0, 460.0])
                .with_resizable(true);
            ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, _class| {
                let close_requested = vp_ctx.input(|i| i.viewport().close_requested());
                if close_requested
                    && self.should_close_detached_dialog(vp_ctx, allow_error_host, false)
                {
                    login.cancel();
                    result = msa_login_dialog::MsaLoginResult::Cancelled;
                    return;
                }
                let overlay_disabled = !allow_error_host || self.error.is_some();
                let escape_requested = !overlay_disabled
                    && !vp_ctx.memory(|m| m.any_popup_open() || m.top_modal_layer().is_some())
                    && vp_ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                if escape_requested {
                    login.cancel();
                    result = msa_login_dialog::MsaLoginResult::Cancelled;
                    return;
                }
                let style = vp_ctx.style();
                egui::TopBottomPanel::bottom("msa-login-footer")
                    .frame(
                        egui::Frame::new()
                            .fill(style.visuals.window_fill)
                            .inner_margin(Margin {
                                left: 16,
                                right: 16,
                                top: 6,
                                bottom: 14,
                            }),
                    )
                    .show_separator_line(false)
                    .show(vp_ctx, |ui| {
                        if overlay_disabled {
                            ui.disable();
                        }
                        result = login.show_footer(ui);
                    });
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::central_panel(&style)
                            .fill(style.visuals.window_fill)
                            .inner_margin(Margin {
                                left: 16,
                                right: 16,
                                top: 14,
                                bottom: 4,
                            }),
                    )
                    .show(vp_ctx, |ui| {
                        if overlay_disabled {
                            ui.disable();
                        }
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                login.show_body(ui);
                            });
                    });
                if !matches!(result, msa_login_dialog::MsaLoginResult::Active) {
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else if allow_error_host && self.error.is_some() {
                    error_shown = true;
                    self.show_error_dialog(vp_ctx);
                }
            });
        } else {
            let overlay_disabled = !allow_error_host || self.error.is_some();
            let backdrop = if ctx.style().visuals.dark_mode {
                Color32::from_black_alpha(180)
            } else {
                Color32::from_black_alpha(110)
            };
            let available = ctx.screen_rect().size();
            let width = (available.x - 40.0).clamp(280.0, 460.0);
            let modal_frame = egui::Frame::new()
                .fill(ctx.style().visuals.window_fill)
                .stroke(ctx.style().visuals.window_stroke)
                .corner_radius(8)
                .inner_margin(Margin::same(16));
            let modal = show_modal_with_enabled(
                ctx,
                Id::new("msa-login-dialog"),
                egui::Modal::default_area(Id::new("msa-login-dialog"))
                    .constrain(true)
                    .interactable(!overlay_disabled),
                Some(backdrop),
                Some(modal_frame),
                !overlay_disabled,
                |ui| {
                    ui.set_width(width);
                    ui.set_max_width(width);
                    if overlay_disabled {
                        ui.disable();
                    }
                    ui.heading(tr("Add Microsoft Account"));
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .max_height((available.y - 120.0).max(200.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            login.show_body(ui);
                        });
                    ui.add_space(8.0);
                    result = login.show_footer(ui);
                });
            if matches!(result, msa_login_dialog::MsaLoginResult::Active)
                && !overlay_disabled
                && dialog_escape(ctx, &modal)
            {
                login.cancel();
                result = msa_login_dialog::MsaLoginResult::Cancelled;
            }
        }
        match result {
            msa_login_dialog::MsaLoginResult::Active => {
                self.msa_login = Some(login);
            }
            msa_login_dialog::MsaLoginResult::Cancelled => {
                if matches!(login.origin, msa_login_dialog::MsaLoginContext::ReauthAndLaunch) {
                    self.pending_reauth_launch = None;
                    self.flash = "Sign-in cancelled.".into();
                }
            }
            msa_login_dialog::MsaLoginResult::Succeeded(account) => {
                self.finish_msa_login(ctx, login.origin, *account);
            }
        }
        error_shown
    }

    fn finish_msa_login(
        &mut self,
        ctx: &Context,
        origin: msa_login_dialog::MsaLoginContext,
        account: Account,
    ) {
        let reauth_launch = if matches!(origin, msa_login_dialog::MsaLoginContext::ReauthAndLaunch) {
            self.pending_reauth_launch.take()
        } else {
            self.pending_reauth_launch = None;
            None
        };
        match auth::upsert_msa(&self.store.root, account) {
            Ok(saved) => {
                let saved_key = saved.account_key().to_owned();
                self.account_refresh.discard(&saved_key);
                let mut replaced_default = false;
                if let Some((_, _, ref failed_key)) = reauth_launch
                    && !saved.matches_key(failed_key)
                {
                    replaced_default = self
                        .accounts
                        .iter()
                        .find(|a| a.matches_key(failed_key))
                        .map_or(self.preferences.active_account == *failed_key, |a| {
                            a.matches_key(&self.preferences.active_account)
                        });
                    self.account_refresh.discard(failed_key);
                    self.account_states.remove(failed_key);
                    let _ = auth::remove(&self.store.root, failed_key);
                    for entry in &mut self.preferences.account_order {
                        if entry == failed_key {
                            entry.clone_from(&saved_key);
                        }
                    }
                }
                self.account_states.insert(
                    saved_key.clone(),
                    AccountRuntimeState {
                        state: auth::AccountState::Online,
                        error: None,
                        network_error: false,
                        server_unavailable: false,
                        validity: saved.validity,
                        in_use: false,
                    },
                );
                self.load_accounts();
                if matches!(origin, msa_login_dialog::MsaLoginContext::SetupWizard)
                    || replaced_default
                    || self.preferences.active_account.trim().is_empty()
                    || self.accounts.len() == 1
                {
                    self.set_active_account(saved_key.clone());
                } else {
                    self.save_account_preferences();
                }
                self.artwork.invalidate_account_faces();
                self.selected_account_idx = self
                    .accounts
                    .iter()
                    .position(|a| a.matches_key(&saved_key));
                let name = if saved.username.trim().is_empty() {
                    saved.display_name(auth::AccountState::Online)
                } else {
                    saved.username.clone()
                };
                self.flash = format!("Signed in as {name}.");
                match origin {
                    msa_login_dialog::MsaLoginContext::SetupWizard => {
                        if let Some(wizard) = &mut self.setup_wizard
                            && matches!(wizard.advance(), WizardOutcome::Completed)
                        {
                            self.finish_setup_wizard(ctx, true);
                        }
                    }
                    msa_login_dialog::MsaLoginContext::ReauthAndLaunch => {
                        if let Some((instance, target, _)) = reauth_launch {
                            self.launch_with_target(ctx, instance, target, Some(&saved_key));
                        }
                    }
                    msa_login_dialog::MsaLoginContext::SettingsAccounts => {}
                }
            }
            Err(err) => {
                self.show_error(err);
            }
        }
        ctx.request_repaint();
    }

    fn now_unix_secs() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
    }

    fn check_msa_launch_preflight(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        target: Option<LaunchTarget>,
        key: &str,
        mode: &LaunchSessionMode,
    ) -> bool {
        let Some(account) = self.accounts.iter().find(|a| a.matches_key(key)).cloned() else {
            return true;
        };
        if account.account_type == auth::AccountType::Offline {
            return true;
        }
        if let LaunchSessionMode::Offline(ref offline_arg) = *mode {
            if !account.owns_minecraft() {
                self.offer_no_entitlement_demo(instance.clone(), target);
                return false;
            }
            if offline_arg.as_deref().is_none_or(|s| s.trim().is_empty()) {
                self.open_choose_offline_name(instance.clone(), target, Some(&account), OfflineLaunchReason::Explicit);
                return false;
            }
            return true;
        }
        if !matches!(mode, LaunchSessionMode::Normal) {
            return true;
        }

        let runtime = self
            .account_states
            .get(account.account_key())
            .cloned()
            .unwrap_or_default();
        let now_unix = Self::now_unix_secs();
        let mut check = account.clone();
        check.validity = runtime.validity;

        if matches!(runtime.state, auth::AccountState::Working | auth::AccountState::Offline)
            || check.should_refresh(now_unix, runtime.in_use)
        {
            if crate::build_config::msa_client_id(Some(
                &self.preferences.msa_client_id_override,
            )).is_some() {
                let progress =
                    self.begin_active_progress(ctx, "Please wait...", "Refreshing Account...");
                progress.set_abortable(true, true);
                progress.set_abort_label("Skip");
                let cancel = progress.cancelled_arc();
                self.launch_refresh_wait = Some(PendingRefreshLaunch {
                    account_key: account.account_key().to_owned(),
                    instance: instance.clone(),
                    target,
                    cancel,
                });
                self.pump_account_refresh(ctx);
                return false;
            }
            if runtime.state == auth::AccountState::Offline {
                self.open_choose_offline_name(instance.clone(), target, Some(&account), Self::offline_launch_reason(&runtime));
                return false;
            }
            self.account_states.insert(
                account.account_key().to_owned(),
                AccountRuntimeState {
                    state: auth::AccountState::Disabled,
                    error: Some(
                        "No Microsoft Authentication Client ID is configured.".to_owned(),
                    ),
                    network_error: false,
                    server_unavailable: false,
                    validity: auth::Validity::None,
                    in_use: runtime.in_use,
                },
            );
            self.open_message_box(
                MessageBoxSpec::information(
                    "msa-launch-missing-client-id",
                    "No Client ID configured",
                    "This Microsoft account needs to refresh its session, but no Microsoft Authentication Client ID is configured.\nClick OK to open Settings -> Services -> Microsoft Authentication.",
                )
                .with_buttons([MessageButton::ok(), MessageButton::cancel()])
                .with_default("ok"),
                MessageContinuation::OpenServicesSettings,
            );
            return false;
        }

        self.finish_msa_launch_checks(ctx, instance.clone(), target, &account, &runtime)
    }

    fn finish_msa_launch_checks(
        &mut self,
        _ctx: &Context,
        instance: Instance,
        target: Option<LaunchTarget>,
        account: &Account,
        runtime: &AccountRuntimeState,
    ) -> bool {
        let now_unix = Self::now_unix_secs();
        let token_usable = runtime.validity == auth::Validity::Certain
            && account
                .yggdrasil_token
                .as_ref()
                .is_some_and(|t| {
                    !t.token.trim().is_empty() && (t.not_after <= 0 || t.not_after > now_unix)
                });
        match runtime.state {
            auth::AccountState::Offline => {
                self.open_choose_offline_name(instance, target, Some(account), Self::offline_launch_reason(runtime));
                false
            }
            auth::AccountState::Expired
            | auth::AccountState::Errored
            | auth::AccountState::Disabled
            | auth::AccountState::Gone
            | auth::AccountState::Unchecked => {
                let reason = runtime
                    .error
                    .as_deref()
                    .filter(|e| !e.trim().is_empty())
                    .unwrap_or("Your Microsoft account session is not authenticated.");
                let spec = MessageBoxSpec::warning(
                    "msa-reauth-prompt",
                    "Account Needs Re-Authentication",
                    format!("{reason}\n\nWould you like to sign in with Microsoft again now?"),
                )
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("yes");
                self.open_message_box(
                    spec,
                    MessageContinuation::ReauthMsaAndLaunch(Box::new((
                        instance,
                        target,
                        account.account_key().to_owned(),
                    ))),
                );
                false
            }
            auth::AccountState::Online | auth::AccountState::Working if !token_usable => {
                let spec = MessageBoxSpec::warning(
                    "msa-reauth-prompt",
                    "Account Needs Re-Authentication",
                    "Your Microsoft account session is missing a valid Minecraft token.\n\nWould you like to sign in with Microsoft again now?",
                )
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("yes");
                self.open_message_box(
                    spec,
                    MessageContinuation::ReauthMsaAndLaunch(Box::new((
                        instance,
                        target,
                        account.account_key().to_owned(),
                    ))),
                );
                false
            }
            auth::AccountState::Online | auth::AccountState::Working => {
                if !account.owns_minecraft() {
                    self.offer_no_entitlement_demo(instance, target);
                    false
                } else if !account.has_profile() {
                    self.dialog = Some(Dialog::ProfileSetup(Box::new(
                        profile_setup_dialog::ProfileSetupState::new(
                            account.clone(),
                            Some((instance, target)),
                        ),
                    )));
                    false
                } else {
                    true
                }
            }
        }
    }

    fn offer_no_entitlement_demo(&mut self, instance: Instance, target: Option<LaunchTarget>) {
        if minecraft::supports_demo(&instance.version) {
            let spec = MessageBoxSpec::warning(
                "msa-demo-offer",
                "Play demo?",
                "This account does not own Minecraft.\nYou need to purchase the game first to play the full version.\n\nDo you want to play the demo?",
            )
            .with_buttons([
                MessageButton { label: "Play Demo".into(), ..MessageButton::yes() },
                MessageButton::cancel(),
            ])
            .with_default("cancel");
            self.open_message_box(spec, MessageContinuation::OfferDemoLaunch(instance, target));
        } else {
            self.show_error_box(
                "Minecraft Not Owned",
                MessageBoxIcon::Information,
                "This Microsoft account does not own Minecraft: Java Edition, and this version does not support Demo mode.",
            );
        }
    }

    fn offline_launch_reason(runtime: &AccountRuntimeState) -> OfflineLaunchReason {
        if runtime.server_unavailable {
            OfflineLaunchReason::AuthenticationUnavailable
        } else {
            OfflineLaunchReason::ConnectionLost
        }
    }

    fn offline_player_name<'a>(&'a self, account: Option<&'a Account>) -> &'a str {
        let remembered = self.preferences.last_offline_player_name.trim();
        if auth::valid_demo_name(remembered, true) {
            return remembered;
        }
        account.map(|account| account.username.as_str())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or("Player")
    }

    fn open_choose_offline_name(
        &mut self,
        instance: Instance,
        target: Option<LaunchTarget>,
        account: Option<&Account>,
        reason: OfflineLaunchReason,
    ) {
        self.dialog = Some(Dialog::ChooseOfflineName(Box::new(OfflineLaunchDraft {
            instance,
            target,
            account_key: account.map(|account| account.account_key().to_owned()),
            reason,
            name: self.offline_player_name(account).to_owned(),
            allow_invalid: false,
            focus: true,
        })));
    }

    fn pump_account_refresh(&mut self, ctx: &Context) {
        if let Some(wait) = &self.launch_refresh_wait {
            if self.account_refresh.active.is_some() || wait.cancel.load(Ordering::Relaxed) {
                return;
            }
            let account = self.accounts.iter().find(|a| a.matches_key(&wait.account_key)).cloned();
            let client_id = crate::build_config::msa_client_id(Some(&self.preferences.msa_client_id_override));
            if let (Some(account), Some(client_id)) = (account, client_id) {
                self.spawn_account_refresh(ctx, account, client_id, wait.cancel.clone());
            } else {
                self.launch_refresh_wait = None;
                self.clear_active_progress();
                self.show_error(anyhow::anyhow!("The account or Microsoft client ID is no longer available for launch."));
            }
            return;
        }
        if self.active_launch.as_ref().is_some_and(|launch| launch.started_at.is_none()) {
            return;
        }
        let now = Instant::now();
        let now_unix = Self::now_unix_secs();
        self.account_refresh.tick_hourly(
            now,
            &self.accounts,
            &self.preferences.active_account,
            &self.account_states,
            now_unix,
        );
        while let Some(key) =
            self.account_refresh
                .pop_ready(now, &self.accounts, &self.account_states, now_unix)
        {
            let Some(account) = self.accounts.iter().find(|a| a.matches_key(&key)).cloned() else {
                self.account_refresh.on_finished(&key, now);
                continue;
            };
            let Some(client_id) = crate::build_config::msa_client_id(Some(
                &self.preferences.msa_client_id_override,
            )) else {
                self.account_refresh.on_finished(&key, now);
                continue;
            };
            let cancel = Arc::new(AtomicBool::new(false));
            self.spawn_account_refresh(ctx, account, client_id, cancel);
            break;
        }
        if let Some(delay) = self.account_refresh.next_wakeup_delay(now) {
            ctx.request_repaint_after(delay);
        }
    }

    fn spawn_account_refresh(
        &mut self,
        ctx: &Context,
        account: Account,
        client_id: String,
        cancel: Arc<AtomicBool>,
    ) {
        let key = account.account_key().to_owned();
        self.account_refresh.claim_active(&key, cancel.clone());
        if let Some(st) = self.account_states.get_mut(&key) {
            st.state = auth::AccountState::Working;
        }
        let root = self.store.root.clone();
        let http = self.preferences.http_config();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let original = Box::new(account);
            let outcome = crate::system::msa::execute_auth_flow(
                &root,
                &http,
                &client_id,
                crate::system::msa::MsaFlowAction::Refresh(original.clone()),
                &cancel,
                |_| {},
            );
            let _ = tx.send(Event::AccountRefreshFinished { original, request: cancel, outcome });
            ctx.request_repaint();
        });
    }

    fn apply_account_refresh_outcome(
        &mut self,
        ctx: &Context,
        original: &Account,
        outcome: crate::system::msa::AuthFlowOutcome,
    ) {
        let key = original.account_key();
        let write = auth::save_msa_refresh_result(&self.store.root, original, &outcome.account, outcome.state);
        if !matches!(write, Ok(true)) {
            self.load_accounts();
            if let Some(state) = self.account_states.get_mut(key) {
                state.state = auth::AccountState::Unchecked;
                state.error = None;
                state.network_error = false;
                state.server_unavailable = false;
                state.validity = self.accounts.iter().find(|a| a.matches_key(key))
                    .map_or(auth::Validity::None, |account| account.validity);
            }
            let wait = self.launch_refresh_wait.take_if(|wait| wait.account_key == key);
            if wait.is_some() {
                self.clear_active_progress();
            }
            match write {
                Ok(_) => {
                    if let Some(wait) = wait && !wait.cancel.load(Ordering::Relaxed) {
                        self.launch_with_target(ctx, wait.instance, wait.target, Some(key));
                    }
                }
                Err(error) => self.show_error(error.context("Save the account refresh")),
            }
            return;
        }
        let cancelled = !outcome.network_error
            && outcome.state == auth::AccountState::Errored
            && outcome.error.as_deref() == Some("Authentication canceled.");
        let validity = match outcome.state {
            auth::AccountState::Online => outcome.account.validity,
            auth::AccountState::Expired => auth::Validity::None,
            _ => original.validity,
        };
        self.account_states.insert(key.to_owned(), AccountRuntimeState {
            state: if cancelled { auth::AccountState::Unchecked } else { outcome.state },
            error: if cancelled { None } else { outcome.error },
            network_error: outcome.network_error,
            server_unavailable: outcome.server_unavailable,
            validity,
            in_use: self.account_states.get(key).is_some_and(|s| s.in_use),
        });
        if matches!(outcome.state, auth::AccountState::Online | auth::AccountState::Expired) {
            self.load_accounts();
        }
        if outcome.state == auth::AccountState::Online {
            self.artwork.invalidate_account_faces();
        }

        if self
            .launch_refresh_wait
            .as_ref()
            .is_some_and(|wait| wait.account_key == key)
        {
            let wait = self.launch_refresh_wait.take().unwrap();
            self.clear_active_progress();
            if wait.cancel.load(Ordering::Relaxed) {
                self.flash = "Launch aborted.".into();
            } else if let Some(acct) = self.accounts.iter().find(|a| a.matches_key(key)).cloned() {
                let runtime = self.account_states.get(key).cloned().unwrap_or_default();
                if self.finish_msa_launch_checks(
                    ctx,
                    wait.instance.clone(),
                    wait.target.clone(),
                    &acct,
                    &runtime,
                ) {
                    self.launch_with_target(ctx, wait.instance, wait.target, Some(key));
                }
            }
        }
    }

    fn poll_launch_refresh_abort(&mut self) {
        if self
            .launch_refresh_wait
            .as_ref()
            .is_some_and(|wait| wait.cancel.load(Ordering::Relaxed))
            && let Some(wait) = self.launch_refresh_wait.take()
        {
            self.account_refresh.cancel_active(&wait.account_key);
            self.clear_active_progress();
            self.flash = "Launch aborted.".into();
        }
    }

    fn show_horizontal_toolbar(
        &mut self,
        ctx: &Context,
        toolbar: DockToolbar,
        area: ToolbarArea,
    ) -> egui::Rect {
        let (id, height, frame) = match toolbar {
            DockToolbar::Main => (
                "launcher_toolbar",
                38.0,
                Frame::side_top_panel(&ctx.style()).inner_margin(Margin::symmetric(3, 4)),
            ),
            DockToolbar::News => (
                "news_toolbar",
                29.0,
                Frame::side_top_panel(&ctx.style()).inner_margin(Margin {
                    left: 2,
                    right: 3,
                    top: 2,
                    bottom: 3,
                }),
            ),
            DockToolbar::Instance => (
                "instance_toolbar",
                34.0,
                Frame::side_top_panel(&ctx.style()).inner_margin(Margin::symmetric(3, 4)),
            ),
        };
        let panel = match area {
            ToolbarArea::Bottom => egui::TopBottomPanel::bottom(id),
            _ => egui::TopBottomPanel::top(id),
        };
        panel
            .exact_height(height)
            .frame(frame)
            .show(ctx, |ui| {
                self.disable_shell_input(ui);
                ui.multiply_opacity(self.docked_toolbar_opacity(ctx, toolbar));
                if self.konami.enabled {
                    theme::rainbow::paint_secret_gradient(ui, toolbar == DockToolbar::Instance, false);
                }
                match toolbar {
                    DockToolbar::Main => self.toolbars(ui),
                    DockToolbar::News => self.news_toolbar(ui),
                    DockToolbar::Instance => self.instance_tools(ui, area),
                }
            })
            .response
            .rect
    }

    fn docked_toolbar_opacity(&self, ctx: &Context, toolbar: DockToolbar) -> f32 {
        if self.preferences.lock_toolbars || self.shell_busy() {
            return 1.0;
        }
        let lift = if let Some(drag) = self.toolbar_drag.as_ref().filter(|drag| drag.toolbar == toolbar) {
            ease_out_cubic(toolbar_animation_progress(ctx, drag.started_at, TOOLBAR_POP_DURATION_SECS))
        } else if let Some(settle) = self.toolbar_settle.as_ref().filter(|settle| settle.toolbar == toolbar) {
            let t = toolbar_animation_progress(ctx, settle.started_at, TOOLBAR_SETTLE_DURATION_SECS);
            settle.lift * ease_out_cubic(1.0 - t)
        } else {
            0.0
        };
        1.0 - 0.86 * lift
    }

    fn handle_toolbar_drag(
        &mut self,
        ctx: &Context,
        screen: egui::Rect,
        dock_bounds: egui::Rect,
        top_bars: &[(DockToolbar, egui::Rect)],
        bottom_bars: &[(DockToolbar, egui::Rect)],
    ) {
        if self.preferences.lock_toolbars || self.shell_busy() {
            self.toolbar_drag = None;
            return;
        }
        let Some(mut drag) = self.toolbar_drag.take() else {
            return;
        };
        let now = Instant::now();
        let dt = now.saturating_duration_since(drag.last_frame_at).as_secs_f32().clamp(0.0, 0.1);
        drag.last_frame_at = now;
        let pop_t = toolbar_animation_progress(ctx, drag.started_at, TOOLBAR_POP_DURATION_SECS);

        let (pointer_pos, primary_down, canceled) = ctx.input(|input| {
            let primary = egui::PointerButton::Primary;
            let primary_down = input.pointer.button_down(primary);
            let released = input.pointer.button_released(primary);
            let pointer_pos = if released {
                input.pointer.interact_pos()
            } else {
                input.pointer.latest_pos()
            };
            let canceled = input.key_pressed(egui::Key::Escape)
                || !input.focused
                || pointer_pos.is_none()
                || (!released && !primary_down);
            (pointer_pos, primary_down, canceled)
        });
        if let Some(pos) = pointer_pos {
            drag.pointer_pos = pos;
        }
        let card_rect = floating_toolbar_card_rect(
            screen,
            drag.pointer_pos,
            drag.grip_pos,
            drag.toolbar,
            pop_t,
        );
        let target = if canceled {
            None
        } else {
            compute_toolbar_drop_target(
                drag.toolbar,
                drag.pointer_pos,
                dock_bounds,
                top_bars,
                bottom_bars,
                drag.original_area,
            )
        };
        let lift = ease_out_cubic(pop_t);
        if primary_down && !canceled {
            let factor = if ctx.style().animation_time <= 0.0 {
                1.0
            } else {
                1.0 - (-26.0 * dt.max(0.001)).exp()
            };
            let target_opacity = if target.is_some() { 1.0 } else { 0.0 };
            drag.preview_opacity += (target_opacity - drag.preview_opacity) * factor;
            if let Some(target) = target {
                let previous = drag.animated_preview.unwrap_or(target.preview_rect);
                drag.animated_preview = Some(lerp_rect(previous, target.preview_rect, factor));
            } else if drag.preview_opacity < 0.01 {
                drag.animated_preview = None;
            }
            let painter = toolbar_overlay_painter(ctx, screen);
            if let Some(rect) = drag.animated_preview {
                paint_toolbar_drop_preview(&painter, rect, drag.preview_opacity);
            }
            paint_floating_toolbar(&painter, drag.toolbar, &drag.icons, card_rect, lift, 1.0);
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            let preview_moving = target.zip(drag.animated_preview).is_some_and(|(target, current)| {
                current.min.distance(target.preview_rect.min) > 0.5
                    || current.max.distance(target.preview_rect.max) > 0.5
            });
            if pop_t < 1.0 || (target_opacity - drag.preview_opacity).abs() >= 0.01 || preview_moving {
                ctx.request_repaint();
            }
            self.toolbar_drag = Some(drag);
        } else {
            if let Some(target) = target
                && self
                    .preferences
                    .move_toolbar(drag.toolbar, target.area, target.anchor)
            {
                self.save_preferences();
            }
            self.toolbar_settle = Some(ToolbarSettleState {
                toolbar: drag.toolbar,
                from_rect: card_rect,
                lift,
                icons: drag.icons,
                started_at: now,
            });
            ctx.request_repaint();
        }
    }

    fn floating_toolbar_icons(&self, toolbar: DockToolbar) -> Vec<ToolbarPreviewIcon> {
        let actions: &[(&str, &str)] = match toolbar {
            DockToolbar::Main => &[
                ("new", "Add Instance"), ("viewfolder", "Folders"), ("settings", "Settings"),
                ("help", "Help"), ("checkupdate", "Update"),
            ],
            DockToolbar::News => &[("news", "News")],
            DockToolbar::Instance => &[
                ("launch", "Launch"), ("settings", "Edit"), ("viewfolder", "Folder"),
                ("export", "Export"), ("copy", "Copy"),
            ],
        };
        actions.iter().filter_map(|&(key, label)| {
            let texture = self.artwork.glyphs.get(key)?.id();
            Some(ToolbarPreviewIcon { texture, label })
        }).collect()
    }

    fn handle_toolbar_settle(&mut self, ctx: &Context, screen: egui::Rect) {
        if self.preferences.lock_toolbars || self.shell_busy() {
            self.toolbar_settle = None;
            return;
        }
        let Some(settle) = self.toolbar_settle.take() else {
            return;
        };
        let raw_t = toolbar_animation_progress(ctx, settle.started_at, TOOLBAR_SETTLE_DURATION_SECS);
        if raw_t >= 1.0 {
            return;
        }
        let Some(dest_rect) = self.last_toolbar_rects[settle.toolbar.index()] else {
            return;
        };
        let size = settle.from_rect.size() * 0.84;
        let landing_min = if settle.toolbar == DockToolbar::Instance {
            pos2(dest_rect.center().x - size.x * 0.5, dest_rect.top() + 4.0)
        } else {
            pos2(dest_rect.left() + 4.0, dest_rect.center().y - size.y * 0.5)
        };
        let landing = toolbar_card_at(screen, landing_min, size);
        let rect = lerp_rect(settle.from_rect, landing, ease_out_cubic(raw_t));
        let opacity = 1.0 - ease_out_cubic(raw_t * raw_t);
        let painter = toolbar_overlay_painter(ctx, screen);
        paint_floating_toolbar(&painter, settle.toolbar, &settle.icons, rect, settle.lift * (1.0 - raw_t), opacity);
        self.toolbar_settle = Some(settle);
        ctx.request_repaint();
    }
}

fn toolbar_thickness(toolbar: DockToolbar, area: ToolbarArea) -> f32 {
    match toolbar {
        DockToolbar::Main => 38.0,
        DockToolbar::News => 29.0,
        DockToolbar::Instance => {
            if area.is_horizontal() {
                34.0
            } else {
                INSTANCE_TOOLBAR_WIDTH
            }
        }
    }
}

fn horizontal_drop_slot(
    toolbar: DockToolbar,
    area: ToolbarArea,
    pointer_y: f32,
    dock_bounds: egui::Rect,
    bars_in_area: &[(DockToolbar, egui::Rect)],
) -> (Option<(DockToolbar, bool)>, egui::Rect) {
    let h = toolbar_thickness(toolbar, area);
    let others: Vec<(DockToolbar, egui::Rect)> = bars_in_area
        .iter()
        .copied()
        .filter(|(tb, _)| *tb != toolbar)
        .collect();
    let insert_idx = others
        .iter()
        .position(|(_, rect)| pointer_y < rect.center().y)
        .unwrap_or(others.len());
    let anchor = if others.is_empty() {
        None
    } else if insert_idx < others.len() {
        Some((others[insert_idx].0, true))
    } else {
        others.last().map(|(tb, _)| (*tb, false))
    };
    let y = match area {
        ToolbarArea::Top => {
            dock_bounds.top()
                + others[..insert_idx]
                    .iter()
                    .map(|(_, rect)| rect.height())
                    .sum::<f32>()
        }
        ToolbarArea::Bottom => {
            let below_h: f32 = others[insert_idx..]
                .iter()
                .map(|(_, rect)| rect.height())
                .sum();
            dock_bounds.bottom() - below_h - h
        }
        _ => dock_bounds.top(),
    };
    (
        anchor,
        egui::Rect::from_min_size(pos2(dock_bounds.left(), y), vec2(dock_bounds.width(), h)),
    )
}

fn compute_toolbar_drop_target(
    toolbar: DockToolbar,
    pointer: Pos2,
    dock_bounds: egui::Rect,
    top_bars: &[(DockToolbar, egui::Rect)],
    bottom_bars: &[(DockToolbar, egui::Rect)],
    original_area: ToolbarArea,
) -> Option<ToolbarDropTarget> {
    if !dock_bounds.expand(24.0).contains(pointer) {
        return None;
    }
    let p = dock_bounds.clamp(pointer);
    let cur_side_top = top_bars.last().map_or(dock_bounds.top(), |(_, r)| r.bottom());
    let cur_side_bottom = bottom_bars
        .first()
        .map_or(dock_bounds.bottom(), |(_, r)| r.top());
    let in_origin_left = original_area == ToolbarArea::Left
        && p.x <= dock_bounds.left() + INSTANCE_TOOLBAR_WIDTH + 8.0
        && p.y >= cur_side_top
        && p.y <= cur_side_bottom;
    let in_origin_right = original_area == ToolbarArea::Right
        && p.x >= dock_bounds.right() - INSTANCE_TOOLBAR_WIDTH - 8.0
        && p.y >= cur_side_top
        && p.y <= cur_side_bottom;

    let top_span = ((cur_side_top - dock_bounds.top()) + 52.0)
        .max(dock_bounds.height() * 0.25)
        .min(dock_bounds.height() * 0.48);
    let bottom_span = ((dock_bounds.bottom() - cur_side_bottom) + 52.0)
        .max(dock_bounds.height() * 0.25)
        .min(dock_bounds.height() * 0.48);
    let side_span = (INSTANCE_TOOLBAR_WIDTH + 32.0).min(dock_bounds.width() * 0.30);

    let mut best: Option<(f32, ToolbarArea)> = None;
    let mut consider = |area: ToolbarArea, dist: f32, span: f32| {
        if dist <= span && span > 0.0 {
            let score = dist / span;
            if best.is_none_or(|(best_score, _)| score < best_score) {
                best = Some((score, area));
            }
        }
    };

    let side_col_block = in_origin_left || in_origin_right;
    if toolbar.allows(ToolbarArea::Top) && !side_col_block {
        consider(ToolbarArea::Top, (p.y - dock_bounds.top()).max(0.0), top_span);
    }
    if toolbar.allows(ToolbarArea::Bottom) && !side_col_block {
        consider(
            ToolbarArea::Bottom,
            (dock_bounds.bottom() - p.y).max(0.0),
            bottom_span,
        );
    }
    if toolbar.allows(ToolbarArea::Left) {
        consider(
            ToolbarArea::Left,
            (p.x - dock_bounds.left()).max(0.0),
            side_span,
        );
    }
    if toolbar.allows(ToolbarArea::Right) {
        consider(
            ToolbarArea::Right,
            (dock_bounds.right() - p.x).max(0.0),
            side_span,
        );
    }

    let (_, area) = best?;
    let post_side_top = dock_bounds.top()
        + top_bars
            .iter()
            .filter(|(tb, _)| *tb != toolbar)
            .map(|(_, rect)| rect.height())
            .sum::<f32>();
    let post_side_bottom = dock_bounds.bottom()
        - bottom_bars
            .iter()
            .filter(|(tb, _)| *tb != toolbar)
            .map(|(_, rect)| rect.height())
            .sum::<f32>();

    let (anchor, preview_rect) = match area {
        ToolbarArea::Top => horizontal_drop_slot(toolbar, area, p.y, dock_bounds, top_bars),
        ToolbarArea::Bottom => horizontal_drop_slot(toolbar, area, p.y, dock_bounds, bottom_bars),
        ToolbarArea::Left => (
            None,
            egui::Rect::from_min_max(
                pos2(dock_bounds.left(), post_side_top),
                pos2(dock_bounds.left() + INSTANCE_TOOLBAR_WIDTH, post_side_bottom),
            ),
        ),
        ToolbarArea::Right => (
            None,
            egui::Rect::from_min_max(
                pos2(dock_bounds.right() - INSTANCE_TOOLBAR_WIDTH, post_side_top),
                pos2(dock_bounds.right(), post_side_bottom),
            ),
        ),
    };
    Some(ToolbarDropTarget {
        area,
        anchor,
        preview_rect,
    })
}

fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    let u = t - 1.0;
    1.0 + C3 * u * u * u + C1 * u * u
}

fn lerp_pos2(a: Pos2, b: Pos2, t: f32) -> Pos2 {
    a + (b - a) * t
}

fn lerp_rect(a: egui::Rect, b: egui::Rect, t: f32) -> egui::Rect {
    let t = t.clamp(0.0, 1.0);
    egui::Rect::from_min_max(lerp_pos2(a.min, b.min, t), lerp_pos2(a.max, b.max, t))
}

fn toolbar_animation_progress(ctx: &Context, started_at: Instant, duration: f32) -> f32 {
    if ctx.style().animation_time <= 0.0 {
        return 1.0;
    }
    (started_at.elapsed().as_secs_f32() / duration).clamp(0.0, 1.0)
}

fn toolbar_floating_card_size(toolbar: DockToolbar) -> Vec2 {
    match toolbar {
        DockToolbar::Main => vec2(252.0, 38.0),
        DockToolbar::Instance => vec2(INSTANCE_TOOLBAR_WIDTH, 168.0),
        DockToolbar::News => vec2(144.0, 34.0),
    }
}

fn toolbar_card_at(screen: egui::Rect, min: Pos2, size: Vec2) -> egui::Rect {
    let inset = (screen.width().min(screen.height()) * 0.5).clamp(0.0, 3.0);
    let bounds = screen.shrink(inset);
    let size = size.min(bounds.size()).max(Vec2::ZERO);
    let max = (bounds.max - size).max(bounds.min);
    let min = egui::Rect::from_min_max(bounds.min, max).clamp(min);
    egui::Rect::from_min_size(min, size)
}

fn floating_toolbar_card_rect(
    screen: egui::Rect,
    pointer_pos: Pos2,
    grip_pos: Pos2,
    toolbar: DockToolbar,
    pop_t: f32,
) -> egui::Rect {
    let move_t = ease_out_cubic(pop_t);
    let size = toolbar_floating_card_size(toolbar) * (0.86 + 0.14 * ease_out_back(pop_t));
    let anchor = lerp_pos2(grip_pos, pointer_pos, move_t);
    let min = if toolbar == DockToolbar::Instance {
        anchor - vec2(size.x * 0.5, 10.0 + move_t * 5.0)
    } else {
        anchor - vec2(12.0, size.y * 0.5 + move_t * 5.0)
    };
    toolbar_card_at(screen, min, size)
}

fn toolbar_overlay_painter(ctx: &Context, screen: egui::Rect) -> egui::Painter {
    let layer = egui::LayerId::new(egui::Order::Foreground, Id::new("toolbar-drag-overlay"));
    ctx.layer_painter(layer).with_clip_rect(screen)
}

fn paint_toolbar_drop_preview(painter: &egui::Painter, rect: egui::Rect, opacity: f32) {
    let accent = painter.ctx().style().visuals.selection.bg_fill;
    painter.rect(
        rect.shrink(1.0),
        4.0,
        accent.gamma_multiply(0.16 * opacity),
        Stroke::new(1.5_f32, accent.gamma_multiply(0.84 * opacity)),
        egui::StrokeKind::Inside,
    );
}

fn paint_floating_toolbar(
    painter: &egui::Painter,
    toolbar: DockToolbar,
    icons: &[ToolbarPreviewIcon],
    rect: egui::Rect,
    lift: f32,
    opacity: f32,
) {
    let style = painter.ctx().style();
    let visuals = &style.visuals;
    let mut painter = painter.clone();
    painter.multiply_opacity(opacity);
    for (spread, offset, alpha) in [(9.0, 6.0, 18), (5.0, 4.0, 23), (2.0, 2.0, 38)] {
        let shadow = rect.expand(spread * lift).translate(vec2(0.0, offset * lift));
        painter.rect_filled(shadow, 6.0, Color32::from_black_alpha(alpha).gamma_multiply(lift));
    }
    painter.rect(
        rect,
        4.0,
        visuals.panel_fill,
        Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
    let painter = painter.with_clip_rect(rect);
    let uv = egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
    let horizontal = toolbar != DockToolbar::Instance;
    let grip = if horizontal {
        pos2(rect.left() + 11.0, rect.center().y)
    } else {
        pos2(rect.center().x, rect.top() + 8.0)
    };
    for row in [-4.5, -1.5, 1.5, 4.5] {
        for col in [-1.5, 1.5] {
            let offset = if horizontal { vec2(col, row) } else { vec2(row, col) };
            painter.circle_filled(grip + offset, 0.85, visuals.weak_text_color());
        }
    }

    if horizontal {
        let mut x = rect.left() + 23.0;
        for icon in icons {
            painter.image(
                icon.texture,
                egui::Rect::from_center_size(pos2(x + 8.0, rect.center().y), Vec2::splat(16.0)),
                uv,
                Color32::WHITE,
            );
            x += 20.0;
        }
        painter.text(
            pos2(x + 2.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            toolbar.label(),
            FontId::proportional(12.0),
            visuals.text_color(),
        );
    } else {
        let header_y = rect.top() + 22.0;
        painter.text(
            pos2(rect.center().x, header_y),
            egui::Align2::CENTER_CENTER,
            toolbar.label(),
            FontId::proportional(12.0),
            visuals.text_color(),
        );
        let actions_top = rect.top() + 33.0;
        let row_height = ((rect.bottom() - actions_top - 5.0) / icons.len().max(1) as f32).clamp(0.0, 25.0);
        for (row, icon) in icons.iter().enumerate() {
            let y = actions_top + (row as f32 + 0.5) * row_height;
            painter.image(
                icon.texture,
                egui::Rect::from_center_size(pos2(rect.left() + 18.0, y), Vec2::splat(16.0)),
                uv,
                Color32::WHITE,
            );
            painter.text(
                pos2(rect.left() + 32.0, y),
                egui::Align2::LEFT_CENTER,
                icon.label,
                FontId::proportional(12.0),
                visuals.text_color(),
            );
        }
    }
}
