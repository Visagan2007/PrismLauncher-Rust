use crate::ui::localization::tr;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Align, Color32, Context, Layout, Margin, Sense, Ui, pos2, vec2};

use super::screenshot;
use super::state::{CachedScreenshotEntry, CachedScreenshotsTab, EditorTabCaches, ScreenshotThumbKey};
use super::widgets;
use super::{
    Event, Launcher, MessageBoxResult, MessageBoxSpec, MessageBoxState, MessageButton,
    MessageButtonRole, MessageSegment, show_embedded_message_modal_with_enabled, trash_display_name,
};
use crate::instances::Instance;
use crate::services::imgur;

const MAX_THUMBNAIL_WORKERS: usize = 2;
const SCREENSHOT_RECHECK_INTERVAL: Duration = Duration::from_secs(2);

fn screenshot_thumb_key(item: &CachedScreenshotEntry) -> ScreenshotThumbKey {
    ScreenshotThumbKey {
        path: item.path.clone(),
        modified: item.modified,
        size_bytes: item.size_bytes,
    }
}

fn dir_modified_stamp(folder: &Path) -> (u64, u32) {
    fs::metadata(folder)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()))
}

enum ScreenshotsModal {
    ConfirmDelete(Vec<PathBuf>, MessageBoxState),
    ConfirmUpload(Vec<PathBuf>, MessageBoxState),
    UploadResult(std::result::Result<String, String>, MessageBoxState),
}

#[derive(Default)]
pub(in crate::ui) struct ScreenshotsPageState {
    folder: Option<PathBuf>,
    last_scan: Option<Instant>,
    entries: Arc<Vec<CachedScreenshotEntry>>,
    scan_error: Option<String>,
    selected_paths: BTreeSet<PathBuf>,
    last_clicked: Option<PathBuf>,
    inline_rename: Option<(PathBuf, String, bool)>,
    modal: Option<ScreenshotsModal>,
}

impl ScreenshotsPageState {
    #[cfg(test)]
    pub(in crate::ui) fn has_modal(&self) -> bool {
        self.modal.is_some()
    }

    pub(in crate::ui) fn has_inline_rename(&self) -> bool {
        self.inline_rename.is_some()
    }

    pub(in crate::ui) fn invalidate(&mut self) {
        self.last_scan = None;
    }

    pub(in crate::ui) fn on_upload_finished(
        &mut self,
        ctx: &Context,
        result: anyhow::Result<String>,
    ) {
        match result {
            Ok(url) => {
                ctx.copy_text(url.clone());
                self.modal = Some(ScreenshotsModal::UploadResult(
                    Ok(url),
                    MessageBoxState::default(),
                ));
            }
            Err(err) => {
                self.modal = Some(ScreenshotsModal::UploadResult(
                    Err(format!("{err:#}")),
                    MessageBoxState::default(),
                ));
            }
        }
    }

    fn ensure_loaded(&mut self, folder: &Path, caches: &mut EditorTabCaches) {
        let changed_folder = self.folder.as_deref() != Some(folder);
        let dir_stamp = dir_modified_stamp(folder);
        // In-place edits change the file metadata without touching the directory listing.
        let recheck = !changed_folder && self.last_scan.is_some_and(|last| {
            last.elapsed() >= SCREENSHOT_RECHECK_INTERVAL
        });

        let cached = caches.screenshots.get(folder)
            .filter(|cached| !cached.dirty && cached.dir_stamp == dir_stamp);
        if cached.is_some() && !recheck && self.last_scan.is_some() && !changed_folder {
            return;
        }

        let cached = match cached {
            Some(cached) if !recheck => cached.clone(),
            _ => {
                let previous = cached.filter(|tab| {
                    tab.scan_error.is_none() && Arc::ptr_eq(&tab.entries, &self.entries)
                });
                let (entries, scan_order, scan_error) = match scan_screenshots(folder, previous) {
                    Ok(Some((items, order))) => (Arc::new(items), order.into(), None),
                    Ok(None) => {
                        self.last_scan = Some(Instant::now());
                        return;
                    }
                    Err(error) => (Arc::default(), Arc::default(), Some(format!("{error:#}"))),
                };
                let cached = CachedScreenshotsTab { entries, scan_order, scan_error, dir_stamp, dirty: false };
                caches.upsert_screenshots_tab(folder.to_path_buf(), cached.clone());
                cached
            }
        };

        self.folder = Some(folder.to_path_buf());
        self.last_scan = Some(Instant::now());
        self.scan_error = cached.scan_error;
        self.entries = cached.entries;
        if self.selected_paths.is_empty() && self.last_clicked.is_none() && self.inline_rename.is_none() {
            return;
        }
        let existing: HashSet<&Path> = self.entries.iter().map(|item| item.path.as_path()).collect();
        self.selected_paths.retain(|path| existing.contains(path.as_path()));
        if self.last_clicked.as_ref().is_some_and(|path| !existing.contains(path.as_path())) {
            self.last_clicked = None;
        }
        if changed_folder || self.inline_rename.as_ref().is_some_and(|(path, _, _)| !existing.contains(path.as_path())) {
            self.inline_rename = None;
        }
    }
}

impl Launcher {
    fn load_screenshot_thumbnails(&mut self, ctx: &Context, keys: Vec<ScreenshotThumbKey>) {
        let thumbs = &mut self.editor_tab_caches.screenshot_thumbs;
        for key in keys {
            if !thumbs.loading.insert(key.clone()) {
                continue;
            }
            let worker_key = key.clone();
            let tx = self.tx.clone();
            let repaint = ctx.clone();
            if std::thread::Builder::new().name("screenshot-thumbnail".into()).spawn(move || {
                let rgba = super::run_guarded(|| screenshot::decode_thumbnail_rgba(&worker_key.path, 256))
                    .map_err(|error| format!("{error:#}"));
                let _ = tx.send(Event::ScreenshotThumbReady { key: worker_key, rgba });
                repaint.request_repaint_of(egui::ViewportId::ROOT);
            }).is_err() {
                thumbs.loading.remove(&key);
                thumbs.images.insert(key, None);
            }
        }
    }

