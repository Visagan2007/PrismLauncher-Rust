use serde::{Deserialize, Serialize};

use super::*;

pub(super) fn default_detach_dialogs() -> bool {
    !cfg!(test)
}

pub(super) fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ToolbarArea {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

impl ToolbarArea {
    pub(super) fn is_horizontal(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DockToolbar {
    Main,
    Instance,
    News,
}

impl DockToolbar {
    pub(super) const ALL: [Self; 3] = [Self::Main, Self::Instance, Self::News];

    pub(super) fn default_area(self) -> ToolbarArea {
        match self {
            Self::Main => ToolbarArea::Top,
            Self::Instance => ToolbarArea::Right,
            Self::News => ToolbarArea::Bottom,
        }
    }

    pub(super) fn allowed_areas(self) -> &'static [ToolbarArea] {
        match self {
            Self::Main | Self::News => &[ToolbarArea::Top, ToolbarArea::Bottom],
            Self::Instance => &[ToolbarArea::Left, ToolbarArea::Right],
        }
    }

    pub(super) fn allows(self, area: ToolbarArea) -> bool {
        self.allowed_areas().contains(&area)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Main => "Main Toolbar",
            Self::Instance => "Instance Toolbar",
            Self::News => "News Toolbar",
        }
    }

    pub(super) fn index(self) -> usize {
        match self {
            Self::Main => 0,
            Self::Instance => 1,
            Self::News => 2,
        }
    }
}

fn default_main_toolbar_area() -> ToolbarArea {
    DockToolbar::Main.default_area()
}

fn default_news_toolbar_area() -> ToolbarArea {
    DockToolbar::News.default_area()
}

fn default_instance_toolbar_area() -> ToolbarArea {
    DockToolbar::Instance.default_area()
}

fn default_toolbar_order() -> Vec<DockToolbar> {
    DockToolbar::ALL.to_vec()
}

pub(super) fn default_mod_update_channel() -> String {
    "All (Release, Beta, Alpha)".into()
}

pub(super) fn default_console_max_lines() -> u32 {
    100_000
}

pub(super) fn default_concurrent_tasks() -> u32 {
    crate::system::task_batch::DEFAULT_TASK_LIMIT
}

pub(super) fn default_concurrent_downloads() -> u32 {
    crate::system::http::DEFAULT_DOWNLOAD_WORKERS as u32
}

pub(super) fn default_retry_limit() -> u32 {
    2
}

pub(super) fn default_http_timeout() -> u32 {
    15
}

pub(super) fn format_update_interval_hours(hours: u32) -> String {
    match hours {
        0 => "On Launch".into(),
        1 => "Every 1 hour".into(),
        h => format!("Every {h} hours"),
    }
}

pub(super) fn parse_update_interval_hours(value: &str) -> u32 {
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

pub(super) const DEFAULT_LANGUAGE: &str = super::localization::ENGLISH;
pub(super) const DEFAULT_ICON_THEME: &str = "Simple (Colored)";
#[cfg(test)]
pub(super) const VALID_THEME_NAMES: &[&str] = &[
    "System",
    "Dark",
    "Bright",
    "Windows 11",
    "Windows Vista",
    "Windows 9x",
    "Fusion",
];
#[cfg(test)]
pub(super) const VALID_ICON_THEMES: &[&str] = &[
    "Simple (Colored)",
    "Simple (White)",
    "Simple (Black)",
    "Simple (Blue)",
    "Breeze (Black)",
    "Breeze (White)",
    "Material (Black)",
    "Material (White)",
    "Legacy",
];

pub(super) fn default_max_jvm_mem(total_ram_mib: Option<u64>) -> u32 {
    match total_ram_mib {
        Some(total) if total < 6144 => ((total * 2 / 3) as u32).max(512),
        _ => 4096,
    }
}

pub(super) fn application_theme(name: &str) -> Option<(Theme, &'static str)> {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case("System") {
        Some((Theme::System, "System"))
    } else if trimmed.eq_ignore_ascii_case("Dark") {
        Some((Theme::Dark, "Dark"))
    } else if trimmed.eq_ignore_ascii_case("Bright") || trimmed.eq_ignore_ascii_case("Light") {
        Some((Theme::Light, "Bright"))
    } else if trimmed.eq_ignore_ascii_case("Windows 11") || trimmed.eq_ignore_ascii_case("windows11") {
        Some((Theme::System, "Windows 11"))
    } else if trimmed.eq_ignore_ascii_case("Windows Vista")
        || trimmed.eq_ignore_ascii_case("windowsvista")
    {
        Some((Theme::Light, "Windows Vista"))
    } else if trimmed.eq_ignore_ascii_case("Windows 9x") || trimmed.eq_ignore_ascii_case("windows") {
        Some((Theme::Light, "Windows 9x"))
    } else if trimmed.eq_ignore_ascii_case("Fusion") {
        Some((Theme::System, "Fusion"))
    } else if trimmed.eq_ignore_ascii_case("Breeze") {
        Some((Theme::System, "Breeze"))
    } else if trimmed.eq_ignore_ascii_case("macOS") {
        Some((Theme::System, "macOS"))
    } else {
        None
    }
}

pub(super) fn normalized_icon_theme(name: &str) -> Option<&'static str> {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case("pe_colored") || trimmed.eq_ignore_ascii_case("Simple (Colored)") {
        Some("Simple (Colored)")
    } else if trimmed.eq_ignore_ascii_case("pe_light")
        || trimmed.eq_ignore_ascii_case("Simple (White)")
    {
        Some("Simple (White)")
    } else if trimmed.eq_ignore_ascii_case("pe_dark")
        || trimmed.eq_ignore_ascii_case("Simple (Black)")
    {
        Some("Simple (Black)")
    } else if trimmed.eq_ignore_ascii_case("pe_blue")
        || trimmed.eq_ignore_ascii_case("Simple (Blue)")
    {
        Some("Simple (Blue)")
    } else if trimmed.eq_ignore_ascii_case("breeze_light")
        || trimmed.eq_ignore_ascii_case("Breeze (Black)")
        || trimmed.eq_ignore_ascii_case("Breeze Light")
    {
        Some("Breeze (Black)")
    } else if trimmed.eq_ignore_ascii_case("breeze_dark")
        || trimmed.eq_ignore_ascii_case("Breeze (White)")
        || trimmed.eq_ignore_ascii_case("Breeze Dark")
    {
        Some("Breeze (White)")
    } else if trimmed.eq_ignore_ascii_case("flat")
        || trimmed.eq_ignore_ascii_case("Material (Black)")
        || trimmed.eq_ignore_ascii_case("Flat")
    {
        Some("Material (Black)")
    } else if trimmed.eq_ignore_ascii_case("flat_white")
        || trimmed.eq_ignore_ascii_case("Material (White)")
        || trimmed.eq_ignore_ascii_case("Flat White")
    {
        Some("Material (White)")
    } else if trimmed.eq_ignore_ascii_case("multimc") || trimmed.eq_ignore_ascii_case("Legacy") {
        Some("Legacy")
    } else {
        None
    }
}

