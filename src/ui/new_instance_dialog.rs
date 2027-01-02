use crate::ui::localization::tr;
use super::*;
use crate::instances::InstanceTemplate;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NewInstanceTab {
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

impl NewInstanceTab {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::Import => "Import",
            Self::AtLauncher => "ATLauncher",
            Self::CurseForge => "CurseForge",
            Self::Ftb => "FTB",
            Self::FtbLegacy => "FTB Legacy",
            Self::FtbAppImport => "FTB App Import",
            Self::Modrinth => "Modrinth",
            Self::Technic => "Technic",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ModLoaderChoice {
    None,
    NeoForge,
    Forge,
    Fabric,
    Quilt,
    LiteLoader,
}

impl ModLoaderChoice {
    pub(super) const INSTALLABLE: [Self; 5] = [Self::NeoForge, Self::Forge, Self::Fabric, Self::Quilt, Self::LiteLoader];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::NeoForge => "NeoForge",
            Self::Forge => "Forge",
            Self::Fabric => "Fabric",
            Self::Quilt => "Quilt",
            Self::LiteLoader => "LiteLoader",
        }
    }

    pub(super) fn uid(self) -> Option<&'static str> {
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

pub(super) struct NewForm {
    pub(super) tab: NewInstanceTab,
    pub(super) name: String,
    pub(super) group: String,
    pub(super) icon: String,
    pub(super) icon_customized: bool,
    pub(super) name_customized: bool,
    pub(super) focus_name: bool,
    pub(super) name_selected_once: bool,
    pub(super) last_suggested_name: String,
    pub(super) icon_picker: Option<IconPickerDraft>,

    // Custom tab:
    pub(super) use_instance_template: bool,
    #[cfg(windows)]
    pub(super) template_links: Option<(PathBuf, Arc<std::sync::OnceLock<bool>>)>,
    #[cfg(windows)]
    pub(super) template_shield: Option<egui::TextureHandle>,
    pub(super) version: String,
    pub(super) search: String,
    pub(super) filter_releases: bool,
    pub(super) filter_snapshots: bool,
    pub(super) filter_betas: bool,
    pub(super) filter_alphas: bool,
    pub(super) filter_experiments: bool,

    pub(super) mod_loader: ModLoaderChoice,
    pub(super) loader_version: String,
    // Browsing another loader catalogue does not replace a build the user
    // explicitly chose for this Minecraft version.
    pub(super) chosen_build: Option<(String, ModLoaderChoice, String)>,
    // Refresh resets the list selection, but the draft keeps the user's choice.
    pub(super) version_highlight_cleared: bool,
    pub(super) loader_highlight_cleared: bool,
    pub(super) available_loaders: Vec<minecraft::LoaderVersionInfo>,
    pub(super) loader_search: String,
    pub(super) loaders_loading: bool,
    pub(super) loader_error: Option<String>,
    pub(super) loader_request_id: u64,
    pub(super) selected_inst_dir: String,
    pub(super) dir_unavailable_modal: Option<(String, MessageBoxState)>,

    // Import tab:
    pub(super) archive: Option<ArchiveInput>,
    pub(super) import_location: String,
    pub(super) import_error: Option<String>,

    // Platform search:
    pub(super) platform_search: String,
    pub(super) modrinth: ModpackBrowser,
    pub(super) atl: AtlBrowser,
    pub(super) flame: Result<FlameBrowser, String>,
    pub(super) ftb_app: FtbAppBrowser,
    pub(super) ftb: FtbBrowser,
    pub(super) ftb_legacy: LegacyFtbBrowser,
    pub(super) technic: TechnicBrowser,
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
            name_selected_once: false,
            last_suggested_name: String::new(),
            icon_picker: None,
            use_instance_template: true,
            #[cfg(windows)]
            template_links: None,
            #[cfg(windows)]
            template_shield: None,
            version: String::new(),
            search: String::new(),
            filter_releases: true,
            filter_snapshots: false,
            filter_betas: false,
            filter_alphas: false,
            filter_experiments: false,
            mod_loader: ModLoaderChoice::None,
            loader_version: String::new(),
            chosen_build: None,
            version_highlight_cleared: false,
            loader_highlight_cleared: false,
            available_loaders: Vec::new(),
            loader_search: String::new(),
            loaders_loading: false,
            loader_error: None,
            loader_request_id: 0,
            selected_inst_dir: String::new(),
            dir_unavailable_modal: None,
            archive: None,
            import_location: String::new(),
            import_error: None,
            platform_search: String::new(),
            modrinth: ModpackBrowser::default(),
            atl: AtlBrowser::default(),
            flame: Err(FlameApiError::MissingCredential.to_string()),
            ftb_app: FtbAppBrowser::default(),
            ftb: FtbBrowser::default(),
            ftb_legacy: LegacyFtbBrowser::default(),
            technic: TechnicBrowser::default(),
        }
    }
}

impl NewForm {
    #[cfg(windows)]
    fn template_needs_symlink_permission(&mut self, ctx: &Context, directory: &Path) -> bool {
        if self.template_links.as_ref().is_some_and(|(path, _)| path == directory) {
            return self.template_links.as_ref().and_then(|(_, result)| result.get()).copied() == Some(true);
        }
        let result = Arc::new(std::sync::OnceLock::new());
        self.template_links = Some((directory.to_owned(), Arc::clone(&result)));
        let directory = directory.to_owned();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = result.set(InstanceTemplate::contains_symbolic_link(&directory));
            ctx.request_repaint();
        });
        false
    }

    #[cfg(windows)]
    fn template_shield(&mut self, ctx: &Context) -> Option<egui::TextureId> {
        if self.template_shield.is_none() {
            static ICON: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
            let pixels = ICON.get_or_init(crate::system::display::elevation_shield_pixels).as_ref()?;
            let image = egui::ColorImage::from_rgba_premultiplied([16, 16], pixels);
            self.template_shield = Some(ctx.load_texture("instance-template-shield", image, egui::TextureOptions::LINEAR));
        }
        self.template_shield.as_ref().map(egui::TextureHandle::id)
    }
    pub(super) fn name_input(&mut self, ui: &mut Ui, width: f32) -> Response {
        if !self.name_customized && self.last_suggested_name != self.name {
            self.last_suggested_name.clone_from(&self.name);
            self.name_selected_once = false;
        }
        let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
        let border = ui.visuals().widgets.inactive.bg_stroke;
        let inner_w = (width - 14.0).max(80.0);
        let mut output: Option<egui::text_edit::TextEditOutput> = None;
        egui::Frame::new()
            .fill(base_bg)
            .stroke(border)
            .corner_radius(2.0)
            .inner_margin(Margin {
                left: 6,
                right: 6,
                top: 2,
                bottom: 2,
            })
            .show(ui, |ui| {
                ui.spacing_mut().interact_size.y = 17.0;
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                ui.set_height(17.0);
                output = Some(
                    egui::TextEdit::singleline(&mut self.name)
                        .frame(false)
                        .margin(Margin::ZERO)
                        .desired_width(inner_w)
                        .char_limit(128)
                        .show(ui),
                );
            });
        let mut output = output.expect("name field renders edit");
        if output.response.changed() {
            self.name_customized = true;
        }
        if !ui.is_sizing_pass() {
            let initial_focus = self.focus_name;
            if initial_focus {
                output.response.request_focus();
                self.focus_name = false;
            }
            if !self.name_selected_once && (initial_focus || output.response.gained_focus()) {
                self.name_selected_once = true;
                if !output.response.changed() {
                    use egui::{text::CCursor, text_selection::CCursorRange};
                    output.state.cursor.set_char_range(Some(CCursorRange::two(
                        CCursor::new(0),
                        CCursor::new(self.name.chars().count()),
                    )));
                    output.state.store(ui.ctx(), output.response.id);
                    ui.ctx().request_repaint();
                }
            }
        }
        output.response
    }

    pub(super) fn selected_build(&self) -> Option<(ModLoaderChoice, &str)> {
        if self.mod_loader == ModLoaderChoice::None || self.version.trim().is_empty() {
            return None;
        }
        if let Some((game, loader, build)) = &self.chosen_build
            && game == &self.version && *loader != self.mod_loader
        {
            return Some((*loader, build.as_str()));
        }
        let version = self.loader_version.trim();
        (!version.is_empty()).then_some((self.mod_loader, version))
    }

    pub(super) fn update_custom_name(&mut self) -> bool {
        if self.name_customized {
            return false;
        }
        let version = self.version.trim();
        let suggested = if let Some((loader, _)) = self.selected_build() {
            format!("{version} {}", loader.name())
        } else {
            version.to_owned()
        };
        if self.name == suggested {
            return false;
        }
        self.name = suggested;
        true
    }

    pub(super) fn can_create_custom(&self) -> bool {
        !self.name.trim().is_empty()
            && !self.version.trim().is_empty()
            && (self.mod_loader == ModLoaderChoice::None
                || (!self.loaders_loading
                    && self.loader_error.is_none()
                    && (self.selected_build().is_some()
                        || filter_loader_versions(&self.available_loaders, &self.loader_search).is_empty())))
    }

    pub(super) fn set_archive_input(&mut self, input: ArchiveInput) {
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

    pub(super) fn suggested_icon_texture(&self) -> Option<&TextureHandle> {
        if self.icon_customized {
            return None;
        }
        match self.tab {
            NewInstanceTab::Modrinth => self.modrinth.selected_icon(),
            NewInstanceTab::AtLauncher => self.atl.selected_icon(),
            NewInstanceTab::CurseForge => {
                self.flame.as_ref().ok().and_then(FlameBrowser::selected_icon)
            }
            NewInstanceTab::Ftb => self.ftb.selected_icon(),
            NewInstanceTab::FtbLegacy => self.ftb_legacy.selected_icon(),
            NewInstanceTab::Technic => self.technic.selected_icon(),
            NewInstanceTab::Custom | NewInstanceTab::Import | NewInstanceTab::FtbAppImport => None,
        }
    }

    pub(super) fn suggested_icon_image(&self) -> Option<std::sync::Arc<image::RgbaImage>> {
        if self.icon_customized {
            return None;
        }
        match self.tab {
            NewInstanceTab::Modrinth => self.modrinth.selected_icon_image(),
            NewInstanceTab::AtLauncher => self.atl.selected_icon_image(),
            NewInstanceTab::CurseForge => self
                .flame
                .as_ref()
                .ok()
                .and_then(FlameBrowser::selected_icon_image),
            NewInstanceTab::Ftb => self.ftb.selected_icon_image(),
            NewInstanceTab::FtbLegacy => self.ftb_legacy.selected_icon_image(),
            NewInstanceTab::Technic => self.technic.selected_icon_image(),
            NewInstanceTab::Custom | NewInstanceTab::Import | NewInstanceTab::FtbAppImport => None,
        }
    }
}