    pub(in crate::ui) fn receive_screenshot_thumb(
        &mut self,
        ctx: &Context,
        key: ScreenshotThumbKey,
        rgba: std::result::Result<(Vec<u8>, u32, u32), String>,
    ) {
        let thumbs = &mut self.editor_tab_caches.screenshot_thumbs;
        if !thumbs.loading.remove(&key) {
            return;
        }
        let texture = rgba.ok().filter(|(_, w, h)| *w > 0 && *h > 0)
            .map(|(pixels, w, h)| {
                let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &pixels);
                ctx.load_texture(format!("shot_thumb:{}", key.path.display()), image, egui::TextureOptions::LINEAR)
            });
        thumbs.images.insert(key, texture);
    }

    pub(super) fn editor_screenshots_tab(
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
        let shots_path = game_dir.join("screenshots");
        ui.ctx().request_repaint_after(SCREENSHOT_RECHECK_INTERVAL);

        self.editor_page_state
            .screenshots_page
            .ensure_loaded(&shots_path, &mut self.editor_tab_caches);

        let entries = Arc::clone(&self.editor_page_state.screenshots_page.entries);
        let slots = MAX_THUMBNAIL_WORKERS.saturating_sub(
            self.editor_tab_caches.screenshot_thumbs.loading.len(),
        );
        let mut to_load = Vec::with_capacity(slots);
        let selection = &self.editor_page_state.screenshots_page.selected_paths;
        let selected_list: Vec<PathBuf> = if selection.is_empty() {
            Vec::new()
        } else {
            entries.iter().filter(|item| selection.contains(&item.path))
                .map(|item| item.path.clone()).collect()
        };
        let all_readable = !selected_list.is_empty()
            && selected_list.iter().all(|path| screenshot::readable(path));
        let all_writable = !selected_list.is_empty()
            && selected_list.iter().all(|path| screenshot::writable(path));
        let single_png = (all_readable && selected_list.len() == 1
            && screenshot::is_png(&selected_list[0]))
            .then(|| selected_list[0].clone());
        let upload_busy = self.editor_page_state.screenshots_upload_active;

        let mut act_upload = false;
        let mut act_copy_image = false;
        let mut act_copy_files = false;
        let mut act_delete = false;
        let mut act_rename = false;
        let mut act_view_folder = false;
        let mut double_clicked_path: Option<PathBuf> = None;
        let mut clicked_cell: Option<(usize, PathBuf)> = None;
        let mut clear_selection = false;
        let mut commit_rename: Option<(PathBuf, String)> = None;
        let mut cancel_rename = false;

        // Keyboard shortcuts when neither modal nor inline rename owns keyboard focus
        let renaming = self.editor_page_state.screenshots_page.inline_rename.is_some();
        let mut gallery_has_focus = false;

        let widebar_w = widgets::widebar_width(
            ui,
            &["Upload", "Copy Image", "Copy File(s)", "Delete", "Rename", "View Folder"],
            &[],
            widgets::WIDEBAR_MIN_WIDTH,
        );
        let left_w = (width - widebar_w - 6.0).max(200.0);
        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let (hi_bg, hi_fg) = Self::prism_highlight_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        let placeholder_tex = self.artwork.glyphs.get("screenshot-placeholder").cloned();

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            egui::Frame::new()
                .fill(base_bg)
                .stroke(border)
                .corner_radius(0.0)
                .inner_margin(Margin::same(1))
                .show(ui, |ui| {
                    let inner_w = (left_w - 4.0).max(160.0);
                    let inner_h = (height - 4.0).max(100.0);
                    ui.allocate_ui_with_layout(
                        vec2(inner_w, inner_h),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.set_min_height(inner_h);
                            ui.set_max_height(inner_h);

                    if let Some(err) = &self.editor_page_state.screenshots_page.scan_error {
                        ui.colored_label(ui.visuals().error_fg_color, err);
                    }

                    egui::ScrollArea::vertical()
                        .id_salt("screenshots_grid_scroll")
                        .auto_shrink([false, false])
                        .max_height(inner_h)
                        .show(ui, |ui| {
                            if entries.is_empty() {
                                ui.allocate_ui_with_layout(
                                    vec2(inner_w, inner_h),
                                    Layout::centered_and_justified(egui::Direction::TopDown),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(tr("No screenshots found."))
                                                .weak()
                                                .size(12.5),
                                        );
                                    },
                                );
                                return;
                            }

                            let cell_w = 192.0_f32;
                            let cell_h = 164.0_f32;
                            let gap = 9.0_f32;
                            let usable_w = (inner_w - 18.0).max(cell_w);
                            let cols = ((usable_w + gap) / (cell_w + gap)).floor().max(1.0) as usize;
                            let rows = entries.len().div_ceil(cols);

                            ui.add_space(6.0);
                            let ctx = ui.ctx().clone();
                            let gallery = ui.make_persistent_id("screenshot_gallery_accessibility");
                            crate::ui::accessibility::container(&ctx, gallery, egui::accesskit::Role::ListBox, &tr("Screenshots"));
                            ctx.accesskit_node_builder(gallery, |node| node.set_multiselectable());
                            let mut draw_rows = |ui: &mut Ui, visible_rows: std::ops::Range<usize>| {
                                for row in visible_rows {
                                    ui.horizontal(|ui| {
                                        ui.add_space(6.0);
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for col in 0..cols {
                                            let idx = row * cols + col;
                                            if idx >= entries.len() {
                                                break;
                                            }
                                            let item = &entries[idx];
                                            let is_sel = self
                                                .editor_page_state
                                                .screenshots_page
                                                .selected_paths
                                                .contains(&item.path);
                                            let is_renaming = self
                                                .editor_page_state
                                                .screenshots_page
                                                .inline_rename
                                                .as_ref()
                                                .is_some_and(|(p, _, _)| p == &item.path);

                                            let (cell_rect, cell_resp) = ui.allocate_exact_size(
                                                vec2(cell_w, cell_h),
                                                Sense::click(),
                                            );
                                            if !is_renaming && !ui.is_rect_visible(cell_rect) {
                                                continue;
                                            }
                                            crate::ui::accessibility::selectable(&cell_resp, egui::accesskit::Role::ListBoxOption, &item.stem, is_sel);

                                            if is_sel {
                                                ui.painter().rect_filled(cell_rect, 3.0, hi_bg);
                                            } else if cell_resp.hovered() {
                                                ui.painter().rect_filled(
                                                    cell_rect,
                                                    3.0,
                                                    ui.visuals().widgets.hovered.bg_fill,
                                                );
                                            }
                                            crate::ui::accessibility::paint_focus(ui, &cell_resp);
                                            gallery_has_focus |= cell_resp.has_focus();

                                            if cell_resp.double_clicked() && !is_renaming {
                                                double_clicked_path = Some(item.path.clone());
                                            } else if (cell_resp.clicked() && !is_renaming)
                                                || (cell_resp.secondary_clicked() && !is_sel)
                                            {
                                                if cell_resp.clicked() { cell_resp.request_focus(); }
                                                clicked_cell = Some((idx, item.path.clone()));
                                            }

                                            // 128x128 centered thumbnail slot
                                            let thumb_box = egui::Rect::from_center_size(
                                                pos2(cell_rect.center().x, cell_rect.top() + 70.0),
                                                vec2(128.0, 128.0),
                                            );
                                            let key = screenshot_thumb_key(item);
                                            let thumbs = &mut self.editor_tab_caches.screenshot_thumbs;
                                            let cached = thumbs.images.get(&key);
                                            if cached.is_none()
                                                && to_load.len() < slots
                                                && !thumbs.loading.contains(&key)
                                                && !ui.is_sizing_pass()
                                                && ui.is_rect_visible(cell_rect)
                                            {
                                                to_load.push(key);
                                            }
                                            let ready_tex = cached.and_then(Option::as_ref);
                                            if let Some(tex) = ready_tex {
                                                let [tw, th] = tex.size();
                                                let fit = aspect_fit_rect(thumb_box, tw as f32, th as f32);
                                                ui.painter().image(
                                                    tex.id(),
                                                    fit,
                                                    egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                                    Color32::WHITE,
                                                );
                                            } else if let Some(ph) = &placeholder_tex {
                                                let ph_rect = egui::Rect::from_center_size(
                                                    thumb_box.center(),
                                                    vec2(72.0, 72.0),
                                                );
                                                ui.painter().image(
                                                    ph.id(),
                                                    ph_rect,
                                                    egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                                    Color32::WHITE,
                                                );
                                            }

                                            // Bottom centered filename without `.png` or inline TextEdit
                                            let label_rect = egui::Rect::from_min_max(
                                                pos2(cell_rect.left() + 4.0, cell_rect.top() + 138.0),
                                                pos2(cell_rect.right() - 4.0, cell_rect.bottom() - 2.0),
                                            );
                                            if is_renaming {
                                                if let Some((rpath, buf, focus_req)) = &mut self
                                                    .editor_page_state
                                                    .screenshots_page
                                                    .inline_rename
                                                    && rpath == &item.path
                                                {
                                                    let mut edit_ui = ui.new_child(
                                                        egui::UiBuilder::new()
                                                            .max_rect(label_rect)
                                                            .layout(
                                                                egui::Layout::centered_and_justified(
                                                                    egui::Direction::TopDown,
                                                                ),
                                                            ),
                                                    );
                                                    edit_ui.set_clip_rect(
                                                        ui.clip_rect().intersect(label_rect),
                                                    );
                                                    let edit = edit_ui.add(
                                                        egui::TextEdit::singleline(buf)
                                                            .horizontal_align(Align::Center),
                                                    );
                                                    if ui.is_enabled() {
                                                        if *focus_req {
                                                            edit.request_focus();
                                                            *focus_req = false;
                                                        }
                                                        if ui.ctx().input_mut(|i| {
                                                            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                                        }) {
                                                            cancel_rename = true;
                                                        } else if widgets::pressed_enter(ui, &edit)
                                                            || edit.lost_focus()
                                                        {
                                                            commit_rename = Some((rpath.clone(), buf.clone()));
                                                        }
                                                    }
                                                }
                                            } else {
                                                let fg = if is_sel {
                                                    hi_fg
                                                } else {
                                                    ui.visuals().text_color()
                                                };
                                                let shown = elide_center(&item.stem, 24);
                                                ui.painter().with_clip_rect(label_rect).text(
                                                    label_rect.center(),
                                                    egui::Align2::CENTER_CENTER,
                                                    shown,
                                                    egui::FontId::proportional(12.0),
                                                    fg,
                                                );
                                            }

                                            cell_resp.context_menu(|menu_ui| {
                                                let theme = crate::ui::theme::ResolvedTheme::from_ctx(menu_ui.ctx());
                                                widgets::apply_qt_menu_style(menu_ui.style_mut(), &theme);
                                                if widgets::menu_item_button(
                                                    menu_ui,
                                                    all_readable && !upload_busy,
                                                    "Upload",
                                                )
                                                .clicked()
                                                {
                                                    act_upload = true;
                                                    menu_ui.close_menu();
                                                }
                                                if selected_list.len() == 1
                                                    && widgets::menu_item_button(
                                                        menu_ui,
                                                        single_png.is_some(),
                                                        "Copy Image",
                                                    )
                                                    .clicked()
                                                {
                                                    act_copy_image = true;
                                                    menu_ui.close_menu();
                                                }
                                                if widgets::menu_item_button(
                                                    menu_ui,
                                                    all_readable,
                                                    "Copy File(s)",
                                                )
                                                .clicked()
                                                {
                                                    act_copy_files = true;
                                                    menu_ui.close_menu();
                                                }
                                                menu_ui.separator();
                                                if widgets::menu_item_button(menu_ui, all_writable, "Delete")
                                                    .clicked()
                                                {
                                                    act_delete = true;
                                                    menu_ui.close_menu();
                                                }
                                                if widgets::menu_item_button(menu_ui, all_writable, "Rename")
                                                    .clicked()
                                                {
                                                    act_rename = true;
                                                    menu_ui.close_menu();
                                                }
                                                menu_ui.separator();
                                                if widgets::menu_item_button(menu_ui, true, "View Folder")
                                                    .clicked()
                                                {
                                                    act_view_folder = true;
                                                    menu_ui.close_menu();
                                                }
                                            });
                                        }
                                    });
                                    ui.add_space(gap);
                                }
                            };
                            ctx.with_accessibility_parent(gallery, || {
                                if renaming {
                                    draw_rows(ui, 0..rows);
                                } else {
                                    super::browser_ui::show_fixed_rows(ui, cell_h + gap, rows, draw_rows);
                                }
                            });

                            let rem_h = ui.available_height();
                            if rem_h > 0.0 {
                                let (_, bg_resp) =
                                    ui.allocate_exact_size(vec2(usable_w, rem_h), Sense::click());
                                if bg_resp.clicked() {
                                    clear_selection = true;
                                }
                            }
                        });
                        },
                    );
                });

            widgets::widebar_split_panel(
                ui,
                "screenshots_widebar_scroll",
                widebar_w,
                height,
                1,
                |ui, w| {
                    if widgets::widebar_button(ui, w, "Upload", all_readable && !upload_busy)
                        .on_hover_text(tr("Upload the selected screenshot(s) to Imgur."))
                        .clicked()
                    {
                        act_upload = true;
                    }
                    if widgets::widebar_button(ui, w, "Copy Image", single_png.is_some())
                        .on_hover_text(tr("Copy the selected screenshot image to the clipboard."))
                        .clicked()
                    {
                        act_copy_image = true;
                    }
                    if widgets::widebar_button(ui, w, "Copy File(s)", all_readable)
                        .on_hover_text(tr("Copy the selected screenshot files to the clipboard."))
                        .clicked()
                    {
                        act_copy_files = true;
                    }
                    if widgets::widebar_button(ui, w, "Delete", all_writable)
                        .on_hover_text(tr("Delete the selected screenshot(s)."))
                        .clicked()
                    {
                        act_delete = true;
                    }
                    if widgets::widebar_button(ui, w, "Rename", all_writable)
                        .on_hover_text(tr("Rename the selected screenshot."))
                        .clicked()
                    {
                        act_rename = true;
                    }
                },
                |ui, w| {
                    if widgets::widebar_button(ui, w, "View Folder", true).clicked() {
                        act_view_folder = true;
                    }
                },
            );
        });

        self.load_screenshot_thumbnails(ui.ctx(), to_load);

        // Apply click / inline rename / actions
        if ui.is_enabled()
            && !renaming
            && self.editor_page_state.screenshots_page.modal.is_none()
            && (gallery_has_focus || !ui.ctx().wants_keyboard_input())
        {
            if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
                && all_writable
            {
                act_delete = true;
            } else if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2))
                && all_writable
            {
                act_rename = true;
            } else if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::C))
                && all_readable
            {
                act_copy_files = true;
            }
        }

        if clear_selection {
            self.editor_page_state.screenshots_page.selected_paths.clear();
            self.editor_page_state.screenshots_page.inline_rename = None;
        }
        if let Some((vis_pos, path)) = clicked_cell {
            let modifiers = ui.ctx().input(|i| i.modifiers);
            let state = &mut self.editor_page_state.screenshots_page;
            if modifiers.shift
                && let Some(anchor) = state.last_clicked.clone()
                && let Some(anchor_pos) = entries.iter().position(|e| e.path == anchor)
            {
                let lo = anchor_pos.min(vis_pos);
                let hi = anchor_pos.max(vis_pos);
                if !modifiers.command {
                    state.selected_paths.clear();
                }
                for e in &entries[lo..=hi] {
                    state.selected_paths.insert(e.path.clone());
                }
            } else if modifiers.command {
                if !state.selected_paths.remove(&path) {
                    state.selected_paths.insert(path.clone());
                }
                state.last_clicked = Some(path);
            } else {
                state.selected_paths.clear();
                state.selected_paths.insert(path.clone());
                state.last_clicked = Some(path);
            }
        }
        if cancel_rename {
            self.editor_page_state.screenshots_page.inline_rename = None;
        } else if let Some((path, new_stem)) = commit_rename {
            self.editor_page_state.screenshots_page.inline_rename = None;
            let trimmed = new_stem.trim();
            if !trimmed.is_empty()
                && let Some(parent) = path.parent()
            {
                let new_file = format!("{trimmed}.png");
                let dest = parent.join(&new_file);
                if dest != path {
                    match rename_screenshot(&path, &dest, trimmed) {
                        Ok(()) => {
                            let state = &mut self.editor_page_state.screenshots_page;
                            if state.selected_paths.remove(&path) {
                                state.selected_paths.insert(dest.clone());
                            }
                            if state.last_clicked.as_ref() == Some(&path) {
                                state.last_clicked = Some(dest.clone());
                            }
                            if let Some(item) = entries.iter().find(|item| item.path == path) {
                                self.editor_tab_caches.screenshot_thumbs.images.remove(&screenshot_thumb_key(item));
                            }
                            self.editor_tab_caches.mark_screenshots_dirty(&shots_path);
                            state.invalidate();
                        }
                        Err(err) => self.show_error(err.context("Rename screenshot")),
                    }
                }
            }
        }

        if let Some(path) = double_clicked_path {
            self.open(&path);
        }
        if act_copy_image && let Some(path) = single_png {
            match screenshot::copy_image(ui.ctx(), &path) {
                Ok(()) => self.flash = "Screenshot copied to clipboard.".into(),
                Err(err) => self.show_error(err.context("Copy screenshot image")),
            }
        }
        if act_copy_files && all_readable {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let result = screenshot::copy_files(&mut self.screenshot_clipboard, &selected_list);
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let result = screenshot::copy_files(ui.ctx(), &selected_list);
            match result {
                Ok(()) => self.flash = "File(s) copied to clipboard.".into(),
                Err(error) => self.show_error(error),
            }
        }
        if act_view_folder {
            if let Err(error) = fs::create_dir_all(&shots_path) {
                self.show_error(error.into());
            } else {
                self.open(&shots_path);
            }
        }
        if act_rename
            && all_writable
            && let Some(first_path) = selected_list.first()
            && let Some(item) = entries.iter().find(|e| &e.path == first_path)
        {
            self.editor_page_state.screenshots_page.inline_rename =
                Some((item.path.clone(), item.stem.clone(), true));
        }
        if act_delete && all_writable {
            self.editor_page_state.screenshots_page.modal = Some(ScreenshotsModal::ConfirmDelete(
                selected_list.clone(),
                MessageBoxState::default(),
            ));
        }
        if act_upload && all_readable && !upload_busy {
            self.editor_page_state.screenshots_page.modal = Some(ScreenshotsModal::ConfirmUpload(
                selected_list,
                MessageBoxState::default(),
            ));
        }

        self.render_screenshots_modals(ui.ctx(), ui.is_enabled());
    }

    fn render_screenshots_modals(&mut self, ctx: &Context, parent_enabled: bool) {
        let Some(mut modal) = self.editor_page_state.screenshots_page.modal.take() else {
            return;
        };
        let mut keep = true;
        match &mut modal {
            ScreenshotsModal::ConfirmDelete(paths, msg_state) => {
                let text = screenshot_delete_warning(paths.len());
                let spec = MessageBoxSpec::warning(
                    "screenshots_confirm_delete",
                    "Confirm Deletion",
                    text,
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
                        for p in paths.iter() {
                            if !screenshot::writable(p) {
                                self.show_error(anyhow::anyhow!("Screenshot is no longer writable: {}", p.display()));
                                continue;
                            }
                            let res = crate::system::desktop_services::trash_or_remove(p, |path| fs::remove_file(path));
                            match res {
                                Ok(()) => {
                                    if let Some(item) = self.editor_page_state.screenshots_page.entries
                                        .iter().find(|item| &item.path == p)
                                    {
                                        self.editor_tab_caches.screenshot_thumbs.images.remove(&screenshot_thumb_key(item));
                                    }
                                    self.editor_page_state
                                        .screenshots_page
                                        .selected_paths
                                        .remove(p);
                                }
                                Err(err) => self.show_error(err.into()),
                            }
                        }
                        if let Some(dir) = self.editor_page_state.screenshots_page.folder.as_deref() {
                            self.editor_tab_caches.mark_screenshots_dirty(dir);
                        }
                        self.editor_page_state.screenshots_page.invalidate();
                        keep = false;
                    }
                    MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                        keep = false;
                    }
                }
            }
            ScreenshotsModal::ConfirmUpload(paths, msg_state) => {
                let text = if paths.len() == 1 {
                    "You are about to upload the selected screenshot to api.imgur.com.\nYou should double-check for personal information.\n\nAre you sure?".to_owned()
                } else {
                    format!(
                        "You are about to upload {} screenshots to api.imgur.com.\nYou should double-check for personal information.\n\nAre you sure?",
                        paths.len()
                    )
                };
                let spec = MessageBoxSpec::warning(
                    "screenshots_confirm_upload",
                    "Confirm Upload",
                    text,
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
                        if !paths.iter().all(|path| screenshot::readable(path)) {
                            self.show_error(anyhow::anyhow!("A selected screenshot is no longer readable."));
                            return;
                        }
                        self.editor_page_state.screenshots_upload_active = true;
                        let status = if paths.len() > 1 {
                            "Uploading screenshots..."
                        } else {
                            "Uploading screenshot..."
                        };
                        let progress = self.begin_active_progress(ctx, "Please wait...", status);
                        progress.set_abortable(true, true);
                        let worker_progress = Arc::clone(&progress);
                        let upload_paths = paths.clone();
                        let tx = self.tx.clone();
                        let repaint_ctx = ctx.clone();
                        if let Err(err) = std::thread::Builder::new()
                            .name("imgur-upload".into())
                            .spawn(move || {
                                let result = super::run_guarded(|| {
                                    imgur::upload_screenshots_with_progress(
                                        &upload_paths,
                                        Some(&worker_progress),
                                    )
                                });
                                let _ = tx.send(Event::ScreenshotsUploaded(result));
                                repaint_ctx.request_repaint();
                            })
                        {
                            self.editor_page_state.screenshots_upload_active = false;
                            self.clear_active_progress();
                            self.show_error(err.into());
                        }
                        keep = false;
                    }
                    MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                        keep = false;
                    }
                }
            }
            ScreenshotsModal::UploadResult(result, msg_state) => {
                let spec = match result {
                    Ok(url) => MessageBoxSpec::information(
                        "screenshots_upload_result",
                        "Upload finished",
                        "",
                    )
                    .with_segments([
                        MessageSegment::Text(
                            "Your screenshot has been uploaded to the following URL (copied to clipboard):\n"
                                .into(),
                        ),
                        MessageSegment::Link {
                            label: url.clone(),
                            url: url.clone(),
                        },
                    ])
                    .with_buttons([
                        MessageButton::custom("copy", "Copy URL", MessageButtonRole::Help),
                        MessageButton::ok(),
                    ])
                    .with_default("ok"),
                    Err(err) => MessageBoxSpec::critical(
                        "screenshots_upload_result",
                        "Failed to upload screenshots!",
                        err.as_str(),
                    )
                    .with_buttons([MessageButton::ok()])
                    .with_default("ok"),
                };
                match show_embedded_message_modal_with_enabled(
                    ctx,
                    &mut self.artwork,
                    &self.store.root,
                    &spec,
                    msg_state,
                    parent_enabled,
                ) {
                    MessageBoxResult::Pending => {}
                    MessageBoxResult::Triggered("copy") => {
                        if let Ok(url) = result {
                            ctx.copy_text(url.clone());
                            self.flash = "Copied Imgur link to clipboard.".into();
                        }
                    }
                    MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                        keep = false;
                    }
                }
            }
        }
        if keep {
            self.editor_page_state.screenshots_page.modal = Some(modal);
        }
    }
}

