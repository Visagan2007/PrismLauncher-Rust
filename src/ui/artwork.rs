use super::browser_ui::IconCache;
use super::*;
use std::sync::OnceLock;

const MAX_ACCOUNT_FACES: usize = 128;
const MAX_RASTER_ICONS: usize = 256;
const MAX_CUSTOM_ICON_EDGE: u32 = 256;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct AccountFaceStamp {
    skin_name: String,
    path_hint: String,
    url: String,
}

impl AccountFaceStamp {
    fn new(skin_name: &str, path_hint: &str, url: &str) -> Self {
        Self {
            skin_name: skin_name.to_owned(),
            path_hint: path_hint.to_owned(),
            url: url.to_owned(),
        }
    }

    fn matches(&self, skin_name: &str, path_hint: &str, url: &str) -> bool {
        self.skin_name == skin_name && self.path_hint == path_hint && self.url == url
    }
}

fn bound_custom_icon_rgba(rgba: image::RgbaImage) -> image::RgbaImage {
    if rgba.width() > MAX_CUSTOM_ICON_EDGE || rgba.height() > MAX_CUSTOM_ICON_EDGE {
        image::DynamicImage::ImageRgba8(rgba)
            .resize(
                MAX_CUSTOM_ICON_EDGE,
                MAX_CUSTOM_ICON_EDGE,
                image::imageops::FilterType::Triangle,
            )
            .into_rgba8()
    } else {
        rgba
    }
}

#[derive(Clone, Copy)]
pub(super) enum SvgTone {
    Normal,
    Grayscale,
    Disabled,
}

struct EmbeddedSvg {
    bytes: &'static [u8],
    textures: OnceLock<Option<(TextureHandle, TextureHandle)>>,
}

// A theme can override a glyph without loading its fallback. The normal,
// disabled and base views share one rasterization per egui context.
#[derive(Clone)]
pub(super) struct Glyphs {
    ctx: Context,
    embedded: Arc<HashMap<&'static str, EmbeddedSvg>>,
    overrides: HashMap<&'static str, TextureHandle>,
    disabled: bool,
}

impl Glyphs {
    pub(super) fn get(&self, key: &str) -> Option<&TextureHandle> {
        if let Some(texture) = self.overrides.get(key) {
            return Some(texture);
        }
        let svg = self.embedded.get(key)?;
        let pair = svg.textures.get_or_init(|| {
            Artwork::load_svg_pair(&self.ctx, key, &format!("{key}-disabled"), svg.bytes)
        }).as_ref()?;
        Some(if self.disabled { &pair.1 } else { &pair.0 })
    }

    pub(super) fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
}

#[cfg(test)]
impl std::ops::Index<&str> for Glyphs {
    type Output = TextureHandle;

    fn index(&self, key: &str) -> &Self::Output {
        self.get(key).unwrap_or_else(|| panic!("Missing glyph {key}"))
    }
}

