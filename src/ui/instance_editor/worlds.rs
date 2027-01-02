use crate::ui::localization::tr;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Instant;

use eframe::egui::{self, Align, Color32, Context, Id, Layout, Sense, Ui, pos2, vec2};

use super::state::{CachedWorldsTab, EditorTabCaches, RESOURCE_BG_REVALIDATE_AGE, WorldIconKey};
use super::widgets;
use super::{
    Dialog, EditPage, Event, Launcher, MessageBoxResult, MessageBoxSpec, MessageBoxState,
    MessageButton, SettingPage, show_embedded_message_modal_with_enabled,
};
use crate::instances::{Instance, resources::ResourceKind};
use crate::minecraft::{self, LaunchTarget};
use crate::worlds::{
    CachedWorldRecord, WorldInfo, WorldScanOutcome, copy_world_with_name_with_progress,
    delete_world, install_world_inputs_with_progress, list_worlds_incremental, rename_world,
    reset_world_icon,
};

#[derive(Default)]
pub(in crate::ui) struct WorldsPageState {
    cached_saves_dir: Option<PathBuf>,
    dirty: bool,
    force_full: bool,
    worlds: Arc<Vec<WorldInfo>>,
    sorted_source: Option<Arc<Vec<WorldInfo>>>,
    sorted_by: Option<(usize, bool)>,
    sorted_indices: Arc<Vec<usize>>,
    scan_error: Option<String>,
    selected_folders: BTreeSet<String>,
    last_clicked_folder: Option<String>,
    sort_col: Option<(usize, bool)>,
    modal: Option<WorldsModal>,
    data_packs_world: Option<(String, PathBuf)>,
}

impl WorldsPageState {
    pub(in crate::ui) fn data_packs_open(&self) -> bool {
        self.data_packs_world.is_some()
    }

    pub(in crate::ui) fn has_modal(&self) -> bool {
        self.modal.is_some() || self.data_packs_world.is_some()
    }

    pub(in crate::ui) fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub(in crate::ui) fn clear_after_copy(&mut self, saves_dir: &Path) {
        if self.cached_saves_dir.as_deref() == Some(saves_dir) {
            self.selected_folders.clear();
            self.last_clicked_folder = None;
        }
    }

    #[cfg(test)]
    pub(in crate::ui) fn has_selected_world(&self) -> bool {
        !self.selected_folders.is_empty()
    }

    fn sorted_indices(&mut self) -> Arc<Vec<usize>> {
        let sort_spec = self.sort_col.unwrap_or((2, false));
        if self
            .sorted_source
            .as_ref()
            .is_some_and(|src| Arc::ptr_eq(src, &self.worlds))
            && self.sorted_by == Some(sort_spec)
        {
            return Arc::clone(&self.sorted_indices);
        }
        let (sort_col, sort_asc) = sort_spec;
        let worlds = &self.worlds;
        let mut indices: Vec<usize> = (0..worlds.len()).collect();
        indices.sort_by(|&ia, &ib| {
            let a = &worlds[ia];
            let b = &worlds[ib];
            let ord = match sort_col {
                0 => a
                    .display_name()
                    .bytes()
                    .map(|c| c.to_ascii_lowercase())
                    .cmp(b.display_name().bytes().map(|c| c.to_ascii_lowercase())),
                1 => a
                    .game_mode
                    .bytes()
                    .map(|c| c.to_ascii_lowercase())
                    .cmp(b.game_mode.bytes().map(|c| c.to_ascii_lowercase())),
                2 => a.last_played.unwrap_or(0).cmp(&b.last_played.unwrap_or(0)),
                3 => a.size_bytes.cmp(&b.size_bytes),
                _ => std::cmp::Ordering::Equal,
            };
            if sort_asc { ord } else { ord.reverse() }
        });
        let arc = Arc::new(indices);
        self.sorted_source = Some(Arc::clone(&self.worlds));
        self.sorted_by = Some(sort_spec);
        self.sorted_indices = Arc::clone(&arc);
        arc
    }

    fn apply_tab(&mut self, saves_dir: PathBuf, tab: &CachedWorldsTab) {
        self.cached_saves_dir = Some(saves_dir);
        self.dirty = false;
        self.force_full = false;
        self.worlds = Arc::clone(&tab.worlds);
        self.scan_error = tab.scan_error.clone();
        if !tab.worlds.is_empty() || tab.scan_error.is_none() {
            let existing: HashSet<&str> =
                tab.worlds.iter().map(|w| w.folder_name.as_str()).collect();
            self.selected_folders
                .retain(|f| existing.contains(f.as_str()));
            if let Some(last) = &self.last_clicked_folder
                && !existing.contains(last.as_str())
            {
                self.last_clicked_folder = None;
            }
        }
    }

