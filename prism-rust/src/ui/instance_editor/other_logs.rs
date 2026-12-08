use super::log::{
    LogLines, LogUploadStage, LogViewLayout, LogViewOptions, PendingLogUpload, join_log_lines,
    render_search_footer,
};
use super::state::{CachedLogFileEntry, CachedOtherLogsEntry, EditorTabCaches};
use super::*;
use std::sync::Arc;

fn dir_stamp_parts(dir: &Path) -> (u64, u32) {
    fs::metadata(dir)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()))
}

fn collect_instance_log_files_cached(
    instance: &Instance,
    caches: &mut EditorTabCaches,
) -> Arc<Vec<CachedLogFileEntry>> {
    let Ok(game_dir) = instance.checked_game_dir() else {
        return Arc::default();
    };
    let dir_stamps = [
        dir_stamp_parts(&game_dir.join("crash-reports")),
        dir_stamp_parts(&game_dir.join("logs")),
        dir_stamp_parts(&game_dir),
    ];
    let cache = caches.instance_tabs(&instance.path);
    if let Some(cached) = &cache.other_logs
        && !cached.dirty
        && cached.dir_stamps == dir_stamps
    {
        return Arc::clone(&cached.files);
    }

    let mut items = Vec::new();
    for folder_rel in ["crash-reports", "logs", ""] {
        let mut folder_items = Vec::new();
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
            if !(lower.ends_with(".log") || lower.ends_with(".log.gz")
                || (!folder_rel.is_empty() && lower.ends_with(".txt")))
            {
                continue;
            }
            let display = if folder_rel.is_empty() {
                name
            } else {
                format!("{folder_rel}/{name}")
            };
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            folder_items.push(CachedLogFileEntry {
                path,
                display,
                modified,
            });
        }
        folder_items.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.display.cmp(&b.display)));
        items.extend(folder_items);
    }
    let files = Arc::new(items);
    cache.other_logs = Some(CachedOtherLogsEntry {
        dir_stamps,
        files: Arc::clone(&files),
        dirty: false,
    });
    files
}

