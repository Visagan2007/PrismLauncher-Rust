use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

use anyhow::{Context as _, Result, ensure};
use eframe::egui::{
    self, Align, Align2, Color32, Context, FontId, Frame, Id, Layout, Margin, Pos2, pos2,
    Response, RichText, Sense, Stroke, TextureHandle, Ui, Vec2, vec2,
};
use serde::{Deserialize, Serialize};

use crate::archive_input::ArchiveInput;
use crate::auth::{self, Account};
use crate::curseforge::{CurseForgeClient, FlameResolvedFile};
use crate::instances::{Instance, PreparedFlamePack, Store};
#[cfg(target_os = "macos")]
use crate::macos_menu::NativeMenu;
use crate::minecraft::{self, LaunchSettings, Version};
use crate::modrinth;
use crate::shortcut;

mod atl_browser;
mod atl_install;
mod flame_browser;
mod flame_install;
mod ftb_app;
mod ftb_browser;
mod managed_pack;
mod modpack_browser;
mod modpack_install;
mod pack_export;

use atl_browser::{AtlBrowser, AtlBrowserEvent};
use atl_install::AtlReviewEvent;
use flame_browser::{FlameBrowser, FlameBrowserEvent};
use ftb_app::{FtbAppBrowser, FtbAppEvent};
use ftb_browser::{FtbBrowser, FtbBrowserEvent};
use managed_pack::{ManagedPackEditor, ManagedPackEvent};
use modpack_browser::{BrowserEvent, ModpackBrowser};
use modpack_install::{PackInstall, PreparedArchive};
use pack_export::PackExportForm;

const WIKI: &str = "https://prismlauncher.org/wiki/";
const NEWS: &str = "https://prismlauncher.org/news/";
const MAX_LOG_LINES: usize = 2000;
const TOOLBAR_ROW_HEIGHT: f32 = 42.0;
const FOOTER_ROW_HEIGHT: f32 = 22.0;
const ACTION_ROW_HEIGHT: f32 = 24.0;
const LOADERS: [(&str, &str, &str); 2] = [
    ("Fabric Loader", "net.fabricmc.fabric-loader", "fabric"),
    ("Quilt Loader", "org.quiltmc.quilt-loader", "quilt"),
];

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

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
struct Preferences {
    java: String,
    min_mb: Option<u32>,
    max_mb: Option<u32>,
    jvm_args: String,
    active_account: String,
    theme: Theme,
    hide_status: bool,
    show_menu_bar: bool,
    last_instance: String,
    // General
    instance_sorting: String,
    instance_renaming: String,
    check_updates: bool,
    update_interval: String,
    instances_folder: String,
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
    cat_pack: String,
    console_font: String,
    console_font_size: u32,
    cat_opacity: f32,
    cat_scaling: String,
    // Minecraft
    start_maximized: bool,
    window_width: u32,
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
    pre_launch_cmd: String,
    wrapper_cmd: String,
    post_exit_cmd: String,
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
            theme: Theme::Dark,
            hide_status: false,
            show_menu_bar: false,
            last_instance: String::new(),
            instance_sorting: "By name".into(),
            instance_renaming: "Ask what to do".into(),
            check_updates: true,
            update_interval: "Every 24 hours".into(),
            instances_folder: "instances".into(),
            ftb_app_instances_path: None,
            mods_folder: "mods".into(),
            icons_folder: "icons".into(),
            auto_java_folder: "java".into(),
            skins_folder: "skins".into(),
            downloads_folder: std::env::var("USERPROFILE").map(|p| format!("{p}\\Downloads")).unwrap_or_else(|_| "Downloads".into()),
            language: "American English".into(),
            use_system_locale: true,
            theme_name: "Windows 11".into(),
            icon_theme: "Simple (Colored)".into(),
            cat_pack: "Background Cat (from MultiMC)".into(),
            console_font: "Courier New".into(),
            console_font_size: 10,
            cat_opacity: 0.8,
            cat_scaling: "Fit".into(),
            start_maximized: false,
            window_width: 1920,
            window_height: 1200,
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
            pre_launch_cmd: String::new(),
            wrapper_cmd: String::new(),
            post_exit_cmd: String::new(),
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
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist(root.join("prism-rust.json"))?;
        Ok(())
    }

    fn launch_settings(&self) -> LaunchSettings {
        LaunchSettings {
            java: if self.java.trim().is_empty() {
                "java".into()
            } else {
                self.java.trim().into()
            },
            min_mb: self.min_mb.unwrap_or(512),
            max_mb: self.max_mb.unwrap_or(4096),
            jvm_args: self.jvm_args.clone(),
        }
    }
}

enum Event {
    Versions(Result<Vec<Version>>),
    LoaderVersions(String, String, Result<Vec<String>>),
    ModResults(String, Result<Vec<modrinth::Project>>),
    ModInstalled(Result<String>),
    ModpackBrowser(BrowserEvent),
    AtlBrowser(AtlBrowserEvent),
    AtlReview(AtlReviewEvent),
    FlameBrowser(FlameBrowserEvent),
    FtbApp(FtbAppEvent),
    FtbBrowser(FtbBrowserEvent),
    FlameResolved(Result<(PreparedFlamePack, Vec<FlameResolvedFile>)>),
    FlameManualMatches(u64, BTreeMap<u32, PathBuf>),
    ManagedPack(ManagedPackEvent),
    ModpackPrepared(Result<PreparedArchive>),
    ModpackInstalled(Result<Instance>),
    PackExported(Result<()>),
    Log(String),
    Exited(Result<()>),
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
    selected: Option<usize>,
    version: String,
    available: Vec<String>,
    working: bool,
}

#[derive(Default)]
struct ModBrowser {
    visible: bool,
    query: String,
    results: Vec<modrinth::Project>,
    searching: bool,
    installing: bool,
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
    show_icon_picker: bool,
    icon_search: String,

    // Custom tab:
    version: String,
    search: String,
    filter_releases: bool,
    filter_snapshots: bool,
    filter_betas: bool,
    filter_alphas: bool,
    filter_experiments: bool,

    mod_loader: ModLoaderChoice,
    loader_version: String,
    available_loaders: Vec<String>,
    loaders_loading: bool,

    // Import tab:
    archive: Option<ArchiveInput>,
    import_location: String,
    import_error: Option<String>,

    // Platform search:
    platform_search: String,
    modrinth: ModpackBrowser,
    atl: AtlBrowser,
    flame: Option<FlameBrowser>,
    ftb_app: FtbAppBrowser,
    ftb: FtbBrowser,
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
            show_icon_picker: false,
            icon_search: String::new(),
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
            loaders_loading: false,
            archive: None,
            import_location: String::new(),
            import_error: None,
            platform_search: String::new(),
            modrinth: ModpackBrowser::default(),
            atl: AtlBrowser::default(),
            flame: None,
            ftb_app: FtbAppBrowser::default(),
            ftb: FtbBrowser::default(),
        }
    }
}

impl NewForm {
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
    keep_playtime: bool,
    copy_mods: bool,
    copy_saves: bool,
    copy_respacks: bool,
    copy_shaderpacks: bool,
}

enum Dialog {
    New(NewForm),
    Settings(SettingPage),
    Edit(Instance, EditPage, NotesDraft),
    Text(Action, Instance, String, bool, String),
    Copy(CopyForm),
    Delete(Instance),
    About(AboutTab),
    Export(PackExportForm),
}

struct NotesDraft {
    saved: String,
    text: String,
}

impl NotesDraft {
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
#[derive(Clone, Copy, PartialEq)]
enum EditPage {
    Version,
    ManagedPack,
    Log,
    Mods,
    ResourcePacks,
    ShaderPacks,
    Worlds,
    Screenshots,
    Notes,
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

struct Artwork {
    glyphs: HashMap<&'static str, TextureHandle>,
    custom: HashMap<String, TextureHandle>,
}

impl Artwork {
    fn new(ctx: &Context) -> Self {
        const GLYPHS: &[(&str, &[u8])] = &[
            ("new", include_bytes!("../assets/icons/new.svg")),
            (
                "viewfolder",
                include_bytes!("../assets/icons/viewfolder.svg"),
            ),
            ("settings", include_bytes!("../assets/icons/settings.svg")),
            ("help", include_bytes!("../assets/icons/help.svg")),
            ("accounts", include_bytes!("../assets/icons/accounts.svg")),
            ("news", include_bytes!("../assets/icons/news.svg")),
            ("launch", include_bytes!("../assets/icons/launch.svg")),
            ("about", include_bytes!("../assets/icons/about.svg")),
            (
                "instance-settings",
                include_bytes!("../assets/icons/instance-settings.svg"),
            ),
            ("tag", include_bytes!("../assets/icons/tag.svg")),
            ("export", include_bytes!("../assets/icons/export.svg")),
            ("copy", include_bytes!("../assets/icons/copy.svg")),
            ("delete", include_bytes!("../assets/icons/delete.svg")),
            ("log", include_bytes!("../assets/icons/log.svg")),
            ("notes", include_bytes!("../assets/icons/notes.svg")),
            (
                "screenshots",
                include_bytes!("../assets/icons/screenshots.svg"),
            ),
            (
                "resourcepacks",
                include_bytes!("../assets/icons/resourcepacks.svg"),
            ),
            (
                "shaderpacks",
                include_bytes!("../assets/icons/shaderpacks.svg"),
            ),
            (
                "loadermods",
                include_bytes!("../assets/icons/loadermods.svg"),
            ),
            ("worlds", include_bytes!("../assets/icons/worlds.svg")),
            ("java", include_bytes!("../assets/icons/java.svg")),
            (
                "appearance",
                include_bytes!("../assets/icons/appearance.svg"),
            ),
            ("refresh", include_bytes!("../assets/icons/refresh.svg")),
            ("shortcut", include_bytes!("../assets/icons/shortcut.svg")),
            ("checkupdate", include_bytes!("../assets/icons/checkupdate.svg")),
            ("rename", include_bytes!("../assets/icons/rename.svg")),
            ("centralmods", include_bytes!("../assets/icons/centralmods.svg")),
            ("minecraft", include_bytes!("../assets/icons/minecraft.svg")),
            ("default", include_bytes!("../assets/icons/prismlauncher.svg")),
            ("prismlauncher", include_bytes!("../assets/icons/prismlauncher.svg")),
            ("grass", include_bytes!("../assets/icons/grass.svg")),
            ("dirt", include_bytes!("../assets/icons/dirt.svg")),
            ("stone", include_bytes!("../assets/icons/stone.svg")),
            ("planks", include_bytes!("../assets/icons/planks.svg")),
            ("brick", include_bytes!("../assets/icons/brick.svg")),
            ("diamond", include_bytes!("../assets/icons/diamond.svg")),
            ("gold", include_bytes!("../assets/icons/gold.svg")),
            ("iron", include_bytes!("../assets/icons/iron.svg")),
            ("creeper", include_bytes!("../assets/icons/creeper.svg")),
            ("squarecreeper", include_bytes!("../assets/icons/squarecreeper.svg")),
            ("tnt", include_bytes!("../assets/icons/tnt.svg")),
            ("steve", include_bytes!("../assets/icons/steve.svg")),
            ("herobrine", include_bytes!("../assets/icons/herobrine.svg")),
            ("enderpearl", include_bytes!("../assets/icons/enderpearl.svg")),
            ("enderman", include_bytes!("../assets/icons/enderman.svg")),
            ("chicken", include_bytes!("../assets/icons/chicken.svg")),
            ("bee", include_bytes!("../assets/icons/bee.svg")),
            ("bee_legacy", include_bytes!("../assets/icons/bee_legacy.svg")),
            ("fox", include_bytes!("../assets/icons/fox.svg")),
            ("fox_legacy", include_bytes!("../assets/icons/fox_legacy.svg")),
            ("skeleton", include_bytes!("../assets/icons/skeleton.svg")),
            ("meat", include_bytes!("../assets/icons/meat.svg")),
            ("gear", include_bytes!("../assets/icons/gear.svg")),
            ("netherstar", include_bytes!("../assets/icons/netherstar.svg")),
            ("magitech", include_bytes!("../assets/icons/magitech.svg")),
            ("fabricmc", include_bytes!("../assets/icons/fabricmc.svg")),
            ("quiltmc", include_bytes!("../assets/icons/quiltmc.svg")),
            ("neoforged", include_bytes!("../assets/icons/neoforged.svg")),
            ("modrinth", include_bytes!("../assets/icons/modrinth.svg")),
            ("flame", include_bytes!("../assets/icons/flame.svg")),
            ("ftb_logo", include_bytes!("../assets/icons/ftb_logo.svg")),
            ("atlauncher", include_bytes!("../assets/icons/atlauncher.svg")),
            ("technic", include_bytes!("../assets/icons/technic.svg")),
            ("star", include_bytes!("../assets/icons/star.svg")),
            ("cat", include_bytes!("../assets/icons/cat.svg")),
            ("cat_svg", include_bytes!("../assets/icons/cat.svg")),
            ("language", include_bytes!("../assets/icons/language.svg")),
            ("externaltools", include_bytes!("../assets/icons/externaltools.svg")),
            ("proxy", include_bytes!("../assets/icons/proxy.svg")),
        ];
        let mut glyphs: HashMap<&'static str, TextureHandle> = GLYPHS
            .iter()
            .filter_map(|&(name, bytes)| {
                let tree =
                    resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()).ok()?;
                let mut pixmap = resvg::tiny_skia::Pixmap::new(96, 96)?;
                resvg::render(
                    &tree,
                    resvg::tiny_skia::Transform::from_scale(
                        96.0 / tree.size().width(),
                        96.0 / tree.size().height(),
                    ),
                    &mut pixmap.as_mut(),
                );
                let image = egui::ColorImage::from_rgba_premultiplied([96, 96], pixmap.data());
                Some((
                    name,
                    ctx.load_texture(name, image, egui::TextureOptions::LINEAR),
                ))
            })
            .collect();
        if let Ok(img) = image::load_from_memory(include_bytes!("../assets/icons/cat.png")) {
            let rgba = img.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let color_image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
            glyphs.insert("cat", ctx.load_texture("cat", color_image, egui::TextureOptions::NEAREST));
        } else if let Some(tex) = glyphs.get("cat_svg").cloned() {
            glyphs.insert("cat", tex);
        }
        Self {
            glyphs,
            custom: HashMap::new(),
        }
    }