    fn ensure_loaded_with_caches(
        &mut self,
        saves_dir: &Path,
        caches: &mut EditorTabCaches,
        cache_root: &Path,
        ctx: &Context,
        tx: &mpsc::Sender<Event>,
        req_id: u64,
    ) {
        if self.sort_col.is_none() {
            self.sort_col = Some((2, false));
        }
        let dir_changed = self.cached_saves_dir.as_deref() != Some(saves_dir);
        let dir_key = saves_dir.to_path_buf();

        if let Some(mut tab) = caches.worlds.get(&dir_key).cloned() {
            let is_dirty = self.dirty || tab.dirty;
            let force_full = self.force_full || tab.force_full;
            let refresh_in = RESOURCE_BG_REVALIDATE_AGE.saturating_sub(tab.last_checked.elapsed());
            let bg_due = refresh_in.is_zero() && tab.in_flight_request.is_none();

            if !is_dirty && !bg_due {
                if dir_changed || !Arc::ptr_eq(&self.worlds, &tab.worlds) {
                    self.apply_tab(dir_key, &tab);
                }
                if tab.in_flight_request.is_none() {
                    ctx.request_repaint_after(refresh_in);
                }
                return;
            }

            if is_dirty {
                let prev = if force_full {
                    None
                } else {
                    Some(tab.records.as_slice())
                };
                match list_worlds_incremental(saves_dir, Some(cache_root), prev, force_full) {
                    Ok(outcome) => {
                        tab = CachedWorldsTab {
                            worlds: Arc::new(outcome.worlds),
                            records: Arc::new(outcome.records),
                            scan_error: None,
                            last_checked: Instant::now(),
                            dirty: false,
                            force_full: false,
                            in_flight_request: None,
                            scan_count: tab.scan_count.saturating_add(1),
                        };
                    }
                    Err(err) => {
                        tab.worlds = Arc::default();
                        tab.scan_error = Some(format!("{err:#}"));
                        tab.last_checked = Instant::now();
                        tab.dirty = false;
                        tab.force_full = false;
                        tab.in_flight_request = None;
                        tab.scan_count = tab.scan_count.saturating_add(1);
                    }
                }
            } else if bg_due {
                tab.in_flight_request = Some(req_id);
                spawn_worlds_scan(
                    ctx,
                    tx,
                    req_id,
                    saves_dir.to_path_buf(),
                    Some(cache_root.to_path_buf()),
                    Some(Arc::clone(&tab.records)),
                );
            }

            self.apply_tab(dir_key.clone(), &tab);
            if tab.in_flight_request.is_none() {
                ctx.request_repaint_after(RESOURCE_BG_REVALIDATE_AGE);
            }
            caches.upsert_worlds_tab(dir_key, tab);
            return;
        }

        let tab = match list_worlds_incremental(saves_dir, Some(cache_root), None, false) {
            Ok(outcome) => CachedWorldsTab {
                worlds: Arc::new(outcome.worlds),
                records: Arc::new(outcome.records),
                scan_error: None,
                last_checked: Instant::now(),
                dirty: false,
                force_full: false,
                in_flight_request: None,
                scan_count: 1,
            },
            Err(err) => CachedWorldsTab {
                worlds: Arc::default(),
                records: Arc::default(),
                scan_error: Some(format!("{err:#}")),
                last_checked: Instant::now(),
                dirty: false,
                force_full: false,
                in_flight_request: None,
                scan_count: 1,
            },
        };
        self.apply_tab(dir_key.clone(), &tab);
        caches.upsert_worlds_tab(dir_key, tab);
        ctx.request_repaint_after(RESOURCE_BG_REVALIDATE_AGE);
    }
}

fn spawn_worlds_scan(
    ctx: &Context,
    tx: &mpsc::Sender<Event>,
    request_id: u64,
    saves_dir: PathBuf,
    cache_root: Option<PathBuf>,
    previous: Option<Arc<Vec<CachedWorldRecord>>>,
) {
    let ctx = ctx.clone();
    let tx = tx.clone();
    thread::spawn(move || {
        let prev = previous.as_deref().map(Vec::as_slice);
        let result = super::run_guarded(|| {
            list_worlds_incremental(&saves_dir, cache_root.as_deref(), prev, false)
        })
        .map_err(|err| format!("{err:#}"));
        let _ = tx.send(Event::WorldsScanned {
            saves_dir,
            request_id,
            result,
        });
        ctx.request_repaint();
    });
}

