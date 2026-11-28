use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Result;
use eframe::egui::{self, Align, Color32, Context, Id, Layout, Sense, Ui, Vec2, pos2, vec2};

use super::resource_browser::{
    BrowserAction, ChangingResource, ProviderTab, ResourceBrowserEvent, ResourceBrowserModal,
    ResourceUpdateCheckEvent, ResourceUpdateDialog, UpdateChannel, UpdateDialogAction,
    spawn_update_check,
};
use super::widgets;
use super::{IO_CACHE_TTL, Launcher, contains_ignore_ascii_case};
use crate::curseforge::CurseForgeClient;
use crate::instances::Instance;
use crate::instances::components::load_instance_components;
use crate::instances::resources::{
    ExportListFormat, ExportListOptions, ResourceColumn, ResourceEntry, ResourceKind,
    add_resource_files, export_mod_list, read_column_visibility, remove_resources,
    reset_update_metadata, scan_resources, set_update_lock, toggle_resource_enabled,
    write_column_visibility,
};

#[derive(Default)]
pub(in crate::ui) struct ResourcesPageState {
    cached_key: Option<(PathBuf, ResourceKind)>,
    cached_at: Option<Instant>,
    entries: Vec<ResourceEntry>,
    scan_error: Option<String>,
    selected_paths: BTreeSet<PathBuf>,
    last_clicked_path: Option<PathBuf>,
    search_text: String,
    sort_col: Option<(usize, bool)>,
    sort_kind: Option<ResourceKind>,
    col_visibility_kind: Option<ResourceKind>,
    hidden_cols: HashSet<String>,
    icon_cache: HashMap<PathBuf, egui::TextureHandle>,
    confirm_remove: Option<ConfirmRemoveModal>,
    confirm_reset_meta: Option<(ResourceKind, PathBuf, Vec<ResourceEntry>)>,
    confirm_missing_loader: Option<(Instance, ResourceKind, PathBuf, PendingModLoaderAction)>,
    export_dialog: Option<ExportModListModal>,
    update_check_request: Option<(u64, PathBuf, ResourceKind)>,
    info_popup: Option<(String, String)>,
    full_text_popup: Option<String>,
}

impl ResourcesPageState {
    pub(in crate::ui) fn invalidate(&mut self) {
        self.cached_at = None;
    }

    pub(in crate::ui) fn reset_view(&mut self) {
        self.cached_key = None;
        self.cached_at = None;
        self.entries.clear();
        self.scan_error = None;
        self.selected_paths.clear();
        self.last_clicked_path = None;
        self.search_text.clear();
        self.icon_cache.clear();
    }

    fn ensure_loaded(&mut self, folder: &Path, kind: ResourceKind, instance: &Instance) {
        if self.sort_kind != Some(kind) {
            self.sort_kind = Some(kind);
            self.sort_col = Some((1, true));
        }
        if self.col_visibility_kind != Some(kind) {
            self.col_visibility_kind = Some(kind);
            let vis = read_column_visibility(instance, kind.id());
            self.hidden_cols = kind
                .all_columns()
                .iter()
                .filter(|col| {
                    col.hideable()
                        && !vis
                            .get(col.key())
                            .copied()
                            .unwrap_or(!kind.default_hidden(**col))
                })
                .map(|col| col.key().to_owned())
                .collect();
        }
        let valid = self
            .cached_key
            .as_ref()
            .is_some_and(|(p, k)| p == folder && *k == kind)
            && self
                .cached_at
                .is_some_and(|at| at.elapsed() < IO_CACHE_TTL);
        if valid {
            return;
        }
        self.cached_key = Some((folder.to_path_buf(), kind));
        self.cached_at = Some(Instant::now());
        self.icon_cache.clear();
        match scan_resources(folder, kind) {
            Ok(list) => {
                self.entries = list;
                self.scan_error = None;
                let existing: HashSet<PathBuf> = self.entries.iter().map(|e| e.path.clone()).collect();
                self.selected_paths.retain(|p| existing.contains(p));
                if let Some(last) = &self.last_clicked_path
                    && !existing.contains(last)
                {
                    self.last_clicked_path = None;
                }
            }
            Err(err) => {
                self.entries.clear();
                self.scan_error = Some(format!("{err:#}"));
            }
        }
    }
}

#[derive(Clone, Copy)]
enum PendingModLoaderAction {
    Download,
    Update,
    ChangeVersion,
}

struct ConfirmRemoveModal {
    kind: ResourceKind,
    folder: PathBuf,
    entries: Vec<ResourceEntry>,
    prompt_kind: RemovePromptKind,
    disable_dependents: Vec<ResourceEntry>,
}

enum RemovePromptKind {
    Simple(String, String),
    DependCascade(usize, Vec<String>),
}

struct ExportModListModal {
    instance_name: String,
    entries: Vec<ResourceEntry>,
    format: ExportListFormat,
    version: bool,
    authors: bool,
    url: bool,
    filename: bool,
    custom_template: String,
    template_dirty: bool,
    output: String,
}

impl ExportModListModal {
    fn new(instance_name: String, mut entries: Vec<ResourceEntry>) -> Self {
        entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let mut dlg = Self {
            instance_name,
            entries,
            format: ExportListFormat::Html,
            version: true,
            authors: true,
            url: true,
            filename: false,
            custom_template: example_template(ExportListFormat::Html).to_owned(),
            template_dirty: false,
            output: String::new(),
        };
        dlg.refresh();
        dlg
    }

    fn refresh(&mut self) {
        let refs: Vec<&ResourceEntry> = self.entries.iter().collect();
        let opts = ExportListOptions {
            version: self.version,
            authors: self.authors,
            url: self.url,
            filename: self.filename,
            custom_template: self.custom_template.clone(),
        };
        self.output = export_mod_list(&refs, self.format, &opts);
        if !self.template_dirty && self.format != ExportListFormat::Custom {
            self.custom_template = example_template(self.format).to_owned();
        }
    }

    fn extension(&self) -> &'static str {
        match self.format {
            ExportListFormat::Html => ".html",
            ExportListFormat::Markdown => ".md",
            ExportListFormat::Plaintext | ExportListFormat::Custom => ".txt",
            ExportListFormat::Json => ".json",
            ExportListFormat::Csv => ".csv",
        }
    }
}

fn example_template(fmt: ExportListFormat) -> &'static str {
    match fmt {
        ExportListFormat::Html => "<li><a href=\"{url}\">{name}</a> [{version}] by {authors}</li>",
        ExportListFormat::Markdown => "[{name}]({url}) [{version}] by {authors}",
        ExportListFormat::Plaintext => "{name} ({url}) [{version}] by {authors}",
        ExportListFormat::Json => {
            "{\"name\":\"{name}\",\"url\":\"{url}\",\"version\":\"{version}\",\"authors\":\"{authors}\"},"
        }
        ExportListFormat::Csv => "{name},{url},{version},\"{authors}\"",
        ExportListFormat::Custom => "{name} [{version}] by {authors}",
    }
}

#[derive(Clone, Copy)]
enum ResourceAction {
    Download,
    CheckUpdates(Option<UpdateChannel>, bool),
    ResetMetadata,
    ChangeVersion,
    LockUpdates(bool),
    AddFile,
    Remove,
    SetEnabled(bool),
    ViewHomepage,
    ExportList,
    ViewFolder,
    ViewConfigs,
}