#[cfg(test)]
fn is_valid_theme_name(name: &str) -> bool {
    application_theme(name).is_some()
}

#[cfg(test)]
fn is_valid_icon_theme_name(name: &str) -> bool {
    normalized_icon_theme(name).is_some()
}

pub(super) fn default_appearance_for_color_scheme(dark_mode: bool) -> (Theme, &'static str, &'static str) {
    let style = std::env::var("QT_STYLE_OVERRIDE").ok().filter(|style| !style.trim().is_empty());
    let breeze = style.map_or_else(
        || cfg!(target_os = "linux") && std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
            desktop.split(':').any(|name| name.eq_ignore_ascii_case("KDE") || name.eq_ignore_ascii_case("Plasma"))
        }),
        |style| style.trim().eq_ignore_ascii_case("breeze"),
    );
    let icon = match (breeze, dark_mode) {
        (true, true) => "Breeze (White)",
        (true, false) => "Breeze (Black)",
        (false, true) => "Material (White)",
        (false, false) => "Material (Black)",
    };
    if cfg!(target_os = "linux") {
        (Theme::System, "System", icon)
    } else if dark_mode {
        (Theme::Dark, "Dark", icon)
    } else {
        (Theme::Light, "Bright", icon)
    }
}

pub(super) fn current_hostname() -> String {
    let name = std::env::var(if cfg!(windows) { "COMPUTERNAME" } else { "HOSTNAME" })
        .unwrap_or_default();
    if !name.trim().is_empty() {
        return name.trim().to_owned();
    }
    #[cfg(unix)]
    {
        if let Ok(name) = fs::read_to_string("/etc/hostname")
            && !name.trim().is_empty()
        {
            return name.trim().to_owned();
        }
        if let Ok(output) = Command::new("/bin/hostname").output()
            && output.status.success()
        {
            return String::from_utf8_lossy(&output.stdout).trim().to_owned();
        }
    }
    String::new()
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct SetupWizardTrigger {
    pub(super) language: bool,
    pub(super) java: bool,
    pub(super) auto_java: bool,
    pub(super) paste: bool,
    pub(super) appearance: bool,
    pub(super) account: bool,
}

impl SetupWizardTrigger {
    pub(super) fn any(self) -> bool {
        self.language || self.java || self.auto_java || self.paste || self.appearance || self.account
    }
}

pub(super) fn evaluate_setup_wizard(
    prefs: &Preferences,
    host: &str,
    java_downloader_enabled: bool,
    has_accounts: bool,
    appearance_is_valid: bool,
    java_resolvable: impl FnOnce(&str) -> bool,
) -> SetupWizardTrigger {
    let first_run = !prefs.setup_completed;
    let manual_java = !(java_downloader_enabled && prefs.autodownload_java);
    let java_path = prefs.java.trim();
    let java = !prefs.skip_java_wizard
            && (first_run
                || (manual_java
                    && (prefs.last_hostname != host
                        || (prefs.setup_accepted_missing_java.as_deref() != Some(java_path)
                            && !java_resolvable(java_path)))));
    SetupWizardTrigger {
        language: first_run || prefs.language.trim().is_empty(),
        java,
        auto_java: !first_run && !java && java_downloader_enabled
            && !prefs.autodownload_java && !prefs.autodetect_java && !prefs.asked_about_automatic_java,
        paste: !prefs.legacy_pastebin_url.trim().is_empty(),
        appearance: first_run || !appearance_is_valid,
        account: first_run && !has_accounts,
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
pub(super) struct ConsoleWindowGeometry {
    pub(super) size: [f32; 2],
    pub(super) position: [f32; 2],
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub(super) struct NativeWindowState {
    pub(super) restored: Option<ConsoleWindowGeometry>,
    pub(super) maximized: bool,
}

pub(super) fn window_size_valid(size: egui::Vec2, minimum: egui::Vec2) -> bool {
    // Rounding physical pixels back to points can put a valid size just below the minimum.
    size.is_finite() && size.x > 0.0 && size.y > 0.0
        && size.x + 1.0 >= minimum.x && size.y + 1.0 >= minimum.y
}

impl NativeWindowState {
    pub(super) fn detached_viewport(
        ctx: &Context,
        id: egui::ViewportId,
        mut builder: egui::ViewportBuilder,
        saved: Option<&Self>,
    ) -> egui::ViewportBuilder {
        // Keep creation-only flags stable. A change here recreates the OS window.
        builder = builder.with_clamp_size_to_monitor_size(true);
        if ctx.input(|input| input.raw.viewports.contains_key(&id)) {
            // The OS owns live geometry. Echoing captured points back to winit
            // can repeatedly move or resize the window at fractional DPI.
            builder.position = None;
            builder.inner_size = None;
            builder.maximized = None;
        } else if let Some(state) = saved {
            builder = state.apply(builder);
        }
        builder
    }

    pub(super) fn apply(self, mut builder: egui::ViewportBuilder) -> egui::ViewportBuilder {
        let minimum = builder.min_inner_size.unwrap_or_default();
        if let Some(geometry) = self.restored && window_size_valid(geometry.size.into(), minimum) {
            builder = builder.with_inner_size(egui::Vec2::from(geometry.size).max(minimum));
            if geometry.position.iter().all(|n| n.is_finite())
                && crate::system::display::window_position_visible(geometry.position)
            {
                builder = builder.with_position(geometry.position);
            }
        }
        builder.with_maximized(self.maximized).with_clamp_size_to_monitor_size(true)
    }

    pub(super) fn capture(&mut self, viewport: &egui::ViewportInfo) {
        if viewport.minimized == Some(true) {
            return;
        }
        if let Some(maximized) = viewport.maximized {
            self.maximized = maximized;
        }
        if !self.maximized && let Some((inner, outer)) = viewport.inner_rect.zip(viewport.outer_rect) {
            self.restored = Some(ConsoleWindowGeometry {
                size: [inner.width(), inner.height()],
                position: [outer.min.x, outer.min.y],
            });
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    #[serde(default = "default_true", alias = "SetupCompleted")]
    pub(super) setup_completed: bool,
    #[serde(default, alias = "LastHostname")]
    pub(super) last_hostname: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) setup_accepted_missing_java: Option<String>,
    pub(super) java: String,
    pub(super) min_mb: Option<u32>,
    pub(super) max_mb: Option<u32>,
    pub(super) jvm_args: String,
    pub(super) active_account: String,
    pub(super) account_order: Vec<String>,
    pub(super) theme: Theme,
    pub(super) hide_status: bool,
    pub(super) show_menu_bar: bool,
    #[serde(default, alias = "ToolbarsLocked")]
    pub(super) lock_toolbars: bool,
    pub(super) show_news_toolbar: bool,
    #[serde(default)]
    pub(super) hide_instance_toolbar: bool,
    #[serde(default = "default_main_toolbar_area")]
    pub(super) main_toolbar_area: ToolbarArea,
    #[serde(default = "default_news_toolbar_area")]
    pub(super) news_toolbar_area: ToolbarArea,
    #[serde(default = "default_instance_toolbar_area")]
    pub(super) instance_toolbar_area: ToolbarArea,
    #[serde(default = "default_toolbar_order")]
    pub(super) toolbar_order: Vec<DockToolbar>,
    #[serde(default = "default_detach_dialogs", alias = "DetachDialogs")]
    pub detach_dialogs: bool,
    #[serde(rename = "ConsoleWindowGeometry", skip_serializing_if = "Option::is_none")]
    pub(super) console_window_geometry: Option<ConsoleWindowGeometry>,
    pub(super) news_window_geometry: Option<ConsoleWindowGeometry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) native_windows: BTreeMap<String, NativeWindowState>,
    #[serde(rename = "ConsoleWindowState", skip_serializing_if = "Option::is_none")]
    pub(super) console_window_maximized: Option<bool>,
    pub(super) last_instance: String,
    #[serde(alias = "LastUsedGroupForNewInstance")]
    pub(super) last_new_instance_group: String,
    #[serde(default, alias = "AdditionalInstanceDirs", skip_serializing_if = "Vec::is_empty")]
    pub(super) additional_instance_dirs: Vec<String>,
    #[serde(default, alias = "LastUsedInstDirForNewInstance", skip_serializing_if = "String::is_empty")]
    pub(super) last_used_inst_dir: String,
    // General
    pub(super) instance_sorting: String,
    pub(super) instance_renaming: String,
    #[serde(default, alias = "EditInstanceOnDoubleClick")]
    pub(super) edit_instance_on_double_click: bool,
    pub(super) check_updates: bool,
    pub(super) update_interval: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) update_interval_hours: Option<u32>,
    pub(super) instances_folder: String,
    #[serde(alias = "TemplateDir")]
    pub(super) template_folder: String,
    #[serde(alias = "FTBAppInstancesPath", skip_serializing_if = "Option::is_none")]
    pub(super) ftb_app_instances_path: Option<PathBuf>,
    pub(super) mods_folder: String,
    pub(super) icons_folder: String,
    pub(super) auto_java_folder: String,
    pub(super) skins_folder: String,
    pub(super) downloads_folder: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) macos_folder_bookmarks: BTreeMap<String, String>,
    #[serde(default, alias = "DownloadsDirWatchRecursive")]
    pub(super) downloads_dir_watch_recursive: bool,
    #[serde(default, alias = "MoveModsFromDownloadsDir")]
    pub(super) downloads_dir_move: bool,
    #[serde(default, alias = "ModMetadataDisabled")]
    pub(super) mod_metadata_disabled: bool,
    #[serde(default, alias = "ModDependenciesDisabled")]
    pub(super) mod_dependencies_disabled: bool,
    #[serde(default, alias = "OverrideModDownloadLoaders")]
    pub(super) override_mod_download_loaders: bool,
    #[serde(default, alias = "DisclosureFilter")]
    pub(super) disclosure_filter: Vec<String>,
    #[serde(default, alias = "ShowModIncompat")]
    pub(super) show_mod_incompat: bool,
    #[serde(default, alias = "SkipModpackUpdatePrompt")]
    pub(super) skip_modpack_update_prompt: bool,
    #[serde(default = "default_mod_update_channel")]
    pub(super) mod_update_channel: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) resource_column_visibility: BTreeMap<String, HashMap<String, bool>>,
    #[serde(default = "default_true", alias = "DownloadGameFilesDuringInstanceCreation")]
    pub(super) download_game_files: bool,
    #[serde(default = "default_console_max_lines", alias = "ConsoleMaxLines")]
    pub(super) console_max_lines: u32,
    #[serde(default = "default_true", alias = "ConsoleOverflowStop")]
    pub(super) console_overflow_stop: bool,
    #[serde(default = "default_concurrent_tasks", alias = "NumberOfConcurrentTasks")]
    pub(super) concurrent_tasks: u32,
    #[serde(default = "default_concurrent_downloads", alias = "NumberOfConcurrentDownloads")]
    pub(super) concurrent_downloads: u32,
    #[serde(default = "default_retry_limit", alias = "NetworkRetryLimit")]
    pub(super) network_retry_limit: u32,
    #[serde(default = "default_http_timeout", alias = "RequestTimeout")]
    pub(super) request_timeout_secs: u32,
    // Language
    pub(super) language: String,
    pub(super) use_system_locale: bool,
    // Appearance
    pub(super) theme_name: String,
    pub(super) icon_theme: String,
    pub(super) console_font: String,
    pub(super) console_font_size: u32,
    // Minecraft
    #[serde(alias = "LaunchMaximized", alias = "MCWindowMaximize")]
    pub(super) start_maximized: bool,
    #[serde(alias = "MinecraftWinWidth", alias = "MCWindowWidth")]
    pub(super) window_width: u32,
    #[serde(alias = "MinecraftWinHeight", alias = "MCWindowHeight")]
    pub(super) window_height: u32,
    #[serde(default)]
    pub(super) default_window_size_applied: bool,
    pub(super) hide_launcher_on_launch: bool,
    pub(super) quit_launcher_on_close: bool,
    pub(super) show_console_on_launch: bool,
    pub(super) show_console_on_crash: bool,
    pub(super) hide_console_on_quit: bool,
    pub(super) show_time_spent: bool,
    pub(super) record_time_spent: bool,
    pub(super) show_total_time: bool,
    pub(super) durations_in_hours: bool,
    pub(super) online_fixes: bool,
    pub(super) use_native_glfw: bool,
    pub(super) glfw_path: String,
    pub(super) use_native_openal: bool,
    pub(super) openal_path: String,
    pub(super) use_native_sdl: bool,
    pub(super) sdl_path: String,
    #[serde(default, alias = "EnableFeralGamemode")]
    pub(super) enable_feral_gamemode: bool,
    #[serde(default, alias = "EnableMangoHud")]
    pub(super) enable_mangohud: bool,
    pub(super) use_discrete_gpu: bool,
    pub(super) use_zink: bool,
    pub(super) custom_commands_enabled: bool,
    #[serde(alias = "PreLoadCommand", alias = "PreLoadCmd")]
    pub(super) pre_load_cmd: String,
    #[serde(alias = "PreLaunchCommand", alias = "PreLaunchCmd")]
    pub(super) pre_launch_cmd: String,
    #[serde(alias = "WrapperCommand")]
    pub(super) wrapper_cmd: String,
    #[serde(alias = "PostExitCommand", alias = "PostExitCmd")]
    pub(super) post_exit_cmd: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) applied_instance_commands: BTreeMap<String, LaunchCommands>,
    pub(super) env_vars: Vec<(String, String)>,
    // Java
    pub(super) skip_java_checks: bool,
    pub(super) skip_java_wizard: bool,
    pub(super) autodetect_java: bool,
    pub(super) autodownload_java: bool,
    #[serde(default, alias = "PinnedJavaPaths", skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) pinned_java_paths: BTreeMap<String, String>,
    pub(super) permgen_mb: Option<u32>,
    pub(super) warn_low_memory: bool,
    // Services
    pub(super) pastebin_service: String,
    pub(super) pastebin_base_url: String,
    #[serde(alias = "PastebinURL", skip_serializing_if = "String::is_empty")]
    pub(super) legacy_pastebin_url: String,
    #[serde(alias = "UserAskedAboutAutomaticJavaDownload")]
    pub(super) asked_about_automatic_java: bool,
    #[serde(alias = "MetaURLOverride")]
    pub(super) metadata_server_url: String,
    #[serde(alias = "ResourceURLOverride", alias = "ResourceURL")]
    pub(super) assets_server_url: String,
    #[serde(alias = "LegacyFMLLibsURLOverride")]
    pub(super) legacy_fml_libs_url: String,
    pub(super) user_agent: String,
    #[serde(default, alias = "ModrinthToken", skip_serializing_if = "String::is_empty")]
    pub(super) modrinth_token: String,
    #[serde(alias = "FlameKeyOverride", alias = "CFKeyOverride", skip_serializing_if = "String::is_empty")]
    pub(super) flame_key_override: String,
    #[serde(default = "default_true", alias = "FallbackMRBlockedMods")]
    pub(super) fallback_mr_blocked_mods: bool,
    #[serde(alias = "TechnicClientID", skip_serializing_if = "String::is_empty")]
    pub(super) technic_client_id: String,
    #[serde(default, alias = "MSAClientIDOverride", skip_serializing_if = "String::is_empty")]
    pub(super) msa_client_id_override: String,
    #[serde(default, alias = "LastOfflinePlayerName", skip_serializing_if = "String::is_empty")]
    pub(super) last_offline_player_name: String,
    // Tools
    pub(super) text_editor_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) mcedit_path: String,
    #[serde(default, alias = "WorldTools", skip_serializing_if = "Vec::is_empty")]
    pub(super) world_tools: Vec<(String, String)>,
    pub(super) jprofiler_path: String,
    #[serde(alias = "JProfilerPort")]
    pub(super) jprofiler_port: u16,
    pub(super) visualvm_path: String,
    // Proxy
    pub(super) proxy_type: String,
    pub(super) proxy_addr: String,
    pub(super) proxy_port: u16,
    pub(super) proxy_user: String,
    pub(super) proxy_pass: String,
}

