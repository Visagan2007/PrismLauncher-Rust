use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use eframe::egui::{self, Align, Color32, Context, Id, Layout, Margin, Sense, Ui, pos2, vec2};

use super::screenshot;
use super::widgets;
use super::{Event, IO_CACHE_TTL, Launcher};
use crate::instances::Instance;
use crate::services::imgur;

#[derive(Clone)]
struct ScreenshotItem {
    path: PathBuf,
    stem: String,
    modified: SystemTime,
}

enum ThumbState {
    Loading,
    Ready(egui::TextureHandle),
    Failed,
}

enum ScreenshotsModal {
    ConfirmDelete(Vec<PathBuf>),
    ConfirmUpload(Vec<PathBuf>),
    UploadResult(std::result::Result<String, String>),
}

#[derive(Default)]
pub(in crate::ui) struct ScreenshotsPageState {
    folder: Option<PathBuf>,
    last_scan: Option<Instant>,
    entries: Vec<ScreenshotItem>,
    scan_error: Option<String>,
    selected_paths: BTreeSet<PathBuf>,
    last_clicked: Option<PathBuf>,
    thumbnails: HashMap<PathBuf, ThumbState>,
    inline_rename: Option<(PathBuf, String, bool)>,
    modal: Option<ScreenshotsModal>,
}

impl ScreenshotsPageState {
    pub(in crate::ui) fn invalidate(&mut self) {
        self.last_scan = None;
    }

    pub(in crate::ui) fn on_thumb_ready(
        &mut self,
        ctx: &Context,
        path: PathBuf,
        rgba: std::result::Result<(Vec<u8>, u32, u32), String>,
    ) {
        match rgba {
            Ok((pixels, w, h)) if w > 0 && h > 0 => {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [w as usize, h as usize],
                    &pixels,
                );
                let tex = ctx.load_texture(
                    format!("shot_thumb:{}", path.display()),
                    image,
                    egui::TextureOptions::LINEAR,
                );
                self.thumbnails.insert(path, ThumbState::Ready(tex));
            }
            _ => {
                self.thumbnails.insert(path, ThumbState::Failed);
            }
        }
    }

    pub(in crate::ui) fn on_upload_finished(
        &mut self,
        ctx: &Context,
        result: anyhow::Result<String>,
    ) {
        match result {
            Ok(url) => {
                ctx.copy_text(url.clone());
                self.modal = Some(ScreenshotsModal::UploadResult(Ok(url)));
            }
            Err(err) => {
                self.modal = Some(ScreenshotsModal::UploadResult(Err(format!("{err:#}"))));
            }
        }
    }

    fn ensure_loaded(&mut self, folder: &Path) {
        let valid = self.folder.as_deref() == Some(folder)
            && self.last_scan.is_some_and(|at| at.elapsed() < IO_CACHE_TTL);
        if valid {
            return;
        }
        let changed_folder = self.folder.as_deref() != Some(folder);
        if changed_folder {
            self.thumbnails.clear();
            self.inline_rename = None;
        }
        self.folder = Some(folder.to_path_buf());
        self.last_scan = Some(Instant::now());

        match scan_screenshots(folder) {
            Ok(items) => {
                let existing: HashSet<PathBuf> = items.iter().map(|i| i.path.clone()).collect();
                self.thumbnails.retain(|p, _| existing.contains(p));
                self.selected_paths.retain(|p| existing.contains(p));
                if let Some(last) = &self.last_clicked
                    && !existing.contains(last)
                {
                    self.last_clicked = None;
                }
                self.entries = items;
                self.scan_error = None;
            }
            Err(err) => {
                self.entries.clear();
                self.scan_error = Some(format!("{err:#}"));
            }
        }
    }
}

impl Launcher {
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

        ui.ctx().request_repaint_after(IO_CACHE_TTL);
        self.editor_page_state.screenshots_page.ensure_loaded(&shots_path);

