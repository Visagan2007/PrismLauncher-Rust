use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use eframe::egui::{self, Align, Color32, Context, Id, Layout, Sense, Ui, pos2, vec2};

use super::widgets;
use super::{
    Dialog, EditPage, IO_CACHE_TTL, Launcher, MessageBoxResult, MessageBoxSpec, MessageBoxState,
    MessageButton, SettingPage, show_embedded_message_modal, spawn_request,
};
use crate::instances::{Instance, resources::ResourceKind};
use crate::minecraft::{self, LaunchTarget};
use crate::worlds::{
    WorldInfo, copy_world_with_name, delete_world, install_world_zip, list_worlds_in_saves,
    rename_world, reset_world_icon,
};

#[derive(Default)]
pub(in crate::ui) struct WorldsPageState {
    cached_saves_dir: Option<PathBuf>,
    cached_at: Option<Instant>,
    worlds: Vec<WorldInfo>,
    scan_error: Option<String>,
    selected_folders: BTreeSet<String>,
    last_clicked_folder: Option<String>,
    sort_col: Option<(usize, bool)>,
    icon_cache: HashMap<PathBuf, Option<egui::TextureHandle>>,
    modal: Option<WorldsModal>,
    data_packs_world: Option<(String, PathBuf)>,
}

impl WorldsPageState {
    pub(in crate::ui) fn invalidate(&mut self) {
        self.cached_at = None;
    }

    fn ensure_loaded(&mut self, saves_dir: &Path) {
        if self.sort_col.is_none() {
            self.sort_col = Some((2, false));
        }
        let valid = self
            .cached_saves_dir
            .as_ref()
            .is_some_and(|dir| dir == saves_dir)
            && self.cached_at.is_some_and(|at| at.elapsed() < IO_CACHE_TTL);
        if valid {
            return;
        }
        self.cached_saves_dir = Some(saves_dir.to_path_buf());
        self.cached_at = Some(Instant::now());
        self.icon_cache.clear();
        match list_worlds_in_saves(saves_dir) {
            Ok(list) => {
                let existing: HashSet<String> =
                    list.iter().map(|w| w.folder_name.clone()).collect();
                self.worlds = list;
                self.scan_error = None;
                self.selected_folders.retain(|f| existing.contains(f));
                if let Some(last) = &self.last_clicked_folder
                    && !existing.contains(last)
                {
                    self.last_clicked_folder = None;
                }
            }
            Err(err) => {
                self.worlds.clear();
                self.scan_error = Some(format!("{err:#}"));
            }
        }
    }
}

#[derive(Clone)]
enum PendingWorldAction {
    Rename(WorldInfo),
    Copy(WorldInfo),
    Delete(Vec<WorldInfo>),
    DataPacks(WorldInfo),
    Tool {
        world: WorldInfo,
        name: String,
        command: String,
    },
}

enum WorldsModal {
    ConfirmRunning {
        title: String,
        action: PendingWorldAction,
        msg_state: MessageBoxState,
    },
    InputName {
        title: String,
        prompt: String,
        buffer: String,
        focus_requested: bool,
        is_copy: bool,
        world: WorldInfo,
    },
    ConfirmDelete {
        worlds: Vec<WorldInfo>,
        msg_state: MessageBoxState,
    },
}