pub(super) fn read_other_log_file(path: &Path) -> std::io::Result<(Vec<String>, bool)> {
    let is_gz = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gz"));
    use std::io::Read;

    let file = fs::File::open(path)?;
    if file.metadata()?.len() > MAX_VIEWED_LOG_BYTES {
        return Ok((Vec::new(), true));
    }
    let mut bytes = Vec::new();
    if is_gz {
        flate2::read::MultiGzDecoder::new(std::io::BufReader::new(file))
            .take(MAX_VIEWED_LOG_BYTES + 1)
            .read_to_end(&mut bytes)?;
    } else {
        file.take(MAX_VIEWED_LOG_BYTES + 1).read_to_end(&mut bytes)?;
    }
    if bytes.len() as u64 > MAX_VIEWED_LOG_BYTES {
        return Ok((Vec::new(), true));
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines = text.lines().filter(|line| !line.is_empty()).map(String::from).collect();
    Ok((lines, false))
}

impl Launcher {
    fn refresh_selected_other_log(&mut self, path: &Path, force_reload: bool) {
        let limits = (
            console_line_limit(self.preferences.console_max_lines),
            self.preferences.console_overflow_stop,
        );
        let should_load = force_reload
            || match &self.editor_cached_other_log {
                Some(cached) => cached.path.as_path() != path || cached.limits != limits,
                None => true,
            };
        if !should_load {
            return;
        }
        let (lines, truncated, error) = match read_other_log_file(path) {
            Ok((mut lines, truncated)) => {
                let (limit, stop) = limits;
                if lines.len() > limit {
                    if stop {
                        lines.truncate(limit - 1);
                        lines.push(format!("[FATAL] Cannot display the rest of this log. It exceeds {limit} lines."));
                    } else {
                        lines.drain(..lines.len() - limit);
                    }
                }
                (lines, truncated, None)
            }
            Err(error) => (Vec::new(), false, Some(error.to_string())),
        };
        self.editor_cached_other_log = Some(CachedLog {
            path: path.to_path_buf(),
            lines,
            truncated,
            limits,
            error,
        });
        self.editor_other_log_scroll_to_bottom = true;
        self.editor_page_state.other_log_layout = LogViewLayout::default();
    }

    pub(super) fn editor_other_logs_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        width: f32,
        height: f32,
    ) {
        let page_top = ui.cursor().top();
        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        let files = collect_instance_log_files_cached(instance, &mut self.editor_tab_caches);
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
        let mut delete_one_confirmed = None;
        let mut delete_all_confirmed = None;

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
                    for file in files.iter() {
                        let is_sel = self.editor_selected_item.as_ref() == Some(&file.path);
                        if ui.selectable_label(is_sel, &file.display).clicked() {
                            self.editor_selected_item = Some(file.path.clone());
                            self.editor_selected_log_file = Some(file.display.clone());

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
                    self.editor_other_log_confirm_delete_all = Some((
                        files.iter().map(|file| (file.path.clone(), file.display.clone())).collect(),
                        MessageBoxState::default(),
                    ));
                }
                if ui
                    .add_enabled(
                        self.editor_selected_item.is_some(),
                        egui::Button::new("Delete Selected").min_size(vec2(112.0, 24.0)),
                    )
                    .on_hover_text("Delete the selected log")
                    .clicked()
                    && let Some(path) = self.editor_selected_item.clone()
                {
                    self.editor_other_log_confirm_delete_one = Some((path, MessageBoxState::default()));
                }
            });
        });

        if let Some(path) = self.editor_selected_item.clone() {
            self.refresh_selected_other_log(&path, false);
        } else {
            self.editor_cached_other_log = None;
        }

        ui.add_space(4.0);
        // Upstream OtherLogsPage hides "Keep updating" (`trackLogCheckbox->hide()`) and has no Open Folder button.
        let (_, _, cb_fill) = self.editor_accent_colors(ui.visuals());
        ui.allocate_ui_with_layout(vec2(width, 26.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.x = 12.0;
            widgets::prism_checkbox_with_accent(
                ui,
                &mut self.editor_other_log_wrap_lines,
                "Wrap lines",
                cb_fill,
            );
            widgets::prism_checkbox_with_accent(
                ui,
                &mut self.editor_other_log_color_lines,
                "Color lines",
                cb_fill,
            );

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
                        stage: LogUploadStage::ConfirmUpload,
                        msg_state: MessageBoxState::default(),
                    });
                }
                if ui
                    .add_enabled(has_loaded_lines, egui::Button::new("Copy").min_size(vec2(70.0, 24.0)))
                    .on_hover_text("Copy the whole log into the clipboard")
                    .clicked()
                    && let Some(cached) = &self.editor_cached_other_log
                {
                    let text = join_log_lines(cached.lines.iter().map(String::as_str));
                    ui.ctx().copy_text(crate::services::mclogs::anonymize_log(&text));
                    self.flash = "Log copied to clipboard.".into();
                }
            });
        });

        if force_reload && let Some(path) = self.editor_selected_item.clone() {
            self.refresh_selected_other_log(&path, true);
        }

        ui.add_space(6.0);
        let log_h = super::log::compute_log_frame_height(ui, page_top, height);
        let lines = LogLines {
            first: self.editor_cached_other_log.as_ref().map_or(&[], |cached| cached.lines.as_slice()),
            second: &[],
        };
        let log_view = &mut self.editor_page_state.other_log_layout;
        log_view.search.update(lines, 0, &self.editor_other_log_search);
        let match_count = log_view.search.count();
        let active_match = log_view.search.active().cloned();

        let color_lines = self.editor_other_log_color_lines;
        let wrap_lines = self.editor_other_log_wrap_lines;
        let scroll_to_match = self.editor_other_log_scroll_to_match;
        self.editor_other_log_scroll_to_match = false;
        let scroll_to_bottom_once = self.editor_other_log_scroll_to_bottom;
        self.editor_other_log_scroll_to_bottom = false;

        let cached_has_lines = self
            .editor_cached_other_log
            .as_ref()
            .is_some_and(|c| c.error.is_none() && !c.lines.is_empty());

        super::log::render_log_view_frame(ui, width, log_h, base_bg, border, |ui, inner_h| {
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
                        format!("Unable to open {} for reading: {msg}", cached.path.display()),
                    );
                }
                Some(cached) => {
                    if cached.truncated {
                        ui.label(format!(
                            "The file ({}) is too big. You may want to open it in a viewer optimized for large files.",
                            cached.path.display(),
                        ));
                        return;
                    }
                    log_view.show(
                        ui,
                        ("other_log_view_scroll", &cached.path),
                        lines,
                        0,
                        LogViewOptions {
                            font: &crate::ui::appearance_preview::console_font_id(ui, &self.preferences.console_font, self.preferences.console_font_size as f32),
                            height: inner_h,
                            wrap: wrap_lines,
                            color: color_lines,
                            follow: false,
                            bottom: scroll_to_bottom_once,
                            active_match: active_match.as_ref(),
                            jump_to_match: scroll_to_match,
                        },
                    );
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
            log_view.search.update(lines, 0, &self.editor_other_log_search);
            if log_view.search.find(lines, find_back) {
                self.editor_other_log_scroll_to_match = true;
                ui.ctx().request_repaint();
            }
        }
        if scroll_bottom {
            log_view.search.reset_cursor();
            self.editor_other_log_scroll_to_bottom = true;
            ui.ctx().request_repaint();
        }

        if let Some((target, mut msg_state)) = self.editor_other_log_confirm_delete_one.take() {
            let name = files.iter().find(|file| file.path == target)
                .map_or_else(|| target.display().to_string(), |file| file.display.clone());
            let body = format!(
                "You are about to delete \"{name}\".\nThis log will be sent to your {} if possible - if not it will be permanently gone!\n\nAre you sure?",
                trash_display_name()
            );
            let spec = MessageBoxSpec::question("confirm_delete_one_log", "Confirm Deletion", body)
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
                    self.editor_other_log_confirm_delete_one = Some((target, msg_state));
                }
                MessageBoxResult::Triggered("yes") => {
                    delete_one_confirmed = Some(target);
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        if let Some((targets, mut msg_state)) = self.editor_other_log_confirm_delete_all.take() {
            let list = targets
                .iter()
                .map(|(_, display)| display.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let mut spec = if targets.len() > 5 {
                MessageBoxSpec::question(
                    "confirm_delete_all_logs",
                    "Confirm Cleanup",
                    "Are you sure you want to delete all log files?",
                )
                .with_details(list)
            } else {
                MessageBoxSpec::question(
                    "confirm_delete_all_logs",
                    "Confirm Cleanup",
                    format!("Are you sure you want to delete all these files?\n{list}"),
                )
            };
            spec = spec
                .with_buttons([MessageButton::ok(), MessageButton::cancel()])
                .with_default("ok");
            match show_embedded_message_modal_with_enabled(
                ui.ctx(),
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut msg_state,
                ui.is_enabled(),
            ) {
                MessageBoxResult::Pending => {
                    self.editor_other_log_confirm_delete_all = Some((targets, msg_state));
                }
                MessageBoxResult::Triggered("ok") => {
                    delete_all_confirmed = Some(targets);
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        if let Some(path) = delete_one_confirmed {
            let res = trash::delete(&path).or_else(|_| fs::remove_file(&path).map_err(anyhow::Error::from));
            if let Err(error) = res {
                self.editor_selected_item = Some(path);
                self.show_error(error.context("Deleting selected log file"));
            } else {
                self.editor_selected_log_file = None;
                self.editor_cached_other_log = None;
                if let Some(cached) = &mut self.editor_tab_caches.instance_tabs(&instance.path).other_logs {
                    cached.dirty = true;
                }
            }
        }

        if let Some(targets) = delete_all_confirmed {
            let mut failures = Vec::new();
            for (path, display) in targets {
                let result = trash::delete(&path)
                    .or_else(|_| fs::remove_file(&path).map_err(anyhow::Error::from));
                if let Err(error) = result {
                    failures.push(format!("{display}: {error}"));
                }
            }
            self.editor_selected_item = None;
            self.editor_selected_log_file = None;
            self.editor_cached_other_log = None;
            if let Some(cached) = &mut self.editor_tab_caches.instance_tabs(&instance.path).other_logs {
                cached.dirty = true;
            }
            if !failures.is_empty() {
                self.show_error(anyhow::anyhow!(
                    "Some files could not be removed:\n{}",
                    failures.join("\n")
                ));
            }
        }
    }
}
