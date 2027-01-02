//! Complete `instance.cfg` override reader and writer matching upstream `MinecraftSettingsWidget`.

use std::{collections::{BTreeMap, BTreeSet}, path::Path};

use anyhow::{Result, ensure};

use super::ini::{Ini, read_config, write_atomic};
use super::{Instance, InstanceJavaSettings, LaunchCommands, Store};

pub(super) fn write_commands(ini: &mut Ini, commands: Option<&LaunchCommands>) -> Result<()> {
    ini.set("OverrideCommands", if commands.is_some() { "true" } else { "false" });
    if let Some(commands) = commands {
        for (key, value) in [
            ("PreLoadCommand", &commands.pre_load),
            ("PreLaunchCommand", &commands.pre_launch),
            ("WrapperCommand", &commands.wrapper),
            ("PostExitCommand", &commands.post_exit),
        ] {
            ensure!(!value.contains('\0'), "Invalid NUL in {key}");
            ini.set(key, value);
        }
    } else {
        for key in ["PreLoadCommand", "PreLaunchCommand", "WrapperCommand", "PostExitCommand"] {
            ini.remove(key);
        }
    }
    Ok(())
}

/// Supported mod download loader keys and display names in exact upstream UI order.
pub const MOD_LOADER_OPTIONS: &[(&str, &str)] = &[
    ("neoforge", "NeoForge"),
    ("forge", "Forge"),
    ("fabric", "Fabric"),
    ("quilt", "Quilt"),
    ("liteloader", "LiteLoader"),
    ("babric", "Babric"),
    ("bta-babric", "BTA (Babric)"),
    ("legacy-fabric", "Legacy Fabric"),
    ("ornithe", "Ornithe"),
    ("rift", "Rift"),
];

/// Complete set of per-instance settings persisted in `instance.cfg`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceAllSettings {
    // Game Window
    pub override_window: bool,
    pub(crate) window_split: Option<(bool, bool)>,
    pub launch_maximized: bool,
    pub win_width: u32,
    pub win_height: u32,
    pub close_after_launch: bool,
    pub quit_after_game_stop: bool,

    // Console
    pub override_console: bool,
    pub show_console: bool,
    pub show_console_on_error: bool,
    pub auto_close_console: bool,

    // Global Data Packs
    pub global_datapacks_enabled: bool,
    pub global_datapacks_path: String,

    // Game Time
    pub override_game_time: bool,
    pub show_game_time: bool,
    pub record_game_time: bool,
    pub count_game_time: bool,

    // Account Override
    pub use_account_for_instance: bool,
    pub instance_account_id: String,

    // Auto-join
    pub join_on_launch: bool,
    pub join_world_mode: bool,
    pub join_server_address: String,
    pub join_world: String,

    // Mod Download Loaders
    pub override_mod_loaders: bool,
    pub mod_download_loaders: Vec<String>,

    // Latest Minecraft version
    pub use_latest_mc_version: bool,
    pub use_latest_mc_release_only: bool,

    // Java
    pub(crate) java: InstanceJavaSettings,
    pub low_mem_warning: bool,

    // Tweaks
    pub override_legacy_settings: bool,
    pub online_fixes: bool,
    pub override_native_workarounds: bool,
    pub use_native_glfw: bool,
    pub custom_glfw_path: String,
    pub use_native_openal: bool,
    pub custom_openal_path: String,
    pub use_native_sdl: bool,
    pub custom_sdl_path: String,
    pub override_performance: bool,
    pub enable_feral_gamemode: bool,
    pub enable_mangohud: bool,
    pub use_discrete_gpu: bool,
    pub use_zink: bool,

    // Custom Commands
    pub override_commands: bool,
    pub(crate) commands: LaunchCommands,

    // Environment Variables
    pub override_env: bool,
    pub env_vars: Vec<(String, String)>,
}