    fn glyph(&self, ui: &mut Ui, name: &str, size: f32) {
        if let Some(icon) = self.glyphs.get(name) {
            ui.image((icon.id(), vec2(size, size)));
        }
    }

    fn instance_icon(&mut self, ui: &mut Ui, root: &Path, key: &str, size: f32) {
        let key = if key == "default" || key.is_empty() {
            "prismlauncher"
        } else {
            key
        };
        if let Some(icon) = self.glyphs.get(key) {
            ui.image((icon.id(), vec2(size, size)));
            return;
        }
        if key != "default"
            && !key.is_empty()
            && !self.custom.contains_key(key)
            && Path::new(key).file_name().and_then(|p| p.to_str()) == Some(key)
        {
            let path = root.join("icons").join(format!("{key}.png"));
            if let Ok(mut reader) = image::ImageReader::open(path) {
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(1024);
                limits.max_image_height = Some(1024);
                reader.limits(limits);
                if let Ok(decoded) = reader.decode() {
                    let rgba = decoded.to_rgba8();
                    let color = egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    );
                    self.custom.insert(
                        key.to_owned(),
                        ui.ctx()
                            .load_texture(key, color, egui::TextureOptions::LINEAR),
                    );
                }
            }
        }
        if let Some(icon) = self.custom.get(key) {
            ui.image((icon.id(), vec2(size, size)));
        } else if let Some(icon) = self.glyphs.get("prismlauncher") {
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
    artwork: Artwork,
    #[cfg(target_os = "macos")]
    native_menu: Option<NativeMenu>,
    instances: Vec<Instance>,
    accounts: Vec<Account>,
    collapsed: HashSet<String>,
    selected: Option<String>,
    preferences: Preferences,
    versions: Vec<Version>,
    versions_loading: bool,
    modpack_install: Option<PackInstall>,
    queued_imports: VecDeque<ArchiveInput>,
    version_error: Option<String>,
    dialog: Option<Dialog>,
    flash: String,
    error: Option<String>,
    log: VecDeque<String>,
    launcher_cancel: Option<Arc<AtomicBool>>,
    selected_editor: Option<String>,
    managed_pack: Option<ManagedPackEditor>,
    loader_picker: LoaderPicker,
    mods: ModBrowser,
    log_instance: Option<String>,
    minecraft_subtab: MinecraftSubTab,
    java_subtab: JavaSubTab,
    selected_account_idx: Option<usize>,
    offline_name_input: String,
    show_offline_account_input: bool,
    java_test_status: Option<String>,
    settings_backup: Option<Preferences>,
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
        Self::configure_styles(ctx);
        let mut launcher = Self {
            preferences: Preferences::default(),
            artwork: Artwork::new(ctx),
            #[cfg(target_os = "macos")]
            native_menu: None,
            instances: Vec::new(),
            accounts: Vec::new(),
            collapsed: HashSet::new(),
            selected: None,
            versions: Vec::new(),
            versions_loading: false,
            modpack_install: None,
            queued_imports: VecDeque::new(),
            version_error: None,
            dialog: None,
            flash: String::new(),
            error: None,
            log: VecDeque::new(),
            launcher_cancel: None,
            selected_editor: None,
            managed_pack: None,
            loader_picker: LoaderPicker::default(),
            mods: ModBrowser::default(),
            log_instance: None,
            minecraft_subtab: MinecraftSubTab::General,
            java_subtab: JavaSubTab::General,
            selected_account_idx: None,
            offline_name_input: String::new(),
            show_offline_account_input: false,
            java_test_status: None,
            settings_backup: None,
            store,
            tx,
            rx,
        };
        match Preferences::read(&launcher.store.root) {
            Ok(preferences) => launcher.preferences = preferences,
            Err(error) => launcher.show_error(error),
        }
        launcher.selected = Some(launcher.preferences.last_instance.clone());
        launcher.reload();
        launcher.load_accounts();
        launcher.apply_theme(ctx);
        launcher
    }

    fn configure_styles(ctx: &Context) {
        ctx.all_styles_mut(|style| {
            let visuals = &mut style.visuals;
            let (chrome, canvas, text, selected, outline) = if visuals.dark_mode {
                (31, 24, 224, Color32::from_rgb(37, 77, 120), 65)
            } else {
                (239, 255, 33, Color32::from_rgb(198, 222, 251), 197)
            };
            visuals.panel_fill = Color32::from_gray(chrome);
            visuals.extreme_bg_color = Color32::from_gray(canvas);
            visuals.widgets.noninteractive.fg_stroke.color = Color32::from_gray(text);
            visuals.widgets.inactive.fg_stroke.color = Color32::from_gray(text);
            visuals.widgets.noninteractive.bg_stroke.color = Color32::from_gray(outline);
            visuals.selection.bg_fill = selected;
            visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_gray(text));
            style.spacing.item_spacing = vec2(7.0, 5.0);
        });
    }

    fn apply_theme(&self, ctx: &Context) {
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
    }

    fn selected_instance(&self) -> Option<&Instance> {
        self.instances
            .iter()
            .find(|instance| Some(&instance.id) == self.selected.as_ref())
    }

    fn select(&mut self, id: String) {
        if self.selected.as_ref() != Some(&id) {
            self.preferences.last_instance.clone_from(&id);
            self.selected = Some(id);
            if self.launcher_cancel.is_none() && self.modpack_install.is_none() && !self.mods.installing {
                self.flash.clear();
            }
            self.save_preferences();
        }
    }

    fn show_error(&mut self, error: anyhow::Error) {
        self.error = Some(format!("{error:#}"));
    }

    fn save_preferences(&mut self) {
        if let Err(error) = self.preferences.write(&self.store.root) {
            self.show_error(error.context("Saving launcher settings"));
        }
    }

    fn reload(&mut self) {
        match self.store.list() {
            Ok(instances) => {
                self.instances = instances;
                if self.selected_instance().is_none() {
                    self.selected = self.instances.first().map(|instance| instance.id.clone());
                }
            }
            Err(error) => self.show_error(error),
        }
    }

