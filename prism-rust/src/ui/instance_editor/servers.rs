use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Align, Color32, Context, Id, Layout, Sense, Ui, pos2, vec2};

use super::widgets;
use super::{Event, IO_CACHE_TTL, Launcher};
use crate::instances::{
    Instance,
    servers_dat::{AcceptTextures, ServerEntry, ServersFile, decode_server_icon, load_servers_dat, save_servers_dat},
};
use crate::minecraft::{self, LaunchTarget};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum PingState {
    #[default]
    Unknown,
    Pinging,
    Online(u32),
}

#[derive(Default)]
pub(in crate::ui) struct ServersPageState {
    loaded_instance_id: Option<String>,
    loaded_path: Option<PathBuf>,
    last_mtime: Option<SystemTime>,
    file: ServersFile,
    load_error: Option<String>,
    selected_row: Option<usize>,
    dirty_since: Option<Instant>,
    icon_cache: HashMap<String, Option<egui::TextureHandle>>,
    ping_request_id: u64,
    pings: HashMap<usize, PingState>,
    confirm_remove: Option<(usize, String)>,
}

impl Drop for ServersPageState {
    fn drop(&mut self) {
        self.flush_pending();
    }
}

impl ServersPageState {
    pub(in crate::ui) fn flush_pending(&mut self) {
        if self.dirty_since.take().is_some()
            && let Some(path) = &self.loaded_path
        {
            if save_servers_dat(path, &self.file).is_ok() {
                self.last_mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
            }
        }
    }

    pub(in crate::ui) fn apply_ping_result(
        &mut self,
        instance_id: &str,
        request_id: u64,
        row: usize,
        online: Option<u32>,
    ) {
        if self.loaded_instance_id.as_deref() != Some(instance_id)
            || self.ping_request_id != request_id
        {
            return;
        }
        self.pings.insert(
            row,
            match online {
                Some(n) => PingState::Online(n),
                None => PingState::Unknown,
            },
        );
    }

    fn ensure_loaded(&mut self, instance_id: &str, servers_path: &Path) -> bool {
        let same_path = self.loaded_path.as_deref() == Some(servers_path);
        if !same_path {
            self.flush_pending();
            self.loaded_instance_id = Some(instance_id.to_owned());
            self.loaded_path = Some(servers_path.to_path_buf());
            self.selected_row = None;
            self.icon_cache.clear();
            self.pings.clear();
            self.reload_from_disk(servers_path);
            return true;
        }
        // Only auto-reload external changes when not holding unsaved edits
        if self.dirty_since.is_none() {
            let disk_mtime = std::fs::metadata(servers_path).and_then(|m| m.modified()).ok();
            if disk_mtime != self.last_mtime {
                self.reload_from_disk(servers_path);
                return true;
            }
        }
        false
    }

    fn reload_from_disk(&mut self, servers_path: &Path) {
        self.last_mtime = std::fs::metadata(servers_path).and_then(|m| m.modified()).ok();
        match load_servers_dat(servers_path) {
            Ok(file) => {
                self.file = file;
                self.load_error = None;
                if let Some(sel) = self.selected_row
                    && sel >= self.file.servers.len()
                {
                    self.selected_row = self.file.servers.len().checked_sub(1);
                }
            }
            Err(err) => {
                self.file = ServersFile::default();
                self.load_error = Some(format!("{err:#}"));
            }
        }
    }
}