fn screenshot_delete_warning(count: usize) -> String {
    let trash_name = trash_display_name();
    if count == 1 {
        format!(
            "You are about to delete the selected screenshot.\nThis screenshot will be sent to your {trash_name} if possible - if not it will be permanently deleted!\n\nAre you sure?"
        )
    } else {
        format!(
            "You are about to delete {} screenshots.\nThese screenshots will be sent to your {trash_name} if possible - if not they will be permanently deleted!\n\nAre you sure?",
            count
        )
    }
}

fn rename_screenshot(source: &Path, destination: &Path, stem: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !matches!(stem, "." | "..")
            && !stem.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
            && !stem.chars().any(char::is_control),
        "Invalid screenshot name: {stem}"
    );
    anyhow::ensure!(!destination.try_exists()?, "A screenshot named {stem} already exists.");
    anyhow::ensure!(screenshot::writable(source), "The screenshot is no longer writable.");
    fs::rename(source, destination)?;
    Ok(())
}

type ScreenshotListing = (Vec<CachedScreenshotEntry>, Vec<usize>);

// None means every accepted file still matches, including its enumeration
// position. Comparing in this order also preserves the stable sort for ties.
fn scan_screenshots(
    folder: &Path,
    previous: Option<&CachedScreenshotsTab>,
) -> anyhow::Result<Option<ScreenshotListing>> {
    let entries = match fs::read_dir(folder) {
        Ok(dir) => dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Some(Default::default())),
        Err(err) => return Err(err.into()),
    };
    let mut items = Vec::new();
    let mut matched = 0;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if !screenshot::is_png(Path::new(&name)) {
            continue;
        }
        // Windows returns size and timestamps with directory entries. Resolve
        // reparse points through the path as before to follow their targets.
        #[cfg(windows)]
        let metadata = {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            match entry.metadata() {
                Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => Ok(meta),
                _ => fs::metadata(entry.path()),
            }
        };
        #[cfg(not(windows))]
        let metadata = fs::metadata(entry.path());
        let Ok(meta) = metadata else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let size_bytes = meta.len();
        if items.is_empty()
            && let Some(tab) = previous
            && let Some(&row) = tab.scan_order.get(matched)
        {
            let old = &tab.entries[row];
            if old.modified == modified && old.size_bytes == size_bytes
                && old.path.file_name() == Some(name.as_os_str())
            {
                matched += 1;
                continue;
            }
        }
        let path = folder.join(name);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_owned();
        items.push((matched + items.len(), CachedScreenshotEntry {
            path,
            stem,
            modified,
            size_bytes,
        }));
    }
    if let Some(tab) = previous {
        if items.is_empty() && matched == tab.entries.len() {
            return Ok(None);
        }
        // Only copy the matching prefix when a later row changed or vanished.
        items.extend(tab.scan_order[..matched].iter().enumerate()
            .map(|(i, &row)| (i, tab.entries[row].clone())));
    }
    items.sort_unstable_by(|(i, a), (j, b)| {
        b.modified.cmp(&a.modified).then_with(|| {
            a.stem
                .bytes()
                .map(|c| c.to_ascii_lowercase())
                .cmp(b.stem.bytes().map(|c| c.to_ascii_lowercase()))
        }).then_with(|| i.cmp(j))
    });
    let mut order = vec![0; items.len()];
    let rows = items.into_iter().enumerate().map(|(row, (position, item))| {
        order[position] = row;
        item
    }).collect();
    Ok(Some((rows, order)))
}