pub(super) struct Artwork {
    pub(super) glyphs: Glyphs,
    pub(super) base_glyphs: Glyphs,
    pub(super) disabled_glyphs: Glyphs,
    pub(super) raster_icons: IconCache<(&'static str, u32), TextureHandle>,
    pub(super) icon_theme: IconTheme,
    pub(super) icon_registry: icon_theme::IconThemeRegistry,
    force_icon_reload: bool,
    pub(super) custom: IconCache<String, TextureHandle>,
    pub(super) failed_custom: IconCache<String, ()>,
    pub(super) account_faces: IconCache<String, (AccountFaceStamp, TextureHandle)>,
    pub(super) failed_account_faces: IconCache<String, AccountFaceStamp>,
    pub(super) icons_folder: Option<PathBuf>,
    pub(super) icon_library: Option<IconLibrary>,
    pub(super) app_window_icon_cache: Option<Arc<egui::IconData>>,
}

impl Artwork {
    pub(super) fn glyphs() -> &'static [(&'static str, &'static [u8])] {
        &[
            ("new", include_bytes!("../../assets/icon-themes/pe_colored/scalable/new.svg")),
            (
                "viewfolder",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/viewfolder.svg"),
            ),
            (
                "settings",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/settings.svg"),
            ),
            ("help", include_bytes!("../../assets/icon-themes/pe_colored/scalable/help.svg")),
            (
                "accounts",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/accounts.svg"),
            ),
            ("news", include_bytes!("../../assets/icon-themes/pe_colored/scalable/news.svg")),
            ("launch", include_bytes!("../../assets/icon-themes/pe_colored/scalable/launch.svg")),
            ("about", include_bytes!("../../assets/icon-themes/pe_colored/scalable/about.svg")),
            (
                "custom-commands",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/custom-commands.svg"),
            ),
            (
                "instance-settings",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/instance-settings.svg"),
            ),
            ("tag", include_bytes!("../../assets/icon-themes/pe_colored/scalable/tag.svg")),
            ("export", include_bytes!("../../assets/icon-themes/pe_colored/scalable/export.svg")),
            ("copy", include_bytes!("../../assets/icon-themes/pe_colored/scalable/copy.svg")),
            ("delete", include_bytes!("../../assets/icon-themes/pe_colored/scalable/delete.svg")),
            ("log", include_bytes!("../../assets/icon-themes/pe_colored/scalable/log.svg")),
            ("notes", include_bytes!("../../assets/icon-themes/pe_colored/scalable/notes.svg")),
            (
                "screenshots",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/screenshots.svg"),
            ),
            (
                "resourcepacks",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/resourcepacks.svg"),
            ),
            (
                "shaderpacks",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/shaderpacks.svg"),
            ),
            (
                "loadermods",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/loadermods.svg"),
            ),
            ("worlds", include_bytes!("../../assets/icon-themes/pe_colored/scalable/worlds.svg")),
            ("java", include_bytes!("../../assets/icon-themes/pe_colored/scalable/java.svg")),
            (
                "appearance",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/appearance.svg"),
            ),
            ("refresh", include_bytes!("../../assets/icon-themes/pe_colored/scalable/refresh.svg")),
            (
                "shortcut",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/shortcut.svg"),
            ),
            (
                "checkupdate",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/checkupdate.svg"),
            ),
            ("rename", include_bytes!("../../assets/icon-themes/pe_colored/scalable/rename.svg")),
            (
                "centralmods",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/centralmods.svg"),
            ),
            (
                "minecraft",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/minecraft.svg"),
            ),
            ("default", include_bytes!("../../assets/app-icon.svg")),
            ("prismlauncher", include_bytes!("../../assets/app-icon.svg")),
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
            (
                "atlauncher",
                include_bytes!("../../assets/icon-themes/multimc/scalable/atlauncher.svg"),
            ),
            ("technic", include_bytes!("../../assets/icon-themes/multimc/scalable/technic.svg")),
            ("star", include_bytes!("../../assets/icon-themes/pe_colored/scalable/star.svg")),
            (
                "language",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/language.svg"),
            ),
            (
                "externaltools",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/externaltools.svg"),
            ),
            ("proxy", include_bytes!("../../assets/icon-themes/pe_colored/scalable/proxy.svg")),
            (
                "status-bad",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/status-bad.svg"),
            ),
            (
                "status-good",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/status-good.svg"),
            ),
            (
                "status-yellow",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/status-yellow.svg"),
            ),
            ("bug", include_bytes!("../../assets/icon-themes/pe_colored/scalable/bug.svg")),
            ("server", include_bytes!("../../assets/icon-themes/pe_colored/scalable/server.svg")),
            (
                "datapacks",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/datapacks.svg"),
            ),
            (
                "coremods",
                include_bytes!("../../assets/icon-themes/pe_colored/scalable/coremods.svg"),
            ),
            (
                "status-linked",
                include_bytes!("../../assets/icon-themes/multimc/scalable/status-linked.svg"),
            ),
            (
                "status-locked",
                include_bytes!("../../assets/icon-themes/multimc/scalable/status-locked.svg"),
            ),
            (
                "screenshot-placeholder",
                include_bytes!("../../assets/icon-themes/multimc/scalable/screenshot-placeholder.svg"),
            ),
            ("discord", include_bytes!("../../assets/icon-themes/multimc/scalable/discord.svg")),
            (
                "reddit-alien",
                include_bytes!("../../assets/icon-themes/multimc/scalable/reddit-alien.svg"),
            ),
            ("matrix", include_bytes!("../../assets/icon-themes/breeze_dark/scalable/matrix.svg")),
        ]
    }