impl Launcher {
    fn instance_loaders_for_mods(&self, instance: &Instance) -> Vec<String> {
        if let Ok(settings) = crate::instances::config_overrides::InstanceAllSettings::read_from_instance(instance)
            && settings.override_mod_loaders
        {
            return settings.mod_download_loaders;
        }
        let Ok(comps) = load_instance_components(instance) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for comp in comps {
            if !comp.enabled {
                continue;
            }
            match comp.uid.as_str() {
                "net.fabricmc.fabric-loader" => out.push("fabric".into()),
                "org.quiltmc.quilt-loader" => out.push("quilt".into()),
                "net.minecraftforge" => out.push("forge".into()),
                "net.neoforged" => out.push("neoforge".into()),
                "com.mumfrey.liteloader" => out.push("liteloader".into()),
                _ => {}
            }
        }
        out
    }

    pub(super) fn editor_resources_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        kind: ResourceKind,
        override_folder: Option<&Path>,
        width: f32,
        height: f32,
    ) {
        let folder = match override_folder {
            Some(p) => p.to_path_buf(),
            None if kind == ResourceKind::DataPacks => {
                let raw = instance.global_datapacks_path().unwrap_or_default();
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    instance.game_dir().join("datapacks")
                } else {
                    let candidate = PathBuf::from(trimmed);
                    if candidate.is_absolute() {
                        candidate
                    } else {
                        self.store.root.join(candidate)
                    }
                }
            }
            None => match kind.folder_for(instance) {
                Ok(dir) => dir,
                Err(err) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("{err:#}"));
                    return;
                }
            },
        };

        self.editor_page_state
            .resource_page
            .ensure_loaded(&folder, kind, instance);

        let all_cols = kind.all_columns();
        let visible_cols: Vec<ResourceColumn> = all_cols
            .iter()
            .copied()
            .filter(|col| !col.hideable() || !self.editor_page_state.resource_page.hidden_cols.contains(col.key()))
            .collect();

        let table_cols: Vec<widgets::DataTableColumn<'static>> = visible_cols
            .iter()
            .map(|col| widgets::DataTableColumn {
                id: col.key(),
                title: col.header_label(),
                sizing: match col {
                    ResourceColumn::Active => widgets::ColumnSizing::Fixed(28.0),
                    ResourceColumn::Name => widgets::ColumnSizing::Stretch { min: 150.0 },
                    ResourceColumn::Version => widgets::ColumnSizing::Interactive(110.0),
                    ResourceColumn::PackFormat => widgets::ColumnSizing::Interactive(96.0),
                    ResourceColumn::LastModified => widgets::ColumnSizing::Interactive(132.0),
                    ResourceColumn::Provider => widgets::ColumnSizing::Fixed(78.0),
                    ResourceColumn::Size => widgets::ColumnSizing::Fixed(74.0),
                    ResourceColumn::Side => widgets::ColumnSizing::Fixed(64.0),
                    ResourceColumn::Loaders => widgets::ColumnSizing::Fixed(92.0),
                    ResourceColumn::MinecraftVersions => widgets::ColumnSizing::Fixed(96.0),
                    ResourceColumn::ReleaseType => widgets::ColumnSizing::Fixed(84.0),
                    ResourceColumn::Requires | ResourceColumn::RequiredBy => {
                        widgets::ColumnSizing::Fixed(74.0)
                    }
                    ResourceColumn::FileName => widgets::ColumnSizing::Interactive(135.0),
                },
                sortable: true,
                tooltip: match col {
                    ResourceColumn::PackFormat => Some(if kind == ResourceKind::DataPacks {
                        "The data pack format ID, as well as the Minecraft versions it was designed for."
                    } else {
                        "The resource pack format ID, as well as the Minecraft versions it was designed for."
                    }),
                    _ => None,
                },
            })
            .collect();

        // Filter and sort snapshot
        let filter_lower = self.editor_page_state.resource_page.search_text.to_ascii_lowercase();
        let entries_ref = &self.editor_page_state.resource_page.entries;
        let required_by_map = build_required_by_map(entries_ref);

        let mut visible_indices: Vec<usize> = entries_ref
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                filter_lower.is_empty()
                    || contains_ignore_ascii_case(&entry.name, &filter_lower)
                    || contains_ignore_ascii_case(&entry.file_name, &filter_lower)
                    || contains_ignore_ascii_case(entry.effective_version(), &filter_lower)
            })
            .map(|(idx, _)| idx)
            .collect();

        if let Some((vis_sort_idx, asc)) = self.editor_page_state.resource_page.sort_col
            && let Some(sort_col) = visible_cols.get(vis_sort_idx).copied()
        {
            visible_indices.sort_by(|&ia, &ib| {
                let a = &entries_ref[ia];
                let b = &entries_ref[ib];
                let ord = compare_resource_entries(a, b, sort_col, &required_by_map);
                if asc { ord } else { ord.reverse() }
            });
        }

        let entries_snapshot = entries_ref.clone();
        let installed_internal_ids: HashSet<&str> = entries_snapshot
            .iter()
            .map(|e| e.internal_id.as_str())
            .collect();
        let total_count = entries_snapshot.len();
        let enabled_count = entries_snapshot.iter().filter(|e| e.enabled).count();
        let selected_count = self
            .editor_page_state
            .resource_page
            .selected_paths
            .iter()
            .filter(|p| entries_snapshot.iter().any(|e| &e.path == *p))
            .count();

        let counts_text = if selected_count > 1 {
            format!("{selected_count} items selected")
        } else if !self.editor_page_state.resource_page.search_text.is_empty() {
            format!("{} search results", visible_indices.len())
        } else if total_count == enabled_count {
            format!("{total_count} installed and enabled")
        } else {
            format!("{total_count} installed, {enabled_count} enabled")
        };

        // Determine current info frame entry
        let current_entry = self
            .editor_page_state
            .resource_page
            .last_clicked_path
            .as_ref()
            .and_then(|p| entries_snapshot.iter().find(|e| &e.path == p))
            .or_else(|| {
                entries_snapshot
                    .iter()
                    .find(|e| self.editor_page_state.resource_page.selected_paths.contains(&e.path))
            })
            .cloned();

        let mut info_content = current_entry
            .as_ref()
            .map(resource_info_frame)
            .unwrap_or_default();
        if let Some(entry) = &current_entry
            && let Some(png_bytes) = &entry.icon_png
            && !info_content.is_empty()
        {
            let tex = self
                .editor_page_state
                .resource_page
                .icon_cache
                .entry(entry.path.clone())
                .or_insert_with(|| {
                    decode_icon_texture(ui.ctx(), &entry.path, png_bytes).unwrap_or_else(|| {
                        let fallback = egui::ColorImage::new([32, 32], Color32::TRANSPARENT);
                        ui.ctx().load_texture("empty_res_icon", fallback, egui::TextureOptions::LINEAR)
                    })
                });
            info_content.icon = Some(tex.id());
        }

        let widebar_w = 142.0_f32;
        let left_w = (width - widebar_w - 6.0).max(200.0);
        let bottom_rows = if kind.is_mod_like() { 2 } else { 1 };
        let show_incompat = self.preferences.show_mod_incompat;
        let default_channel = UpdateChannel::from_preference(&self.preferences.mod_update_channel);
        let deps_disabled = self.preferences.mod_dependencies_disabled;

        let selected_entries: Vec<ResourceEntry> = entries_snapshot
            .iter()
            .filter(|e| self.editor_page_state.resource_page.selected_paths.contains(&e.path))
            .cloned()
            .collect();
        let has_sel = !selected_entries.is_empty();
        let all_sel_locked = has_sel
            && selected_entries
                .iter()
                .all(|e| e.meta.as_ref().is_some_and(|m| m.lock_update));
        let has_unlocked_sel = selected_entries
            .iter()
            .any(|e| e.meta.as_ref().is_some_and(|m| !m.lock_update));
        let has_locked_sel = selected_entries
            .iter()
            .any(|e| e.meta.as_ref().is_some_and(|m| m.lock_update));
        let can_update = !entries_snapshot.is_empty() && !all_sel_locked;
        let can_change_version = selected_entries.len() == 1 && selected_entries[0].meta.is_some();
        let has_homepage = selected_entries.iter().any(|e| !e.effective_homepage().is_empty());

        let mut pending_action: Option<ResourceAction> = None;
        let mut toggle_single: Option<(PathBuf, bool)> = None;
        let mut clicked_row: Option<(usize, PathBuf)> = None;
        let mut double_clicked_row: Option<PathBuf> = None;

        // Handle dropped files anywhere over the editor page
        let dropped = ui.ctx().input(|i| i.raw.dropped_files.clone());
        let drop_paths: Vec<PathBuf> = dropped.into_iter().filter_map(|d| d.path).collect();
        if !drop_paths.is_empty() {
            match add_resource_files(&folder, &drop_paths) {
                Ok(n) if n > 0 => {
                    self.editor_page_state.resource_page.invalidate();
                    self.flash = format!("Added {n} resource(s).");
                }
                Ok(_) => {}
                Err(err) => self.show_error(err),
            }
        }

        // Keyboard shortcuts: Delete -> Remove, '+' -> Add File (when search lacks focus)
        if !ui.ctx().wants_keyboard_input() {
            if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) && has_sel {
                pending_action = Some(ResourceAction::Remove);
            } else if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Plus)) {
                pending_action = Some(ResourceAction::AddFile);
            }
        }

        let mut hidden_cols_dirty = false;
        let hidden_cols_snapshot = &mut self.editor_page_state.resource_page.hidden_cols;
        let mut header_menu_cb = |menu_ui: &mut Ui| {
            for col in all_cols {
                if !col.hideable() {
                    continue;
                }
                let mut visible = !hidden_cols_snapshot.contains(col.key());
                if menu_ui.checkbox(&mut visible, col.header_label()).changed() {
                    if visible {
                        hidden_cols_snapshot.remove(col.key());
                    } else {
                        hidden_cols_snapshot.insert(col.key().to_owned());
                    }
                    hidden_cols_dirty = true;
                    menu_ui.close_menu();
                }
            }
        };

        let icon_bad = self.artwork.glyphs.get("status-bad");
        let icon_linked = self.artwork.glyphs.get("status-linked");

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.allocate_ui_with_layout(vec2(left_w, height), Layout::top_down(Align::Min), |ui| {
                ui.set_width(left_w);
                ui.set_max_width(left_w);
                ui.spacing_mut().item_spacing.y = 4.0;

                if let Some(err) = &self.editor_page_state.resource_page.scan_error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }

                ui.label(&counts_text);

                let info_h = if info_content.is_empty() { 0.0 } else { 124.0 };
                let search_h = 24.0;
                let table_h = (height - 22.0 - info_h - search_h - 10.0).max(100.0);

                let (hi_bg, hi_fg) = Self::prism_highlight_colors(ui.visuals());
                let row_h = 22.0_f32;
                let selected_set = &self.editor_page_state.resource_page.selected_paths;
                let dark = ui.visuals().dark_mode;

                let table_id = format!("res_table_{}_{}", kind.id(), folder.display());
                widgets::data_table_frame(
                    ui,
                    &table_id,
                    left_w,
                    table_h,
                    &table_cols,
                    &mut self.editor_page_state.resource_page.sort_col,
                    Some("No items found."),
                    visible_indices.len(),
                    Some(&mut header_menu_cb),
                    |ui, vis_pos, col_widths, row_w| {
                        let entry_idx = visible_indices[vis_pos];
                        let entry = &entries_snapshot[entry_idx];
                        let is_sel = selected_set.contains(&entry.path);
                        let is_sym = fs::symlink_metadata(&entry.path)
                            .is_ok_and(|m| m.file_type().is_symlink());
                        let missing_deps = show_incompat
                            && kind.is_mod_like()
                            && entry
                                .requires_ids
                                .iter()
                                .any(|req| !installed_internal_ids.contains(req.as_str()));

                        let (row_rect, row_resp) = ui.allocate_exact_size(
                            vec2(row_w.max(left_w - 8.0), row_h),
                            Sense::click(),
                        );
                        let bg = if is_sel {
                            Some(hi_bg)
                        } else if row_resp.hovered() {
                            Some(ui.visuals().widgets.hovered.bg_fill)
                        } else if vis_pos % 2 == 1 {
                            Some(if dark {
                                Color32::from_gray(31)
                            } else {
                                Color32::from_gray(244)
                            })
                        } else {
                            None
                        };
                        if let Some(bg_col) = bg {
                            ui.painter().rect_filled(row_rect, 0.0, bg_col);
                        }
                        if row_resp.double_clicked() {
                            double_clicked_row = Some(entry.path.clone());
                        } else if row_resp.clicked() {
                            clicked_row = Some((vis_pos, entry.path.clone()));
                        } else if row_resp.secondary_clicked() && !is_sel {
                            clicked_row = Some((vis_pos, entry.path.clone()));
                        }

                        row_resp.context_menu(|menu_ui| {
                            if menu_ui.add_enabled(has_sel, egui::Button::new("Remove")).clicked() {
                                pending_action = Some(ResourceAction::Remove);
                                menu_ui.close_menu();
                            }
                            if menu_ui.add_enabled(has_sel, egui::Button::new("Enable")).clicked() {
                                pending_action = Some(ResourceAction::SetEnabled(true));
                                menu_ui.close_menu();
                            }
                            if menu_ui.add_enabled(has_sel, egui::Button::new("Disable")).clicked() {
                                pending_action = Some(ResourceAction::SetEnabled(false));
                                menu_ui.close_menu();
                            }
                            menu_ui.separator();
                            if menu_ui
                                .add_enabled(has_unlocked_sel, egui::Button::new("Lock Updates"))
                                .clicked()
                            {
                                pending_action = Some(ResourceAction::LockUpdates(true));
                                menu_ui.close_menu();
                            }
                            if menu_ui
                                .add_enabled(has_locked_sel, egui::Button::new("Unlock Updates"))
                                .clicked()
                            {
                                pending_action = Some(ResourceAction::LockUpdates(false));
                                menu_ui.close_menu();
                            }
                            if menu_ui
                                .add_enabled(can_change_version, egui::Button::new("Change Version"))
                                .clicked()
                            {
                                pending_action = Some(ResourceAction::ChangeVersion);
                                menu_ui.close_menu();
                            }
                            if menu_ui
                                .add_enabled(has_homepage, egui::Button::new("View Homepage"))
                                .clicked()
                            {
                                pending_action = Some(ResourceAction::ViewHomepage);
                                menu_ui.close_menu();
                            }
                            menu_ui.separator();
                            if menu_ui.button("Add File").clicked() {
                                pending_action = Some(ResourceAction::AddFile);
                                menu_ui.close_menu();
                            }
                            if menu_ui.button("View Folder").clicked() {
                                pending_action = Some(ResourceAction::ViewFolder);
                                menu_ui.close_menu();
                            }
                        });

                        let text_color = if is_sel {
                            hi_fg
                        } else if !entry.enabled {
                            ui.visuals().weak_text_color()
                        } else {
                            ui.visuals().text_color()
                        };
                        let mut x = row_rect.left();
                        for (c_idx, col) in visible_cols.iter().enumerate() {
                            let cw = col_widths[c_idx];
                            let cell_rect = egui::Rect::from_min_size(pos2(x, row_rect.top()), vec2(cw, row_h));
                            match col {
                                ResourceColumn::Active => {
                                    let mut checked = entry.enabled;
                                    ui.scope_builder(egui::UiBuilder::new().max_rect(cell_rect), |ui| {
                                        ui.with_layout(
                                            Layout::centered_and_justified(egui::Direction::LeftToRight),
                                            |ui| {
                                                if ui.checkbox(&mut checked, "").changed() {
                                                    toggle_single = Some((entry.path.clone(), checked));
                                                }
                                            },
                                        );
                                    });
                                }
                                ResourceColumn::Name => {
                                    let mut tx_left = cell_rect.left() + 6.0;
                                    if missing_deps && let Some(tex) = icon_bad {
                                        egui::Image::new(tex).paint_at(
                                            ui,
                                            egui::Rect::from_min_size(
                                                pos2(tx_left, cell_rect.center().y - 7.0),
                                                Vec2::splat(14.0),
                                            ),
                                        );
                                        tx_left += 16.0;
                                    }
                                    if is_sym && let Some(tex) = icon_linked {
                                        egui::Image::new(tex).paint_at(
                                            ui,
                                            egui::Rect::from_min_size(
                                                pos2(tx_left, cell_rect.center().y - 7.0),
                                                Vec2::splat(14.0),
                                            ),
                                        );
                                        tx_left += 16.0;
                                    }
                                    let max_w = (cell_rect.right() - tx_left - 4.0).max(16.0);
                                    let galley = ui.painter().layout(
                                        entry.name.clone(),
                                        egui::FontId::proportional(12.0),
                                        text_color,
                                        max_w,
                                    );
                                    ui.painter().with_clip_rect(cell_rect).galley(
                                        pos2(tx_left, cell_rect.center().y - galley.size().y.min(row_h) * 0.5),
                                        galley,
                                        text_color,
                                    );
                                }
                                ResourceColumn::Version => {
                                    let mut tx_left = cell_rect.left() + 6.0;
                                    if entry.meta.as_ref().is_some_and(|m| m.lock_update) {
                                        paint_padlock_icon(
                                            ui.painter(),
                                            pos2(tx_left + 6.0, cell_rect.center().y),
                                            text_color,
                                        );
                                        tx_left += 15.0;
                                    }
                                    paint_cell_text(
                                        ui,
                                        cell_rect,
                                        tx_left,
                                        entry.effective_version(),
                                        text_color,
                                    );
                                }
                                _ => {
                                    let text = format_column_value(entry, *col, &required_by_map);
                                    paint_cell_text(ui, cell_rect, cell_rect.left() + 6.0, &text, text_color);
                                }
                            }
                            x += cw;
                        }
                    },
                );

                let info_id = format!("res_info_{}", kind.id());
                if !info_content.is_empty()
                    && let Some(full) = widgets::info_frame(
                        ui,
                        &info_id,
                        left_w,
                        &info_content,
                    )
                {
                    if full.starts_with("http://") || full.starts_with("https://") {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(full));
                    } else {
                        self.editor_page_state.resource_page.full_text_popup = Some(full);
                    }
                }

                ui.add(
                    egui::TextEdit::singleline(
                        &mut self.editor_page_state.resource_page.search_text,
                    )
                    .hint_text("Search")
                    .desired_width(left_w - 4.0),
                );
            });

            let widebar_id = format!("res_widebar_{}", kind.id());
            let upd_split_id = format!("res_upd_split_{}", kind.id());
            let mut top_action: Option<ResourceAction> = None;
            let mut bottom_action: Option<ResourceAction> = None;
            widgets::widebar_split_panel(
                ui,
                &widebar_id,
                widebar_w,
                height,
                bottom_rows,
                |ui, w| {
                    if widgets::widebar_button(ui, w, kind.download_button_label(), true).clicked() {
                        top_action = Some(ResourceAction::Download);
                    }
                    let (upd_primary, _) = widgets::widebar_menu_button(
                        ui,
                        &upd_split_id,
                        w,
                        "Check for Updates",
                        can_update,
                        |menu_ui| {
                            if menu_ui.button("Check for Updates").clicked() {
                                top_action =
                                    Some(ResourceAction::CheckUpdates(Some(default_channel), false));
                                menu_ui.close_menu();
                            }
                            if kind.is_mod_like() {
                                if menu_ui
                                    .button("Check for Updates (Release only)")
                                    .clicked()
                                {
                                    top_action = Some(ResourceAction::CheckUpdates(
                                        Some(UpdateChannel::ReleasesOnly),
                                        false,
                                    ));
                                    menu_ui.close_menu();
                                }
                                if menu_ui
                                    .button("Check for Updates (Release and Beta)")
                                    .clicked()
                                {
                                    top_action = Some(ResourceAction::CheckUpdates(
                                        Some(UpdateChannel::ReleasesAndBetas),
                                        false,
                                    ));
                                    menu_ui.close_menu();
                                }
                                if menu_ui
                                    .button("Check for Updates (Release, Beta and Alpha)")
                                    .clicked()
                                {
                                    top_action = Some(ResourceAction::CheckUpdates(
                                        Some(UpdateChannel::AllReleases),
                                        false,
                                    ));
                                    menu_ui.close_menu();
                                }
                                if !deps_disabled
                                    && menu_ui.button("Verify Dependencies").clicked()
                                {
                                    top_action = Some(ResourceAction::CheckUpdates(
                                        Some(default_channel),
                                        true,
                                    ));
                                    menu_ui.close_menu();
                                }
                            }
                            menu_ui.separator();
                            if menu_ui
                                .add_enabled(has_sel, egui::Button::new("Reset Update Metadata"))
                                .clicked()
                            {
                                top_action = Some(ResourceAction::ResetMetadata);
                                menu_ui.close_menu();
                            }
                        },
                    );
                    if upd_primary {
                        top_action = Some(ResourceAction::CheckUpdates(Some(default_channel), false));
                    }
                    if widgets::widebar_button(ui, w, "Change Version", can_change_version)
                        .clicked()
                    {
                        top_action = Some(ResourceAction::ChangeVersion);
                    }
                    if widgets::widebar_button(ui, w, "Lock Updates", has_unlocked_sel).clicked() {
                        top_action = Some(ResourceAction::LockUpdates(true));
                    }
                    if widgets::widebar_button(ui, w, "Unlock Updates", has_locked_sel).clicked() {
                        top_action = Some(ResourceAction::LockUpdates(false));
                    }
                    if widgets::widebar_button(ui, w, "Add File", true).clicked() {
                        top_action = Some(ResourceAction::AddFile);
                    }
                    widgets::widebar_separator(ui);
                    if widgets::widebar_button(ui, w, "Remove", has_sel).clicked() {
                        top_action = Some(ResourceAction::Remove);
                    }
                    if widgets::widebar_button(ui, w, "Enable", has_sel).clicked() {
                        top_action = Some(ResourceAction::SetEnabled(true));
                    }
                    if widgets::widebar_button(ui, w, "Disable", has_sel).clicked() {
                        top_action = Some(ResourceAction::SetEnabled(false));
                    }
                    widgets::widebar_separator(ui);
                    if widgets::widebar_button(ui, w, "View Homepage", has_homepage).clicked() {
                        top_action = Some(ResourceAction::ViewHomepage);
                    }
                    if kind.is_mod_like()
                        && widgets::widebar_button(
                            ui,
                            w,
                            "Export List",
                            !entries_snapshot.is_empty(),
                        )
                        .clicked()
                    {
                        top_action = Some(ResourceAction::ExportList);
                    }
                },
                |ui, w| {
                    if widgets::widebar_button(ui, w, "View Folder", true).clicked() {
                        bottom_action = Some(ResourceAction::ViewFolder);
                    }
                    if kind.is_mod_like()
                        && widgets::widebar_button(ui, w, "View Configs", true).clicked()
                    {
                        bottom_action = Some(ResourceAction::ViewConfigs);
                    }
                },
            );
            pending_action = pending_action.or(top_action).or(bottom_action);
        });

        if hidden_cols_dirty {
            let vis_map: HashMap<String, bool> = all_cols
                .iter()
                .filter(|col| col.hideable())
                .map(|col| {
                    (
                        col.key().to_owned(),
                        !self
                            .editor_page_state
                            .resource_page
                            .hidden_cols
                            .contains(col.key()),
                    )
                })
                .collect();
            let _ = write_column_visibility(instance, kind.id(), &vis_map);
        }

        // Apply row selection clicks
        if let Some((vis_pos, path)) = clicked_row {
            let mods = ui.ctx().input(|i| i.modifiers);
            let state = &mut self.editor_page_state.resource_page;
            if mods.shift
                && let Some(anchor) = &state.last_clicked_path
                && let Some(anchor_vis) = visible_indices
                    .iter()
                    .position(|&idx| &entries_snapshot[idx].path == anchor)
            {
                let (lo, hi) = if anchor_vis <= vis_pos {
                    (anchor_vis, vis_pos)
                } else {
                    (vis_pos, anchor_vis)
                };
                if !mods.command && !mods.ctrl {
                    state.selected_paths.clear();
                }
                for idx in &visible_indices[lo..=hi] {
                    state.selected_paths.insert(entries_snapshot[*idx].path.clone());
                }
                state.last_clicked_path = Some(path);
            } else if mods.command || mods.ctrl {
                if state.selected_paths.contains(&path) {
                    state.selected_paths.remove(&path);
                } else {
                    state.selected_paths.insert(path.clone());
                }
                state.last_clicked_path = Some(path);
            } else {
                state.selected_paths.clear();
                state.selected_paths.insert(path.clone());
                state.last_clicked_path = Some(path);
            }
        }

        // Apply single checkbox toggle or double-click toggle
        if let Some((path, enable)) = toggle_single {
            self.apply_toggle_resource(&path, enable);
        } else if let Some(path) = double_clicked_row {
            if let Some(entry) = entries_snapshot.iter().find(|e| e.path == path) {
                let target_enable = !entry.enabled;
                self.apply_toggle_resource(&path, target_enable);
            }
        }

        // Execute deferred action
        if let Some(action) = pending_action {
            self.handle_resource_action(
                ui.ctx(),
                instance,
                kind,
                &folder,
                action,
                &selected_entries,
                &entries_snapshot,
            );
        }

        self.render_resource_modals(ui.ctx(), instance, kind, &folder);
    }

    fn apply_toggle_resource(&mut self, path: &Path, enable: bool) {
        match toggle_resource_enabled(path, enable) {
            Ok(new_path) => {
                let state = &mut self.editor_page_state.resource_page;
                if state.selected_paths.remove(path) {
                    state.selected_paths.insert(new_path.clone());
                }
                if state.last_clicked_path.as_deref() == Some(path) {
                    state.last_clicked_path = Some(new_path);
                }
                state.invalidate();
            }
            Err(err) => self.show_error(err),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_resource_action(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        kind: ResourceKind,
        folder: &Path,
        action: ResourceAction,
        selected: &[ResourceEntry],
        all_entries: &[ResourceEntry],
    ) {
        let is_running = self.launcher_cancel.is_some();
        let loaders = self.instance_loaders_for_mods(instance);
        let flame_client = self
            .preferences
            .flame_key_override
            .trim()
            .is_empty()
            .then(CurseForgeClient::from_config)
            .unwrap_or_else(|| CurseForgeClient::new(self.preferences.flame_key_override.trim()))
            .ok();

        match action {
            ResourceAction::Download => {
                if kind.is_mod_like() && loaders.is_empty() {
                    self.editor_page_state.resource_page.confirm_missing_loader = Some((
                        instance.clone(),
                        kind,
                        folder.to_path_buf(),
                        PendingModLoaderAction::Download,
                    ));
                    return;
                }
                let installed: HashSet<String> = all_entries
                    .iter()
                    .filter_map(|e| e.meta.as_ref().map(|m| m.project_id.clone()))
                    .filter(|s| !s.is_empty())
                    .collect();
                self.resource_browser = Some(ResourceBrowserModal::new_download(
                    kind,
                    folder.to_path_buf(),
                    instance.version.clone(),
                    loaders,
                    installed,
                    self.preferences.override_mod_download_loaders,
                    flame_client,
                ));
            }
            ResourceAction::CheckUpdates(channel_opt, include_deps) => {
                let channel = channel_opt
                    .unwrap_or_else(|| UpdateChannel::from_preference(&self.preferences.mod_update_channel));
                if kind.is_mod_like() && loaders.is_empty() {
                    self.editor_page_state.resource_page.confirm_missing_loader = Some((
                        instance.clone(),
                        kind,
                        folder.to_path_buf(),
                        PendingModLoaderAction::Update,
                    ));
                    return;
                }
                if self.preferences.mod_metadata_disabled {
                    self.editor_page_state.resource_page.info_popup = Some((
                        "Error".into(),
                        "Updates are unavailable when metadata is disabled!".into(),
                    ));
                    return;
                }
                let use_all = selected.is_empty();
                let targets = if use_all {
                    all_entries.to_vec()
                } else {
                    selected.to_vec()
                };
                let req_id = self.next_request_id();
                self.editor_page_state.resource_page.update_check_request =
                    Some((req_id, folder.to_path_buf(), kind));
                self.flash = "Checking for updates…".into();
                spawn_update_check(
                    ctx,
                    &self.tx,
                    req_id,
                    kind,
                    folder.to_path_buf(),
                    targets,
                    all_entries.to_vec(),
                    use_all,
                    instance.version.clone(),
                    loaders,
                    channel,
                    include_deps,
                    flame_client,
                );
            }
            ResourceAction::ResetMetadata => {
                if selected.is_empty() {
                    return;
                }
                if selected.len() > 1 {
                    self.editor_page_state.resource_page.confirm_reset_meta =
                        Some((kind, folder.to_path_buf(), selected.to_vec()));
                } else {
                    let refs: Vec<&ResourceEntry> = selected.iter().collect();
                    match reset_update_metadata(folder, &refs) {
                        Ok(n) => {
                            self.editor_page_state.resource_page.invalidate();
                            self.flash = format!("Reset metadata for {n} item(s).");
                        }
                        Err(err) => self.show_error(err),
                    }
                }
            }
            ResourceAction::ChangeVersion => {
                if kind.is_mod_like() && loaders.is_empty() {
                    self.editor_page_state.resource_page.confirm_missing_loader = Some((
                        instance.clone(),
                        kind,
                        folder.to_path_buf(),
                        PendingModLoaderAction::ChangeVersion,
                    ));
                    return;
                }
                if self.preferences.mod_metadata_disabled {
                    self.editor_page_state.resource_page.info_popup = Some((
                        "Error".into(),
                        "Version change is unavailable when metadata is disabled!".into(),
                    ));
                    return;
                }
                let Some(entry) = selected.first() else { return };
                let Some(meta) = &entry.meta else { return };
                let changing = ChangingResource {
                    old_path: entry.path.clone(),
                    name: entry.name.clone(),
                    provider: ProviderTab::from_str(&meta.provider),
                    project_id: meta.project_id.clone(),
                    installed_version_id: (!meta.version_id.is_empty()).then(|| meta.version_id.clone()),
                    installed_sha512: (meta.hash_format == "sha512" && !meta.hash.is_empty())
                        .then(|| meta.hash.clone()),
                    enabled: entry.enabled,
                };
                self.resource_browser = Some(ResourceBrowserModal::new_change_version(
                    ctx,
                    &self.tx,
                    kind,
                    folder.to_path_buf(),
                    instance.version.clone(),
                    loaders,
                    changing,
                    self.preferences.override_mod_download_loaders,
                    flame_client,
                ));
            }
            ResourceAction::LockUpdates(locked) => {
                let mut count = 0usize;
                for entry in selected {
                    if let Some(meta) = &entry.meta
                        && let Err(err) = set_update_lock(folder, meta, locked)
                    {
                        self.show_error(err);
                        return;
                    } else if entry.meta.is_some() {
                        count += 1;
                    }
                }
                if count > 0 {
                    self.editor_page_state.resource_page.invalidate();
                    self.flash = if locked {
                        format!("Locked updates for {count} item(s).")
                    } else {
                        format!("Unlocked updates for {count} item(s).")
                    };
                }
            }
            ResourceAction::AddFile => {
                if let Some(files) = rfd::FileDialog::new()
                    .set_title(format!("Select {}", kind.display_name()))
                    .add_filter(kind.display_name(), kind.extensions())
                    .pick_files()
                {
                    match add_resource_files(folder, &files) {
                        Ok(n) => {
                            self.editor_page_state.resource_page.invalidate();
                            self.flash = format!("Added {n} item(s).");
                        }
                        Err(err) => self.show_error(err),
                    }
                }
            }
            ResourceAction::Remove => {
                if selected.is_empty() {
                    return;
                }
                if is_running {
                    self.editor_page_state.resource_page.confirm_remove = Some(ConfirmRemoveModal {
                        kind,
                        folder: folder.to_path_buf(),
                        entries: selected.to_vec(),
                        prompt_kind: RemovePromptKind::Simple(
                            "Confirm Delete".into(),
                            "If you remove this resource while the game is running it may crash your game.\nAre you sure you want to do this?".into(),
                        ),
                        disable_dependents: Vec::new(),
                    });
                    return;
                }
                if selected.len() > 1 || selected.iter().any(|e| e.is_dir) {
                    let msg = if selected.len() > 1 {
                        format!(
                            "You are about to remove {} items.\nThese items will be permanently removed or sent to Trash.\n\nAre you sure?",
                            selected.len()
                        )
                    } else {
                        format!(
                            "You are about to remove the folder \"{}\".\n\nAre you sure?",
                            selected[0].file_name
                        )
                    };
                    self.editor_page_state.resource_page.confirm_remove = Some(ConfirmRemoveModal {
                        kind,
                        folder: folder.to_path_buf(),
                        entries: selected.to_vec(),
                        prompt_kind: RemovePromptKind::Simple("Confirm Removal".into(), msg),
                        disable_dependents: Vec::new(),
                    });
                    return;
                }
                let removed_ids: HashSet<&str> =
                    selected.iter().map(|e| e.internal_id.as_str()).collect();
                let affected: Vec<ResourceEntry> = if kind.is_mod_like() {
                    all_entries
                        .iter()
                        .filter(|e| {
                            e.enabled
                                && !removed_ids.contains(e.internal_id.as_str())
                                && e.requires_ids.iter().any(|r| removed_ids.contains(r.as_str()))
                        })
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
                if !affected.is_empty() {
                    let names = affected
                        .iter()
                        .map(|e| format!("- {} ({})", e.name, e.internal_id))
                        .collect();
                    self.editor_page_state.resource_page.confirm_remove = Some(ConfirmRemoveModal {
                        kind,
                        folder: folder.to_path_buf(),
                        entries: selected.to_vec(),
                        prompt_kind: RemovePromptKind::DependCascade(affected.len(), names),
                        disable_dependents: affected,
                    });
                    return;
                }
                let refs: Vec<&ResourceEntry> = selected.iter().collect();
                match remove_resources(folder, &refs) {
                    Ok(()) => {
                        self.editor_page_state.resource_page.invalidate();
                        self.flash = "Removed selected item.".into();
                    }
                    Err(err) => self.show_error(err),
                }
            }
            ResourceAction::SetEnabled(enable) => {
                for entry in selected {
                    self.apply_toggle_resource(&entry.path, enable);
                }
            }
            ResourceAction::ViewHomepage => {
                for entry in selected {
                    let url = entry.effective_homepage();
                    if !url.is_empty() {
                        ctx.open_url(egui::OpenUrl::new_tab(url));
                    }
                }
            }
            ResourceAction::ExportList => {
                let items = if selected.is_empty() {
                    all_entries.to_vec()
                } else {
                    selected.to_vec()
                };
                self.editor_page_state.resource_page.export_dialog =
                    Some(ExportModListModal::new(instance.name.clone(), items));
            }
            ResourceAction::ViewFolder => {
                let _ = fs::create_dir_all(folder);
                self.open(folder);
            }
            ResourceAction::ViewConfigs => {
                let cfg = instance.game_dir().join("config");
                let _ = fs::create_dir_all(&cfg);
                self.open(&cfg);
            }
        }
    }

    pub(in crate::ui) fn receive_resource_browser_event(
        &mut self,
        ctx: &Context,
        event: ResourceBrowserEvent,
    ) {
        let Some(browser) = &mut self.resource_browser else {
            return;
        };
        if let Some(result) = browser.receive(event, ctx, &self.tx) {
            self.resource_browser = None;
            self.editor_page_state.resource_page.invalidate();
            self.reload();
            match result {
                Ok(report) => {
                    if !report.blocked.is_empty() {
                        let links: Vec<String> = report
                            .blocked
                            .iter()
                            .map(|(n, f, _)| format!("{n} ({f})"))
                            .collect();
                        self.editor_page_state.resource_page.info_popup = Some((
                            "Blocked Downloads".into(),
                            format!(
                                "Some CurseForge mods disallow third-party downloads:\n{}",
                                links.join("\n")
                            ),
                        ));
                    } else if !report.warnings.is_empty() {
                        self.editor_page_state.resource_page.info_popup =
                            Some(("Warnings".into(), report.warnings.join("\n")));
                    }
                    self.flash = format!("Downloaded {} resource(s).", report.installed);
                }
                Err(err) => self.show_error(err),
            }
        }
    }

    pub(in crate::ui) fn receive_resource_update_event(&mut self, event: ResourceUpdateCheckEvent) {
        let ResourceUpdateCheckEvent::Completed(id, report) = event;
        let expected = self
            .editor_page_state
            .resource_page
            .update_check_request
            .as_ref()
            .map(|(r, _, _)| *r);
        if expected != Some(id) {
            return;
        }
        self.editor_page_state.resource_page.update_check_request = None;
        self.flash.clear();

        if report.updates.is_empty() && report.failed_checks.is_empty() {
            let plural = report.kind.display_name().to_ascii_lowercase();
            let msg = if report.checked_count == 1
                && let Some(name) = report.first_checked_name
            {
                format!("'{name}' is up-to-date! :)")
            } else if report.used_all {
                format!("All {plural} are up-to-date! :)")
            } else {
                format!("All selected {plural} are up-to-date! :)")
            };
            self.editor_page_state.resource_page.info_popup =
                Some(("Update checker".into(), msg));
        } else {
            self.resource_update_dialog = Some(ResourceUpdateDialog::from_report(report));
        }
    }

    pub(in crate::ui) fn receive_resource_update_applied(&mut self, result: Result<String>) {
        self.resource_update_dialog = None;
        self.editor_page_state.resource_page.invalidate();
        self.reload();
        match result {
            Ok(msg) => self.flash = msg,
            Err(err) => self.show_error(err),
        }
    }

    fn render_resource_modals(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        _kind: ResourceKind,
        _folder: &Path,
    ) {
        // 1. Download / Change Version browser modal
        if let Some(mut browser) = self.resource_browser.take() {
            let mut override_pref = self.preferences.override_mod_download_loaders;
            let action = browser.show(
                ctx,
                &self.tx,
                &self.artwork,
                &mut override_pref,
                self.preferences.mod_dependencies_disabled,
            );
            if override_pref != self.preferences.override_mod_download_loaders {
                self.preferences.override_mod_download_loaders = override_pref;
                let _ = self.preferences.write(&self.store.root);
            }
            if matches!(action, BrowserAction::KeepOpen) {
                self.resource_browser = Some(browser);
            }
        }

        // 2. ResourceUpdateDialog
        if let Some(mut upd_dlg) = self.resource_update_dialog.take() {
            let flame_client = self
                .preferences
                .flame_key_override
                .trim()
                .is_empty()
                .then(CurseForgeClient::from_config)
                .unwrap_or_else(|| CurseForgeClient::new(self.preferences.flame_key_override.trim()))
                .ok();
            let act = upd_dlg.show(ctx, &self.tx, flame_client);
            match act {
                UpdateDialogAction::KeepOpen => {
                    self.resource_update_dialog = Some(upd_dlg);
                }
                UpdateDialogAction::DisableUnavailableAndApply => {
                    if let Some(rep) = &upd_dlg.report {
                        for (name, _, _) in &rep.failed_checks {
                            if let Some(entry) = self
                                .editor_page_state
                                .resource_page
                                .entries
                                .iter()
                                .find(|e| &e.name == name)
                                .cloned()
                            {
                                let _ = toggle_resource_enabled(&entry.path, false);
                            }
                        }
                        self.editor_page_state.resource_page.invalidate();
                    }
                    self.resource_update_dialog = Some(upd_dlg);
                }
                UpdateDialogAction::Closed => {}
            }
        }

        // 3. Remove confirmation modal (multi/folder/running/dependencies)
        if let Some(modal_state) = self.editor_page_state.resource_page.confirm_remove.take() {
            let modal = egui::Modal::new(Id::new("confirm_resource_remove")).show(ctx, |ui| {
                ui.set_width(420.0);
                match &modal_state.prompt_kind {
                    RemovePromptKind::Simple(title, msg) => {
                        ui.heading(title);
                        ui.separator();
                        ui.label(msg);
                        let ans = widgets::dialog_buttons(ui, |ui| {
                            (ui.button("Yes").clicked(), ui.button("No").clicked())
                        });
                        (ans.0, false, ans.1)
                    }
                    RemovePromptKind::DependCascade(count, details) => {
                        ui.heading("Confirm Disable");
                        ui.separator();
                        ui.label(format!(
                            "The mods you are trying to delete are required by {count} mods.\nDo you want to disable them?"
                        ));
                        egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                            for d in details {
                                ui.label(d);
                            }
                        });
                        ui.horizontal(|ui| {
                            let yes = ui.button("Yes").clicked();
                            let no = ui.button("No").clicked();
                            let cancel = ui.button("Cancel").clicked();
                            (yes, no, cancel)
                        })
                        .inner
                    }
                }
            });
            let (yes, no_keep_remove, cancel) = modal.inner;
            if yes || no_keep_remove {
                if yes {
                    for dep in &modal_state.disable_dependents {
                        let _ = toggle_resource_enabled(&dep.path, false);
                    }
                }
                let refs: Vec<&ResourceEntry> = modal_state.entries.iter().collect();
                if let Err(err) = remove_resources(&modal_state.folder, &refs) {
                    self.show_error(err);
                } else {
                    self.editor_page_state.resource_page.invalidate();
                    self.flash = format!("Removed {} item(s).", modal_state.entries.len());
                }
                let _ = modal_state.kind;
            } else if !cancel && !widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.resource_page.confirm_remove = Some(modal_state);
            }
        }

        // 4. Reset Update Metadata confirmation
        if let Some((kind, folder, entries)) =
            self.editor_page_state.resource_page.confirm_reset_meta.take()
        {
            let modal = egui::Modal::new(Id::new("confirm_reset_metadata")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading("Confirm Removal");
                ui.separator();
                ui.label(format!(
                    "You are about to remove the metadata for {} {}.\nAre you sure?",
                    entries.len(),
                    kind.display_name().to_ascii_lowercase()
                ));
                widgets::dialog_buttons(ui, |ui| (ui.button("Yes").clicked(), ui.button("No").clicked()))
            });
            if modal.inner.0 {
                let refs: Vec<&ResourceEntry> = entries.iter().collect();
                match reset_update_metadata(&folder, &refs) {
                    Ok(n) => {
                        self.editor_page_state.resource_page.invalidate();
                        self.flash = format!("Removed metadata for {n} item(s).");
                    }
                    Err(err) => self.show_error(err),
                }
            } else if !modal.inner.1 && !widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.resource_page.confirm_reset_meta =
                    Some((kind, folder, entries));
            }
        }

        // 5. Missing Mod Loader prompt (`ModFolderPage::handleNoModLoader`)
        if let Some((inst, _kind, _folder, _act)) =
            self.editor_page_state.resource_page.confirm_missing_loader.take()
        {
            let modal = egui::Modal::new(Id::new("confirm_missing_mod_loader")).show(ctx, |ui| {
                ui.set_width(390.0);
                ui.heading("Missing Mod Loader");
                ui.separator();
                ui.label("You need to install a compatible mod loader before installing mods. Would you like to do so?");
                widgets::dialog_buttons(ui, |ui| (ui.button("Yes").clicked(), ui.button("No").clicked()))
            });
            if modal.inner.0 {
                self.open_install_loader_dialog(ctx, &inst.version);
            } else if !modal.inner.1 && !widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.resource_page.confirm_missing_loader =
                    Some((inst, _kind, _folder, _act));
            }
        }
        // Keep Version's InstallLoader modal functional even from Mods tab
        if self.editor_page_state.version_page.install_loader.is_some() {
            let comps = load_instance_components(instance).unwrap_or_default();
            self.render_version_subdialogs(ctx, instance, &comps, &instance.version);
        }

        // 6. Export To Mod List dialog (`ExportToModListDialog`)
        if let Some(mut exp) = self.editor_page_state.resource_page.export_dialog.take() {
            let mut keep = true;
            let modal = egui::Modal::new(Id::new("export_mod_list_modal")).show(ctx, |ui| {
                ui.set_width(600.0);
                ui.heading("Export Pack to ModList");
                ui.separator();

                let old_fmt = exp.format;
                ui.horizontal(|ui| {
                    ui.label("Format");
                    egui::ComboBox::from_id_salt("export_list_fmt_combo")
                        .selected_text(exp.format.label())
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for fmt in ExportListFormat::ALL {
                                ui.selectable_value(&mut exp.format, fmt, fmt.label());
                            }
                        });
                });
                if old_fmt != exp.format {
                    exp.template_dirty = exp.format == ExportListFormat::Custom;
                    exp.refresh();
                }

                ui.add_space(4.0);
                let mut changed = false;
                if exp.format == ExportListFormat::Custom {
                    ui.label("Template (placeholders: {name}, {mod_id}, {url}, {version}, {authors}, {filename})");
                    if ui
                        .add(
                            egui::TextEdit::multiline(&mut exp.custom_template)
                                .desired_rows(2)
                                .desired_width(ui.available_width()),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        for (label, tok) in [
                            ("Version", "{version}"),
                            ("Authors", "{authors}"),
                            ("URL", "{url}"),
                            ("Filename", "{filename}"),
                        ] {
                            if ui.button(label).clicked() {
                                exp.custom_template.push_str(tok);
                                changed = true;
                            }
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        changed |= ui.checkbox(&mut exp.version, "Version").changed();
                        changed |= ui.checkbox(&mut exp.authors, "Authors").changed();
                        changed |= ui.checkbox(&mut exp.url, "URL").changed();
                        changed |= ui.checkbox(&mut exp.filename, "Filename").changed();
                    });
                }
                if changed {
                    exp.refresh();
                }

                ui.add_space(4.0);
                ui.label("Result");
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut exp.output.clone())
                            .desired_rows(8)
                            .desired_width(ui.available_width()),
                    );
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        ctx.copy_text(exp.output.clone());
                        self.flash = "Copied mod list to clipboard.".into();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                        if ui.button("Save").clicked() {
                            let default_name = format!(
                                "{}{}",
                                exp.instance_name
                                    .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_"),
                                exp.extension()
                            );
                            if let Some(path) = rfd::FileDialog::new()
                                .set_title(format!("Export {}", exp.instance_name))
                                .set_file_name(&default_name)
                                .add_filter("List", &["txt", "html", "md", "json", "csv"])
                                .save_file()
                            {
                                match fs::write(&path, exp.output.as_bytes()) {
                                    Ok(()) => {
                                        self.flash = format!("Exported list to {}.", path.display());
                                        keep = false;
                                    }
                                    Err(err) => self.show_error(err.into()),
                                }
                            }
                        }
                    });
                });
            });
            if keep && !widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.resource_page.export_dialog = Some(exp);
            }
        }

        // 7. Generic Info popup (`'...' is up-to-date! :)`, etc.)
        if let Some((title, body)) = self.editor_page_state.resource_page.info_popup.take() {
            let modal = egui::Modal::new(Id::new("resource_info_popup")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading(&title);
                ui.separator();
                ui.label(&body);
                widgets::dialog_buttons(ui, |ui| (ui.button("OK").clicked(), false))
            });
            if !modal.inner.0 && !widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.resource_page.info_popup = Some((title, body));
            }
        }

        // 8. Full description / license elided text popup
        if let Some(full) = self.editor_page_state.resource_page.full_text_popup.take() {
            let modal = egui::Modal::new(Id::new("resource_full_text_popup")).show(ctx, |ui| {
                ui.set_width(480.0);
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    ui.label(&full);
                });
                widgets::dialog_buttons(ui, |ui| (ui.button("Close").clicked(), false))
            });
            if !modal.inner.0 && !widgets::dialog_escape(ctx, &modal) {
                self.editor_page_state.resource_page.full_text_popup = Some(full);
            }
        }
    }
}