impl Default for InstanceAllSettings {
    fn default() -> Self {
        let (win_width, win_height) = crate::system::display::default_window_size();
        Self {
            override_window: false,
            window_split: None,
            launch_maximized: false,
            win_width,
            win_height,
            close_after_launch: false,
            quit_after_game_stop: false,
            override_console: false,
            show_console: false,
            show_console_on_error: true,
            auto_close_console: false,
            global_datapacks_enabled: false,
            global_datapacks_path: String::new(),
            override_game_time: false,
            show_game_time: true,
            record_game_time: true,
            count_game_time: true,
            use_account_for_instance: false,
            instance_account_id: String::new(),
            join_on_launch: false,
            join_world_mode: false,
            join_server_address: String::new(),
            join_world: String::new(),
            override_mod_loaders: false,
            mod_download_loaders: Vec::new(),
            use_latest_mc_version: false,
            use_latest_mc_release_only: true,
            java: InstanceJavaSettings::default(),
            low_mem_warning: true,
            override_legacy_settings: false,
            online_fixes: false,
            override_native_workarounds: false,
            use_native_glfw: false,
            custom_glfw_path: String::new(),
            use_native_openal: false,
            custom_openal_path: String::new(),
            use_native_sdl: false,
            custom_sdl_path: String::new(),
            override_performance: false,
            enable_feral_gamemode: false,
            enable_mangohud: false,
            use_discrete_gpu: false,
            use_zink: false,
            override_commands: false,
            commands: LaunchCommands::default(),
            override_env: false,
            env_vars: Vec::new(),
        }
    }
}

impl InstanceAllSettings {
    /// Reads all per-instance overrides from `instance.cfg`, falling back to upstream defaults when unset.
    pub fn read_from_instance(instance: &Instance) -> Result<Self> {
        let ini = read_config(&instance.path)?;
        Ok(Self::from_ini(&ini, Some(instance)))
    }

    pub(super) fn from_ini(ini: &Ini, instance: Option<&Instance>) -> Self {
        Self::from_ini_with_default_window(ini, instance, crate::system::display::default_window_size())
    }