    pub(super) fn new(ctx: &Context) -> Self {
        let embedded = Self::glyphs().iter().map(|&(name, bytes)| {
            (name, EmbeddedSvg { bytes, textures: OnceLock::new() })
        }).collect();
        let mut glyphs = Glyphs {
            ctx: ctx.clone(),
            embedded: Arc::new(embedded),
            overrides: HashMap::new(),
            disabled: false,
        };
        let disabled_glyphs = Glyphs { disabled: true, ..glyphs.clone() };
        if let Some(disabled) = Self::load_svg_toned(
            ctx,
            "grass-disabled",
            include_bytes!("../../assets/icons/grass.svg"),
            SvgTone::Grayscale,
        ) {
            glyphs.overrides.insert("grass-disabled", disabled);
        }
        const PIXEL_GLYPHS: &[(&str, &[u8])] = &[
            ("noaccount", include_bytes!("../../assets/icon-themes/noaccount.png")),
            (
                "status-running",
                include_bytes!("../../assets/icon-themes/status-running.png"),
            ),
            (
                "unknown_server",
                include_bytes!("../../assets/icon-themes/multimc/128x128/unknown_server.png"),
            ),
        ];
        for &(name, bytes) in PIXEL_GLYPHS {
            if let Ok(img) = image::load_from_memory(bytes) {
                let rgba = img.into_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                glyphs.overrides.insert(name, ctx.load_texture(name, image, egui::TextureOptions::NEAREST));
            }
        }
        Self {
            base_glyphs: glyphs.clone(),
            disabled_glyphs,
            raster_icons: IconCache::new(MAX_RASTER_ICONS),
            glyphs,
            icon_theme: IconTheme::default(),
            icon_registry: icon_theme::IconThemeRegistry::default(),
            force_icon_reload: false,
            custom: IconCache::new(MAX_CUSTOM_ICONS),
            failed_custom: IconCache::new(MAX_CUSTOM_ICONS * 4),
            account_faces: IconCache::new(MAX_ACCOUNT_FACES),
            failed_account_faces: IconCache::new(MAX_ACCOUNT_FACES),
            icons_folder: None,
            icon_library: None,
            app_window_icon_cache: None,
        }
    }

    pub(super) fn load_svg_toned(ctx: &Context, name: &str, bytes: &[u8], tone: SvgTone) -> Option<TextureHandle> {
        let mut pixmap = Self::rasterize_svg(bytes, 96)?;
        Self::tone_svg(pixmap.data_mut(), tone);
        Some(Self::upload_svg(ctx, name, &pixmap))
    }

    fn upload_svg(ctx: &Context, name: &str, pixmap: &resvg::tiny_skia::Pixmap) -> TextureHandle {
        let image = egui::ColorImage::from_rgba_premultiplied([96, 96], pixmap.data());
        ctx.load_texture(name, image, egui::TextureOptions::LINEAR)
    }