fn build_required_by_map(entries: &[ResourceEntry]) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for entry in entries {
        for req in &entry.requires_ids {
            map.entry(req.clone()).or_default().push(entry.name.clone());
        }
    }
    map
}

fn format_column_value(
    entry: &ResourceEntry,
    col: ResourceColumn,
    required_by: &HashMap<String, Vec<String>>,
) -> String {
    match col {
        ResourceColumn::Active => String::new(),
        ResourceColumn::Name => entry.name.clone(),
        ResourceColumn::Version => entry.effective_version().to_owned(),
        ResourceColumn::PackFormat => entry.pack_format.clone(),
        ResourceColumn::LastModified => entry.modified.clone(),
        ResourceColumn::Provider => entry
            .meta
            .as_ref()
            .map(|m| m.provider_display().to_owned())
            .unwrap_or_default(),
        ResourceColumn::Size => format_byte_size(entry.size_bytes),
        ResourceColumn::Side => entry
            .meta
            .as_ref()
            .map(|m| capitalize_first(&m.side))
            .unwrap_or_default(),
        ResourceColumn::Loaders => entry
            .meta
            .as_ref()
            .map(|m| m.loaders.join(", "))
            .unwrap_or_default(),
        ResourceColumn::MinecraftVersions => entry
            .meta
            .as_ref()
            .map(|m| m.mc_versions.join(", "))
            .unwrap_or_default(),
        ResourceColumn::ReleaseType => entry
            .meta
            .as_ref()
            .map(|m| capitalize_first(&m.release_type))
            .unwrap_or_default(),
        ResourceColumn::Requires => {
            if entry.requires_ids.is_empty() {
                String::new()
            } else {
                entry.requires_ids.len().to_string()
            }
        }
        ResourceColumn::RequiredBy => {
            let count = required_by
                .get(&entry.internal_id)
                .map_or(entry.required_by_count, Vec::len);
            if count == 0 {
                String::new()
            } else {
                count.to_string()
            }
        }
        ResourceColumn::FileName => entry.file_name.clone(),
    }
}