impl Default for Preferences {
    fn default() -> Self {
        let ((window_width, window_height), default_window_size_applied) =
            crate::system::display::default_window_size_for_display(
                crate::system::display::primary_display_resolution(),
            );
        Self {
            setup_completed: false,
            last_hostname: String::new(),
            setup_accepted_missing_java: None,
            java: String::new(),
            min_mb: Some(512),
            max_mb: Some(default_max_jvm_mem(total_memory_mib())),
            jvm_args: "-XX:+UnlockExperimentalVMOptions -XX:+UseG1GC -XX:G1NewSizePercent=20 -XX:G1ReservePercent=20 -XX:MaxGCPauseMillis=50 -XX:G1HeapRegionSize=32M".into(),
            active_account: String::new(),
            account_order: Vec::new(),
            theme: Theme::System,
            hide_status: false,
            show_menu_bar: false,
            lock_toolbars: false,
            show_news_toolbar: true,
            hide_instance_toolbar: false,
            main_toolbar_area: default_main_toolbar_area(),
            news_toolbar_area: default_news_toolbar_area(),
            instance_toolbar_area: default_instance_toolbar_area(),
            toolbar_order: default_toolbar_order(),
            detach_dialogs: default_detach_dialogs(),
            console_window_geometry: None,
            news_window_geometry: None,
            native_windows: BTreeMap::new(),
            console_window_maximized: None,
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
            macos_folder_bookmarks: BTreeMap::new(),
            downloads_dir_watch_recursive: false,
            downloads_dir_move: false,
            mod_metadata_disabled: false,
            mod_dependencies_disabled: false,
            override_mod_download_loaders: false,
            disclosure_filter: Vec::new(),
            show_mod_incompat: false,
            skip_modpack_update_prompt: false,
            mod_update_channel: default_mod_update_channel(),
            resource_column_visibility: BTreeMap::new(),
            download_game_files: true,
            console_max_lines: default_console_max_lines(),
            console_overflow_stop: true,
            concurrent_tasks: default_concurrent_tasks(),
            concurrent_downloads: default_concurrent_downloads(),
            network_retry_limit: default_retry_limit(),
            request_timeout_secs: default_http_timeout(),
            language: DEFAULT_LANGUAGE.into(),
            use_system_locale: false,
            theme_name: "System".into(),
            icon_theme: DEFAULT_ICON_THEME.into(),
            console_font: if cfg!(windows) { "Courier New" } else if cfg!(target_os = "macos") { "Menlo" } else { "Monospace" }.into(),
            console_font_size: if cfg!(windows) { 10 } else { 11 },
            start_maximized: false,
            window_width,
            window_height,
            default_window_size_applied,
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
            pastebin_base_url: String::new(),
            legacy_pastebin_url: String::new(),
            asked_about_automatic_java: false,
            metadata_server_url: String::new(),
            assets_server_url: String::new(),
            legacy_fml_libs_url: String::new(),
            user_agent: String::new(),
            modrinth_token: String::new(),
            flame_key_override: String::new(),
            fallback_mr_blocked_mods: true,
            technic_client_id: String::new(),
            msa_client_id_override: String::new(),
            last_offline_player_name: String::new(),
            text_editor_path: String::new(),
            mcedit_path: String::new(),
            world_tools: Vec::new(),
            jprofiler_path: String::new(),
            jprofiler_port: 42042,
            visualvm_path: String::new(),
            proxy_type: "None".into(),
            proxy_addr: "127.0.0.1".into(),
            proxy_port: 8080,
            proxy_user: String::new(),
            proxy_pass: String::new(),
        }
    }
}