    pub(super) fn from_ini_with_default_window(
        ini: &Ini,
        instance: Option<&Instance>,
        (default_width, default_height): (u32, u32),
    ) -> Self {
        let window_size_override = ini.enabled("OverrideWindow");
        let miscellaneous_override = ini.enabled("OverrideMiscellaneous");
        let override_window = window_size_override || miscellaneous_override;
        let win_width = ini
            .get("MinecraftWinWidth")
            .or_else(|| ini.get("MCWindowWidth"))
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| (1..=65_536).contains(v))
            .unwrap_or(default_width);
        let win_height = ini
            .get("MinecraftWinHeight")
            .or_else(|| ini.get("MCWindowHeight"))
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| (1..=65_536).contains(v))
            .unwrap_or(default_height);
        let launch_maximized = if ini.get("LaunchMaximized").is_some() {
            ini.enabled("LaunchMaximized")
        } else {
            ini.enabled("MCWindowMaximize")
        };

        let override_mod_loaders = ini.enabled("OverrideModDownloadLoaders");
        let mod_download_loaders = if override_mod_loaders {
            ini.get("ModDownloadLoaders")
                .map(|raw| parse_string_list_json(&raw))
                .unwrap_or_default()
        } else if let Some(inst) = instance {
            instance_default_loaders(inst)
        } else {
            Vec::new()
        };

        let join_server_address = ini.get("JoinServerOnLaunchAddress").unwrap_or_default();
        let join_world = ini.get("JoinWorldOnLaunch").unwrap_or_default();
        let join_world_mode =
            join_server_address.trim().is_empty() && !join_world.trim().is_empty();

        let java = InstanceJavaSettings::from_ini(ini);

        Self {
            override_window,
            window_split: (window_size_override != miscellaneous_override)
                .then_some((window_size_override, miscellaneous_override)),
            launch_maximized,
            win_width,
            win_height,
            close_after_launch: ini.enabled("CloseAfterLaunch"),
            quit_after_game_stop: ini.enabled("QuitAfterGameStop"),

            override_console: ini.enabled("OverrideConsole"),
            show_console: ini.enabled("ShowConsole"),
            show_console_on_error: ini.boolean("ShowConsoleOnError").unwrap_or(true),
            auto_close_console: ini.enabled("AutoCloseConsole"),

            global_datapacks_enabled: ini.enabled("GlobalDataPacksEnabled"),
            global_datapacks_path: ini.get("GlobalDataPacksPath").unwrap_or_default().trim().to_owned(),

            override_game_time: ini.enabled("OverrideGameTime"),
            show_game_time: ini.boolean("ShowGameTime").unwrap_or(true),
            record_game_time: ini.boolean("RecordGameTime").unwrap_or(true),
            count_game_time: ini.boolean("CountGameTime").unwrap_or(true),

            use_account_for_instance: ini.enabled("UseAccountForInstance"),
            instance_account_id: ini.get("InstanceAccountId").unwrap_or_default(),

            join_on_launch: ini.enabled("JoinServerOnLaunch"),
            join_world_mode,
            join_server_address,
            join_world,

            override_mod_loaders,
            mod_download_loaders,

            use_latest_mc_version: ini.enabled("UseLatestMinecraftVersion"),
            use_latest_mc_release_only: ini
                .get("UseLatestMinecraftVersionType")
                .is_none_or(|v| v != "any"),

            java,
            low_mem_warning: ini.boolean("LowMemWarning").unwrap_or(true),

            override_legacy_settings: ini.enabled("OverrideLegacySettings"),
            online_fixes: ini.enabled("OnlineFixes"),
            override_native_workarounds: ini.enabled("OverrideNativeWorkarounds"),
            use_native_glfw: ini.enabled("UseNativeGLFW"),
            custom_glfw_path: ini.get("CustomGLFWPath").unwrap_or_default().trim().to_owned(),
            use_native_openal: ini.enabled("UseNativeOpenAL"),
            custom_openal_path: ini.get("CustomOpenALPath").unwrap_or_default().trim().to_owned(),
            use_native_sdl: ini.enabled("UseNativeSDL"),
            custom_sdl_path: ini.get("CustomSDLPath").unwrap_or_default().trim().to_owned(),
            override_performance: ini.enabled("OverridePerformance"),
            enable_feral_gamemode: ini.enabled("EnableFeralGamemode"),
            enable_mangohud: ini.enabled("EnableMangoHud"),
            use_discrete_gpu: ini.enabled("UseDiscreteGpu"),
            use_zink: ini.enabled("UseZink"),

            override_commands: ini.get("OverrideCommands").map_or_else(
                || ini.enabled("OverrideLaunchCmd"),
                |_| ini.enabled("OverrideCommands"),
            ),
            commands: LaunchCommands {
                pre_load: ini
                    .get("PreLoadCommand")
                    .or_else(|| ini.get("PreLoadCmd"))
                    .unwrap_or_default(),
                pre_launch: ini
                    .get("PreLaunchCommand")
                    .or_else(|| ini.get("PreLaunchCmd"))
                    .unwrap_or_default(),
                wrapper: ini.get("WrapperCommand").unwrap_or_default(),
                post_exit: ini
                    .get("PostExitCommand")
                    .or_else(|| ini.get("PostExitCmd"))
                    .unwrap_or_default(),
            },

            override_env: ini.enabled("OverrideEnv"),
            env_vars: ini
                .get("Env")
                .map(|raw| parse_env_json(&raw))
                .unwrap_or_default(),
        }
    }

    /// Writes all managed settings back to `instance.cfg`, resetting disabled group child keys
    /// just like upstream `MinecraftSettingsWidget::saveSettings` + `JavaSettingsWidget::saveSettings`.
    pub fn write_to_instance(&self, store: &Store, instance: &Instance) -> Result<()> {
        let _lock = store.lock()?;
        let directory = store.checked_instance(instance)?;
        let mut ini = read_config(&directory)?;
        let original = ini.lines.clone();
        self.apply_to_ini(&mut ini)?;
        if ini.lines == original {
            return Ok(());
        }
        write_atomic(
            &directory.join("instance.cfg"),
            (ini.lines.join("\n") + "\n").as_bytes(),
        )
    }

    /// Apply only the settings changed in the editor since it read this instance.
    pub(crate) fn write_changes_to_instance(
        &self,
        previous: &Self,
        store: &Store,
        instance: &Instance,
    ) -> Result<()> {
        let _lock = store.lock()?;
        let directory = store.checked_instance(instance)?;
        let mut current = read_config(&directory)?;
        let original = current.lines.clone();
        let mut before = Ini { lines: original.clone() };
        let mut after = Ini { lines: original.clone() };
        previous.apply_to_ini(&mut before)?;
        self.apply_to_ini(&mut after)?;
        let before = before.general_values();
        let after = after.general_values();
        let keys: BTreeSet<_> = before.keys().chain(after.keys()).copied().collect();
        for key in keys {
            if key == "AutomaticJava" || before.get(key) == after.get(key) {
                continue;
            }
            if let Some(value) = after.get(key) {
                current.set(key, value);
            } else {
                current.remove(key);
            }
        }
        let manual_java_change = self.java.override_location != previous.java.override_location
            || (self.java.override_location && self.java.java_path != previous.java.java_path);
        if manual_java_change {
            current.set("AutomaticJava", "false");
        }
        if current.lines == original {
            return Ok(());
        }
        write_atomic(&directory.join("instance.cfg"), (current.lines.join("\n") + "\n").as_bytes())
    }

    fn apply_to_ini(&self, ini: &mut Ini) -> Result<()> {
        let bool_str = |v: bool| if v { "true" } else { "false" };

        // Console
        ini.set("OverrideConsole", bool_str(self.override_console));
        if self.override_console {
            ini.set("ShowConsole", bool_str(self.show_console));
            ini.set("AutoCloseConsole", bool_str(self.auto_close_console));
            ini.set("ShowConsoleOnError", bool_str(self.show_console_on_error));
        } else {
            ini.remove("ShowConsole");
            ini.remove("AutoCloseConsole");
            ini.remove("ShowConsoleOnError");
        }

        // Game Window
        let (window_override, miscellaneous_override) = self.window_split
            .unwrap_or((self.override_window, self.override_window));
        ini.set("OverrideWindow", bool_str(window_override));
        ini.set("OverrideMiscellaneous", bool_str(miscellaneous_override));
        if window_override {
            ensure!(
                (1..=65_536).contains(&self.win_width)
                    && (1..=65_536).contains(&self.win_height),
                "Invalid game window size"
            );
            ini.set("LaunchMaximized", bool_str(self.launch_maximized));
            ini.set("MinecraftWinWidth", &self.win_width.to_string());
            ini.set("MinecraftWinHeight", &self.win_height.to_string());
        } else if self.window_split.is_none() {
            ini.remove("LaunchMaximized");
            ini.remove("MinecraftWinWidth");
            ini.remove("MinecraftWinHeight");
        }
        if miscellaneous_override {
            ini.set("CloseAfterLaunch", bool_str(self.close_after_launch));
            ini.set("QuitAfterGameStop", bool_str(self.quit_after_game_stop));
        } else if self.window_split.is_none() {
            ini.remove("CloseAfterLaunch");
            ini.remove("QuitAfterGameStop");
        }

        // Global Data Packs
        ini.set(
            "GlobalDataPacksEnabled",
            bool_str(self.global_datapacks_enabled),
        );
        if self.global_datapacks_enabled {
            ensure!(
                !self.global_datapacks_path.contains('\0'),
                "Invalid NUL in GlobalDataPacksPath"
            );
            ini.set(
                "GlobalDataPacksPath",
                &self.global_datapacks_path.replace('\\', "/"),
            );
        } else {
            ini.remove("GlobalDataPacksPath");
        }

        // Game Time
        ini.set("OverrideGameTime", bool_str(self.override_game_time));
        if self.override_game_time {
            ini.set("ShowGameTime", bool_str(self.show_game_time));
            ini.set("RecordGameTime", bool_str(self.record_game_time));
            ini.set("CountGameTime", bool_str(self.count_game_time));
        } else {
            ini.remove("ShowGameTime");
            ini.remove("RecordGameTime");
            ini.remove("CountGameTime");
        }

        // Account override
        ini.set(
            "UseAccountForInstance",
            bool_str(self.use_account_for_instance),
        );
        if self.use_account_for_instance && !self.instance_account_id.is_empty() {
            ini.set("InstanceAccountId", &self.instance_account_id);
        } else {
            ini.remove("InstanceAccountId");
        }

        // Auto-join
        ini.set("JoinServerOnLaunch", bool_str(self.join_on_launch));
        if self.join_on_launch {
            if !self.join_world_mode {
                ensure!(
                    !self.join_server_address.contains('\0'),
                    "Invalid NUL in JoinServerOnLaunchAddress"
                );
                ini.set("JoinServerOnLaunchAddress", self.join_server_address.trim());
                ini.remove("JoinWorldOnLaunch");
            } else {
                ensure!(
                    !self.join_world.contains('\0'),
                    "Invalid NUL in JoinWorldOnLaunch"
                );
                ini.set("JoinWorldOnLaunch", &self.join_world);
                ini.remove("JoinServerOnLaunchAddress");
            }
        } else {
            ini.remove("JoinServerOnLaunchAddress");
            ini.remove("JoinWorldOnLaunch");
        }

        // Mod Download Loaders
        ini.set(
            "OverrideModDownloadLoaders",
            bool_str(self.override_mod_loaders),
        );
        if self.override_mod_loaders {
            ini.set(
                "ModDownloadLoaders",
                &format_string_list_json(&self.mod_download_loaders),
            );
        } else {
            ini.remove("ModDownloadLoaders");
        }

        // Latest Minecraft version
        ini.set(
            "UseLatestMinecraftVersion",
            bool_str(self.use_latest_mc_version),
        );
        ini.set(
            "UseLatestMinecraftVersionType",
            if self.use_latest_mc_release_only {
                "release"
            } else {
                "any"
            },
        );

        // Java Installation
        ini.set(
            "OverrideJavaLocation",
            bool_str(self.java.override_location),
        );
        if !self.java.override_location && ini.enabled("AutomaticJava") {
            ini.set("AutomaticJava", "false");
        }
        if self.java.override_location {
            let path = self.java.java_path.as_deref().unwrap_or("");
            ensure!(!path.contains('\0'), "Invalid NUL in JavaPath");
            if ini.get("JavaPath").as_deref().unwrap_or_default() != path {
                ini.set("AutomaticJava", "false");
            }
            ini.set("JavaPath", path);
            ini.set(
                "IgnoreJavaCompatibility",
                bool_str(self.java.ignore_compatibility.unwrap_or(false)),
            );
        } else {
            ini.remove("JavaPath");
            ini.remove("IgnoreJavaCompatibility");
        }

        // Memory
        ini.set("OverrideMemory", bool_str(self.java.override_memory));
        if self.java.override_memory {
            let min = self.java.min_mb.unwrap_or(512);
            let max = self.java.max_mb.unwrap_or(4096);
            let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
            ini.set("MinMemAlloc", &lo.to_string());
            ini.set("MaxMemAlloc", &hi.to_string());
            ini.set("PermGen", &self.java.permgen_mb.unwrap_or(128).clamp(4, 1_048_576).to_string());
            ini.set("LowMemWarning", bool_str(self.low_mem_warning));
        } else {
            ini.remove("MinMemAlloc");
            ini.remove("MinMemoryAlloc");
            ini.remove("MaxMemAlloc");
            ini.remove("MaxMemoryAlloc");
            ini.remove("PermGen");
            ini.remove("LowMemWarning");
        }

        // JVM Args
        ini.set("OverrideJavaArgs", bool_str(self.java.override_args));
        if self.java.override_args {
            let args = self
                .java
                .jvm_args
                .as_deref()
                .unwrap_or("")
                .replace('\n', " ");
            ensure!(!args.contains('\0'), "Invalid NUL in JvmArgs");
            ini.set("JvmArgs", &args);
        } else {
            ini.remove("JvmArgs");
        }

        // Legacy Tweaks
        ini.set(
            "OverrideLegacySettings",
            bool_str(self.override_legacy_settings),
        );
        if self.override_legacy_settings {
            ini.set("OnlineFixes", bool_str(self.online_fixes));
        } else {
            ini.remove("OnlineFixes");
        }

        // Native Libraries
        ini.set(
            "OverrideNativeWorkarounds",
            bool_str(self.override_native_workarounds),
        );
        if self.override_native_workarounds {
            ini.set("UseNativeGLFW", bool_str(self.use_native_glfw));
            ensure!(
                !self.custom_glfw_path.contains('\0'),
                "Invalid NUL in CustomGLFWPath"
            );
            ini.set("CustomGLFWPath", &self.custom_glfw_path);
            ini.set("UseNativeOpenAL", bool_str(self.use_native_openal));
            ensure!(
                !self.custom_openal_path.contains('\0'),
                "Invalid NUL in CustomOpenALPath"
            );
            ini.set("CustomOpenALPath", &self.custom_openal_path);
            ini.set("UseNativeSDL", bool_str(self.use_native_sdl));
            ensure!(
                !self.custom_sdl_path.contains('\0'),
                "Invalid NUL in CustomSDLPath"
            );
            ini.set("CustomSDLPath", &self.custom_sdl_path);
        } else {
            ini.remove("UseNativeGLFW");
            ini.remove("CustomGLFWPath");
            ini.remove("UseNativeOpenAL");
            ini.remove("CustomOpenALPath");
            ini.remove("UseNativeSDL");
            ini.remove("CustomSDLPath");
        }

        // Performance
        ini.set("OverridePerformance", bool_str(self.override_performance));
        if self.override_performance {
            ini.set("EnableFeralGamemode", bool_str(self.enable_feral_gamemode));
            ini.set("EnableMangoHud", bool_str(self.enable_mangohud));
            ini.set("UseDiscreteGpu", bool_str(self.use_discrete_gpu));
            ini.set("UseZink", bool_str(self.use_zink));
        } else {
            ini.remove("EnableFeralGamemode");
            ini.remove("EnableMangoHud");
            ini.remove("UseDiscreteGpu");
            ini.remove("UseZink");
        }

        write_commands(ini, self.override_commands.then_some(&self.commands))?;

        // Environment Variables
        ini.set("OverrideEnv", bool_str(self.override_env));
        if self.override_env {
            ini.set("Env", &format_env_json(&self.env_vars));
        } else {
            ini.remove("Env");
        }

        Ok(())
    }
}