impl Launcher {
    pub(super) fn editor_worlds_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        width: f32,
        height: f32,
    ) {
        let game_dir = match instance.checked_game_dir() {
            Ok(path) => path,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                return;
            }
        };
        let saves_dir = game_dir.join("saves");

        // Trigger Quick Play check once asynchronously without blocking the table.
        let request = self
            .world_join_support
            .entry(instance.version.clone())
            .or_default();
        if matches!(request, super::Request::Idle) && !ui.is_sizing_pass() {
            let (root, version) = (self.store.root.clone(), instance.version.clone());
            *request = spawn_request(ui.ctx(), &self.tx, move |id| {
                let result = minecraft::supports_world_join(&root, &version);
                super::Event::WorldJoinSupport(version, id, result)
            });
        }
        let supports_join = self
            .world_join_support
            .get(&instance.version)
            .and_then(|req| req.ready())
            .copied()
            .unwrap_or(false);
        let is_running = self.is_instance_running(instance);

        ui.ctx().request_repaint_after(IO_CACHE_TTL);
        self.editor_page_state.worlds_page.ensure_loaded(&saves_dir);

        // Handle dropped .zip files
        let dropped_zips: Vec<PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|d| d.path.clone())
                .filter(|p| {
                    p.extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
                })
                .collect()
        });
        if !dropped_zips.is_empty() {
            let mut imported = 0usize;
            for zip_path in dropped_zips {
                match install_world_zip(&saves_dir, &zip_path) {
                    Ok(_) => imported += 1,
                    Err(err) => self.show_error(err.context("Import world zip")),
                }
            }
            if imported > 0 {
                self.editor_page_state.worlds_page.invalidate();
                self.flash = format!("Imported {imported} world(s).");
            }
        }

        // Snapshot sorted worlds
        let mut sorted: Vec<WorldInfo> = self.editor_page_state.worlds_page.worlds.clone();
        let (sort_col, sort_asc) = self
            .editor_page_state
            .worlds_page
            .sort_col
            .unwrap_or((2, false));
        sorted.sort_by(|a, b| {
            let ord = match sort_col {
                0 => a
                    .display_name()
                    .to_ascii_lowercase()
                    .cmp(&b.display_name().to_ascii_lowercase()),
                1 => a
                    .game_mode
                    .to_ascii_lowercase()
                    .cmp(&b.game_mode.to_ascii_lowercase()),
                2 => a.last_played.unwrap_or(0).cmp(&b.last_played.unwrap_or(0)),
                3 => a.size_bytes.cmp(&b.size_bytes),
                _ => std::cmp::Ordering::Equal,
            };
            if sort_asc { ord } else { ord.reverse() }
        });

        let selected_worlds: Vec<WorldInfo> = sorted
            .iter()
            .filter(|w| {
                self.editor_page_state
                    .worlds_page
                    .selected_folders
                    .contains(&w.folder_name)
            })
            .cloned()
            .collect();
        let single_sel = (selected_worlds.len() == 1).then(|| selected_worlds[0].clone());
        let any_sel = !selected_worlds.is_empty();
        let any_has_icon = selected_worlds
            .iter()
            .any(|w| w.path.join("icon.png").is_file());

        // Keyboard shortcuts when no modal has focus
        let mut triggered_action: Option<PendingWorldAction> = None;
        let mut triggered_add = false;
        let mut triggered_join: Option<WorldInfo> = None;
        let mut triggered_reset_icon = false;
        let mut triggered_copy_seed = false;
        let mut triggered_refresh = false;
        let mut triggered_open_folder = false;
        let mut triggered_open_tools_settings = false;

        if self.editor_page_state.worlds_page.modal.is_none()
            && self.editor_page_state.worlds_page.data_packs_world.is_none()
            && !ui.ctx().wants_keyboard_input()
        {
            if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
                && any_sel
            {
                triggered_action = Some(PendingWorldAction::Delete(selected_worlds.clone()));
            } else if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5))
            {
                triggered_refresh = true;
            }
        }

        let widebar_w = widgets::widebar_width(
            ui,
            &["Data Packs", "Reset Icon", "Copy Seed", "Refresh", "View Folder"],
            &["Tools"],
            widgets::WIDEBAR_MIN_WIDTH,
        );
        let left_w = (width - widebar_w - 6.0).max(200.0);
        let cols = [
            widgets::DataTableColumn {
                id: "name",
                title: "Name",
                sizing: widgets::ColumnSizing::Stretch { min: 180.0 },
                sortable: true,
                tooltip: None,
            },
            widgets::DataTableColumn {
                id: "gamemode",
                title: "Game Mode",
                sizing: widgets::ColumnSizing::Interactive(110.0),
                sortable: true,
                tooltip: None,
            },
            widgets::DataTableColumn {
                id: "lastplayed",
                title: "Last Played",
                sizing: widgets::ColumnSizing::Interactive(135.0),
                sortable: true,
                tooltip: None,
            },
            widgets::DataTableColumn {
                id: "size",
                title: "Size",
                sizing: widgets::ColumnSizing::Fixed(80.0),
                sortable: true,
                tooltip: None,
            },
        ];

        // Preload textures for worlds with `icon.png` so paint closure avoids mutable cache borrows
        for w in &sorted {
            if !self
                .editor_page_state
                .worlds_page
                .icon_cache
                .contains_key(&w.path)
            {
                let tex = load_world_icon_texture(ui.ctx(), &w.path);
                self.editor_page_state
                    .worlds_page
                    .icon_cache
                    .insert(w.path.clone(), tex);
            }
        }

        let (hi_bg, hi_fg, _) = self.editor_accent_colors(ui.visuals());
        let dark = ui.visuals().dark_mode;
        let fallback_icon = self.artwork.glyphs.get("unknown_server").cloned();
        let linked_badge = self.artwork.glyphs.get("status-linked").cloned();
        let world_tools = self.preferences.world_tools.clone();
        let selected_set = self.editor_page_state.worlds_page.selected_folders.clone();
        let mut clicked_row: Option<(usize, String)> = None;
        let mut double_clicked_world: Option<WorldInfo> = None;

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.allocate_ui_with_layout(vec2(left_w, height), Layout::top_down(Align::Min), |ui| {
                if let Some(err) = &self.editor_page_state.worlds_page.scan_error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
                let table_h = height.max(120.0);
                let row_h = 70.0_f32;
                let selected_worlds_ctx = selected_worlds.clone();
                let single_sel_ctx = single_sel.clone();
                let world_tools_ctx = world_tools.clone();

                widgets::data_table_frame(
                    ui,
                    "worlds_table",
                    left_w,
                    table_h,
                    &cols,
                    &mut self.editor_page_state.worlds_page.sort_col,
                    Some("No worlds found."),
                    sorted.len(),
                    None,
                    |ui, idx, col_widths, row_w| {
                        let world = &sorted[idx];
                        let is_sel = selected_set.contains(&world.folder_name);
                        let (row_rect, row_resp) = ui.allocate_exact_size(
                            vec2(row_w.max(left_w - 8.0), row_h),
                            Sense::click(),
                        );
                        let bg = if is_sel {
                            Some(hi_bg)
                        } else if row_resp.hovered() {
                            Some(ui.visuals().widgets.hovered.bg_fill)
                        } else if idx % 2 == 1 {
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
                            if supports_join && !is_running {
                                double_clicked_world = Some(world.clone());
                            }
                        } else if row_resp.clicked() {
                            clicked_row = Some((idx, world.folder_name.clone()));
                        } else if row_resp.secondary_clicked() && !is_sel {
                            clicked_row = Some((idx, world.folder_name.clone()));
                        }

                        let fg = if is_sel {
                            hi_fg
                        } else {
                            ui.visuals().text_color()
                        };
                        let weak_fg = if is_sel {
                            hi_fg
                        } else {
                            ui.visuals().weak_text_color()
                        };

                        let mut x = row_rect.left();
                        // Col 0: Name + 64x64 icon + optional symlink badge
                        let w0 = col_widths[0];
                        let name_cell = egui::Rect::from_min_size(
                            pos2(x, row_rect.top()),
                            vec2(w0, row_h),
                        );
                        let icon_rect = egui::Rect::from_min_size(
                            pos2(name_cell.left() + 4.0, name_cell.top() + 3.0),
                            vec2(64.0, 64.0),
                        );
                        let icon_tex = self
                            .editor_page_state
                            .worlds_page
                            .icon_cache
                            .get(&world.path)
                            .and_then(|opt| opt.as_ref())
                            .or(fallback_icon.as_ref());
                        if let Some(tex) = icon_tex {
                            ui.painter().image(
                                tex.id(),
                                icon_rect,
                                egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        let is_linked = world.is_symlink();
                        if is_linked && let Some(badge) = &linked_badge {
                            let badge_rect = egui::Rect::from_min_size(
                                pos2(icon_rect.right() - 16.0, icon_rect.bottom() - 16.0),
                                vec2(16.0, 16.0),
                            );
                            ui.painter().image(
                                badge.id(),
                                badge_rect,
                                egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }

                        let text_left = icon_rect.right() + 8.0;
                        let text_clip = egui::Rect::from_min_max(
                            pos2(text_left, name_cell.top()),
                            name_cell.right_bottom(),
                        );
                        let display_title = world.display_name();
                        if world.folder_name != display_title {
                            ui.painter().with_clip_rect(text_clip).text(
                                pos2(text_left, name_cell.center().y - 9.0),
                                egui::Align2::LEFT_CENTER,
                                display_title,
                                egui::FontId::proportional(13.0),
                                fg,
                            );
                            ui.painter().with_clip_rect(text_clip).text(
                                pos2(text_left, name_cell.center().y + 9.0),
                                egui::Align2::LEFT_CENTER,
                                &world.folder_name,
                                egui::FontId::proportional(11.5),
                                weak_fg,
                            );
                        } else {
                            ui.painter().with_clip_rect(text_clip).text(
                                pos2(text_left, name_cell.center().y),
                                egui::Align2::LEFT_CENTER,
                                display_title,
                                egui::FontId::proportional(13.0),
                                fg,
                            );
                        }
                        x += w0;

                        // Col 1: Game Mode
                        let w1 = col_widths[1];
                        let mode_str = if world.hardcore {
                            "Hardcore"
                        } else {
                            world.game_mode.as_str()
                        };
                        paint_world_cell(ui, pos2(x, row_rect.top()), w1, row_h, mode_str, fg);
                        x += w1;

                        // Col 2: Last Played
                        let w2 = col_widths[2];
                        let last_played = world.formatted_last_played();
                        paint_world_cell(ui, pos2(x, row_rect.top()), w2, row_h, &last_played, fg);
                        x += w2;

                        // Col 3: Size
                        let w3 = col_widths[3];
                        let size_str = world.formatted_size();
                        paint_world_cell(ui, pos2(x, row_rect.top()), w3, row_h, &size_str, fg);

                        // Tooltip & context menu
                        let resp_tip = row_resp.on_hover_ui(|tip| {
                            if !tip.ctx().pointer_hover_pos().is_some_and(|pos| name_cell.contains(pos)) {
                                tip.label(&world.folder_name);
                            } else if is_linked {
                                let canonical = world.path.canonicalize().unwrap_or_else(|_| world.path.clone());
                                tip.label(format!(
                                    "This world is symbolically linked from elsewhere. Editing it will also change the original.\nCanonical Path: {}",
                                    canonical.display(),
                                ));
                            } else if crate::system::filesystem::has_multiple_hard_links(&world.path.join("level.dat")) {
                                tip.label("This world is hard linked elsewhere. Editing it will also change the original.");
                            } else {
                                tip.label(&world.folder_name);
                            }
                        });
                        resp_tip.context_menu(|menu_ui| {
                            if menu_ui.button("Add").clicked() {
                                triggered_add = true;
                                menu_ui.close_menu();
                            }
                            menu_ui.separator();
                            if supports_join
                                && menu_ui
                                    .add_enabled(
                                        single_sel_ctx.is_some() && !is_running,
                                        egui::Button::new("Join"),
                                    )
                                    .clicked()
                            {
                                triggered_join = single_sel_ctx.clone();
                                menu_ui.close_menu();
                            }
                            if menu_ui
                                .add_enabled(single_sel_ctx.is_some(), egui::Button::new("Rename"))
                                .clicked()
                                && let Some(w) = single_sel_ctx.clone()
                            {
                                triggered_action = Some(PendingWorldAction::Rename(w));
                                menu_ui.close_menu();
                            }
                            if menu_ui
                                .add_enabled(single_sel_ctx.is_some(), egui::Button::new("Copy"))
                                .clicked()
                                && let Some(w) = single_sel_ctx.clone()
                            {
                                triggered_action = Some(PendingWorldAction::Copy(w));
                                menu_ui.close_menu();
                            }
                            if menu_ui
                                .add_enabled(any_sel, egui::Button::new("Delete"))
                                .clicked()
                            {
                                triggered_action =
                                    Some(PendingWorldAction::Delete(selected_worlds_ctx.clone()));
                                menu_ui.close_menu();
                            }
                            if menu_ui
                                .add_enabled(
                                    single_sel_ctx.is_some(),
                                    egui::Button::new("Data Packs"),
                                )
                                .clicked()
                                && let Some(w) = single_sel_ctx.clone()
                            {
                                triggered_action = Some(PendingWorldAction::DataPacks(w));
                                menu_ui.close_menu();
                            }
                            menu_ui.menu_button("Tools", |sub| {
                                if world_tools_ctx.is_empty() {
                                    sub.add_enabled(false, egui::Button::new("No Tools Added"));
                                    sub.separator();
                                    if sub.button("Open Settings").clicked() {
                                        triggered_open_tools_settings = true;
                                        sub.close_menu();
                                    }
                                } else if let Some(w) = &single_sel_ctx {
                                    for (tname, tcmd) in &world_tools_ctx {
                                        if sub.button(tname).clicked() {
                                            triggered_action = Some(PendingWorldAction::Tool {
                                                world: w.clone(),
                                                name: tname.clone(),
                                                command: tcmd.clone(),
                                            });
                                            sub.close_menu();
                                        }
                                    }
                                }
                            });
                            if menu_ui
                                .add_enabled(any_has_icon, egui::Button::new("Reset Icon"))
                                .clicked()
                            {
                                triggered_reset_icon = true;
                                menu_ui.close_menu();
                            }
                            menu_ui.separator();
                            if menu_ui
                                .add_enabled(
                                    single_sel_ctx.is_some(),
                                    egui::Button::new("Copy Seed"),
                                )
                                .clicked()
                            {
                                triggered_copy_seed = true;
                                menu_ui.close_menu();
                            }
                            menu_ui.separator();
                            if menu_ui.button("Refresh").clicked() {
                                triggered_refresh = true;
                                menu_ui.close_menu();
                            }
                            if menu_ui.button("View Folder").clicked() {
                                triggered_open_folder = true;
                                menu_ui.close_menu();
                            }
                        });
                    },
                );
            });

            widgets::widebar_split_panel(
                ui,
                "worlds_widebar_scroll",
                widebar_w,
                height,
                2,
                |ui, w| {
                    if widgets::widebar_button(ui, w, "Add", true)
                        .on_hover_text("Add a new world from a zip file.")
                        .clicked()
                    {
                        triggered_add = true;
                    }
                    widgets::widebar_separator(ui);
                    if supports_join
                        && widgets::widebar_button(
                            ui,
                            w,
                            "Join",
                            single_sel.is_some() && !is_running,
                        )
                        .on_hover_text("Join the selected world.")
                        .clicked()
                    {
                        triggered_join = single_sel.clone();
                    }
                    if widgets::widebar_button(ui, w, "Rename", single_sel.is_some())
                        .on_hover_text("Rename the selected world.")
                        .clicked()
                        && let Some(world) = single_sel.clone()
                    {
                        triggered_action = Some(PendingWorldAction::Rename(world));
                    }
                    if widgets::widebar_button(ui, w, "Copy", single_sel.is_some())
                        .on_hover_text("Copy the selected world.")
                        .clicked()
                        && let Some(world) = single_sel.clone()
                    {
                        triggered_action = Some(PendingWorldAction::Copy(world));
                    }
                    if widgets::widebar_button(ui, w, "Delete", any_sel)
                        .on_hover_text("Delete the selected world(s).")
                        .clicked()
                    {
                        triggered_action = Some(PendingWorldAction::Delete(selected_worlds.clone()));
                    }
                    if widgets::widebar_button(ui, w, "Data Packs", single_sel.is_some())
                        .on_hover_text("Manage data packs for this world.")
                        .clicked()
                        && let Some(world) = single_sel.clone()
                    {
                        triggered_action = Some(PendingWorldAction::DataPacks(world));
                    }
                    let (tools_primary, _) = widgets::widebar_menu_button(
                        ui,
                        "worlds_tools_btn_menu",
                        w,
                        "Tools",
                        single_sel.is_some(),
                        |sub| {
                            if world_tools.is_empty() {
                                sub.add_enabled(false, egui::Button::new("No Tools Added"));
                                sub.separator();
                                if sub.button("Open Settings").clicked() {
                                    triggered_open_tools_settings = true;
                                    sub.close_menu();
                                }
                            } else if let Some(world) = &single_sel {
                                for (tname, tcmd) in &world_tools {
                                    if sub.button(tname).clicked() {
                                        triggered_action = Some(PendingWorldAction::Tool {
                                            world: world.clone(),
                                            name: tname.clone(),
                                            command: tcmd.clone(),
                                        });
                                        sub.close_menu();
                                    }
                                }
                            }
                        },
                    );
                    if tools_primary {
                        ui.memory_mut(|m| {
                            m.open_popup(ui.make_persistent_id("worlds_tools_btn_menu"));
                        });
                    }
                    if widgets::widebar_button(ui, w, "Reset Icon", any_has_icon)
                        .on_hover_text("Remove the custom icon of the selected world(s).")
                        .clicked()
                    {
                        triggered_reset_icon = true;
                    }
                    widgets::widebar_separator(ui);
                    if widgets::widebar_button(ui, w, "Copy Seed", single_sel.is_some())
                        .on_hover_text("Copy the selected world's seed to the clipboard.")
                        .clicked()
                    {
                        triggered_copy_seed = true;
                    }
                },
                |ui, w| {
                    if widgets::widebar_button(ui, w, "Refresh", true).clicked() {
                        triggered_refresh = true;
                    }
                    if widgets::widebar_button(ui, w, "View Folder", true).clicked() {
                        triggered_open_folder = true;
                    }
                },
            );
        });

        if triggered_open_folder {
            if let Err(error) = fs::create_dir_all(&saves_dir) {
                self.show_error(error.into());
            } else {
                self.open(&saves_dir);
            }
        }

        // Apply row selection updates
        if let Some((vis_pos, folder)) = clicked_row {
            let modifiers = ui.ctx().input(|i| i.modifiers);
            let state = &mut self.editor_page_state.worlds_page;
            if modifiers.shift
                && let Some(anchor) = state.last_clicked_folder.clone()
                && let Some(anchor_pos) = sorted.iter().position(|w| w.folder_name == anchor)
            {
                let lo = anchor_pos.min(vis_pos);
                let hi = anchor_pos.max(vis_pos);
                if !modifiers.command {
                    state.selected_folders.clear();
                }
                for w in &sorted[lo..=hi] {
                    state.selected_folders.insert(w.folder_name.clone());
                }
            } else if modifiers.command {
                if !state.selected_folders.remove(&folder) {
                    state.selected_folders.insert(folder.clone());
                }
                state.last_clicked_folder = Some(folder);
            } else {
                state.selected_folders.clear();
                state.selected_folders.insert(folder.clone());
                state.last_clicked_folder = Some(folder);
            }
        }

        if let Some(world) = double_clicked_world.or(triggered_join) {
            if let Some(target) = world_join_target(&world.path, supports_join) {
                if self
                    .accounts
                    .iter()
                    .any(|account| account.uuid == self.preferences.active_account)
                {
                    self.launch_with_target(ui.ctx(), instance.clone(), Some(target), None);
                } else {
                    self.show_error(anyhow::anyhow!(
                        "Select a default account in Settings -> Accounts before joining a world."
                    ));
                }
            }
        }

        if triggered_add {
            if let Some(picked) = rfd::FileDialog::new()
                .set_title("Select a Minecraft world zip")
                .add_filter("Minecraft World Zip File", &["zip"])
                .pick_file()
            {
                match install_world_zip(&saves_dir, &picked) {
                    Ok(dest) => {
                        self.editor_page_state.worlds_page.invalidate();
                        self.flash = format!(
                            "Imported world '{}'.",
                            dest.file_name().and_then(|s| s.to_str()).unwrap_or("world")
                        );
                    }
                    Err(err) => self.show_error(err.context("Install world zip")),
                }
            }
        }

        if triggered_reset_icon {
            let mut reset_count = 0usize;
            for w in &selected_worlds {
                match reset_world_icon(&w.path) {
                    Ok(true) => reset_count += 1,
                    Ok(false) => {}
                    Err(err) => self.show_error(err),
                }
            }
            if reset_count > 0 {
                self.editor_page_state.worlds_page.invalidate();
                self.flash = format!("Reset icon for {reset_count} world(s).");
            }
        }

        if triggered_copy_seed && let Some(w) = &single_sel {
            let seed_str = w.seed.to_string();
            ui.ctx().copy_text(seed_str.clone());
            self.flash = format!("Copied seed {seed_str} to clipboard.");
        }

        if triggered_refresh {
            self.editor_page_state.worlds_page.invalidate();
        }

        if triggered_open_tools_settings {
            self.edit_return = Some((instance.id.clone(), EditPage::Worlds));
            self.settings_backup = Some(self.preferences.clone());
            self.dialog = Some(Dialog::Settings(SettingPage::Tools));
            return;
        }

        if let Some(action) = triggered_action {
            if is_running {
                let title = match &action {
                    PendingWorldAction::Rename(_) => "Rename World",
                    PendingWorldAction::Copy(_) => "Copy World",
                    PendingWorldAction::Delete(_) => "Delete World",
                    PendingWorldAction::DataPacks(_) => "Manage Data Packs",
                    PendingWorldAction::Tool { name, .. } => name.as_str(),
                }
                .to_owned();
                self.editor_page_state.worlds_page.modal = Some(WorldsModal::ConfirmRunning {
                    title,
                    action,
                    msg_state: MessageBoxState::default(),
                });
            } else {
                self.start_world_action(action);
            }
        }

        // Modals
        self.render_worlds_modals(ui.ctx());
        self.render_world_datapacks_modal(ui.ctx(), instance);
    }

    fn start_world_action(&mut self, action: PendingWorldAction) {
        match action {
            PendingWorldAction::Rename(world) => {
                let initial = world.display_name().to_owned();
                self.editor_page_state.worlds_page.modal = Some(WorldsModal::InputName {
                    title: "World name".to_owned(),
                    prompt: "Enter a new world name.".to_owned(),
                    buffer: initial,
                    focus_requested: true,
                    is_copy: false,
                    world,
                });
            }
            PendingWorldAction::Copy(world) => {
                let initial = world.display_name().to_owned();
                self.editor_page_state.worlds_page.modal = Some(WorldsModal::InputName {
                    title: "World name".to_owned(),
                    prompt: "Enter a new name for the copy.".to_owned(),
                    buffer: initial,
                    focus_requested: true,
                    is_copy: true,
                    world,
                });
            }
            PendingWorldAction::Delete(worlds) => {
                self.editor_page_state.worlds_page.modal = Some(WorldsModal::ConfirmDelete {
                    worlds,
                    msg_state: MessageBoxState::default(),
                });
            }
            PendingWorldAction::DataPacks(world) => {
                let folder = world.path.join("datapacks");
                let _ = fs::create_dir_all(&folder);
                self.editor_page_state.worlds_page.data_packs_world =
                    Some((world.display_name().to_owned(), folder));
            }
            PendingWorldAction::Tool {
                world,
                name,
                command,
            } => {
                if let Err(err) = launch_world_tool(&world.path, &command) {
                    self.show_error(err.context(format!("Launch tool {name}")));
                }
            }
        }
    }

    fn render_worlds_modals(&mut self, ctx: &Context) {
        let mut next_action: Option<PendingWorldAction> = None;
        let Some(mut modal) = self.editor_page_state.worlds_page.modal.take() else {
            return;
        };
        let mut keep = true;
        match &mut modal {
            WorldsModal::ConfirmRunning { title, action, msg_state } => {
                let spec = MessageBoxSpec::warning(
                    "worlds_safety_nag",
                    title.as_str(),
                    "Changing a world while Minecraft is running is potentially unsafe.\nDo you wish to proceed?",
                )
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("no");
                match show_embedded_message_modal(
                    ctx,
                    &mut self.artwork,
                    &self.store.root,
                    &spec,
                    msg_state,
                ) {
                    MessageBoxResult::Pending => {}
                    MessageBoxResult::Triggered("yes") => {
                        next_action = Some(action.clone());
                        keep = false;
                    }
                    MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                        keep = false;
                    }
                }
            }
            WorldsModal::InputName {
                title,
                prompt,
                buffer,
                focus_requested,
                is_copy,
                world,
            } => {
                let resp = egui::Modal::new(Id::new("worlds_input_name_modal"))
                    .show(ctx, |ui| {
                        ui.set_width(360.0);
                        ui.heading(title.as_str());
                        ui.separator();
                        ui.label(prompt.as_str());
                        ui.add_space(4.0);
                        let edit = ui.add(
                            egui::TextEdit::singleline(buffer).desired_width(f32::INFINITY),
                        );
                        if *focus_requested {
                            edit.request_focus();
                            *focus_requested = false;
                        }
                        let submit = widgets::pressed_enter(ui, &edit);
                        ui.add_space(10.0);
                        let valid = !buffer.trim().is_empty();
                        ui.horizontal(|ui| {
                            if (ui.add_enabled(valid, egui::Button::new("OK")).clicked() || submit)
                                && valid
                            {
                                let res = if *is_copy {
                                    copy_world_with_name(&world.path, buffer).map(|_| ())
                                } else {
                                    rename_world(&world.path, buffer)
                                };
                                match res {
                                    Ok(()) => {
                                        self.editor_page_state.worlds_page.invalidate();
                                    }
                                    Err(err) => self.show_error(err),
                                }
                                keep = false;
                            }
                            if ui.button("Cancel").clicked() {
                                keep = false;
                            }
                        });
                    });
                if widgets::dialog_escape(ctx, &resp) {
                    keep = false;
                }
            }
            WorldsModal::ConfirmDelete { worlds, msg_state } => {
                let text = if worlds.len() == 1 {
                    format!(
                        "You are about to delete \"{}\".\nThe world may be gone forever (A LONG TIME).\n\nAre you sure?",
                        worlds[0].display_name()
                    )
                } else {
                    format!(
                        "You are about to delete {} world(s).\nThese worlds may be gone forever (A LONG TIME).\n\nAre you sure?",
                        worlds.len()
                    )
                };
                let spec = MessageBoxSpec::warning("worlds_confirm_delete", "Confirm Deletion", text)
                    .with_buttons([MessageButton::yes(), MessageButton::no()])
                    .with_default("no");
                match show_embedded_message_modal(
                    ctx,
                    &mut self.artwork,
                    &self.store.root,
                    &spec,
                    msg_state,
                ) {
                    MessageBoxResult::Pending => {}
                    MessageBoxResult::Triggered("yes") => {
                        for w in worlds.iter() {
                            if let Err(err) = delete_world(&w.path) {
                                self.show_error(err);
                            }
                        }
                        self.editor_page_state.worlds_page.invalidate();
                        keep = false;
                    }
                    MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                        keep = false;
                    }
                }
            }
        }
        if keep {
            self.editor_page_state.worlds_page.modal = Some(modal);
        }
        if let Some(act) = next_action {
            self.start_world_action(act);
        }
    }

    fn render_world_datapacks_modal(&mut self, ctx: &Context, instance: &Instance) {
        let Some((world_name, folder)) = self
            .editor_page_state
            .worlds_page
            .data_packs_world
            .clone()
        else {
            return;
        };
        let mut keep = true;
        let screen = ctx.screen_rect();
        let modal_w = (screen.width() * 0.72).clamp(520.0, 920.0);
        let modal_h = (screen.height() * 0.75).clamp(400.0, 680.0);
        let resp = egui::Modal::new(Id::new(("world_datapacks_modal", &folder))).show(ctx, |ui| {
            ui.set_width(modal_w);
            ui.heading(format!("Data packs for {world_name}"));
            ui.separator();
            let content_h = (modal_h - 68.0).max(220.0);
            self.editor_resources_tab(
                ui,
                instance,
                ResourceKind::DataPacks,
                Some(&folder),
                modal_w - 8.0,
                content_h,
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new("Help").min_size(vec2(74.0, 24.0))).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(
                        "https://prismlauncher.org/wiki/help-pages/Data-packs/",
                    ));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new("Close").min_size(vec2(74.0, 24.0)))
                        .clicked()
                    {
                        keep = false;
                    }
                });
            });
        });
        if widgets::dialog_escape(ctx, &resp) || !keep {
            self.editor_page_state.worlds_page.data_packs_world = None;
            self.editor_page_state.resource_page.reset_view();
        }
    }
}