impl Preferences {
    pub(super) fn toolbar_area(&self, toolbar: DockToolbar) -> ToolbarArea {
        let area = match toolbar {
            DockToolbar::Main => self.main_toolbar_area,
            DockToolbar::News => self.news_toolbar_area,
            DockToolbar::Instance => self.instance_toolbar_area,
        };
        if toolbar.allows(area) {
            area
        } else {
            toolbar.default_area()
        }
    }

    pub(super) fn normalized_toolbar_order(&self) -> [DockToolbar; 3] {
        let mut out = Vec::with_capacity(3);
        for &tb in &self.toolbar_order {
            if !out.contains(&tb) {
                out.push(tb);
            }
        }
        for tb in DockToolbar::ALL {
            if !out.contains(&tb) {
                out.push(tb);
            }
        }
        [out[0], out[1], out[2]]
    }

    pub(super) fn move_toolbar(
        &mut self,
        toolbar: DockToolbar,
        area: ToolbarArea,
        anchor: Option<(DockToolbar, bool)>,
    ) -> bool {
        if !toolbar.allows(area) {
            return false;
        }
        match toolbar {
            DockToolbar::Main => self.main_toolbar_area = area,
            DockToolbar::News => self.news_toolbar_area = area,
            DockToolbar::Instance => self.instance_toolbar_area = area,
        }
        let mut order: Vec<DockToolbar> = self
            .normalized_toolbar_order()
            .into_iter()
            .filter(|&item| item != toolbar)
            .collect();
        if let Some((anchor_tb, place_before)) = anchor
            && let Some(idx) = order.iter().position(|&item| item == anchor_tb)
        {
            let insert_at = if place_before { idx } else { idx + 1 };
            order.insert(insert_at, toolbar);
        } else {
            order.push(toolbar);
        }
        self.toolbar_order = order;
        true
    }

