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
mod new_instance_dialog;
mod pack_export;
mod preferences;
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
    started_at: Option<Instant>,
    close_after_launch: bool,
    quit_after_game_stop: bool,
    show_console_on_launch: bool,
    show_console_on_error: bool,
    auto_close_console: bool,
    record_game_time: bool,
    minimized_by_launch: bool,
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
    io_cache: EditorIoCache,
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
            io_cache: EditorIoCache::default(),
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
            updater: update_dialog::LauncherUpdater::new(&store.root),
            request_id: 0,
            store,
            tx,
            rx,
        };
        match Preferences::read(&launcher.store.root) {
            Ok(mut preferences) => {
                preferences.normalize_appearance();
                launcher.preferences = preferences;
            }
            Err(error) => launcher.show_error(error),
        }
        launcher.apply_icons_folder();
        launcher.apply_http_config();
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

    pub(in crate::ui) fn uses_win11_palette(&self) -> bool {
        !self.preferences.theme_name.eq_ignore_ascii_case("Dark")
    }

    /// Returns `(selection_bg, selection_fg, checkbox_fill)` for the Edit Instance pages.
    pub(in crate::ui) fn editor_accent_colors(&self, visuals: &egui::Visuals) -> (Color32, Color32, Color32) {
        if visuals.dark_mode && self.uses_win11_palette() {
            (
                Color32::from_rgb(0, 120, 212),
                Color32::WHITE,
                Color32::from_rgb(76, 194, 255),
            )
        } else {
            let (bg, fg) = Self::prism_highlight_colors(visuals);
            (bg, fg, bg)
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
        self.io_cache.invalidate();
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
        self.io_cache = EditorIoCache::default();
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
                session: auth::demo_session(&name),
                demo: true,
            }));
        }
        let account = self.accounts.iter().find(|account| match profile {
            Some(profile) => account.uuid == profile || account.username == profile,
            None => account.uuid == self.preferences.active_account,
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
                    session: auth::offline_session(trimmed),
                    demo: false,
                }));
            }
        }
        Ok(account.map(|account| ResolvedLaunchAccount::Stored {
            uuid: account.uuid.clone(),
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
        if self.updater.download.is_some() || self.updater.exiting {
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
        self.active_launch = Some(ActiveLaunchSession {
            instance_id: instance.id.clone(),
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
                        Ok(session)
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
        if !self.io_cache.is_empty() {
            self.io_cache.prune_stale(Instant::now());
        }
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
                    } else if matches!(self.dialog, Some(Dialog::Edit(..))) {
                        if self.editor_page_state.version_page.has_loader_request(id) {
                            self.editor_page_state
                                .version_page
                                .receive_loader_versions(id, result);
                        }
                    }
                }
                Event::ComponentVersions(id, result) => {
                    if matches!(self.dialog, Some(Dialog::Edit(..))) {
                        self.editor_page_state
                            .version_page
                            .receive_component_versions(id, result);
                    }
                }
                Event::DownloadAllFinished(result) => {
                    self.editor_page_state.version_page.downloading_all = false;
                    match result {
                        Ok(()) => self.flash = "All instance files downloaded.".into(),
                        Err(error) => self.show_error(error),
                    }
                }
                Event::ResourceBrowser(ev) => self.receive_resource_browser_event(ctx, ev),
                Event::ResourceUpdatesChecked(ev) => self.receive_resource_update_event(ev),
                Event::ResourceUpdateApplied(result) => self.receive_resource_update_applied(result),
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
                                self.io_cache.invalidate();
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
                        .on_thumb_ready(ctx, path, rgba);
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
                            .account_uuid
                            .as_deref()
                            .and_then(|uuid| self.accounts.iter().find(|a| a.uuid == uuid));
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
                Event::GameProcess(instance, state) => match state {
                    GameProcessState::Started => {
                        self.instance_badges
                            .insert(instance.clone(), TileBadge::Running);
                        let mut should_minimize = false;
                        let mut record_started = false;
                        if let Some(session) = &mut self.active_launch
                            && session.instance_id == instance
                        {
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
        account_uuid: Option<String>,
        return_to_settings: bool,
    ) {
        let skins_dir = self.configured_folder(&self.preferences.skins_folder, "skins");
        let account = account_uuid
            .as_deref()
            .and_then(|uuid| self.accounts.iter().find(|a| a.uuid == uuid))
            .cloned();
        match SkinManageState::open(skins_dir, account.as_ref(), return_to_settings) {
            Ok(state) => self.dialog = Some(Dialog::Skins(Box::new(state))),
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
        self.setup_wizard.is_some()
            || self.dialog.is_some()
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
                self.selected_instance().is_some() && self.launcher_cancel.is_none()
            }
            Action::Delete => {
                self.selected_instance().is_some()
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
            let is_active = active == account.uuid;
            let shortcut = format!("Ctrl+{}", idx + 1);
            let face_tex = self.artwork.account_face(&ctx, &skins_dir, account);
            let resp = self.account_menu_item_with_icon(
                ui,
                Some("steve"),
                face_tex,
                is_active,
                &account.username,
                &shortcut,
            );
            if resp.clicked() {
                changed_account = Some(account.uuid.clone());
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
                            .find(|account| account.uuid == self.preferences.active_account)
                            .cloned();
                        let skins_dir = self.configured_folder(&self.preferences.skins_folder, "skins");
                        let face_tex = account
                            .as_ref()
                            .and_then(|acc| self.artwork.account_face(ui.ctx(), &skins_dir, acc));
                        let (icon, label) = account.as_ref().map_or(("noaccount", "Accounts"), |account| {
                            ("steve", account.username.as_str())
                        });
                        let accounts = top_dropdown_button_with_icon(
                            ui,
                            &self.artwork,
                            icon,
                            face_tex,
                            label,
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
                    let is_active = active == account.uuid;
                    let face_tex = self.artwork.account_face(&ctx, &skins_dir, &account);
                    if self.account_menu_item_with_icon(ui, Some("steve"), face_tex, is_active, &account.username, "").clicked() {
                        launch_target_profile = Some(account.uuid);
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
        self.process_forwarded_startup(ctx);
        self.events(ctx);
        if self.updater.exiting {
            return;
        }
        if self.setup_wizard.is_some() {
            match self.show_setup_wizard(ctx) {
                WizardOutcome::Active => self.show_error_dialog(ctx),
                WizardOutcome::Completed => self.finish_setup_wizard(ctx, true),
                WizardOutcome::Dismissed => self.finish_setup_wizard(ctx, false),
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
        if !ctx.input(|input| input.viewport().close_requested()) {
            self.tick_updater(ctx);
        }
        if !self.shell_busy()
            && (!self.queued_imports.is_empty() || self.pending_instance_editor.is_some())
        {
            ctx.request_repaint();
        }
    }
}
