use crate::ui::localization::tr;
use std::collections::{BTreeSet, HashMap};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Align, Color32, Context, Layout, Sense, Ui, pos2, vec2};

use super::browser_ui::IconCache;
use super::widgets;
use super::{
    EDITOR_REPAINT_INTERVAL, Event, Launcher, MessageBoxResult, MessageBoxSpec, MessageBoxState,
    MessageButton, show_embedded_message_modal_with_enabled,
};
use crate::instances::{
    Instance,
    servers_dat::{AcceptTextures, ServerEntry, ServersFile, decode_server_icon, load_servers_dat, write_servers_dat},
};
use crate::minecraft::{self, LaunchTarget};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
const DISK_RECHECK_INTERVAL: Duration = Duration::from_secs(1);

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
    disk_stamp: Option<(SystemTime, u64)>,
    disk_read_at: Option<Instant>,
    baseline: ServersFile,
    file: ServersFile,
    load_error: Option<String>,
    selected_rows: BTreeSet<usize>,
    selection_anchor: Option<usize>,
    current_row: Option<usize>,
    dirty_since: Option<Instant>,
    icon_cache: IconCache<String, Option<egui::TextureHandle>>,
    ping_request_id: u64,
    ping_cancel: Option<ServerPingBatch>,
    address_changed: bool,
    pings: HashMap<usize, PingState>,
    confirm_remove: Option<(Vec<usize>, String, MessageBoxState)>,
    save_error: Option<String>,
    write_conflict: bool,
}

#[derive(Clone, Copy)]
enum ServerAction {
    Add,
    Remove,
    Move(isize),
    Join,
    Refresh,
}

struct ServerPingBatch(Arc<AtomicBool>);

impl Drop for ServerPingBatch {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl ServersPageState {
    pub(in crate::ui) fn instance_moved(&mut self, old_id: &str, instance: &Instance) {
        if self.loaded_instance_id.as_deref() == Some(old_id) {
            self.loaded_instance_id = Some(instance.id.clone());
            self.loaded_path = Some(instance.game_dir().join("servers.dat"));
        }
    }

    fn disk_stamp(path: &Path) -> Option<(SystemTime, u64)> {
        let metadata = std::fs::metadata(path).ok()?;
        Some((metadata.modified().ok()?, metadata.len()))
    }

    pub(in crate::ui) fn flush_pending(&mut self) -> bool {
        if self.dirty_since.is_none() {
            return true;
        }
        let Some(path) = &self.loaded_path else {
            return true;
        };
        if self.write_conflict {
            return false;
        }
        match write_servers_dat(path, &self.file, Some(&self.baseline)) {
            Ok(true) => {
                self.dirty_since = None;
                self.save_error = None;
                self.disk_stamp = Self::disk_stamp(path);
                self.baseline = self.file.clone();
                true
            }
            Ok(false) => {
                self.write_conflict = true;
                self.save_error = Some("servers.dat changed on disk. Reload to discard your unsaved edits.".into());
                false
            }
            Err(error) => {
                self.dirty_since = Some(Instant::now());
                self.write_conflict = Self::disk_stamp(path) != self.disk_stamp;
                self.save_error = Some(format!("{error:#}"));
                false
            }
        }
    }

    pub(in crate::ui) fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    fn single_selection(&self) -> Option<usize> {
        if self.selected_rows.len() == 1 {
            self.selected_rows.first().copied()
        } else {
            None
        }
    }

    fn select(&mut self, row: usize, modifiers: egui::Modifiers) {
        let toggle = modifiers.command || modifiers.ctrl;
        self.current_row = Some(row);
        if modifiers.shift && let Some(anchor) = self.selection_anchor {
            if !toggle {
                self.selected_rows.clear();
            }
            self.selected_rows.extend(anchor.min(row)..=anchor.max(row));
        } else {
            self.selection_anchor = Some(row);
            if !toggle {
                self.selected_rows.clear();
            }
            if !toggle || !self.selected_rows.remove(&row) {
                self.selected_rows.insert(row);
            }
        }
    }