    pub(super) fn configured_profiler(&self, key: &str) -> Result<Option<crate::minecraft::profiler::Profiler>> {
        crate::minecraft::profiler::Profiler::configured(
            key,
            &self.jprofiler_path,
            self.jprofiler_port,
            &self.visualvm_path,
        )
    }

    pub(super) fn effective_update_interval_hours(&self) -> u32 {
        self.update_interval_hours
            .unwrap_or_else(|| parse_update_interval_hours(&self.update_interval))
            .min(168)
    }

    pub(super) fn set_update_interval_hours(&mut self, hours: u32) {
        let clamped = hours.min(168);
        self.update_interval_hours = Some(clamped);
        self.update_interval = format_update_interval_hours(clamped);
    }

    pub(super) fn http_config(&self) -> crate::system::http::HttpConfig {
        let mut config = crate::system::http::HttpConfig::from_settings(
            &self.proxy_type,
            &self.proxy_addr,
            self.proxy_port,
            &self.proxy_user,
            &self.proxy_pass,
            self.request_timeout_secs,
        )
        .with_transfer_limits(self.network_retry_limit, self.concurrent_downloads)
        .with_user_agent(&self.user_agent);
        config.download_servers = self.download_servers();
        config.concurrent_tasks = self.concurrent_tasks;
        config
    }

    fn download_servers(&self) -> crate::system::download_servers::DownloadServers {
        crate::system::download_servers::DownloadServers::from_settings(
            &self.metadata_server_url,
            &self.assets_server_url,
            &self.legacy_fml_libs_url,
        )
    }

