use super::*;
use crate::instances::components::{
    ComponentSeverity, ProfileComponent, load_instance_components,
};

const VERSION_WIDEBAR_W: f32 = 148.0;

#[derive(Default)]
pub(in crate::ui) struct VersionPageState {
    pub(super) cached_path: Option<PathBuf>,
    pub(super) cached_at: Option<Instant>,
    pub(super) cached: Vec<ProfileComponent>,
    pub(super) cache_error: Option<String>,
    pub(super) change_version: Option<ChangeVersionModal>,
    pub(super) install_loader: Option<InstallLoaderModal>,
    pub(super) add_empty: Option<NewComponentModal>,
    pub(super) confirm_remove: Option<(usize, String)>,
    pub(super) confirm_revert: Option<(usize, String)>,
    pub(in crate::ui) downloading_all: bool,
}

impl VersionPageState {
    pub(super) fn invalidate(&mut self) {
        self.cached_at = None;
    }

    pub(super) fn refresh(&mut self, instance: &Instance) {
        let valid = self.cached_path.as_ref() == Some(&instance.path)
            && self
                .cached_at
                .is_some_and(|at| at.elapsed() < Duration::from_millis(1200));
        if valid {
            return;
        }
        self.cached_path = Some(instance.path.clone());
        self.cached_at = Some(Instant::now());
        match load_instance_components(instance) {
            Ok(comps) => {
                self.cached = comps;
                self.cache_error = None;
            }
            Err(error) => {
                self.cached.clear();
                self.cache_error = Some(format!("{error:#}"));
            }
        }
    }

    pub(in crate::ui) fn receive_component_versions(
        &mut self,
        id: u64,
        result: Result<Vec<ComponentVersionEntry>>,
    ) {
        let Some(modal) = &mut self.change_version else {
            return;
        };
        if modal.request_id != id {
            return;
        }
        modal.loading = false;
        match result {
            Ok(entries) => {
                modal.selected = entries
                    .iter()
                    .position(|e| e.version == modal.current_version)
                    .or_else(|| (!entries.is_empty()).then_some(0));
                modal.versions = entries;
                modal.error = None;
            }
            Err(error) => {
                modal.versions.clear();
                modal.error = Some(format!("{error:#}"));
            }
        }
    }

    pub(in crate::ui) fn has_loader_request(&self, id: u64) -> bool {
        self.install_loader
            .as_ref()
            .is_some_and(|m| m.loading && m.request_id == id)
    }

    pub(in crate::ui) fn receive_loader_versions(
        &mut self,
        id: u64,
        result: Result<Vec<minecraft::LoaderVersionInfo>>,
    ) {
        let Some(modal) = &mut self.install_loader else {
            return;
        };
        if modal.request_id != id {
            return;
        }
        modal.loading = false;
        match result {
            Ok(entries) => {
                modal.selected_version = entries
                    .iter()
                    .find(|v| v.recommended)
                    .or_else(|| entries.first())
                    .map(|v| v.version.clone())
                    .unwrap_or_default();
                modal.versions = entries;
                modal.error = None;
            }
            Err(error) => {
                modal.versions.clear();
                modal.error = Some(format!("{error:#}"));
            }
        }
    }
}

pub(in crate::ui) struct ChangeVersionModal {
    uid: String,
    component_name: String,
    current_version: String,
    request_id: u64,
    loading: bool,
    filter: String,
    versions: Vec<ComponentVersionEntry>,
    selected: Option<usize>,
    error: Option<String>,
}

pub(in crate::ui) struct InstallLoaderModal {
    choice: ModLoaderChoice,
    request_id: u64,
    loading: bool,
    filter: String,
    versions: Vec<minecraft::LoaderVersionInfo>,
    selected_version: String,
    error: Option<String>,
}

pub(in crate::ui) struct NewComponentModal {
    name: String,
    uid: String,
    focus: bool,
}

fn component_info_frame(comp: &ProfileComponent) -> widgets::InfoFrameContent {
    let mut description_parts = Vec::new();
    if !comp.problems.is_empty() {
        for problem in &comp.problems {
            let prefix = match comp.severity {
                ComponentSeverity::Bad => "§c",
                ComponentSeverity::Yellow => "§e",
                ComponentSeverity::Good => "",
            };
            description_parts.push(format!("{prefix}{problem}§r"));
        }
    }
    if !comp.notes.is_empty() {
        description_parts.push(comp.notes.clone());
    }
    if !comp.requires.is_empty() {
        let req_list: Vec<String> = comp
            .requires
            .iter()
            .map(|(uid, eq)| {
                let name = crate::instances::components::friendly_component_name(uid);
                match eq {
                    Some(ver) => format!("{name} ({ver})"),
                    None => name.to_owned(),
                }
            })
            .collect();
        description_parts.push(format!("Requires: {}", req_list.join(", ")));
    }
    if description_parts.is_empty() {
        return widgets::InfoFrameContent::default();
    }
    widgets::InfoFrameContent {
        name: comp.name.clone(),
        description: description_parts.join("\n"),
        ..Default::default()
    }
}

impl Launcher {
    fn open_component_json(&mut self, path: &Path) {
        let editor = self.preferences.text_editor_path.trim().to_owned();
        if !editor.is_empty() {
            match std::process::Command::new(&editor).arg(path).spawn() {
                Ok(_) => {
                    self.flash = format!("Opened {} in configured editor.", path.display());
                    return;
                }
                Err(err) => {
                    self.show_error(
                        anyhow::Error::from(err).context(format!("Launch text editor {editor}")),
                    );
                    return;
                }
            }
        }
        self.open(path);
    }