/// Reads the instance's installed mod loaders from `mmc-pack.json` in `MOD_LOADER_OPTIONS` slug form.
pub fn instance_default_loaders(instance: &Instance) -> Vec<String> {
    let mut loaders = Vec::new();
    let Ok(comps) = super::components::load_instance_components(instance) else {
        return loaders;
    };
    for comp in comps {
        if !comp.enabled {
            continue;
        }
        let slug = match comp.uid.as_str() {
            "net.neoforged" => Some("neoforge"),
            "net.minecraftforge" => Some("forge"),
            "net.fabricmc.fabric-loader" => Some("fabric"),
            "org.quiltmc.quilt-loader" => Some("quilt"),
            "com.mumfrey.liteloader" => Some("liteloader"),
            _ => None,
        };
        if let Some(s) = slug
            && !loaders.iter().any(|existing| existing == s)
        {
            loaders.push(s.to_owned());
        }
    }
    loaders
}

/// Lists world folder basenames inside `game_dir/saves` for the Auto-join dropdown.
pub fn instance_world_folders(game_dir: &Path) -> Vec<String> {
    crate::worlds::list_worlds_in_saves(&game_dir.join("saves"))
        .map(|worlds| worlds.into_iter().map(|w| w.folder_name).collect())
        .unwrap_or_default()
}

