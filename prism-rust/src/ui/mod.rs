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
pub(in crate::ui) use crate::commandline::{self, StartupAction};
pub(in crate::ui) use crate::curseforge::{CurseForgeClient, FlameApiError, FlameResolvedFile};
pub(in crate::ui) use crate::instances::{GameWindow, Instance, PreparedFlamePack, Store};
pub(in crate::ui) use crate::local_peer::LocalPeer;
#[cfg(target_os = "macos")]
pub(in crate::ui) use crate::macos_menu::NativeMenu;
pub(in crate::ui) use crate::minecraft::{self, GameProcessState, LaunchCommands, LaunchSettings, LaunchTarget, Version};
pub(in crate::ui) use crate::shortcut;

mod appearance_preview;
mod artwork;
mod atl_browser;
mod atl_install;
mod browser_ui;
mod custom_commands;
mod custom_icons;
mod update_dialog;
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
mod message_box;
mod modpack_browser;
mod modpack_install;
mod msa_login_dialog;
mod new_instance_dialog;
mod pack_export;
mod preferences;
mod profile_setup_dialog;
mod project_item;
mod resource_browser;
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
#[cfg(all(windows, target_arch = "x86_64"))]
pub(in crate::ui) use java_discovery::ManagedJavaInstall;
pub(in crate::ui) use managed_pack::{ManagedPackEditor, ManagedPackEvent};
pub(in crate::ui) use message_box::*;
pub(in crate::ui) use modpack_browser::{BrowserEvent, ModpackBrowser};
pub(in crate::ui) use modpack_browser::{Request, spawn_request};
pub(in crate::ui) use modpack_install::{PackInstall, PreparedArchive};
pub(in crate::ui) use new_instance_dialog::*;
pub(in crate::ui) use pack_export::PackExportForm;
pub(in crate::ui) use preferences::*;
pub(crate) use project_item::ProjectItem;
pub(in crate::ui) use settings_dialog::*;
use setup_wizard::{SetupWizardState, WizardOutcome};
pub(in crate::ui) use shortcut_dialog::{ShortcutDestination, ShortcutDialogAction, ShortcutDraft, ShortcutRequest};
pub(in crate::ui) use skin_dialog::*;
pub(in crate::ui) use state::*;
pub(in crate::ui) use technic_browser::{TechnicBrowser, TechnicBrowserEvent};
pub(in crate::ui) use widgets::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::ui) enum MemoryPressureKind {
    LowFreeMemory {
        allocated_mib: u32,
        free_mib: u64,
        total_mib: u64,
    },
}

pub(in crate::ui) fn check_memory_pressure(
    allocated_mib: u32,
    available_mib: Option<u64>,
    total_mib: Option<u64>,
    warn_low_memory: bool,
) -> Option<MemoryPressureKind> {
    if !warn_low_memory {
        return None;
    }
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
}

#[derive(Clone, Debug)]
struct ActiveLaunchSession {
    instance_id: String,
    account_key: Option<String>,
    started_at: Option<Instant>,
    close_after_launch: bool,
    quit_after_game_stop: bool,
    show_console_on_launch: bool,
    show_console_on_error: bool,
    auto_close_console: bool,
    record_game_time: bool,
    minimized_by_launch: bool,
}

const TOOLBAR_POP_DURATION_SECS: f32 = 0.16;
const TOOLBAR_SETTLE_DURATION_SECS: f32 = 0.16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ToolbarDropTarget {
    area: ToolbarArea,
    anchor: Option<(DockToolbar, bool)>,
    preview_rect: egui::Rect,
}

#[derive(Clone, Debug)]
struct ToolbarDragState {
    toolbar: DockToolbar,
    pointer_pos: Pos2,
    original_area: ToolbarArea,
    source_rect: egui::Rect,
    started_at: Instant,
    last_frame_at: Instant,
    animated_preview: Option<egui::Rect>,
    preview: Option<ToolbarDropTarget>,
}

#[derive(Clone, Debug)]
struct ToolbarSettleState {
    toolbar: DockToolbar,
    from_rect: egui::Rect,
    started_at: Instant,
}

pub struct Launcher {
    store: Store,
    local_peer: Option<LocalPeer>,
    artwork: Artwork,
    theme_registry: theme::ThemeRegistry,
    active_theme: theme::ResolvedTheme,
    #[cfg(target_os = "macos")]
    native_menu: Option<NativeMenu>,
    instances: Vec<Instance>,
    accounts: Vec<Account>,
    pub(in crate::ui) account_states: HashMap<String, AccountRuntimeState>,
    pub(in crate::ui) account_refresh: AccountRefreshScheduler,
    collapsed: HashSet<String>,
    group_icons: HashMap<String, String>,
    selected: Option<String>,
    preferences: Preferences,
    versions: Vec<Version>,
    versions_loading: bool,
    world_join_support: HashMap<String, Request<bool>>,
    modpack_install: Option<PackInstall>,
    queued_imports: VecDeque<ArchiveInput>,
    setup_wizard: Option<SetupWizardState>,
    pending_startup_launch: Option<commandline::LaunchIntent>,
    pending_instance_editor: Option<String>,
    version_error: Option<String>,
    dialog: Option<Dialog>,
    inline_rename: Option<InlineRename>,
    flash: String,
    error: Option<String>,
    error_title: Option<String>,
    error_icon: MessageBoxIcon,
    error_state: MessageBoxState,
    log: VecDeque<String>,
    log_revision: u64,
    log_sink: LogSink,
    launcher_cancel: Option<Arc<AtomicBool>>,
    active_launch: Option<ActiveLaunchSession>,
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
    show_offline_account_input: bool,
    pub(in crate::ui) msa_login: Option<msa_login_dialog::MsaLoginDialog>,
    pub(in crate::ui) launch_refresh_wait: Option<PendingRefreshLaunch>,
    pub(in crate::ui) pending_reauth_launch: Option<(Instance, Option<LaunchTarget>)>,
    java_test_status: Option<String>,
    java_test_ok: bool,
    java_test_request: Option<u64>,
    pub(in crate::ui) pending_settings_modal: Option<SettingsMessageModal>,
    java_discovery: JavaDiscovery,
    #[cfg(all(windows, target_arch = "x86_64"))]
    managed_java_install: ManagedJavaInstall,
    settings_backup: Option<Preferences>,
    new_instance_draft: Option<Box<NewForm>>,
    latest_news: Option<crate::news::NewsItem>,
    news_failed: bool,
    news_loading: bool,
    news_checked: bool,
    toolbar_drag: Option<ToolbarDragState>,
    toolbar_settle: Option<ToolbarSettleState>,
    last_toolbar_rects: [Option<egui::Rect>; 3],
    updater: update_dialog::LauncherUpdater,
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