fn compare_resource_entries(
    a: &ResourceEntry,
    b: &ResourceEntry,
    col: ResourceColumn,
    required_by: &HashMap<String, Vec<String>>,
) -> std::cmp::Ordering {
    match col {
        ResourceColumn::Active => a.enabled.cmp(&b.enabled),
        ResourceColumn::LastModified => a.modified_epoch.cmp(&b.modified_epoch),
        ResourceColumn::Size => a.size_bytes.cmp(&b.size_bytes),
        ResourceColumn::Requires => a.requires_ids.len().cmp(&b.requires_ids.len()),
        ResourceColumn::RequiredBy => {
            let ca = required_by.get(&a.internal_id).map_or(0, Vec::len);
            let cb = required_by.get(&b.internal_id).map_or(0, Vec::len);
            ca.cmp(&cb)
        }
        _ => {
            let va = format_column_value(a, col, required_by).to_lowercase();
            let vb = format_column_value(b, col, required_by).to_lowercase();
            va.cmp(&vb)
        }
    }
    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
}

fn paint_cell_text(ui: &Ui, cell_rect: egui::Rect, x: f32, text: &str, color: Color32) {
    if text.is_empty() {
        return;
    }
    let max_w = (cell_rect.right() - x - 4.0).max(8.0);
    let galley = ui
        .painter()
        .layout(text.to_owned(), egui::FontId::proportional(12.0), color, max_w);
    ui.painter().with_clip_rect(cell_rect).galley(
        pos2(x, cell_rect.center().y - galley.size().y.min(22.0) * 0.5),
        galley,
        color,
    );
}