impl Launcher {
    pub(super) fn editor_servers_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        width: f32,
        height: f32,
    ) {
        let game_dir = match instance.checked_game_dir() {
            Ok(dir) => dir,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                return;
            }
        };
        let servers_path = game_dir.join("servers.dat");
        let is_locked = self.launcher_cancel.is_some();

        ui.ctx().request_repaint_after(IO_CACHE_TTL);
        let initial_load = self
            .editor_page_state
            .servers_page
            .ensure_loaded(&instance.id, &servers_path);

        if is_locked {
            self.editor_page_state.servers_page.flush_pending();
        } else if let Some(since) = self.editor_page_state.servers_page.dirty_since
            && since.elapsed() >= SAVE_DEBOUNCE
        {
            self.editor_page_state.servers_page.flush_pending();
        }

        let widebar_w = 142.0_f32;
        let left_w = (width - widebar_w - 6.0).max(200.0);
        let form_h = 84.0_f32;
        let table_h = (height - form_h - 6.0).max(80.0);

        let cols = [
            widgets::DataTableColumn {
                id: "name",
                title: "Name",
                sizing: widgets::ColumnSizing::Stretch { min: 180.0 },
                sortable: false,
                tooltip: None,
            },
            widgets::DataTableColumn {
                id: "address",
                title: "Address",
                sizing: widgets::ColumnSizing::Interactive(180.0),
                sortable: false,
                tooltip: None,
            },
            widgets::DataTableColumn {
                id: "online",
                title: "Online",
                sizing: widgets::ColumnSizing::Fixed(68.0),
                sortable: false,
                tooltip: None,
            },
        ];

        // Decode & cache base64 server favicons
        for server in &self.editor_page_state.servers_page.file.servers {
            if let Some(icon_b64) = &server.icon
                && !self
                    .editor_page_state
                    .servers_page
                    .icon_cache
                    .contains_key(icon_b64)
            {
                let tex = decode_server_icon(icon_b64)
                    .and_then(|png| image::load_from_memory(&png).ok())
                    .map(|img| {
                        let rgba = img.into_rgba8();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                        ui.ctx().load_texture(
                            format!("server_icon:{:x}", quick_hash(icon_b64)),
                            color,
                            egui::TextureOptions::LINEAR,
                        )
                    });
                self.editor_page_state
                    .servers_page
                    .icon_cache
                    .insert(icon_b64.clone(), tex);
            }
        }

        let count = self.editor_page_state.servers_page.file.servers.len();
        let selected_row = self
            .editor_page_state
            .servers_page
            .selected_row
            .filter(|&i| i < count);
        let can_edit_row = selected_row.is_some() && !is_locked;
        let can_move_up = selected_row.is_some_and(|i| i > 0) && !is_locked;
        let can_move_down = selected_row.is_some_and(|i| i + 1 < count) && !is_locked;
        let selected_ip = selected_row
            .map(|i| self.editor_page_state.servers_page.file.servers[i].ip.trim().to_owned())
            .unwrap_or_default();
        let can_join = selected_row.is_some() && !is_locked && !selected_ip.is_empty();

        let mut clicked_row: Option<usize> = None;
        let mut double_clicked_row: Option<usize> = None;
        let mut do_add = false;
        let mut do_remove: Option<usize> = None;
        let mut do_move: Option<isize> = None;
        let mut do_join: Option<String> = None;
        let mut do_refresh = initial_load;
        let mut dummy_sort: Option<(usize, bool)> = None;

        let (hi_bg, hi_fg) = Self::prism_highlight_colors(ui.visuals());
        let dark = ui.visuals().dark_mode;
        let fallback_icon = self.artwork.glyphs.get("unknown_server").cloned();

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.allocate_ui_with_layout(vec2(left_w, height), Layout::top_down(Align::Min), |ui| {
                if let Some(err) = &self.editor_page_state.servers_page.load_error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
                let row_h = 70.0_f32;
                let state = &self.editor_page_state.servers_page;
                widgets::data_table_frame(
                    ui,
                    "servers_table",
                    left_w,
                    table_h,
                    &cols,
                    &mut dummy_sort,
                    Some("No servers added."),
                    count,
                    None,
                    |ui, idx, col_widths, row_w| {
                        let server = &state.file.servers[idx];
                        let is_sel = selected_row == Some(idx);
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
                        if row_resp.double_clicked() && !is_locked && !server.ip.trim().is_empty() {
                            double_clicked_row = Some(idx);
                        } else if row_resp.clicked() || (row_resp.secondary_clicked() && !is_sel) {
                            clicked_row = Some(idx);
                        }

                        let fg = if is_sel {
                            hi_fg
                        } else {
                            ui.visuals().text_color()
                        };

                        let mut x = row_rect.left();
                        // Col 0: 64x64 icon + Name
                        let w0 = col_widths[0];
                        let name_rect = egui::Rect::from_min_size(
                            pos2(x, row_rect.top()),
                            vec2(w0, row_h),
                        );
                        let icon_rect = egui::Rect::from_min_size(
                            pos2(name_rect.left() + 4.0, name_rect.top() + 3.0),
                            vec2(64.0, 64.0),
                        );
                        let tex = server
                            .icon
                            .as_ref()
                            .and_then(|key| state.icon_cache.get(key))
                            .and_then(|opt| opt.as_ref())
                            .or(fallback_icon.as_ref());
                        if let Some(t) = tex {
                            ui.painter().image(
                                t.id(),
                                icon_rect,
                                egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        let text_left = icon_rect.right() + 8.0;
                        let name_clip = egui::Rect::from_min_max(
                            pos2(text_left, name_rect.top()),
                            name_rect.right_bottom(),
                        );
                        ui.painter().with_clip_rect(name_clip).text(
                            pos2(text_left, name_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            &server.name,
                            egui::FontId::proportional(13.0),
                            fg,
                        );
                        x += w0;

                        // Col 1: Address
                        let w1 = col_widths[1];
                        paint_server_cell(ui, pos2(x, row_rect.top()), w1, row_h, &server.ip, fg);
                        x += w1;

                        // Col 2: Online
                        let w2 = col_widths[2];
                        let online_text = match state.pings.get(&idx).copied().unwrap_or_default() {
                            PingState::Unknown | PingState::Pinging => "...".to_owned(),
                            PingState::Online(n) => n.to_string(),
                        };
                        paint_server_cell(ui, pos2(x, row_rect.top()), w2, row_h, &online_text, fg);
                    },
                );

                ui.add_space(6.0);

                // Bottom 3-row detail form (exact upstream layout, no GroupBox)
                ui.add_enabled_ui(can_edit_row, |ui| {
                    let mut dummy = ServerEntry::default();
                    let entry = if let Some(idx) = selected_row {
                        &mut self.editor_page_state.servers_page.file.servers[idx]
                    } else {
                        &mut dummy
                    };
                    let mut dirty = false;
                    let field_w = (left_w - 88.0).max(120.0);
                    egui::Grid::new("server_details_grid")
                        .num_columns(2)
                        .spacing([8.0, 4.0])
                        .show(ui, |ui| {
                            ui.label("Name:");
                            let r1 = ui.add(
                                egui::TextEdit::singleline(&mut entry.name).desired_width(field_w),
                            );
                            if r1.changed() {
                                dirty = true;
                            }
                            ui.end_row();

                            ui.label("Address:");
                            let r2 = ui.add(
                                egui::TextEdit::singleline(&mut entry.ip).desired_width(field_w),
                            );
                            if r2.changed() {
                                dirty = true;
                            }
                            ui.end_row();

                            ui.label("Resources:");
                            egui::ComboBox::from_id_salt("servers_resources_combo")
                                .width(150.0)
                                .selected_text(entry.accept_textures.label())
                                .show_ui(ui, |ui| {
                                    for choice in [
                                        AcceptTextures::Ask,
                                        AcceptTextures::Always,
                                        AcceptTextures::Never,
                                    ] {
                                        if ui
                                            .selectable_value(
                                                &mut entry.accept_textures,
                                                choice,
                                                choice.label(),
                                            )
                                            .changed()
                                        {
                                            dirty = true;
                                        }
                                    }
                                });
                            ui.end_row();
                        });
                    if dirty && selected_row.is_some() {
                        self.editor_page_state.servers_page.dirty_since = Some(Instant::now());
                    }
                });
            });

            widgets::vertical_separator(ui, height);

            widgets::widebar_split_panel(
                ui,
                "servers_widebar_scroll",
                widebar_w,
                height,
                1,
                |ui, w| {
                    if widgets::widebar_button(ui, w, "Add", !is_locked).clicked() {
                        do_add = true;
                    }
                    if widgets::widebar_button(
                        ui,
                        w,
                        "Remove",
                        selected_row.is_some() && !is_locked,
                    )
                    .clicked()
                    {
                        do_remove = selected_row;
                    }
                    if widgets::widebar_button(ui, w, "Move Up", can_move_up).clicked() {
                        do_move = Some(-1);
                    }
                    if widgets::widebar_button(ui, w, "Move Down", can_move_down).clicked() {
                        do_move = Some(1);
                    }
                    if widgets::widebar_button(ui, w, "Join", can_join).clicked() {
                        do_join = Some(selected_ip.clone());
                    }
                    widgets::widebar_separator(ui);
                },
                |ui, w| {
                    if widgets::widebar_button(ui, w, "Refresh", true).clicked() {
                        self.editor_page_state.servers_page.flush_pending();
                        self.editor_page_state.servers_page.reload_from_disk(&servers_path);
                        do_refresh = true;
                    }
                },
            );
        });

        if let Some(row) = clicked_row {
            self.editor_page_state.servers_page.flush_pending();
            self.editor_page_state.servers_page.selected_row = Some(row);
        }
        if let Some(row) = double_clicked_row
            && let Some(server) = self
                .editor_page_state
                .servers_page
                .file
                .servers
                .get(row)
        {
            let addr = server.ip.trim().to_owned();
            if !addr.is_empty() {
                do_join = Some(addr);
            }
        }

        if do_add && !is_locked {
            self.editor_page_state.servers_page.flush_pending();
            let state = &mut self.editor_page_state.servers_page;
            let insert_at = state
                .selected_row
                .map_or(state.file.servers.len(), |i| (i + 1).min(state.file.servers.len()));
            state.file.servers.insert(
                insert_at,
                ServerEntry::new("Minecraft Server", ""),
            );
            state.selected_row = Some(insert_at);
            state.pings.clear();
            if let Err(err) = save_servers_dat(&servers_path, &state.file) {
                self.show_error(err);
            } else {
                state.last_mtime = std::fs::metadata(&servers_path).and_then(|m| m.modified()).ok();
            }
        }

        if let Some(row) = do_remove
            && !is_locked
            && let Some(entry) = self
                .editor_page_state
                .servers_page
                .file
                .servers
                .get(row)
        {
            self.editor_page_state.servers_page.confirm_remove = Some((row, entry.name.clone()));
        }

        if let Some(delta) = do_move
            && let Some(idx) = selected_row
            && !is_locked
        {
            self.editor_page_state.servers_page.flush_pending();
            let state = &mut self.editor_page_state.servers_page;
            let next = (idx as isize + delta) as usize;
            if next < state.file.servers.len() {
                state.file.servers.swap(idx, next);
                state.selected_row = Some(next);
                let p_idx = state.pings.get(&idx).copied().unwrap_or_default();
                let p_next = state.pings.get(&next).copied().unwrap_or_default();
                state.pings.insert(idx, p_next);
                state.pings.insert(next, p_idx);
                if let Err(err) = save_servers_dat(&servers_path, &state.file) {
                    self.show_error(err);
                } else {
                    state.last_mtime = std::fs::metadata(&servers_path).and_then(|m| m.modified()).ok();
                }
            }
        }

        if let Some(addr) = do_join {
            self.editor_page_state.servers_page.flush_pending();
            if self
                .accounts
                .iter()
                .any(|account| account.uuid == self.preferences.active_account)
            {
                self.launch_with_target(
                    ui.ctx(),
                    instance.clone(),
                    Some(LaunchTarget::Server(addr)),
                    None,
                );
            } else {
                self.show_error(anyhow::anyhow!(
                    "Select a default account in Settings -> Accounts before joining a server."
                ));
            }
        }

        if do_refresh {
            self.trigger_server_pings(ui.ctx(), &instance.id);
        }

        // Remove confirmation modal
        if let Some((row, name)) = self.editor_page_state.servers_page.confirm_remove.clone() {
            let mut keep = true;
            let resp = egui::Modal::new(Id::new("servers_confirm_remove")).show(ui.ctx(), |ui| {
                ui.set_width(390.0);
                ui.heading("Confirm Removal");
                ui.separator();
                ui.label(format!(
                    "You are about to remove \"{name}\".\nThis is permanent and the server will be gone from your list forever (A LONG TIME).\n\nAre you sure?"
                ));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Yes").clicked() {
                        let state = &mut self.editor_page_state.servers_page;
                        if row < state.file.servers.len() {
                            state.file.servers.remove(row);
                            state.pings.clear();
                            if state.file.servers.is_empty() {
                                state.selected_row = None;
                            } else {
                                state.selected_row = Some(row.min(state.file.servers.len() - 1));
                            }
                            if let Err(err) = save_servers_dat(&servers_path, &state.file) {
                                self.show_error(err);
                            } else {
                                state.last_mtime =
                                    std::fs::metadata(&servers_path).and_then(|m| m.modified()).ok();
                            }
                        }
                        keep = false;
                    }
                    if ui.button("No").clicked() {
                        keep = false;
                    }
                });
            });
            if widgets::dialog_escape(ui.ctx(), &resp) || !keep {
                self.editor_page_state.servers_page.confirm_remove = None;
            }
        }
    }

    fn trigger_server_pings(&mut self, ctx: &Context, instance_id: &str) {
        let state = &mut self.editor_page_state.servers_page;
        state.ping_request_id = state.ping_request_id.wrapping_add(1);
        let req_id = state.ping_request_id;
        state.pings.clear();
        for (idx, server) in state.file.servers.iter().enumerate() {
            let ip = server.ip.trim().to_owned();
            if ip.is_empty() {
                continue;
            }
            state.pings.insert(idx, PingState::Pinging);
            let tx = self.tx.clone();
            let repaint_ctx = ctx.clone();
            let inst_id = instance_id.to_owned();
            std::thread::spawn(move || {
                let cancelled = AtomicBool::new(false);
                let online = minecraft::ping_server(&ip, &cancelled).ok().flatten();
                let _ = tx.send(Event::ServersPinged {
                    instance_id: inst_id,
                    request_id: req_id,
                    row: idx,
                    online,
                });
                repaint_ctx.request_repaint();
            });
        }
    }
}

fn paint_server_cell(ui: &Ui, min: egui::Pos2, w: f32, h: f32, text: &str, color: Color32) {
    let rect = egui::Rect::from_min_size(min, vec2(w, h));
    ui.painter().with_clip_rect(rect).text(
        pos2(rect.left() + 6.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(12.5),
        color,
    );
}

fn quick_hash(s: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for b in s.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}