    fn spawn_component_version_lookup(
        &mut self,
        ctx: &Context,
        uid: String,
        component_name: String,
        current_version: String,
        mc_version: String,
    ) {
        let request_id = self.next_request_id();
        self.editor_page_state.version_page.change_version = Some(ChangeVersionModal {
            uid: uid.clone(),
            component_name,
            current_version,
            request_id,
            loading: true,
            filter: String::new(),
            versions: Vec::new(),
            selected: None,
            error: None,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| -> Result<Vec<ComponentVersionEntry>> {
                if uid == "net.minecraft" {
                    Ok(minecraft::versions()?
                        .into_iter()
                        .map(|v| ComponentVersionEntry {
                            version: v.id,
                            kind: v.kind,
                            released: v
                                .release_time
                                .split('T')
                                .next()
                                .unwrap_or(&v.release_time)
                                .to_owned(),
                        })
                        .collect())
                } else if matches!(
                    uid.as_str(),
                    "net.fabricmc.fabric-loader"
                        | "org.quiltmc.quilt-loader"
                        | "net.minecraftforge"
                        | "net.neoforged"
                        | "com.mumfrey.liteloader"
                ) {
                    Ok(minecraft::loader_version_details(&uid, &mc_version)?
                        .into_iter()
                        .map(|v| ComponentVersionEntry {
                            version: v.version,
                            kind: if v.recommended {
                                "recommended".into()
                            } else if !v.kind.is_empty() {
                                v.kind
                            } else {
                                "release".into()
                            },
                            released: v
                                .release_time
                                .split('T')
                                .next()
                                .unwrap_or(&v.release_time)
                                .to_owned(),
                        })
                        .collect())
                } else {
                    let index = crate::services::meta::MetaClient::default().fetch_index(&uid)?;
                    Ok(index
                        .versions
                        .into_iter()
                        .map(|v| ComponentVersionEntry {
                            version: v.version,
                            kind: if v.recommended {
                                "recommended".into()
                            } else {
                                v.kind
                            },
                            released: v
                                .release_time
                                .as_deref()
                                .and_then(|s| s.split('T').next())
                                .unwrap_or_default()
                                .to_owned(),
                        })
                        .collect())
                }
            });
            let _ = tx.send(Event::ComponentVersions(request_id, result));
            ctx.request_repaint();
        });
    }

    pub(super) fn open_install_loader_dialog(&mut self, ctx: &Context, mc_version: &str) {
        self.spawn_install_loader_lookup(ctx, ModLoaderChoice::Fabric, mc_version);
    }

    fn spawn_install_loader_lookup(&mut self, ctx: &Context, choice: ModLoaderChoice, mc_version: &str) {
        let Some(uid) = choice.uid() else {
            return;
        };
        let request_id = self.next_request_id();
        self.editor_page_state.version_page.install_loader = Some(InstallLoaderModal {
            choice,
            request_id,
            loading: true,
            filter: String::new(),
            versions: Vec::new(),
            selected_version: String::new(),
            error: None,
        });
        let (tx, ctx, mc) = (self.tx.clone(), ctx.clone(), mc_version.to_owned());
        thread::spawn(move || {
            let result = super::run_guarded(|| minecraft::loader_version_details(uid, &mc));
            let _ = tx.send(Event::LoaderVersions(request_id, result));
            ctx.request_repaint();
        });
    }

    pub(super) fn editor_version_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        width: f32,
        height: f32,
    ) {
        self.editor_page_state.version_page.refresh(instance);
        let comps = self.editor_page_state.version_page.cached.clone();
        let cache_error = self.editor_page_state.version_page.cache_error.clone();

        if self
            .editor_selected_component
            .is_some_and(|i| i >= comps.len())
        {
            self.editor_selected_component = None;
        }
        if self.editor_selected_component.is_none() && !comps.is_empty() {
            self.editor_selected_component = Some(0);
        }

        let mc_version = comps
            .iter()
            .find(|c| c.uid == "net.minecraft")
            .map(|c| c.version.clone())
            .unwrap_or_else(|| instance.version.clone());

        let selected_comp = self
            .editor_selected_component
            .and_then(|i| comps.get(i))
            .cloned();

        let info_content = selected_comp
            .as_ref()
            .map(component_info_frame)
            .unwrap_or_default();

        let filter_lower = self.editor_search.to_ascii_lowercase();
        let visible_indices: Vec<usize> = comps
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                filter_lower.is_empty()
                    || contains_ignore_ascii_case(&c.name, &filter_lower)
                    || contains_ignore_ascii_case(&c.version_display(), &filter_lower)
                    || contains_ignore_ascii_case(&c.uid, &filter_lower)
            })
            .map(|(i, _)| i)
            .collect();

        #[derive(Clone, Copy)]
        enum VersionAction {
            Toggle(usize),
            ChangeVersion(usize),
            MoveUp(usize),
            MoveDown(usize),
            Remove(usize),
            Customize(usize),
            Edit(usize),
            Revert(usize),
            InstallLoader,
            AddJarMods,
            ReplaceMainJar,
            AddAgents,
            AddEmpty,
            ImportComponents,
            OpenMinecraft,
            OpenLibraries,
            Reload,
            DownloadAll,
        }

        let mut pending_action: Option<VersionAction> = None;

        ui.allocate_ui_with_layout(vec2(width, height), Layout::left_to_right(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let left_w = (width - VERSION_WIDEBAR_W - 8.0).max(200.0);

            // Left Column: DataTable + Search + collapsible InfoFrame
            ui.allocate_ui_with_layout(
                vec2(left_w, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(left_w);
                    ui.set_max_width(left_w);
                    ui.set_min_height(height);
                    ui.set_max_height(height);
                    ui.spacing_mut().item_spacing.y = 4.0;

                    let info_reserved = if info_content.is_empty() { 0.0 } else { 104.0 };
                    let search_h = 26.0;
                    let table_h = (height - search_h - info_reserved - 8.0).max(110.0);

                    if let Some(err) = &cache_error {
                        ui.colored_label(ui.visuals().error_fg_color, err);
                    }

                    let columns = [
                        widgets::DataTableColumn {
                            id: "name",
                            title: "Name",
                            sizing: widgets::ColumnSizing::Stretch { min: 180.0 },
                            sortable: false,
                            tooltip: None,
                        },
                        widgets::DataTableColumn {
                            id: "version",
                            title: "Version",
                            sizing: widgets::ColumnSizing::Fixed(145.0),
                            sortable: false,
                            tooltip: None,
                        },
                    ];

                    let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
                    let glyphs = &self.artwork.glyphs;
                    let mut no_sort = None;
                    let empty_hint = if comps.is_empty() {
                        Some("No components configured.")
                    } else if visible_indices.is_empty() {
                        Some("No matching components.")
                    } else {
                        None
                    };

                    widgets::data_table_frame(
                        ui,
                        "version_components_table",
                        left_w,
                        table_h,
                        &columns,
                        &mut no_sort,
                        empty_hint,
                        visible_indices.len(),
                        None,
                        |ui, vis_idx, col_widths, row_w| {
                            let comp_idx = visible_indices[vis_idx];
                            let comp = &comps[comp_idx];
                            let is_sel = self.editor_selected_component == Some(comp_idx);
                            let (row_rect, row_resp) =
                                ui.allocate_exact_size(vec2(row_w, 22.0), Sense::click());
                            let painter = ui.painter().with_clip_rect(row_rect);
                            if is_sel {
                                painter.rect_filled(row_rect, 0.0, highlight_bg);
                            } else if vis_idx % 2 == 1 {
                                let alt = if ui.visuals().dark_mode {
                                    Color32::from_white_alpha(6)
                                } else {
                                    Color32::from_black_alpha(6)
                                };
                                painter.rect_filled(row_rect, 0.0, alt);
                            } else if row_resp.hovered() {
                                painter.rect_filled(
                                    row_rect,
                                    0.0,
                                    ui.visuals().widgets.hovered.bg_fill,
                                );
                            }

                            let cb_rect = egui::Rect::from_center_size(
                                pos2(row_rect.left() + 14.0, row_rect.center().y),
                                vec2(13.0, 13.0),
                            );
                            let cb_clicked = row_resp.clicked()
                                && row_resp
                                    .interact_pointer_pos()
                                    .is_some_and(|p| cb_rect.expand(4.0).contains(p));
                            if cb_clicked && comp.can_toggle_enabled() {
                                self.editor_selected_component = Some(comp_idx);
                                pending_action = Some(VersionAction::Toggle(comp_idx));
                            } else if row_resp.clicked() {
                                self.editor_selected_component = Some(comp_idx);
                            }
                            if row_resp.double_clicked() {
                                self.editor_selected_component = Some(comp_idx);
                                if comp.is_version_changeable() {
                                    pending_action = Some(VersionAction::ChangeVersion(comp_idx));
                                } else if comp.is_custom {
                                    pending_action = Some(VersionAction::Edit(comp_idx));
                                }
                            }
                            row_resp.context_menu(|ui| {
                                if ui
                                    .add_enabled(
                                        comp.is_version_changeable(),
                                        egui::Button::new("Change Version"),
                                    )
                                    .clicked()
                                {
                                    pending_action = Some(VersionAction::ChangeVersion(comp_idx));
                                    ui.close_menu();
                                }
                                if ui
                                    .add_enabled(
                                        comp_idx > 0 && comp.is_moveable(),
                                        egui::Button::new("Move Up"),
                                    )
                                    .clicked()
                                {
                                    pending_action = Some(VersionAction::MoveUp(comp_idx));
                                    ui.close_menu();
                                }
                                if ui
                                    .add_enabled(
                                        comp_idx + 1 < comps.len() && comp.is_moveable(),
                                        egui::Button::new("Move Down"),
                                    )
                                    .clicked()
                                {
                                    pending_action = Some(VersionAction::MoveDown(comp_idx));
                                    ui.close_menu();
                                }
                                if ui
                                    .add_enabled(
                                        comp.is_removable(),
                                        egui::Button::new("Remove"),
                                    )
                                    .clicked()
                                {
                                    pending_action = Some(VersionAction::Remove(comp_idx));
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui
                                    .add_enabled(
                                        comp.is_customizable(),
                                        egui::Button::new("Customize"),
                                    )
                                    .clicked()
                                {
                                    pending_action = Some(VersionAction::Customize(comp_idx));
                                    ui.close_menu();
                                }
                                if ui
                                    .add_enabled(comp.is_custom, egui::Button::new("Edit"))
                                    .clicked()
                                {
                                    pending_action = Some(VersionAction::Edit(comp_idx));
                                    ui.close_menu();
                                }
                                if ui
                                    .add_enabled(
                                        comp.is_revertible(),
                                        egui::Button::new("Revert"),
                                    )
                                    .clicked()
                                {
                                    pending_action = Some(VersionAction::Revert(comp_idx));
                                    ui.close_menu();
                                }
                            });

                            let cb_bg = if !comp.can_toggle_enabled() {
                                ui.visuals().widgets.noninteractive.bg_fill
                            } else if comp.enabled {
                                highlight_bg
                            } else {
                                ui.visuals().extreme_bg_color
                            };
                            painter.rect_filled(cb_rect, 2.0, cb_bg);
                            painter.rect_stroke(
                                cb_rect,
                                2.0,
                                Stroke::new(1.0_f32, ui.visuals().widgets.inactive.bg_stroke.color),
                                egui::StrokeKind::Inside,
                            );
                            if comp.enabled {
                                let tick_col = if !comp.can_toggle_enabled() {
                                    ui.visuals().weak_text_color()
                                } else {
                                    highlight_fg
                                };
                                let p1 = pos2(cb_rect.left() + 2.5, cb_rect.center().y + 0.5);
                                let p2 = pos2(cb_rect.left() + 5.5, cb_rect.center().y + 3.2);
                                let p3 = pos2(cb_rect.right() - 2.5, cb_rect.center().y - 3.0);
                                painter.line_segment([p1, p2], Stroke::new(1.5_f32, tick_col));
                                painter.line_segment([p2, p3], Stroke::new(1.5_f32, tick_col));
                            }

                            let mut name_x = row_rect.left() + 28.0;
                            let status_key = match comp.severity {
                                ComponentSeverity::Bad => Some("status-bad"),
                                ComponentSeverity::Yellow => Some("status-yellow"),
                                ComponentSeverity::Good => None,
                            };
                            if let Some(key) = status_key
                                && let Some(tex) = glyphs.get(key)
                            {
                                let icon_rect = egui::Rect::from_center_size(
                                    pos2(name_x + 7.0, row_rect.center().y),
                                    vec2(14.0, 14.0),
                                );
                                painter.image(
                                    tex.id(),
                                    icon_rect,
                                    egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                                name_x += 18.0;
                            }

                            let text_color = if !comp.enabled && !is_sel {
                                ui.visuals().weak_text_color()
                            } else if is_sel {
                                highlight_fg
                            } else {
                                ui.visuals().text_color()
                            };
                            painter.with_clip_rect(egui::Rect::from_min_max(
                                pos2(name_x, row_rect.top()),
                                pos2(row_rect.left() + col_widths[0] - 4.0, row_rect.bottom()),
                            ))
                            .text(
                                pos2(name_x, row_rect.center().y),
                                Align2::LEFT_CENTER,
                                &comp.name,
                                FontId::proportional(12.0),
                                text_color,
                            );

                            let ver_left = row_rect.left() + col_widths[0] + 6.0;
                            painter.with_clip_rect(egui::Rect::from_min_max(
                                pos2(ver_left, row_rect.top()),
                                pos2(row_rect.right() - 4.0, row_rect.bottom()),
                            ))
                            .text(
                                pos2(ver_left, row_rect.center().y),
                                Align2::LEFT_CENTER,
                                comp.version_display(),
                                FontId::proportional(12.0),
                                text_color,
                            );
                        },
                    );

                    ui.add_space(2.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.editor_search)
                            .hint_text("Search")
                            .desired_width(left_w),
                    );

                    if !info_content.is_empty() {
                        ui.add_space(2.0);
                        if let Some(link) = widgets::info_frame(
                            ui,
                            "version_info_frame",
                            left_w,
                            &info_content,
                        ) {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(link));
                        }
                    }
                },
            );

            // Right WideBar (148px wide, anchored Reload + Download all at bottom)
            let sel_idx = self.editor_selected_component.filter(|&i| i < comps.len());
            let sel = sel_idx.and_then(|i| comps.get(i));
            let idle = !self.editor_page_state.version_page.downloading_all;
            let mut bottom_action = None;

            widgets::widebar_split_panel(
                ui,
                "version_widebar",
                VERSION_WIDEBAR_W,
                height,
                2,
                |ui, w| {
                    if widgets::widebar_button(
                        ui,
                        w,
                        "Change Version",
                        idle && sel.is_some_and(|c| c.is_version_changeable()),
                    )
                    .on_hover_text("Change version of the selected component.")
                    .clicked()
                        && let Some(idx) = sel_idx
                    {
                        pending_action = Some(VersionAction::ChangeVersion(idx));
                    }
                    if widgets::widebar_button(
                        ui,
                        w,
                        "Move Up",
                        idle && sel_idx.is_some_and(|i| i > 0 && comps[i].is_moveable()),
                    )
                    .on_hover_text("Make the selected component apply sooner.")
                    .clicked()
                        && let Some(idx) = sel_idx
                    {
                        pending_action = Some(VersionAction::MoveUp(idx));
                    }
                    if widgets::widebar_button(
                        ui,
                        w,
                        "Move Down",
                        idle
                            && sel_idx
                                .is_some_and(|i| i + 1 < comps.len() && comps[i].is_moveable()),
                    )
                    .on_hover_text("Make the selected component apply later.")
                    .clicked()
                        && let Some(idx) = sel_idx
                    {
                        pending_action = Some(VersionAction::MoveDown(idx));
                    }
                    if widgets::widebar_button(
                        ui,
                        w,
                        "Remove",
                        idle && sel.is_some_and(|c| c.is_removable()),
                    )
                    .on_hover_text("Remove selected component from the instance.")
                    .clicked()
                        && let Some(idx) = sel_idx
                    {
                        pending_action = Some(VersionAction::Remove(idx));
                    }

                    widgets::widebar_separator(ui);

                    if widgets::widebar_button(
                        ui,
                        w,
                        "Customize",
                        idle && sel.is_some_and(|c| c.is_customizable()),
                    )
                    .on_hover_text("Customize selected component.")
                    .clicked()
                        && let Some(idx) = sel_idx
                    {
                        pending_action = Some(VersionAction::Customize(idx));
                    }
                    if widgets::widebar_button(
                        ui,
                        w,
                        "Edit",
                        sel.is_some_and(|c| c.is_custom),
                    )
                    .on_hover_text("Edit selected component.")
                    .clicked()
                        && let Some(idx) = sel_idx
                    {
                        pending_action = Some(VersionAction::Edit(idx));
                    }
                    if widgets::widebar_button(
                        ui,
                        w,
                        "Revert",
                        idle && sel.is_some_and(|c| c.is_revertible()),
                    )
                    .on_hover_text("Revert the selected component to default.")
                    .clicked()
                        && let Some(idx) = sel_idx
                    {
                        pending_action = Some(VersionAction::Revert(idx));
                    }

                    widgets::widebar_separator(ui);

                    if widgets::widebar_button(ui, w, "Install Loader", idle)
                        .on_hover_text("Install a mod loader.")
                        .clicked()
                    {
                        pending_action = Some(VersionAction::InstallLoader);
                    }
                    if widgets::widebar_button(ui, w, "Add to Minecraft.jar", idle)
                        .on_hover_text("Add a mod into the Minecraft jar file.")
                        .clicked()
                    {
                        pending_action = Some(VersionAction::AddJarMods);
                    }
                    if widgets::widebar_button(ui, w, "Replace Minecraft.jar", idle)
                        .clicked()
                    {
                        pending_action = Some(VersionAction::ReplaceMainJar);
                    }
                    if widgets::widebar_button(ui, w, "Add Agents", idle)
                        .on_hover_text("Add Java agents.")
                        .clicked()
                    {
                        pending_action = Some(VersionAction::AddAgents);
                    }
                    if widgets::widebar_button(ui, w, "Add Empty", idle)
                        .on_hover_text("Add an empty custom component.")
                        .clicked()
                    {
                        pending_action = Some(VersionAction::AddEmpty);
                    }
                    if widgets::widebar_button(ui, w, "Import Components", idle)
                        .on_hover_text("Import existing component JSON files.")
                        .clicked()
                    {
                        pending_action = Some(VersionAction::ImportComponents);
                    }

                    widgets::widebar_separator(ui);

                    if widgets::widebar_button(ui, w, "Open .minecraft", true)
                        .on_hover_text("Open the instance's .minecraft folder.")
                        .clicked()
                    {
                        pending_action = Some(VersionAction::OpenMinecraft);
                    }
                    if widgets::widebar_button(ui, w, "Open libraries", true)
                        .on_hover_text("Open the instance's local libraries folder.")
                        .clicked()
                    {
                        pending_action = Some(VersionAction::OpenLibraries);
                    }
                },
                |ui, w| {
                    if widgets::widebar_button(ui, w, "Reload", idle)
                        .on_hover_text("Reload all components.")
                        .clicked()
                    {
                        bottom_action = Some(VersionAction::Reload);
                    }
                    if widgets::widebar_button(ui, w, "Download all", idle)
                        .on_hover_text("Download the files needed to launch the instance now.")
                        .clicked()
                    {
                        bottom_action = Some(VersionAction::DownloadAll);
                    }
                },
            );
            if pending_action.is_none() {
                pending_action = bottom_action;
            }
        });

        if pending_action.is_none()
            && !ui.ctx().wants_keyboard_input()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
            && let Some(idx) = self.editor_selected_component
            && comps.get(idx).is_some_and(|c| c.is_removable())
        {
            pending_action = Some(VersionAction::Remove(idx));
        }

        match pending_action {
            Some(VersionAction::Toggle(idx)) => {
                match self.store.toggle_component_enabled(instance, idx) {
                    Ok(_) => {
                        self.editor_page_state.version_page.invalidate();
                        self.io_cache.invalidate();
                    }
                    Err(error) => self.show_error(error),
                }
            }
            Some(VersionAction::ChangeVersion(idx)) => {
                if let Some(c) = comps.get(idx) {
                    self.spawn_component_version_lookup(
                        ui.ctx(),
                        c.uid.clone(),
                        c.name.clone(),
                        c.version.clone(),
                        mc_version.clone(),
                    );
                }
            }
            Some(VersionAction::MoveUp(idx)) => {
                match self.store.move_component(instance, idx, -1) {
                    Ok(next) => {
                        self.editor_selected_component = Some(next);
                        self.editor_page_state.version_page.invalidate();
                    }
                    Err(error) => self.show_error(error),
                }
            }
            Some(VersionAction::MoveDown(idx)) => {
                match self.store.move_component(instance, idx, 1) {
                    Ok(next) => {
                        self.editor_selected_component = Some(next);
                        self.editor_page_state.version_page.invalidate();
                    }
                    Err(error) => self.show_error(error),
                }
            }
            Some(VersionAction::Remove(idx)) => {
                if let Some(c) = comps.get(idx) {
                    self.editor_page_state.version_page.confirm_remove =
                        Some((idx, c.name.clone()));
                }
            }
            Some(VersionAction::Customize(idx)) => {
                match self.store.customize_component(instance, idx) {
                    Ok(_) => {
                        self.editor_page_state.version_page.invalidate();
                        self.flash = "Customized component patch.".into();
                    }
                    Err(error) => self.show_error(error),
                }
            }
            Some(VersionAction::Edit(idx)) => {
                if let Some(path) = comps.get(idx).and_then(|c| c.patch_path.as_ref()) {
                    self.open_component_json(path);
                }
            }
            Some(VersionAction::Revert(idx)) => {
                if let Some(c) = comps.get(idx) {
                    self.editor_page_state.version_page.confirm_revert =
                        Some((idx, c.name.clone()));
                }
            }
            Some(VersionAction::InstallLoader) => {
                self.spawn_install_loader_lookup(ui.ctx(), ModLoaderChoice::Fabric, &mc_version);
            }
            Some(VersionAction::AddJarMods) => {
                if let Some(files) = rfd::FileDialog::new()
                    .add_filter("Jar Mod", &["zip", "jar"])
                    .pick_files()
                {
                    let mut ok_count = 0;
                    for path in &files {
                        match crate::instances::add_jar_mod(&instance.path, path) {
                            Ok(()) => ok_count += 1,
                            Err(err) => self.show_error(err),
                        }
                    }
                    if ok_count > 0 {
                        self.editor_page_state.version_page.invalidate();
                        self.flash = format!("Added {ok_count} jar mod(s).");
                    }
                }
            }
            Some(VersionAction::ReplaceMainJar) => {
                if let Some(file) = rfd::FileDialog::new()
                    .add_filter("Minecraft Jar", &["jar"])
                    .pick_file()
                {
                    match crate::instances::replace_minecraft_jar(&instance.path, &file) {
                        Ok(()) => {
                            self.editor_page_state.version_page.invalidate();
                            self.flash = "Replaced Minecraft jar.".into();
                        }
                        Err(error) => self.show_error(error),
                    }
                }
            }
            Some(VersionAction::AddAgents) => {
                if let Some(files) = rfd::FileDialog::new()
                    .add_filter("Java Agent", &["jar"])
                    .pick_files()
                {
                    match self.store.add_java_agents(instance, &files) {
                        Ok(count) => {
                            self.editor_page_state.version_page.invalidate();
                            self.flash = format!("Added {count} Java agent(s).");
                        }
                        Err(error) => self.show_error(error),
                    }
                }
            }
            Some(VersionAction::AddEmpty) => {
                self.editor_page_state.version_page.add_empty = Some(NewComponentModal {
                    name: String::new(),
                    uid: String::new(),
                    focus: true,
                });
            }
            Some(VersionAction::ImportComponents) => {
                if let Some(files) = rfd::FileDialog::new()
                    .add_filter("Component JSON", &["json"])
                    .pick_files()
                {
                    match self.store.import_component_files(instance, &files) {
                        Ok(count) => {
                            self.editor_page_state.version_page.invalidate();
                            self.flash = format!("Imported {count} component(s).");
                        }
                        Err(error) => self.show_error(error),
                    }
                }
            }
            Some(VersionAction::OpenMinecraft) => {
                if let Ok(dir) = instance.checked_game_dir() {
                    let _ = fs::create_dir_all(&dir);
                    self.open(&dir);
                }
            }
            Some(VersionAction::OpenLibraries) => {
                let local_libs = instance.path.join("libraries");
                let _ = fs::create_dir_all(&local_libs);
                self.open(&local_libs);
            }
            Some(VersionAction::Reload) => {
                self.editor_page_state.version_page.invalidate();
                self.io_cache.invalidate();
                self.reload();
                self.flash = "Reloaded instance components.".into();
            }
            Some(VersionAction::DownloadAll) => {
                self.editor_page_state.version_page.downloading_all = true;
                self.flash = "Downloading instance files…".into();
                let (root, inst, tx, ctx) = (
                    self.store.root.clone(),
                    instance.clone(),
                    self.tx.clone(),
                    ui.ctx().clone(),
                );
                thread::spawn(move || {
                    let cancel = AtomicBool::new(false);
                    let result = super::run_guarded(|| {
                        minecraft::download_instance_files(&root, &inst, &cancel, |_| {})
                    });
                    let _ = tx.send(Event::DownloadAllFinished(result));
                    ctx.request_repaint();
                });
            }
            None => {}
        }

        // Subdialogs
        self.render_version_subdialogs(ui.ctx(), instance, &comps, &mc_version);
    }

    pub(super) fn render_version_subdialogs(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        comps: &[ProfileComponent],
        mc_version: &str,
    ) {
        if let Some((idx, name)) = self.editor_page_state.version_page.confirm_remove.clone() {
            let modal = egui::Modal::new(Id::new("confirm_remove_component")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading("Confirm Deletion");
                ui.separator();
                ui.label(format!(
                    "You are about to remove \"{name}\" from this instance.\nThis may break dependent components.\n\nAre you sure?"
                ));
                widgets::dialog_buttons(ui, |ui| (ui.button("Yes").clicked(), ui.button("No").clicked()))
            });
            if modal.inner.0 {
                self.editor_page_state.version_page.confirm_remove = None;
                match self.store.remove_component(instance, idx) {
                    Ok(()) => {
                        self.editor_page_state.version_page.invalidate();
                        self.io_cache.invalidate();
                        self.reload();
                    }
                    Err(error) => self.show_error(error),
                }
            } else if modal.inner.1 || widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.version_page.confirm_remove = None;
            }
        }

        if let Some((idx, name)) = self.editor_page_state.version_page.confirm_revert.clone() {
            let modal = egui::Modal::new(Id::new("confirm_revert_component")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading("Confirm Reversion");
                ui.separator();
                ui.label(format!(
                    "You are about to revert \"{name}\".\nThis is permanent and will completely revert your customizations.\n\nAre you sure?"
                ));
                widgets::dialog_buttons(ui, |ui| (ui.button("Yes").clicked(), ui.button("No").clicked()))
            });
            if modal.inner.0 {
                self.editor_page_state.version_page.confirm_revert = None;
                match self.store.revert_component(instance, idx) {
                    Ok(()) => {
                        self.editor_page_state.version_page.invalidate();
                        self.flash = format!("Reverted {name} to default.");
                    }
                    Err(error) => self.show_error(error),
                }
            } else if modal.inner.1 || widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.version_page.confirm_revert = None;
            }
        }

        if let Some(mut modal_state) = self.editor_page_state.version_page.add_empty.take() {
            let existing_uids: Vec<String> = comps.iter().map(|c| c.uid.clone()).collect();
            let uid_trimmed = modal_state.uid.trim().to_owned();
            let valid = !uid_trimmed.is_empty()
                && !existing_uids.iter().any(|u| u == &uid_trimmed)
                && crate::instances::components::is_local_agent_uid(&format!("custom.agent.{uid_trimmed}"));
            let modal = egui::Modal::new(Id::new("new_empty_component_dialog")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading("Add Empty Component");
                ui.separator();
                let name_resp = ui.add(
                    egui::TextEdit::singleline(&mut modal_state.name)
                        .hint_text("Name")
                        .desired_width(340.0),
                );
                if modal_state.focus && !ui.is_sizing_pass() {
                    name_resp.request_focus();
                    modal_state.focus = false;
                }
                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::singleline(&mut modal_state.uid)
                        .hint_text("uid")
                        .desired_width(340.0),
                );
                if !modal_state.uid.trim().is_empty() && !valid {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "Enter a unique valid component UID.",
                    );
                }
                widgets::dialog_buttons(ui, |ui| {
                    let ok = ui.add_enabled(valid, egui::Button::new("OK")).clicked();
                    let cancel = ui.button("Cancel").clicked();
                    (ok, cancel)
                })
            });
            if modal.inner.0 && valid {
                match self
                    .store
                    .add_empty_component(instance, &modal_state.uid, &modal_state.name)
                {
                    Ok(()) => {
                        self.editor_page_state.version_page.invalidate();
                    }
                    Err(error) => self.show_error(error),
                }
            } else if !modal.inner.1 && !widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.version_page.add_empty = Some(modal_state);
            }
        }

        if let Some(mut modal_state) = self.editor_page_state.version_page.change_version.take() {
            let mut commit_version: Option<String> = None;
            let modal = egui::Modal::new(Id::new("change_component_version_dialog")).show(ctx, |ui| {
                ui.set_width(480.0);
                ui.heading(format!("Change Version - {}", modal_state.component_name));
                ui.separator();
                ui.add(
                    egui::TextEdit::singleline(&mut modal_state.filter)
                        .hint_text("Search versions")
                        .desired_width(460.0),
                );
                ui.add_space(4.0);
                if modal_state.loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Loading versions…");
                    });
                } else if let Some(err) = &modal_state.error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                } else {
                    let q = modal_state.filter.to_ascii_lowercase();
                    let filtered: Vec<(usize, &ComponentVersionEntry)> = modal_state
                        .versions
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| {
                            q.is_empty()
                                || contains_ignore_ascii_case(&v.version, &q)
                                || contains_ignore_ascii_case(&v.kind, &q)
                        })
                        .collect();
                    let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (idx, entry) in filtered {
                                let is_sel = modal_state.selected == Some(idx);
                                let (r, resp) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 22.0),
                                    Sense::click(),
                                );
                                if is_sel {
                                    ui.painter().rect_filled(r, 0.0, highlight_bg);
                                } else if resp.hovered() {
                                    ui.painter().rect_filled(
                                        r,
                                        0.0,
                                        ui.visuals().widgets.hovered.bg_fill,
                                    );
                                }
                                let col = if is_sel {
                                    highlight_fg
                                } else {
                                    ui.visuals().text_color()
                                };
                                ui.painter().text(
                                    pos2(r.left() + 8.0, r.center().y),
                                    Align2::LEFT_CENTER,
                                    &entry.version,
                                    FontId::proportional(12.0),
                                    col,
                                );
                                if !entry.kind.is_empty() {
                                    ui.painter().text(
                                        pos2(r.right() - 100.0, r.center().y),
                                        Align2::LEFT_CENTER,
                                        &entry.kind,
                                        FontId::proportional(11.5),
                                        col,
                                    );
                                }
                                if !entry.released.is_empty() {
                                    ui.painter().text(
                                        pos2(r.right() - 8.0, r.center().y),
                                        Align2::RIGHT_CENTER,
                                        &entry.released,
                                        FontId::proportional(11.5),
                                        col,
                                    );
                                }
                                if resp.clicked() {
                                    modal_state.selected = Some(idx);
                                }
                                if resp.double_clicked() {
                                    commit_version = Some(entry.version.clone());
                                }
                            }
                        });
                }
                let can_ok = !modal_state.loading
                    && modal_state
                        .selected
                        .and_then(|i| modal_state.versions.get(i))
                        .is_some();
                widgets::dialog_buttons(ui, |ui| {
                    let ok = ui.add_enabled(can_ok, egui::Button::new("OK")).clicked();
                    let cancel = ui.button("Cancel").clicked();
                    (ok, cancel)
                })
            });
            if modal.inner.0
                && let Some(ver) = modal_state
                    .selected
                    .and_then(|i| modal_state.versions.get(i))
                    .map(|e| e.version.clone())
            {
                commit_version = Some(ver);
            }
            if let Some(new_ver) = commit_version {
                match self
                    .store
                    .set_component_version(instance, &modal_state.uid, &new_ver)
                {
                    Ok(()) => {
                        self.editor_page_state.version_page.invalidate();
                        self.io_cache.invalidate();
                        self.reload();
                        self.flash = format!("Changed version to {new_ver}.");
                    }
                    Err(error) => self.show_error(error),
                }
            } else if !modal.inner.1 && !widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.version_page.change_version = Some(modal_state);
            }
        }

        if let Some(mut modal_state) = self.editor_page_state.version_page.install_loader.take() {
            let mut next_choice: Option<ModLoaderChoice> = None;
            let mut confirm_install = false;
            let modal = egui::Modal::new(Id::new("install_loader_dialog")).show(ctx, |ui| {
                ui.set_width(480.0);
                ui.heading("Install Mod Loader");
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    for choice in ModLoaderChoice::INSTALLABLE {
                        if ui
                            .selectable_label(modal_state.choice == choice, choice.name())
                            .clicked()
                            && modal_state.choice != choice
                        {
                            next_choice = Some(choice);
                        }
                    }
                });
                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::singleline(&mut modal_state.filter)
                        .hint_text("Search loader versions")
                        .desired_width(460.0),
                );
                ui.add_space(4.0);
                if modal_state.loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Loading compatible versions…");
                    });
                } else if let Some(err) = &modal_state.error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                } else {
                    let q = modal_state.filter.to_ascii_lowercase();
                    let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for info in &modal_state.versions {
                                if !q.is_empty() && !contains_ignore_ascii_case(&info.version, &q) {
                                    continue;
                                }
                                let is_sel = modal_state.selected_version == info.version;
                                let (r, resp) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 22.0),
                                    Sense::click(),
                                );
                                if is_sel {
                                    ui.painter().rect_filled(r, 0.0, highlight_bg);
                                } else if resp.hovered() {
                                    ui.painter().rect_filled(
                                        r,
                                        0.0,
                                        ui.visuals().widgets.hovered.bg_fill,
                                    );
                                }
                                let col = if is_sel {
                                    highlight_fg
                                } else {
                                    ui.visuals().text_color()
                                };
                                let label = if info.recommended {
                                    format!("{} (Recommended)", info.version)
                                } else {
                                    info.version.clone()
                                };
                                ui.painter().text(
                                    pos2(r.left() + 8.0, r.center().y),
                                    Align2::LEFT_CENTER,
                                    label,
                                    FontId::proportional(12.0),
                                    col,
                                );
                                if resp.clicked() {
                                    modal_state.selected_version.clone_from(&info.version);
                                }
                                if resp.double_clicked() {
                                    modal_state.selected_version.clone_from(&info.version);
                                    confirm_install = true;
                                }
                            }
                        });
                }
                let can_ok = !modal_state.loading && !modal_state.selected_version.is_empty();
                widgets::dialog_buttons(ui, |ui| {
                    let ok = ui.add_enabled(can_ok, egui::Button::new("OK")).clicked();
                    let cancel = ui.button("Cancel").clicked();
                    (ok, cancel)
                })
            });
            if modal.inner.0 {
                confirm_install = true;
            }
            if let Some(choice) = next_choice {
                self.spawn_install_loader_lookup(ctx, choice, mc_version);
            } else if confirm_install
                && let Some(uid) = modal_state.choice.uid()
                && !modal_state.selected_version.is_empty()
            {
                match self.store.install_loader_component(
                    instance,
                    uid,
                    &modal_state.selected_version,
                ) {
                    Ok(()) => {
                        self.editor_page_state.version_page.invalidate();
                        self.io_cache.invalidate();
                        self.reload();
                        self.flash = format!(
                            "Installed {} {}.",
                            modal_state.choice.name(),
                            modal_state.selected_version
                        );
                    }
                    Err(error) => self.show_error(error),
                }
            } else if !modal.inner.1 && !widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.version_page.install_loader = Some(modal_state);
            }
        }
    }
}
