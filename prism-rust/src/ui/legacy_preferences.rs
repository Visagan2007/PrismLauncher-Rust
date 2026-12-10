use std::{collections::BTreeMap, path::Path};

use anyhow::Result;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::instances::{config_overrides::parse_env_json, ini};

use super::preferences::{DEFAULT_LANGUAGE, format_update_interval_hours};

pub(super) fn import(root: &Path, native: &mut Map<String, Value>) -> Result<bool> {
    let launcher = ini::read_launcher_config(root)?;
    if let Some(launcher) = &launcher {
        let values = launcher.general_values();
        if !values.is_empty() {
            import_launcher(native, &values);
        }
    }
    let updater = match ini::read_optional(&root.join("prismlauncher_update.cfg")) {
        Ok(contents) => contents.map(|source| ini::Ini::new(&source)),
        Err(error) => {
            log::warn!("Unable to read legacy updater settings: {error:#}");
            None
        }
    };
    if let Some(updater) = &updater {
        let values = updater.general_values();
        insert(
            native,
            "check_updates",
            &[],
            values.get("auto_check").and_then(|raw| boolean(raw)),
        );
        if !native.contains_key("update_interval")
            && !native.contains_key("update_interval_hours")
            && let Some(hours) = values
                .get("update_interval")
                .and_then(|raw| raw.parse::<u32>().ok())
                .map(|seconds| (seconds / 3600).clamp(1, 168))
        {
            insert(
                native,
                "update_interval_hours",
                &["update_interval"],
                Some(hours),
            );
            insert(
                native,
                "update_interval",
                &[],
                Some(format_update_interval_hours(hours)),
            );
        }
    }
    Ok(launcher.is_some() || updater.is_some())
}

fn insert<T: Serialize>(
    native: &mut Map<String, Value>,
    key: &str,
    legacy_keys: &[&str],
    value: Option<T>,
) {
    if let Some(value) = value
        && !native.contains_key(key)
        && !legacy_keys.iter().any(|alias| native.contains_key(*alias))
        && let Ok(value) = serde_json::to_value(value)
    {
        native.insert(key.to_owned(), value);
    }
}

fn get<'a>(legacy: &'a BTreeMap<&str, String>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| legacy.get(*key).map(String::as_str))
}