fn world_join_target(path: &Path, supports_join: bool) -> Option<LaunchTarget> {
    if !supports_join {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    (!name.is_empty()).then(|| LaunchTarget::World(name.to_owned()))
}

fn load_world_icon_texture(ctx: &Context, world_path: &Path) -> Option<egui::TextureHandle> {
    let icon = world_path.join("icon.png");
    let bytes = fs::read(&icon).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let thumb = if img.width() > 128 || img.height() > 128 {
        img.thumbnail(128, 128)
    } else {
        img
    };
    let rgba = thumb.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    Some(ctx.load_texture(
        format!("world_icon:{}", world_path.display()),
        color,
        egui::TextureOptions::LINEAR,
    ))
}

fn paint_world_cell(ui: &Ui, min: egui::Pos2, w: f32, h: f32, text: &str, color: Color32) {
    let rect = egui::Rect::from_min_size(min, vec2(w, h));
    ui.painter().with_clip_rect(rect).text(
        pos2(rect.left() + 6.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(12.5),
        color,
    );
}

fn launch_world_tool(world_path: &Path, command_template: &str) -> anyhow::Result<()> {
    let world_str = world_path.to_string_lossy();
    let args: Vec<_> = split_command_args(command_template)
        .into_iter()
        .map(|argument| argument.replace("${WORLD_PATH}", &world_str).replace("$WORLD_PATH", &world_str))
        .collect();
    anyhow::ensure!(!args.is_empty(), "The tool command is empty.");
    let mut cmd = Command::new(&args[0]);
    if args.len() > 1 {
        cmd.args(&args[1..]);
    }
    cmd.env("WORLD_PATH", world_path)
        .current_dir(world_path)
        .spawn()?;
    Ok(())
}

fn split_command_args(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;
    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                in_token = true;
            }
            None if ch.is_whitespace() => {
                if in_token {
                    out.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            None => {
                current.push(ch);
                in_token = true;
            }
        }
    }
    if in_token {
        out.push(current);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_join_requires_support_and_nonempty_folder_name() {
        let path = Path::new("saves").join("World copy [2]");
        assert_eq!(world_join_target(&path, false), None);
        assert_eq!(
            world_join_target(&path, true),
            Some(LaunchTarget::World("World copy [2]".into()))
        );
        assert_eq!(world_join_target(Path::new(""), true), None);
    }

    #[test]
    fn splits_world_tool_command_preserving_quoted_world_paths() {
        let args = split_command_args(r#""C:\Program Files\Tool\nbtexplorer.exe" "C:\saves\My World""#);
        assert_eq!(
            args,
            vec![
                r"C:\Program Files\Tool\nbtexplorer.exe",
                r"C:\saves\My World"
            ]
        );
    }
}