    fn load_accounts(&mut self) {
        match auth::accounts(&self.store.root) {
            Ok(accounts) => {
                self.accounts = accounts;
                if !self.preferences.active_account.is_empty()
                    && !self.accounts.iter().any(|account| {
                        account.uuid == self.preferences.active_account
                    })
                {
                    self.preferences.active_account = self
                        .accounts
                        .first()
                        .map(|account| account.uuid.clone())
                        .unwrap_or_default();
                    self.save_preferences();
                }
            }
            Err(error) => self.show_error(error),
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
            let _ = tx.send(Event::Versions(minecraft::versions()));
            ctx.request_repaint();
        });
    }

    fn load_loaders(&mut self, ctx: &Context, loader: ModLoaderChoice, game_version: &str) {
        let Some(uid) = loader.uid() else {
            return;
        };
        if let Some(Dialog::New(ref mut form)) = self.dialog {
            form.loaders_loading = true;
            form.available_loaders.clear();
            form.loader_version.clear();
        }
        let (tx, ctx, id, game_ver) = (
            self.tx.clone(),
            ctx.clone(),
            "new_instance".to_string(),
            game_version.to_string(),
        );
        let uid_str = uid.to_string();
        thread::spawn(move || {
            let result = minecraft::loader_versions(&uid_str, &game_ver);
            let _ = tx.send(Event::LoaderVersions(id, uid_str, result));
            ctx.request_repaint();
        });
    }

    fn launch(&mut self, ctx: &Context, instance: Instance) {
        if self.launcher_cancel.is_some() {
            return;
        }
        let Some(account) = self
            .accounts
            .iter()
            .find(|account| account.uuid == self.preferences.active_account)
        else {
            self.settings_backup = Some(self.preferences.clone());
            self.dialog = Some(Dialog::Settings(SettingPage::Accounts));
            self.flash = "Add an offline account to launch Minecraft.".into();
            return;
        };
        let (tx, ctx, root, uuid) = (
            self.tx.clone(),
            ctx.clone(),
            self.store.root.clone(),
            account.uuid.clone(),
        );
        let mut settings = self.preferences.launch_settings();
        match instance.launch_overrides() {
            Ok(overrides) => {
                if let Some(java) = overrides.java {
                    settings.java = java;
                }
                if let Some(args) = overrides.jvm_args {
                    settings.jvm_args = args;
                }
                if let Some(min) = overrides.min_mb {
                    settings.min_mb = min;
                }
                if let Some(max) = overrides.max_mb {
                    settings.max_mb = max;
                }
            }
            Err(error) => {
                self.show_error(error);
                return;
            }
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.launcher_cancel = Some(cancelled.clone());
        self.flash = format!("Preparing {}…", instance.name);
        self.log.clear();
        self.log_instance = Some(instance.id.clone());
        thread::spawn(move || {
            let result = auth::session(&root, &uuid).and_then(|session| {
                minecraft::launch(&root, &instance, &settings, &session, &cancelled, |line| {
                    let _ = tx.send(Event::Log(line));
                    ctx.request_repaint();
                })
            });
            let _ = tx.send(Event::Exited(result));
            ctx.request_repaint();
        });
    }

    fn events(&mut self, ctx: &Context) {
        for _ in 0..300 {
            let Ok(event) = self.rx.try_recv() else {
                return;
            };
            match event {
                Event::Versions(result) => {
                    self.versions_loading = false;
                    match result {
                        Ok(versions) => {
                            if let Some(Dialog::New(ref mut form)) = self.dialog {
                                if form.version.is_empty() {
                                    if let Some(first_release) =
                                        versions.iter().find(|v| v.kind == "release")
                                    {
                                        form.version = first_release.id.clone();
                                        if form.tab == NewInstanceTab::Custom && !form.name_customized {
                                            form.name = first_release.id.clone();
                                        }
                                    }
                                }
                            }
                            self.versions = versions;
                        }
                        Err(error) => self.version_error = Some(format!("{error:#}")),
                    }
                }
                Event::LoaderVersions(id, uid, result) => {
                    if id == "new_instance" {
                        if let Some(Dialog::New(ref mut form)) = self.dialog {
                            form.loaders_loading = false;
                            match result {
                                Ok(versions) => {
                                    form.loader_version =
                                        versions.first().cloned().unwrap_or_default();
                                    form.available_loaders = versions;
                                }
                                Err(error) => self.show_error(error),
                            }
                        }
                    } else if self.selected_editor.as_ref() == Some(&id)
                        && self
                            .loader_picker
                            .selected
                            .is_some_and(|index| LOADERS[index].1 == uid)
                    {
                        self.loader_picker.working = false;
                        match result {
                            Ok(versions) => {
                                self.loader_picker.version =
                                    versions.first().cloned().unwrap_or_default();
                                self.loader_picker.available = versions;
                            }
                            Err(error) => self.show_error(error),
                        }
                    }
                }
                Event::ModResults(id, result) => {
                    if self.selected_editor.as_ref() == Some(&id) {
                        self.mods.searching = false;
                        match result {
                            Ok(items) => self.mods.results = items,
                            Err(error) => self.show_error(error),
                        }
                    }
                }
                Event::ModpackBrowser(event) => {
                    if let Some(Dialog::New(form)) = &mut self.dialog {
                        form.modrinth.receive(event, ctx, &self.tx);
                    }
                }
                Event::FlameBrowser(event) => {
                    if let Some(Dialog::New(form)) = &mut self.dialog
                        && let Some(browser) = &mut form.flame
                    {
                        browser.receive(event, ctx, &self.tx);
                    }
                }
                Event::AtlBrowser(event) => {
                    if let Some(Dialog::New(form)) = &mut self.dialog {
                        form.atl.receive(event, ctx);
                    }
                }
                Event::AtlReview(event) => self.receive_atlauncher_review(event),
                Event::FlameResolved(result) => self.finish_curseforge_resolution(ctx, result),
                Event::FlameManualMatches(id, found) => self.receive_curseforge_matches(id, found),
                Event::FtbApp(event) => {
                    if let Some(Dialog::New(form)) = &mut self.dialog {
                        form.ftb_app.receive(event, ctx);
                    }
                }
                Event::FtbBrowser(event) => {
                    if let Some(Dialog::New(form)) = &mut self.dialog {
                        form.ftb.receive(event, ctx);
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
                Event::ModInstalled(result) => {
                    self.mods.installing = false;
                    match result {
                        Ok(name) => self.flash = format!("Installed {name}."),
                        Err(error) => self.show_error(error),
                    }
                }
                Event::Log(line) => {
                    self.log.push_back(line);
                    if self.log.len() > MAX_LOG_LINES {
                        self.log.pop_front();
                    }
                }
                Event::Exited(result) => {
                    let cancelled = self
                        .launcher_cancel
                        .take()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed));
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

    fn act(&mut self, ctx: &Context, action: Action) {
        match action {
            Action::New => {
                let group = self
                    .selected_instance()
                    .map(|instance| instance.group.clone())
                    .unwrap_or_default();
                let latest_release = self
                    .versions
                    .iter()
                    .find(|v| v.kind == "release")
                    .map(|v| v.id.clone())
                    .unwrap_or_default();
                let initial_name = latest_release.clone();
                self.dialog = Some(Dialog::New(NewForm {
                    group,
                    version: latest_release,
                    name: initial_name,
                    flame: self.curseforge_client().ok().map(FlameBrowser::new),
                    ..Default::default()
                }));
                if self.versions.is_empty() {
                    self.load_versions(ctx);
                }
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
                        let notes = self.store.notes(&instance).unwrap_or_else(|error| {
                            self.show_error(error);
                            String::new()
                        });
                        self.dialog = Some(Dialog::Edit(
                            instance,
                            EditPage::Version,
                            NotesDraft {
                                saved: notes.clone(),
                                text: notes,
                            },
                        ));
                    }
                    Action::Rename => {
                        self.dialog =
                            Some(Dialog::Text(action, instance.clone(), instance.name, true, String::new()));
                    }
                    Action::Group => {
                        self.dialog =
                            Some(Dialog::Text(action, instance.clone(), instance.group, true, String::new()));
                    }
                    Action::Icon => {
                        self.dialog =
                            Some(Dialog::Text(action, instance.clone(), instance.icon, true, String::new()));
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
                for (text, action) in [
                    ("Launch", Action::Launch),
                    ("Kill", Action::Kill),
                    ("Edit...", Action::Edit),
                    ("Rename", Action::Rename),
                    ("Change Icon...", Action::Icon),
                    ("Change Group", Action::Group),
                    ("Folder", Action::Folder),
                    ("Export...", Action::Export),
                    ("Copy...", Action::Copy),
                    ("Delete", Action::Delete),
                    ("Create Shortcut", Action::Shortcut),
                ] {
                    self.action_item(ui, text, action);
                }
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
                            self.apply_theme(ui.ctx());
                            self.save_preferences();
                            ui.close_menu();
                        }
                    }
                });
                let mut shown = !self.preferences.hide_status;
                if ui.checkbox(&mut shown, "Status Bar").changed() {
                    self.preferences.hide_status = !shown;
                    self.save_preferences();
                }
            });
            ui.menu_button("Folders", |ui| self.folder_menu(ui));
            ui.menu_button("Accounts", |ui| self.account_menu(ui));
            ui.menu_button("Help", |ui| self.help_menu(ui));
        });
    }

    fn action_item(&mut self, ui: &mut Ui, label: &str, action: Action) {
        if ui
            .add_enabled(self.enabled(action), egui::Button::new(label))
            .clicked()
        {
            self.act(ui.ctx(), action);
            ui.close_menu();
        }
    }

    fn enabled(&self, action: Action) -> bool {
        if self.dialog.is_some() || self.error.is_some() {
            return false;
        }
        match action {
            Action::New | Action::Settings | Action::Accounts | Action::Restore => true,
            Action::Kill => self.launcher_cancel.is_some(),
            Action::Launch | Action::Delete => {
                self.selected_instance().is_some() && self.launcher_cancel.is_none()
            }
            _ => self.selected_instance().is_some(),
        }
    }

    fn folder_item(&mut self, ui: &mut Ui, icon_key: &str, label: &str) -> Response {
        let width = ui.available_width().max(140.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
        }
        let icon_rect = egui::Rect::from_min_size(
            pos2(rect.left() + 4.0, rect.center().y - 8.0),
            vec2(16.0, 16.0),
        );
        if let Some(tex) = self.artwork.glyphs.get(icon_key) {
            ui.painter().image(
                tex.id(),
                icon_rect,
                egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        let text_color = if resp.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        ui.painter().text(
            pos2(rect.left() + 26.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.0),
            text_color,
        );
        resp
    }

    fn folder_menu(&mut self, ui: &mut Ui) {
        ui.set_min_width(140.0);
        if self.folder_item(ui, "viewfolder", "Launcher Root").clicked() {
            self.open(&self.store.root.clone());
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Instances").clicked() {
            if let Err(error) = open_path(self.store.instances_dir()) {
                self.show_error(error);
            }
            ui.close_menu();
        }
        if self.folder_item(ui, "centralmods", "Central Mods").clicked() {
            self.open_subfolder("mods");
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Skins").clicked() {
            self.open_subfolder("skins");
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Java").clicked() {
            self.open_subfolder("java");
            ui.close_menu();
        }

        if self.folder_item(ui, "viewfolder", "Icon Theme").clicked() {
            self.open_subfolder("iconthemes");
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Widget Themes").clicked() {
            self.open_subfolder("themes");
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Cat Packs").clicked() {
            self.open_subfolder("catpacks");
            ui.close_menu();
        }
        if self.folder_item(ui, "viewfolder", "Instance Icons").clicked() {
            self.open_subfolder("icons");
            ui.close_menu();
        }

        if self.folder_item(ui, "viewfolder", "Logs").clicked() {
            self.open_subfolder("logs");
            ui.close_menu();
        }
    }

    fn account_menu(&mut self, ui: &mut Ui) {
        let mut changed = false;
        for account in &self.accounts {
            if ui
                .radio_value(
                    &mut self.preferences.active_account,
                    account.uuid.clone(),
                    &account.username,
                )
                .changed()
            {
                changed = true;
                ui.close_menu();
            }
        }
        if changed {
            self.save_preferences();
        }
        if !self.accounts.is_empty() {
            ui.separator();
        }
        self.action_item(ui, "Manage Accounts...", Action::Accounts);
    }

    fn help_menu(&mut self, ui: &mut Ui) {
        ui.hyperlink_to("Open Wiki", WIKI);
        ui.hyperlink_to("More News...", NEWS);
        ui.hyperlink_to("Discord", "https://discord.gg/prismlauncher");
        ui.hyperlink_to("GitHub", "https://github.com/PrismLauncher/PrismLauncher");
        ui.separator();
        if ui.button("About Prism Launcher").clicked() {
            self.dialog = Some(Dialog::About(AboutTab::About));
            ui.close_menu();
        }
    }

    fn toolbars(&mut self, ui: &mut Ui) {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), TOOLBAR_ROW_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                if top_button(ui, &self.artwork, "new", "Add Instance").clicked() {
                    self.act(ui.ctx(), Action::New);
                }
                let folders = top_button(ui, &self.artwork, "viewfolder", "Folders ▾");
                toolbar_menu(ui, "toolbar-folders", &folders, |ui| self.folder_menu(ui));
                if top_button(ui, &self.artwork, "settings", "Settings").clicked() {
                    self.act(ui.ctx(), Action::Settings);
                }
                let help = top_button(ui, &self.artwork, "help", "Help ▾");
                toolbar_menu(ui, "toolbar-help", &help, |ui| self.help_menu(ui));
                if top_button(ui, &self.artwork, "checkupdate", "Update").clicked() {
                    self.flash = "You are running the latest version of Prism Launcher (Rust).".into();
                }
                let cat_resp = top_button(ui, &self.artwork, "cat", "");
                if cat_resp.clicked() {
                    self.flash = "Meow! 🐱".into();
                }
                cat_resp.on_hover_text("Meow");

                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), TOOLBAR_ROW_HEIGHT),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let name = self
                            .accounts
                            .iter()
                            .find(|account| account.uuid == self.preferences.active_account)
                            .map(|account| account.username.clone())
                            .unwrap_or_else(|| {
                                if let Some(first) = self.accounts.first() {
                                    first.username.clone()
                                } else {
                                    "No Account".into()
                                }
                            });
                        let label = format!("{name} ▾");
                        let accounts = top_button(ui, &self.artwork, "steve", &label);
                        toolbar_menu(ui, "toolbar-accounts", &accounts, |ui| {
                            self.account_menu(ui)
                        });
                    },
                );
            },
        );
    }

    fn instance_tools(&mut self, ui: &mut Ui) {
        let icon_size = (ui.available_height() - 290.0).clamp(32.0, 64.0);
        egui::ScrollArea::vertical()
            .id_salt("instance_actions")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                if let Some(instance) = self.selected_instance().cloned() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(6.0);
                        let (rect, icon_resp) = ui.allocate_exact_size(vec2(icon_size, icon_size), Sense::click());
                        if icon_resp.hovered() {
                            ui.painter().rect_stroke(rect, 4.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside);
                        }
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .layout(Layout::top_down(Align::Center)),
                        );
                        self.artwork
                            .instance_icon(&mut child, &self.store.root, &instance.icon, icon_size);
                        if icon_resp.clicked() {
                            self.act(ui.ctx(), Action::Icon);
                        }
                        icon_resp.on_hover_text("Click to change icon");

                        if ui
                            .add(
                                egui::Label::new(RichText::new(&instance.name).strong())
                                    .truncate()
                                    .sense(Sense::click()),
                            )
                            .on_hover_text(&instance.name)
                            .double_clicked()
                        {
                            self.act(ui.ctx(), Action::Rename);
                        }
                        ui.label(RichText::new(format!("Minecraft {}", instance.version)).small());
                    });
                } else {
                    ui.add_space(6.0);
                    ui.strong("Instance Actions");
                }
                ui.separator();
                for (key, label, action) in [
                    ("launch", "Launch", Action::Launch),
                    ("delete", "Kill", Action::Kill),
                    ("instance-settings", "Edit...", Action::Edit),
                    ("tag", "Change Group", Action::Group),
                    ("viewfolder", "Folder", Action::Folder),
                    ("export", "Export...", Action::Export),
                    ("copy", "Copy...", Action::Copy),
                    ("delete", "Delete", Action::Delete),
                    ("shortcut", "Create Shortcut", Action::Shortcut),
                ] {
                    if matches!(action, Action::Edit) {
                        ui.separator();
                    }
                    ui.add_enabled_ui(self.enabled(action), |ui| {
                        if text_icon(ui, &self.artwork, key, label).clicked() {
                            self.act(ui.ctx(), action);
                        }
                    });
                }
            });
    }

    fn footer(&self, ui: &mut Ui) {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), FOOTER_ROW_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                if !self.preferences.hide_status {
                    let status_width = (ui.available_width() - 110.0).max(0.0);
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
                                format!("{} — Minecraft {}", instance.name, instance.version)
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
                        ui.hyperlink_to("More News", NEWS);
                        self.artwork.glyph(ui, "news", 16.0);
                    },
                );
            },
        );
    }

    fn instance_grid(&mut self, ui: &mut Ui) {
        let fill = ui.visuals().extreme_bg_color;
        let boundary = ui.visuals().widgets.noninteractive.bg_stroke;
        Frame::new()
            .fill(fill)
            .stroke(boundary)
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                if self.instances.is_empty() {
                    let space = ui.available_size();
                    ui.vertical_centered(|ui| {
                        ui.set_min_size(space);
                        ui.add_space((space.y - 80.0).max(0.0) / 2.0);
                        ui.heading("No instances yet");
                        ui.label("Create a Minecraft instance or import one from a file.");
                        ui.add_space(5.0);
                        if ui.button("Add Instance").clicked() {
                            self.act(ui.ctx(), Action::New);
                        }
                    });
                    return;
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut grouped = BTreeMap::<String, Vec<Instance>>::new();
                        for instance in &self.instances {
                            grouped
                                .entry(instance.group.clone())
                                .or_default()
                                .push(instance.clone());
                        }
                        let tile_width = ui.available_width().min(106.0);
                        let spacing = ui.spacing().item_spacing.x;
                        let columns = ((ui.available_width() + spacing) / (tile_width + spacing))
                            .floor()
                            .max(1.0) as usize;
                        let show_groups = grouped.keys().any(|group| !group.is_empty());
                        for (group, instances) in grouped {
                            let collapsed = self.collapsed.contains(&group);
                            if show_groups {
                                let label = if group.is_empty() {
                                    "Ungrouped"
                                } else {
                                    &group
                                };
                                let state = if collapsed { "▸" } else { "▾" };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(format!("{state}  {label}")).strong(),
                                        )
                                        .frame(false)
                                        .truncate(),
                                    )
                                    .clicked()
                                {
                                    if collapsed {
                                        self.collapsed.remove(&group);
                                    } else {
                                        self.collapsed.insert(group.clone());
                                    }
                                }
                                ui.separator();
                            }
                            if collapsed {
                                continue;
                            }
                            for row in instances.chunks(columns) {
                                ui.horizontal(|ui| {
                                    for instance in row {
                                        self.instance_tile(ui, instance, tile_width);
                                    }
                                });
                            }
                            ui.add_space(6.0);
                        }
                    });
            });
    }

    fn instance_tile(&mut self, ui: &mut Ui, instance: &Instance, tile_width: f32) {
        let (_, rect) = ui.allocate_space(vec2(tile_width, 84.0));
        let id = Id::new(("instance_tile", &instance.id));
        let response = ui.interact(rect, id, Sense::click());
        let selected = self.selected.as_ref() == Some(&instance.id);
        if selected || response.hovered() {
            let color = if selected {
                ui.visuals().selection.bg_fill
            } else {
                ui.visuals().widgets.hovered.bg_fill
            };
            ui.painter().rect_filled(rect, 4.0, color);
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect,
                4.0,
                ui.visuals().selection.stroke,
                egui::StrokeKind::Inside,
            );
        }
        // Drawing the tile contents must not advance the grid cursor a second time.
        let mut content = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(&instance.id)
                .max_rect(rect.shrink(4.0))
                .layout(Layout::top_down(Align::Center)),
        );
        content.set_clip_rect(ui.clip_rect().intersect(rect));
        content.add_space(2.0);
        self.artwork
            .instance_icon(&mut content, &self.store.root, &instance.icon, 48.0);
        content.add(egui::Label::new(&instance.name).truncate());

        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, &instance.name)
        });
        let response =
            response.on_hover_text(format!("{}\nMinecraft {}", instance.name, instance.version));
        let keyboard_launch = response.has_focus()
            && self.dialog.is_none()
            && self.error.is_none()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        if response.clicked() || response.secondary_clicked() || keyboard_launch {
            self.select(instance.id.clone());
        }
        if response.double_clicked() || keyboard_launch {
            self.launch(ui.ctx(), instance.clone());
        }
        response.context_menu(|ui| {
            for (label, action) in [
                ("Launch", Action::Launch),
                ("Kill", Action::Kill),
                ("Edit...", Action::Edit),
                ("Rename", Action::Rename),
                ("Change Icon...", Action::Icon),
                ("Change Group", Action::Group),
                ("Folder", Action::Folder),
                ("Copy...", Action::Copy),
                ("Export...", Action::Export),
                ("Delete", Action::Delete),
                ("Create Shortcut", Action::Shortcut),
            ] {
                self.action_item(ui, label, action);
            }
        });
    }

    pub fn launch_on_startup(&mut self, ctx: &Context, id: String) {
        if let Some(instance) = self.instances.iter().find(|item| item.id == id).cloned() {
            self.select(instance.id.clone());
            self.launch(ctx, instance);
        } else {
            self.show_error(anyhow::anyhow!(
                "Instance {id} was not found in this launcher data directory."
            ));
        }
    }

    pub(crate) fn queue_imports(&mut self, imports: Vec<ArchiveInput>) {
        self.queued_imports.extend(imports);
    }

    fn handle_archive_input(&mut self, ctx: &Context) {
        if self.modpack_install.is_none() {
            let dropped = ctx.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
            for path in dropped.into_iter().filter_map(|file| file.path) {
                let mut signature = [0_u8; 4];
                if path.extension().is_some_and(|extension| {
                    extension.eq_ignore_ascii_case("zip") || extension.eq_ignore_ascii_case("mrpack")
                }) || fs::File::open(&path).and_then(|mut file| file.read_exact(&mut signature)).is_ok()
                    && signature == [0x50, 0x4b, 0x03, 0x04] && path.extension().is_none_or(|ext| !ext.eq_ignore_ascii_case("jar"))
                {
                    self.queued_imports.push_back(ArchiveInput::Local(path));
                }
            }
        }
        if self.dialog.is_some() || self.modpack_install.is_some() || self.error.is_some() {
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
        let blocked = self.dialog.is_some() || self.error.is_some();
        menu.set_instance_actions(
            !blocked && self.selected_instance().is_some(),
            self.enabled(Action::Launch),
            self.enabled(Action::Kill),
        );
        for id in menu.events() {
            if id == "close" {
                if !self.request_close_dialog() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                continue;
            }
            if self.dialog.is_some() || self.error.is_some() {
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
                "icons" | "logs" => {
                    self.open_subfolder(&id);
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
        if ctx.input(|input| input.viewport().close_requested()) && self.request_close_dialog() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F10)) {
            self.preferences.show_menu_bar = !self.preferences.show_menu_bar;
            let _ = self.preferences.write(&self.store.root);
        }
        if self.dialog.is_some()
            || self.modpack_install.is_some()
            || self.error.is_some()
            || ctx.memory(|memory| memory.any_popup_open())
        {
            return;
        }
        let keys = [
            (egui::Modifiers::COMMAND, egui::Key::N, Action::New),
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
    }

    fn request_close_dialog(&mut self) -> bool {
        if self.error.take().is_some() {
            return true;
        }
        if let Some(job) = &self.modpack_install {
            if job.request_close() {
                self.modpack_install = None;
            }
            return true;
        }
        match &self.dialog {
            Some(Dialog::Export(form)) if form.cancel_if_working() => true,
            Some(Dialog::Edit(_, _, notes)) if notes.dirty() => true,
            Some(_) => {
                self.dialog = None;
                true
            }
            None => false,
        }
    }

    fn show_dialog(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let (label, id, wide) = match &dialog {
            Dialog::New(_) => ("New Instance".into(), "new-instance", true),
            Dialog::Settings(_) => ("Settings - Prism Launcher (Rust)".into(), "settings", true),
            Dialog::Edit(instance, _, _) => (
                format!("Edit Instance – {}", instance.name),
                "edit-instance",
                true,
            ),
            Dialog::Text(action, _, _, _, _) => (
                match action {
                    Action::Rename => "Rename Instance",
                    Action::Group => "Change Group",
                    Action::Icon => "Pick Icon",
                    _ => "Instance",
                }
                .into(),
                "instance-text",
                matches!(action, Action::Icon),
            ),
            Dialog::Copy(_) => ("Copy Instance".into(), "copy-instance", true),
            Dialog::Delete(_) => ("Delete Instance".into(), "delete-instance", false),
            Dialog::About(_) => ("About Prism Launcher (Rust)".into(), "about", false),
            Dialog::Export(_) => ("Export Instance".into(), "export-instance", true),
        };
        let available = ctx.screen_rect().size();
        let target_max_width = match &dialog {
            Dialog::New(_) => 840.0,
            Dialog::Settings(_) => 820.0,
            Dialog::Edit(_, _, _) => 780.0,
            _ if wide => 560.0,
            _ => 360.0,
        };
        let target_body_height = match &dialog {
            Dialog::New(_) => 520.0,
            Dialog::Settings(_) => 530.0,
            Dialog::Edit(_, _, _) => 500.0,
            Dialog::Export(_) => 420.0,
            _ => (available.y - 140.0).max(100.0),
        };
        let width = (available.x - 56.0).clamp(100.0, target_max_width);
        let body_height = target_body_height.min((available.y - 140.0).max(100.0));

        // Dark modal backdrop scrim covering the full screen
        ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, Id::new("modal_scrim_layer")))
            .rect_filled(ctx.screen_rect(), 0.0, Color32::from_black_alpha(200));

        let modal_frame = egui::Frame::new()
            .fill(Color32::from_rgb(30, 30, 30))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(55, 55, 55)))
            .corner_radius(8)
            .inner_margin(Margin { left: 16, right: 16, top: 10, bottom: 14 });
        let modal_area = egui::Modal::default_area(Id::new(id))
            .constrain(true);
        let modal = egui::Modal::new(Id::new(id))
            .area(modal_area)
            .backdrop_color(Color32::from_black_alpha(200))
            .frame(modal_frame)
            .show(ctx, |ui| {
            ui.set_width(width);
            ui.set_max_height((available.y - 40.0).max(100.0));
            let mut close_clicked = false;
            ui.horizontal(|ui| {
                ui.set_height(26.0);
                if matches!(dialog, Dialog::New(_)) {
                    self.artwork.glyph(ui, "new", 16.0);
                    ui.add_space(4.0);
                } else if matches!(dialog, Dialog::Settings(_)) {
                    self.artwork.glyph(ui, "prismlauncher", 16.0);
                    ui.add_space(4.0);
                } else if matches!(dialog, Dialog::Edit(_, _, _)) {
                    self.artwork.glyph(ui, "rename", 16.0);
                    ui.add_space(4.0);
                }
                ui.label(RichText::new(&label).size(13.5).strong());

                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 26.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 22.0), Sense::click());
                        if resp.hovered() {
                            ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(196, 43, 28));
                        }
                        let text_color = if resp.hovered() {
                            Color32::WHITE
                        } else {
                            Color32::from_rgb(200, 200, 200)
                        };
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            "✕",
                            FontId::proportional(12.0),
                            text_color,
                        );
                        if resp.clicked() {
                            close_clicked = true;
                        }
                        resp.on_hover_text("Close");
                    },
                );
            });
            ui.separator();
            ui.add_space(4.0);

            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close_clicked = true;
            }

            if close_clicked {
                if let Dialog::Export(form) = &dialog
                    && form.cancel_if_working()
                {
                    return true;
                }
                if matches!(dialog, Dialog::Settings(_)) {
                    if let Some(backup) = self.settings_backup.take() {
                        self.preferences = backup;
                    }
                }
                return false;
            }
            match &mut dialog {
                Dialog::New(form) => self.new_instance(ui, form, body_height),
                Dialog::Export(form) => self.pack_export_dialog(ui, form, body_height),
                Dialog::Settings(page) => {
                    self.settings(ui, page, body_height);
                    let mut close_dialog = false;
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add_sized([75.0, 24.0], egui::Button::new("Help")).clicked() {
                                let _ = ui.ctx().open_url(egui::OpenUrl::same_tab(WIKI));
                            }
                            if ui.add_sized([75.0, 24.0], egui::Button::new("Cancel")).clicked() {
                                if let Some(backup) = self.settings_backup.take() {
                                    self.preferences = backup;
                                }
                                close_dialog = true;
                            }
                            if ui.add_sized([75.0, 24.0], egui::Button::new("OK")).clicked() {
                                self.save_preferences();
                                self.settings_backup = None;
                                close_dialog = true;
                            }
                        });
                    });
                    !close_dialog
                }
                Dialog::Edit(instance, page, notes) => {
                    self.edit(ui, instance, page, notes, body_height);
                    if notes.dirty() {
                        ui.label("Unsaved notes");
                        let (save, discard) = dialog_buttons(ui, |ui| {
                            (
                                ui.button("Save & Close").clicked(),
                                ui.button("Discard Changes").clicked(),
                            )
                        });
                        !discard && (!save || !self.save_notes(instance, notes))
                    } else {
                        !dialog_buttons(ui, |ui| ui.button("Close").clicked())
                    }
                }
                Dialog::Text(action, instance, value, focus, search) => {
                    if matches!(action, Action::Icon) {
                        ui.horizontal(|ui| {
                            ui.label("Category:");
                            ui.label(RichText::new("Default Icons").strong());
                            ui.add_space(20.0);
                            ui.add(
                                egui::TextEdit::singleline(search)
                                    .hint_text("Search Icons...")
                                    .desired_width(180.0),
                            );
                        });
                        ui.separator();
                        let search_lower = search.to_lowercase();
                        egui::ScrollArea::vertical()
                            .max_height(260.0)
                            .show(ui, |ui| {
                                let filtered: Vec<&str> = SELECTABLE_ICONS
                                    .iter()
                                    .copied()
                                    .filter(|&k| search_lower.is_empty() || k.contains(&search_lower))
                                    .collect();
                                let cell_width = 72.0;
                                let cols = ((ui.available_width() + 6.0) / (cell_width + 6.0))
                                    .floor()
                                    .max(1.0) as usize;
                                for chunk in filtered.chunks(cols) {
                                    ui.horizontal(|ui| {
                                        for &key in chunk {
                                            let is_selected = value == key;
                                            let (rect, resp) = ui.allocate_exact_size(
                                                vec2(cell_width, 70.0),
                                                Sense::click(),
                                            );
                                            if is_selected || resp.hovered() {
                                                let fill = if is_selected {
                                                    ui.visuals().selection.bg_fill
                                                } else {
                                                    ui.visuals().widgets.hovered.bg_fill
                                                };
                                                ui.painter().rect_filled(rect, 4.0, fill);
                                            }
                                            let mut child = ui.new_child(
                                                egui::UiBuilder::new()
                                                    .id_salt(key)
                                                    .max_rect(rect)
                                                    .layout(Layout::top_down(Align::Center)),
                                            );
                                            child.add_space(4.0);
                                            self.artwork.instance_icon(&mut child, &self.store.root, key, 38.0);
                                            child.add(
                                                egui::Label::new(RichText::new(key).small())
                                                    .truncate(),
                                            );
                                            if resp.clicked() {
                                                *value = key.to_string();
                                            }
                                        }
                                    });
                                }
                            });
                        let (ok, cancel) = dialog_buttons(ui, |ui| {
                            (ui.button("OK").clicked(), ui.button("Cancel").clicked())
                        });
                        !cancel && (!ok || !self.apply_text(*action, instance, value))
                    } else {
                        let prompt = match action {
                            Action::Group => "Group",
                            _ => "Name",
                        };
                        ui.label(prompt);
                        let edit = ui.add(
                            egui::TextEdit::singleline(value)
                                .desired_width(ui.available_width())
                                .char_limit(128),
                        );
                        if *focus && !ui.is_sizing_pass() {
                            edit.request_focus();
                            *focus = false;
                        }
                        let enter = pressed_enter(ui, &edit);
                        let (ok, cancel) = dialog_buttons(ui, |ui| {
                            (ui.button("OK").clicked(), ui.button("Cancel").clicked())
                        });
                        !cancel && (!(ok || enter) || !self.apply_text(*action, instance, value))
                    }
                }
                Dialog::Copy(form) => {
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
                                    .layout(Layout::top_down(Align::Center)),
                            );
                            self.artwork
                                .instance_icon(&mut child, &self.store.root, &form.icon, 56.0);
                            if icon_resp.clicked() {
                                let idx = SELECTABLE_ICONS.iter().position(|&x| x == form.icon).unwrap_or(0);
                                form.icon = SELECTABLE_ICONS[(idx + 1) % SELECTABLE_ICONS.len()].to_string();
                            }
                            icon_resp.on_hover_text("Click to cycle instance icon");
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
                        return false;
                    }
                    if !(ok || (ready && enter)) {
                        return true;
                    }
                    match self.store.copy(&form.instance, &form.name) {
                        Ok(new_instance) => {
                            if !form.group.trim().is_empty() && form.group != form.instance.group {
                                let _ = self.store.set_group(&new_instance, &form.group);
                            }
                            if !form.icon.trim().is_empty() && form.icon != form.instance.icon {
                                let _ = self.store.set_icon(&new_instance, &form.icon);
                            }
                            self.reload();
                            self.select(new_instance.id);
                            self.flash = format!("Copied to {}.", new_instance.name);
                            false
                        }
                        Err(err) => {
                            self.show_error(err);
                            true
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
                                self.reload();
                                return false;
                            }
                            Err(error) => self.show_error(error),
                        }
                    }
                    !cancel
                }
                Dialog::About(tab) => {
                    ui.horizontal(|ui| {
                        self.artwork
                            .instance_icon(ui, &self.store.root, "prismlauncher", 64.0);
                        ui.vertical(|ui| {
                            ui.heading("Prism Launcher");
                            ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                        });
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
        });
        if self.dialog.is_none() && modal.inner {
            self.dialog = Some(dialog);
            if self.error.is_none() && dialog_escape(ctx, &modal) {
                self.request_close_dialog();
            }
        }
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

    fn new_instance(&mut self, ui: &mut Ui, form: &mut NewForm, body_height: f32) -> bool {
        let mut enter = false;
        if form.show_icon_picker {
            dialog_body(ui, body_height, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Category:");
                    ui.label(RichText::new("Default Icons").strong());
                    ui.add_space(20.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut form.icon_search)
                            .hint_text("Search Icons...")
                            .desired_width(180.0),
                    );
                });
                ui.separator();
                let search_lower = form.icon_search.to_lowercase();
                egui::ScrollArea::vertical()
                    .max_height(body_height - 60.0)
                    .show(ui, |ui| {
                        let filtered: Vec<&str> = SELECTABLE_ICONS
                            .iter()
                            .copied()
                            .filter(|&k| search_lower.is_empty() || k.contains(&search_lower))
                            .collect();
                        let cell_width = 72.0;
                        let cols = ((ui.available_width() + 6.0) / (cell_width + 6.0))
                            .floor()
                            .max(1.0) as usize;
                        for chunk in filtered.chunks(cols) {
                            ui.horizontal(|ui| {
                                for &key in chunk {
                                    let is_selected = form.icon == key;
                                    let (rect, resp) = ui.allocate_exact_size(
                                        vec2(cell_width, 70.0),
                                        Sense::click(),
                                    );
                                    if is_selected || resp.hovered() {
                                        let fill = if is_selected {
                                            ui.visuals().selection.bg_fill
                                        } else {
                                            ui.visuals().widgets.hovered.bg_fill
                                        };
                                        ui.painter().rect_filled(rect, 4.0, fill);
                                    }
                                    let mut child = ui.new_child(
                                        egui::UiBuilder::new()
                                            .max_rect(rect)
                                            .layout(Layout::top_down(Align::Center)),
                                    );
                                    self.artwork.instance_icon(&mut child, &self.store.root, key, 44.0);
                                    child.add(egui::Label::new(key).truncate());
                                    if resp.clicked() {
                                        form.icon = key.to_string();
                                        form.icon_customized = true;
                                        form.show_icon_picker = false;
                                    }
                                }
                            });
                        }
                    });
            });
            let cancel = dialog_buttons(ui, |ui| ui.button("Cancel").clicked());
            if cancel {
                form.show_icon_picker = false;
            }
            return true;
        }

        // Top Section (Image 4 & Image 3): Large icon button + Name + Group + Location
        ui.horizontal(|ui| {
            let (rect, icon_resp) = ui.allocate_exact_size(vec2(72.0, 72.0), Sense::click());
            let bg = if icon_resp.hovered() {
                Color32::from_rgb(50, 50, 50)
            } else {
                Color32::from_rgb(32, 32, 32)
            };
            ui.painter().rect_filled(rect, 8.0, bg);
            ui.painter().rect_stroke(
                rect,
                8.0,
                Stroke::new(1.0_f32, Color32::from_rgb(60, 60, 60)),
                egui::StrokeKind::Inside,
            );
            let mut icon_child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Center)),
            );
            self.artwork
                .instance_icon(&mut icon_child, &self.store.root, &form.icon, 56.0);
            if icon_resp.clicked() {
                form.show_icon_picker = true;
            }
            icon_resp.on_hover_text("Click to choose icon");

            ui.add_space(8.0);
            ui.vertical(|ui| {
                let input_width = ui.available_width() - 8.0;
                // Name row
                ui.horizontal(|ui| {
                    ui.add_sized([55.0, 22.0], egui::Label::new("Name:"));
                    let name_edit = ui.add(
                        egui::TextEdit::singleline(&mut form.name)
                            .desired_width(input_width - 65.0)
                            .char_limit(128),
                    );
                    if name_edit.changed() {
                        form.name_customized = true;
                    }
                    if form.focus_name && !ui.is_sizing_pass() {
                        name_edit.request_focus();
                        form.focus_name = false;
                    }
                    enter |= pressed_enter(ui, &name_edit);
                });
                ui.add_space(3.0);
                // Group row
                ui.horizontal(|ui| {
                    ui.add_sized([55.0, 22.0], egui::Label::new("Group:"));
                    let group_text = if form.group.is_empty() {
                        "No group"
                    } else {
                        &form.group
                    };
                    egui::ComboBox::from_id_salt("new_instance_group")
                        .selected_text(group_text)
                        .width(input_width - 65.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(form.group.is_empty(), "No group").clicked() {
                                form.group.clear();
                            }
                            let groups: HashSet<String> = self
                                .instances
                                .iter()
                                .map(|i| i.group.clone())
                                .filter(|g| !g.is_empty())
                                .collect();
                            for g in groups {
                                if ui.selectable_label(form.group == g, &g).clicked() {
                                    form.group = g;
                                }
                            }
                        });
                });
                ui.add_space(3.0);
                // Location row (Matches Image 3)
                ui.horizontal(|ui| {
                    ui.add_sized([55.0, 18.0], egui::Label::new("Location:"));
                    let loc_str = self.store.instances_dir().to_string_lossy();
                    ui.add(
                        egui::Label::new(
                            RichText::new(&*loc_str)
                                .size(11.5)
                                .color(Color32::from_rgb(150, 150, 150)),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&*loc_str);
                });
            });
        });

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);

        // Body: Fixed Left Sidebar + Right Content Area
        let tab_body_height = (body_height - 125.0).max(250.0);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), tab_body_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                // Left Sidebar Tabs (Fixed 140px, never scrolls)
                ui.vertical(|ui| {
                    ui.set_width(140.0);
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
                        if tab == NewInstanceTab::CurseForge && form.flame.is_none() {
                            continue;
                        }
                        let is_selected = form.tab == tab;
                        let (rect, resp) = ui.allocate_exact_size(vec2(140.0, 32.0), Sense::click());
                        let painter = ui.painter().with_clip_rect(rect);
                        if is_selected {
                            painter.rect_filled(rect, 4.0, Color32::from_rgb(45, 45, 45));
                            let bar_rect = egui::Rect::from_min_size(rect.min, vec2(3.0, rect.height()));
                            painter.rect_filled(bar_rect, 1.5, Color32::from_rgb(0, 120, 212));
                        } else if resp.hovered() {
                            painter.rect_filled(rect, 4.0, Color32::from_rgb(35, 35, 35));
                        }
                        let icon_rect = egui::Rect::from_min_size(
                            pos2(rect.left() + 8.0, rect.center().y - 10.0),
                            vec2(20.0, 20.0),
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
                            Color32::WHITE
                        } else if resp.hovered() {
                            Color32::from_rgb(220, 220, 220)
                        } else {
                            Color32::from_rgb(180, 180, 180)
                        };
                        painter.text(
                            pos2(rect.left() + 36.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            name,
                            FontId::proportional(13.0),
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

                ui.add_space(8.0);
                vertical_separator(ui, tab_body_height);
                ui.add_space(8.0);

                // Right Content Area
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    match form.tab {
                        NewInstanceTab::Custom => {
                            enter |= self.render_custom_tab(ui, form);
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
                        NewInstanceTab::CurseForge => {
                            if let Some(browser) = &mut form.flame {
                                browser.show(ui, &self.tx, &mut form.platform_search, tab_body_height);
                                if !form.name_customized {
                                    form.name = browser.selected_pack()
                                        .map(|(project, _)| project.name.clone())
                                        .unwrap_or_default();
                                }
                            }
                        }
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
                        _ => {
                            self.render_platform_tab(ui, form);
                        }
                    }
                });
            },
        );

        let ready = self.modpack_install.is_none() && match form.tab {
            NewInstanceTab::Custom => !form.name.trim().is_empty() && !form.version.trim().is_empty(),
            NewInstanceTab::Import => form.archive.is_some(),
            NewInstanceTab::Modrinth => form.modrinth.selection().is_some(),
            NewInstanceTab::AtLauncher => form.atl.install_selection().is_some(),
            NewInstanceTab::CurseForge => form.flame.as_ref().and_then(FlameBrowser::selected_pack).is_some(),
            NewInstanceTab::FtbAppImport => form.ftb_app.selection().is_some(),
            NewInstanceTab::Ftb => form.ftb.selection().is_some(),
            _ => false,
        };

        let (help, cancel, ok) = dialog_buttons_3(ui, |ui| {
            let help = ui.button("Help").clicked();
            let cancel = ui.button("Cancel").clicked();
            let ok = ui
                .add_enabled(ready, egui::Button::new("OK"))
                .clicked();
            (help, cancel, ok)
        });

        if help {
            let url = match form.tab {
                NewInstanceTab::Modrinth => "https://prismlauncher.org/wiki/help-pages/Modrinth-platform",
                NewInstanceTab::AtLauncher => "https://prismlauncher.org/wiki/help-pages/ATL-platform",
                NewInstanceTab::CurseForge => "https://prismlauncher.org/wiki/help-pages/Flame-platform",
                NewInstanceTab::FtbAppImport => "https://prismlauncher.org/wiki/help-pages/FTB-import",
                NewInstanceTab::Ftb => "https://prismlauncher.org/wiki/help-pages/FTB-platform",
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

        if form.tab == NewInstanceTab::Import {
            let Some(input) = form.archive.take() else {
                return true;
            };
            let name = form.name.trim().to_owned();
            let group = form.group.clone();
            let icon = form.icon_customized.then(|| form.icon.clone()).unwrap_or_default();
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
            self.start_modrinth_install(
                ui.ctx(), name, form.group.clone(), form.icon.clone(), project, version,
            );
            return false;
        }
        if form.tab == NewInstanceTab::CurseForge {
            let Some((project, version)) = form.flame.as_ref().and_then(FlameBrowser::selected_pack) else {
                return true;
            };
            let name = if form.name.trim().is_empty() {
                project.name.clone()
            } else {
                form.name.trim().to_owned()
            };
            self.start_curseforge_install(
                ui.ctx(), name, form.group.clone(),
                form.icon_customized.then(|| form.icon.clone()).unwrap_or_default(),
                project, version,
            );
            return false;
        }
        if form.tab == NewInstanceTab::AtLauncher {
            let Some((pack, release, source)) = form.atl.install_selection() else { return true };
            let name = if form.name.trim().is_empty() { pack.name.clone() } else { form.name.trim().to_owned() };
            let icon = form.icon_customized.then(|| form.icon.clone()).unwrap_or_default();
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
            let icon = form.icon_customized.then(|| form.icon.clone()).unwrap_or_default();
            self.start_ftb_install(ui.ctx(), name, form.group.clone(), icon, pack.clone(), release.clone());
            return false;
        }
        if form.tab != NewInstanceTab::Custom {
            return true;
        }

        let result = self
            .store
            .create(&form.name, &form.group, &form.version, &form.icon);
        match result {
            Ok(instance) => {
                if let Some(loader_uid) = form.mod_loader.uid() {
                    let loader_ver = if form.loader_version.is_empty() {
                        form.available_loaders.first().cloned().unwrap_or_else(|| "latest".into())
                    } else {
                        form.loader_version.clone()
                    };
                    let _ = self.store.set_loader(&instance, Some((loader_uid, &loader_ver)));
                }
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

    fn render_custom_tab(&mut self, ui: &mut Ui, form: &mut NewForm) -> bool {
        let mut enter = false;
        ui.label(RichText::new("Custom").size(16.0).strong());
        ui.add_space(4.0);

        // Top Section: Minecraft Version Table + Filter
        ui.horizontal_top(|ui| {
            let table_width = (ui.available_width() - 130.0).max(220.0);
            ui.vertical(|ui| {
                ui.set_width(table_width);

                // Table Headers (Image 4: Version | Released | Type)
                ui.horizontal(|ui| {
                    ui.add_sized([table_width * 0.44, 20.0], egui::Label::new(RichText::new("Version").strong()));
                    ui.add_sized([table_width * 0.30, 20.0], egui::Label::new(RichText::new("Released").strong()));
                    ui.add_sized([table_width * 0.22, 20.0], egui::Label::new(RichText::new("Type").strong()));
                });
                ui.separator();

                let visible: Vec<Version> = self.filter_versions(form).into_iter().cloned().collect();
                let latest_release_id = self.versions.iter().find(|v| v.kind == "release").map(|v| v.id.clone());

                if self.versions_loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Loading Minecraft versions…");
                    });
                } else if visible.is_empty() && !self.versions.is_empty() {
                    ui.label("No versions match the active filters.");
                } else if self.versions.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label("Version:");
                        let edit = ui.add(egui::TextEdit::singleline(&mut form.version).hint_text("e.g. 1.21.4"));
                        enter |= pressed_enter(ui, &edit);
                    });
                }

                let mut clicked_version: Option<String> = None;
                let star_tex_id = self.artwork.glyphs.get("star").map(|t| t.id());

                egui::ScrollArea::vertical()
                    .id_salt("custom_versions_table")
                    .max_height(165.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for v in &visible {
                            let is_selected = form.version == v.id;
                            let (rect, resp) = ui.allocate_exact_size(vec2(table_width - 8.0, 22.0), Sense::click());
                            let painter = ui.painter().with_clip_rect(rect);
                            if is_selected {
                                painter.rect_filled(rect, 3.0, Color32::from_rgb(0, 120, 212));
                            } else if resp.hovered() {
                                painter.rect_filled(rect, 3.0, Color32::from_rgb(45, 45, 45));
                            }
                            let text_color = if is_selected {
                                Color32::WHITE
                            } else {
                                Color32::from_rgb(220, 220, 220)
                            };

                            // Column 1: Star (if latest) + Version ID
                            let is_latest = latest_release_id.as_deref() == Some(v.id.as_str());
                            let mut col1_x = rect.left() + 6.0;
                            if is_latest {
                                if let Some(tex_id) = star_tex_id {
                                    let star_rect = egui::Rect::from_min_size(
                                        pos2(col1_x, rect.center().y - 7.0),
                                        vec2(14.0, 14.0),
                                    );
                                    painter.image(
                                        tex_id,
                                        star_rect,
                                        egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                        Color32::WHITE,
                                    );
                                    col1_x += 18.0;
                                }
                            }
                            painter.text(
                                pos2(col1_x, rect.center().y),
                                Align2::LEFT_CENTER,
                                &v.id,
                                FontId::proportional(13.0),
                                text_color,
                            );

                            // Column 2: Released date
                            let date_str = format_date(&v.release_time);
                            painter.text(
                                pos2(rect.left() + table_width * 0.44, rect.center().y),
                                Align2::LEFT_CENTER,
                                date_str,
                                FontId::proportional(12.0),
                                text_color,
                            );

                            // Column 3: Type
                            let type_color = if is_selected {
                                Color32::WHITE
                            } else {
                                Color32::from_rgb(79, 193, 255)
                            };
                            painter.text(
                                pos2(rect.left() + table_width * 0.74, rect.center().y),
                                Align2::LEFT_CENTER,
                                &v.kind,
                                FontId::proportional(12.0),
                                type_color,
                            );

                            if resp.clicked() {
                                clicked_version = Some(v.id.clone());
                            }
                        }
                    });

                if let Some(new_ver) = clicked_version {
                    form.version = new_ver.clone();
                    if !form.name_customized {
                        form.name = new_ver;
                    }
                    if form.mod_loader.uid().is_some() {
                        self.load_loaders(ui.ctx(), form.mod_loader, &form.version);
                    }
                }

                // Search box under version table (Image 4)
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Search");
                    ui.add(
                        egui::TextEdit::singleline(&mut form.search)
                            .desired_width(table_width - 80.0),
                    );
                    if !form.search.is_empty() && ui.small_button("×").clicked() {
                        form.search.clear();
                    }
                });
            });

            ui.add_space(8.0);

            // Filter Panel (Right side)
            ui.vertical(|ui| {
                ui.set_width(115.0);
                ui.group(|ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Filter").strong());
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut form.filter_releases, "Releases");
                    ui.checkbox(&mut form.filter_snapshots, "Snapshots");
                    ui.checkbox(&mut form.filter_betas, "Betas");
                    ui.checkbox(&mut form.filter_alphas, "Alphas");
                    ui.checkbox(&mut form.filter_experiments, "Experiments");
                    ui.add_space(8.0);
                    if ui.button("Refresh").clicked() {
                        self.load_versions(ui.ctx());
                    }
                });
            });
        });

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);

        // Bottom Section: Mod Loader
        ui.horizontal_top(|ui| {
            let details_width = (ui.available_width() - 130.0).max(220.0);
            ui.vertical(|ui| {
                ui.set_width(details_width);
                match form.mod_loader {
                    ModLoaderChoice::None => {
                        let (rect, _) = ui.allocate_exact_size(vec2(details_width, 140.0), Sense::hover());
                        ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(25, 25, 25));
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            "No mod loader is selected.",
                            FontId::proportional(22.0),
                            Color32::from_rgb(240, 240, 240),
                        );
                    }
                    _ => {
                        ui.label(RichText::new(format!("{} Versions for {}", form.mod_loader.name(), form.version)).strong());
                        if form.loaders_loading {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(format!("Loading {} versions…", form.mod_loader.name()));
                            });
                        } else if form.available_loaders.is_empty() {
                            ui.label(format!("No {} versions found for Minecraft {}.", form.mod_loader.name(), form.version));
                        } else {
                            egui::ScrollArea::vertical()
                                .id_salt("loader_versions_scroll")
                                .max_height(115.0)
                                .show(ui, |ui| {
                                    for ver in &form.available_loaders {
                                        let is_selected = form.loader_version == *ver;
                                        if ui.selectable_label(is_selected, ver).clicked() {
                                            form.loader_version = ver.clone();
                                        }
                                    }
                                });
                        }
                    }
                }
            });

            ui.add_space(8.0);

            // Mod Loader Radio Panel (Right side)
            ui.vertical(|ui| {
                ui.set_width(115.0);
                ui.group(|ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Mod Loader").strong());
                    });
                    ui.add_space(4.0);
                    for loader in [
                        ModLoaderChoice::None,
                        ModLoaderChoice::NeoForge,
                        ModLoaderChoice::Forge,
                        ModLoaderChoice::Fabric,
                        ModLoaderChoice::Quilt,
                        ModLoaderChoice::LiteLoader,
                    ] {
                        let prev = form.mod_loader;
                        if ui.radio_value(&mut form.mod_loader, loader, loader.name()).changed() {
                            if form.mod_loader != prev && form.mod_loader.uid().is_some() && !form.version.is_empty() {
                                self.load_loaders(ui.ctx(), form.mod_loader, &form.version);
                            }
                        }
                    }
                    ui.add_space(6.0);
                    if ui.button("Refresh").clicked() && form.mod_loader.uid().is_some() && !form.version.is_empty() {
                        self.load_loaders(ui.ctx(), form.mod_loader, &form.version);
                    }
                });
            });
        });

        enter
    }

    fn filter_versions<'a>(&'a self, form: &NewForm) -> Vec<&'a Version> {
        let search = form.search.trim().to_lowercase();
        self.versions
            .iter()
            .filter(|v| {
                if !search.is_empty() && !v.id.to_lowercase().contains(&search) {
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
            .collect()
    }

    fn render_import_tab(&mut self, ui: &mut Ui, form: &mut NewForm) -> bool {
        ui.label(RichText::new("Import from Zip or Modpack").size(16.0).strong());
        ui.add_space(6.0);
        ui.label("Import a Prism Launcher ZIP, Modrinth modpack, or CurseForge pack.");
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
                        Ok(ArchiveInput::Local(path)) if !path.is_file() => None,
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

    fn render_platform_tab(&mut self, ui: &mut Ui, form: &mut NewForm) {
        let name = match form.tab {
            NewInstanceTab::CurseForge => "CurseForge",
            NewInstanceTab::FtbLegacy => "FTB Legacy",
            NewInstanceTab::Technic => "Technic",
            _ => "Modpack Platform",
        };
        ui.label(RichText::new(name).size(16.0).strong());
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut form.platform_search).hint_text(format!("Search {name} modpacks...")).desired_width(ui.available_width() - 80.0));
            let _ = ui.button("Search");
        });
        ui.add_space(8.0);
        ui.label(format!("Select or search for a modpack from {name}."));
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
                            ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(45, 45, 45));
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
                                1.0,
                                Color32::from_rgb(0, 120, 212),
                            );
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(38, 38, 38));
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
                        let text_color = if is_selected {
                            Color32::WHITE
                        } else if resp.hovered() {
                            Color32::from_rgb(220, 220, 220)
                        } else {
                            Color32::from_rgb(180, 180, 180)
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
                    ui.set_width(ui.available_width());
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
                        if ui.button("Browse").clicked() {
                            if let Some(picked) = rfd::FileDialog::new().pick_folder() {
                                *path = picked.to_string_lossy().into_owned();
                            }
                        }
                        ui.end_row();
                    };
                    folder_row(ui, "Instances:", &mut self.preferences.instances_folder);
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
                        ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(45, 45, 45));
                    }
                    let text_color = if is_selected { Color32::WHITE } else { Color32::from_rgb(220, 220, 220) };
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
                    egui::ComboBox::from_id_salt("app_icons")
                        .selected_text(&self.preferences.icon_theme)
                        .show_ui(ui, |ui| {
                            for opt in &["Simple (Colored)", "Breeze Dark", "Breeze Light", "Flat", "Flat White", "pe_blue", "pe_colored", "pe_dark", "pe_light"] {
                                ui.selectable_value(&mut self.preferences.icon_theme, (*opt).into(), *opt);
                            }
                        });
                    if ui.button("Open Folder").clicked() {
                        self.open_subfolder("iconthemes");
                    }
                    ui.end_row();

                    ui.label("Cat Pack:");
                    egui::ComboBox::from_id_salt("app_catpack")
                        .selected_text(&self.preferences.cat_pack)
                        .show_ui(ui, |ui| {
                            for opt in &["Background Cat (from MultiMC)", "Prism Cat", "None"] {
                                ui.selectable_value(&mut self.preferences.cat_pack, (*opt).into(), *opt);
                            }
                        });
                    if ui.button("Open Folder").clicked() {
                        self.open_subfolder("catpacks");
                    }
                    ui.end_row();
                });
            ui.add_space(6.0);
            if ui.button("Reload All").clicked() {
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
            ui.add_space(6.0);
            ui.label("Cat Opacity");
            ui.add(egui::Slider::new(&mut self.preferences.cat_opacity, 0.0..=1.0).show_value(false));
            ui.horizontal(|ui| {
                ui.label(RichText::new("Transparent").size(11.0).color(Color32::from_rgb(160, 160, 160)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new("Opaque").size(11.0).color(Color32::from_rgb(160, 160, 160)));
                });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Cat Scaling");
                egui::ComboBox::from_id_salt("cat_scaling")
                    .selected_text(&self.preferences.cat_scaling)
                    .show_ui(ui, |ui| {
                        for opt in &["Fit", "Tile", "Center", "Stretch"] {
                            ui.selectable_value(&mut self.preferences.cat_scaling, (*opt).into(), *opt);
                        }
                    });
            });
        });
        ui.add_space(8.0);
        group_box(ui, "Preview", |ui| {
            // Miniature toolbar strip
            ui.horizontal(|ui| {
                for icon in &["new", "star", "viewfolder", "launch", "copy", "export", "delete", "about", "settings", "cat_svg"] {
                    self.artwork.glyph(ui, icon, 16.0);
                    ui.add_space(4.0);
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                // Cat illustration preview
                egui::Frame::new()
                    .fill(Color32::from_rgb(26, 26, 26))
                    .inner_margin(8)
                    .corner_radius(4)
                    .show(ui, |ui| {
                        ui.set_width(90.0);
                        ui.set_height(110.0);
                        ui.vertical_centered(|ui| {
                            self.artwork.glyph(ui, "cat_svg", 80.0);
                        });
                    });
                ui.add_space(6.0);
                // Console box preview
                egui::Frame::new()
                    .fill(Color32::from_rgb(16, 16, 16))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(45, 45, 45)))
                    .inner_margin(8)
                    .corner_radius(4)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("Prism Launcher version: 11.1.1").monospace().color(Color32::from_rgb(179, 136, 255)));
                        ui.add_space(2.0);
                        ui.label(RichText::new("[ERROR] A spooky error!").monospace().color(Color32::from_rgb(255, 83, 112)));
                        ui.label(RichText::new("[INFO] A harmless message...").monospace().color(Color32::from_rgb(230, 230, 230)));
                        ui.label(RichText::new("[WARN] A not so spooky warning.").monospace().color(Color32::from_rgb(255, 203, 107)));
                        ui.label(RichText::new("[DEBUG] A secret debugging message...").monospace().color(Color32::from_rgb(195, 232, 141)));
                        ui.horizontal(|ui| {
                            let (rect, _) = ui.allocate_exact_size(vec2(220.0, 18.0), Sense::hover());
                            ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(255, 83, 112));
                            ui.painter().text(
                                rect.center(),
                                Align2::CENTER_CENTER,
                                "[FATAL] A terrifying fatal error!",
                                FontId::monospace(12.0),
                                Color32::BLACK,
                            );
                        });
                    });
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
                        .color(if selected { Color32::WHITE } else { Color32::from_rgb(180, 180, 180) }),
                )
                .fill(if selected { Color32::from_rgb(50, 50, 50) } else { Color32::from_rgb(32, 32, 32) });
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
                        ui.add(egui::TextEdit::singleline(&mut self.preferences.glfw_path).desired_width(ui.available_width() - 80.0));
                        if ui.button("Browse").clicked() {
                            if let Some(picked) = rfd::FileDialog::new().pick_file() {
                                self.preferences.glfw_path = picked.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.preferences.use_native_openal, "Use system installation of OpenAL");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.preferences.openal_path).desired_width(ui.available_width() - 80.0));
                        if ui.button("Browse").clicked() {
                            if let Some(picked) = rfd::FileDialog::new().pick_file() {
                                self.preferences.openal_path = picked.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.preferences.use_native_sdl, "Use system installation of SDL2");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.preferences.sdl_path).desired_width(ui.available_width() - 80.0));
                        if ui.button("Browse").clicked() {
                            if let Some(picked) = rfd::FileDialog::new().pick_file() {
                                self.preferences.sdl_path = picked.to_string_lossy().into_owned();
                            }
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
                group_box(ui, "Custom Commands", |ui| {
                    ui.checkbox(&mut self.preferences.custom_commands_enabled, "Custom Commands");
                    ui.add_space(6.0);
                    ui.label("Pre-launch command:");
                    ui.add(egui::TextEdit::singleline(&mut self.preferences.pre_launch_cmd).desired_width(ui.available_width()));
                    ui.add_space(4.0);
                    ui.label("Wrapper command:");
                    ui.add(egui::TextEdit::singleline(&mut self.preferences.wrapper_cmd).desired_width(ui.available_width()));
                    ui.add_space(4.0);
                    ui.label("Post-exit command:");
                    ui.add(egui::TextEdit::singleline(&mut self.preferences.post_exit_cmd).desired_width(ui.available_width()));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Pre-launch command runs before the game is started. Wrapper command is used to launch the game.").size(11.0).color(Color32::from_rgb(160, 160, 160)));
                });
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
                                if ui.button("✕").clicked() {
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
                        .color(if selected { Color32::WHITE } else { Color32::from_rgb(180, 180, 180) }),
                )
                .fill(if selected { Color32::from_rgb(50, 50, 50) } else { Color32::from_rgb(32, 32, 32) });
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
                    ui.add(egui::TextEdit::singleline(&mut self.preferences.java).desired_width(ui.available_width()));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Detect").clicked() {
                            if let Some(detected) = detect_system_java() {
                                self.preferences.java = detected.clone();
                                self.java_test_status = Some(format!("Detected: {detected}"));
                            } else {
                                self.java_test_status = Some("No Java installation auto-detected. Please browse manually.".into());
                            }
                        }
                        if ui.button("Browse").clicked() {
                            if let Some(picked) = rfd::FileDialog::new().pick_file() {
                                self.preferences.java = picked.to_string_lossy().into_owned();
                            }
                        }
                        if ui.button("Test Settings").clicked() {
                            let exec = if self.preferences.java.trim().is_empty() { "javaw" } else { self.preferences.java.trim() };
                            match Command::new(exec).arg("-version").output() {
                                Ok(out) => {
                                    let stderr = String::from_utf8_lossy(&out.stderr);
                                    let first = stderr.lines().next().unwrap_or("Java detected");
                                    self.java_test_status = Some(format!("Test succeeded: {first}"));
                                }
                                Err(err) => {
                                    self.java_test_status = Some(format!("Failed to run '{exec}': {err}"));
                                }
                            }
                        }
                    });
                    if let Some(status) = &self.java_test_status {
                        ui.add_space(4.0);
                        ui.colored_label(Color32::from_rgb(120, 210, 120), status);
                    }
                    ui.add_space(6.0);
                    ui.checkbox(&mut self.preferences.skip_java_checks, "Skip Java compatibility checks");
                    ui.checkbox(&mut self.preferences.skip_java_wizard, "Skip Java setup prompt on startup");
                    ui.checkbox(&mut self.preferences.autodetect_java, "Auto-detect Java version");
                    ui.checkbox(&mut self.preferences.autodownload_java, "Auto-download Mojang Java");
                });
                ui.add_space(8.0);
                group_box(ui, "Memory", |ui| {
                    let mut max = self.preferences.max_mb.unwrap_or(10096).clamp(128, 1_048_576);
                    let mut min = self.preferences.min_mb.unwrap_or(1096).clamp(128, max);
                    let mut permgen = self.preferences.permgen_mb.unwrap_or(128).clamp(32, 4096);
                    egui::Grid::new("mem_grid")
                        .num_columns(2)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Minimum Memory Usage:");
                            ui.horizontal(|ui| {
                                if ui.add(egui::DragValue::new(&mut min).range(128..=max).suffix(" MiB")).changed() {
                                    self.preferences.min_mb = Some(min);
                                }
                                ui.label("(-Xms)");
                            });
                            ui.end_row();

                            ui.label("Maximum Memory Usage:");
                            ui.horizontal(|ui| {
                                if ui.add(egui::DragValue::new(&mut max).range(min..=1_048_576).suffix(" MiB")).changed() {
                                    self.preferences.max_mb = Some(max);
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
                    ui.add(egui::TextEdit::multiline(&mut self.preferences.jvm_args).desired_rows(3).desired_width(ui.available_width()));
                });
            }
            JavaSubTab::Installations => {
                ui.horizontal(|ui| {
                    if ui.button("Download").clicked() {
                        let _ = ui.ctx().open_url(egui::OpenUrl::same_tab("https://adoptium.net/"));
                    }
                    if ui.button("Refresh").clicked() {
                        self.flash = "Refreshed Java installations.".into();
                    }
                });
                ui.add_space(6.0);
                let installs = list_java_installations();
                egui::Grid::new("java_installs_grid")
                    .num_columns(4)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("Version").strong());
                        ui.label(RichText::new("Vendor").strong());
                        ui.label(RichText::new("Architecture").strong());
                        ui.label(RichText::new("Path").strong());
                        ui.end_row();
                        for (ver, vendor, arch, path) in installs {
                            let is_curr = self.preferences.java == path;
                            let text_color = if is_curr { Color32::from_rgb(0, 120, 212) } else { Color32::from_rgb(220, 220, 220) };
                            if ui.link(RichText::new(&ver).color(text_color)).clicked() {
                                self.preferences.java = path.clone();
                            }
                            ui.label(&vendor);
                            ui.label(&arch);
                            ui.label(&path);
                            ui.end_row();
                        }
                    });
            }
        }
    }

    fn account_settings(&mut self, ui: &mut Ui) {
        ui.horizontal_top(|ui| {
            // Left accounts table
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - 140.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Username").strong());
                    ui.add_space(100.0);
                    ui.label(RichText::new("Type").strong());
                    ui.add_space(40.0);
                    ui.label(RichText::new("Status").strong());
                });
                ui.separator();
                egui::ScrollArea::vertical()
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
                                ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(45, 45, 45));
                            }
                            let text_color = if is_sel { Color32::WHITE } else { Color32::from_rgb(220, 220, 220) };
                            // Avatar icon
                            if let Some(texture) = self.artwork.glyphs.get("accounts") {
                                let icon_rect = egui::Rect::from_center_size(pos2(rect.min.x + 14.0, rect.center().y), vec2(16.0, 16.0));
                                ui.painter().image(texture.id(), icon_rect, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                            }
                            ui.painter().text(pos2(rect.min.x + 30.0, rect.center().y), Align2::LEFT_CENTER, &account.username, FontId::proportional(13.0), text_color);
                            ui.painter().text(pos2(rect.min.x + 180.0, rect.center().y), Align2::LEFT_CENTER, "Offline", FontId::proportional(13.0), text_color);
                            let status = if is_default { "Default ★" } else { "Ready" };
                            ui.painter().text(pos2(rect.min.x + 240.0, rect.center().y), Align2::LEFT_CENTER, status, FontId::proportional(13.0), text_color);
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
                                        if !self.accounts.iter().any(|account| {
                                            account.uuid == self.preferences.active_account
                                        }) {
                                            self.preferences.active_account = acc.uuid;
                                            self.save_preferences();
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
                if ui.add_sized([128.0, 24.0], egui::Button::new("Remove")).clicked() {
                    if let Some(idx) = self.selected_account_idx {
                        if let Some(acc) = self.accounts.get(idx) {
                            let uuid = acc.uuid.clone();
                            if let Ok(()) = auth::remove(&self.store.root, &uuid) {
                                if self.preferences.active_account == uuid {
                                    self.preferences.active_account.clear();
                                    self.save_preferences();
                                }
                                self.load_accounts();
                                self.selected_account_idx = None;
                            }
                        }
                    }
                }
                if ui.add_sized([128.0, 24.0], egui::Button::new("Set Default")).clicked() {
                    if let Some(idx) = self.selected_account_idx {
                        if let Some(acc) = self.accounts.get(idx) {
                            self.preferences.active_account = acc.uuid.clone();
                            self.save_preferences();
                        }
                    }
                }
                if ui.add_sized([128.0, 24.0], egui::Button::new("No Default")).clicked() {
                    self.preferences.active_account.clear();
                    self.save_preferences();
                }
                if ui.add_sized([128.0, 24.0], egui::Button::new("Move Up")).clicked() {
                    if let Some(idx) = self.selected_account_idx {
                        if idx > 0 {
                            self.accounts.swap(idx, idx - 1);
                            self.selected_account_idx = Some(idx - 1);
                        }
                    }
                }
                if ui.add_sized([128.0, 24.0], egui::Button::new("Move Down")).clicked() {
                    if let Some(idx) = self.selected_account_idx {
                        if idx + 1 < self.accounts.len() {
                            self.accounts.swap(idx, idx + 1);
                            self.selected_account_idx = Some(idx + 1);
                        }
                    }
                }
                ui.separator();
                if ui.add_sized([128.0, 24.0], egui::Button::new("Manage Skins")).clicked() {
                    self.open_subfolder("skins");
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
                ui.add(egui::TextEdit::singleline(&mut self.preferences.text_editor_path).desired_width(ui.available_width() - 80.0));
                if ui.button("Browse").clicked() {
                    if let Some(picked) = rfd::FileDialog::new().pick_file() {
                        self.preferences.text_editor_path = picked.to_string_lossy().into_owned();
                    }
                }
            });
            ui.label(RichText::new("Used to edit component JSON files.").size(11.0).color(Color32::from_rgb(160, 160, 160)));
            ui.add_space(8.0);
            ui.label("MCEdit");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.preferences.mcedit_path).desired_width(ui.available_width() - 140.0));
                if ui.button("Browse").clicked() {
                    if let Some(picked) = rfd::FileDialog::new().pick_file() {
                        self.preferences.mcedit_path = picked.to_string_lossy().into_owned();
                    }
                }
                if ui.button("Check").clicked() {
                    self.flash = "MCEdit path checked.".into();
                }
            });
            let _ = ui.hyperlink_to("MCEdit is a World Editor for Minecraft.", "https://www.mcedit.net/");
        });
        ui.add_space(8.0);
        group_box(ui, "Profilers", |ui| {
            ui.label("JProfiler");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.preferences.jprofiler_path).desired_width(ui.available_width() - 140.0));
                if ui.button("Browse").clicked() {
                    if let Some(picked) = rfd::FileDialog::new().pick_file() {
                        self.preferences.jprofiler_path = picked.to_string_lossy().into_owned();
                    }
                }
                if ui.button("Check").clicked() {
                    self.flash = "JProfiler path checked.".into();
                }
            });
            let _ = ui.hyperlink_to("JProfiler is a Java profiler.", "https://www.ej-technologies.com/products/jprofiler/overview.html");
            ui.add_space(8.0);
            ui.label("VisualVM");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.preferences.visualvm_path).desired_width(ui.available_width() - 140.0));
                if ui.button("Browse").clicked() {
                    if let Some(picked) = rfd::FileDialog::new().pick_file() {
                        self.preferences.visualvm_path = picked.to_string_lossy().into_owned();
                    }
                }
                if ui.button("Check").clicked() {
                    self.flash = "VisualVM path checked.".into();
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
        body_height: f32,
    ) {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), body_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                ui.vertical(|ui| {
                    ui.set_width(126.0);
                    for (section, label) in [
                        (EditPage::Version, "Version"),
                        (EditPage::ManagedPack, "Managed Pack"),
                        (EditPage::Log, "Minecraft Log"),
                        (EditPage::Mods, "Mods"),
                        (EditPage::ResourcePacks, "Resource Packs"),
                        (EditPage::ShaderPacks, "Shader Packs"),
                        (EditPage::Worlds, "Worlds"),
                        (EditPage::Screenshots, "Screenshots"),
                        (EditPage::Notes, "Notes"),
                    ] {
                        if section == EditPage::ManagedPack && self.managed_pack.is_none() {
                            continue;
                        }
                        page_tab(ui, page, section, label);
                    }
                });
                ui.add_space(8.0);
                vertical_separator(ui, body_height);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    let page_id = match page {
                        EditPage::Version => "edit_version",
                        EditPage::ManagedPack => "edit_managed_pack",
                        EditPage::Log => "edit_log",
                        EditPage::Mods => "edit_mods",
                        EditPage::ResourcePacks => "edit_resourcepacks",
                        EditPage::ShaderPacks => "edit_shaderpacks",
                        EditPage::Worlds => "edit_worlds",
                        EditPage::Screenshots => "edit_screenshots",
                        EditPage::Notes => "edit_notes",
                    };
                    egui::ScrollArea::vertical()
                        .id_salt(page_id)
                        .max_height((body_height - 30.0).max(100.0))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            match page {
                                EditPage::Version => {
                                    ui.heading("Components");
                                    ui.separator();
                                    match components(instance) {
                                        Ok(components) => {
                                            egui::Grid::new("components")
                                                .striped(true)
                                                .num_columns(2)
                                                .show(ui, |ui| {
                                                    ui.strong("Name");
                                                    ui.strong("Version");
                                                    ui.end_row();
                                                    for (name, version) in components {
                                                        ui.label(name);
                                                        ui.label(version);
                                                        ui.end_row();
                                                    }
                                                });
                                        }
                                        Err(error) => {
                                            ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                                        }
                                    }
                                    self.loader_settings(ui, instance);
                                }
                                EditPage::ManagedPack => self.managed_pack_page(ui, instance),
                                EditPage::Log => self.game_log(ui, instance),
                                EditPage::Notes => {
                                    ui.heading("Notes");
                                    ui.add(
                                        egui::TextEdit::multiline(&mut notes.text)
                                            .desired_rows(9)
                                            .desired_width(ui.available_width()),
                                    );
                                    if ui
                                        .add_enabled(notes.dirty(), egui::Button::new("Save Notes"))
                                        .clicked()
                                    {
                                        self.save_notes(instance, notes);
                                    }
                                }
                                page => {
                                    let (label, folder, add) = match page {
                                        EditPage::Mods => ("Mods", "mods", Some(("Mods", &["jar"][..]))),
                                        EditPage::ResourcePacks => (
                                            "Resource Packs",
                                            "resourcepacks",
                                            Some(("Resource packs", &["zip"][..])),
                                        ),
                                        EditPage::ShaderPacks => (
                                            "Shader Packs",
                                            "shaderpacks",
                                            Some(("Shader packs", &["zip"][..])),
                                        ),
                                        EditPage::Worlds => ("Worlds", "saves", None),
                                        EditPage::Screenshots => ("Screenshots", "screenshots", None),
                                        _ => unreachable!(),
                                    };
                                    if folder == "mods" {
                                        self.mod_browser(ui, instance);
                                    }
                                    self.resource_folder(ui, instance, label, folder, add);
                                }
                            }
                        });
                });
            },
        );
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

    fn loader_settings(&mut self, ui: &mut Ui, instance: &Instance) {
        ui.add_space(9.0);
        ui.separator();
        let active_loader = match installed_loader(instance) {
            Ok(loader) => loader,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                return;
            }
        };
        ui.horizontal_wrapped(|ui| {
            for (index, (label, uid, _)) in LOADERS.iter().enumerate() {
                if ui
                    .add_enabled(
                        self.launcher_cancel.is_none(),
                        egui::Button::new(format!("Install {label}...")),
                    )
                    .clicked()
                {
                    self.loader_picker = LoaderPicker {
                        selected: Some(index),
                        working: true,
                        ..Default::default()
                    };
                    let (tx, ctx, id, version) = (
                        self.tx.clone(),
                        ui.ctx().clone(),
                        instance.id.clone(),
                        instance.version.clone(),
                    );
                    thread::spawn(move || {
                        let result = minecraft::loader_versions(uid, &version);
                        let _ = tx.send(Event::LoaderVersions(id, (*uid).to_string(), result));
                        ctx.request_repaint();
                    });
                }
            }
            if active_loader.is_some()
                && ui
                    .add_enabled(
                        self.launcher_cancel.is_none(),
                        egui::Button::new("Remove Loader"),
                    )
                    .clicked()
            {
                match self.store.set_loader(instance, None) {
                    Ok(()) => {
                        self.reload();
                        self.flash = "Removed loader.".into();
                    }
                    Err(error) => self.show_error(error),
                }
            }
        });
        let Some(index) = self.loader_picker.selected else {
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
                    .add_enabled(self.launcher_cancel.is_none(), egui::Button::new("Install"))
                    .clicked()
                {
                    match self.store.set_loader(
                        instance,
                        Some((LOADERS[index].1, &self.loader_picker.version)),
                    ) {
                        Ok(()) => {
                            self.flash = format!(
                                "Installed {} {}.",
                                LOADERS[index].0, self.loader_picker.version
                            );
                            self.loader_picker = LoaderPicker::default();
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
        let Ok(Some(loader)) = installed_loader(instance) else {
            ui.label("Install Fabric or Quilt on the Version page to download compatible mods.");
            return;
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
                self.mods.searching = true;
                let (tx, ctx, id, version, query) = (
                    self.tx.clone(),
                    ui.ctx().clone(),
                    instance.id.clone(),
                    instance.version.clone(),
                    self.mods.query.clone(),
                );
                thread::spawn(move || {
                    let result = modrinth::search(&query, &version, loader);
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
                let result = modrinth::install(&instance, &project_id, loader);
                let _ = tx.send(Event::ModInstalled(result));
                ctx.request_repaint();
            });
        }
        ui.separator();
    }

    fn game_log(&mut self, ui: &mut Ui, instance: &Instance) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("Minecraft Log");
            if ui.button("Open Logs Folder").clicked()
                && let Err(error) = instance_folder(instance, "logs").and_then(|path| {
                    fs::create_dir_all(&path)?;
                    open_path(&path)
                })
            {
                self.show_error(error);
            }
        });
        ui.separator();
        if self.log.is_empty() || self.log_instance.as_ref() != Some(&instance.id) {
            ui.label("Launch an instance to see its console output here.");
        } else {
            egui::ScrollArea::both()
                .stick_to_bottom(true)
                .max_height(225.0)
                .show(ui, |ui| {
                    for line in &self.log {
                        ui.monospace(line);
                    }
                });
        }
    }

    fn resource_folder(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        label: &str,
        folder: &str,
        add: Option<(&str, &[&str])>,
    ) {
        let path = match instance_folder(instance, folder) {
            Ok(path) => path,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                return;
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.heading(label);
            if ui.button("Open Folder").clicked()
                && let Err(error) = fs::create_dir_all(&path)
                    .map_err(anyhow::Error::from)
                    .and_then(|()| open_path(&path))
            {
                self.show_error(error);
            }
            if let Some((label, extensions)) = add
                && ui.button("Add File...").clicked()
                && let Some(source) = rfd::FileDialog::new()
                    .add_filter(label, extensions)
                    .pick_file()
            {
                match add_resource(&source, &path) {
                    Ok(()) => self.flash = "Added file.".into(),
                    Err(error) => self.show_error(error),
                }
            }
        });
        ui.separator();
        match folder_entries(&path) {
            Ok(entries) if entries.is_empty() => {
                ui.label("No items.");
            }
            Ok(entries) => {
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        for path in entries {
                            ui.horizontal(|ui| {
                                let name = path.file_name().unwrap_or_default().to_string_lossy();
                                if folder == "mods" {
                                    let mut enabled = !name.ends_with(".disabled");
                                    if ui.checkbox(&mut enabled, "Enabled").changed() {
                                        let new_name = if enabled {
                                            name.trim_end_matches(".disabled").to_owned()
                                        } else {
                                            format!("{name}.disabled")
                                        };
                                        let destination = path.with_file_name(new_name);
                                        if destination.exists() {
                                            self.show_error(anyhow::anyhow!(
                                                "A mod with that filename already exists."
                                            ));
                                        } else if let Err(error) = fs::rename(&path, destination) {
                                            self.show_error(error.into());
                                        }
                                    }
                                }
                                if ui
                                    .add(egui::Button::new(name.as_ref()).frame(false).truncate())
                                    .on_hover_text(name.as_ref())
                                    .double_clicked()
                                {
                                    if add.is_some() {
                                        self.open(path.parent().expect("resource directory"));
                                    } else {
                                        self.open(&path);
                                    }
                                }
                            });
                        }
                    });
            }
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
            }
        }
    }
}