    pub(crate) fn new_with_context(ctx: &Context, store: Store) -> Self {
        let (tx, rx) = mpsc::channel();
        Self::configure_fonts(ctx);
        let theme_registry = theme::ThemeRegistry::default();
        let initial_os_dark = ctx
            .system_theme()
            .map_or_else(|| ctx.style().visuals.dark_mode, |t| t == egui::Theme::Dark);
        let initial_theme = theme_registry.resolve("system", initial_os_dark);
        ctx.all_styles_mut(|style| {
            initial_theme.apply_to_egui_visuals(&mut style.visuals);
            Self::apply_layout_style(&initial_theme, style);
        });
        let mut launcher = Self {
            preferences: Preferences::default(),
            local_peer: None,
            artwork: Artwork::new(ctx),
            theme_registry,
            active_theme: initial_theme,
            #[cfg(target_os = "macos")]
            native_menu: None,
            instances: Vec::new(),
            accounts: Vec::new(),
            account_states: HashMap::new(),
            account_refresh: AccountRefreshScheduler::default(),
            collapsed: HashSet::new(),
            group_icons: HashMap::new(),
            selected: None,
            versions: Vec::new(),
            versions_loading: false,
            world_join_support: HashMap::new(),
            modpack_install: None,
            queued_imports: VecDeque::new(),
            setup_wizard: None,
            pending_startup_launch: None,
            pending_instance_editor: None,
            version_error: None,
            dialog: None,
            inline_rename: None,
            flash: String::new(),
            error: None,
            error_title: None,
            error_icon: MessageBoxIcon::Critical,
            error_state: MessageBoxState::default(),
            log: VecDeque::new(),
            log_revision: 0,
            log_sink: LogSink::default(),
            launcher_cancel: None,
            active_launch: None,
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
            show_offline_account_input: false,
            msa_login: None,
            launch_refresh_wait: None,
            pending_reauth_launch: None,
            java_test_status: None,
            java_test_ok: true,
            java_test_request: None,
            pending_settings_modal: None,
            java_discovery: JavaDiscovery::default(),
            #[cfg(all(windows, target_arch = "x86_64"))]
            managed_java_install: ManagedJavaInstall::default(),
            settings_backup: None,
            new_instance_draft: None,
            latest_news: None,
            news_failed: false,
            news_loading: false,
            news_checked: false,
            toolbar_drag: None,
            toolbar_settle: None,
            last_toolbar_rects: [None; 3],
            updater: update_dialog::LauncherUpdater::new(&store.root),
            request_id: 0,
            store,
            tx,
            rx,
        };
        let has_saved_prefs = Preferences::file_path(&launcher.store.root).exists();
        match Preferences::read(&launcher.store.root) {
            Ok(mut preferences) => {
                preferences.normalize_appearance();
                let migrated = preferences.apply_default_window_size(
                    crate::system::display::primary_display_resolution(),
                );
                if has_saved_prefs && migrated {
                    let _ = preferences.write(&launcher.store.root);
                }
                launcher.preferences = preferences;
            }
            Err(error) => launcher.show_error(error),
        }
        launcher.reload_theme_registry();
        launcher.apply_icons_folder();
        launcher.apply_http_config();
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

    fn apply_layout_style(resolved: &theme::ResolvedTheme, style: &mut egui::Style) {
        let radius = match resolved.id.as_str() {
            "windows" => CornerRadius::same(1),
            "windowsvista" => CornerRadius::same(2),
            _ => CornerRadius::same(4),
        };
        style.visuals.widgets.inactive.corner_radius = radius;
        style.visuals.widgets.hovered.corner_radius = radius;
        style.visuals.widgets.active.corner_radius = radius;
        style.visuals.widgets.open.corner_radius = radius;
        style.spacing.item_spacing = vec2(7.0, 5.0);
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
        let checkbox_fill = if matches!(self.active_theme.id.as_str(), "windows11" | "system")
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
        matches!(id, "system" | "windows11" | "fusion")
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
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(window_theme));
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

    fn sync_default_window_size(&mut self, ctx: &Context) {
        if self.preferences.default_window_size_applied {
            return;
        }
        if self
            .preferences
            .apply_default_window_size(Self::egui_monitor_pixels(ctx))
            && Preferences::file_path(&self.store.root).exists()
        {
            let _ = self.preferences.write(&self.store.root);
        }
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
            if self.launcher_cancel.is_none()
                && self.modpack_install.is_none()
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
            let spec = MessageBoxSpec::warning(
                "delete-instance",
                "Confirm Deletion",
                format!(
                    "You are about to delete \"{}\".\nThis may be permanent and will completely delete the instance.\n\nAre you sure?",
                    instance.name
                ),
            )
            .with_buttons([MessageButton::yes(), MessageButton::no()])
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
        self.artwork.clear_custom_cache();
        match self.store.list_with_group_visibility() {
            Ok(crate::instances::InstanceListing {
                mut instances,
                collapsed_groups: collapsed,
                group_icons: icons,
            }) => {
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
        match auth::load_accounts_with_active(&self.store.root) {
            Ok((mut accounts, imported_active)) => {
                let order: HashMap<_, _> = self
                    .preferences
                    .account_order
                    .iter()
                    .enumerate()
                    .map(|(idx, key)| (key.as_str(), idx))
                    .collect();
                accounts.sort_by_key(|account| {
                    order
                        .get(account.account_key())
                        .or_else(|| {
                            (!account.uuid.is_empty()).then(|| order.get(account.uuid.as_str())).flatten()
                        })
                        .copied()
                        .unwrap_or(usize::MAX)
                });
                let selected_key = self
                    .selected_account_idx
                    .and_then(|idx| self.accounts.get(idx))
                    .map(|selected| selected.account_key().to_owned());
                self.selected_account_idx = selected_key
                    .as_deref()
                    .and_then(|key| accounts.iter().position(|account| account.matches_key(key)));
                self.accounts = accounts;
                self.account_states.retain(|key, _| {
                    self.accounts.iter().any(|account| account.matches_key(key))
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
                            validity: account.validity,
                            in_use: false,
                        });
                }
                if self.preferences.active_account.trim().is_empty()
                    && let Some(active) = imported_active
                    && let Some(matched) = self.accounts.iter().find(|account| account.matches_key(&active))
                {
                    self.set_active_account(matched.account_key().to_owned());
                } else if !self.preferences.active_account.is_empty()
                    && !self
                        .accounts
                        .iter()
                        .any(|account| account.matches_key(&self.preferences.active_account))
                {
                    let key = self
                        .accounts
                        .first()
                        .map(|account| account.account_key().to_owned())
                        .unwrap_or_default();
                    self.set_active_account(key);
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
        #[cfg(all(windows, target_arch = "x86_64"))]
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

    pub(super) fn resume_after_settings(&mut self) {
        self.resume_new_instance();
        self.resume_edit_instance();
    }

    fn resume_edit_instance(&mut self) {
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
        self.selected_additional_inst_dir = None;
        self.selected_env_var_idx = None;
        self.selected_world_tool_idx = None;
        self.settings_initial_pastebin = None;
        self.java_test_status = None;
        self.java_test_ok = true;
        self.java_test_request = None;
        self.pending_settings_modal = None;
        self.java_discovery = JavaDiscovery::default();
        #[cfg(all(windows, target_arch = "x86_64"))]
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

    fn is_instance_running(&self, instance: &Instance) -> bool {
        self.active_launch
            .as_ref()
            .is_some_and(|session| session.instance_id == instance.id)
    }

    fn launch_offline(&mut self, ctx: &Context, instance: Instance) {
        self.launch_with_mode(ctx, instance, None, None, LaunchSessionMode::Offline(None));
    }

    fn launch_demo(&mut self, instance: Instance) {
        if self.launcher_cancel.is_none() && minecraft::supports_demo(&instance.version) {
            self.dialog = Some(Dialog::Demo(instance, DemoNameDraft {
                name: "Player".into(), allow_invalid: false, focus: true,
            }));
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
        let account = self.accounts.iter().find(|account| match profile {
            Some(profile) => {
                account.matches_key(profile)
                    || (!account.username.is_empty() && account.username == profile)
            }
            None => account.matches_key(&self.preferences.active_account),
        });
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
                return Ok(Some(ResolvedLaunchAccount::Temporary {
                    session: Box::new(auth::offline_session(trimmed)),
                    demo: false,
                }));
            }
        }
        Ok(account.map(|account| ResolvedLaunchAccount::Stored {
            uuid: account.account_key().to_owned(),
        }))
    }

    pub(super) fn confirm_kill_minecraft(&mut self) {
        self.restart_queued = None;
        if let Some(cancelled) = &self.launcher_cancel {
            cancelled.store(true, Ordering::Relaxed);
            self.flash = "Stopping Minecraft…".into();
        }
    }

    pub(super) fn perform_instance_folder_rename(&mut self, instance: &Instance, target_id: &str) {
        match self.store.rename_instance_folder(instance, target_id) {
            Ok(renamed) => {
                let old_id = &instance.id;
                let new_id = &renamed.id;
                let mut prefs_dirty = false;
                if self.preferences.last_instance == *old_id {
                    self.preferences.last_instance.clone_from(new_id);
                    prefs_dirty = true;
                }
                if let Some(cmds) = self.preferences.applied_instance_commands.remove(old_id) {
                    self.preferences
                        .applied_instance_commands
                        .insert(new_id.clone(), cmds);
                    prefs_dirty = true;
                }
                if let Some(backup) = &mut self.settings_backup {
                    if backup.last_instance == *old_id {
                        backup.last_instance.clone_from(new_id);
                    }
                    if let Some(cmds) = backup.applied_instance_commands.remove(old_id) {
                        backup.applied_instance_commands.insert(new_id.clone(), cmds);
                    }
                }
                if prefs_dirty {
                    self.save_preferences();
                }
                if let Some(badge) = self.instance_badges.remove(old_id) {
                    self.instance_badges.insert(new_id.clone(), badge);
                }
                if self.log_instance.as_deref() == Some(old_id.as_str()) {
                    self.log_instance = Some(new_id.clone());
                }
                if self.selected_editor.as_deref() == Some(old_id.as_str()) {
                    self.selected_editor = Some(new_id.clone());
                }
                if let Some((ref mut edit_id, _)) = self.edit_return
                    && edit_id == old_id
                {
                    edit_id.clone_from(new_id);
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
        if self.instance_downloads.contains(&instance.id) {
            self.flash = "This instance is still downloading files.".into();
            return;
        }
        if self.launcher_cancel.is_some() || self.updater.download.is_some()
            || self.updater.exiting || !self.save_edit_page_settings()
        {
            return;
        }
        let instance_overrides = match instance.launch_overrides() {
            Ok(overrides) => overrides,
            Err(error) => {
                self.show_error(error);
                return;
            }
        };
        let effective_profile = profile.or(instance_overrides.account_id.as_deref());
        let resolved = match self.resolve_launch_account(effective_profile, mode.clone()) {
            Ok(Some(resolved)) => resolved,
            Ok(None) => {
                if mode == LaunchSessionMode::Normal {
                    let (id, title, prompt_msg, busy_msg) = if self.accounts.is_empty() {
                        (
                            "no-accounts-launch",
                            "No Accounts",
                            "In order to play Minecraft, you must have at least one Microsoft account which owns Minecraft logged in. Would you like to open the account manager to add an account now?",
                            "In order to play Minecraft, you must have at least one Microsoft account which owns Minecraft logged in.",
                        )
                    } else {
                        (
                            "no-default-account-launch",
                            "No Default Account",
                            "No default account is selected for launch. Would you like to open the account manager to select an account now?",
                            "No default account is selected for launch. Select a default account in Settings → Accounts before launching Minecraft.",
                        )
                    };
                    if self.shell_busy() {
                        self.show_error_box(title, MessageBoxIcon::Information, busy_msg);
                    } else {
                        let spec = MessageBoxSpec::information(id, title, prompt_msg)
                            .with_buttons([MessageButton::yes(), MessageButton::no()])
                            .with_default("yes");
                        self.open_message_box(spec, MessageContinuation::OpenAccounts);
                    }
                    return;
                }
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
            Err(error) => {
                self.show_error(error);
                return;
            }
        };
        if let ResolvedLaunchAccount::Stored { uuid: ref key } = resolved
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
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            settings.native_openal = native_libs
                .openal
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            settings.native_sdl = native_libs
                .sdl
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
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
        if let Some(env_vars) = overrides.env {
            settings.environment = env_vars
                .into_iter()
                .filter(|(k, _)| !k.trim().is_empty())
                .collect();
        }
        settings.demo = matches!(&resolved, ResolvedLaunchAccount::Temporary { demo: true, .. });
        let allocated_mib = settings.min_mb.max(settings.max_mb);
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
        };
        if let Some(MemoryPressureKind::LowFreeMemory {
            allocated_mib,
            free_mib,
            total_mib,
        }) = check_memory_pressure(
            allocated_mib,
            available_memory_mib(),
            total_memory_mib(),
            warn_enabled,
        ) {
            let body = format!(
                "There might not be enough free RAM to launch this instance with the current memory settings.\n\n\
                 Maximum allocated: {allocated_mib} MiB\n\
                 Free: {free_mib} MiB (out of {total_mib} MiB total)\n\n\
                 Launch anyway? This may cause slowdowns in the game and your system."
            );
            if self.shell_busy() {
                self.show_error_box("Low free memory", MessageBoxIcon::Warning, body);
            } else {
                let spec = MessageBoxSpec::warning("low-free-memory", "Low free memory", body)
                    .with_buttons([MessageButton::yes(), MessageButton::no()])
                    .with_default("no");
                self.open_message_box(
                    spec,
                    MessageContinuation::ProceedLaunch(Box::new(pending)),
                );
            }
            return;
        }
        self.spawn_prepared_launch(ctx, pending);
    }

    pub(super) fn spawn_prepared_launch(&mut self, ctx: &Context, pending: PendingLaunch) {
        if self.updater.download.is_some()
            || self.updater.exiting
            || self.instance_downloads.contains(&pending.instance.id)
        {
            return;
        }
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
        } = pending;
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        let cancelled = Arc::new(AtomicBool::new(false));
        self.launcher_cancel = Some(cancelled.clone());
        let claimed_key = match &resolved {
            ResolvedLaunchAccount::Stored { uuid } => Some(uuid.clone()),
            ResolvedLaunchAccount::Temporary { .. } => None,
        };
        if let Some(ref key) = claimed_key {
            self.account_states.entry(key.clone()).or_default().in_use = true;
        }
        self.active_launch = Some(ActiveLaunchSession {
            instance_id: instance.id.clone(),
            account_key: claimed_key,
            started_at: None,
            close_after_launch,
            quit_after_game_stop,
            show_console_on_launch,
            show_console_on_error,
            auto_close_console,
            record_game_time,
            minimized_by_launch: false,
        });
        self.instance_badges.remove(&instance.id);
        self.flash = format!("Preparing {}…", instance.name);
        self.log.clear();
        self.log_sink.clear();
        self.log_revision = self.log_sink.revision();
        self.log_instance = Some(instance.id.clone());
        if show_console_on_launch && self.dialog.is_none() && self.selected_editor.is_none() {
            self.open_edit_log(instance.clone());
        }
        let sink = self.log_sink.clone();
        thread::spawn(move || {
            // `run_guarded` guarantees `Exited` is always sent, even if launching panics.
            // Without it the launcher would stay "running" forever and refuse new launches.
            let result = run_guarded(|| {
                let session = match resolved {
                    ResolvedLaunchAccount::Temporary { mut session, demo } => {
                        if !demo {
                            auth::attach_skin_for_username(&root, &mut session);
                        }
                        Ok(*session)
                    }
                    ResolvedLaunchAccount::Stored { uuid } => auth::session(&root, &uuid),
                };
                match session {
                    Ok(session) => minecraft::launch_with_game_state(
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
                    ),
                    Err(error) => {
                        if sink.push(format!("Launch failed: {error:#}")) {
                            ctx.request_repaint_after(LOG_REPAINT_INTERVAL);
                        }
                        Err(error)
                    }
                }
            });
            let _ = tx.send(Event::Exited(instance.id, result));
            ctx.request_repaint();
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
        if let Some(rev) = self.log_sink.drain_into(&mut self.log) {
            self.log_revision = rev;
        }
    }

    fn events(&mut self, ctx: &Context) {
        self.drain_log();
        for _ in 0..300 {
            let Ok(event) = self.rx.try_recv() else {
                return;
            };
            let new_form = match &mut self.dialog {
                Some(Dialog::New(form)) => Some(form.as_mut()),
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
                Event::DownloadAllFinished(instance_id, result) => {
                    if !self.instance_downloads.remove(&instance_id) {
                        continue;
                    }
                    match result {
                        Ok(()) => self.flash = "All instance files downloaded.".into(),
                        Err(error) => self.show_error(error),
                    }
                }
                Event::ResourceBrowser(ev) => self.receive_resource_browser_event(ctx, ev),
                Event::ResourceUpdatesChecked(ev) => self.receive_resource_update_event(ev),
                Event::ResourceUpdateApplied(result) => self.receive_resource_update_applied(result),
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
                    instance_path,
                    explicit_reload,
                    result,
                } => {
                    self.editor_page_state
                        .version_page
                        .finish_deps_sync(&instance_path);
                    match result {
                        Ok(changed) => {
                            if changed || explicit_reload {
                                self.editor_page_state.version_page.invalidate();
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
                Event::UpdateChecked(result) => self.finish_update_check(result),
                Event::UpdateDownloaded(result) => self.finish_update_download(ctx, result),
                Event::JavaTestFinished(id, ok, status) => {
                    if self.java_test_request == Some(id) {
                        self.java_test_request = None;
                        self.java_test_ok = ok;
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
                        self.java_test_status = Some(status);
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
                #[cfg(all(windows, target_arch = "x86_64"))]
                Event::ManagedJavaProgress(id, progress) => self.managed_java_install.progress(id, progress),
                #[cfg(all(windows, target_arch = "x86_64"))]
                Event::ManagedJavaFinished(id, result) => {
                    let installed_runtime = result.as_ref().ok().cloned();
                    if self.managed_java_install.finish(id, result) {
                        self.java_discovery = JavaDiscovery::default();
                        if let Some(runtime) = installed_runtime {
                            if self.setup_wizard.is_some() {
                                self.select_wizard_installed_java(ctx, &runtime);
                            } else if self.editor_page_state.settings_page.java_downloader_open {
                                self.editor_page_state.settings_page.select_java_runtime(&runtime);
                                self.save_edit_page_settings();
                            }
                        }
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
                            if is_live_log && self.log_instance.as_deref() == Some(instance_id.as_str()) {
                                self.append_editor_log_line(format!("Log uploaded to: {url}"));
                            }
                            self.editor_page_state.log_upload_result =
                                Some((instance_id, url, MessageBoxState::default()));
                        }
                        Err(error) => {
                            if is_live_log && self.log_instance.as_deref() == Some(instance_id.as_str()) {
                                self.append_editor_log_line(format!("Log upload failed: {error:#}"));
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
                Event::ScreenshotThumbReady { path, rgba } => {
                    self.editor_page_state
                        .screenshots_page
                        .on_thumb_ready(ctx, path, rgba, &mut self.editor_tab_caches);
                }
                Event::ScreenshotsUploaded(result) => {
                    self.editor_page_state.screenshots_upload_active = false;
                    self.editor_page_state
                        .screenshots_page
                        .on_upload_finished(ctx, result);
                }
                Event::SkinUrlImported { request_id, result } => {
                    let err = if let Some(Dialog::Skins(state)) = &mut self.dialog {
                        state.on_url_imported(request_id, result)
                    } else {
                        None
                    };
                    if let Some(error) = err {
                        let text = format!("{error:#}");
                        let title = if text.contains("Invalid skin URL") {
                            "Invalid url"
                        } else {
                            "URL is not a valid skin"
                        };
                        self.show_error_box(title, MessageBoxIcon::Critical, text);
                    }
                }
                Event::SkinUserImported {
                    request_id,
                    username,
                    result,
                } => {
                    let err = if let Some(Dialog::Skins(state)) = &mut self.dialog {
                        let account = state
                            .account_key
                            .as_deref()
                            .and_then(|key| self.accounts.iter().find(|a| a.matches_key(key)));
                        state.on_user_imported(request_id, &username, account, result)
                    } else {
                        None
                    };
                    if let Some(error) = err {
                        self.show_error_box(
                            "Username not found",
                            MessageBoxIcon::Critical,
                            format!("{error:#}"),
                        );
                    }
                }
                Event::MsaSkinSynced { request_id, result } => {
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
                                                validity,
                                                in_use,
                                            },
                                        );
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
                Event::AccountRefreshFinished { key, outcome } => {
                    self.account_refresh.on_finished(&key, Instant::now());
                    self.apply_account_refresh_outcome(ctx, &key, outcome);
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
                Event::GameProcess(instance, state) => match state {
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
                    GameProcessState::Started => {
                        self.instance_badges
                            .insert(instance.clone(), TileBadge::Running);
                        let mut should_minimize = false;
                        let mut record_started = false;
                        if let Some(session) = &mut self.active_launch
                            && session.instance_id == instance
                        {
                            self.flash.clear();
                            session.started_at = Some(Instant::now());
                            record_started = session.record_game_time;
                            let console_open = matches!(
                                &self.dialog,
                                Some(Dialog::Edit(inst, EditPage::Log, _)) if inst.id == instance
                            );
                            if session.close_after_launch
                                && !session.show_console_on_launch
                                && !console_open
                            {
                                session.minimized_by_launch = true;
                                should_minimize = true;
                            }
                        }
                        if record_started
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
                        if should_minimize {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }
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
                    self.drain_log();
                    let cancelled = self
                        .launcher_cancel
                        .take()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed));
                    let active = self
                        .active_launch
                        .take()
                        .filter(|session| session.instance_id == instance);
                    if let Some(ref session) = active
                        && let Some(ref key) = session.account_key
                        && let Some(state) = self.account_states.get_mut(key)
                    {
                        state.in_use = false;
                    }
                    if let Some(ref session) = active
                        && session.record_game_time
                        && let Some(started_at) = session.started_at
                        && let Some(inst) = self.instances.iter().find(|i| i.id == instance)
                    {
                        let elapsed = i64::try_from(started_at.elapsed().as_secs())
                            .unwrap_or(i64::MAX);
                        let _ = self.store.record_session_finished(inst, elapsed);
                    }
                    let queued_restart = self.restart_queued.take();
                    self.reload();
                    if let Some(next_instance) = queued_restart
                        && next_instance.id == instance
                    {
                        if active.as_ref().is_some_and(|s| s.minimized_by_launch) {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        }
                        self.launch(ctx, next_instance);
                        continue;
                    }
                    let failed = result.is_err() && !cancelled;
                    let should_quit = !failed
                        && !cancelled
                        && active.as_ref().is_some_and(|s| s.quit_after_game_stop);
                    if !should_quit && active.as_ref().is_some_and(|s| s.minimized_by_launch) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    if failed {
                        if active.as_ref().is_none_or(|s| s.show_console_on_error)
                            && (self.dialog.is_none()
                                || matches!(&self.dialog, Some(Dialog::Edit(existing, _, _)) if existing.id == instance))
                            && let Some(inst) =
                                self.instances.iter().find(|i| i.id == instance).cloned()
                        {
                            self.open_edit_log(inst);
                        }
                    } else if active.as_ref().is_some_and(|s| s.auto_close_console)
                        && matches!(&self.dialog, Some(Dialog::Edit(inst, EditPage::Log, _)) if inst.id == instance)
                    {
                        self.dialog = None;
                        self.selected_editor = None;
                    }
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
                    if should_quit {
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
                crate::news::NewsService::default()
                    .fetch_news()
                    .map(|items| items.into_iter().next())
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
                    let missing_capes: Vec<(String, String)> = state
                        .capes
                        .iter()
                        .filter(|c| c.image.is_none() && !c.url.trim().is_empty())
                        .map(|c| (c.id.clone(), c.url.clone()))
                        .collect();
                    if !missing_capes.is_empty() {
                        let capes_dir = state.list.capes_dir();
                        let tx = self.tx.clone();
                        thread::spawn(move || {
                            for (cape_id, url) in missing_capes {
                                let cape_file = crate::system::auth::cape_cache_filename(&cape_id);
                                let dest = capes_dir.join(cape_file);
                                if let Ok(image) =
                                    crate::skins::requests::download_cape_to_path(&url, &dest)
                                {
                                    let _ = tx.send(Event::CapeImageDownloaded {
                                        account_key: key.clone(),
                                        cape_id,
                                        path: dest,
                                        image,
                                    });
                                }
                            }
                        });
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
            Action::Restore => match self.store.restore_last_deleted() {
                Ok(instance) => {
                    self.reload();
                    self.select(instance.id);
                    self.flash = format!("Restored {}.", instance.name);
                }
                Err(error) => {
                    if format!("{error:#}") == "There is no deleted instance to restore" {
                        self.show_error(error);
                    } else {
                        let spec = MessageBoxSpec::warning(
                            "restore-failed",
                            "Failed to undo trashing instance",
                            "Some instances and shortcuts could not be restored.\nPlease check your trashbin to manually restore them.",
                        )
                        .with_buttons([MessageButton::ok()])
                        .with_default("ok");
                        self.open_message_box(spec, MessageContinuation::None);
                    }
                }
            },
            Action::Kill => {
                if self.launcher_cancel.is_some() {
                    let spec = MessageBoxSpec::question(
                        "kill-minecraft",
                        "Kill Minecraft?",
                        "This can cause the instance to get corrupted and should only be used if Minecraft is frozen for some reason",
                    )
                    .with_buttons([MessageButton::yes(), MessageButton::no()])
                    .with_default("yes");
                    self.open_message_box(spec, MessageContinuation::KillMinecraft);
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
                            self.open_edit_log(instance);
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
                    let active_id = self.active_theme.id.clone();
                    let os_dark = self.os_dark_mode(ui.ctx());
                    let descriptors = self.theme_registry.descriptors().to_vec();
                    for desc in descriptors {
                        let selected = desc.id == active_id;
                        let mut resp = ui.selectable_label(selected, &desc.name);
                        if !desc.tooltip.is_empty() {
                            resp = resp.on_hover_text(&desc.tooltip);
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
                    if self.preferences.lock_toolbars {
                        self.toolbar_drag = None;
                        self.toolbar_settle = None;
                    }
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
        self.setup_wizard.is_some()
            || self.dialog.is_some()
            || self.msa_login.is_some()
            || self.launch_refresh_wait.is_some()
            || self.error.is_some()
            || self.modpack_install.is_some()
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
            Action::New | Action::Settings | Action::Accounts | Action::Restore => true,
            Action::Kill => self.launcher_cancel.is_some(),
            Action::Launch => {
                self.launcher_cancel.is_none()
                    && self
                        .selected_instance()
                        .is_some_and(|instance| !self.instance_downloads.contains(&instance.id))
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
            let p1 = pos2(rect.left() + 6.0, rect.center().y);
            let p2 = pos2(rect.left() + 9.0, rect.center().y + 3.0);
            let p3 = pos2(rect.left() + 14.0, rect.center().y - 3.0);
            ui.painter().line_segment([p1, p2], Stroke::new(1.3_f32, text_color));
            ui.painter().line_segment([p2, p3], Stroke::new(1.3_f32, text_color));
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

        for (idx, account) in accounts.iter().enumerate() {
            let is_active = account.matches_key(&active);
            let state = self.account_runtime_state(account);
            let mut label = account.display_name(state);
            if self.account_in_use(account) {
                label.push_str(" (in use)");
            }
            let shortcut = format!("Ctrl+{}", idx + 1);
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
        let active_acct = self
            .accounts
            .iter()
            .find(|acc| acc.matches_key(&self.preferences.active_account))
            .cloned();
        let skins_enabled = !active_acct.as_ref().is_some_and(|acc| {
            self.account_in_use(acc)
                || (acc.account_type == auth::AccountType::Msa
                    && self.account_runtime_state(acc) == auth::AccountState::Working)
        });
        let skins_resp = ui
            .add_enabled_ui(skins_enabled, |ui| {
                self.account_menu_item(ui, Some("steve"), false, "Manage Skins...", "")
            })
            .inner;
        if skins_resp.clicked() && skins_enabled {
            let key = active_acct.map(|acc| acc.account_key().to_owned());
            self.open_skin_manager(key, false);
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
                "About Prism Launcher (Rust)",
            ],
        );
        ui.set_width(width);
        ui.set_max_width(width);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        if ui.add_enabled_ui(self.updater.can_check(), |ui| {
            self.menu_action(ui, Some("checkupdate"), "Check for Updates…")
        }).inner.clicked() {
            self.trigger_manual_update_check(ui.ctx());
            ui.close_menu();
        }
        if self.menu_action(ui, Some("refresh"), "Clear Metadata Cache").clicked() {
            if self.launcher_cancel.is_some() {
                let spec = MessageBoxSpec::warning(
                    "clear-metadata-running",
                    "Error",
                    "Wait for Minecraft to finish before clearing the metadata cache.",
                )
                .with_buttons([MessageButton::ok()])
                .with_default("ok");
                self.open_message_box(spec, MessageContinuation::None);
                ui.close_menu();
                return;
            }
            let meta_dir = self.store.root.join("meta");
            match fs::remove_dir_all(&meta_dir) {
                Ok(()) => self.flash = "Metadata cache cleared.".into(),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    self.flash = "Metadata cache is already clear.".into();
                }
                Err(error) => self.show_error_box(
                    "Error",
                    MessageBoxIcon::Warning,
                    format!("Clearing the metadata cache failed: {error:#}"),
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
        if self.menu_action(ui, Some("about"), "About Prism Launcher (Rust)").clicked() {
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
        grip_resp.context_menu(|ui| self.toolbar_context_menu(ui));
        if !self.shell_busy() && grip_resp.drag_started_by(egui::PointerButton::Primary) {
            let pointer_pos = grip_resp
                .interact_pointer_pos()
                .or_else(|| ui.ctx().pointer_latest_pos())
                .unwrap_or_else(|| grip_resp.rect.center());
            let now = Instant::now();
            let source_rect = self.last_toolbar_rects[toolbar.index()].unwrap_or(grip_resp.rect);
            self.toolbar_settle = None;
            self.toolbar_drag = Some(ToolbarDragState {
                toolbar,
                pointer_pos,
                original_area: self.preferences.toolbar_area(toolbar),
                source_rect,
                started_at: now,
                last_frame_at: now,
                animated_preview: None,
                preview: None,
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
                toolbar_menu(ui, "toolbar-help", &help, |ui| self.help_menu(ui));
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
            && resp.clicked()
            && resp
                .interact_pointer_pos()
                .is_some_and(|pos| pos.x >= resp.rect.right() - 16.0);
        if is_dropdown && enabled {
            let popup_id = ui.make_persistent_id(("instance-action", key));
            if arrow_clicked {
                ui.memory_mut(|memory| memory.toggle_popup(popup_id));
            }
            egui::popup_below_widget(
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
        if !self.preferences.lock_toolbars {
            self.render_toolbar_grip(ui, DockToolbar::Instance, false);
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
                is_dropdown: false,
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
                                                    self.paint_submenu_label(ui, row.response.rect, Some(key), None, label);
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
            self.launch_demo(instance.clone());
            ui.close_menu();
        }

        let mut launch_target_profile = None;
        if self.accounts.len() > 1 {
            let accounts = self.accounts.clone();
            let active = self.preferences.active_account.clone();
            let skins_dir = self.configured_folder(&self.preferences.skins_folder, "skins");
            let ctx = ui.ctx().clone();
            ui.menu_button("Launch As", |ui| {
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
        ui.label(RichText::new("Profilers").small());

        let selected_profiler = instance.profiler().unwrap_or_default();
        for (key, label) in [("", "No Profiler"), ("generic", "Generic"), ("jprofiler", "JProfiler"), ("jvisualvm", "VisualVM")] {
            let available = self.preferences.configured_profiler(key);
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
                    self.render_toolbar_grip(ui, DockToolbar::News, true);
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
        let wrap_width = if renaming {
            (tile_width - 8.0).max(24.0)
        } else {
            (tile_width - 6.0).max(1.0)
        };
        let mut name_layout = egui::text::LayoutJob::simple(
            display_name.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            Color32::PLACEHOLDER,
            wrap_width,
        );
        name_layout.halign = Align::Center;
        if !renaming {
            name_layout.wrap.max_rows = 1;
            name_layout.wrap.break_anywhere = true;
            name_layout.wrap.overflow_character = Some('…');
        }
        let name = ui.fonts(|fonts| fonts.layout_job(name_layout));
        let label_height = if renaming && name.rows.len() > 1 {
            (name.size().y + 6.0).max(22.0)
        } else {
            22.0
        };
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
        if let Some(instance) = self.instances.iter().find(|item| item.id == id).cloned() {
            self.select(instance.id.clone());
            let mode = match offline_name {
                Some(name) => LaunchSessionMode::Offline(Some(name)),
                None => LaunchSessionMode::Normal,
            };
            self.launch_with_mode(ctx, instance, target, profile.as_deref(), mode);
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
                if command.launch.is_some() && self.updater.download.is_some() {
                    return Ok(1);
                }
                let imports = crate::startup_imports(&mut command, request.working_dir())?;
                let show_window = command.show_window || command.launch.is_none();
                crate::apply_startup(self, ctx, command, imports);
                if show_window {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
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
        menu.set_update_check_enabled(!blocked && self.updater.can_check());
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
                "check-launcher-update" => {
                    self.trigger_manual_update_check(ctx);
                    None
                }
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

}

impl eframe::App for Launcher {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.update_shell(ctx);
    }
}

impl Launcher {
    fn update_shell(&mut self, ctx: &Context) {
        if self.updater.exiting {
            return;
        }
        self.sync_os_adaptive_theme(ctx);
        self.sync_default_window_size(ctx);
        self.process_forwarded_startup(ctx);
        self.events(ctx);
        if self.updater.exiting {
            return;
        }
        self.pump_account_refresh(ctx);
        if self.setup_wizard.is_some() {
            match self.show_setup_wizard(ctx) {
                WizardOutcome::Active => {
                    self.show_msa_login_dialog(ctx);
                    self.show_error_dialog(ctx);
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
        self.protect_dialog_on_close(ctx);
        #[cfg(target_os = "macos")]
        self.native_menu_events(ctx);
        #[cfg(target_os = "macos")]
        let show_local_menu = self.native_menu.is_none() && self.preferences.show_menu_bar;
        #[cfg(not(target_os = "macos"))]
        let show_local_menu = self.preferences.show_menu_bar;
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
        let mut top_bars = Vec::new();
        for tb in order {
            if toolbar_visible(tb, &self.preferences)
                && self.preferences.toolbar_area(tb) == ToolbarArea::Top
            {
                let rect = self.show_horizontal_toolbar(ctx, tb, ToolbarArea::Top);
                next_toolbar_rects[tb.index()] = Some(rect);
                top_bars.push((tb, rect));
            }
        }

        let bottom_ordered: Vec<DockToolbar> = order
            .into_iter()
            .filter(|&tb| {
                toolbar_visible(tb, &self.preferences)
                    && self.preferences.toolbar_area(tb) == ToolbarArea::Bottom
            })
            .collect();
        let mut bottom_bars = Vec::with_capacity(bottom_ordered.len());
        for &tb in bottom_ordered.iter().rev() {
            let rect = self.show_horizontal_toolbar(ctx, tb, ToolbarArea::Bottom);
            next_toolbar_rects[tb.index()] = Some(rect);
            bottom_bars.push((tb, rect));
        }
        bottom_bars.reverse();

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
                        self.instance_tools(ui, inst_area);
                    });
                next_toolbar_rects[DockToolbar::Instance.index()] = Some(resp.response.rect);
            }
        }
        self.last_toolbar_rects = next_toolbar_rects;
        if let Some(drag) = &mut self.toolbar_drag
            && drag.source_rect.width() <= 16.0
            && let Some(rect) = self.last_toolbar_rects[drag.toolbar.index()]
        {
            drag.source_rect = rect;
        }

        self.handle_toolbar_drag(ctx, screen, dock_bounds, &top_bars, &bottom_bars);
        self.handle_toolbar_settle(ctx, screen);

        egui::CentralPanel::default()
            .frame(Frame::new().fill(ctx.style().visuals.extreme_bg_color))
            .show(ctx, |ui| {
                self.disable_shell_input(ui);
                self.instance_grid(ui);
            });
        self.shortcuts(ctx);
        let error_shown = self.show_dialog(ctx);
        self.show_msa_login_dialog(ctx);
        self.show_launch_refresh_wait(ctx);
        self.show_modpack_install(ctx);
        if !error_shown {
            self.show_error_dialog(ctx);
        }
        if !ctx.input(|input| input.viewport().close_requested()) {
            self.tick_updater(ctx);
        }
        if !self.shell_busy()
            && (!self.queued_imports.is_empty() || self.pending_instance_editor.is_some())
        {
            ctx.request_repaint();
        }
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

    fn show_msa_login_dialog(&mut self, ctx: &Context) {
        let Some(mut login) = self.msa_login.take() else {
            return;
        };
        let mut result = msa_login_dialog::MsaLoginResult::Active;
        if self.preferences.detach_dialogs {
            let vp_id = egui::ViewportId::from_hash_of("msa-login-dialog");
            let builder = egui::ViewportBuilder::default()
                .with_title("Add Microsoft Account")
                .with_inner_size([460.0, 480.0])
                .with_min_inner_size([440.0, 460.0])
                .with_resizable(true);
            ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, _class| {
                let close_requested = vp_ctx.input(|i| i.viewport().close_requested());
                let escape_requested = self.error.is_none()
                    && !vp_ctx.memory(|m| m.any_popup_open() || m.top_modal_layer().is_some())
                    && vp_ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                if close_requested || escape_requested {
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
                        if self.error.is_some() {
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
                        if self.error.is_some() {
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
                }
            });
        } else {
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
            let modal = egui::Modal::new(Id::new("msa-login-dialog"))
                .area(egui::Modal::default_area(Id::new("msa-login-dialog")).constrain(true))
                .backdrop_color(backdrop)
                .frame(modal_frame)
                .show(ctx, |ui| {
                    ui.set_width(width);
                    ui.set_max_width(width);
                    if self.error.is_some() {
                        ui.disable();
                    }
                    ui.heading("Add Microsoft Account");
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
                && self.error.is_none()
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
    }

    fn finish_msa_login(
        &mut self,
        ctx: &Context,
        origin: msa_login_dialog::MsaLoginContext,
        account: Account,
    ) {
        match auth::upsert_msa(&self.store.root, account) {
            Ok(saved) => {
                self.account_states.insert(
                    saved.account_key().to_owned(),
                    AccountRuntimeState {
                        state: auth::AccountState::Online,
                        error: None,
                        network_error: false,
                        validity: saved.validity,
                        in_use: false,
                    },
                );
                if matches!(origin, msa_login_dialog::MsaLoginContext::SetupWizard) {
                    self.preferences.active_account = saved.account_key().to_owned();
                } else if self.preferences.active_account.trim().is_empty()
                    || self.accounts.len() == 1
                {
                    self.set_active_account(saved.account_key().to_owned());
                }
                self.load_accounts();
                self.artwork.invalidate_account_faces();
                self.selected_account_idx = self
                    .accounts
                    .iter()
                    .position(|a| a.matches_key(saved.account_key()));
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
                        if let Some((instance, target)) = self.pending_reauth_launch.take() {
                            self.launch_with_target(ctx, instance, target, Some(saved.account_key()));
                        }
                    }
                    msa_login_dialog::MsaLoginContext::SettingsAccounts => {}
                }
            }
            Err(err) => {
                if matches!(origin, msa_login_dialog::MsaLoginContext::ReauthAndLaunch) {
                    self.pending_reauth_launch = None;
                }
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
            if offline_arg.as_deref().is_none_or(|s| s.trim().is_empty()) {
                self.open_choose_offline_name(instance.clone(), target, &account);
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

        if runtime.state == auth::AccountState::Working
            || check.should_refresh(now_unix, runtime.in_use)
        {
            if let Some(client_id) = crate::build_config::msa_client_id(Some(
                &self.preferences.msa_client_id_override,
            )) {
                let cancel = Arc::new(AtomicBool::new(false));
                if runtime.state != auth::AccountState::Working {
                    self.spawn_account_refresh(ctx, account.clone(), client_id, cancel.clone());
                }
                self.launch_refresh_wait = Some(PendingRefreshLaunch {
                    account_key: account.account_key().to_owned(),
                    instance: instance.clone(),
                    target,
                    cancel,
                });
                return false;
            }
            if runtime.state == auth::AccountState::Offline {
                self.open_choose_offline_name(instance.clone(), target, &account);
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
                self.open_choose_offline_name(instance, target, account);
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
                    MessageContinuation::ReauthMsaAndLaunch(Box::new((instance, target))),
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
                    MessageContinuation::ReauthMsaAndLaunch(Box::new((instance, target))),
                );
                false
            }
            auth::AccountState::Online | auth::AccountState::Working => {
                if !account.owns_minecraft() {
                    if minecraft::supports_demo(&instance.version) {
                        let spec = MessageBoxSpec::information(
                            "msa-demo-offer",
                            "Minecraft Not Owned",
                            "This Microsoft account does not own Minecraft: Java Edition.\n\nWould you like to launch in Demo mode instead?",
                        )
                        .with_buttons([MessageButton::yes(), MessageButton::no()])
                        .with_default("yes");
                        self.open_message_box(spec, MessageContinuation::OfferDemoLaunch(instance));
                    } else {
                        self.show_error_box(
                            "Minecraft Not Owned",
                            MessageBoxIcon::Information,
                            "This Microsoft account does not own Minecraft: Java Edition, and this version does not support Demo mode.",
                        );
                    }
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

    fn open_choose_offline_name(
        &mut self,
        instance: Instance,
        target: Option<LaunchTarget>,
        account: &Account,
    ) {
        let name = if !account.username.trim().is_empty() {
            account.username.clone()
        } else if !self.preferences.last_offline_player_name.trim().is_empty() {
            self.preferences.last_offline_player_name.clone()
        } else {
            "Player".into()
        };
        self.dialog = Some(Dialog::ChooseOfflineName(Box::new(OfflineLaunchDraft {
            instance,
            target,
            name,
            allow_invalid: false,
            focus: true,
        })));
    }

    fn pump_account_refresh(&mut self, ctx: &Context) {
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
            let outcome = crate::system::msa::execute_auth_flow(
                &root,
                &http,
                &client_id,
                crate::system::msa::MsaFlowAction::Refresh(Box::new(account)),
                &cancel,
                |_| {},
            );
            let _ = tx.send(Event::AccountRefreshFinished { key, outcome });
            ctx.request_repaint();
        });
    }

    fn apply_account_refresh_outcome(
        &mut self,
        ctx: &Context,
        key: &str,
        outcome: crate::system::msa::AuthFlowOutcome,
    ) {
        match outcome.state {
            auth::AccountState::Online => {
                let _ = auth::upsert_msa(&self.store.root, outcome.account.clone());
                self.account_states.insert(
                    key.to_owned(),
                    AccountRuntimeState {
                        state: auth::AccountState::Online,
                        error: None,
                        network_error: false,
                        validity: outcome.account.validity,
                        in_use: self.account_states.get(key).is_some_and(|s| s.in_use),
                    },
                );
                self.load_accounts();
                self.artwork.invalidate_account_faces();
            }
            auth::AccountState::Expired => {
                let _ = auth::clear_msa_tokens_on_hard_failure(&self.store.root, key);
                self.account_states.insert(
                    key.to_owned(),
                    AccountRuntimeState {
                        state: auth::AccountState::Expired,
                        error: outcome.error,
                        network_error: outcome.network_error,
                        validity: auth::Validity::None,
                        in_use: self.account_states.get(key).is_some_and(|s| s.in_use),
                    },
                );
                self.load_accounts();
            }
            other => {
                let existing_validity = self
                    .accounts
                    .iter()
                    .find(|a| a.matches_key(key))
                    .map_or(auth::Validity::None, |a| a.validity);
                self.account_states.insert(
                    key.to_owned(),
                    AccountRuntimeState {
                        state: other,
                        error: outcome.error,
                        network_error: outcome.network_error,
                        validity: existing_validity,
                        in_use: self.account_states.get(key).is_some_and(|s| s.in_use),
                    },
                );
            }
        }

        if self
            .launch_refresh_wait
            .as_ref()
            .is_some_and(|wait| wait.account_key == key)
        {
            let wait = self.launch_refresh_wait.take().unwrap();
            if !wait.cancel.load(Ordering::Relaxed)
                && let Some(acct) = self.accounts.iter().find(|a| a.matches_key(key)).cloned()
            {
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

    fn show_launch_refresh_wait(&mut self, ctx: &Context) {
        let Some(wait) = self.launch_refresh_wait.take() else {
            return;
        };
        let mut aborted = false;
        let backdrop = if ctx.style().visuals.dark_mode {
            Color32::from_black_alpha(180)
        } else {
            Color32::from_black_alpha(110)
        };
        let modal = egui::Modal::new(Id::new("launch-refresh-wait"))
            .backdrop_color(backdrop)
            .show(ctx, |ui| {
                ui.set_width(340.0);
                ui.heading("Refreshing Account");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Updating Microsoft account session...");
                });
                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new("Abort").min_size(vec2(78.0, 24.0)))
                        .clicked()
                    {
                        aborted = true;
                    }
                });
            });
        if !aborted && dialog_escape(ctx, &modal) {
            aborted = true;
        }
        if aborted {
            wait.cancel.store(true, Ordering::Relaxed);
            self.account_refresh.cancel_active(&wait.account_key);
            self.flash = "Launch aborted.".into();
        } else {
            self.launch_refresh_wait = Some(wait);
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
                match toolbar {
                    DockToolbar::Main => self.toolbars(ui),
                    DockToolbar::News => self.news_toolbar(ui),
                    DockToolbar::Instance => self.instance_tools(ui, area),
                }
            })
            .response
            .rect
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
        let pop_t = (now.saturating_duration_since(drag.started_at).as_secs_f32()
            / TOOLBAR_POP_DURATION_SECS)
            .clamp(0.0, 1.0);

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
        if canceled {
            let card_rect = floating_toolbar_card_rect(
                screen,
                drag.pointer_pos,
                drag.source_rect,
                drag.toolbar,
                pop_t,
            );
            self.toolbar_settle = Some(ToolbarSettleState {
                toolbar: drag.toolbar,
                from_rect: card_rect,
                started_at: now,
            });
            ctx.request_repaint();
            return;
        }
        if let Some(pos) = pointer_pos {
            drag.pointer_pos = pos;
        }
        drag.preview = compute_toolbar_drop_target(
            drag.toolbar,
            drag.pointer_pos,
            dock_bounds,
            top_bars,
            bottom_bars,
            drag.original_area,
        );
        if let Some(target) = drag.preview {
            let factor = if dt > 0.0 {
                1.0 - (-24.0 * dt).exp()
            } else {
                1.0
            };
            drag.animated_preview = Some(match drag.animated_preview {
                Some(prev) => lerp_rect(prev, target.preview_rect, factor),
                None if drag.source_rect.intersect(dock_bounds).area() > 0.0 => drag.source_rect,
                None => target.preview_rect,
            });
        } else {
            drag.animated_preview = None;
        }

        let card_rect = floating_toolbar_card_rect(
            screen,
            drag.pointer_pos,
            drag.source_rect,
            drag.toolbar,
            pop_t,
        );
        if primary_down {
            let preview_icons = self.floating_toolbar_icons(ctx, drag.toolbar);
            render_toolbar_drag_overlay(ctx, screen, &drag, card_rect, pop_t, &preview_icons);
            self.toolbar_drag = Some(drag);
            ctx.request_repaint();
        } else {
            if let Some(target) = drag.preview
                && self
                    .preferences
                    .move_toolbar(drag.toolbar, target.area, target.anchor)
            {
                self.save_preferences();
            }
            self.toolbar_settle = Some(ToolbarSettleState {
                toolbar: drag.toolbar,
                from_rect: card_rect,
                started_at: now,
            });
            ctx.request_repaint();
        }
    }

    fn floating_toolbar_icons(&mut self, ctx: &Context, toolbar: DockToolbar) -> Vec<egui::TextureId> {
        match toolbar {
            DockToolbar::Main => ["new", "viewfolder", "settings", "help", "checkupdate"]
                .into_iter()
                .filter_map(|key| self.artwork.glyphs.get(key).map(TextureHandle::id))
                .collect(),
            DockToolbar::News => ["news"]
                .into_iter()
                .filter_map(|key| self.artwork.glyphs.get(key).map(TextureHandle::id))
                .collect(),
            DockToolbar::Instance => {
                let mut icons = Vec::new();
                let icon_key = self
                    .selected_instance()
                    .map_or_else(
                        || "grass-disabled".to_owned(),
                        |inst| match inst.icon.as_str() {
                            "" | "default" => "grass".to_owned(),
                            key => key.to_owned(),
                        },
                    );
                if let Some(inst_tex) =
                    self.artwork
                        .instance_icon_texture(ctx, &self.store.root, &icon_key, 16.0)
                {
                    icons.push(inst_tex);
                }
                for key in ["launch", "settings", "viewfolder", "delete"] {
                    if let Some(tex) = self.artwork.glyphs.get(key) {
                        icons.push(tex.id());
                    }
                }
                icons
            }
        }
    }

    fn handle_toolbar_settle(&mut self, ctx: &Context, screen: egui::Rect) {
        if self.preferences.lock_toolbars || self.shell_busy() {
            self.toolbar_settle = None;
            return;
        }
        let Some(settle) = self.toolbar_settle.take() else {
            return;
        };
        let raw_t = (settle.started_at.elapsed().as_secs_f32() / TOOLBAR_SETTLE_DURATION_SECS)
            .clamp(0.0, 1.0);
        if raw_t >= 1.0 {
            return;
        }
        let Some(dest_rect) = self.last_toolbar_rects[settle.toolbar.index()] else {
            return;
        };
        render_toolbar_settle_overlay(ctx, screen, &settle, dest_rect, raw_t);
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

fn toolbar_floating_card_size(toolbar: DockToolbar) -> Vec2 {
    match toolbar {
        DockToolbar::Main => vec2(258.0, 36.0),
        DockToolbar::Instance => vec2(264.0, 34.0),
        DockToolbar::News => vec2(180.0, 30.0),
    }
}

fn floating_toolbar_card_rect(
    screen: egui::Rect,
    pointer_pos: Pos2,
    source_rect: egui::Rect,
    toolbar: DockToolbar,
    pop_t: f32,
) -> egui::Rect {
    let base_size = toolbar_floating_card_size(toolbar);
    let pop_t = pop_t.clamp(0.0, 1.0);
    let move_t = ease_out_cubic(pop_t);
    let scale = 0.92 + 0.10 * ease_out_back(pop_t);
    let max_x = (screen.right() - base_size.x - 6.0).max(screen.left() + 6.0);
    let max_y = (screen.bottom() - base_size.y - 6.0).max(screen.top() + 6.0);
    let target_min = pos2(
        (pointer_pos.x - 12.0).clamp(screen.left() + 6.0, max_x),
        (pointer_pos.y - base_size.y * 0.5).clamp(screen.top() + 6.0, max_y),
    );
    let origin_min = if source_rect.is_positive() && source_rect.width() > 0.0 && source_rect.height() > 0.0 {
        if source_rect.width() >= source_rect.height() {
            pos2(
                source_rect.left().clamp(screen.left() + 6.0, max_x),
                (source_rect.center().y - base_size.y * 0.5).clamp(screen.top() + 6.0, max_y),
            )
        } else {
            pos2(
                (source_rect.center().x - base_size.x * 0.5).clamp(screen.left() + 6.0, max_x),
                source_rect.top().clamp(screen.top() + 6.0, max_y),
            )
        }
    } else {
        target_min
    };
    let origin_center = origin_min + base_size * 0.5;
    let target_center = target_min + base_size * 0.5;
    let center = lerp_pos2(origin_center, target_center, move_t);
    egui::Rect::from_center_size(center, base_size * scale)
}

fn render_toolbar_drag_overlay(
    ctx: &Context,
    screen: egui::Rect,
    drag: &ToolbarDragState,
    card_rect: egui::Rect,
    pop_t: f32,
    icons: &[egui::TextureId],
) {
    let pop_alpha = ease_out_cubic(pop_t);
    egui::Area::new(Id::new("toolbar_dock_preview_overlay"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            ui.set_clip_rect(screen);
            let painter = ui.painter();

            // Dim original slot slightly while toolbar is popped out.
            if drag.source_rect.is_positive() && pop_alpha > 0.01 {
                let mut scrim = ui.visuals().extreme_bg_color;
                scrim = scrim.gamma_multiply(0.55 * pop_alpha);
                painter.rect(
                    drag.source_rect.shrink(1.0),
                    3.0,
                    scrim,
                    Stroke::new(
                        1.0_f32,
                        ui.visuals().weak_text_color().gamma_multiply(0.35 * pop_alpha),
                    ),
                    egui::StrokeKind::Inside,
                );
            }

            // Smoothly interpolated dock target band.
            if let Some(preview_rect) = drag
                .animated_preview
                .or_else(|| drag.preview.map(|target| target.preview_rect))
            {
                let accent = ui.visuals().selection.bg_fill;
                painter.rect(
                    preview_rect.shrink(1.0),
                    4.0,
                    accent.gamma_multiply(0.28 * pop_alpha),
                    Stroke::new(2.0_f32, accent.gamma_multiply(pop_alpha.max(0.4))),
                    egui::StrokeKind::Inside,
                );
            }

            // Elevated pop-out shadow layers under floating toolbar card.
            let lift_scale = 0.85 + 0.15 * ease_out_back(pop_t);
            for (expand, y_off, alpha) in [(9.0_f32, 6.0_f32, 16_u8), (5.0, 3.5, 24), (2.0, 1.5, 32)] {
                let shadow_alpha = ((f32::from(alpha) * pop_alpha).round() as u8).max(1);
                let shadow_rect = card_rect
                    .expand(expand * lift_scale)
                    .translate(vec2(0.0, y_off * pop_alpha));
                painter.rect_filled(shadow_rect, 8.0, Color32::from_black_alpha(shadow_alpha));
            }

            // Lifted floating toolbar surface.
            let card_bg = if ui.visuals().dark_mode {
                ui.visuals().panel_fill.gamma_multiply(0.98)
            } else {
                ui.visuals().panel_fill
            };
            let accent_border = ui.visuals().selection.bg_fill.gamma_multiply(0.85);
            painter.rect(
                card_rect,
                6.0,
                card_bg,
                Stroke::new(1.25_f32, accent_border),
                egui::StrokeKind::Inside,
            );

            // Grip dots inside popped-out card.
            let dot_color = ui.visuals().weak_text_color();
            let grip_cx = (card_rect.left() + 10.0).round();
            let grip_cy = card_rect.center().y.round();
            for dx in [-2.5_f32, 0.5] {
                for dy in [-5.5_f32, -2.5, 0.5, 3.5] {
                    painter.rect_filled(
                        egui::Rect::from_min_size(pos2(grip_cx + dx, grip_cy + dy), Vec2::splat(2.0)),
                        1.0,
                        dot_color,
                    );
                }
            }

            // Measure label first so it never truncates regardless of icon count.
            let title_galley = egui::WidgetText::from(RichText::new(drag.toolbar.label()).strong())
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    (card_rect.width() - 32.0).max(1.0),
                    egui::TextStyle::Body,
                );
            let title_reserve = title_galley.size().x + 18.0;

            // Preview icons + toolbar label.
            let mut cursor_x = card_rect.left() + 18.0;
            let icon_uv = egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
            let mut drew_icon = false;
            for &tex_id in icons {
                if cursor_x + 22.0 > card_rect.right() - title_reserve {
                    break;
                }
                let icon_rect = egui::Rect::from_min_size(
                    pos2(cursor_x, card_rect.center().y - 8.0),
                    Vec2::splat(16.0),
                );
                painter.image(tex_id, icon_rect, icon_uv, Color32::WHITE);
                cursor_x += 19.0;
                drew_icon = true;
            }
            if drew_icon {
                cursor_x += 2.0;
                painter.vline(
                    cursor_x,
                    (card_rect.top() + 7.0)..=(card_rect.bottom() - 7.0),
                    Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
                );
                cursor_x += 7.0;
            }
            let text_rect = egui::Rect::from_min_max(
                pos2(cursor_x, card_rect.top()),
                pos2((card_rect.right() - 6.0).max(cursor_x + 1.0), card_rect.bottom()),
            );
            painter.with_clip_rect(text_rect).galley(
                pos2(text_rect.left(), text_rect.center().y - title_galley.size().y * 0.5),
                title_galley,
                ui.visuals().text_color(),
            );
        });
}

fn render_toolbar_settle_overlay(
    ctx: &Context,
    screen: egui::Rect,
    settle: &ToolbarSettleState,
    dest_rect: egui::Rect,
    raw_t: f32,
) {
    let eased = ease_out_cubic(raw_t);
    let fade = 1.0 - eased;
    let rect = lerp_rect(settle.from_rect, dest_rect, eased);
    egui::Area::new(Id::new("toolbar_settle_overlay"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            ui.set_clip_rect(screen);
            let accent = ui.visuals().selection.bg_fill;
            ui.painter().rect(
                rect,
                4.0,
                ui.visuals().panel_fill.gamma_multiply(0.35 * fade),
                Stroke::new(1.5_f32, accent.gamma_multiply(fade)),
                egui::StrokeKind::Inside,
            );
        });
}
