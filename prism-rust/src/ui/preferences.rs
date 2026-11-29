use serde::{Deserialize, Serialize};

use super::*;

pub(super) fn default_detach_dialogs() -> bool {
    !cfg!(test)
}

pub(super) fn default_true() -> bool {
    true
}

pub(super) fn default_mod_update_channel() -> String {
    "All (Release, Beta, Alpha)".into()
}

pub(super) fn default_console_max_lines() -> u32 {
    100_000
}

pub(super) fn default_concurrent_tasks() -> u32 {
    10
}

pub(super) fn default_concurrent_downloads() -> u32 {
    6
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

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
pub(super) struct ConsoleWindowGeometry {
    pub(super) size: [f32; 2],
    pub(super) position: [f32; 2],
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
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
    #[serde(default = "default_detach_dialogs", alias = "DetachDialogs")]
    pub detach_dialogs: bool,
    #[serde(rename = "ConsoleWindowGeometry", skip_serializing_if = "Option::is_none")]
    pub(super) console_window_geometry: Option<ConsoleWindowGeometry>,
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
    pub(super) metadata_server_url: String,
    pub(super) assets_server_url: String,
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
            console_window_geometry: None,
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
            downloads_dir_watch_recursive: false,
            downloads_dir_move: false,
            mod_metadata_disabled: false,
            mod_dependencies_disabled: false,
            override_mod_download_loaders: false,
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
            jprofiler_port: 42042,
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
        crate::system::http::HttpConfig::from_settings(
            &self.proxy_type,
            &self.proxy_addr,
            self.proxy_port,
            &self.proxy_user,
            &self.proxy_pass,
            self.request_timeout_secs,
        )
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
    pub(super) fn read(root: &Path) -> Result<Self> {
        let path = root.join("prism-rust.json");
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("Reading launcher settings"),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("Reading {}", path.display())),
        }
    }

    pub(super) fn write(&self, root: &Path) -> Result<()> {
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

    pub(super) fn sync_theme_name(&mut self) {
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
            min_mb,
            max_mb,
            jvm_args: self.jvm_args.clone(),
            ignore_java_compatibility: self.skip_java_checks,
            java_search_root: None,
            autodownload_java: self.autodownload_java,
            autodiscover_java: self.autodetect_java,
            pinned_java_paths,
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
            online_fixes: self.online_fixes,
            native_glfw: self
                .use_native_glfw
                .then(|| self.glfw_path.trim())
                .filter(|path| !path.is_empty())
                .map(PathBuf::from),
            native_openal: self
                .use_native_openal
                .then(|| self.openal_path.trim())
                .filter(|path| !path.is_empty())
                .map(PathBuf::from),
            native_sdl: self
                .use_native_sdl
                .then(|| self.sdl_path.trim())
                .filter(|path| !path.is_empty())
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
}