impl eframe::App for Launcher {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.events(ctx);
        self.handle_archive_input(ctx);
        self.protect_dialog_on_close(ctx);
        self.shortcuts(ctx);
        #[cfg(target_os = "macos")]
        self.native_menu_events(ctx);
        #[cfg(target_os = "macos")]
        let show_local_menu = self.native_menu.is_none() && self.preferences.show_menu_bar;
        #[cfg(not(target_os = "macos"))]
        let show_local_menu = self.preferences.show_menu_bar;
        if show_local_menu {
            egui::TopBottomPanel::top("menus").show(ctx, |ui| self.menu_bar(ui));
        }
        egui::TopBottomPanel::top("launcher_toolbar")
            .exact_height(TOOLBAR_ROW_HEIGHT + 8.0)
            .frame(Frame::side_top_panel(&ctx.style()).inner_margin(Margin::symmetric(8, 4)))
            .show(ctx, |ui| self.toolbars(ui));
        egui::TopBottomPanel::bottom("status")
            .exact_height(FOOTER_ROW_HEIGHT + 8.0)
            .frame(Frame::side_top_panel(&ctx.style()).inner_margin(Margin::symmetric(8, 4)))
            .show(ctx, |ui| self.footer(ui));
        egui::SidePanel::right("instance_toolbar")
            .resizable(false)
            .exact_width(136.0)
            .frame(
                Frame::new()
                    .fill(if ctx.style().visuals.dark_mode {
                        Color32::from_gray(45)
                    } else {
                        Color32::from_gray(234)
                    })
                    .inner_margin(Margin::same(4)),
            )
            .show(ctx, |ui| self.instance_tools(ui));
        egui::CentralPanel::default().show(ctx, |ui| self.instance_grid(ui));
        self.show_dialog(ctx);
        self.show_modpack_install(ctx);
        self.show_error_dialog(ctx);
    }
}

