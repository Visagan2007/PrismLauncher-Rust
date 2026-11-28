use super::log::{
    PendingLogUpload, compute_log_levels_slice, join_log_lines, render_log_line,
    render_search_footer, step_find_cursor,
};
use super::*;

#[derive(Clone)]
struct LogFileOption {
    path: PathBuf,
    display: String,
    modified: std::time::SystemTime,
}

fn collect_instance_log_files(instance: &Instance) -> Vec<LogFileOption> {
    let game_dir = instance.game_dir();
    let mut items = Vec::new();
    for folder_rel in ["logs", "crash-reports"] {
        let dir = game_dir.join(folder_rel);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            let eligible = if folder_rel == "crash-reports" {
                lower.ends_with(".txt") || lower.ends_with(".log")
            } else {
                lower.ends_with(".log") || lower.ends_with(".log.gz") || lower.ends_with(".txt")
            };
            if !eligible {
                continue;
            }
            let display = if folder_rel == "logs" {
                name
            } else {
                format!("{folder_rel}/{name}")
            };
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            items.push(LogFileOption {
                path,
                display,
                modified,
            });
        }
    }
    items.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.display.cmp(&b.display)));
    items
}

pub(super) fn read_other_log_file(path: &Path) -> std::io::Result<(Vec<String>, bool)> {
    let is_gz = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gz"));
    if !is_gz {
        return read_log_tail(path);
    }

    use flate2::read::GzDecoder;
    use std::io::Read;

    let file = fs::File::open(path)?;
    let mut decoder = GzDecoder::new(file);
    let mut limited = (&mut decoder).take(MAX_VIEWED_LOG_BYTES + 1);
    let mut bytes = Vec::new();
    limited.read_to_end(&mut bytes)?;
    let truncated = (bytes.len() as u64) > MAX_VIEWED_LOG_BYTES;
    if truncated {
        bytes.truncate(MAX_VIEWED_LOG_BYTES as usize);
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines = text.lines().map(String::from).collect();
    Ok((lines, truncated))
}

impl Launcher {
    fn refresh_selected_other_log(&mut self, path: &Path, force_reload: bool) {
        let should_load = force_reload
            || match &self.editor_cached_other_log {
                Some(cached) => cached.path.as_path() != path,
                None => true,
            };
        if !should_load {
            return;
        }
        let stamp = file_stamp(path);
        let (lines, truncated, error) = match read_other_log_file(path) {
            Ok((lines, truncated)) => (lines, truncated, None),
            Err(error) => (Vec::new(), false, Some(error.to_string())),
        };
        self.editor_cached_other_log = Some(CachedLog {
            path: path.to_path_buf(),
            lines,
            truncated,
            error,
            stamp,
            checked: Instant::now(),
            filter: String::new(),
            matches: Vec::new(),
            matched_lines: 0,
        });
        self.editor_other_log_match_cursor = None;
    }

    pub(super) fn editor_other_logs_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        width: f32,
        height: f32,
    ) {
        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        let files = collect_instance_log_files(instance);
        let has_logs = !files.is_empty();

        if self
            .editor_selected_item
            .as_ref()
            .is_some_and(|sel| !files.iter().any(|f| &f.path == sel))
        {
            self.editor_selected_item = None;
            self.editor_selected_log_file = None;
            self.editor_cached_other_log = None;
        }
        if self.editor_selected_item.is_none()
            && let Some(first) = files.first()
        {
            self.editor_selected_item = Some(first.path.clone());
            self.editor_selected_log_file = Some(first.display.clone());
        }

        let mut force_reload = false;
        let mut delete_one_confirmed = false;
        let mut delete_all_confirmed = false;

        ui.allocate_ui_with_layout(vec2(width, 26.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.x = 6.0;
            let trailing_w = 112.0 + 6.0 + 88.0 + 6.0 + 4.0;
            let combo_w = (width - trailing_w).max(160.0);
            let selected_label = self
                .editor_selected_log_file
                .as_deref()
                .unwrap_or(if has_logs {
                    "Select a log file"
                } else {
                    "No log files found"
                });

            egui::ComboBox::from_id_salt("other_logs_combo")
                .selected_text(selected_label)
                .width(combo_w)
                .show_ui(ui, |ui| {
                    for file in &files {
                        let is_sel = self.editor_selected_item.as_ref() == Some(&file.path);
                        if ui.selectable_label(is_sel, &file.display).clicked() {
                            self.editor_selected_item = Some(file.path.clone());
                            self.editor_selected_log_file = Some(file.display.clone());
                            self.editor_other_log_match_cursor = None;
                        }
                    }
                });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui
                    .add_enabled(has_logs, egui::Button::new("Delete All").min_size(vec2(88.0, 24.0)))
                    .on_hover_text("Delete all the logs")
                    .clicked()
                {
                    self.editor_other_log_confirm_delete_all = true;
                }
                if ui
                    .add_enabled(
                        self.editor_selected_item.is_some(),
                        egui::Button::new("Delete Selected").min_size(vec2(112.0, 24.0)),
                    )
                    .on_hover_text("Delete the selected log")
                    .clicked()
                {
                    self.editor_other_log_confirm_delete_one = self.editor_selected_item.clone();
                }
            });
        });

        ui.add_space(4.0);
        // Upstream OtherLogsPage hides "Keep updating" (`trackLogCheckbox->hide()`) and has no Open Folder button.
        ui.allocate_ui_with_layout(vec2(width, 26.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.checkbox(&mut self.editor_other_log_wrap_lines, "Wrap lines");
            ui.checkbox(&mut self.editor_other_log_color_lines, "Color lines");

            let has_loaded_lines = self
                .editor_cached_other_log
                .as_ref()
                .is_some_and(|c| c.error.is_none() && !c.lines.is_empty());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui
                    .add_enabled(
                        self.editor_selected_item.is_some(),
                        egui::Button::new("Reload").min_size(vec2(70.0, 24.0)),
                    )
                    .on_hover_text("Reload the contents of the log from the disk")
                    .clicked()
                {
                    force_reload = true;
                }
                if ui
                    .add_enabled(
                        has_loaded_lines && !self.log_upload_in_flight,
                        egui::Button::new("Upload").min_size(vec2(70.0, 24.0)),
                    )
                    .on_hover_text("Upload the log to the paste service configured in preferences")
                    .clicked()
                    && let Some(cached) = &self.editor_cached_other_log
                {
                    let text = join_log_lines(cached.lines.iter().map(String::as_str));
                    let title = self
                        .editor_selected_log_file
                        .clone()
                        .unwrap_or_else(|| "Log".into());
                    self.editor_page_state.confirm_log_upload = Some(PendingLogUpload {
                        title,
                        text,
                        instance_id: instance.id.clone(),
                        is_live_log: false,
                    });
                }
                if ui
                    .add_enabled(has_loaded_lines, egui::Button::new("Copy").min_size(vec2(70.0, 24.0)))
                    .on_hover_text("Copy the whole log into the clipboard")
                    .clicked()
                    && let Some(cached) = &self.editor_cached_other_log
                {
                    let text = join_log_lines(cached.lines.iter().map(String::as_str));
                    ui.ctx().copy_text(text);
                    self.flash = "Log copied to clipboard.".into();
                }
            });
        });

        if let Some(path) = self.editor_selected_item.clone() {
            self.refresh_selected_other_log(&path, force_reload);
        } else {
            self.editor_cached_other_log = None;
        }

        ui.add_space(6.0);
        let log_h = (height - 26.0 - 4.0 - 26.0 - 6.0 - 6.0 - 26.0).max(80.0);
        let mut tracked_scroll = None;
        let mut match_count = 0;

        let search_query = self.editor_other_log_search.clone();
        let search_lower = search_query.to_ascii_lowercase();
        if let Some(cached) = &mut self.editor_cached_other_log
            && cached.error.is_none()
        {
            cached.update_matches(&search_lower);
            if !search_lower.is_empty() {
                match_count = cached.matches.len();
            }
        }
        let active_match_line = self.editor_other_log_match_cursor.and_then(|c| {
            self.editor_cached_other_log
                .as_ref()
                .and_then(|cached| cached.matches.get(c).copied())
        });

        let color_lines = self.editor_other_log_color_lines;
        let wrap_lines = self.editor_other_log_wrap_lines;
        let scroll_to_match = self.editor_other_log_scroll_to_match;
        self.editor_other_log_scroll_to_match = false;
        let scroll_to_bottom_once = self.editor_other_log_scroll_to_bottom;
        self.editor_other_log_scroll_to_bottom = false;

        let levels = if color_lines {
            self.editor_cached_other_log
                .as_ref()
                .filter(|c| c.error.is_none())
                .map(|c| compute_log_levels_slice(&c.lines))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let cached_has_lines = self
            .editor_cached_other_log
            .as_ref()
            .is_some_and(|c| c.error.is_none() && !c.lines.is_empty());

        egui::Frame::new()
            .fill(base_bg)
            .stroke(border)
            .corner_radius(0.0)
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(width - 14.0);
                ui.set_min_height(log_h - 14.0);
                ui.set_max_height(log_h - 14.0);
                match &self.editor_cached_other_log {
                    None => {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new(if has_logs {
                                    "Select a log file above to view its contents."
                                } else {
                                    "No log files found."
                                })
                                .color(ui.visuals().weak_text_color()),
                            );
                        });
                    }
                    Some(cached) if cached.error.is_some() => {
                        let msg = cached.error.as_deref().unwrap_or_default();
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            format!("Could not read the selected log file: {msg}"),
                        );
                    }
                    Some(cached) => {
                        let notice_h = if cached.truncated { 20.0 } else { 0.0 };
                        if cached.truncated {
                            ui.label(
                                RichText::new("Only the last 12 MiB of this file is shown.")
                                    .small()
                                    .weak(),
                            );
                        }
                        let inner_h = (log_h - 14.0 - notice_h).max(40.0);
                        let row_h = ui.text_style_height(&egui::TextStyle::Monospace).max(16.0);
                        let mut scroll_area = egui::ScrollArea::both()
                            .id_salt(("other_log_view_scroll", &cached.path))
                            .auto_shrink([false, false])
                            .max_height(inner_h);
                        if scroll_to_match && let Some(target_row) = active_match_line {
                            let target_y = (target_row as f32 * row_h - inner_h * 0.35).max(0.0);
                            scroll_area = scroll_area.vertical_scroll_offset(target_y);
                        } else if scroll_to_bottom_once {
                            let total_h = cached.lines.len() as f32 * row_h;
                            scroll_area =
                                scroll_area.vertical_scroll_offset((total_h - inner_h).max(0.0));
                        }
                        let out = scroll_area.show_rows(ui, row_h, cached.lines.len(), |ui, range| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            for idx in range {
                                let Some(line) = cached.lines.get(idx) else {
                                    continue;
                                };
                                let lvl = levels
                                    .get(idx)
                                    .copied()
                                    .unwrap_or(minecraft::LogLevel::Unknown);
                                render_log_line(
                                    ui,
                                    line,
                                    lvl,
                                    color_lines,
                                    wrap_lines,
                                    &search_query,
                                    active_match_line == Some(idx),
                                );
                            }
                        });
                        tracked_scroll = Some((out.id, out.state, out.content_size, out.inner_rect));
                    }
                }
            });

        ui.add_space(6.0);
        let (find_fwd, find_back, scroll_bottom) = render_search_footer(
            ui,
            width,
            "other_logs",
            &mut self.editor_other_log_search,
            &mut self.editor_other_log_focus_search,
            cached_has_lines,
            match_count,
        );
        if find_fwd || find_back {
            if step_find_cursor(&mut self.editor_other_log_match_cursor, match_count, find_back)
                .is_some()
            {
                self.editor_other_log_scroll_to_match = true;
            }
        }
        if scroll_bottom {
            self.editor_other_log_match_cursor = None;
            if let Some((id, mut state, content_size, inner_rect)) = tracked_scroll {
                state.offset.y = (content_size.y - inner_rect.height()).max(0.0);
                state.store(ui.ctx(), id);
            }
            self.editor_other_log_scroll_to_bottom = true;
        }

        if let Some(target) = self.editor_other_log_confirm_delete_one.clone() {
            let name = target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let modal = egui::Modal::new(Id::new("confirm_delete_one_log")).show(ui.ctx(), |ui| {
                ui.set_width(360.0);
                ui.heading("Confirm Deletion");
                ui.separator();
                ui.label(format!(
                    "You are about to delete \"{name}\".\nThis may be permanent and it will be gone forever.\n\nAre you sure?"
                ));
                let decision = widgets::dialog_buttons(ui, |ui| {
                    let yes = ui.button("Yes").clicked();
                    let no = ui.button("No").clicked();
                    (yes, no)
                });
                decision
            });
            if modal.inner.0 {
                delete_one_confirmed = true;
                self.editor_other_log_confirm_delete_one = None;
            } else if modal.inner.1 || widgets::dialog_escape(ui.ctx(), &modal) {
                self.editor_other_log_confirm_delete_one = None;
            }
        }

        if self.editor_other_log_confirm_delete_all {
            let modal = egui::Modal::new(Id::new("confirm_delete_all_logs")).show(ui.ctx(), |ui| {
                ui.set_width(380.0);
                ui.heading("Confirm Cleanup");
                ui.separator();
                ui.label("Are you sure you want to delete all log files?");
                let decision = widgets::dialog_buttons(ui, |ui| {
                    let yes = ui.button("Yes").clicked();
                    let no = ui.button("No").clicked();
                    (yes, no)
                });
                decision
            });
            if modal.inner.0 {
                delete_all_confirmed = true;
                self.editor_other_log_confirm_delete_all = false;
            } else if modal.inner.1 || widgets::dialog_escape(ui.ctx(), &modal) {
                self.editor_other_log_confirm_delete_all = false;
            }
        }

        if delete_one_confirmed && let Some(path) = self.editor_selected_item.take() {
            let res = trash::delete(&path).or_else(|_| fs::remove_file(&path).map_err(anyhow::Error::from));
            if let Err(error) = res {
                self.editor_selected_item = Some(path);
                self.show_error(error.context("Deleting selected log file"));
            } else {
                self.editor_selected_log_file = None;
                self.editor_cached_other_log = None;
                self.io_cache.invalidate();
            }
        }

        if delete_all_confirmed {
            let mut failures = Vec::new();
            for entry in &files {
                let res = trash::delete(&entry.path)
                    .or_else(|_| fs::remove_file(&entry.path).map_err(anyhow::Error::from));
                if let Err(error) = res {
                    failures.push(format!("{}: {error}", entry.display));
                }
            }
            self.editor_selected_item = None;
            self.editor_selected_log_file = None;
            self.editor_cached_other_log = None;
            self.io_cache.invalidate();
            if !failures.is_empty() {
                self.show_error(anyhow::anyhow!(
                    "Some files could not be removed:\n{}",
                    failures.join("\n")
                ));
            }
        }
    }
}