fn boolean(raw: &str) -> Option<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn import_launcher(native: &mut Map<String, Value>, legacy: &BTreeMap<&str, String>) {
    macro_rules! fields {
        ($convert:expr; $($name:ident: $($key:literal)|+),+ $(,)?) => {
            $(
                let keys = &[$($key),+];
                insert(native, stringify!($name), keys, get(legacy, keys).and_then($convert));
            )+
        };
    }

    fields!(Some;
        last_instance: "SelectedInstance",
        last_new_instance_group: "LastUsedGroupForNewInstance",
        last_used_inst_dir: "LastUsedInstDirForNewInstance",
        instances_folder: "InstanceDir",
        template_folder: "TemplateDir",
        ftb_app_instances_path: "FTBAppInstancesPath",
        mods_folder: "CentralModsDir" | "ModsDir",
        icons_folder: "IconsDir",
        auto_java_folder: "JavaDir",
        skins_folder: "SkinsDir",
        downloads_folder: "DownloadsDir",
        console_font: "ConsoleFont",
        theme_name: "ApplicationTheme",
        icon_theme: "IconTheme",
        java: "JavaPath",
        last_hostname: "LastHostname",
        jvm_args: "JvmArgs",
        glfw_path: "CustomGLFWPath",
        openal_path: "CustomOpenALPath",
        sdl_path: "CustomSDLPath",
        pre_load_cmd: "PreLoadCommand" | "PreLoadCmd",
        pre_launch_cmd: "PreLaunchCommand" | "PreLaunchCmd",
        wrapper_cmd: "WrapperCommand",
        post_exit_cmd: "PostExitCommand" | "PostExitCmd",
        last_offline_player_name: "LastOfflinePlayerName",
        metadata_server_url: "MetaURLOverride",
        assets_server_url: "ResourceURLOverride" | "ResourceURL",
        legacy_fml_libs_url: "LegacyFMLLibsURLOverride",
        user_agent: "UserAgentOverride",
        flame_key_override: "FlameKeyOverride" | "CFKeyOverride",
        modrinth_token: "ModrinthToken",
        technic_client_id: "TechnicClientID",
        msa_client_id_override: "MSAClientIDOverride",
        proxy_type: "ProxyType",
        proxy_addr: "ProxyAddr" | "ProxyHostName",
        proxy_user: "ProxyUser" | "ProxyUsername",
        proxy_pass: "ProxyPass" | "ProxyPassword",
        text_editor_path: "JsonEditor",
        jprofiler_path: "JProfilerPath",
        visualvm_path: "JVisualVMPath",
    );

    fields!(boolean;
        show_menu_bar: "MenuBarInsteadOfToolBar",
        lock_toolbars: "ToolbarsLocked",
        detach_dialogs: "DetachDialogs",
        edit_instance_on_double_click: "EditInstanceOnDoubleClick",
        downloads_dir_watch_recursive: "DownloadsDirWatchRecursive",
        downloads_dir_move: "MoveModsFromDownloadsDir",
        console_overflow_stop: "ConsoleOverflowStop",
        use_system_locale: "UseSystemLocale",
        start_maximized: "LaunchMaximized" | "MCWindowMaximize",
        hide_launcher_on_launch: "CloseAfterLaunch",
        quit_launcher_on_close: "QuitAfterGameStop",
        show_console_on_launch: "ShowConsole",
        show_console_on_crash: "ShowConsoleOnError",
        hide_console_on_quit: "AutoCloseConsole",
        show_time_spent: "ShowGameTime",
        record_time_spent: "RecordGameTime",
        show_total_time: "ShowGlobalGameTime",
        durations_in_hours: "ShowGameTimeWithoutDays",
        online_fixes: "OnlineFixes",
        use_native_glfw: "UseNativeGLFW",
        use_native_openal: "UseNativeOpenAL",
        use_native_sdl: "UseNativeSDL",
        enable_feral_gamemode: "EnableFeralGamemode",
        enable_mangohud: "EnableMangoHud",
        use_discrete_gpu: "UseDiscreteGpu",
        use_zink: "UseZink",
        skip_java_checks: "IgnoreJavaCompatibility",
        skip_java_wizard: "IgnoreJavaWizard",
        autodetect_java: "AutomaticJavaSwitch",
        autodownload_java: "AutomaticJavaDownload",
        asked_about_automatic_java: "UserAskedAboutAutomaticJavaDownload",
        warn_low_memory: "LowMemWarning",
        mod_metadata_disabled: "ModMetadataDisabled",
        mod_dependencies_disabled: "ModDependenciesDisabled",
        override_mod_download_loaders: "OverrideModDownloadLoaders",
        show_mod_incompat: "ShowModIncompat",
        skip_modpack_update_prompt: "SkipModpackUpdatePrompt",
        download_game_files: "DownloadGameFilesDuringInstanceCreation",
        fallback_mr_blocked_mods: "FallbackMRBlockedMods",
    );

    fields!(|raw: &str| raw.parse::<u32>().ok();
        console_font_size: "ConsoleFontSize",
        console_max_lines: "ConsoleMaxLines",
        concurrent_tasks: "NumberOfConcurrentTasks",
        concurrent_downloads: "NumberOfConcurrentDownloads",
        network_retry_limit: "NetworkRetryLimit",
        request_timeout_secs: "RequestTimeout",
        min_mb: "MinMemAlloc" | "MinMemoryAlloc",
        max_mb: "MaxMemAlloc" | "MaxMemoryAlloc",
        permgen_mb: "PermGen",
    );
    fields!(|raw: &str| raw.parse::<u16>().ok();
        proxy_port: "ProxyPort",
        jprofiler_port: "JProfilerPort",
    );
    fields!(|raw: &str| serde_json::from_str::<Vec<String>>(raw).ok();
        additional_instance_dirs: "AdditionalInstanceDirs",
        disclosure_filter: "DisclosureFilter",
    );
    fields!(|raw: &str| serde_json::from_str::<BTreeMap<String, String>>(raw).ok();
        pinned_java_paths: "PinnedJavaPaths",
    );
    fields!(|raw: &str| Some(parse_env_json(raw));
        env_vars: "Env",
        world_tools: "WorldTools",
    );
    fields!(|raw| boolean(raw).map(|shown| !shown); hide_status: "StatusBarVisible");
    fields!(|raw| Some(language_name(raw)); language: "Language");
    fields!(|raw| match raw {
        "Name" => Some("By name"),
        "LastLaunch" => Some("By last launched"),
        "Playtime" => Some("By total time played"),
        _ => None,
    }; instance_sorting: "InstSortMode");
    fields!(|raw| match raw {
        "AskEverytime" => Some("Ask what to do"),
        "PhysicalDir" => Some("Always rename the folder"),
        "MetadataOnly" => Some("Never rename the folder"),
        _ => None,
    }; instance_renaming: "InstRenamingMode");
    fields!(|raw: &str| {
        let releases: Vec<String> = serde_json::from_str(raw).ok()?;
        Some(match releases.as_slice() {
            [release] if release == "release" => "Release only",
            [_, _] if releases.iter().any(|kind| kind == "release") && releases.iter().any(|kind| kind == "beta") => "Release and Beta",
            _ => "All (Release, Beta, Alpha)",
        })
    }; mod_update_channel: "ModUpdateReleaseTypes");

    let manual_java = native
        .get("java")
        .and_then(Value::as_str)
        .is_some_and(|path| !path.trim().is_empty());
    insert(native, "autodetect_java", &[], Some(!manual_java));
    insert(native, "autodownload_java", &[], Some(!manual_java));
    insert(native, "use_system_locale", &[], Some(false));
    insert(native, "hide_launcher_on_launch", &[], Some(false));
    insert(native, "jvm_args", &[], Some(""));
    for (field, aliases, default) in [
        ("window_width", ["MinecraftWinWidth", "MCWindowWidth"], 854),
        (
            "window_height",
            ["MinecraftWinHeight", "MCWindowHeight"],
            480,
        ),
    ] {
        let size = get(legacy, &aliases)
            .and_then(|raw| raw.parse::<u32>().ok())
            .filter(|&size| size > 0);
        insert(native, field, &aliases, Some(size.unwrap_or(default)));
    }
    insert(native, "default_window_size_applied", &[], Some(true));

    let command_keys = [
        "PreLoadCommand",
        "PreLoadCmd",
        "PreLaunchCommand",
        "PreLaunchCmd",
        "WrapperCommand",
        "PostExitCommand",
        "PostExitCmd",
    ];
    if command_keys.iter().any(|key| {
        legacy
            .get(key)
            .is_some_and(|command| !command.trim().is_empty())
    }) {
        insert(native, "custom_commands_enabled", &[], Some(true));
    }

    let paste_service = match legacy.get("PastebinType").map(String::as_str) {
        Some("0") => Some(("0x0.st", "https://0x0.st")),
        Some("1") => Some(("hastebin", "https://hst.sh")),
        Some("2") => Some(("paste.gg", "https://paste.gg")),
        Some("3") => Some(("mclo.gs", "https://api.mclo.gs")),
        _ => None,
    };
    if let Some((service, default_base)) = paste_service
        && !native.contains_key("pastebin_service")
    {
        insert(native, "pastebin_service", &[], Some(service));
        let custom_base = legacy
            .get("PastebinCustomAPIBase")
            .filter(|value| !value.trim().is_empty());
        insert(
            native,
            "pastebin_base_url",
            &[],
            Some(custom_base.map_or(default_base, String::as_str)),
        );
    } else if !native.contains_key("pastebin_service") {
        let old_base = legacy.get("PastebinURL").filter(|value| {
            !value.trim().is_empty() && value.trim_end_matches('/') != "https://0x0.st"
        });
        insert(native, "legacy_pastebin_url", &["PastebinURL"], old_base);
    }
}