fn vertical_separator(ui: &mut Ui, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(1.0, height), Sense::hover());
    let stroke = Stroke::new(1.0_f32, Color32::from_rgb(55, 55, 55));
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
    ui.separator();
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 24.0),
        Layout::right_to_left(Align::Center),
        add,
    )
    .inner
}

fn dialog_buttons_3<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.separator();
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 26.0),
        Layout::right_to_left(Align::Center),
        add,
    )
    .inner
}

fn format_date(iso: &str) -> String {
    if let Some(date_part) = iso.split('T').next() {
        let parts: Vec<&str> = date_part.split('-').collect();
        if parts.len() == 3 && parts[0].len() == 4 {
            return format!("{}-{}-{}", parts[2], parts[1], parts[0]);
        }
    }
    iso.to_string()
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
    egui::Frame::new()
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(55, 55, 55)))
        .corner_radius(4)
        .inner_margin(margin)
        .show(ui, |ui| {
            if !title.is_empty() {
                ui.label(RichText::new(title).size(13.0).strong().color(Color32::from_rgb(220, 220, 220)));
                ui.add_space(6.0);
            }
            add_contents(ui)
        })
        .inner
}

fn detect_system_java() -> Option<String> {
    #[cfg(windows)]
    {
        if let Ok(jh) = std::env::var("JAVA_HOME") {
            let javaw = PathBuf::from(&jh).join("bin").join("javaw.exe");
            if javaw.is_file() {
                return Some(javaw.to_string_lossy().into_owned());
            }
            let java = PathBuf::from(&jh).join("bin").join("java.exe");
            if java.is_file() {
                return Some(java.to_string_lossy().into_owned());
            }
        }
        for root in &[
            r"C:\Program Files\Eclipse Adoptium",
            r"C:\Program Files\Java",
            r"C:\Program Files\Microsoft",
            r"C:\Program Files (x86)\Java",
        ] {
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten() {
                    let javaw = entry.path().join("bin").join("javaw.exe");
                    if javaw.is_file() {
                        return Some(javaw.to_string_lossy().into_owned());
                    }
                }
            }
        }
        if let Ok(output) = Command::new("where.exe").arg("javaw.exe").output() {
            if output.status.success() {
                if let Some(line) = String::from_utf8_lossy(&output.stdout).lines().next() {
                    if !line.trim().is_empty() {
                        return Some(line.trim().to_string());
                    }
                }
            }
        }
    }
    None
}