    pub(super) fn normalize_download_servers(&mut self) {
        let servers = self.download_servers();
        self.metadata_server_url = servers.metadata.map(String::from).unwrap_or_default();
        self.assets_server_url = servers.assets.map(String::from).unwrap_or_default();
        self.legacy_fml_libs_url = servers.legacy_fml.map(String::from).unwrap_or_default();
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Deserialize, Serialize)]
pub(super) enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl Preferences {
    pub(super) fn file_path(root: &Path) -> PathBuf {
        root.join("prism-rust.json")
    }

    pub(super) fn read(root: &Path) -> Result<Self> {
        let path = Self::file_path(root);
        let saved = match fs::read(&path) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes).context("Reading launcher settings")?),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error).with_context(|| format!("Reading {}", path.display())),
        };
        Self::from_saved(root, saved)
    }

    pub(super) fn from_saved(root: &Path, saved: Option<serde_json::Map<String, serde_json::Value>>) -> Result<Self> {
        let exists = saved.is_some();
        let mut saved = saved.unwrap_or_default();
        match super::legacy_preferences::import(root, &mut saved) {
            Ok(false) if !exists => return Ok(Self::default()),
            Err(error) if !exists => return Err(error.context("Reading legacy launcher settings")),
            Err(error) => log::warn!("Unable to read fallback launcher settings: {error:#}"),
            Ok(_) => {}
        }
        let mut preferences: Self = serde_json::from_value(serde_json::Value::Object(saved))
            .context("Reading launcher settings")?;
        preferences.normalize_download_servers();
        // Older settings serialized the built-in endpoint as if it were an override.
        if crate::services::mclogs::paste_endpoint(&preferences.pastebin_service)
            .is_some_and(|(base, _)| base == preferences.pastebin_base_url.trim_end_matches('/'))
        {
            preferences.pastebin_base_url.clear();
        }
        Ok(preferences)
    }

    pub(super) fn write(&self, root: &Path) -> Result<()> {
        use std::io::Write;
        let path = Self::file_path(root);
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        {
            let mut writer = std::io::BufWriter::new(&mut file);
            serde_json::to_writer_pretty(&mut writer, self)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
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

    pub(super) fn normalize_appearance(&mut self) {
        if let Some((theme, name)) = application_theme(&self.theme_name) {
            self.theme = theme;
            self.theme_name = name.into();
        } else if self.theme_name.trim().is_empty() {
            self.sync_theme_name();
        }
        if let Some(name) = normalized_icon_theme(&self.icon_theme)
            && name != self.icon_theme
        {
            self.icon_theme = name.into();
        }
    }

    pub(super) fn sync_theme_name(&mut self) {
        match self.theme {
            Theme::Light => {
                if !matches!(
                    self.theme_name.as_str(),
                    "Bright" | "Windows Vista" | "Windows 9x"
                ) {
                    self.theme_name = "Bright".into();
                }
            }
            Theme::System => {
                if !matches!(
                    self.theme_name.as_str(),
                    "System" | "Windows 11" | "Fusion" | "Breeze" | "macOS"
                ) {
                    self.theme_name = "System".into();
                }
            }
            Theme::Dark => {
                if self.theme_name != "Dark" && self.theme_name != "Windows 11" {
                    self.theme_name = "Dark".into();
                }
            }
        }
    }

    pub(super) fn launch_settings(&self) -> LaunchSettings {
        let max_mb = self.max_mb.unwrap_or(4096).max(128);
        let min_mb = self.min_mb.unwrap_or(512).clamp(128, max_mb);
        let pinned_java_paths = self
            .pinned_java_paths
            .iter()
            .filter_map(|(major, path)| {
                let major = major.trim().parse::<u32>().ok()?;
                let path = path.trim();
                (!path.is_empty()).then(|| (major, path.to_owned()))
            })
            .collect();
        LaunchSettings {
            java: if self.java.trim().is_empty() {
                crate::minecraft::DEFAULT_JAVA_EXECUTABLE.into()
            } else {
                self.java.trim().into()
            },
            instance_java_override: false,
            min_mb,
            max_mb,
            jvm_args: self.jvm_args.clone(),
            ignore_java_compatibility: self.skip_java_checks,
            java_search_root: None,
            autodownload_java: self.autodownload_java,
            autodiscover_java: self.autodetect_java,
            pinned_java_paths,
            download_workers: self.concurrent_downloads as usize,
            target: None,
            commands: if self.custom_commands_enabled {
                self.custom_commands()
            } else {
                LaunchCommands::default()
            },
            environment: self.env_vars.iter().cloned().collect(),
            demo: false,
            cache_only: false,
            window_size: None,
            window_maximized: false,
            window_icon: None,
            online_fixes: self.online_fixes,
            native_glfw: self
                .use_native_glfw
                .then(|| self.glfw_path.trim())
                .map(PathBuf::from),
            native_openal: self
                .use_native_openal
                .then(|| self.openal_path.trim())
                .map(PathBuf::from),
            native_sdl: self
                .use_native_sdl
                .then(|| self.sdl_path.trim())
                .map(PathBuf::from),
            use_discrete_gpu: self.use_discrete_gpu,
            use_zink: self.use_zink,
            enable_mangohud: self.enable_mangohud,
            enable_feral_gamemode: self.enable_feral_gamemode,
            profiler: None,
        }
    }

    pub(super) fn game_window(&self) -> GameWindow {
        GameWindow { width: self.window_width, height: self.window_height, maximized: self.start_maximized }
    }

    pub(super) fn apply_default_window_size(&mut self, display_size: Option<(u32, u32)>) -> bool {
        if self.default_window_size_applied {
            return false;
        }
        if (self.window_width, self.window_height)
            != (
                crate::system::display::FALLBACK_WINDOW_WIDTH,
                crate::system::display::FALLBACK_WINDOW_HEIGHT,
            )
        {
            self.default_window_size_applied = true;
            return true;
        }
        let ((width, height), resolved) =
            crate::system::display::default_window_size_for_display(display_size);
        if !resolved {
            return false;
        }
        self.window_width = width;
        self.window_height = height;
        self.default_window_size_applied = true;
        true
    }
}



#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_settings_preserve_pretty_json_and_trailing_newline() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut prefs = Preferences::default();
        for repeats in [1, 4096] {
            prefs.jvm_args = "東京 🦊 \"quoted\" \n".repeat(repeats);
            let mut expected = serde_json::to_vec_pretty(&prefs)?;
            expected.push(b'\n');
            prefs.write(root.path())?;
            assert_eq!(fs::read(Preferences::file_path(root.path()))?, expected);
            assert_eq!(Preferences::read(root.path())?.jvm_args, prefs.jvm_args);
        }
        Ok(())
    }

    #[test]
    fn setup_completed_defaults_false_for_missing_file_and_true_for_existing_json() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("prism-rust.json");
        assert!(!Preferences::read(root.path())?.setup_completed);

        fs::write(&path, r#"{"language":"Deutsch"}"#)?;
        let legacy = Preferences::read(root.path())?;
        assert!(legacy.setup_completed);
        assert_eq!(legacy.language, "Deutsch");

        fs::write(path, r#"{"SetupCompleted":false,"LastHostname":"WORKSTATION"}"#)?;
        let reset = Preferences::read(root.path())?;
        assert!(!reset.setup_completed);
        assert_eq!(reset.last_hostname, "WORKSTATION");
        Ok(())
    }

    #[test]
    fn default_max_jvm_mem_matches_upstream_sysinfo_formula() {
        for (total, expected) in [
            (None, 4096), (Some(512), 512), (Some(3000), 2000),
            (Some(6143), 4095), (Some(6144), 4096), (Some(16384), 4096),
        ] {
            assert_eq!(default_max_jvm_mem(total), expected);
        }
    }

    #[test]
    fn evaluate_setup_wizard_covers_fresh_returning_broken_theme_broken_java_and_accounts() {
        let host = "WORKSTATION";
        let evaluate = |prefs: &Preferences, downloader, has_accounts| {
            let appearance_is_valid = is_valid_theme_name(&prefs.theme_name) && is_valid_icon_theme_name(&prefs.icon_theme);
            evaluate_setup_wizard(prefs, host, downloader, has_accounts, appearance_is_valid, |_| false)
        };
        let fresh = Preferences::default();
        let mut pages = SetupWizardTrigger { language: true, java: true, appearance: true, account: true, ..Default::default() };
        assert_eq!(evaluate(&fresh, true, false), pages);
        pages.account = false;
        assert_eq!(evaluate(&fresh, true, true), pages);

        let mut prefs = Preferences {
            setup_completed: true,
            last_hostname: host.into(),
            ..fresh
        };
        assert!(!evaluate(&prefs, true, false).any());
        prefs.autodownload_java = false;
        prefs.java = "/missing/java".into();
        assert_eq!(evaluate(&prefs, true, false), SetupWizardTrigger { java: true, ..Default::default() });
        prefs.setup_accepted_missing_java = Some(prefs.java.clone());
        assert!(!evaluate(&prefs, true, false).any());
        assert!(evaluate_setup_wizard(&prefs, "OTHER-PC", true, false, true, |_| true).java);
        prefs.skip_java_wizard = true;
        assert!(!evaluate_setup_wizard(&prefs, "OTHER-PC", false, false, true, |_| false).any());

        prefs.theme_name = String::new();
        prefs.icon_theme = "unknown_pack".into();
        prefs.language.clear();
        assert_eq!(evaluate(&prefs, true, true), SetupWizardTrigger {
            language: true, appearance: true, ..Default::default()
        });
        prefs.theme_name = "bright".into();
        prefs.icon_theme = "flat_white".into();
        assert!(!evaluate(&prefs, true, true).appearance);
        prefs.normalize_appearance();
        assert!(prefs.theme == Theme::Light);
        assert_eq!(prefs.theme_name, "Bright");
        assert_eq!(prefs.icon_theme, "Material (White)");
    }

    #[test]
    fn toolbar_area_and_order_validate_reorder_and_persist() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("prism-rust.json");
        fs::write(
            &path,
            r#"{"main_toolbar_area":"left","news_toolbar_area":"right","instance_toolbar_area":"top"}"#,
        )?;
        let mut prefs = Preferences::read(root.path())?;
        assert_eq!(prefs.toolbar_area(DockToolbar::Main), ToolbarArea::Top);
        assert_eq!(prefs.toolbar_area(DockToolbar::News), ToolbarArea::Bottom);
        assert_eq!(prefs.toolbar_area(DockToolbar::Instance), ToolbarArea::Right);
        assert!(!prefs.move_toolbar(DockToolbar::Main, ToolbarArea::Left, None));
        assert!(!prefs.move_toolbar(DockToolbar::Instance, ToolbarArea::Top, None));
        assert!(!prefs.move_toolbar(DockToolbar::Instance, ToolbarArea::Bottom, None));

        assert!(prefs.move_toolbar(DockToolbar::News, ToolbarArea::Top, Some((DockToolbar::Main, true))));
        assert!(prefs.move_toolbar(DockToolbar::Instance, ToolbarArea::Left, None));
        assert_eq!(
            prefs.normalized_toolbar_order(),
            [DockToolbar::News, DockToolbar::Main, DockToolbar::Instance]
        );
        prefs.write(root.path())?;

        let reloaded = Preferences::read(root.path())?;
        assert_eq!(reloaded.toolbar_area(DockToolbar::News), ToolbarArea::Top);
        assert_eq!(reloaded.toolbar_area(DockToolbar::Instance), ToolbarArea::Left);
        assert_eq!(
            reloaded.normalized_toolbar_order(),
            [DockToolbar::News, DockToolbar::Main, DockToolbar::Instance]
        );
        Ok(())
    }

    #[test]
    fn normalizes_all_upstream_widget_and_icon_themes() {
        let mut prefs = Preferences::default();

        for (input, expected_theme, expected_name) in [
            ("system", Theme::System, "System"),
            ("dark", Theme::Dark, "Dark"),
            ("bright", Theme::Light, "Bright"),
            ("Light", Theme::Light, "Bright"),
            ("windows11", Theme::System, "Windows 11"),
            ("Windows 11", Theme::System, "Windows 11"),
            ("windowsvista", Theme::Light, "Windows Vista"),
            ("windows", Theme::Light, "Windows 9x"),
            ("fusion", Theme::System, "Fusion"),
        ] {
            prefs.theme = Theme::System;
            prefs.theme_name = input.into();
            prefs.normalize_appearance();
            assert!(prefs.theme == expected_theme, "input theme {input}");
            assert_eq!(prefs.theme_name, expected_name, "input theme {input}");
        }

        for (input, expected_icon) in [
            ("pe_colored", "Simple (Colored)"),
            ("pe_light", "Simple (White)"),
            ("pe_dark", "Simple (Black)"),
            ("pe_blue", "Simple (Blue)"),
            ("breeze_light", "Breeze (Black)"),
            ("Breeze Light", "Breeze (Black)"),
            ("breeze_dark", "Breeze (White)"),
            ("Breeze Dark", "Breeze (White)"),
            ("flat", "Material (Black)"),
            ("Flat", "Material (Black)"),
            ("flat_white", "Material (White)"),
            ("Flat White", "Material (White)"),
            ("multimc", "Legacy"),
        ] {
            prefs.icon_theme = input.into();
            prefs.normalize_appearance();
            assert_eq!(prefs.icon_theme, expected_icon, "input icon {input}");
        }

        assert!(is_valid_theme_name("Bright"));
        assert!(is_valid_theme_name("Windows Vista"));
        assert!(is_valid_theme_name("Windows 9x"));
        assert!(is_valid_theme_name("Fusion"));
        assert!(VALID_THEME_NAMES.contains(&"Bright"));
        assert!(VALID_ICON_THEMES.contains(&"Legacy"));
        assert!(is_valid_icon_theme_name("Legacy"));
        assert!(is_valid_icon_theme_name("Simple (White)"));
    }

    #[test]
    fn migrates_legacy_default_window_size_once_while_preserving_custom_choices() {
        let legacy_default: Preferences = serde_json::from_str(
            r#"{"window_width":854,"window_height":480}"#,
        )
        .expect("deserialize legacy default prefs");
        assert!(!legacy_default.default_window_size_applied);

        let mut migrated = legacy_default.clone();
        assert!(migrated.apply_default_window_size(Some((2560, 1600))));
        assert_eq!((migrated.window_width, migrated.window_height), (1920, 1200));
        assert!(migrated.default_window_size_applied);

        // Migration runs only once even if display changes later.
        assert!(!migrated.apply_default_window_size(Some((1920, 1080))));
        assert_eq!((migrated.window_width, migrated.window_height), (1920, 1200));

        // Pre-existing custom size (e.g. 1280x720) without the flag stays untouched.
        let mut custom: Preferences = serde_json::from_str(
            r#"{"window_width":1280,"window_height":720}"#,
        )
        .expect("deserialize legacy custom prefs");
        assert!(custom.apply_default_window_size(Some((2560, 1600))));
        assert_eq!((custom.window_width, custom.window_height), (1280, 720));
        assert!(custom.default_window_size_applied);

        // Explicit user choice of 854x480 after flag is set stays 854x480.
        let mut explicit_854: Preferences = serde_json::from_str(
            r#"{"window_width":854,"window_height":480,"default_window_size_applied":true}"#,
        )
        .expect("deserialize explicit 854x480 prefs");
        assert!(!explicit_854.apply_default_window_size(Some((2560, 1600))));
        assert_eq!((explicit_854.window_width, explicit_854.window_height), (854, 480));

        // Headless/unknown display leaves flag unset so a later UI frame can resolve it.
        let mut deferred = legacy_default;
        assert!(!deferred.apply_default_window_size(None));
        assert!(!deferred.default_window_size_applied);
        assert!(deferred.apply_default_window_size(Some((2560, 1600))));
        assert_eq!((deferred.window_width, deferred.window_height), (1920, 1200));
        assert!(deferred.default_window_size_applied);
    }

    #[test]
    fn deserializes_upstream_msa_client_id_and_last_offline_player_aliases() {
        let prefs: Preferences = serde_json::from_str(
            r#"{"MSAClientIDOverride":"c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb","LastOfflinePlayerName":"AlexPlayer"}"#,
        )
        .expect("deserialize MSA preferences aliases");
        assert_eq!(
            prefs.msa_client_id_override,
            "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb"
        );
        assert_eq!(prefs.last_offline_player_name, "AlexPlayer");
    }

    #[test]
    fn http_config_maps_transfer_limits_and_clamps_concurrent_downloads() {
        let default_cfg = Preferences::default().http_config();
        assert_eq!(default_cfg.retry_limit, 2);
        assert_eq!(default_cfg.concurrent_downloads, 6);
        assert_eq!(default_cfg.concurrent_tasks, 10);

        let low_cfg = Preferences {
            network_retry_limit: 5,
            concurrent_downloads: 0,
            ..Default::default()
        }
        .http_config();
        assert_eq!(low_cfg.retry_limit, 5);
        assert_eq!(low_cfg.concurrent_downloads, 1);

        let high_cfg = Preferences {
            network_retry_limit: 0,
            concurrent_downloads: 99,
            concurrent_tasks: 13,
            ..Default::default()
        }
        .http_config();
        assert_eq!(high_cfg.retry_limit, 0);
        assert_eq!(high_cfg.concurrent_downloads, 50);
        assert_eq!(high_cfg.concurrent_tasks, 13);
    }
}
    #[test]
    fn server_overrides_normalize_on_load_and_clear_to_defaults() -> Result<()> {
        let directory = tempfile::tempdir()?;
        fs::write(Preferences::file_path(directory.path()), r#"{
            "MetaURLOverride": " http://mirror.example/catalog ",
            "ResourceURL": "http://[::1]:8080/objects",
            "LegacyFMLLibsURLOverride": "file:///bad"
        }"#)?;
        let mut preferences = Preferences::read(directory.path())?;
        assert_eq!(preferences.metadata_server_url, "https://mirror.example/catalog/");
        assert_eq!(preferences.assets_server_url, "http://[::1]:8080/objects/");
        assert!(preferences.legacy_fml_libs_url.is_empty());
        assert_eq!(preferences.http_config().download_servers.metadata.unwrap().as_str(), preferences.metadata_server_url);
        preferences.metadata_server_url.clear();
        preferences.assets_server_url = "https://resources.download.minecraft.net".into();
        preferences.normalize_download_servers();
        preferences.write(directory.path())?;
        assert_eq!(Preferences::read(directory.path())?.http_config().download_servers, Default::default());
        Ok(())
    }