    fn tone_svg(pixels: &mut [u8], tone: SvgTone) {
        match tone {
            SvgTone::Normal => {}
            SvgTone::Grayscale => {
                for rgba in pixels.as_chunks_mut::<4>().0 {
                    let luminance =
                        (11 * u16::from(rgba[0]) + 16 * u16::from(rgba[1]) + 5 * u16::from(rgba[2])) / 32;
                    rgba[..3].fill(luminance as u8);
                }
            }
            SvgTone::Disabled => {
                // Match Qt QCommonStyle::generatedIconPixmap(QIcon::Disabled) grayscale curve
                // so dark-theme disabled icons stay pure neutral gray instead of tinted red/color.
                for rgba in pixels.as_chunks_mut::<4>().0 {
                    let luminance =
                        (11 * u16::from(rgba[0]) + 16 * u16::from(rgba[1]) + 5 * u16::from(rgba[2])) / 32;
                    let alpha = u16::from(rgba[3]);
                    let disabled_gray = ((luminance * 173 + 45 * alpha) / 255).min(alpha) as u8;
                    rgba[..3].fill(disabled_gray);
                }
            }
        }
    }

    fn load_svg_pair(
        ctx: &Context,
        name: &str,
        disabled_name: &str,
        bytes: &[u8],
    ) -> Option<(TextureHandle, TextureHandle)> {
        let mut pixmap = Self::rasterize_svg(bytes, 96)?;
        let normal = Self::upload_svg(ctx, name, &pixmap);
        Self::tone_svg(pixmap.data_mut(), SvgTone::Disabled);
        let disabled = Self::upload_svg(ctx, disabled_name, &pixmap);
        Some((normal, disabled))
    }

    fn load_png_pair(
        ctx: &Context,
        name: &str,
        disabled_name: &str,
        bytes: &[u8],
    ) -> Option<(TextureHandle, TextureHandle)> {
        let mut rgba = image::load_from_memory(bytes).ok()?.into_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        let normal = ctx.load_texture(name, color, egui::TextureOptions::LINEAR);
        for px in rgba.as_chunks_mut::<4>().0 {
            let lum = (11 * u16::from(px[0]) + 16 * u16::from(px[1]) + 5 * u16::from(px[2])) / 32;
            let gray = ((lum * 173 + 45 * 255) / 255) as u8;
            px[..3].fill(gray);
        }
        let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        let disabled = ctx.load_texture(disabled_name, color, egui::TextureOptions::LINEAR);
        Some((normal, disabled))
    }

    fn load_icon_pair(
        &mut self,
        ctx: &Context,
        key: &'static str,
        name: &str,
        format: icon_theme::IconFormat,
        bytes: &[u8],
    ) {
        let disabled_name = format!("{name}-disabled");
        let pair = match format {
            icon_theme::IconFormat::Svg => Self::load_svg_pair(ctx, name, &disabled_name, bytes),
            icon_theme::IconFormat::Png => Self::load_png_pair(ctx, name, &disabled_name, bytes),
        };
        if let Some((normal, disabled)) = pair {
            self.glyphs.overrides.insert(key, normal);
            self.disabled_glyphs.overrides.insert(key, disabled);
        }
    }

    pub(super) fn reload_icon_registry(&mut self, iconthemes_dir: Option<&Path>) {
        self.icon_registry.reload(iconthemes_dir);
        self.force_icon_reload = true;
    }