impl Launcher {
    pub(super) fn show_instance_template_warning(&mut self, template: Option<&InstanceTemplate>) {
        if let Some(warning) = template.and_then(InstanceTemplate::warning) {
            self.show_error_box("Instance template", MessageBoxIcon::Warning, warning);
        }
    }

    pub(super) fn open_new_instance(&mut self, ctx: &Context, group: String) {
        let version = self.versions.iter()
            .find(|version| version.kind == "release")
            .map(|version| version.id.clone())
            .unwrap_or_default();
        let selected_inst_dir = if !self.preferences.last_used_inst_dir.is_empty()
            && self
                .preferences
                .additional_instance_dirs
                .iter()
                .any(|dir| dir == &self.preferences.last_used_inst_dir)
        {
            self.preferences.last_used_inst_dir.clone()
        } else {
            String::new()
        };
        self.dialog = Some(Dialog::New(Box::new(NewForm {
            group,
            name: version.clone(),
            version,
            selected_inst_dir,
            flame: self.curseforge_client().map(FlameBrowser::new)
                .map_err(|error| format!("{error:#}")),
            ..Default::default()
        })));
        if self.versions.is_empty() {
            self.load_versions(ctx);
        }
    }


    pub(super) fn new_instance(&mut self, ui: &mut Ui, form: &mut NewForm, body_height: f32) -> bool {
        let mut enter = false;
        let mut configure_curseforge = false;
        let theme = &self.active_theme;
        let (highlight_bg, highlight_fg) = theme.highlight_colors();
        let (base_bg, _) = theme.base_colors();
        let frame_border = Stroke::new(1.0_f32, theme.border_color());
        let control_border = Stroke::new(1.0_f32, theme.control_border_color());
        {
            let style = ui.style_mut();
            style
                .text_styles
                .insert(egui::TextStyle::Body, FontId::proportional(12.5));
            style
                .text_styles
                .insert(egui::TextStyle::Button, FontId::proportional(12.5));
            let visuals = &mut style.visuals;
            visuals.selection.bg_fill = highlight_bg;
            visuals.widgets.noninteractive.bg_stroke = frame_border;
            visuals.widgets.inactive.bg_fill = theme.active.button;
            visuals.widgets.inactive.bg_stroke = control_border;
            visuals.widgets.inactive.corner_radius = CornerRadius::same(2);
            visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, highlight_bg);
            visuals.widgets.hovered.corner_radius = CornerRadius::same(2);
            visuals.widgets.active.corner_radius = CornerRadius::same(2);
        }
        let parent_enabled = ui.is_enabled();
        let modal_open = form.dir_unavailable_modal.is_some();
        if modal_open {
            ui.disable();
        }
        let dialog_top = ui.cursor().top();