fn list_java_installations() -> Vec<(String, String, String, String)> {
    let mut list = Vec::new();
    #[cfg(windows)]
    {
        for root in &[
            (r"C:\Program Files\Eclipse Adoptium", "Eclipse Adoptium"),
            (r"C:\Program Files\Java", "Oracle"),
            (r"C:\Program Files\Microsoft", "Microsoft"),
        ] {
            if let Ok(entries) = fs::read_dir(root.0) {
                for entry in entries.flatten() {
                    let path = entry.path().join("bin").join("javaw.exe");
                    if path.is_file() {
                        let folder_name = entry.file_name().to_string_lossy().into_owned();
                        let version = if folder_name.contains("21") {
                            "Java 21"
                        } else if folder_name.contains("17") {
                            "Java 17"
                        } else if folder_name.contains("8") || folder_name.contains("1.8") {
                            "Java 8"
                        } else {
                            "Java Runtime"
                        };
                        list.push((
                            version.to_string(),
                            root.1.to_string(),
                            "x86_64".to_string(),
                            path.to_string_lossy().into_owned(),
                        ));
                    }
                }
            }
        }
    }
    if list.is_empty() {
        if let Some(detected) = detect_system_java() {
            list.push((
                "Java (System)".into(),
                "System Default".into(),
                "x86_64".into(),
                detected,
            ));
        }
    }
    list
}