fn aspect_fit_rect(bounds: egui::Rect, w: f32, h: f32) -> egui::Rect {
    if w <= 0.0 || h <= 0.0 {
        return bounds;
    }
    let scale = (bounds.width() / w).min(bounds.height() / h);
    egui::Rect::from_center_size(bounds.center(), vec2(w * scale, h * scale))
}

fn elide_center(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars || max_chars < 6 {
        return s.to_owned();
    }
    let keep = (max_chars - 3) / 2;
    let left: String = s.chars().take(keep).collect();
    let right: String = s.chars().skip(count - keep).collect();
    format!("{left}...{right}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_warning_explains_trash_and_permanent_fallback() {
        let location = if cfg!(windows) { "Recycle Bin" } else { "Trash" };
        assert_eq!(screenshot_delete_warning(1), format!(
            "You are about to delete the selected screenshot.\nThis screenshot will be sent to your {location} if possible - if not it will be permanently deleted!\n\nAre you sure?"
        ));
        assert_eq!(screenshot_delete_warning(3), format!(
            "You are about to delete 3 screenshots.\nThese screenshots will be sent to your {location} if possible - if not they will be permanently deleted!\n\nAre you sure?"
        ));
    }

    #[test]
    fn screenshot_recheck_prunes_missing_selection_and_tracks_same_length_edits() -> anyhow::Result<()> {
        let folder = tempfile::tempdir()?;
        let keep = folder.path().join("保留.PNG");
        let removed = folder.path().join("old.png");
        fs::write(&keep, b"123")?;
        fs::write(&removed, b"456")?;
        fs::create_dir(folder.path().join("not-a-file.png"))?;
        let mut state = ScreenshotsPageState::default();
        let mut cache = EditorTabCaches::default();
        state.ensure_loaded(folder.path(), &mut cache);
        assert_eq!(state.entries.len(), 2);
        state.selected_paths.extend([keep.clone(), removed.clone()]);
        state.last_clicked = Some(removed.clone());
        state.inline_rename = Some((removed.clone(), "rename".into(), false));
        fs::remove_file(removed)?;
        fs::write(&keep, b"789")?;
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(3600);
        fs::File::options().write(true).open(&keep)?.set_modified(modified)?;
        state.last_scan = Some(Instant::now() - SCREENSHOT_RECHECK_INTERVAL);
        state.ensure_loaded(folder.path(), &mut cache);
        assert_eq!(state.entries.len(), 1);
        assert_eq!(state.entries[0].modified, modified);
        assert_eq!(state.entries[0].size_bytes, 3);
        assert_eq!(state.selected_paths, BTreeSet::from([keep]));
        assert!(state.last_clicked.is_none() && state.inline_rename.is_none());
        Ok(())
    }

    #[test]
    fn unchanged_gallery_reuses_rows_and_refreshes_a_changed_suffix() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path();
        for name in ["a.png", "B.PNG", "旅行.png", "d.png"] {
            fs::write(folder.join(name), b"png")?;
        }
        fs::write(folder.join("other.txt"), b"ignored")?;
        let mut state = ScreenshotsPageState::default();
        let mut caches = EditorTabCaches::default();
        state.ensure_loaded(folder, &mut caches);
        let first = Arc::clone(&state.entries);
        assert_eq!(first.len(), 4);
        state.last_scan = Some(Instant::now() - SCREENSHOT_RECHECK_INTERVAL);
        state.ensure_loaded(folder, &mut caches);
        assert!(Arc::ptr_eq(&first, &state.entries));

        // Use the actual enumeration order, which varies across filesystems.
        let tab = &caches.screenshots[folder];
        let tail = &first[tab.scan_order[3]].path;
        fs::write(tail, b"changed size")?;
        let (updated, order) = scan_screenshots(folder, Some(tab))?.unwrap();
        assert_eq!(updated.len(), 4);
        assert_eq!(updated[order[3]].size_bytes, 12);
        fs::remove_file(tail)?;
        let (shorter, _) = scan_screenshots(folder, Some(tab))?.unwrap();
        assert_eq!(shorter.len(), 3);
        assert!(shorter.iter().all(|item| item.path != *tail));
        fs::write(folder.join("replacement.png"), b"png")?;
        let (changed, _) = scan_screenshots(folder, Some(tab))?.unwrap();
        let (fresh, _) = scan_screenshots(folder, None)?.unwrap();
        assert!(changed.iter().map(screenshot_thumb_key).eq(fresh.iter().map(screenshot_thumb_key)));
        Ok(())
    }

    #[test]
    fn screenshot_in_place_edit_reorders_gallery_and_refreshes_thumbnail_key() -> anyhow::Result<()> {
        let folder = tempfile::tempdir()?;
        let older = folder.path().join("older.png");
        let newer = folder.path().join("newer.png");
        fs::write(&older, b"old")?;
        fs::write(&newer, b"new")?;
        let set_time = |file: &Path, offset| -> std::io::Result<()> {
            fs::OpenOptions::new().write(true).open(file)?
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(offset))
        };
        set_time(&older, 100)?;
        set_time(&newer, 200)?;
        let mut state = ScreenshotsPageState::default();
        let mut cache = EditorTabCaches::default();
        state.ensure_loaded(folder.path(), &mut cache);
        assert_eq!(state.entries[0].path, newer);
        let previous_key = screenshot_thumb_key(&state.entries[1]);
        state.selected_paths.insert(older.clone());

        fs::write(&older, b"edited screenshot")?;
        set_time(&older, 300)?;
        assert_eq!(dir_modified_stamp(folder.path()), cache.screenshots[folder.path()].dir_stamp);
        state.last_scan = Some(Instant::now() - SCREENSHOT_RECHECK_INTERVAL);
        state.ensure_loaded(folder.path(), &mut cache);
        assert_eq!(state.entries[0].path, older);
        assert!(screenshot_thumb_key(&state.entries[0]) != previous_key);
        assert_eq!(state.selected_paths, BTreeSet::from([older]));
        Ok(())
    }

    #[test]
    fn screenshot_gallery_loads_visible_thumbnails_and_bounds_retained_textures() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = crate::instances::Store::new(temp.path().to_owned())?;
        let instance = store.create("Screenshot cache", "", "1.21.1", "grass")?;
        let folder = instance.game_dir().join("screenshots");
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let entries = Arc::new((0..300).map(|i| CachedScreenshotEntry {
            path: folder.join(format!("{i}.png")),
            stem: i.to_string(),
            modified: SystemTime::UNIX_EPOCH,
            size_bytes: 0,
        }).collect::<Vec<_>>());
        launcher.editor_tab_caches.upsert_screenshots_tab(folder.clone(), CachedScreenshotsTab {
            entries: Arc::clone(&entries),
            scan_order: (0..entries.len()).collect(),
            scan_error: None,
            dir_stamp: dir_modified_stamp(&folder),
            dirty: false,
        });
        for _ in 0..4 {
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    launcher.editor_screenshots_tab(ui, &instance, 980.0, 670.0);
                });
            });
        }
        let pending = &launcher.editor_tab_caches.screenshot_thumbs.loading;
        assert_eq!(pending.len(), MAX_THUMBNAIL_WORKERS);
        assert!(pending.contains(&screenshot_thumb_key(&entries[0])));
        assert!(pending.contains(&screenshot_thumb_key(&entries[1])));

        let last = screenshot_thumb_key(entries.last().unwrap());
        launcher.receive_screenshot_thumb(&ctx, last.clone(), Ok((vec![255; 4], 1, 1)));
        assert!(!launcher.editor_tab_caches.screenshot_thumbs.images.contains_key(&last));
        for key in entries.iter().map(screenshot_thumb_key) {
            launcher.editor_tab_caches.screenshot_thumbs.loading.insert(key.clone());
            launcher.receive_screenshot_thumb(&ctx, key, Ok((vec![255; 4], 1, 1)));
        }
        let cache = &launcher.editor_tab_caches.screenshot_thumbs;
        assert!(cache.loading.is_empty());
        assert_eq!(cache.images.len(), cache.images.capacity());
        assert!(!cache.images.contains_key(&screenshot_thumb_key(&entries[0])));
        assert!(cache.images.contains_key(&last));
        Ok(())
    }

    #[test]
    fn scans_png_screenshots_sorted_newest_first_without_extension() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("notes.txt"), b"ignore")?;
        fs::write(dir.path().join("2026-01-01_10.00.00.png"), b"png1")?;
        fs::write(dir.path().join("alpha.PNG"), b"png2")?;
        let (items, _) = scan_screenshots(dir.path(), None)?.unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|i| !i.stem.ends_with(".png")));
        assert!(items.iter().any(|i| i.stem == "alpha"));
        assert!(items.iter().any(|i| i.stem == "2026-01-01_10.00.00"));
        Ok(())
    }

    #[test]
    fn screenshot_inline_rename_does_not_overlap_adjacent_tile() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let fixture = store.create("Screenshot Rename Fixture", "", "1.21.1", "grass")?;
        let shots_dir = fixture.game_dir().join("screenshots");
        fs::create_dir_all(&shots_dir)?;

        let img = image::DynamicImage::ImageRgba8(image::ImageBuffer::from_pixel(
            8,
            8,
            image::Rgba([60, 140, 220, 255]),
        ));
        img.save(shots_dir.join("alpha.png"))?;
        img.save(shots_dir.join("beta.png"))?;

        let ctx = Context::default();
        let mut launcher = crate::ui::Launcher::new_with_context(&ctx, store);
        let mut notes = crate::ui::instance_editor::NotesDraft::load(&launcher.store, &fixture);
        let mut page = crate::ui::instance_editor::EditPage::Screenshots;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1008.0, 746.0));

        let label_pos = |shapes: &[egui::epaint::ClippedShape], label: &str| {
            shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text)
                        if text.pos.x > 140.0 && text.galley.job.text.trim() == label =>
                    {
                        Some(text.pos)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing screenshot label {label}"))
        };

        let baseline = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
            });
        });
        assert_eq!(launcher.editor_page_state.screenshots_page.entries.len(), 2);
        let first = launcher.editor_page_state.screenshots_page.entries[0].clone();
        let second = launcher.editor_page_state.screenshots_page.entries[1].clone();
        let base_first = label_pos(&baseline.shapes, &first.stem);
        let base_second = label_pos(&baseline.shapes, &second.stem);
        assert!(base_second.x > base_first.x + 100.0, "Expected tiles side-by-side in one row");

        launcher.editor_page_state.screenshots_page.inline_rename =
            Some((first.path, first.stem, true));
        let renaming = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
            });
        });
        let rename_second = label_pos(&renaming.shapes, &second.stem);
        assert!(
            (rename_second.x - base_second.x).abs() < 0.5
                && (rename_second.y - base_second.y).abs() < 0.5,
            "Adjacent screenshot tile shifted during inline rename: baseline={base_second:?}, renaming={rename_second:?}"
        );
        Ok(())
    }

    #[test]
    fn detached_screenshot_rename_escape_keeps_editor_open() -> anyhow::Result<()> {
        use crate::ui::{Dialog, EditPage, NotesDraft};

        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let instance = store.create("Screenshot Escape Fixture", "", "1.21.1", "grass")?;
        let folder = instance.game_dir().join("screenshots");
        fs::create_dir_all(&folder)?;
        let path = folder.join("original.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([60, 140, 220, 255])).save(&path)?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.preferences.detach_dialogs = true;
        launcher.dialog = Some(Dialog::Edit(
            instance.clone(),
            EditPage::Screenshots,
            NotesDraft::load(&launcher.store, &instance),
        ));
        let render = |launcher: &mut Launcher, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1008.0, 746.0))),
                    events,
                    ..Default::default()
                },
                |ctx| { launcher.show_dialog_layered(ctx, true, false); },
            )
        };
        let _ = render(&mut launcher, vec![]);
        launcher.editor_page_state.screenshots_page.inline_rename =
            Some((path.clone(), "uncommitted".to_owned(), true));
        let _ = render(&mut launcher, vec![]);
        assert!(launcher.editor_page_state.screenshots_page.has_inline_rename());
        let _ = render(&mut launcher, vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(matches!(launcher.dialog, Some(Dialog::Edit(_, EditPage::Screenshots, _))));
        assert!(!launcher.editor_page_state.screenshots_page.has_inline_rename());
        assert!(path.is_file());
        assert!(!folder.join("uncommitted.png").exists());
        Ok(())
    }
}