        // Top Section: 80x80 icon button + Name + Group (+ Location when additional dirs configured)
        ui.horizontal(|ui| {
            let (rect, icon_resp) = ui.allocate_exact_size(vec2(86.0, 86.0), Sense::click());
            icon_resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, icon_resp.enabled(), tr("Choose instance icon")));
            let bg = if icon_resp.hovered() {
                ui.visuals().widgets.hovered.bg_fill
            } else {
                ui.visuals().widgets.inactive.bg_fill
            };
            ui.painter().rect_filled(rect, 3.0, bg);
            ui.painter().rect_stroke(
                rect,
                3.0,
                control_border,
                egui::StrokeKind::Inside,
            );
            let mut icon_child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
            );
            if let Some(tex) = form.suggested_icon_texture() {
                let size = tex.size_vec2();
                let scale = (72.0 / size.x.max(size.y).max(1.0)).min(72.0);
                let draw_size = size * scale;
                let draw_rect = egui::Rect::from_center_size(icon_child.max_rect().center(), draw_size);
                icon_child.painter().image(
                    tex.id(),
                    draw_rect,
                    egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            } else {
                self.artwork
                    .instance_icon(&mut icon_child, &self.store.root, &form.icon, 76.0);
            }
            if icon_resp.clicked() {
                form.icon_picker = self.open_icon_picker(&form.icon);
            }
            icon_resp.on_hover_text(tr("Click to choose icon"));

            ui.add_space(2.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                // Center three header rows beside the instance icon.
                ui.add_space(2.0);
                let label_w = 54.0;
                let field_width = (ui.available_width() - label_w - 6.0).max(90.0);
                // Name row
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let label = ui.add_sized([label_w, 23.0], egui::Label::new(tr("Name:")));
                    let name_edit = form.name_input(ui, field_width).labelled_by(label.id);
                    enter |= pressed_enter(ui, &name_edit);
                });
                // Group row
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let label = ui.add_sized([label_w, 23.0], egui::Label::new(tr("Group:")));
                    let edit = new_instance_group_field(ui, &mut form.group, &self.instances, field_width).labelled_by(label.id);
                    enter |= pressed_enter(ui, &edit);
                });
                // Upstream displays the default location even with no additional folders.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.spacing_mut().interact_size.y = 23.0;
                    let label = ui.add_sized([label_w, 23.0], egui::Label::new(tr("Location:")));
                    let directory = self.store.instances_dir();
                    let location = directory.strip_prefix(&self.store.root).unwrap_or(directory);
                    let default_label = localization::tr_args("Default (%1)", &[&location.to_string_lossy()]);
                    let selected_label = if form.selected_inst_dir.is_empty() {
                        default_label.clone()
                    } else {
                        form.selected_inst_dir.clone()
                    };
                    let response = egui::ComboBox::from_id_salt("new_instance_location")
                        .icon(crate::ui::browser_ui::combo_chevron_icon)
                        .width(field_width)
                        .selected_text(selected_label.clone())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut form.selected_inst_dir,
                                String::new(),
                                &default_label,
                            );
                            for dir in &self.preferences.additional_instance_dirs {
                                ui.selectable_value(&mut form.selected_inst_dir, dir.clone(), dir);
                            }
                        })
                        .response
                        .labelled_by(label.id)
                        .on_hover_text(if form.selected_inst_dir.is_empty() {
                            directory.display().to_string()
                        } else {
                            form.selected_inst_dir.clone()
                        });
                    accessibility::combo_value(&response, &tr("Location:"), &selected_label);
                });
            });
        });

        ui.add_space(5.0);
        ui.separator();
        ui.add_space(5.0);

        // PageContainer Grid: Framed left sidebar spanning down alongside content + footer
        let header_used = (ui.cursor().top() - dialog_top).max(90.0);
        let container_height = (body_height - header_used).max(364.0);
        let footer_height = 29.0;
        let tab_body_height = (container_height - footer_height).max(200.0);

        let mut footer_action = (false, false, false);
        let mut selected_template: Option<PathBuf> = None;

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), container_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                const PAGE_LIST_WIDTH: f32 = 134.0;
                const PAGE_ROW_HEIGHT: f32 = 40.0;
                egui::Frame::new()
                    .fill(base_bg)
                    .stroke(frame_border)
                    .corner_radius(0.0)
                    .inner_margin(Margin::same(1))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            let inner_w = PAGE_LIST_WIDTH - 4.0;
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.set_min_height((container_height - 4.0).max(360.0));
                            let pages = [
                                (NewInstanceTab::Custom, "Custom", "minecraft"),
                                (NewInstanceTab::Import, "Import", "viewfolder"),
                                (NewInstanceTab::AtLauncher, "ATLauncher", "atlauncher"),
                                (NewInstanceTab::CurseForge, "CurseForge", "flame"),
                                (NewInstanceTab::Ftb, "FTB", "ftb_logo"),
                                (NewInstanceTab::FtbLegacy, "FTB Legacy", "ftb_logo"),
                                (NewInstanceTab::FtbAppImport, "FTB App Import", "ftb_logo"),
                                (NewInstanceTab::Modrinth, "Modrinth", "modrinth"),
                                (NewInstanceTab::Technic, "Technic", "technic"),
                            ];
                            let ctx = ui.ctx().clone();
                            let list = ui.make_persistent_id("new_instance_pages");
                            accessibility::container(&ctx, list, egui::accesskit::Role::TabList, &tr("New instance pages"));
                            let mut requested = None;
                            ctx.with_accessibility_parent(list, || {
                            for (index, (tab, name, icon_key)) in pages.iter().copied().enumerate() {
                                let is_selected = form.tab == tab;
                                let (_, rect) = ui.allocate_space(vec2(inner_w, PAGE_ROW_HEIGHT));
                                let resp = ui.interact(rect, list.with(index), Sense::click());
                                let label = tr(name);
                                accessibility::selectable(&resp, egui::accesskit::Role::Tab, &label, is_selected);
                                if resp.clicked() {
                                    resp.request_focus();
                                    requested = Some(index);
                                }
                                if resp.has_focus() {
                                    ctx.memory_mut(|memory| memory.set_focus_lock_filter(resp.id, egui::EventFilter {
                                        vertical_arrows: true, ..Default::default()
                                    }));
                                    let target = ui.input_mut(|input| {
                                        let key = |input: &mut egui::InputState, key| input.consume_key(egui::Modifiers::NONE, key);
                                        if key(input, egui::Key::ArrowUp) { Some(index.saturating_sub(1)) }
                                        else if key(input, egui::Key::ArrowDown) { Some((index + 1).min(pages.len() - 1)) }
                                        else if key(input, egui::Key::Home) { Some(0) }
                                        else if key(input, egui::Key::End) { Some(pages.len() - 1) }
                                        else { None }
                                    });
                                    if let Some(target) = target { requested = Some(target); }
                                }
                                let painter = ui.painter().with_clip_rect(rect);
                                if is_selected {
                                    painter.rect_filled(rect, 0.0, highlight_bg);
                                } else if resp.hovered() {
                                    painter.rect_filled(rect, 0.0, ui.visuals().widgets.hovered.bg_fill);
                                }
                                let icon_rect = egui::Rect::from_min_size(
                                    pos2(rect.left() + 6.0, rect.center().y - 12.0),
                                    vec2(24.0, 24.0),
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
                                    highlight_fg
                                } else {
                                    ui.visuals().text_color()
                                };
                                painter.text(
                                    pos2(rect.left() + 36.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    &label,
                                    FontId::proportional(12.5),
                                    text_color,
                                );
                                accessibility::paint_focus(ui, &resp);
                            }
                            });
                            if let Some(target) = requested {
                                let tab = pages[target].0;
                                ctx.memory_mut(|memory| memory.request_focus(list.with(target)));
                                if form.tab != tab {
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
                    });

                // Right Column: Active Page Content + Right-Aligned Footer
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let right_width = ui.available_width().max(100.0);
                    ui.set_width(right_width);
                    ui.set_max_width(right_width);

                    ui.allocate_ui_with_layout(
                        vec2(right_width, tab_body_height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(right_width);
                            ui.set_max_width(right_width);
                            ui.set_min_height(tab_body_height);
                            ui.set_max_height(tab_body_height);
                            let header_top = ui.cursor().top();
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add_space(4.0);
                            widgets::page_heading_label(ui, form.tab.title());
                            ui.add_space(4.0);
                            let body_height = (tab_body_height - (ui.cursor().top() - header_top)).max(160.0);
                            match form.tab {
                                NewInstanceTab::Custom => {
                                    enter |= self.render_custom_tab(ui, form, body_height);
                                }
                                NewInstanceTab::Import => {
                                    ui.add_space(4.0);
                                    enter |= self.render_import_tab(ui, form);
                                }
                                NewInstanceTab::Modrinth => {
                                    form.modrinth.show(ui, &self.tx, &mut form.platform_search, body_height);
                                    if !form.name_customized {
                                        form.name = form.modrinth.selection()
                                            .map(|(project, _)| project.title.clone())
                                            .unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::AtLauncher => {
                                    form.atl.show(ui, &self.tx, &mut form.platform_search, body_height);
                                    if !form.name_customized {
                                        form.name = form.atl.selection()
                                            .map(|(pack, _)| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::CurseForge => match &mut form.flame {
                                    Ok(browser) => {
                                        browser.show(ui, &self.tx, &mut form.platform_search, body_height);
                                        if !form.name_customized {
                                            form.name = browser.selected_pack()
                                                .map(|(project, _)| project.name.clone())
                                                .unwrap_or_default();
                                        }
                                    }
                                    Err(error) => {
                                        ui.add_space(6.0);
                                        ui.label(error.as_str());
                                        ui.add_space(6.0);
                                        configure_curseforge = ui.button(tr("Open Services Settings")).clicked();
                                    }
                                },
                                NewInstanceTab::FtbAppImport => {
                                    let folder_icon = self.artwork.glyphs.get("viewfolder");
                                    if form.ftb_app.show(ui, &self.tx, &mut form.platform_search,
                                        &mut self.preferences.ftb_app_instances_path, folder_icon, body_height)
                                    {
                                        self.save_preferences();
                                    }
                                    if !form.name_customized {
                                        form.name = form.ftb_app.selection()
                                            .map(|pack| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::Ftb => {
                                    form.ftb.show(ui, &self.tx, &mut form.platform_search, body_height);
                                    if !form.name_customized {
                                        form.name = form.ftb.selection()
                                            .map(|(pack, _)| pack.display_name()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::FtbLegacy => {
                                    form.ftb_legacy.show(ui, &mut self.artwork, &self.tx, &self.store.root, &mut form.platform_search, body_height);
                                    if !form.name_customized {
                                        form.name = form.ftb_legacy.install_selection()
                                            .map(|(pack, _)| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                                NewInstanceTab::Technic => {
                                    form.technic.show(ui, &self.tx, &mut form.platform_search,
                                        &self.preferences.technic_client_id, body_height);
                                    if !form.name_customized {
                                        form.name = form.technic.install_selection()
                                            .map(|(pack, _)| pack.name.clone()).unwrap_or_default();
                                    }
                                }
                            }
                        },
                    );

                    if configure_curseforge {
                        return;
                    }

                    let ready = self.modpack_install.is_none() && match form.tab {
                        NewInstanceTab::Custom => form.can_create_custom(),
                        NewInstanceTab::Import => form.archive.is_some(),
                        NewInstanceTab::Modrinth => form.modrinth.selection().is_some(),
                        NewInstanceTab::AtLauncher => form.atl.install_selection().is_some(),
                        NewInstanceTab::CurseForge => form.flame.as_ref().ok().and_then(FlameBrowser::selected_pack).is_some(),
                        NewInstanceTab::FtbAppImport => form.ftb_app.selection().is_some(),
                        NewInstanceTab::Ftb => form.ftb.selection().is_some(),
                        NewInstanceTab::FtbLegacy => form.ftb_legacy.install_selection().is_some(),
                        NewInstanceTab::Technic => form.technic.install_selection().is_some(),
                    };

                    let footer_loading: Option<std::borrow::Cow<'static, str>> = match form.tab {
                        NewInstanceTab::Modrinth => form.modrinth.loading_status().map(Into::into),
                        NewInstanceTab::CurseForge => form
                            .flame
                            .as_ref()
                            .ok()
                            .and_then(FlameBrowser::loading_status)
                            .map(Into::into),
                        NewInstanceTab::AtLauncher => form.atl.loading_status().map(Into::into),
                        NewInstanceTab::Ftb => form.ftb.loading_status().map(Into::into),
                        NewInstanceTab::FtbLegacy => form.ftb_legacy.loading_status().map(Into::into),
                        NewInstanceTab::FtbAppImport => form.ftb_app.loading_status().map(Into::into),
                        NewInstanceTab::Technic => form.technic.loading_status().map(Into::into),
                        NewInstanceTab::Custom | NewInstanceTab::Import => None,
                    };

                    ui.add_space(5.0);
                    footer_action = ui.allocate_ui_with_layout(
                        vec2(right_width, 24.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let directory = self.instance_template_directory().filter(|path| path.is_dir());
                            #[cfg(windows)]
                            let symlink_warning = directory.as_deref()
                                .is_some_and(|directory| form.template_needs_symlink_permission(ui.ctx(), directory));
                            #[cfg(not(windows))]
                            let symlink_warning = false;
                            #[cfg(windows)]
                            let icon = symlink_warning.then(|| form.template_shield(ui.ctx())).flatten();
                            #[cfg(not(windows))]
                            let icon = None;
                            let mut selected = directory.is_some() && form.use_instance_template;
                            let response = ui.add_enabled_ui(directory.is_some(), |ui| {
                                super::widgets::prism_checkbox_with_icon(ui, &mut selected, "Use instance template", icon)
                            }).inner;
                            if response.changed() {
                                form.use_instance_template = selected;
                            }
                            if directory.is_none() {
                                response.on_disabled_hover_text(tr("Template directory does not exist."));
                            } else if symlink_warning {
                                response.on_hover_text(tr("On Windows, symbolic links may require permission to create."));
                            }
                            selected_template = directory;
                            if let Some(status) = footer_loading.as_deref() {
                                let buttons_w = 78.0 * 3.0 + 6.0 * 2.0 + 8.0;
                                let status_w = (ui.available_width() - buttons_w).max(0.0);
                                ui.allocate_ui_with_layout(
                                    vec2(status_w, 24.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.set_max_width(status_w);
                                        ui.shrink_clip_rect(ui.max_rect());
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.add(egui::Spinner::new().size(15.0));
                                        ui.add(egui::Label::new(tr(&status)).truncate());
                                    },
                                );
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.spacing_mut().button_padding = vec2(8.0, 4.0);
                                let btn_size = vec2(78.0, 24.0);
                                let help = ui.add(egui::Button::new(tr("Help")).min_size(btn_size)).clicked();
                                let cancel = ui.add(egui::Button::new(tr("Cancel")).min_size(btn_size)).clicked();
                                let ok = ui
                                    .add_enabled(ready, egui::Button::new(tr("OK")).min_size(btn_size))
                                    .clicked();
                                (help, cancel, ok && ready)
                            })
                            .inner
                        },
                    ).inner;
                });
            },
        );

        if configure_curseforge && !ui.is_sizing_pass() {
            self.settings_backup = Some(self.preferences.clone());
            self.dialog = Some(Dialog::Settings(SettingPage::Services));
            return false;
        }

        let ready = self.modpack_install.is_none() && match form.tab {
            NewInstanceTab::Custom => form.can_create_custom(),
            NewInstanceTab::Import => form.archive.is_some(),
            NewInstanceTab::Modrinth => form.modrinth.selection().is_some(),
            NewInstanceTab::AtLauncher => form.atl.install_selection().is_some(),
            NewInstanceTab::CurseForge => form.flame.as_ref().ok().and_then(FlameBrowser::selected_pack).is_some(),
            NewInstanceTab::FtbAppImport => form.ftb_app.selection().is_some(),
            NewInstanceTab::Ftb => form.ftb.selection().is_some(),
            NewInstanceTab::FtbLegacy => form.ftb_legacy.install_selection().is_some(),
            NewInstanceTab::Technic => form.technic.install_selection().is_some(),
        };
        let template = selected_template.filter(|_| form.use_instance_template).map(InstanceTemplate::new);
        let (help, cancel, ok) = footer_action;

        if help {
            let url = match form.tab {
                NewInstanceTab::Modrinth => "https://prismlauncher.org/wiki/help-pages/Modrinth-platform",
                NewInstanceTab::AtLauncher => "https://prismlauncher.org/wiki/help-pages/ATL-platform",
                NewInstanceTab::CurseForge => "https://prismlauncher.org/wiki/help-pages/Flame-platform",
                NewInstanceTab::FtbAppImport => "https://prismlauncher.org/wiki/help-pages/FTB-import",
                NewInstanceTab::Ftb => "https://prismlauncher.org/wiki/help-pages/FTB-platform",
                NewInstanceTab::FtbLegacy => "https://prismlauncher.org/wiki/help-pages/FTB-legacy",
                NewInstanceTab::Technic => "https://prismlauncher.org/wiki/help-pages/Technic-platform",
                NewInstanceTab::Custom => "https://prismlauncher.org/wiki/help-pages/Vanilla-platform",
                NewInstanceTab::Import => "https://prismlauncher.org/wiki/help-pages/Zip-import",
            };
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
        if cancel {
            return false;
        }
        let mut keep_open = true;
        if parent_enabled && !modal_open && (ok || ready && enter) && !ui.is_sizing_pass() {
            let custom_dir = form.selected_inst_dir.trim();
            let target_store = if custom_dir.is_empty() {
                self.store.for_location(self.store.instances_dir())
            } else {
                self.store.for_location(Path::new(custom_dir))
            };
            if target_store.is_err() {
                form.dir_unavailable_modal =
                    Some((custom_dir.to_owned(), MessageBoxState::default()));
            } else {
                let target_store = target_store.expect("checked instance directory");
                let target_dir = Some(target_store.instances_dir().to_owned());
                let group_changed = self.preferences.last_new_instance_group != form.group;
                if group_changed {
                    self.preferences.last_new_instance_group.clone_from(&form.group);
                }
                let dir_changed = self.preferences.last_used_inst_dir != form.selected_inst_dir;
                if dir_changed {
                    self.preferences.last_used_inst_dir.clone_from(&form.selected_inst_dir);
                }
                if group_changed || dir_changed {
                    self.save_preferences();
                }

                if form.tab == NewInstanceTab::Import {
                    let Some(input) = form.archive.take() else {
                        return true;
                    };
                    let name = form.name.trim().to_owned();
                    let group = form.group.clone();
                    let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
                    match input {
                        ArchiveInput::Local(path) => self.start_local_import(ui.ctx(), path, name, group, icon, template, target_dir),
                        ArchiveInput::Remote(url) => self.confirm_remote_import(url, name, group, icon, template, target_dir),
                        ArchiveInput::CurseForge { project_id, file_id } => {
                            let name = if form.name_customized { name } else { String::new() };
                            self.import_curseforge_link(ui.ctx(), project_id, file_id, name, group, icon, template, target_dir);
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
                    let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
                    let cached_icon = form.suggested_icon_image();
                    self.start_modrinth_install(
                        ui.ctx(),
                        modpack_install::PackInstallSelection { name, group: form.group.clone(), icon, cached_icon, template, target_dir },
                        project,
                        version,
                    );
                    return false;
                }
                if form.tab == NewInstanceTab::CurseForge {
                    let Some((project, version)) = form.flame.as_ref().ok().and_then(FlameBrowser::selected_pack) else {
                        return true;
                    };
                    let name = if form.name.trim().is_empty() {
                        project.name.clone()
                    } else {
                        form.name.trim().to_owned()
                    };
                    let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
                    let cached_icon = form.suggested_icon_image();
                    self.start_curseforge_install(
                        ui.ctx(),
                        modpack_install::PackInstallSelection { name, group: form.group.clone(), icon, cached_icon, template, target_dir },
                        project,
                        version,
                    );
                    return false;
                }
                if form.tab == NewInstanceTab::AtLauncher {
                    let Some((pack, release, source)) = form.atl.install_selection() else { return true };
                    let name = if form.name.trim().is_empty() { pack.name.clone() } else { form.name.trim().to_owned() };
                    let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
                    let suggested_icon = form.suggested_icon_image();
                    self.start_atlauncher_install(
                        ui.ctx(),
                        modpack_install::AtLauncherInstallRequest {
                            name,
                            group: form.group.clone(),
                            icon,
                            pack: pack.clone(),
                            release: release.clone(),
                            source: source.clone(),
                            suggested_icon,
                            template,
                            target_dir,
                        },
                    );
                    return false;
                }
                if form.tab == NewInstanceTab::FtbAppImport {
                    let Some(pack) = form.ftb_app.selection() else { return true };
                    let name = if form.name.trim().is_empty() { pack.name.clone() } else { form.name.trim().to_owned() };
                    let icon = form.icon_customized.then(|| form.icon.clone());
                    self.start_ftb_app_import(ui.ctx(), pack.clone(), name, form.group.clone(), icon, template, target_dir);
                    return false;
                }
                if form.tab == NewInstanceTab::Ftb {
                    let Some((pack, release)) = form.ftb.selection() else { return true };
                    let name = if form.name.trim().is_empty() { pack.name.clone() } else { form.name.trim().to_owned() };
                    let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
                    let cached_icon = form.suggested_icon_image();
                    self.start_ftb_install(
                        ui.ctx(),
                        modpack_install::PackInstallSelection { name, group: form.group.clone(), icon, cached_icon, template, target_dir },
                        pack.clone(),
                        release.clone(),
                    );
                    return false;
                }
                if form.tab == NewInstanceTab::FtbLegacy {
                    let Some((pack, version)) = form.ftb_legacy.install_selection() else { return true };
                    let name = if form.name.trim().is_empty() {
                        pack.name.clone()
                    } else {
                        form.name.trim().to_owned()
                    };
                    let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
                    let cached_icon = form.suggested_icon_image();
                    self.start_legacy_ftb_install(
                        ui.ctx(),
                        modpack_install::PackInstallSelection { name, group: form.group.clone(), icon, cached_icon, template, target_dir },
                        pack.clone(),
                        version.to_owned(),
                    );
                    return false;
                }
                if form.tab == NewInstanceTab::Technic {
                    let Some((pack, version)) = form.technic.install_selection() else { return true };
                    let name = if form.name.trim().is_empty() { pack.name.clone() } else { form.name.trim().to_owned() };
                    let icon = if form.icon_customized { form.icon.clone() } else { Default::default() };
                    let cached_icon = form.suggested_icon_image();
                    self.start_technic_install(
                        ui.ctx(),
                        modpack_install::PackInstallSelection { name, group: form.group.clone(), icon, cached_icon, template, target_dir },
                        pack.clone(),
                        version.to_owned(),
                    );
                    return false;
                }

                let loader = form.selected_build()
                    .and_then(|(loader, build)| loader.uid().map(|uid| (uid, build)));
                let result = target_store.with_instance_template(template.clone()).create_with_loader(
                        form.name.trim(), &form.group, form.version.trim(), &form.icon, loader, None,
                    );
                match result {
                    Ok(instance) => {
                        self.reload();
                        self.select(instance.id.clone());
                        self.flash = format!("Added {}.", instance.name);
                        self.download_created_instance(ui.ctx(), &instance);
                        self.show_instance_template_warning(template.as_ref());
                        keep_open = false;
                    }
                    Err(error) => {
                        self.show_error(error);
                    }
                }
            }
        }

        if let Some((dir, mut msg_state)) = form.dir_unavailable_modal.take() {
            let spec = MessageBoxSpec::warning(
                "new-instance-directory-unavailable",
                "Directory unavailable",
                format!(
                    "The instance directory \"{dir}\" is no longer accessible. Please choose another location."
                ),
            )
            .with_buttons([MessageButton::ok()])
            .with_default("ok");
            if show_embedded_message_modal_with_enabled(
                ui.ctx(),
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut msg_state,
                parent_enabled,
            ) == MessageBoxResult::Pending
            {
                form.dir_unavailable_modal = Some((dir, msg_state));
            }
        }
        keep_open
    }

    pub(super) fn render_custom_tab(&mut self, ui: &mut Ui, form: &mut NewForm, body_height: f32) -> bool {
        let top = ui.cursor().top();
        ui.spacing_mut().item_spacing.y = 0.0;
        let frame_avail = (body_height - (ui.cursor().top() - top)).max(0.0);
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        egui::Frame::new()
            .fill(ui.visuals().panel_fill)
            .stroke(border)
            .corner_radius(0.0)
            .inner_margin(Margin::same(7))
            .show(ui, |ui| {
                let content_height = (frame_avail - 16.0).max(0.0);
                ui.set_min_height(content_height);
                let section_height = ((content_height - 16.0) * 0.5).clamp(158.0, 280.0);
                egui::ScrollArea::vertical()
                    .id_salt("new_instance_custom_scroll")
                    .auto_shrink([false, false])
                    .min_scrolled_height(content_height)
                    .max_height(content_height.min(ui.available_height()))
                    .show(ui, |ui| self.render_custom_selection(ui, form, section_height))
                    .inner
            })
            .inner
    }

    pub(super) fn render_custom_selection(&mut self, ui: &mut Ui, form: &mut NewForm, section_height: f32) -> bool {
        if form.loader_request_id == 0
            && !self.versions.is_empty()
            && !form.version.trim().is_empty()
            && form.mod_loader.uid().is_some()
            && !ui.is_sizing_pass()
        {
            self.load_loaders(ui.ctx(), form);
        }
        let mut enter = false;
        let star_tex_id = self.artwork.glyphs.get("star").map(|t| t.id());
        const PANEL_WIDTH: f32 = 108.0;
        let content_width = (ui.available_width() - 2.0).max(290.0);
        let right_pitch_gap = ((section_height - 156.0) / 8.0).clamp(2.0, 5.0);
        ui.spacing_mut().item_spacing.y = 0.0;

        // Top Section: Minecraft VersionSelectWidget + Filter QGroupBox + Refresh
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let table_width = (content_width - PANEL_WIDTH - 6.0).max(170.0);
            let visible: Vec<usize> = self.filter_versions(form);
            let latest_release_id = self
                .versions
                .iter()
                .find(|v| v.kind == "release")
                .map(|v| v.id.as_str());
            let prev_version = form.version.clone();
            let mut new_selection = String::new();

            let outcome = Self::render_version_select_widget(
                ui,
                VersionSelectSpec {
                    id_salt: "custom_versions_table",
                    accessible_name: "Minecraft versions",
                    width: table_width,
                    section_height,
                    loading: self.versions_loading,
                    error: self.version_error.as_deref(),
                    empty_message: "No versions are currently available.",
                    star_tex_id,
                    allow_manual_entry: self.version_error.is_some() && self.versions.is_empty(),
                    scroll_to_selection: false,
                },
                if form.version_highlight_cleared { &mut new_selection } else { &mut form.version },
                &mut form.search,
                visible.len(),
                |idx| {
                    let v = &self.versions[visible[idx]];
                    VersionTableCell {
                        version: &v.id,
                        release_time: &v.release_time,
                        kind: &v.kind,
                        recommended: latest_release_id == Some(v.id.as_str()),
                        installed: false,
                    }
                },
            );
            if !new_selection.is_empty() {
                form.version = new_selection;
                form.version_highlight_cleared = false;
            }
            enter |= outcome.manual_enter;
            if outcome.retry_clicked {
                self.load_versions(ui.ctx());
            }
            // Filter QGroupBox + Refresh Column
            let mut filters_changed = false;
            ui.vertical(|ui| {
                ui.set_width(PANEL_WIDTH);
                ui.spacing_mut().item_spacing.y = 0.0;
                let col_top = ui.cursor().top();
                prism_group_box(ui, "Filter", PANEL_WIDTH, right_pitch_gap, |ui| {
                    filters_changed |= prism_checkbox(ui, &mut form.filter_releases, "Releases").changed();
                    filters_changed |= prism_checkbox(ui, &mut form.filter_snapshots, "Snapshots").changed();
                    filters_changed |= prism_checkbox(ui, &mut form.filter_betas, "Betas").changed();
                    filters_changed |= prism_checkbox(ui, &mut form.filter_alphas, "Alphas").changed();
                    filters_changed |= prism_checkbox(ui, &mut form.filter_experiments, "Experiments").changed();
                });
                let spacer = (col_top + section_height - ui.cursor().top() - 23.0).max(5.0);
                ui.add_space(spacer);
                if ui
                    .add_sized([PANEL_WIDTH, 23.0], egui::Button::new(tr("Refresh")))
                    .clicked()
                {
                    form.version_highlight_cleared = true;
                    self.load_versions(ui.ctx());
                }
            });
            if !self.versions.is_empty() {
                let visible = if filters_changed || outcome.search_changed { self.filter_versions(form) } else { visible };
                let selected_is_visible = visible.iter().any(|&idx| self.versions[idx].id == form.version);
                if !selected_is_visible || outcome.search_changed && !form.search.is_empty() {
                    // Removing the selected type in a Qt list moves the cursor to the
                    // next surviving row, or to the last one if the tail disappeared.
                    let previous = self.versions.iter().position(|v| v.id == form.version);
                    let next = if filters_changed && !outcome.search_changed && let Some(index) = previous {
                        visible.iter().find(|&&i| i > index).or_else(|| visible.last())
                    } else {
                        visible.first()
                    };
                    form.version = next.map(|&idx| self.versions[idx].id.clone()).unwrap_or_default();
                }
            }
            if form.version != prev_version {
                form.chosen_build = None;
                form.version_highlight_cleared = false;
                ui.ctx().request_repaint();
                if form.mod_loader.uid().is_some() {
                    self.load_loaders(ui.ctx(), form);
                }
            }
        });

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        // Bottom Section: Mod Loader VersionSelectWidget + Mod Loader QGroupBox + Refresh
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let table_width = (content_width - PANEL_WIDTH - 6.0).max(170.0);
            let visible_loaders: Vec<usize> = if form.mod_loader == ModLoaderChoice::None
                || form.version.trim().is_empty()
            {
                Vec::new()
            } else {
                filter_loader_versions(&form.available_loaders, &form.loader_search)
            };
            let empty_msg = if form.version.trim().is_empty() {
                "No Minecraft version is selected.".to_owned()
            } else if form.mod_loader == ModLoaderChoice::None {
                "No mod loader is selected.".to_owned()
            } else {
                format!(
                    "No versions are currently available for Minecraft {}",
                    form.version.trim()
                )
            };

            let mut new_selection = String::new();
            let loader_outcome = Self::render_version_select_widget(
                ui,
                VersionSelectSpec {
                    id_salt: "custom_loader_versions_table",
                    accessible_name: "Mod loader versions",
                    width: table_width,
                    section_height,
                    loading: form.loaders_loading,
                    error: form.loader_error.as_deref(),
                    empty_message: &empty_msg,
                    star_tex_id,
                    allow_manual_entry: false,
                    scroll_to_selection: false,
                },
                if form.loader_highlight_cleared { &mut new_selection } else { &mut form.loader_version },
                &mut form.loader_search,
                visible_loaders.len(),
                |idx| {
                    let info = &form.available_loaders[visible_loaders[idx]];
                    VersionTableCell {
                        version: &info.version,
                        release_time: &info.release_time,
                        kind: &info.kind,
                        recommended: info.recommended,
                        installed: false,
                    }
                },
            );
            if !new_selection.is_empty() {
                form.loader_version = new_selection;
                form.loader_highlight_cleared = false;
            }
            if loader_outcome.row_chosen && !form.loader_version.is_empty() {
                form.chosen_build = Some((form.version.clone(), form.mod_loader, form.loader_version.clone()));
            }
            if loader_outcome.search_changed {
                form.chosen_build = None;
                form.loader_highlight_cleared = false;
                let updated = filter_loader_versions(&form.available_loaders, &form.loader_search);
                form.loader_version = updated
                    .first()
                    .map(|&idx| form.available_loaders[idx].version.clone())
                    .unwrap_or_default();
            }


            // Mod Loader QGroupBox + Refresh Column
            ui.vertical(|ui| {
                ui.set_width(PANEL_WIDTH);
                ui.spacing_mut().item_spacing.y = 0.0;
                let col_top = ui.cursor().top();
                prism_group_box(ui, "Mod Loader", PANEL_WIDTH, right_pitch_gap, |ui| {
                    for loader in std::iter::once(ModLoaderChoice::None).chain(ModLoaderChoice::INSTALLABLE) {
                        let prev = form.mod_loader;
                        if prism_radio(ui, &mut form.mod_loader, loader, loader.name()).changed()
                            && form.mod_loader != prev
                        {
                            self.load_loaders(ui.ctx(), form);
                        }
                    }
                });
                let spacer = (col_top + section_height - ui.cursor().top() - 23.0).max(5.0);
                ui.add_space(spacer);
                let can_refresh = !form.loaders_loading
                    && form.mod_loader.uid().is_some()
                    && !form.version.trim().is_empty();
                let mut refresh_clicked = false;
                ui.add_enabled_ui(can_refresh, |ui| {
                    refresh_clicked = ui
                        .add_sized([PANEL_WIDTH, 23.0], egui::Button::new(tr("Refresh")))
                        .clicked();
                });
                if refresh_clicked || loader_outcome.retry_clicked {
                    form.loader_highlight_cleared = true;
                    self.request_loader_versions(ui.ctx(), form);
                }
            });
        });

        if form.update_custom_name() {
            ui.ctx().request_repaint();
        }
        enter
    }

    pub(super) fn render_version_select_widget<'a>(
        ui: &mut Ui,
        spec: VersionSelectSpec<'_>,
        selected_version: &mut String,
        search: &mut String,
        row_count: usize,
        row_at: impl Fn(usize) -> VersionTableCell<'a>,
    ) -> VersionSelectOutcome {
        let VersionSelectSpec {
            id_salt,
            accessible_name,
            width,
            section_height,
            loading,
            error,
            empty_message,
            star_tex_id,
            allow_manual_entry,
            scroll_to_selection,
        } = spec;
        const HEADER_H: f32 = 21.0;
        const ROW_H: f32 = 19.0;
        const SEARCH_H: f32 = 23.0;
        const ICON_SLOT_W: f32 = 20.0;

        let mut outcome = VersionSelectOutcome::default();
        let search_id = Id::new(format!("{id_salt}_search"));
        let list_id = ui.make_persistent_id((id_salt, "accessible_versions"));
        let scroll_reset_id = Id::new((id_salt, "scroll_reset"));
        let reset_scroll = ui
            .ctx()
            .data_mut(|d| d.get_temp::<bool>(scroll_reset_id).unwrap_or(false));
        if reset_scroll {
            ui.ctx().data_mut(|d| d.insert_temp(scroll_reset_id, false));
        }

        let mut key_selected: Option<String> = None;
        let mut key_target_idx = None;
        let row_focused = ui.ctx().memory(|memory| memory.has_focus(list_id.with(selected_version.as_str())));
        if ui.is_enabled() && row_count > 0 && (row_focused || ui.ctx().memory(|m| m.has_focus(search_id))) {
            let mut arrow_delta: isize = 0;
            ui.ctx().input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    arrow_delta = 1;
                } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    arrow_delta = -1;
                }
            });
            if arrow_delta != 0 {
                let current_idx = (0..row_count).find(|&idx| row_at(idx).version == *selected_version);
                let next_idx = match current_idx {
                    Some(idx) => (idx as isize + arrow_delta).clamp(0, row_count as isize - 1) as usize,
                    None => 0,
                };
                let next_ver = row_at(next_idx).version.to_owned();
                outcome.row_chosen = true;
                if *selected_version != next_ver {
                    *selected_version = next_ver.clone();
                    key_selected = Some(next_ver);
                    key_target_idx = Some(next_idx);
                }
            }
        }

        let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
        let win11 = theme.uses_windows11_controls();
        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        let header_bg = theme.table_header_fill();
        let frame_corner = if win11 { 4.0 } else { 0.0 };
        let hdr_corner = if win11 {
            egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }
        } else {
            egui::CornerRadius::ZERO
        };
        let table_height = (section_height - SEARCH_H - 7.0).max(106.0);

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            ui.set_width(width);
            egui::Frame::new()
                .fill(base_bg)
                .stroke(border)
                .corner_radius(frame_corner)
                .inner_margin(Margin::ZERO)
                .show(ui, |ui| {
                    let inner_w = (width - 2.0).max(120.0);
                    let scroll_reserve = if row_count > 0 { 12.0_f32 } else { 0.0 };
                    let released_w = 82.0_f32.min(inner_w * 0.24);
                    let type_w = 68.0_f32.min(inner_w * 0.18);
                    let version_w = (inner_w - released_w - type_w - scroll_reserve).max(60.0);

                    ui.set_width(inner_w);
                    ui.set_min_height((table_height - 2.0).max(80.0));
                    ui.spacing_mut().item_spacing.y = 0.0;

                    // Header Strip (Version | Released | Type)
                    let (header_rect, _) =
                        ui.allocate_exact_size(vec2(inner_w, HEADER_H), Sense::hover());
                    let col0_x = header_rect.left();
                    let col1_x = col0_x + version_w;
                    let col2_x = col1_x + released_w;
                    {
                        let hp = ui.painter().with_clip_rect(header_rect);
                        hp.rect_filled(header_rect, hdr_corner, header_bg);
                        hp.hline(header_rect.x_range(), header_rect.bottom(), border);
                        let div_y = (header_rect.top() + 3.0)..=(header_rect.bottom() - 3.0);
                        hp.vline(col1_x, div_y.clone(), border);
                        hp.vline(col2_x, div_y, border);
                        let header_fg = ui.visuals().text_color();
                        let font = FontId::proportional(12.5);
                        for (x, max_x, title) in [
                            (col0_x, col1_x - 4.0, "Version"),
                            (col1_x, col2_x - 4.0, "Released"),
                            (col2_x, (col2_x + type_w - 2.0).max(col2_x + 40.0).min(header_rect.right() - 2.0), "Type"),
                        ] {
                            let clip = egui::Rect::from_min_max(
                                pos2(x, header_rect.top()),
                                pos2(max_x.max(x + 1.0), header_rect.bottom()),
                            );
                            ui.painter().with_clip_rect(clip).text(
                                pos2(x + 6.0, header_rect.center().y),
                                Align2::LEFT_CENTER,
                                tr(title),
                                font.clone(),
                                header_fg,
                            );
                        }
                    }

                    let body_h = (table_height - HEADER_H - 2.0).max(60.0);
                    let mut clicked: Option<String> = None;

                    if row_count == 0 {
                        let (body_rect, _) =
                            ui.allocate_exact_size(vec2(inner_w, body_h), Sense::hover());
                        if let Some(err) = error {
                            let mut err_ui = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(body_rect.shrink(8.0))
                                    .layout(Layout::top_down(Align::Center)),
                            );
                            err_ui.colored_label(ui.visuals().error_fg_color, err);
                            err_ui.add_space(4.0);
                            let retry_text = if allow_manual_entry {
                                "Retry loading Minecraft versions"
                            } else {
                                "Retry"
                            };
                            if err_ui.button(retry_text).clicked() {
                                outcome.retry_clicked = true;
                            }
                            if allow_manual_entry {
                                err_ui.add_space(4.0);
                                err_ui.horizontal(|ui| {
                                    ui.label(tr("Version:"));
                                    let edit = ui.add(
                                        egui::TextEdit::singleline(selected_version)
                                            .hint_text(tr("e.g. 1.21.4")),
                                    );
                                    outcome.manual_enter |= pressed_enter(ui, &edit);
                                });
                            }
                        } else if !loading {
                            paint_info_label(ui, body_rect, base_bg, empty_message, 16.5);
                        }
                    } else {
                        let mut scroll = egui::ScrollArea::vertical()
                            .id_salt(id_salt)
                            .max_height(body_h)
                            .min_scrolled_height(body_h)
                            .auto_shrink([false, false]);
                        if reset_scroll {
                            scroll = scroll.vertical_scroll_offset(0.0);
                        }
                        if let Some(index) = key_target_idx {
                            scroll = scroll.vertical_scroll_offset((index as f32 * ROW_H - body_h * 0.5).max(0.0));
                        }
                        let ctx = ui.ctx().clone();
                        accessibility::container(&ctx, list_id, egui::accesskit::Role::ListBox, &tr(accessible_name));
                        ctx.with_accessibility_parent(list_id, || scroll.show_rows(ui, ROW_H, row_count, |ui, range| {
                            ui.set_width(inner_w);
                            for idx in range {
                                let cell = row_at(idx);
                                let is_selected = *selected_version == cell.version;
                                let (_, row_rect) = ui.allocate_space(vec2(ui.available_width(), ROW_H));
                                let resp = ui.interact(row_rect, list_id.with(cell.version), Sense::click());
                                accessibility::selectable(&resp, egui::accesskit::Role::ListBoxOption, cell.version, is_selected);
                                ctx.accesskit_node_builder(resp.id, |node| {
                                    node.set_description(format!("{}: {}; {}: {}", tr("Released"), format_date(cell.release_time), tr("Type"), tr(cell.kind)));
                                });
                                if row_focused && key_selected.as_deref() == Some(cell.version) {
                                    resp.request_focus();
                                }
                                if resp.has_focus() {
                                    ctx.memory_mut(|memory| memory.set_focus_lock_filter(resp.id, egui::EventFilter {
                                        vertical_arrows: true, ..Default::default()
                                    }));
                                }
                                if key_selected.as_deref() == Some(cell.version)
                                    || (scroll_to_selection && is_selected)
                                {
                                    resp.scroll_to_me(Some(Align::Center));
                                }
                                let painter = ui.painter().with_clip_rect(row_rect);
                                let overlay = if is_selected {
                                    Some(highlight_bg)
                                } else if resp.hovered() {
                                    Some(ui.visuals().widgets.hovered.bg_fill)
                                } else {
                                    None
                                };
                                super::widgets::paint_table_row_background(
                                    &painter,
                                    row_rect,
                                    &theme,
                                    idx % 2 == 1,
                                    overlay,
                                );

                                let fg = if is_selected {
                                    highlight_fg
                                } else {
                                    ui.visuals().text_color()
                                };
                                let row_font = FontId::proportional(12.5);

                                // Reserved 16x16 icon column so non-starred rows align cleanly
                                if cell.recommended
                                    && let Some(tex_id) = star_tex_id
                                {
                                    let star_rect = egui::Rect::from_min_size(
                                        pos2(col0_x + 6.0, row_rect.center().y - 7.0),
                                        vec2(14.0, 14.0),
                                    );
                                    painter.image(
                                        tex_id,
                                        star_rect,
                                        egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                        Color32::WHITE,
                                    );
                                }

                                let c0_clip = egui::Rect::from_min_max(
                                    pos2(col0_x, row_rect.top()),
                                    pos2((col1_x - 4.0).max(col0_x + 1.0), row_rect.bottom()),
                                );
                                let version_text: std::borrow::Cow<'_, str> = if cell.installed {
                                    std::borrow::Cow::Owned(localization::tr_args("%1 (installed)", &[cell.version]))
                                } else {
                                    std::borrow::Cow::Borrowed(cell.version)
                                };
                                ui.painter().with_clip_rect(c0_clip).text(
                                    pos2(col0_x + 6.0 + ICON_SLOT_W, row_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    version_text.as_ref(),
                                    row_font.clone(),
                                    fg,
                                );

                                let date_str = format_date(cell.release_time);
                                let c1_clip = egui::Rect::from_min_max(
                                    pos2(col1_x, row_rect.top()),
                                    pos2((col2_x - 4.0).max(col1_x + 1.0), row_rect.bottom()),
                                );
                                ui.painter().with_clip_rect(c1_clip).text(
                                    pos2(col1_x + 6.0, row_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    date_str,
                                    row_font.clone(),
                                    fg,
                                );

                                let c2_right = (col2_x + type_w - 2.0)
                                    .min(row_rect.right() - 4.0)
                                    .max(col2_x + 1.0);
                                let c2_clip = egui::Rect::from_min_max(
                                    pos2(col2_x, row_rect.top()),
                                    pos2(c2_right, row_rect.bottom()),
                                );
                                ui.painter().with_clip_rect(c2_clip).text(
                                    pos2(col2_x + 6.0, row_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    tr(cell.kind),
                                    row_font,
                                    fg,
                                );

                                accessibility::paint_focus(ui, &resp);
                                let resp = if cell.recommended {
                                    resp.on_hover_text(tr("Recommended"))
                                } else if !cell.version.is_empty() {
                                    resp.on_hover_text(cell.version)
                                } else {
                                    resp
                                };
                                if resp.clicked() {
                                    resp.request_focus();
                                    clicked = Some(cell.version.to_owned());
                                }
                                if resp.double_clicked() {
                                    outcome.double_clicked = Some(cell.version.to_owned());
                                }
                            }
                        }));
                    }

                    if let Some(new_ver) = clicked {
                        outcome.row_chosen = true;
                        *selected_version = new_ver;
                    }
                });

            // Inline full-width Search with "Search" placeholder and embedded clear button
            let search_border = ui.visuals().widgets.inactive.bg_stroke;
            egui::Frame::new()
                .fill(base_bg)
                .stroke(search_border)
                .corner_radius(2.0)
                .inner_margin(Margin {
                    left: 6,
                    right: 4,
                    top: 2,
                    bottom: 2,
                })
                .show(ui, |ui| {
                    ui.spacing_mut().interact_size.y = 17.0;
                    ui.set_width((width - 12.0).max(80.0));
                    ui.set_height(17.0);
                    ui.horizontal(|ui| {
                        let clear_w = if search.is_empty() { 0.0 } else { 18.0 };
                        let edit = ui.add(
                            egui::TextEdit::singleline(search)
                                .id(search_id)
                                .frame(false)
                                .margin(Margin::ZERO)
                                .hint_text(tr("Search"))
                                .desired_width((width - clear_w - 16.0).max(40.0)),
                        );
                        if edit.changed() {
                            outcome.search_changed = true;
                            ui.ctx().data_mut(|d| d.insert_temp(scroll_reset_id, true));
                        }
                        if !search.is_empty() && ui.small_button("×").clicked() {
                            search.clear();
                            outcome.search_changed = true;
                            ui.ctx().data_mut(|d| d.insert_temp(scroll_reset_id, true));
                        }
                    });
                });

            if loading {
                ui.add_space(3.0);
                let (bar_rect, _) = ui.allocate_exact_size(vec2(width, 4.0), Sense::hover());
                let bp = ui.painter().with_clip_rect(bar_rect);
                bp.rect_filled(bar_rect, 2.0, base_bg);
                let t = ui.input(|i| i.time) as f32;
                let span = (bar_rect.width() * 0.28).max(24.0);
                let travel = (bar_rect.width() - span).max(1.0);
                let phase = ((t * 1.4).sin() * 0.5 + 0.5) * travel;
                let pill = egui::Rect::from_min_size(
                    pos2(bar_rect.left() + phase, bar_rect.top()),
                    vec2(span, bar_rect.height()),
                );
                bp.rect_filled(pill, 2.0, highlight_bg);
                ui.ctx().request_repaint();
            }
        });

        outcome
    }

    /// Returns the indices (into `self.versions`) of the versions that pass the filters.
    pub(super) fn filter_versions(&self, form: &NewForm) -> Vec<usize> {
        let search = form.search.trim().to_ascii_lowercase();
        let filter_by_type = form.filter_releases || form.filter_snapshots || form.filter_betas
            || form.filter_alphas || form.filter_experiments;
        self.versions
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                if !search.is_empty() && !contains_ignore_ascii_case(&v.id, &search) {
                    return false;
                }
                !filter_by_type || match v.kind.as_str() {
                    "release" => form.filter_releases,
                    "snapshot" => form.filter_snapshots,
                    "old_beta" => form.filter_betas,
                    "old_alpha" => form.filter_alphas,
                    "experiment" => form.filter_experiments,
                    _ => form.filter_snapshots,
                }
            })
            .map(|(index, _)| index)
            .collect()
    }

    pub(super) fn render_import_tab(&mut self, ui: &mut Ui, form: &mut NewForm) -> bool {
        ui.label(tr("Local file or link to a direct download:"));
        ui.add_space(6.0);
        ui.label(tr("Import an exported instance or a Modrinth, CurseForge, or Technic modpack."));
        ui.add_space(8.0);
        let mut enter = false;
        let changed = ui.horizontal(|ui| {
            let location = ui.add(
                egui::TextEdit::singleline(&mut form.import_location)
                    .hint_text(tr("Archive path or URL"))
                    .desired_width((ui.available_width() - 90.0).max(100.0)),
            );
            enter = pressed_enter(ui, &location);
            if ui.button(tr("Browse...")).clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_title(tr("Choose modpack").as_ref())
                    .add_filter("Supported files", &["zip", "zipx", "mrpack"])
                    .add_filter("ZIP archive", &["zip", "zipx"])
                    .add_filter("Modrinth pack", &["mrpack"])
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
                        Ok(ArchiveInput::Local(path)) if !path.is_file() => {
                            form.import_error = Some("The selected archive does not exist.".into());
                            None
                        }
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

}