pub(crate) fn parse_env_json(raw: &str) -> Vec<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(map) = serde_json::from_str::<BTreeMap<String, serde_json::Value>>(trimmed) else {
        return Vec::new();
    };
    map.into_iter()
        .map(|(k, v)| {
            let val = match v {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            };
            (k, val)
        })
        .collect()
}

pub(crate) fn format_env_json(vars: &[(String, String)]) -> String {
    let mut map = BTreeMap::new();
    for (k, v) in vars {
        let key = k.trim();
        if !key.is_empty() {
            map.insert(key.to_owned(), v.trim().to_owned());
        }
    }
    serde_json::to_string(&map).unwrap_or_else(|_| "{}".to_owned())
}

fn parse_string_list_json(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Ok(list) = serde_json::from_str::<Vec<String>>(trimmed) {
        return list;
    }
    trimmed
        .split(',')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

fn format_string_list_json(list: &[String]) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "[]".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_fabric_is_an_instance_loader_choice_and_persists() -> Result<()> {
        assert_eq!(MOD_LOADER_OPTIONS.len(), 10);
        assert_eq!(MOD_LOADER_OPTIONS[7], ("legacy-fabric", "Legacy Fabric"));
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_path_buf())?;
        let instance = store.create("Loaders", "", "1.8.9", "grass")?;
        let mut draft = InstanceAllSettings::read_from_instance(&instance)?;
        draft.override_mod_loaders = true;
        draft.mod_download_loaders = vec!["forge".into(), "legacy-fabric".into()];
        draft.write_to_instance(&store, &instance)?;
        let saved = InstanceAllSettings::read_from_instance(&instance)?;
        assert!(saved.override_mod_loaders);
        assert_eq!(saved.mod_download_loaders, draft.mod_download_loaders);
        Ok(())
    }

    #[test]
    fn instance_permgen_round_trip_and_memory_reset() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_path_buf())?;
        let instance = store.create("Memory", "", "1.8.9", "grass")?;
        let initial = InstanceAllSettings::read_from_instance(&instance)?;
        let mut changed = InstanceAllSettings::read_from_instance(&instance)?;
        changed.java.override_memory = true;
        changed.java.min_mb = Some(640);
        changed.java.max_mb = Some(4096);
        changed.write_changes_to_instance(&initial, &store, &instance)?;
        let saved = InstanceAllSettings::read_from_instance(&instance)?;
        assert_eq!((saved.java.min_mb, saved.java.max_mb, saved.java.permgen_mb), (Some(640), Some(4096), Some(128)));
        changed.java.permgen_mb = Some(136);
        changed.write_changes_to_instance(&saved, &store, &instance)?;
        let saved = InstanceAllSettings::read_from_instance(&instance)?;
        assert_eq!(saved.java.permgen_mb, Some(136));
        initial.write_changes_to_instance(&saved, &store, &instance)?;
        assert_eq!(InstanceAllSettings::read_from_instance(&instance)?.java.permgen_mb, None);
        Ok(())
    }

    #[test]
    fn preserves_unrelated_keys_and_resets_disabled_override_children() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_path_buf())?;
        let instance = store.create("SettingsTest", "", "1.21.1", "grass")?;

        let mut s = InstanceAllSettings::read_from_instance(&instance)?;
        s.override_console = true;
        s.show_console = true;
        s.override_window = true;
        s.win_width = 1280;
        s.win_height = 720;
        s.global_datapacks_enabled = true;
        s.global_datapacks_path = "../shared_datapacks".into();
        s.override_mod_loaders = true;
        s.mod_download_loaders = vec!["fabric".into(), "quilt".into()];
        s.override_env = true;
        s.env_vars = vec![("FOO".into(), "bar".into())];
        s.override_native_workarounds = true;
        s.use_native_glfw = true;
        s.custom_glfw_path = "/usr/lib/libglfw.so".into();
        s.write_to_instance(&store, &instance)?;

        let reloaded = InstanceAllSettings::read_from_instance(&instance)?;
        assert_eq!(reloaded.win_width, 1280);
        assert!(reloaded.show_console);
        assert_eq!(reloaded.global_datapacks_path, "../shared_datapacks");
        assert_eq!(reloaded.mod_download_loaders, vec!["fabric", "quilt"]);
        assert_eq!(reloaded.env_vars, vec![("FOO".into(), "bar".into())]);
        assert_eq!(reloaded.custom_glfw_path, "/usr/lib/libglfw.so");

        // Now uncheck overrides and save -> children must reset in instance.cfg while name=SettingsTest stays
        let mut unchecked = reloaded;
        unchecked.override_console = false;
        unchecked.override_env = false;
        unchecked.override_mod_loaders = false;
        unchecked.global_datapacks_enabled = false;
        unchecked.write_to_instance(&store, &instance)?;

        let cfg_text = std::fs::read_to_string(instance.path.join("instance.cfg"))?;
        assert!(cfg_text.lines().any(|l| l == "name=SettingsTest"));
        assert!(!cfg_text.lines().any(|l| l.starts_with("ShowConsole=")));
        assert!(!cfg_text.lines().any(|l| l.starts_with("Env=")));
        assert!(!cfg_text.lines().any(|l| l.starts_with("ModDownloadLoaders=")));
        assert!(!cfg_text.lines().any(|l| l.starts_with("GlobalDataPacksPath=")));
        Ok(())
    }

    #[test]
    fn defaults_and_unset_ini_use_prism_default_window_size() {
        let expected = (854, 480);
        let defaults = InstanceAllSettings::default();
        assert_eq!((defaults.win_width, defaults.win_height), expected);

        let unset = InstanceAllSettings::from_ini(&Ini::new("[General]\nname=Unset\n"), None);
        assert_eq!((unset.win_width, unset.win_height), expected);

        let explicit_854 = InstanceAllSettings::from_ini(
            &Ini::new("[General]\nOverrideWindow=true\nMinecraftWinWidth=854\nMinecraftWinHeight=480\n"),
            None,
        );
        assert_eq!((explicit_854.win_width, explicit_854.win_height), (854, 480));

        let fallback_injected = InstanceAllSettings::from_ini_with_default_window(
            &Ini::new("[General]\nname=HeadlessCheck\n"),
            None,
            (1920, 1200),
        );
        assert_eq!((fallback_injected.win_width, fallback_injected.win_height), (1920, 1200));
    }
}