fn resource_info_frame(entry: &ResourceEntry) -> widgets::InfoFrameContent {
    widgets::InfoFrameContent {
        name: entry.name.clone(),
        homepage: entry.effective_homepage(),
        authors: entry.authors.clone(),
        description: entry.description.clone(),
        issue_tracker: entry.issue_tracker.clone(),
        licenses: entry
            .licenses
            .iter()
            .map(|l| (l.clone(), String::new(), String::new()))
            .collect(),
        icon: None,
    }
}

fn decode_icon_texture(
    ctx: &Context,
    path: &Path,
    png_bytes: &[u8],
) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(png_bytes).ok()?.to_rgba8();
    let thumb = image::imageops::thumbnail(&img, 48, 48);
    let size = [thumb.width() as usize, thumb.height() as usize];
    let cimg = egui::ColorImage::from_rgba_unmultiplied(size, thumb.as_raw());
    Some(ctx.load_texture(
        format!("res_icon_{}", path.display()),
        cimg,
        egui::TextureOptions::LINEAR,
    ))
}

fn format_byte_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if (bytes as f64) >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if (bytes as f64) >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn paint_padlock_icon(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    let body = egui::Rect::from_center_size(pos2(center.x, center.y + 2.0), vec2(8.0, 6.0));
    painter.rect_filled(body, 1.0, color);
    painter.circle_stroke(
        pos2(center.x, center.y - 2.0),
        2.5,
        egui::Stroke::new(1.2_f32, color),
    );
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}