    fn remove_selected(&mut self, rows: &[usize]) {
        for &row in rows.iter().rev() {
            self.file.servers.remove(row);
        }
        self.selected_rows.clear();
        self.current_row = None;
        self.selection_anchor = None;
        if let Some(&first) = rows.first()
            && let Some(last) = self.file.servers.len().checked_sub(1)
        {
            self.select(first.min(last), egui::Modifiers::NONE);
        }
        self.dirty_since = Some(Instant::now());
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
            if !self.flush_pending() {
                return false;
            }
            self.loaded_instance_id = Some(instance_id.to_owned());
            self.loaded_path = Some(servers_path.to_path_buf());
            self.selected_rows.clear();
            self.current_row = None;
            self.selection_anchor = None;
            self.icon_cache.clear();
            self.pings.clear();
            self.ping_cancel = None;
            self.address_changed = false;
            self.reload_from_disk(servers_path);
            return true;
        }
        if self.dirty_since.is_some() {
            return false;
        }
        let stamp = Self::disk_stamp(servers_path);
        let recheck = self.disk_read_at.is_some_and(|last| last.elapsed() >= DISK_RECHECK_INTERVAL);
        // An external editor can preserve both the timestamp and length of servers.dat.
        if stamp == self.disk_stamp && !recheck {
            return false;
        }
        let snapshot = self.read_snapshot(servers_path, stamp);
        let changed = match &snapshot {
            Ok(file) => self.load_error.is_some() || self.file != *file,
            Err(error) => self.load_error.as_deref() != Some(error),
        };
        if changed {
            self.apply_snapshot(snapshot);
        }
        changed
    }

    fn reload_from_disk(&mut self, servers_path: &Path) {
        let snapshot = self.read_snapshot(servers_path, Self::disk_stamp(servers_path));
        self.apply_snapshot(snapshot);
    }

    fn read_snapshot(
        &mut self,
        path: &Path,
        stamp: Option<(SystemTime, u64)>,
    ) -> Result<ServersFile, String> {
        self.disk_stamp = stamp;
        self.disk_read_at = Some(Instant::now());
        load_servers_dat(path).map_err(|error| format!("{error:#}"))
    }