fn world_icon_key(world_path: &Path) -> Option<WorldIconKey> {
    let meta = fs::metadata(world_path.join("icon.png")).ok()?;
    if !meta.is_file() {
        return None;
    }
    let (modified_secs, modified_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
    Some(WorldIconKey {
        world_path: world_path.to_path_buf(),
        modified_secs,
        modified_nanos,
        size_bytes: meta.len(),
    })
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
    pub(in crate::ui) fn receive_worlds_scanned(
        &mut self,
        ctx: &Context,
        saves_dir: PathBuf,
        request_id: u64,
        result: std::result::Result<WorldScanOutcome, String>,
    ) {
        let Some(mut existing) = self.editor_tab_caches.worlds.get(&saves_dir).cloned() else {
            return;
        };
        if existing.in_flight_request != Some(request_id) {
            return;
        }
        existing.in_flight_request = None;
        existing.last_checked = Instant::now();
        existing.scan_count = existing.scan_count.saturating_add(1);
        match result {
            Ok(outcome) => {
                existing.scan_error = None;
                if outcome.parsed_count > 0 || existing.worlds.len() != outcome.worlds.len() {
                    existing.worlds = Arc::new(outcome.worlds);
                    existing.records = Arc::new(outcome.records);
                }
            }
            Err(err) => {
                existing.scan_error = Some(err);
            }
        }
        if self.editor_page_state.worlds_page.cached_saves_dir.as_deref() == Some(saves_dir.as_path()) {
            self.editor_page_state.worlds_page.apply_tab(saves_dir.clone(), &existing);
            ctx.request_repaint();
        }
        self.editor_tab_caches.upsert_worlds_tab(saves_dir, existing);
    }

    fn spawn_world_import(&mut self, ctx: &Context, saves_dir: PathBuf, inputs: Vec<PathBuf>) {
        if inputs.is_empty() {
            return;
        }
        let status = if inputs.len() > 1 {
            "Importing worlds..."
        } else {
            "Importing world..."
        };
        let progress = self.begin_active_progress(ctx, "Please wait...", status);
        progress.set_abortable(true, true);
        let worker_progress = Arc::clone(&progress);
        let tx = self.tx.clone();
        let worker_ctx = ctx.clone();
        if let Err(err) = thread::Builder::new()
            .name("world-import".into())
            .spawn(move || {
                let res = super::run_guarded(|| {
                    install_world_inputs_with_progress(&saves_dir, &inputs, Some(&worker_progress))
                });
                let (imported, errors, aborted) = match res {
                    Ok(batch) => (batch.imported, batch.errors, batch.aborted),
                    Err(err) => (
                        Vec::new(),
                        vec![format!("{err:#}")],
                        worker_progress.is_cancelled(),
                    ),
                };
                let _ = tx.send(Event::WorldTaskFinished {
                    saves_dir,
                    kind: super::WorldTaskKind::Import,
                    imported,
                    errors,
                    aborted,
                });
                worker_ctx.request_repaint();
            })
        {
            self.clear_active_progress();
            self.show_error(err.into());
        }
    }

    fn spawn_world_copy(&mut self, ctx: &Context, world_path: PathBuf, target_name: String) {
        let saves_dir = world_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let progress = self.begin_active_progress(ctx, "Please wait...", "Copying world...");
        progress.set_abortable(true, true);
        let worker_progress = Arc::clone(&progress);
        let tx = self.tx.clone();
        let worker_ctx = ctx.clone();
        if let Err(err) = thread::Builder::new()
            .name("world-copy".into())
            .spawn(move || {
                let res = super::run_guarded(|| {
                    copy_world_with_name_with_progress(
                        &world_path,
                        &target_name,
                        Some(&worker_progress),
                    )
                });
                let (imported, errors, aborted) = match res {
                    Ok(dest) => (vec![dest], Vec::new(), false),
                    Err(err) => (
                        Vec::new(),
                        vec![format!("{err:#}")],
                        worker_progress.is_cancelled(),
                    ),
                };
                let _ = tx.send(Event::WorldTaskFinished {
                    saves_dir,
                    kind: super::WorldTaskKind::Copy,
                    imported,
                    errors,
                    aborted,
                });
                worker_ctx.request_repaint();
            })
        {
            self.clear_active_progress();
            self.show_error(err.into());
        }
    }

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

        let (supports_join, _) = self.world_join_capability(ui, instance);
        let is_running = self.is_instance_running(instance);

        let req_id = self.next_request_id();
        let cache_root = self.store.root.join("cache");
        self.editor_page_state.worlds_page.ensure_loaded_with_caches(
            &saves_dir,
            &mut self.editor_tab_caches,
            &cache_root,
            ui.ctx(),
            &self.tx,
            req_id,
        );

        // Native file drops belong to the active Worlds page.
        if ui.is_enabled()
            && !self.editor_page_state.worlds_page.has_modal()
            && self.active_progress.is_none()
        {
            let dropped_paths: Vec<PathBuf> = ui.ctx().input_mut(|input| {
                std::mem::take(&mut input.raw.dropped_files)
                    .into_iter()
                    .filter_map(|d| d.path)
                    .filter(|p| {
                        p.is_dir() || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))
                    })
                    .collect()
            });
            if !dropped_paths.is_empty() {
                self.spawn_world_import(ui.ctx(), saves_dir.clone(), dropped_paths);
            }
        }

        // Reuse cached sorted index order so per-frame painting avoids cloning/sorting all worlds.
        let worlds_snapshot = Arc::clone(&self.editor_page_state.worlds_page.worlds);
        let sorted_indices = self.editor_page_state.worlds_page.sorted_indices();
        let selected_indices: Vec<usize> = sorted_indices
            .iter()
            .copied()
            .filter(|&idx| {
                self.editor_page_state
                    .worlds_page
                    .selected_folders
                    .contains(&worlds_snapshot[idx].folder_name)
            })
            .collect();
        let single_sel_idx = (selected_indices.len() == 1).then(|| selected_indices[0]);
        let any_sel = !selected_indices.is_empty();
        // Qt exposes the icon path for selected worlds even when icon.png is absent.
        let can_reset_icon = any_sel;

        // Keyboard shortcuts when no modal has focus
        let mut triggered_action: Option<PendingWorldAction> = None;
        let mut triggered_add = false;
        let mut triggered_join: Option<WorldInfo> = None;
        let mut triggered_reset_icon = false;
        let mut triggered_copy_seed = false;
        let mut triggered_refresh = false;
        let mut triggered_open_folder = false;
        let mut triggered_open_tools_settings = false;
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        let mut dragged_folders = Vec::new();
        let can_drag = cfg!(any(windows, target_os = "macos", target_os = "linux"))
            && ui.is_enabled()
            && !is_running
            && self.active_progress.is_none()
            && !self.editor_page_state.worlds_page.has_modal();

        let mut table_has_focus = false;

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

        let (hi_bg, hi_fg, _) = self.editor_accent_colors(ui.visuals());
        let fallback_icon = self.artwork.glyphs.get("unknown_server").cloned();
        let linked_badge = self.artwork.glyphs.get("status-linked").cloned();
        let world_tools = self.preferences.world_tools.clone();
        let selected_set = if selected_indices.is_empty() {
            BTreeSet::new()
        } else {
            self.editor_page_state.worlds_page.selected_folders.clone()
        };
        let mut clicked_row: Option<(usize, String)> = None;
        let mut double_clicked_world: Option<WorldInfo> = None;
        let mut frame_icons = Vec::new();
        let caches = &mut self.editor_tab_caches;

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.allocate_ui_with_layout(vec2(left_w, height), Layout::top_down(Align::Min), |ui| {
                if let Some(err) = &self.editor_page_state.worlds_page.scan_error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
                let table_h = ui.available_height().max(120.0);
                let row_h = 70.0_f32;
                let world_tools_ctx = &world_tools;

                widgets::data_table_frame(
                    ui,
                    widgets::DataTableSpec {
                        id_salt: "worlds_table",
                        accessible_name: "Worlds",
                        multiselect: true,
                        size: vec2(left_w, table_h),
                        columns: &cols,
                        empty_hint: None,
                        row_count: sorted_indices.len(),
                        row_height: Some(row_h),
                    },
                    &mut self.editor_page_state.worlds_page.sort_col,
                    None,
                    |ui, idx, col_widths, row_w| {
                        let world = &worlds_snapshot[sorted_indices[idx]];
                        let is_sel = selected_set.contains(&world.folder_name);
                        let (row_rect, row_resp) = ui.allocate_exact_size(
                            vec2(row_w.max(left_w - 8.0), row_h),
                            if can_drag { Sense::click_and_drag() } else { Sense::click() },
                        );
                        crate::ui::accessibility::selectable(&row_resp, egui::accesskit::Role::Row, world.display_name(), is_sel);
                        ui.ctx().accesskit_node_builder(row_resp.id, |node| node.set_row_index(idx));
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
                        if row_resp.double_clicked() {
                            if supports_join && !is_running {
                                double_clicked_world = Some(world.clone());
                            }
                        } else if row_resp.clicked() || (row_resp.secondary_clicked() && !is_sel) {
                            if row_resp.clicked() { row_resp.request_focus(); }
                            clicked_row = Some((idx, world.folder_name.clone()));
                        }
                        table_has_focus |= row_resp.has_focus();
                        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
                        if can_drag && row_resp.drag_started_by(egui::PointerButton::Primary) {
                            if is_sel {
                                dragged_folders.extend(selected_indices.iter()
                                    .map(|&i| worlds_snapshot[i].path.clone()));
                            } else {
                                dragged_folders.push(world.path.clone());
                                clicked_row = Some((idx, world.folder_name.clone()));
                            }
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
                        let world_icon = cached_world_icon(ui.ctx(), caches, &world.path);
                        let icon_tex = world_icon
                            .as_ref()
                            .map(egui::TextureHandle::id)
                            .or_else(|| fallback_icon.as_ref().map(egui::TextureHandle::id));
                        frame_icons.extend(world_icon);
                        if let Some(tex_id) = icon_tex {
                            ui.painter().image(
                                tex_id,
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
                        let last_played = world.last_played
                            .and_then(|millis| i64::try_from(millis).ok())
                            .and_then(super::super::localization::datetime)
                            .unwrap_or_else(|| tr(&world.formatted_last_played()).into_owned());
                        paint_world_cell(ui, pos2(x, row_rect.top()), w2, row_h, &last_played, fg);
                        x += w2;

                        // Col 3: Size
                        let w3 = col_widths[3];
                        let size_str = world.formatted_size();
                        let size_str = size_str.split_once(' ').map_or_else(|| size_str.clone(), |(value, unit)|
                            format!("{} {}", super::super::localization::number(value), tr(unit)));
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
                            let theme = crate::ui::theme::ResolvedTheme::from_ctx(menu_ui.ctx());
                            widgets::apply_qt_menu_style(menu_ui.style_mut(), &theme);
                            if widgets::menu_item_button(menu_ui, true, "Add").clicked() {
                                triggered_add = true;
                                menu_ui.close_menu();
                            }
                            menu_ui.separator();
                            if supports_join
                                && widgets::menu_item_button(
                                    menu_ui,
                                    single_sel_idx.is_some() && !is_running,
                                    "Join",
                                )
                                .clicked()
                            {
                                triggered_join =
                                    single_sel_idx.map(|i| worlds_snapshot[i].clone());
                                menu_ui.close_menu();
                            }
                            if widgets::menu_item_button(menu_ui, single_sel_idx.is_some(), "Rename")
                                .clicked()
                                && let Some(i) = single_sel_idx
                            {
                                triggered_action =
                                    Some(PendingWorldAction::Rename(worlds_snapshot[i].clone()));
                                menu_ui.close_menu();
                            }
                            if widgets::menu_item_button(menu_ui, single_sel_idx.is_some(), "Copy")
                                .clicked()
                                && let Some(i) = single_sel_idx
                            {
                                triggered_action =
                                    Some(PendingWorldAction::Copy(worlds_snapshot[i].clone()));
                                menu_ui.close_menu();
                            }
                            if widgets::menu_item_button(menu_ui, any_sel, "Delete").clicked() {
                                triggered_action = Some(PendingWorldAction::Delete(
                                    selected_indices
                                        .iter()
                                        .map(|&i| worlds_snapshot[i].clone())
                                        .collect(),
                                ));
                                menu_ui.close_menu();
                            }
                            if widgets::menu_item_button(
                                menu_ui,
                                single_sel_idx.is_some(),
                                "Data Packs",
                            )
                            .clicked()
                                && let Some(i) = single_sel_idx
                            {
                                triggered_action = Some(PendingWorldAction::DataPacks(
                                    worlds_snapshot[i].clone(),
                                ));
                                menu_ui.close_menu();
                            }
                            menu_ui.menu_button("Tools", |sub| {
                                let sub_theme = crate::ui::theme::ResolvedTheme::from_ctx(sub.ctx());
                                widgets::apply_qt_menu_style(sub.style_mut(), &sub_theme);
                                if world_tools_ctx.is_empty() {
                                    widgets::menu_item_button(sub, false, "No Tools Added");
                                    sub.separator();
                                    if widgets::menu_item_button(sub, true, "Open Settings").clicked() {
                                        triggered_open_tools_settings = true;
                                        sub.close_menu();
                                    }
                                } else if let Some(i) = single_sel_idx {
                                    for (tname, tcmd) in world_tools_ctx {
                                        if widgets::menu_item_button(sub, true, tname).clicked() {
                                            triggered_action = Some(PendingWorldAction::Tool {
                                                world: worlds_snapshot[i].clone(),
                                                name: tname.clone(),
                                                command: tcmd.clone(),
                                            });
                                            sub.close_menu();
                                        }
                                    }
                                }
                            });
                            if widgets::menu_item_button(menu_ui, can_reset_icon, "Reset Icon")
                                .clicked()
                            {
                                triggered_reset_icon = true;
                                menu_ui.close_menu();
                            }
                            menu_ui.separator();
                            if widgets::menu_item_button(
                                menu_ui,
                                single_sel_idx.is_some(),
                                "Copy Seed",
                            )
                            .clicked()
                            {
                                triggered_copy_seed = true;
                                menu_ui.close_menu();
                            }
                            menu_ui.separator();
                            if widgets::menu_item_button(menu_ui, true, "Refresh").clicked() {
                                triggered_refresh = true;
                                menu_ui.close_menu();
                            }
                            if widgets::menu_item_button(menu_ui, true, "View Folder").clicked() {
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
                        .on_hover_text(tr("Add a new world from a zip file."))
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
                            single_sel_idx.is_some() && !is_running,
                        )
                        .on_hover_text(tr("Join the selected world."))
                        .clicked()
                    {
                        triggered_join = single_sel_idx.map(|i| worlds_snapshot[i].clone());
                    }
                    if widgets::widebar_button(ui, w, "Rename", single_sel_idx.is_some())
                        .on_hover_text(tr("Rename the selected world."))
                        .clicked()
                        && let Some(i) = single_sel_idx
                    {
                        triggered_action =
                            Some(PendingWorldAction::Rename(worlds_snapshot[i].clone()));
                    }
                    if widgets::widebar_button(ui, w, "Copy", single_sel_idx.is_some())
                        .on_hover_text(tr("Copy the selected world."))
                        .clicked()
                        && let Some(i) = single_sel_idx
                    {
                        triggered_action =
                            Some(PendingWorldAction::Copy(worlds_snapshot[i].clone()));
                    }
                    if widgets::widebar_button(ui, w, "Delete", any_sel)
                        .on_hover_text(tr("Delete the selected world(s)."))
                        .clicked()
                    {
                        triggered_action = Some(PendingWorldAction::Delete(
                            selected_indices
                                .iter()
                                .map(|&i| worlds_snapshot[i].clone())
                                .collect(),
                        ));
                    }
                    if widgets::widebar_button(ui, w, "Data Packs", single_sel_idx.is_some())
                        .on_hover_text(tr("Manage data packs for this world."))
                        .clicked()
                        && let Some(i) = single_sel_idx
                    {
                        triggered_action =
                            Some(PendingWorldAction::DataPacks(worlds_snapshot[i].clone()));
                    }
                    let (tools_primary, _) = widgets::widebar_menu_button(
                        ui,
                        "worlds_tools_btn_menu",
                        w,
                        "Tools",
                        single_sel_idx.is_some(),
                        |sub| {
                            if world_tools.is_empty() {
                                widgets::menu_item_button(sub, false, "No Tools Added");
                                sub.separator();
                                if widgets::menu_item_button(sub, true, "Open Settings").clicked() {
                                    triggered_open_tools_settings = true;
                                    widgets::close_menu_or_popup(sub);
                                }
                            } else if let Some(i) = single_sel_idx {
                                for (tname, tcmd) in &world_tools {
                                    if widgets::menu_item_button(sub, true, tname).clicked() {
                                        triggered_action = Some(PendingWorldAction::Tool {
                                            world: worlds_snapshot[i].clone(),
                                            name: tname.clone(),
                                            command: tcmd.clone(),
                                        });
                                        widgets::close_menu_or_popup(sub);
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
                    if widgets::widebar_button(ui, w, "Reset Icon", can_reset_icon)
                        .on_hover_text(tr("Remove the custom icon of the selected world(s)."))
                        .clicked()
                    {
                        triggered_reset_icon = true;
                    }
                    widgets::widebar_separator(ui);
                    if widgets::widebar_button(ui, w, "Copy Seed", single_sel_idx.is_some())
                        .on_hover_text(tr("Copy the selected world's seed to the clipboard."))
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

        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        if !dragged_folders.is_empty() {
            #[cfg(windows)]
            use crate::system::windows_file_drag::drag_folders;
            #[cfg(target_os = "macos")]
            use crate::system::macos_file_drag::drag_folders;
            #[cfg(target_os = "linux")]
            let mut drag_folders = |folders: &[std::path::PathBuf]| self.file_drag.start(ui.ctx(), folders);
            match drag_folders(&dragged_folders) {
                Ok(()) => triggered_refresh = true,
                Err(error) => self.show_error(error),
            }
        }

        if triggered_open_folder {
            if let Err(error) = fs::create_dir_all(&saves_dir) {
                self.show_error(error.into());
            } else {
                self.open(&saves_dir);
            }
        }

        // Apply row selection updates
        if ui.is_enabled()
            && !self.editor_page_state.worlds_page.has_modal()
            && triggered_action.is_none()
            && (table_has_focus || !ui.ctx().wants_keyboard_input())
        {
            if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
                && any_sel
            {
                triggered_action = Some(PendingWorldAction::Delete(
                    selected_indices
                        .iter()
                        .map(|&idx| worlds_snapshot[idx].clone())
                        .collect(),
                ));
            } else if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5))
            {
                triggered_refresh = true;
            }
        }

        if let Some((vis_pos, folder)) = clicked_row {
            let modifiers = ui.ctx().input(|i| i.modifiers);
            let state = &mut self.editor_page_state.worlds_page;
            if modifiers.shift
                && let Some(anchor) = state.last_clicked_folder.clone()
                && let Some(anchor_pos) = sorted_indices
                    .iter()
                    .position(|&idx| worlds_snapshot[idx].folder_name == anchor)
            {
                let lo = anchor_pos.min(vis_pos);
                let hi = anchor_pos.max(vis_pos);
                if !modifiers.command {
                    state.selected_folders.clear();
                }
                for &idx in &sorted_indices[lo..=hi] {
                    state
                        .selected_folders
                        .insert(worlds_snapshot[idx].folder_name.clone());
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

        if let Some(world) = double_clicked_world.or(triggered_join)
            && let Some(target) = world_join_target(&world.path, supports_join)
        {
            self.launch_with_target(ui.ctx(), instance.clone(), Some(target), None);
        }

        if triggered_add
            && let Some(picked) = rfd::FileDialog::new()
                .set_title("Select a Minecraft world zip")
                .add_filter("Minecraft World Zip File", &["zip"])
                .pick_files()
        {
            self.spawn_world_import(ui.ctx(), saves_dir.clone(), picked);
        }

        if triggered_reset_icon {
            let mut reset_count = 0usize;
            for &idx in &selected_indices {
                match reset_world_icon(&worlds_snapshot[idx].path) {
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

        if triggered_copy_seed && let Some(i) = single_sel_idx {
            let seed_str = worlds_snapshot[i].seed.to_string();
            ui.ctx().copy_text(seed_str.clone());
            self.flash = format!("Copied seed {seed_str} to clipboard.");
        }

        if triggered_refresh {
            self.editor_tab_caches.mark_worlds_dirty(&saves_dir, true);
            self.editor_page_state.worlds_page.force_full = true;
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
        let parent_enabled = ui.is_enabled();
        self.render_worlds_modals(ui.ctx(), parent_enabled);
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
                if let Err(err) = fs::create_dir_all(&folder) {
                    self.show_error(anyhow::Error::new(err).context("Create world data packs folder"));
                    return;
                }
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

    fn render_worlds_modals(&mut self, ctx: &Context, parent_enabled: bool) {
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
                match show_embedded_message_modal_with_enabled(
                    ctx,
                    &mut self.artwork,
                    &self.store.root,
                    &spec,
                    msg_state,
                    parent_enabled,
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
                let modal_id = Id::new("worlds_input_name_modal");
                let resp = widgets::show_modal_with_enabled(
                    ctx,
                    modal_id,
                    egui::Modal::default_area(modal_id).interactable(parent_enabled),
                    None,
                    None,
                    parent_enabled,
                    |ui| {
                        if !parent_enabled {
                            ui.disable();
                        }
                        ui.set_width(360.0);
                        ui.heading(title.as_str());
                        ui.separator();
                        ui.label(prompt.as_str());
                        ui.add_space(4.0);
                        let edit = ui.add(
                            egui::TextEdit::singleline(buffer).desired_width(f32::INFINITY),
                        );
                        if parent_enabled && *focus_requested {
                            edit.request_focus();
                            *focus_requested = false;
                        }
                        let submit = parent_enabled && widgets::pressed_enter(ui, &edit);
                        ui.add_space(10.0);
                        let valid = !buffer.trim().is_empty();
                        ui.horizontal(|ui| {
                            if (ui.add_enabled(valid, egui::Button::new(tr("OK"))).clicked() || submit)
                                && valid
                            {
                                if *is_copy {
                                    self.spawn_world_copy(ctx, world.path.clone(), buffer.clone());
                                } else {
                                    match rename_world(&world.path, buffer) {
                                        Ok(()) => {
                                            self.editor_page_state.worlds_page.invalidate();
                                        }
                                        Err(err) => self.show_error(err),
                                    }
                                }
                                keep = false;
                            }
                            if ui.button(tr("Cancel")).clicked() {
                                keep = false;
                            }
                        });
                    });
                if parent_enabled && widgets::dialog_escape(ctx, &resp) {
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
                match show_embedded_message_modal_with_enabled(
                    ctx,
                    &mut self.artwork,
                    &self.store.root,
                    &spec,
                    msg_state,
                    parent_enabled,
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

    pub(in crate::ui) fn render_world_datapacks_modal(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        parent_enabled: bool,
    ) {
        let Some((world_name, folder)) = self.editor_page_state.worlds_page.data_packs_world.clone() else {
            return;
        };
        let screen = ctx.screen_rect();
        let size = vec2((screen.width() * 0.5).max(400.0), (screen.height() * 0.75).max(400.0));
        let blocked = self.resource_browser.is_some()
            || self.resource_update_dialog.is_some()
            || self.editor_page_state.resource_page.has_modal();
        let mut keep = true;
        let mut detached = false;
        if self.prefer_detached_dialogs() && !ctx.embed_viewports() {
            let key = "DataPackDownloadGeometry";
            let id = egui::ViewportId::from_hash_of(key);
            let builder = egui::ViewportBuilder::default()
                .with_title(format!("Data packs for {world_name}"))
                .with_inner_size(size)
                .with_min_inner_size([400.0, 400.0]);
            let mut builder = crate::ui::NativeWindowState::detached_viewport(
                ctx, id, builder, self.preferences.native_windows.get(key),
            );
            if let Some(icon) = self.artwork.app_window_icon() {
                builder = builder.with_icon(icon);
            }
            ctx.show_viewport_immediate(id, builder, |child, class| {
                if class == egui::ViewportClass::Embedded {
                    return;
                }
                detached = true;
                self.capture_native_window(key, child);
                let close = child.input(|i| i.viewport().close_requested());
                let popup = child.memory(|m| m.any_popup_open() || m.top_modal_layer().is_some());
                egui::CentralPanel::default().show(child, |ui| {
                    keep = self.world_data_packs_contents(
                        ui, instance, &world_name, &folder, ui.available_size(), parent_enabled, blocked,
                    );
                });
                if parent_enabled && !blocked && (close || (!popup && child.input_mut(|i|
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))))
                {
                    keep = false;
                }
                if !keep {
                    child.send_viewport_cmd(egui::ViewportCommand::Close);
                } else if close {
                    child.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
            });
        }
        if !detached {
            let modal_id = Id::new(("world_datapacks_modal", &folder));
            let resp = widgets::show_modal_with_enabled(
                ctx, modal_id, egui::Modal::default_area(modal_id).interactable(parent_enabled),
                None, None, parent_enabled, |ui| {
                    keep = self.world_data_packs_contents(
                        ui, instance, &world_name, &folder, size, parent_enabled, blocked,
                    );
                },
            );
            if parent_enabled && !blocked && widgets::dialog_escape(ctx, &resp) {
                keep = false;
            }
        }
        if !keep {
            self.editor_page_state.worlds_page.data_packs_world = None;
            self.editor_page_state.resource_page.clear_selection_and_modals();
            if detached {
                self.save_preferences();
            }
        }
    }

    fn world_data_packs_contents(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        world_name: &str,
        folder: &Path,
        size: egui::Vec2,
        parent_enabled: bool,
        blocked: bool,
    ) -> bool {
        let mut keep = true;
        let (modal_w, modal_h) = (size.x, size.y);
        if !parent_enabled {
            ui.disable();
        }
        let ctx = ui.ctx().clone();
        ui.set_width(modal_w);
        let tab = self.prepare_resource_tab(&ctx, instance, ResourceKind::DataPacks, Some(folder));
        let datapacks_title = tab.as_ref()
            .ok()
            .map_or_else(
                || format!("Data packs for {world_name}"),
                |tab| format!("Data packs for {world_name} ({})", tab.counts),
            );
        widgets::page_heading_label(ui, &datapacks_title);
        ui.separator();
        let content_h = (modal_h - 68.0).max(220.0);
        self.draw_resource_tab(ui, instance, tab, modal_w - 8.0, content_h);
        ui.add_space(6.0);
        ui.add_enabled_ui(!blocked, |ui| ui.horizontal(|ui| {
            if ui.add(egui::Button::new(tr("Help")).min_size(vec2(74.0, 24.0))).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(
                    "https://prismlauncher.org/wiki/help-pages/Data-packs/",
                ));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(tr("Close")).min_size(vec2(74.0, 24.0)))
                    .clicked()
                {
                    keep = false;
                }
            });
        }));
        keep
    }
}

fn world_join_target(path: &Path, supports_join: bool) -> Option<LaunchTarget> {
    if !supports_join {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    (!name.is_empty()).then(|| LaunchTarget::World(name.to_owned()))
}

fn cached_world_icon(
    ctx: &Context,
    caches: &mut EditorTabCaches,
    world_path: &Path,
) -> Option<egui::TextureHandle> {
    let key = world_icon_key(world_path)?;
    if !caches.world_icons.contains_key(&key) {
        let texture = load_world_icon_texture(ctx, world_path);
        caches.insert_world_icon(key.clone(), texture);
    }
    caches.world_icons.get(&key)?.clone()
}

fn load_world_icon_texture(ctx: &Context, world_path: &Path) -> Option<egui::TextureHandle> {
    let icon = world_path.join("icon.png");
    let file = fs::File::open(icon).ok()?;
    if file.metadata().ok()?.len() > 2 * 1024 * 1024 {
        return None;
    }
    let mut reader = image::ImageReader::new(BufReader::new(file)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let max_side = ctx.input(|input| input.max_texture_side.min(128)) as u32;
    if max_side == 0 {
        return None;
    }
    let thumb = if img.width() > max_side || img.height() > max_side {
        img.thumbnail(max_side, max_side)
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
    let environment = std::collections::BTreeMap::from([
        ("WORLD_PATH".into(), world_path.as_os_str().to_owned()),
    ]);
    let mut args = minecraft::custom_commands::command_arguments(command_template, &environment);
    let executable = args.next().ok_or_else(|| anyhow::anyhow!("The tool command is empty."))?;
    let mut cmd = Command::new(executable);
    cmd.args(args);
    cmd.env("WORLD_PATH", world_path)
        .current_dir(world_path)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_data_packs_detach_and_close_without_closing_editor() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().into())?;
        let instance = store.create("Data Pack Fixture", "", "1.21.1", "grass")?;
        let folder = instance.game_dir().join("saves/Origin/datapacks");
        fs::create_dir_all(&folder)?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.preferences.detach_dialogs = true;
        launcher.editor_page_state.worlds_page.data_packs_world = Some(("Origin".into(), folder));
        ctx.set_embed_viewports(false);
        let frames = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = frames.clone();
        Context::set_immediate_viewport_renderer(move |ctx, child| {
            assert_eq!(child.builder.title.as_deref(), Some("Data packs for Origin"));
            assert_eq!(child.builder.inner_size, Some(vec2(600.0, 600.0)));
            let mut input = egui::RawInput {
                viewport_id: child.ids.this,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(600.0, 600.0))),
                ..Default::default()
            };
            let info = input.viewports.entry(child.ids.this).or_default();
            info.parent = Some(child.ids.parent);
            info.inner_rect = input.screen_rect;
            if counter.get() >= 1 {
                info.events.push(egui::ViewportEvent::Close);
            }
            let out = ctx.run(input, child.viewport_ui_cb);
            let texts = crate::ui::shell_tests::collect_all_texts(&out);
            for label in ["Help", "Close"] {
                assert!(texts.iter().any(|(t, rect)| t == label && rect.bottom() <= 600.0), "{label}");
            }
            counter.set(counter.get() + 1);
        });
        let frame = |launcher: &mut Launcher, enabled| {
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
                ..Default::default()
            }, |ctx| launcher.render_world_datapacks_modal(ctx, &instance, enabled));
        };
        frame(&mut launcher, true);
        assert!(launcher.editor_page_state.worlds_page.data_packs_open());
        frame(&mut launcher, false);
        assert!(launcher.editor_page_state.worlds_page.data_packs_open());
        frame(&mut launcher, true);
        assert!(!launcher.editor_page_state.worlds_page.has_modal());
        assert!(launcher.preferences.native_windows.contains_key("DataPackDownloadGeometry"));
        assert!(frames.get() >= 3);
        Ok(())
    }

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
        let args = minecraft::custom_commands::split_args(r#""C:\Program Files\Tool\nbtexplorer.exe" "C:\saves\My World""#);
        assert_eq!(
            args,
            vec![
                r"C:\Program Files\Tool\nbtexplorer.exe",
                r"C:\saves\My World"
            ]
        );
    }

    #[test]
    fn worlds_tab_retains_icon_cache_across_tab_switches_and_reopen() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let fixture = store.create("World Cache Fixture", "", "1.21.1", "grass")?;
        let world_dir = fixture.game_dir().join("saves").join("MyWorld");
        fs::create_dir_all(&world_dir)?;
        fs::write(world_dir.join("level.dat"), b"not-nbt-falls-back-gracefully")?;

        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image::ImageBuffer::from_pixel(
            8,
            8,
            image::Rgba([60, 180, 90, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)?;
        fs::write(world_dir.join("icon.png"), &png_bytes)?;

        let ctx = Context::default();
        let mut launcher = crate::ui::Launcher::new_with_context(&ctx, store);
        let mut notes = crate::ui::instance_editor::NotesDraft::load(&launcher.store, &fixture);
        let mut page = crate::ui::instance_editor::EditPage::Worlds;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1008.0, 746.0));
        let mut render = |launcher: &mut Launcher, page: &mut crate::ui::instance_editor::EditPage| {
            let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    assert!(launcher.edit(ui, &fixture, page, &mut notes, 746.0));
                });
            });
        };

        render(&mut launcher, &mut page);
        let saves_dir = fixture.game_dir().join("saves");
        assert_eq!(launcher.editor_tab_caches.worlds.get(&saves_dir).unwrap().scan_count, 1);
        assert_eq!(launcher.editor_tab_caches.world_icons.len(), 1);

        page = crate::ui::instance_editor::EditPage::Notes;
        render(&mut launcher, &mut page);
        page = crate::ui::instance_editor::EditPage::Worlds;
        render(&mut launcher, &mut page);
        assert_eq!(launcher.editor_tab_caches.worlds.get(&saves_dir).unwrap().scan_count, 1);
        assert_eq!(launcher.editor_tab_caches.world_icons.len(), 1);

        launcher.clear_editor_state();
        launcher.open_edit_log(fixture.clone());
        render(&mut launcher, &mut page);
        assert_eq!(launcher.editor_tab_caches.worlds.get(&saves_dir).unwrap().scan_count, 1);
        assert_eq!(launcher.editor_tab_caches.world_icons.len(), 1);
        Ok(())
    }

    #[test]
    fn active_worlds_tab_revalidates_when_the_cache_expires() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let saves = root.path().join("saves");
        let cache = root.path().join("cache");
        let (tx, rx) = mpsc::channel();
        let ctx = Context::default();
        let mut page = WorldsPageState::default();
        let mut caches = EditorTabCaches::default();
        fs::create_dir(&saves)?;
        page.ensure_loaded_with_caches(&saves, &mut caches, &cache, &ctx, &tx, 1);
        caches.worlds.get_mut(&saves).unwrap().last_checked =
            Instant::now() - RESOURCE_BG_REVALIDATE_AGE;

        let world = saves.join("New World");
        fs::create_dir(&world)?;
        fs::write(world.join("level.dat"), b"fixture")?;
        page.ensure_loaded_with_caches(&saves, &mut caches, &cache, &ctx, &tx, 2);
        assert_eq!(caches.worlds[&saves].in_flight_request, Some(2));
        let Event::WorldsScanned { result, .. } = rx.recv_timeout(std::time::Duration::from_secs(5))? else {
            anyhow::bail!("Expected the world scan result");
        };
        let outcome = result.map_err(anyhow::Error::msg)?;
        assert_eq!(outcome.worlds.len(), 1);
        assert_eq!(outcome.worlds[0].path, world);
        Ok(())
    }

    #[test]
    fn worlds_tab_only_uploads_icons_for_drawn_rows() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let fixture = store.create("World Icons Fixture", "", "1.21.1", "grass")?;
        let saves = fixture.game_dir().join("saves");
        const WORLD_COUNT: usize = 24;
        for idx in 0..WORLD_COUNT {
            let dir = saves.join(format!("World {idx}"));
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("level.dat"), b"fixture")?;
            image::RgbaImage::from_pixel(8, 8, image::Rgba([60, 180, 90, 255]))
                .save(dir.join("icon.png"))?;
        }
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.world_join_support.insert(fixture.id.clone(), super::super::Request::Ready(false));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 430.0));
        let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.editor_worlds_tab(ui, &fixture, 760.0, 380.0);
            });
        });
        assert_eq!(launcher.editor_tab_caches.worlds[&saves].worlds.len(), WORLD_COUNT);
        let uploaded = launcher.editor_tab_caches.world_icons.len();
        assert!(uploaded > 0 && uploaded < WORLD_COUNT, "Uploaded {uploaded} world icons");
        Ok(())
    }
}