    pub(super) fn rasterize_svg(bytes: &[u8], side: u32) -> Option<resvg::tiny_skia::Pixmap> {
        let tree = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()).ok()?;
        let size = tree.size();
        if size.width() <= 0.0 || size.height() <= 0.0 {
            return None;
        }
        let mut pixmap = resvg::tiny_skia::Pixmap::new(side, side)?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(side as f32 / size.width(), side as f32 / size.height()),
            &mut pixmap.as_mut(),
        );
        Some(pixmap)
    }

    pub(super) fn set_icon_theme(&mut self, ctx: &Context, setting: &str) {
        let resolved_id = self
            .icon_registry
            .canonical_id(setting)
            .unwrap_or_else(|| "pe_colored".to_owned());
        let theme = IconTheme::from_setting(&resolved_id);
        if theme == self.icon_theme && !self.force_icon_reload {
            return;
        }
        self.force_icon_reload = false;
        self.glyphs.overrides.clone_from(&self.base_glyphs.overrides);
        self.disabled_glyphs.overrides.clear();

        let is_custom = matches!(theme, IconTheme::Custom(_));
        if theme != IconTheme::Colored {
            for &key in icon_theme::ICON_KEYS {
                let payload = if is_custom {
                    self.icon_registry.resolve_icon(&resolved_id, key)
                } else {
                    // Built-ins inherit multimc UI icons from base_glyphs unless overridden directly
                    // (while Legacy loads multimc's full native set directly).
                    icon_theme::lookup_builtin_only(&resolved_id, key)
                };
                let Some(payload) = payload else {
                    continue;
                };
                match payload {
                    #[cfg(target_os = "macos")]
                    icon_theme::IconPayload::MacStock(bytes) => {
                        self.load_icon_pair(
                            ctx, key, &format!("{resolved_id}:{key}:native"),
                            icon_theme::IconFormat::Png, &bytes,
                        );
                    }
                    #[cfg(windows)]
                    icon_theme::IconPayload::WindowsStock(mut pixels) => {
                        let image = egui::ColorImage::from_rgba_premultiplied([16, 16], &pixels);
                        self.glyphs.overrides.insert(key, ctx.load_texture(
                            format!("{resolved_id}:{key}:native"), image, egui::TextureOptions::LINEAR,
                        ));
                        for pixel in pixels.chunks_exact_mut(4) {
                            let lum = (11 * u16::from(pixel[0]) + 16 * u16::from(pixel[1]) + 5 * u16::from(pixel[2])) / 32;
                            let gray = ((lum * 173 + 45 * u16::from(pixel[3])) / 255) as u8;
                            pixel[..3].fill(gray);
                        }
                        let disabled = egui::ColorImage::from_rgba_premultiplied([16, 16], &pixels);
                        self.disabled_glyphs.overrides.insert(key, ctx.load_texture(
                            format!("{resolved_id}:{key}:native-disabled"), disabled, egui::TextureOptions::LINEAR,
                        ));
                    }
                    icon_theme::IconPayload::Static { format, bytes } => {
                        self.load_icon_pair(ctx, key, &format!("{resolved_id}:{key}"), format, bytes);
                    }
                    icon_theme::IconPayload::File { format, path } => {
                        let Ok(bytes) = fs::read(&path) else {
                            continue;
                        };
                        self.load_icon_pair(ctx, key, &format!("custom:{resolved_id}:{key}"), format, &bytes);
                    }
                }
            }
        }
        self.icon_theme = theme;
        ctx.request_repaint();
    }

    pub(super) fn glyph_for(&self, key: &str, enabled: bool) -> Option<&TextureHandle> {
        if !enabled
            && let Some(disabled) = self.disabled_glyphs.get(key)
        {
            return Some(disabled);
        }
        self.glyphs.get(key)
    }

    pub(super) fn clear_custom_cache(&mut self) {
        self.custom.clear();
        self.failed_custom.clear();
        self.icon_library = None;
    }

    pub(super) fn invalidate_account_faces(&mut self) {
        self.account_faces.clear();
        self.failed_account_faces.clear();
    }

    pub(super) fn account_face(
        &mut self,
        ctx: &Context,
        skins_dir: &Path,
        account: &Account,
    ) -> Option<egui::TextureId> {
        let skin = account.skin.as_ref()?;
        let acct_key = account.account_key();
        let path_hint = skin.path.as_deref().unwrap_or_default();
        if path_hint.is_empty() && skin.name.is_empty() {
            return None;
        }
        if let Some((stamp, tex)) = self.account_faces.get(acct_key)
            && stamp.matches(&skin.name, path_hint, &skin.url)
        {
            return Some(tex.id());
        }
        if self
            .failed_account_faces
            .get(acct_key)
            .is_some_and(|stamp| stamp.matches(&skin.name, path_hint, &skin.url))
        {
            return None;
        }
        let stamp = AccountFaceStamp::new(&skin.name, path_hint, &skin.url);

        let resolved = (!path_hint.is_empty())
            .then(|| PathBuf::from(path_hint))
            .filter(|p| p.is_file())
            .or_else(|| {
                (!skin.name.is_empty())
                    .then(|| crate::skins::model::sanitize_skin_stem(&skin.name).ok())
                    .flatten()
                    .map(|stem| skins_dir.join(format!("{stem}.png")))
                    .filter(|p| p.is_file())
            });
        let Some(path) = resolved else {
            self.failed_account_faces
                .insert(acct_key.to_owned(), stamp);
            return None;
        };

        let Ok(skin_img) = crate::skins::model::load_skin_image(&path) else {
            self.failed_account_faces
                .insert(acct_key.to_owned(), stamp);
            return None;
        };
        let face = crate::skins::model::generate_face(&skin_img);
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [face.width() as usize, face.height() as usize],
            face.as_raw(),
        );
        let tex = ctx.load_texture(
            format!("account_face_{acct_key}"),
            color,
            egui::TextureOptions::NEAREST,
        );
        let id = tex.id();
        self.account_faces.insert(acct_key.to_owned(), (stamp, tex));
        Some(id)
    }

    pub(super) fn glyph(&self, ui: &mut Ui, name: &str, size: f32) {
        if let Some(icon) = self.glyphs.get(name) {
            ui.image((icon.id(), vec2(size, size)));
        }
    }

    fn load_custom_instance_icon(&mut self, root: &Path, key: &str) -> Option<image::RgbaImage> {
        let legacy_folder = root.join("icons");
        let folder = self.icons_folder.as_deref().unwrap_or(&legacy_folder);
        if self.icon_library.is_none() {
            self.icon_library = IconLibrary::read(folder.to_owned()).ok();
        }
        let path = self.icon_library.as_ref().and_then(|library| library.path(key)).map(Path::to_owned)
            .or_else(|| {
                if folder == legacy_folder { None } else { custom_icons::find_icon(&legacy_folder, key) }
            })?;
        custom_icons::load_image(&path).ok()
    }

    fn rasterize_icon_data(bytes: &[u8], side: u32) -> Option<egui::IconData> {
        let pixmap = Self::rasterize_svg(bytes, side)?;
        let rgba = pixmap
            .pixels()
            .iter()
            .flat_map(|pixel| {
                let color = pixel.demultiply();
                [color.red(), color.green(), color.blue(), color.alpha()]
            })
            .collect();
        Some(egui::IconData {
            width: side,
            height: side,
            rgba,
        })
    }

    pub(in crate::ui) fn app_window_icon(&mut self) -> Option<Arc<egui::IconData>> {
        if self.app_window_icon_cache.is_none() {
            self.app_window_icon_cache =
                Self::rasterize_icon_data(include_bytes!("../../assets/app-icon.svg"), 64)
                    .map(Arc::new);
        }
        self.app_window_icon_cache.clone()
    }

    pub(super) fn instance_window_icon(&mut self, root: &Path, key: &str) -> Option<egui::IconData> {
        let key = if key == "default" || key.is_empty() { "grass" } else { key };
        if let Some(image) = self.load_custom_instance_icon(root, key) {
            let image = image::DynamicImage::ImageRgba8(image)
                .thumbnail(64, 64).into_rgba8();
            return Some(egui::IconData {
                width: image.width(),
                height: image.height(),
                rgba: image.into_raw(),
            });
        }
        let bytes = Self::glyphs().iter().find(|(name, _)| *name == key)
            .map_or(include_bytes!("../../assets/icons/grass.svg").as_slice(), |(_, svg)| *svg);
        Self::rasterize_icon_data(bytes, 64)
    }

    pub(super) fn instance_icon_texture(
        &mut self,
        ctx: &Context,
        root: &Path,
        key: &str,
        size: f32,
    ) -> Option<egui::TextureId> {
        let key = if key == "default" || key.is_empty() {
            "grass"
        } else {
            key
        };
        if !self.custom.contains_key(key) && !self.failed_custom.contains_key(key) {
            if let Some(rgba) = self.load_custom_instance_icon(root, key) {
                let rgba = bound_custom_icon_rgba(rgba);
                let color = egui::ColorImage::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    rgba.as_raw(),
                );
                self.custom.insert(
                    key.to_owned(),
                    ctx.load_texture(key, color, egui::TextureOptions::LINEAR),
                );
            } else {
                self.failed_custom.insert(key.to_owned(), ());
            }
        }
        if let Some(icon) = self.custom.get(key) {
            return Some(icon.id());
        }
        if let Some(tex_id) = self.load_instance_bitmap_texture(ctx, key, size) {
            return Some(tex_id);
        }
        self.base_glyphs
            .get(key)
            .map(TextureHandle::id)
            .or_else(|| self.custom.get("grass").map(TextureHandle::id))
            .or_else(|| self.base_glyphs.get("grass").map(TextureHandle::id))
    }

    pub(super) fn instance_icon(&mut self, ui: &mut Ui, root: &Path, key: &str, size: f32) {
        let key = if key == "default" || key.is_empty() {
            "grass"
        } else {
            key
        };
        let tex_id = self.instance_icon_texture(ui.ctx(), root, key, size);
        if let Some(icon) = self.custom.get(key) {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
            let source = icon.size_vec2();
            let image_rect = egui::Rect::from_center_size(rect.center(), source * (size / source.x.max(source.y)));
            ui.painter().image(
                icon.id(), image_rect,
                egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE,
            );
            return;
        }
        if let Some(tex_id) = tex_id {
            let image = ui.image((tex_id, vec2(size, size)));
            ui.ctx().accesskit_node_builder(image.id, |node| node.set_hidden());
        } else {
            let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
            draw_prism(ui, rect);
        }
    }

    fn load_instance_bitmap_texture(&mut self, ctx: &Context, key: &str, size: f32) -> Option<egui::TextureId> {
        let dimension = (size * ctx.pixels_per_point()).ceil() as u32;
        let (key, variant, bytes) = instance_icons::bitmap(key, dimension)?;
        let cache_key = (key, variant);
        if let Some(texture) = self.raster_icons.get(&cache_key) {
            return Some(texture.id());
        }
        let image = image::load_from_memory(bytes).ok()?;
        let rgba = image.into_rgba8();
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [rgba.width() as usize, rgba.height() as usize],
            rgba.as_raw(),
        );
        let texture = ctx.load_texture(key, color, egui::TextureOptions::LINEAR);
        let id = texture.id();
        self.raster_icons.insert(cache_key, texture);
        Some(id)
    }
}