        // Enqueue thumbnail decoding for visible PNGs not yet loaded
        let to_load: Vec<PathBuf> = self
            .editor_page_state
            .screenshots_page
            .entries
            .iter()
            .filter(|item| {
                screenshot::is_png(&item.path)
                    && !self
                        .editor_page_state
                        .screenshots_page
                        .thumbnails
                        .contains_key(&item.path)
            })
            .take(8)
            .map(|item| item.path.clone())
            .collect();
        for path in to_load {
            self.editor_page_state
                .screenshots_page
                .thumbnails
                .insert(path.clone(), ThumbState::Loading);
            let tx = self.tx.clone();
            let repaint_ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let res = screenshot::decode_thumbnail_rgba(&path, 256)
                    .map_err(|err| format!("{err:#}"));
                let _ = tx.send(Event::ScreenshotThumbReady { path, rgba: res });
                repaint_ctx.request_repaint();
            });
        }

        let entries: Vec<ScreenshotItem> = self.editor_page_state.screenshots_page.entries.clone();
        let selected_list: Vec<PathBuf> = entries
            .iter()
            .filter(|item| {
                self.editor_page_state
                    .screenshots_page
                    .selected_paths
                    .contains(&item.path)
            })
            .map(|item| item.path.clone())
            .collect();
        let has_sel = !selected_list.is_empty();
        let single_png = (selected_list.len() == 1 && screenshot::is_png(&selected_list[0]))
            .then(|| selected_list[0].clone());
        let upload_busy = self.editor_page_state.screenshots_upload_active;

        let mut act_upload = false;
        let mut act_copy_image = false;
        let mut act_copy_files = false;
        let mut act_delete = false;
        let mut act_rename = false;
        let mut double_clicked_path: Option<PathBuf> = None;
        let mut clicked_cell: Option<(usize, PathBuf)> = None;
        let mut clear_selection = false;
        let mut commit_rename: Option<(PathBuf, String)> = None;
        let mut cancel_rename = false;

        // Keyboard shortcuts when neither modal nor inline rename owns keyboard focus
        let renaming = self.editor_page_state.screenshots_page.inline_rename.is_some();
        if !renaming
            && self.editor_page_state.screenshots_page.modal.is_none()
            && !ui.ctx().wants_keyboard_input()
        {
            if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
                && has_sel
            {
                act_delete = true;
            } else if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2))
                && has_sel
            {
                act_rename = true;
            } else if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::C))
                && has_sel
            {
                act_copy_files = true;
            }
        }

        let widebar_w = 142.0_f32;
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
                                            egui::RichText::new("No screenshots found.")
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
                            for row in 0..rows {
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

                                        if is_sel {
                                            ui.painter().rect_filled(cell_rect, 3.0, hi_bg);
                                        } else if cell_resp.hovered() {
                                            ui.painter().rect_filled(
                                                cell_rect,
                                                3.0,
                                                ui.visuals().widgets.hovered.bg_fill,
                                            );
                                        }

                                        if cell_resp.double_clicked() && !is_renaming {
                                            double_clicked_path = Some(item.path.clone());
                                        } else if cell_resp.clicked() && !is_renaming {
                                            clicked_cell = Some((idx, item.path.clone()));
                                        } else if cell_resp.secondary_clicked() && !is_sel {
                                            clicked_cell = Some((idx, item.path.clone()));
                                        }

                                        // 128x128 centered thumbnail slot
                                        let thumb_box = egui::Rect::from_center_size(
                                            pos2(cell_rect.center().x, cell_rect.top() + 70.0),
                                            vec2(128.0, 128.0),
                                        );
                                        let ready_tex = match self
                                            .editor_page_state
                                            .screenshots_page
                                            .thumbnails
                                            .get(&item.path)
                                        {
                                            Some(ThumbState::Ready(t)) => Some(t),
                                            _ => None,
                                        };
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
                                                let edit = ui.put(
                                                    label_rect,
                                                    egui::TextEdit::singleline(buf)
                                                        .horizontal_align(Align::Center),
                                                );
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
                                            if menu_ui
                                                .add_enabled(
                                                    has_sel && !upload_busy,
                                                    egui::Button::new("Upload"),
                                                )
                                                .clicked()
                                            {
                                                act_upload = true;
                                                menu_ui.close_menu();
                                            }
                                            if selected_list.len() == 1
                                                && menu_ui
                                                    .add_enabled(
                                                        single_png.is_some(),
                                                        egui::Button::new("Copy Image"),
                                                    )
                                                    .clicked()
                                            {
                                                act_copy_image = true;
                                                menu_ui.close_menu();
                                            }
                                            if menu_ui
                                                .add_enabled(
                                                    has_sel,
                                                    egui::Button::new("Copy File(s)"),
                                                )
                                                .clicked()
                                            {
                                                act_copy_files = true;
                                                menu_ui.close_menu();
                                            }
                                            menu_ui.separator();
                                            if menu_ui
                                                .add_enabled(has_sel, egui::Button::new("Delete"))
                                                .clicked()
                                            {
                                                act_delete = true;
                                                menu_ui.close_menu();
                                            }
                                            if menu_ui
                                                .add_enabled(has_sel, egui::Button::new("Rename"))
                                                .clicked()
                                            {
                                                act_rename = true;
                                                menu_ui.close_menu();
                                            }
                                        });
                                    }
                                });
                                ui.add_space(gap);
                            }

                            let rem_h = ui.available_height();
                            if rem_h > 0.0 {
                                let (_, bg_resp) =
                                    ui.allocate_exact_size(vec2(usable_w, rem_h), Sense::click());
                                if bg_resp.clicked() {
                                    clear_selection = true;
                                }
                            }
                        });
                });

            widgets::vertical_separator(ui, height);

            widgets::widebar_split_panel(
                ui,
                "screenshots_widebar_scroll",
                widebar_w,
                height,
                1,
                |ui, w| {
                    if widgets::widebar_button(ui, w, "Upload", has_sel && !upload_busy)
                        .on_hover_text("Upload the selected screenshot(s) to Imgur.")
                        .clicked()
                    {
                        act_upload = true;
                    }
                    if widgets::widebar_button(ui, w, "Copy Image", single_png.is_some())
                        .on_hover_text("Copy the selected screenshot image to the clipboard.")
                        .clicked()
                    {
                        act_copy_image = true;
                    }
                    if widgets::widebar_button(ui, w, "Copy File(s)", has_sel)
                        .on_hover_text("Copy the selected file path(s) to the clipboard.")
                        .clicked()
                    {
                        act_copy_files = true;
                    }
                    if widgets::widebar_button(ui, w, "Delete", has_sel)
                        .on_hover_text("Delete the selected screenshot(s).")
                        .clicked()
                    {
                        act_delete = true;
                    }
                    if widgets::widebar_button(ui, w, "Rename", has_sel)
                        .on_hover_text("Rename the selected screenshot.")
                        .clicked()
                    {
                        act_rename = true;
                    }
                },
                |ui, w| {
                    if widgets::widebar_button(ui, w, "View Folder", true).clicked() {
                        if let Err(err) = fs::create_dir_all(&shots_path) {
                            self.show_error(err.into());
                        } else {
                            self.open(&shots_path);
                        }
                    }
                },
            );
        });

        // Apply click / inline rename / actions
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
                    match fs::rename(&path, &dest) {
                        Ok(()) => {
                            let state = &mut self.editor_page_state.screenshots_page;
                            if state.selected_paths.remove(&path) {
                                state.selected_paths.insert(dest.clone());
                            }
                            if state.last_clicked.as_ref() == Some(&path) {
                                state.last_clicked = Some(dest.clone());
                            }
                            state.thumbnails.remove(&path);
                            state.invalidate();
                        }
                        Err(err) => self.show_error(anyhow::Error::from(err).context("Rename screenshot")),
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
        if act_copy_files && !selected_list.is_empty() {
            let joined = selected_list
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("\n");
            ui.ctx().copy_text(joined);
            self.flash = "File path(s) copied to clipboard.".into();
        }
        if act_rename
            && let Some(first_path) = selected_list.first()
            && let Some(item) = entries.iter().find(|e| &e.path == first_path)
        {
            self.editor_page_state.screenshots_page.inline_rename =
                Some((item.path.clone(), item.stem.clone(), true));
        }
        if act_delete && !selected_list.is_empty() {
            self.editor_page_state.screenshots_page.modal =
                Some(ScreenshotsModal::ConfirmDelete(selected_list.clone()));
        }
        if act_upload && !selected_list.is_empty() && !upload_busy {
            self.editor_page_state.screenshots_page.modal =
                Some(ScreenshotsModal::ConfirmUpload(selected_list));
        }

        self.render_screenshots_modals(ui.ctx());
    }

    fn render_screenshots_modals(&mut self, ctx: &Context) {
        let Some(modal) = self.editor_page_state.screenshots_page.modal.take() else {
            return;
        };
        let mut keep = true;
        match &modal {
            ScreenshotsModal::ConfirmDelete(paths) => {
                let text = if paths.len() == 1 {
                    "You are about to delete the selected screenshot.\nThis screenshot will be sent to your Trash if possible - if not it will be permanently deleted!\n\nAre you sure?".to_owned()
                } else {
                    format!(
                        "You are about to delete {} screenshots.\nThese screenshots will be sent to your Trash if possible - if not they will be permanently deleted!\n\nAre you sure?",
                        paths.len()
                    )
                };
                let resp = egui::Modal::new(Id::new("screenshots_confirm_delete")).show(ctx, |ui| {
                    ui.set_width(410.0);
                    ui.heading("Confirm Deletion");
                    ui.separator();
                    ui.label(text);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Yes").clicked() {
                            for p in paths {
                                let res = trash::delete(p).or_else(|_| fs::remove_file(p));
                                match res {
                                    Ok(()) => {
                                        self.editor_page_state
                                            .screenshots_page
                                            .thumbnails
                                            .remove(p);
                                        self.editor_page_state
                                            .screenshots_page
                                            .selected_paths
                                            .remove(p);
                                    }
                                    Err(err) => self.show_error(err.into()),
                                }
                            }
                            self.editor_page_state.screenshots_page.invalidate();
                            keep = false;
                        }
                        if ui.button("No").clicked() {
                            keep = false;
                        }
                    });
                });
                if widgets::dialog_escape(ctx, &resp) {
                    keep = false;
                }
            }
            ScreenshotsModal::ConfirmUpload(paths) => {
                let text = if paths.len() == 1 {
                    "You are about to upload the selected screenshot to api.imgur.com.\nYou should double-check for personal information.\n\nAre you sure?".to_owned()
                } else {
                    format!(
                        "You are about to upload {} screenshots to api.imgur.com.\nYou should double-check for personal information.\n\nAre you sure?",
                        paths.len()
                    )
                };
                let resp = egui::Modal::new(Id::new("screenshots_confirm_upload")).show(ctx, |ui| {
                    ui.set_width(410.0);
                    ui.heading("Confirm Upload");
                    ui.separator();
                    ui.label(text);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Yes").clicked() {
                            self.editor_page_state.screenshots_upload_active = true;
                            let upload_paths = paths.clone();
                            let tx = self.tx.clone();
                            let repaint_ctx = ctx.clone();
                            std::thread::spawn(move || {
                                let result = imgur::upload_screenshots(&upload_paths);
                                let _ = tx.send(Event::ScreenshotsUploaded(result));
                                repaint_ctx.request_repaint();
                            });
                            keep = false;
                        }
                        if ui.button("No").clicked() {
                            keep = false;
                        }
                    });
                });
                if widgets::dialog_escape(ctx, &resp) {
                    keep = false;
                }
            }
            ScreenshotsModal::UploadResult(result) => {
                let resp = egui::Modal::new(Id::new("screenshots_upload_result")).show(ctx, |ui| {
                    ui.set_width(420.0);
                    ui.heading("Upload finished");
                    ui.separator();
                    match result {
                        Ok(url) => {
                            ui.label("Your screenshot has been uploaded to the following URL (copied to clipboard):");
                            ui.add_space(4.0);
                            let _ = ui.hyperlink(url.as_str());
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                if ui.button("Copy URL").clicked() {
                                    ctx.copy_text(url.clone());
                                    self.flash = "Copied Imgur link to clipboard.".into();
                                }
                                if ui.button("OK").clicked() {
                                    keep = false;
                                }
                            });
                        }
                        Err(err) => {
                            ui.label("Upload failed:");
                            ui.colored_label(ui.visuals().error_fg_color, err.as_str());
                            ui.add_space(10.0);
                            if ui.button("OK").clicked() {
                                keep = false;
                            }
                        }
                    }
                });
                if widgets::dialog_escape(ctx, &resp) {
                    keep = false;
                }
            }
        }
        if keep {
            self.editor_page_state.screenshots_page.modal = Some(modal);
        }
    }
}

fn scan_screenshots(folder: &Path) -> anyhow::Result<Vec<ScreenshotItem>> {
    let entries = match fs::read_dir(folder) {
        Ok(dir) => dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let mut items = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if !screenshot::is_png(&path) {
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_owned();
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        items.push(ScreenshotItem {
            path,
            stem,
            modified,
        });
    }
    items.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.stem.to_ascii_lowercase().cmp(&b.stem.to_ascii_lowercase()))
    });
    Ok(items)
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
    fn scans_png_screenshots_sorted_newest_first_without_extension() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("notes.txt"), b"ignore")?;
        fs::write(dir.path().join("2026-01-01_10.00.00.png"), b"png1")?;
        fs::write(dir.path().join("alpha.PNG"), b"png2")?;
        let items = scan_screenshots(dir.path())?;
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|i| !i.stem.ends_with(".png")));
        assert!(items.iter().any(|i| i.stem == "alpha"));
        assert!(items.iter().any(|i| i.stem == "2026-01-01_10.00.00"));
        Ok(())
    }
}