    fn apply_snapshot(&mut self, snapshot: Result<ServersFile, String>) {
        self.dirty_since = None;
        self.save_error = None;
        self.write_conflict = false;
        self.address_changed = false;
        self.confirm_remove = None;
        match snapshot {
            Ok(file) => {
                if self.file != file {
                    self.selected_rows.clear();
                    self.current_row = None;
                    self.selection_anchor = None;
                }
                self.baseline = file.clone();
                self.file = file;
                self.load_error = None;
            }
            Err(err) => {
                self.file = ServersFile::default();
                self.baseline = ServersFile::default();
                self.selected_rows.clear();
                self.current_row = None;
                self.selection_anchor = None;
                self.load_error = Some(err);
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
        opened: bool,
    ) {
        let game_dir = match instance.checked_game_dir() {
            Ok(dir) => dir,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                return;
            }
        };
        let servers_path = game_dir.join("servers.dat");
        let running = self.is_instance_running(instance);
        ui.ctx().request_repaint_after(EDITOR_REPAINT_INTERVAL);
        let state = &mut self.editor_page_state.servers_page;
        let initial_load = state.ensure_loaded(&instance.id, &servers_path);
        let save_due = !state.write_conflict
            && state.dirty_since.is_some_and(|since| running || since.elapsed() >= SAVE_DEBOUNCE);
        let saved_address = save_due && state.flush_pending() && std::mem::take(&mut state.address_changed);
        if state.loaded_path.as_deref() != Some(servers_path.as_path()) {
            if let Some(error) = state.save_error() {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            return;
        }
        let is_locked = running || state.load_error.is_some();

        let widebar_w = widgets::widebar_width(
            ui,
            &["Add", "Remove", "Move Up", "Move Down", "Join", "Refresh"],
            &[],
            widgets::WIDEBAR_MIN_WIDTH,
        );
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

        let state = &self.editor_page_state.servers_page;
        let count = state.file.servers.len();
        let selected_row = state.single_selection();
        let can_edit_row = selected_row.is_some() && !is_locked;
        let actions = [
            ("Add", !is_locked, ServerAction::Add),
            ("Remove", !state.selected_rows.is_empty() && !is_locked, ServerAction::Remove),
            ("Move Up", can_edit_row, ServerAction::Move(-1)),
            ("Move Down", can_edit_row, ServerAction::Move(1)),
            ("Join", can_edit_row, ServerAction::Join),
        ];
        let mut clicked_row = None;
        let mut action = None;
        let mut refresh = opened || initial_load || saved_address;
        let mut reload_conflicting_file = false;
        let mut dummy_sort = None;

        let (hi_bg, hi_fg) = Self::prism_highlight_colors(ui.visuals());
        let fallback_icon = self.artwork.glyphs.get("unknown_server").cloned();

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.allocate_ui_with_layout(vec2(left_w, height), Layout::top_down(Align::Min), |ui| {
                if let Some(err) = &self.editor_page_state.servers_page.load_error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
                if let Some(err) = self.editor_page_state.servers_page.save_error() {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
                if self.editor_page_state.servers_page.write_conflict {
                    reload_conflicting_file = ui.button(tr("Reload from Disk"))
                        .on_hover_text(tr("Discard unsaved changes and load the server list from disk"))
                        .clicked();
                }
                let row_h = 70.0_f32;
                let state = &mut self.editor_page_state.servers_page;
                widgets::data_table_frame(
                    ui,
                    widgets::DataTableSpec {
                        id_salt: "servers_table",
                        accessible_name: "Servers",
                        multiselect: true,
                        size: vec2(left_w, table_h),
                        columns: &cols,
                        empty_hint: None,
                        row_count: count,
                        row_height: Some(row_h),
                    },
                    &mut dummy_sort,
                    None,
                    |ui, idx, col_widths, row_w| {
                        let server = &state.file.servers[idx];
                        let is_sel = state.selected_rows.contains(&idx);
                        let (row_rect, row_resp) = ui.allocate_exact_size(
                            vec2(row_w.max(left_w - 8.0), row_h),
                            Sense::click(),
                        );
                        crate::ui::accessibility::selectable(&row_resp, egui::accesskit::Role::Row, &server.name, is_sel);
                        ui.ctx().accesskit_node_builder(row_resp.id, |node| {
                            node.set_row_index(idx);
                            node.set_description(server.ip.clone());
                        });
                        let overlay = if is_sel {
                            Some(hi_bg)
                        } else if row_resp.hovered() {
                            Some(ui.visuals().widgets.hovered.bg_fill)
                        } else {
                            None
                        };
                        widgets::paint_table_row_background(
                            ui.painter(),
                            row_rect,
                            &self.active_theme,
                            idx % 2 == 1,
                            overlay,
                        );
                        crate::ui::accessibility::paint_focus(ui, &row_resp);
                        if row_resp.double_clicked() && can_edit_row && selected_row == Some(idx) {
                            action = Some(ServerAction::Join);
                        } else if row_resp.clicked() {
                            row_resp.request_focus();
                            clicked_row = Some((idx, ui.input(|input| input.modifiers)));
                        } else if row_resp.secondary_clicked() && !is_sel {
                            clicked_row = Some((idx, egui::Modifiers::NONE));
                        }
                        row_resp.context_menu(|ui| {
                            let theme = crate::ui::theme::ResolvedTheme::from_ctx(ui.ctx());
                            widgets::apply_qt_menu_style(ui.style_mut(), &theme);
                            for &(label, enabled, entry) in &actions {
                                if widgets::menu_item_button(ui, enabled, label).clicked() {
                                    action = Some(entry);
                                    ui.close_menu();
                                }
                            }
                            ui.separator();
                            if widgets::menu_item_button(ui, true, "Refresh").clicked() {
                                action = Some(ServerAction::Refresh);
                                ui.close_menu();
                            }
                        });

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
                        if ui.is_rect_visible(icon_rect) && !ui.is_sizing_pass() {
                            let tex = server.icon.as_deref().and_then(|key| {
                                if !state.icon_cache.contains_key(key) {
                                    state.icon_cache.insert(key.to_owned(), load_server_texture(ui.ctx(), key));
                                }
                                state.icon_cache.get(key).and_then(Option::as_ref)
                            }).or(fallback_icon.as_ref());
                            if let Some(t) = tex {
                                ui.painter().image(
                                    t.id(),
                                    icon_rect,
                                    egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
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
                    let mut address_changed = false;
                    let field_w = (left_w - 88.0).max(120.0);
                    egui::Grid::new("server_details_grid")
                        .num_columns(2)
                        .spacing([8.0, 4.0])
                        .show(ui, |ui| {
                            ui.label(tr("Name:"));
                            let r1 = ui.add(
                                egui::TextEdit::singleline(&mut entry.name).desired_width(field_w),
                            );
                            if r1.changed() {
                                dirty = true;
                            }
                            ui.end_row();

                            ui.label(tr("Address:"));
                            let r2 = ui.add(
                                egui::TextEdit::singleline(&mut entry.ip).desired_width(field_w),
                            );
                            if r2.changed() {
                                dirty = true;
                                address_changed = true;
                            }
                            ui.end_row();

                            ui.label(tr("Resources:"));
                            egui::ComboBox::from_id_salt("servers_resources_combo")
                                .width(150.0)
                                .selected_text(tr(entry.accept_textures.label()))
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
                        let state = &mut self.editor_page_state.servers_page;
                        state.dirty_since = Some(Instant::now());
                        if address_changed {
                            state.address_changed = true;
                            if let Some(selected) = selected_row {
                                state.pings.remove(&selected);
                            }
                            state.ping_cancel = None;
                            state.ping_request_id = 0;
                        }
                    }
                });
            });

            widgets::widebar_split_panel(
                ui,
                "servers_widebar_scroll",
                widebar_w,
                height,
                0,
                |ui, w| {
                    for &(label, enabled, entry) in &actions {
                        if widgets::widebar_button(ui, w, label, enabled).clicked() {
                            action = Some(entry);
                        }
                    }
                    widgets::widebar_separator(ui);
                    if widgets::widebar_button(ui, w, "Refresh", true).clicked() {
                        refresh = true;
                    }
                },
                |_, _| {},
            );
        });

        let state = &mut self.editor_page_state.servers_page;
        if let Some((row, modifiers)) = clicked_row {
            state.select(row, modifiers);
        }

        let mut join = None;
        match action {
            Some(ServerAction::Add) => {
                let row = state.current_row.map_or(0, |row| row + 1);
                state.file.servers.insert(row, ServerEntry::new("Minecraft Server", ""));
                state.select(row, egui::Modifiers::NONE);
                state.dirty_since = Some(Instant::now());
                refresh = true;
            }
            Some(ServerAction::Remove) => {
                let rows: Vec<_> = state.selected_rows.iter().copied().collect();
                let target = match rows.as_slice() {
                    [row] => format!("\"{}\"", state.file.servers[*row].name),
                    _ => format!("the {} selected servers", rows.len()),
                };
                state.confirm_remove = Some((rows, target, MessageBoxState::default()));
            }
            Some(ServerAction::Move(delta)) => {
                if let Some(row) = state.single_selection()
                    && let Some(next) = row.checked_add_signed(delta)
                    && next < state.file.servers.len()
                {
                    state.file.servers.swap(row, next);
                    state.select(next, egui::Modifiers::NONE);
                    state.dirty_since = Some(Instant::now());
                    refresh = true;
                }
            }
            Some(ServerAction::Join) => {
                if let Some(row) = state.single_selection()
                    && state.flush_pending()
                {
                    join = Some(state.file.servers[row].ip.trim().to_owned());
                }
            }
            Some(ServerAction::Refresh) => refresh = true,
            None => {}
        }

        if let Some((rows, target, mut msg_state)) = state.confirm_remove.take() {
            let body = format!(
                "You are about to remove {target}.\nThis is permanent and the server will be gone from your list forever (A LONG TIME).\n\nAre you sure?"
            );
            let spec = MessageBoxSpec::warning("servers_confirm_remove", "Confirm Removal", body)
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("no");
            match show_embedded_message_modal_with_enabled(
                ui.ctx(),
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut msg_state,
                ui.is_enabled(),
            ) {
                MessageBoxResult::Pending => {
                    state.confirm_remove = Some((rows, target, msg_state));
                }
                MessageBoxResult::Triggered("yes") if !is_locked => {
                    state.remove_selected(&rows);
                    refresh = true;
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        if reload_conflicting_file {
            state.reload_from_disk(&servers_path);
            refresh = state.load_error.is_none();
        }
        if state.dirty_since.is_some() && !state.write_conflict {
            ui.ctx().request_repaint_after(SAVE_DEBOUNCE);
        }
        if refresh {
            self.trigger_server_pings(ui.ctx(), &instance.id);
        }
        if let Some(address) = join {
            self.launch_with_target(ui.ctx(), instance.clone(), Some(LaunchTarget::Server(address)), None);
        }
    }

    fn trigger_server_pings(&mut self, ctx: &Context, instance_id: &str) {
        let req_id = self.next_request_id();
        let state = &mut self.editor_page_state.servers_page;
        state.ping_request_id = req_id;
        state.pings.clear();
        let cancelled = Arc::new(AtomicBool::new(false));
        state.ping_cancel = Some(ServerPingBatch(cancelled.clone()));
        let mut jobs = std::collections::VecDeque::new();
        for (row, server) in state.file.servers.iter().enumerate() {
            let address = server.ip.trim();
            if !address.is_empty() {
                state.pings.insert(row, PingState::Pinging);
                jobs.push_back((row, address.to_owned()));
            }
        }
        let workers = jobs.len().min(crate::system::task_batch::limit());
        let jobs = Arc::new(Mutex::new(jobs));
        for _ in 0..workers {
            let jobs = jobs.clone();
            let cancelled = cancelled.clone();
            let tx = self.tx.clone();
            let repaint = ctx.clone();
            let instance_id = instance_id.to_owned();
            std::thread::spawn(move || {
                while !cancelled.load(Ordering::Relaxed) {
                    let Some((row, address)) = jobs.lock().unwrap_or_else(|err| err.into_inner()).pop_front() else {
                        break;
                    };
                    let online = minecraft::ping_server(&address, &cancelled).ok().flatten();
                    if !cancelled.load(Ordering::Relaxed) {
                        let _ = tx.send(Event::ServersPinged {
                            instance_id: instance_id.clone(),
                            request_id: req_id,
                            row,
                            online,
                        });
                        repaint.request_repaint();
                    }
                }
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

fn load_server_texture(ctx: &Context, key: &str) -> Option<egui::TextureHandle> {
    let bytes = decode_server_icon(key)?;
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let image = if image.width() > 64 || image.height() > 64 {
        image.thumbnail(64, 64)
    } else {
        image
    };
    let rgba = image.into_rgba8();
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    );
    Some(ctx.load_texture(format!("server_icon:{:x}", quick_hash(key)), color, egui::TextureOptions::LINEAR))
}

fn quick_hash(s: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for b in s.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::servers_dat::save_servers_dat;

    #[test]
    fn server_editor_only_decodes_icons_for_visible_rows() -> anyhow::Result<()> {
        use base64::Engine;
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let instance = store.create("Servers", "", "1.21.1", "grass")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let state = &mut launcher.editor_page_state.servers_page;
        state.loaded_path = Some(instance.checked_game_dir()?.join("servers.dat"));
        for i in 0..32 {
            let mut cursor = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(64, 64,
                image::Rgba([i, 0, 0, 255])))
                .write_to(&mut cursor, image::ImageFormat::Png)?;
            let mut server = ServerEntry::new(format!("Server {i}"), "example.invalid");
            server.icon = Some(base64::engine::general_purpose::STANDARD.encode(cursor.into_inner()));
            state.file.servers.push(server);
        }
        let _ = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 720.0))),
            ..Default::default()
        }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| {
            launcher.editor_servers_tab(ui, &instance, 980.0, 680.0, false);
        }); });
        let state = &launcher.editor_page_state.servers_page;
        assert!((1..=12).contains(&state.icon_cache.len()));
        let first = state.file.servers[0].icon.as_deref().unwrap();
        let last = state.file.servers.last().unwrap().icon.as_deref().unwrap();
        assert!(matches!(state.icon_cache.peek(first), Some(Some(_))));
        assert!(!state.icon_cache.contains_key(last));
        Ok(())
    }

    #[test]
    fn selection_ranges_and_toggle_preserve_other_rows() {
        let mut state = ServersPageState::default();
        state.select(1, egui::Modifiers::NONE);
        assert_eq!(state.single_selection(), Some(1));
        state.select(3, egui::Modifiers::SHIFT);
        assert_eq!(state.selected_rows, BTreeSet::from([1, 2, 3]));
        assert_eq!(state.single_selection(), None);
        state.select(2, egui::Modifiers::CTRL);
        assert_eq!(state.selected_rows, BTreeSet::from([1, 3]));
        state.select(0, egui::Modifiers::NONE);
        assert_eq!(state.single_selection(), Some(0));
    }

    #[test]
    fn multi_row_removal_preserves_remaining_nbt_and_rejects_old_pings() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("servers.dat");
        let mut file = ServersFile::default();
        file.servers = (0..4).map(|index| ServerEntry::new(index.to_string(), "localhost")).collect();
        file.servers[1].icon = Some("aWNvbg==".to_owned());
        file.servers[3].accept_textures = AcceptTextures::Never;
        save_servers_dat(&path, &file)?;
        let mut state = ServersPageState::default();
        assert!(state.ensure_loaded("fixture", &path));
        state.select(0, egui::Modifiers::NONE);
        state.select(2, egui::Modifiers::CTRL);
        state.remove_selected(&[0, 2]);
        assert!(state.flush_pending());
        assert_eq!(load_servers_dat(&path)?.servers, vec![file.servers[1].clone(), file.servers[3].clone()]);
        assert_eq!(state.single_selection(), Some(0));
        state.ping_request_id = 2;
        state.apply_ping_result("fixture", 1, 0, Some(10));
        assert!(state.pings.is_empty());
        state.apply_ping_result("fixture", 2, 0, Some(10));
        assert_eq!(state.pings.get(&0), Some(&PingState::Online(10)));
        state.remove_selected(&[1]);
        assert_eq!(state.single_selection(), Some(0));
        state.remove_selected(&[0]);
        assert!(state.selected_rows.is_empty());
        Ok(())
    }

    #[test]
    fn pending_server_edits_do_not_overwrite_an_external_replacement() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("servers.dat");
        let mut initial = ServersFile::default();
        initial.servers.push(ServerEntry::new("Original", "localhost"));
        save_servers_dat(&path, &initial)?;
        let mut state = ServersPageState::default();
        assert!(state.ensure_loaded("fixture", &path));
        state.file.servers[0].name = "Launcher draft".into();
        state.dirty_since = Some(Instant::now());

        let mut replacement = initial.clone();
        replacement.servers[0].name = "External replacement".into();
        save_servers_dat(&path, &replacement)?;

        assert!(!state.flush_pending());
        assert_eq!(load_servers_dat(&path)?, replacement);
        assert_eq!(state.file.servers[0].name, "Launcher draft");
        assert!(state.dirty_since.is_some());
        assert!(state.save_error().unwrap().contains("changed on disk"));
        state.reload_from_disk(&path);
        assert_eq!(state.file, replacement);
        assert!(state.flush_pending());
        Ok(())
    }

    #[test]
    fn clean_server_editor_reloads_replacement_deletion_and_recreation() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("servers.dat");
        let mut file = ServersFile::default();
        file.servers.push(ServerEntry::new("Old", "localhost"));
        save_servers_dat(&path, &file)?;
        let mut state = ServersPageState::default();
        assert!(state.ensure_loaded("fixture", &path));
        let original_modified = std::fs::metadata(&path)?.modified()?;

        file.servers[0].name = "Longer replacement".into();
        save_servers_dat(&path, &file)?;
        std::fs::OpenOptions::new().write(true).open(&path)?.set_modified(original_modified)?;
        assert!(state.ensure_loaded("fixture", &path));
        assert_eq!(state.file, file);

        file.servers[0].name = "Same size replaced".into();
        save_servers_dat(&path, &file)?;
        std::fs::OpenOptions::new().write(true).open(&path)?.set_modified(original_modified)?;
        assert_eq!(ServersPageState::disk_stamp(&path), state.disk_stamp);
        state.disk_read_at = Some(Instant::now() - DISK_RECHECK_INTERVAL);
        assert!(state.ensure_loaded("fixture", &path));
        assert_eq!(state.file, file);

        state.select(0, egui::Modifiers::NONE);
        state.disk_read_at = Some(Instant::now() - DISK_RECHECK_INTERVAL);
        assert!(!state.ensure_loaded("fixture", &path));
        assert_eq!(state.single_selection(), Some(0));
        std::fs::remove_file(&path)?;
        assert!(state.ensure_loaded("fixture", &path));
        assert!(state.file.servers.is_empty());
        save_servers_dat(&path, &file)?;
        assert!(state.ensure_loaded("fixture", &path));
        assert_eq!(state.file, file);
        Ok(())
    }

    #[test]
    fn failed_server_write_keeps_pending_edits_for_retry() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let parent = directory.path().join("game");
        std::fs::write(&parent, "not a directory")?;
        let path = parent.join("servers.dat");
        let mut state = ServersPageState {
            loaded_path: Some(path.clone()),
            dirty_since: Some(Instant::now()),
            ..Default::default()
        };
        state.file.servers.push(ServerEntry::new("Fixture", "localhost"));
        assert!(!state.flush_pending());
        assert!(state.save_error().is_some());
        assert!(state.dirty_since.is_some());
        std::fs::remove_file(&parent)?;
        assert!(state.flush_pending());
        assert_eq!(load_servers_dat(&path)?, state.file);
        assert!(state.save_error().is_none());
        Ok(())
    }
}