pub(super) fn draw_prism(ui: &Ui, rect: egui::Rect) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_svg_pairs_upload_once_on_first_use_and_survive_theme_switches() {
        let ctx = Context::default();
        let mut artwork = Artwork::new(&ctx);
        let initial = ctx.tex_manager().write().take_delta();
        assert!(initial.set.len() < Artwork::glyphs().len());

        let disabled = artwork.glyph_for("creeper", false).unwrap().id();
        let normal = artwork.base_glyphs.get("creeper").unwrap().id();
        assert_ne!(disabled, normal);
        let uploaded = ctx.tex_manager().write().take_delta();
        assert_eq!(uploaded.set.len(), 2);
        assert_eq!(artwork.glyphs.get("creeper").unwrap().id(), normal);
        assert_eq!(artwork.disabled_glyphs.get("creeper").unwrap().id(), disabled);
        assert!(artwork.glyphs.get("missing-glyph").is_none());
        assert!(ctx.tex_manager().write().take_delta().set.is_empty());

        let base = artwork.glyphs.get("new").unwrap().id();
        artwork.set_icon_theme(&ctx, "Simple (Black)");
        assert_ne!(artwork.glyphs.get("new").unwrap().id(), base);
        assert_eq!(artwork.base_glyphs.get("new").unwrap().id(), base);
        artwork.set_icon_theme(&ctx, "Simple (Colored)");
        assert_eq!(artwork.glyphs.get("new").unwrap().id(), base);
    }

    #[test]
    fn paired_svg_textures_match_independent_rasterizations() {
        let ctx = Context::default();
        let artwork = Artwork::new(&ctx);
        for &(name, bytes) in Artwork::glyphs() {
            let normal = artwork.glyphs.get(name).unwrap();
            let disabled = artwork.disabled_glyphs.get(name).unwrap();
            let reference_normal = Artwork::rasterize_svg(bytes, 96).unwrap();
            let mut reference_disabled = Artwork::rasterize_svg(bytes, 96).unwrap();
            for rgba in reference_disabled.data_mut().as_chunks_mut::<4>().0 {
                let luminance = (11 * u16::from(rgba[0]) + 16 * u16::from(rgba[1]) + 5 * u16::from(rgba[2])) / 32;
                let alpha = u16::from(rgba[3]);
                rgba[..3].fill(((luminance * 173 + 45 * alpha) / 255).min(alpha) as u8);
            }
            let delta = ctx.tex_manager().write().take_delta();
            for (handle, reference) in [(normal, reference_normal), (disabled, reference_disabled)] {
                let (_, uploaded) = delta.set.iter().find(|(id, _)| *id == handle.id()).unwrap();
                let expected = egui::ColorImage::from_rgba_premultiplied([96, 96], reference.data());
                assert!(uploaded.image == egui::ImageData::Color(Arc::new(expected)), "{name}");
                assert_eq!(uploaded.options, egui::TextureOptions::LINEAR);
            }
        }
        assert!(Artwork::load_svg_pair(&ctx, "bad", "bad-disabled", b"invalid").is_none());
    }

    #[test]
    fn paired_png_textures_preserve_straight_alpha_and_disabled_gray() -> Result<()> {
        let mut png = std::io::Cursor::new(Vec::new());
        let pixels = [20, 100, 200, 128, 255, 0, 25, 255];
        image::RgbaImage::from_raw(2, 1, pixels.to_vec()).unwrap()
            .write_to(&mut png, image::ImageFormat::Png)?;
        let ctx = Context::default();
        let (normal, disabled) = Artwork::load_png_pair(&ctx, "normal", "disabled", png.get_ref()).unwrap();
        let delta = ctx.tex_manager().write().take_delta();
        let expected = [
            (&normal, pixels),
            (&disabled, [104, 104, 104, 128, 106, 106, 106, 255]),
        ];
        for (handle, rgba) in expected {
            let (_, uploaded) = delta.set.iter().find(|(id, _)| *id == handle.id()).unwrap();
            let expected = egui::ColorImage::from_rgba_unmultiplied([2, 1], &rgba);
            assert!(uploaded.image == egui::ImageData::Color(Arc::new(expected)));
            assert_eq!(uploaded.options, egui::TextureOptions::LINEAR);
        }
        Ok(())
    }

    #[test]
    fn account_face_stamp_matches_without_allocating() {
        let stamp = AccountFaceStamp::new("Alex", "/skins/Alex.png", "https://example.invalid/a");
        assert!(stamp.matches("Alex", "/skins/Alex.png", "https://example.invalid/a"));
        assert!(!stamp.matches("Steve", "/skins/Alex.png", "https://example.invalid/a"));
        assert!(!stamp.matches("Alex", "/skins/Other.png", "https://example.invalid/a"));
        assert!(!stamp.matches("Alex", "/skins/Alex.png", "https://example.invalid/b"));
    }

    #[test]
    fn custom_icon_rgba_downscales_oversized_images_preserving_aspect() {
        let huge = image::RgbaImage::from_pixel(1024, 512, image::Rgba([255, 0, 0, 255]));
        let bounded = bound_custom_icon_rgba(huge);
        assert_eq!(bounded.width(), MAX_CUSTOM_ICON_EDGE);
        assert_eq!(bounded.height(), MAX_CUSTOM_ICON_EDGE / 2);

        let small = image::RgbaImage::from_pixel(64, 48, image::Rgba([0, 255, 0, 255]));
        let unchanged = bound_custom_icon_rgba(small);
        assert_eq!((unchanged.width(), unchanged.height()), (64, 48));
    }
}

