use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

use anyhow::{Context as _, Result, ensure};
use eframe::egui::{
    self, Align, Color32, Context, Frame, Id, Layout, Margin, Response, RichText, Sense, Stroke,
    TextureHandle, Ui, Vec2, vec2,
};
use serde::{Deserialize, Serialize};

use crate::auth::{self, Account, DevicePrompt};
use crate::instances::{Instance, Store};
#[cfg(target_os = "macos")]
use crate::macos_menu::NativeMenu;
use crate::minecraft::{self, LaunchSettings, Version};
use crate::modrinth;
use crate::shortcut;

const WIKI: &str = "https://prismlauncher.org/wiki/";
const NEWS: &str = "https://prismlauncher.org/news/";
const MAX_LOG_LINES: usize = 2000;
const TOOLBAR_ROW_HEIGHT: f32 = 42.0;
const FOOTER_ROW_HEIGHT: f32 = 22.0;
const ACTION_ROW_HEIGHT: f32 = 24.0;
const ACCOUNT_ID_ENV: &str = "PRISM_RUST_MICROSOFT_CLIENT_ID";
const LOADERS: [(&str, &str, &str); 2] = [
    ("Fabric Loader", "net.fabricmc.fabric-loader", "fabric"),
    ("Quilt Loader", "org.quiltmc.quilt-loader", "quilt"),
];

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Preferences {
    java: String,
    min_mb: Option<u32>,
    max_mb: Option<u32>,
    jvm_args: String,
    active_account: String,
    microsoft_client_id: String,
    theme: Theme,
    hide_status: bool,
    last_instance: String,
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
    Imported(Result<Instance>),
    Prompt(DevicePrompt),
    SignIn(Result<Account>),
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

struct NewForm {
    name: String,
    group: String,
    version: String,
    filter: String,
    snapshots: bool,
    older: bool,
    import: bool,
    archive: Option<PathBuf>,
    focus_name: bool,
    icon: String,
}

impl Default for NewForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            group: String::new(),
            version: String::new(),
            filter: String::new(),
            snapshots: false,
            older: false,
            import: false,
            archive: None,
            focus_name: true,
            icon: "default".into(),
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

#[derive(Clone, Copy, PartialEq)]
enum SettingPage {
    Launcher,
    Java,
    Accounts,
}
#[derive(Clone, Copy, PartialEq)]
enum EditPage {
    Version,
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
    "tnt",
    "steve",
    "herobrine",
    "enderpearl",
    "enderman",
    "chicken",
    "bee",
    "fox",
    "skeleton",
    "meat",
    "gear",
    "netherstar",
    "fabricmc",
    "quiltmc",
    "modrinth",
    "flame",
    "ftb_logo",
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
            ("tnt", include_bytes!("../assets/icons/tnt.svg")),
            ("steve", include_bytes!("../assets/icons/steve.svg")),
            ("herobrine", include_bytes!("../assets/icons/herobrine.svg")),
            ("enderpearl", include_bytes!("../assets/icons/enderpearl.svg")),
            ("enderman", include_bytes!("../assets/icons/enderman.svg")),
            ("chicken", include_bytes!("../assets/icons/chicken.svg")),
            ("bee", include_bytes!("../assets/icons/bee.svg")),
            ("fox", include_bytes!("../assets/icons/fox.svg")),
            ("skeleton", include_bytes!("../assets/icons/skeleton.svg")),
            ("meat", include_bytes!("../assets/icons/meat.svg")),
            ("gear", include_bytes!("../assets/icons/gear.svg")),
            ("netherstar", include_bytes!("../assets/icons/netherstar.svg")),
            ("fabricmc", include_bytes!("../assets/icons/fabricmc.svg")),
            ("quiltmc", include_bytes!("../assets/icons/quiltmc.svg")),
            ("modrinth", include_bytes!("../assets/icons/modrinth.svg")),
            ("flame", include_bytes!("../assets/icons/flame.svg")),
            ("ftb_logo", include_bytes!("../assets/icons/ftb_logo.svg")),
        ];
        let glyphs = GLYPHS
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
    client_id: String,
    versions: Vec<Version>,
    versions_loading: bool,
    importing: bool,
    version_error: Option<String>,
    dialog: Option<Dialog>,
    flash: String,
    error: Option<String>,
    log: VecDeque<String>,
    launcher_cancel: Option<Arc<AtomicBool>>,
    signin_cancel: Option<Arc<AtomicBool>>,
    prompt: Option<DevicePrompt>,
    selected_editor: Option<String>,
    loader_picker: LoaderPicker,
    mods: ModBrowser,
    log_instance: Option<String>,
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
            client_id: std::env::var(ACCOUNT_ID_ENV).unwrap_or_default(),
            versions: Vec::new(),
            versions_loading: false,
            importing: false,
            version_error: None,
            dialog: None,
            flash: String::new(),
            error: None,
            log: VecDeque::new(),
            launcher_cancel: None,
            signin_cancel: None,
            prompt: None,
            selected_editor: None,
            loader_picker: LoaderPicker::default(),
            mods: ModBrowser::default(),
            log_instance: None,
            store,
            tx,
            rx,
        };
        match Preferences::read(&launcher.store.root) {
            Ok(preferences) => launcher.preferences = preferences,
            Err(error) => launcher.show_error(error),
        }
        if launcher.client_id.is_empty() {
            launcher
                .client_id
                .clone_from(&launcher.preferences.microsoft_client_id);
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
            if self.launcher_cancel.is_none() && !self.importing && !self.mods.installing {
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
            Ok(accounts) => self.accounts = accounts,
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

    fn sign_in(&mut self, ctx: &Context) {
        let (tx, ctx, root, client_id) = (
            self.tx.clone(),
            ctx.clone(),
            self.store.root.clone(),
            self.client_id.clone(),
        );
        let cancelled = Arc::new(AtomicBool::new(false));
        self.signin_cancel = Some(cancelled.clone());
        self.prompt = None;
        thread::spawn(move || {
            let result = auth::sign_in_cancellable(&root, &client_id, &cancelled, |prompt| {
                let _ = tx.send(Event::Prompt(prompt));
                ctx.request_repaint();
            });
            let _ = tx.send(Event::SignIn(result));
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
            self.dialog = Some(Dialog::Settings(SettingPage::Accounts));
            self.flash = "Select or add a Microsoft account to launch Minecraft.".into();
            return;
        };
        if self.client_id.trim().is_empty() {
            self.dialog = Some(Dialog::Settings(SettingPage::Accounts));
            return;
        }
        let (tx, ctx, root, client_id, uuid) = (
            self.tx.clone(),
            ctx.clone(),
            self.store.root.clone(),
            self.client_id.clone(),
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
            let result = auth::session(&root, &client_id, &uuid).and_then(|session| {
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
                        Ok(versions) => self.versions = versions,
                        Err(error) => self.version_error = Some(format!("{error:#}")),
                    }
                }
                Event::LoaderVersions(id, uid, result) => {
                    if self.selected_editor.as_ref() == Some(&id)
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
                Event::Imported(result) => {
                    self.importing = false;
                    match result {
                        Ok(instance) => {
                            self.reload();
                            self.select(instance.id);
                            self.flash = format!("Imported {}.", instance.name);
                        }
                        Err(error) => {
                            self.flash = "Import failed.".into();
                            self.show_error(error);
                        }
                    }
                }
                Event::ModInstalled(result) => {
                    self.mods.installing = false;
                    match result {
                        Ok(name) => self.flash = format!("Installed {name}."),
                        Err(error) => self.show_error(error),
                    }
                }
                Event::Prompt(prompt) => self.prompt = Some(prompt),
                Event::SignIn(result) => {
                    let cancelled = self
                        .signin_cancel
                        .take()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed));
                    self.prompt = None;
                    match result {
                        Ok(account) => {
                            self.preferences.active_account = account.uuid;
                            self.save_preferences();
                            self.load_accounts();
                        }
                        Err(error) if !cancelled => self.show_error(error),
                        Err(_) => {}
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
                self.dialog = Some(Dialog::New(NewForm {
                    group,
                    ..Default::default()
                }));
                if self.versions.is_empty() {
                    self.load_versions(ctx);
                }
            }
            Action::Settings => self.dialog = Some(Dialog::Settings(SettingPage::Launcher)),
            Action::Accounts => self.dialog = Some(Dialog::Settings(SettingPage::Accounts)),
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
                        let filename = format!("{}.zip", instance.id);
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Prism Launcher", &["zip"])
                            .set_file_name(&filename)
                            .save_file()
                        {
                            match self.store.export_zip(&instance, &path) {
                                Ok(()) => self.flash = format!("Exported {}.", instance.name),
                                Err(error) => self.show_error(error),
                            }
                        }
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

    fn folder_menu(&mut self, ui: &mut Ui) {
        if ui.button("View Root Folder").clicked() {
            self.open(&self.store.root.clone());
            ui.close_menu();
        }
        if ui.button("View Instances Folder").clicked() {
            if let Err(error) = open_path(self.store.instances_dir()) {
                self.show_error(error);
            }
            ui.close_menu();
        }
        for (label, folder) in [
            ("View Central Mods Folder", "mods"),
            ("View Icons Folder", "icons"),
            ("View Logs Folder", "logs"),
            ("View Java Folder", "java"),
        ] {
            if ui.button(label).clicked() {
                self.open_subfolder(folder);
                ui.close_menu();
            }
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
                if top_button(ui, &self.artwork, "new", "Add Instance", 121.0).clicked() {
                    self.act(ui.ctx(), Action::New);
                }
                let folders = top_button(ui, &self.artwork, "viewfolder", "Folders", 86.0);
                toolbar_menu(ui, "toolbar-folders", &folders, |ui| self.folder_menu(ui));
                if top_button(ui, &self.artwork, "settings", "Settings", 91.0).clicked() {
                    self.act(ui.ctx(), Action::Settings);
                }
                let help = top_button(ui, &self.artwork, "help", "Help", 72.0);
                toolbar_menu(ui, "toolbar-help", &help, |ui| self.help_menu(ui));
                if top_button(ui, &self.artwork, "checkupdate", "Update", 80.0).clicked() {
                    self.flash = "You are running the latest version of Prism Rust.".into();
                }
                if top_button(ui, &self.artwork, "appearance", "CAT", 68.0).clicked() {
                    self.flash = "Clean & Tidy: instances organized.".into();
                }
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), TOOLBAR_ROW_HEIGHT),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let name = self
                            .accounts
                            .iter()
                            .find(|account| account.uuid == self.preferences.active_account)
                            .map(|account| account.username.clone())
                            .unwrap_or_else(|| "Accounts".into());
                        let width = (name.chars().count() as f32 * 8.0 + 43.0).clamp(105.0, 155.0);
                        let accounts = top_button(ui, &self.artwork, "accounts", &name, width);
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
                                || self.importing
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
        if self.dialog.is_some()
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
        match &self.dialog {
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
            Dialog::Settings(_) => ("Settings".into(), "settings", true),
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
            Dialog::About(_) => ("About Prism Launcher".into(), "about", false),
        };
        let available = ctx.screen_rect().size();
        let width = (available.x - 56.0).clamp(100.0, if wide { 560.0 } else { 340.0 });
        let body_height = (available.y - 126.0).max(100.0);
        let modal = egui::Modal::new(Id::new(id)).show(ctx, |ui| {
            ui.set_width(width);
            ui.add(egui::Label::new(RichText::new(&label).heading()).truncate())
                .on_hover_text(&label);
            ui.separator();
            match &mut dialog {
                Dialog::New(form) => self.new_instance(ui, form, body_height),
                Dialog::Settings(page) => {
                    dialog_body(ui, body_height, |ui| self.settings(ui, page));
                    !dialog_buttons(ui, |ui| ui.button("Done").clicked())
                }
                Dialog::Edit(instance, page, notes) => {
                    dialog_body(ui, body_height, |ui| self.edit(ui, instance, page, notes));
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
        let modal = egui::Modal::new(Id::new("launch-error")).show(ctx, |ui| {
            ui.set_width((available.x - 56.0).clamp(100.0, 410.0));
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
                    egui::Grid::new("instance-identity")
                        .num_columns(2)
                        .show(ui, |ui| {
                            ui.label("Name:");
                            let name = ui.add(
                                egui::TextEdit::singleline(&mut form.name)
                                    .desired_width(input_width)
                                    .char_limit(128),
                            );
                            if form.focus_name && !ui.is_sizing_pass() {
                                name.request_focus();
                                form.focus_name = false;
                            }
                            enter |= pressed_enter(ui, &name);
                            ui.end_row();
                            ui.label("Group:");
                            ui.add(
                                egui::TextEdit::singleline(&mut form.group)
                                    .desired_width(input_width)
                                    .char_limit(128),
                            );
                            ui.end_row();
                            ui.label("Location:");
                            let location = self.store.instances_dir().display().to_string();
                            ui.add_sized(
                                [input_width, ui.spacing().interact_size.y],
                                egui::Label::new(&location).truncate(),
                            )
                            .on_hover_text(location);
                            ui.end_row();
                        });
                });
            });
            ui.separator();
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(92.0);
                    page_tab(ui, &mut form.import, false, "Custom");
                    page_tab(ui, &mut form.import, true, "Import");
                });
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    if form.import {
                        ui.label("Import a Prism Launcher ZIP or Modrinth modpack.");
                        if ui.button("Browse...").clicked()
                            && let Some(path) = rfd::FileDialog::new()
                                .add_filter("Instance archives", &["zip", "mrpack"])
                                .pick_file()
                        {
                            form.archive = Some(path);
                        }
                        if let Some(path) = &form.archive {
                            let path = path.display().to_string();
                            ui.add(egui::Label::new(&path).truncate())
                                .on_hover_text(path);
                        }
                    } else {
                        enter |= self.new_instance_versions(ui, form, body_height);
                    }
                });
            });
        });
        let ready = if form.import {
            form.archive.is_some() && !self.importing
        } else {
            !(form.version.trim().is_empty() || form.name.trim().is_empty())
        };
        let (save, cancel) = dialog_buttons(ui, |ui| {
            (
                ui.add_enabled(
                    ready,
                    egui::Button::new(if form.import { "Import" } else { "OK" }),
                )
                .clicked(),
                ui.button("Cancel").clicked(),
            )
        });
        if cancel {
            return false;
        }
        if !(save || ready && enter) {
            return true;
        }
        if form.import {
            let Some(path) = form.archive.take() else {
                return true;
            };
            let is_mrpack = path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("mrpack"));
            let name = (!form.name.trim().is_empty()).then(|| form.name.clone());
            let (tx, ctx, root, group) = (
                self.tx.clone(),
                ui.ctx().clone(),
                self.store.root.clone(),
                form.group.clone(),
            );
            self.importing = true;
            self.flash = "Importing instance…".into();
            thread::spawn(move || {
                let result = Store::new(root).and_then(|store| {
                    if is_mrpack {
                        store.import_mrpack(&path, name.as_deref(), &group)
                    } else {
                        store.import_zip(&path, name.as_deref(), &group)
                    }
                });
                let _ = tx.send(Event::Imported(result));
                ctx.request_repaint();
            });
            return false;
        }
        let result = self
            .store
            .create(&form.name, &form.group, &form.version, &form.icon);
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

    fn new_instance_versions(&mut self, ui: &mut Ui, form: &mut NewForm, body_height: f32) -> bool {
        ui.horizontal_wrapped(|ui| {
            ui.label("Minecraft");
            ui.add(
                egui::TextEdit::singleline(&mut form.filter)
                    .hint_text("Search versions")
                    .desired_width(150.0),
            );
            if ui
                .add_enabled(!self.versions_loading, egui::Button::new("Refresh"))
                .clicked()
            {
                self.load_versions(ui.ctx());
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut form.snapshots, "Snapshots");
            ui.checkbox(&mut form.older, "Old versions");
        });
        if self.versions_loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading Minecraft versions…");
            });
        }
        if let Some(error) = &self.version_error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        }
        if !self.versions.is_empty() {
            let filter = form.filter.to_ascii_lowercase();
            let visible_versions = self.versions.iter().filter(|version| {
                let visible = match version.kind.as_str() {
                    "release" => true,
                    "snapshot" => form.snapshots,
                    _ => form.older,
                };
                visible && version.id.to_ascii_lowercase().contains(&filter)
            });
            egui::ScrollArea::vertical()
                .id_salt("minecraft-versions")
                .max_height((body_height - 164.0).clamp(70.0, 190.0))
                .show(ui, |ui| {
                    let mut matched = false;
                    for version in visible_versions {
                        matched = true;
                        if ui
                            .selectable_label(form.version == version.id, &version.id)
                            .clicked()
                        {
                            form.version.clone_from(&version.id);
                        }
                    }
                    if !matched {
                        ui.label("No versions match these filters.");
                    }
                });
        }
        if !form.version.is_empty() && !self.versions.is_empty() {
            ui.add(egui::Label::new(format!("Selected: {}", form.version)).truncate());
        }
        if !self.versions_loading && self.versions.is_empty() {
            ui.label("Version:");
            let edit = ui.add(
                egui::TextEdit::singleline(&mut form.version)
                    .hint_text("Minecraft version ID")
                    .desired_width(ui.available_width()),
            );
            return pressed_enter(ui, &edit);
        }
        false
    }

    fn settings(&mut self, ui: &mut Ui, page: &mut SettingPage) {
        let before = self.preferences.clone();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(106.0);
                for (section, label) in [
                    (SettingPage::Launcher, "Launcher"),
                    (SettingPage::Java, "Java"),
                    (SettingPage::Accounts, "Accounts"),
                ] {
                    page_tab(ui, page, section, label);
                }
            });
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                match page {
                    SettingPage::Launcher => {
                        ui.heading("Launcher");
                        ui.separator();
                        ui.label("Appearance");
                        egui::ComboBox::from_label("Theme")
                            .selected_text(match self.preferences.theme {
                                Theme::System => "System",
                                Theme::Light => "Light",
                                Theme::Dark => "Dark",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.preferences.theme,
                                    Theme::System,
                                    "System",
                                );
                                ui.selectable_value(
                                    &mut self.preferences.theme,
                                    Theme::Light,
                                    "Light",
                                );
                                ui.selectable_value(
                                    &mut self.preferences.theme,
                                    Theme::Dark,
                                    "Dark",
                                );
                            });
                        let mut shown = !self.preferences.hide_status;
                        if ui.checkbox(&mut shown, "Show status bar").changed() {
                            self.preferences.hide_status = !shown;
                        }
                        ui.add_space(12.0);
                        ui.label("Launcher data");
                        let location = self.store.root.display().to_string();
                        ui.add(egui::Label::new(&location).truncate())
                            .on_hover_text(location);
                        if ui.button("Open Folder").clicked() {
                            self.open(&self.store.root.clone());
                        }
                    }
                    SettingPage::Java => self.java_settings(ui),
                    SettingPage::Accounts => self.account_settings(ui),
                }
            });
        });
        if before.theme != self.preferences.theme {
            self.apply_theme(ui.ctx());
        }
        if before.theme != self.preferences.theme
            || before.hide_status != self.preferences.hide_status
            || before.java != self.preferences.java
            || before.min_mb != self.preferences.min_mb
            || before.max_mb != self.preferences.max_mb
            || before.jvm_args != self.preferences.jvm_args
            || before.microsoft_client_id != self.preferences.microsoft_client_id
        {
            self.save_preferences();
        }
    }

    fn java_settings(&mut self, ui: &mut Ui) {
        ui.heading("Java Settings");
        ui.separator();
        ui.label("Java path:");
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.java)
                    .hint_text("java")
                    .desired_width((ui.available_width() - 88.0).max(100.0)),
            );
            if ui.button("Browse...").clicked()
                && let Some(picked) = rfd::FileDialog::new().pick_file()
            {
                self.preferences.java = picked.to_string_lossy().into_owned();
            }
        });
        ui.add_space(7.0);
        let mut max = self
            .preferences
            .max_mb
            .unwrap_or(4096)
            .clamp(128, 1_048_576);
        let mut min = self.preferences.min_mb.unwrap_or(512).clamp(128, max);
        egui::Grid::new("memory").show(ui, |ui| {
            ui.label("Minimum memory allocation:");
            if ui
                .add(
                    egui::DragValue::new(&mut min)
                        .range(128..=max)
                        .suffix(" MiB"),
                )
                .changed()
            {
                self.preferences.min_mb = Some(min);
            }
            ui.end_row();
            ui.label("Maximum memory allocation:");
            if ui
                .add(
                    egui::DragValue::new(&mut max)
                        .range(min..=1_048_576)
                        .suffix(" MiB"),
                )
                .changed()
            {
                self.preferences.max_mb = Some(max);
            }
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.label("JVM arguments:");
        ui.add(
            egui::TextEdit::multiline(&mut self.preferences.jvm_args)
                .desired_rows(2)
                .desired_width(ui.available_width()),
        );
    }

    fn account_settings(&mut self, ui: &mut Ui) {
        ui.heading("Accounts");
        ui.separator();
        let mut change = None;
        let mut remove = None;
        for account in &self.accounts {
            ui.horizontal(|ui| {
                if ui
                    .radio(
                        self.preferences.active_account == account.uuid,
                        &account.username,
                    )
                    .clicked()
                {
                    change = Some(account.uuid.clone());
                }
                if ui
                    .add_enabled(
                        self.launcher_cancel.is_none() && self.signin_cancel.is_none(),
                        egui::Button::new("Remove"),
                    )
                    .clicked()
                {
                    remove = Some(account.uuid.clone());
                }
            });
        }
        if let Some(uuid) = change {
            self.preferences.active_account = uuid;
            self.save_preferences();
        }
        if let Some(uuid) = remove {
            match auth::remove(&self.store.root, &uuid) {
                Ok(()) => {
                    if self.preferences.active_account == uuid {
                        self.preferences.active_account.clear();
                        self.save_preferences();
                    }
                    self.load_accounts();
                }
                Err(error) => self.show_error(error),
            }
        }
        if self.accounts.is_empty() {
            ui.label("No accounts added.");
        }
        ui.add_space(10.0);
        ui.label("Microsoft application ID");
        if ui
            .add_enabled(
                self.signin_cancel.is_none(),
                egui::TextEdit::singleline(&mut self.client_id).desired_width(ui.available_width()),
            )
            .changed()
        {
            self.preferences
                .microsoft_client_id
                .clone_from(&self.client_id);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.client_id.trim().is_empty() && self.signin_cancel.is_none(),
                    egui::Button::new("Add Microsoft"),
                )
                .clicked()
            {
                self.sign_in(ui.ctx());
            }
            if let Some(cancelled) = &self.signin_cancel {
                ui.spinner();
                if ui.button("Cancel Sign-In").clicked() {
                    cancelled.store(true, Ordering::Relaxed);
                }
            }
        });
        if let Some(prompt) = &self.prompt {
            ui.label("Enter this code in your browser to sign in.");
            ui.horizontal_wrapped(|ui| {
                ui.monospace(&prompt.user_code);
                if ui.button("Copy Code").clicked() {
                    ui.ctx().copy_text(prompt.user_code.clone());
                }
                ui.hyperlink_to("Open Microsoft Sign-In", &prompt.verification_url);
            });
        }
    }

    fn edit(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        page: &mut EditPage,
        notes: &mut NotesDraft,
    ) {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(126.0);
                for (section, label) in [
                    (EditPage::Version, "Version"),
                    (EditPage::Log, "Minecraft Log"),
                    (EditPage::Mods, "Mods"),
                    (EditPage::ResourcePacks, "Resource Packs"),
                    (EditPage::ShaderPacks, "Shader Packs"),
                    (EditPage::Worlds, "Worlds"),
                    (EditPage::Screenshots, "Screenshots"),
                    (EditPage::Notes, "Notes"),
                ] {
                    page_tab(ui, page, section, label);
                }
            });
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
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
        self.protect_dialog_on_close(ctx);
        self.shortcuts(ctx);
        #[cfg(target_os = "macos")]
        self.native_menu_events(ctx);
        #[cfg(target_os = "macos")]
        let show_local_menu = self.native_menu.is_none();
        #[cfg(not(target_os = "macos"))]
        let show_local_menu = true;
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
        self.show_error_dialog(ctx);
    }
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

fn dialog_escape<T>(ctx: &Context, modal: &egui::ModalResponse<T>) -> bool {
    modal.is_top_modal
        && !modal.any_popup_open
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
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

fn top_button(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str, width: f32) -> Response {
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
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(label_x, rect.center().y - icon_size / 2.0),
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