fn page_tab<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, value: T, label: &str) {
    if ui
        .add_sized(
            [ui.available_width(), 23.0],
            egui::Button::new(label).selected(*current == value),
        )
        .clicked()
    {
        *current = value;
    }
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

fn top_button(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str) -> Response {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let icon_width = if artwork.glyphs.contains_key(key) { 26.0 } else { 0.0 };
    let width = if label.is_empty() {
        icon_width + 12.0
    } else {
        let text_width = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font_id, Color32::WHITE).size().x);
        let spacing = if icon_width > 0.0 { 8.0 } else { 0.0 };
        icon_width + spacing + text_width + 16.0
    };
    icon_button(
        ui,
        artwork,
        key,
        label,
        vec2(width.min(ui.available_width()), TOOLBAR_ROW_HEIGHT),
        26.0,
    )
}

fn text_icon(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str) -> Response {
    icon_button(
        ui,
        artwork,
        key,
        label,
        vec2(ui.available_width(), ACTION_ROW_HEIGHT),
        16.0,
    )
}

fn icon_button(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    size: Vec2,
    icon_size: f32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter().with_clip_rect(rect);
    let visuals = ui.style().interact(&response);
    if response.hovered() || response.has_focus() || response.is_pointer_button_down_on() {
        painter.rect_filled(rect, 4.0, visuals.bg_fill);
    }
    let mut label_x = rect.left() + 6.0;
    if let Some(icon) = artwork.glyphs.get(key) {
        let icon_x = if label.is_empty() {
            rect.center().x - icon_size / 2.0
        } else {
            label_x
        };
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(icon_x, rect.center().y - icon_size / 2.0),
            Vec2::splat(icon_size),
        );
        painter.image(
            icon.id(),
            icon_rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        label_x = icon_rect.right() + 7.0;
    }
    if !label.is_empty() {
        let galley = egui::WidgetText::from(label).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (rect.right() - label_x - 6.0).max(0.0),
            egui::TextStyle::Button,
        );
        let elided = galley.elided;
        painter.galley(
            egui::pos2(label_x, rect.center().y - galley.size().y / 2.0),
            galley,
            visuals.text_color(),
        );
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
    Ok(pack
        .components
        .into_iter()
        .map(|entry| {
            let label = match entry.uid.as_str() {
                "net.minecraft" => "Minecraft",
                "net.fabricmc.fabric-loader" => "Fabric Loader",
                "net.minecraftforge" => "Forge",
                "net.neoforged" => "NeoForge",
                "org.quiltmc.quilt-loader" => "Quilt Loader",
                uid => uid,
            };
            (label.to_owned(), entry.version.unwrap_or_default())
        })
        .collect())
}