fn language_name(code: &str) -> &str {
    match code.replace('-', "_").as_str() {
        "" | "en" | "en_US" => DEFAULT_LANGUAGE,
        "af" => "Afrikaans",
        "azb" => "azb",
        "az" => "azərbaycan",
        "en_AU" => "Australian English",
        "en_GB" => "British English",
        "en_CA" => "Canadian English",
        "ca" => "català",
        "ca_VALENCIA" | "ca@valencia" => "català (Valencian)",
        "ceb" => "Cebuano",
        "en_OW" => "Cute Engwish",
        "cy" => "Cymraeg",
        "da" => "dansk",
        "de" => "Deutsch",
        "et" => "eesti",
        "efi" => "efi",
        "es" => "español",
        "es_ES" => "español de España",
        "es_419" => "Español de Latinoamérica",
        "eo" => "Esperanto",
        "eu" => "euskara",
        "fil" => "Filipino",
        "fr" => "français",
        "fr_CA" => "français canadien",
        "fy" => "Frysk",
        "fur" => "furlan",
        "ga" => "Gaeilge",
        "gv" => "Gaelg",
        "gl" => "galego",
        "it" => "Italiano",
        "nl" => "Nederlands",
        "nb" | "nb_NO" => "Norsk bokmål",
        "pl" => "Polski",
        "pt" | "pt_PT" => "Português",
        "pt_BR" => "Português brasileiro",
        "ru" => "Русский",
        "uk" => "Українська",
        "ja" => "日本語",
        "ko" => "한국어",
        "zh_CN" | "zh_Hans" => "简体中文",
        "zh_TW" | "zh_HK" | "zh_Hant" => "繁體中文",
        _ => code,
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use std::fs;

    use crate::instances::Store;
    use crate::ui::preferences::Preferences;

    #[test]
    fn reads_prism_settings_through_the_active_preferences_and_store() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("prismlauncher.cfg");
        let upstream = "\u{feff}[General]\n".to_owned()
            + r#"ConfigVersion=1.3
InstanceDir=Prism Instances
LastUsedGroupForNewInstance=Testing
LastUsedInstDirForNewInstance=External
AdditionalInstanceDirs="[\"External\",\"Another\"]"
ModsDir=legacy-mods
CentralModsDir=central mods
MenuBarInsteadOfToolBar=1
SelectedInstance=Minecraft 1.21
StatusBarVisible=false
ApplicationTheme=dark
IconTheme=pe_light
InstSortMode=LastLaunch
InstRenamingMode=PhysicalDir
ConsoleFont=Consolas
ConsoleMaxLines=4200
ConsoleOverflowStop=false
ShowConsoleOnError=false
AutoCloseConsole=true
JavaPath=C:/Program Files/Java/bin/javaw.exe
PinnedJavaPaths="{\"21\":\"C:/Java 21/bin/javaw.exe\"}"
MaxMemoryAlloc=3072
MinMemoryAlloc=768
MCWindowWidth=854
MCWindowHeight=480
MCWindowMaximize=true
PreLaunchCmd="tool --flag \"keep spaces\""
Env="{\"PRISM_TEST\":\"with=delimiters\"}"
WorldTools="{\"Viewer\":\"tool ${WORLD_PATH}\"}"
Language=fr_CA
UseSystemLocale=false
ProxyType=SOCKS5
ProxyHostName=127.0.0.2
ProxyPort=8123
ProxyUsername=user
ProxyPassword="example=password;fixture"
NumberOfConcurrentDownloads=3
NumberOfConcurrentTasks=4
NetworkRetryLimit=8
RequestTimeout=30
PastebinType=2
PastebinCustomAPIBase=
ModUpdateReleaseTypes="[\"release\",\"beta\"]"
MetaURLOverride=http://example.test/metadata
ResourceURL=http://127.0.0.1:8090/objects
LegacyFMLLibsURLOverride=http://example.test/fml
CFKeyOverride=public-fixture
ModrinthToken=fixture-token
FallbackMRBlockedMods=false
TechnicClientID=demo
[Other]
InstanceDir=ignore-this-section
"#;
        fs::write(&path, upstream.as_bytes())?;
        fs::write(
            root.path().join("prismlauncher_update.cfg"),
            "[General]\nauto_check=false\nupdate_interval=7200\n",
        )?;

        let prefs = Preferences::read(root.path())?;
        let store = Store::new(root.path().to_path_buf())?;
        assert!(store.instances_dir().ends_with("Prism Instances"));
        assert!(prefs.setup_completed);
        assert_eq!(prefs.last_new_instance_group, "Testing");
        assert_eq!(prefs.additional_instance_dirs, ["External", "Another"]);
        assert_eq!(prefs.last_used_inst_dir, "External");
        assert_eq!(prefs.last_instance, "Minecraft 1.21");
        assert_eq!(prefs.mods_folder, "central mods");
        assert!(prefs.show_menu_bar && prefs.hide_status);
        assert_eq!(prefs.theme_name, "dark");
        assert_eq!(prefs.icon_theme, "pe_light");
        assert_eq!(prefs.instance_sorting, "By last launched");
        assert_eq!(prefs.instance_renaming, "Always rename the folder");
        assert_eq!(prefs.console_font, "Consolas");
        assert_eq!(prefs.console_max_lines, 4200);
        assert!(
            !prefs.console_overflow_stop
                && !prefs.show_console_on_crash
                && prefs.hide_console_on_quit
        );
        assert!(prefs.java.ends_with("bin/javaw.exe"));
        assert_eq!(prefs.pinned_java_paths["21"], "C:/Java 21/bin/javaw.exe");
        assert!(!prefs.autodetect_java && !prefs.autodownload_java);
        assert_eq!(prefs.min_mb, Some(768));
        assert_eq!(prefs.max_mb, Some(3072));
        assert!(prefs.default_window_size_applied && prefs.start_maximized);
        assert_eq!((prefs.window_width, prefs.window_height), (854, 480));
        assert!(prefs.custom_commands_enabled);
        assert_eq!(prefs.pre_launch_cmd, "tool --flag \"keep spaces\"");
        assert_eq!(prefs.env_vars[0].1, "with=delimiters");
        assert_eq!(prefs.world_tools[0].0, "Viewer");
        assert_eq!(prefs.language, "français canadien");
        assert!(!prefs.use_system_locale);
        assert_eq!(prefs.proxy_addr, "127.0.0.2");
        assert_eq!(prefs.proxy_user, "user");
        assert_eq!(prefs.proxy_pass, "example=password;fixture");
        assert_eq!(prefs.proxy_port, 8123);
        assert_eq!(prefs.concurrent_tasks, 4);
        assert_eq!(prefs.concurrent_downloads, 3);
        assert_eq!(prefs.network_retry_limit, 8);
        assert_eq!(prefs.request_timeout_secs, 30);
        assert_eq!(prefs.pastebin_service, "paste.gg");
        assert_eq!(prefs.pastebin_base_url, "https://paste.gg");
        assert_eq!(prefs.mod_update_channel, "Release and Beta");
        assert_eq!(prefs.metadata_server_url, "https://example.test/metadata/");
        assert_eq!(prefs.assets_server_url, "http://127.0.0.1:8090/objects/");
        assert_eq!(prefs.legacy_fml_libs_url, "https://example.test/fml/");
        assert_eq!(prefs.flame_key_override, "public-fixture");
        assert_eq!(prefs.modrinth_token, "fixture-token");
        assert!(!prefs.fallback_mr_blocked_mods);
        assert_eq!(prefs.technic_client_id, "demo");
        assert!(!prefs.check_updates);
        assert_eq!(prefs.effective_update_interval_hours(), 2);

        prefs.write(root.path())?;
        assert_eq!(fs::read(&path)?, upstream.as_bytes());
        assert_eq!(
            Preferences::read(root.path())?.last_new_instance_group,
            "Testing"
        );
        Ok(())
    }

    #[test]
    fn falls_back_in_order_and_preserves_explicit_rust_values() -> Result<()> {
        let root = tempfile::tempdir()?;
        let multi = root.path().join("multimc.cfg");
        let poly = root.path().join("polymc.cfg");
        let prism = root.path().join("prismlauncher.cfg");
        fs::write(
            &multi,
            "InstanceDir=multi\nModsDir=mod cache\nMaxMemoryAlloc=bad\nPastebinURL=https://custom.example/paste\n",
        )?;
        assert!(
            Store::new(root.path().to_path_buf())?
                .instances_dir()
                .ends_with("multi")
        );
        let multi_settings = Preferences::read(root.path())?;
        assert_eq!(multi_settings.mods_folder, "mod cache");
        assert_eq!(
            multi_settings.legacy_pastebin_url,
            "https://custom.example/paste"
        );
        assert_eq!(multi_settings.max_mb, Preferences::default().max_mb);
        assert!(!multi_settings.hide_launcher_on_launch && !multi_settings.use_system_locale);
        assert!(multi_settings.jvm_args.is_empty());
        assert_eq!(
            (multi_settings.window_width, multi_settings.window_height),
            (854, 480)
        );

        fs::write(&poly, "[General]\nInstanceDir=poly\n")?;
        assert!(
            Store::new(root.path().to_path_buf())?
                .instances_dir()
                .ends_with("poly")
        );
        fs::write(
            &prism,
            "[General]\nInstanceDir=prism\nConsoleMaxLines=3000\nShowConsole=true\n",
        )?;
        assert!(
            Store::new(root.path().to_path_buf())?
                .instances_dir()
                .ends_with("prism")
        );

        fs::write(
            Preferences::file_path(root.path()),
            r#"{
            "instances_folder": "rust",
            "ConsoleMaxLines": 125,
            "show_console_on_launch": false,
            "hide_instance_toolbar": true,
            "setup_completed": false
        }"#,
        )?;
        let merged = Preferences::read(root.path())?;
        assert_eq!(merged.console_max_lines, 125);
        assert!(!merged.show_console_on_launch);
        assert!(merged.hide_instance_toolbar);
        assert!(!merged.setup_completed);
        assert!(
            Store::new(root.path().to_path_buf())?
                .instances_dir()
                .ends_with("rust")
        );
        Ok(())
    }
}