fn installed_loader(instance: &Instance) -> Result<Option<&'static str>> {
    let data: serde_json::Value =
        serde_json::from_slice(&fs::read(instance.path.join("mmc-pack.json"))?)?;
    let entries = data
        .get("components")
        .and_then(serde_json::Value::as_array)
        .context("Instance components are missing")?;
    Ok(entries.iter().find_map(|entry| {
        let uid = entry.get("uid")?.as_str()?;
        LOADERS
            .iter()
            .find(|loader| loader.1 == uid)
            .map(|loader| loader.2)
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

#[cfg(test)]
mod shell_layout_tests {
    use super::*;
    use eframe::App;
    use egui::containers::panel::PanelState;

    #[test]
    fn footer_leaves_the_instance_grid_room_at_default_and_minimum_sizes() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(temporary.path().into())?);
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
                    let footer = PanelState::load(ctx, Id::new("status")).unwrap().rect;
                    let actions = PanelState::load(ctx, Id::new("instance_toolbar"))
                        .unwrap()
                        .rect;
                    let grid = ctx.available_rect();

                    assert!(footer.height() <= FOOTER_ROW_HEIGHT + 10.0);
                    assert!((footer.bottom() - screen.bottom()).abs() <= 1.0);
                    assert!(actions.bottom() <= footer.top() + 1.0);
                    assert!(grid.height() >= screen.height() - 115.0);
                    assert!(grid.width() >= screen.width() - 145.0);
                });
            }
        }
        Ok(())
    }
}
