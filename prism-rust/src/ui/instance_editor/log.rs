use std::collections::VecDeque;

use super::*;

#[derive(Clone, Debug)]
pub(in crate::ui) struct PendingLogUpload {
    pub(in crate::ui) title: String,
    pub(in crate::ui) text: String,
    pub(in crate::ui) instance_id: String,
    pub(in crate::ui) is_live_log: bool,
}

pub(super) fn log_level_colors(level: minecraft::LogLevel, visuals: &egui::Visuals) -> (Option<Color32>, Color32) {
    use minecraft::LogLevel;
    let dark = visuals.dark_mode;
    match level {
        LogLevel::Fatal => {
            if dark {
                (Some(Color32::from_rgb(0, 0, 0)), Color32::from_rgb(255, 85, 85))
            } else {
                (Some(Color32::from_rgb(25, 25, 25)), Color32::from_rgb(255, 85, 85))
            }
        }
        LogLevel::Error => (
            None,
            if dark {
                Color32::from_rgb(255, 85, 85)
            } else {
                Color32::from_rgb(195, 28, 28)
            },
        ),
        LogLevel::Warning => (
            None,
            if dark {
                Color32::from_rgb(255, 170, 0)
            } else {
                Color32::from_rgb(185, 100, 0)
            },
        ),
        LogLevel::Debug => (
            None,
            if dark {
                Color32::from_rgb(85, 210, 120)
            } else {
                Color32::from_rgb(20, 130, 55)
            },
        ),
        LogLevel::Trace => (
            None,
            if dark {
                Color32::from_rgb(155, 155, 155)
            } else {
                Color32::from_rgb(110, 110, 110)
            },
        ),
        LogLevel::Launcher => (
            None,
            if dark {
                Color32::from_rgb(200, 130, 255)
            } else {
                Color32::from_rgb(125, 40, 185)
            },
        ),
        LogLevel::Info | LogLevel::Message | LogLevel::Unknown => (None, visuals.text_color()),
    }
}

pub(super) fn render_log_line(
    ui: &mut Ui,
    line: &str,
    level: minecraft::LogLevel,
    color_lines: bool,
    wrap_lines: bool,
    highlight_query: &str,
    is_active_match: bool,
) {
    let (bg, fg) = if color_lines {
        log_level_colors(level, ui.visuals())
    } else {
        (None, ui.visuals().text_color())
    };
    let row_bg = if is_active_match {
        Some(ui.visuals().selection.bg_fill.gamma_multiply(0.35))
    } else {
        bg
    };

    let mut job = egui::text::LayoutJob::default();
    if wrap_lines {
        job.wrap.max_width = ui.available_width();
    } else {
        job.wrap.max_width = f32::INFINITY;
    }

    let font_id = FontId::monospace(12.0);
    let normal_fmt = egui::TextFormat {
        font_id: font_id.clone(),
        color: fg,
        background: row_bg.unwrap_or(Color32::TRANSPARENT),
        ..Default::default()
    };

    if highlight_query.is_empty() {
        job.append(line, 0.0, normal_fmt);
    } else {
        let lower_line = line.to_ascii_lowercase();
        let lower_query = highlight_query.to_ascii_lowercase();
        let match_bg = if is_active_match {
            Color32::from_rgb(190, 140, 30)
        } else {
            Color32::from_rgb(95, 85, 35)
        };
        let match_fmt = egui::TextFormat {
            font_id,
            color: if is_active_match { Color32::BLACK } else { fg },
            background: match_bg,
            ..Default::default()
        };
        let mut cursor = 0;
        while cursor < lower_line.len() {
            let Some(rel) = lower_line[cursor..].find(&lower_query) else {
                job.append(&line[cursor..], 0.0, normal_fmt.clone());
                cursor = line.len();
                break;
            };
            let start = cursor + rel;
            let end = (start + lower_query.len()).min(line.len());
            if start > cursor && line.is_char_boundary(start) {
                job.append(&line[cursor..start], 0.0, normal_fmt.clone());
            }
            if line.is_char_boundary(start) && line.is_char_boundary(end) {
                job.append(&line[start..end], 0.0, match_fmt.clone());
            } else {
                job.append(&line[cursor..], 0.0, normal_fmt.clone());
                cursor = line.len();
                break;
            }
            cursor = end;
        }
        if cursor < line.len() {
            job.append(&line[cursor..], 0.0, normal_fmt);
        }
    }

    if wrap_lines {
        ui.add(egui::Label::new(job));
    } else {
        ui.add(egui::Label::new(job).extend());
    }
}

pub(super) fn step_find_cursor(
    cursor: &mut Option<usize>,
    match_count: usize,
    reverse: bool,
) -> Option<usize> {
    if match_count == 0 {
        *cursor = None;
        return None;
    }
    let next = match (*cursor, reverse) {
        (None, false) => 0,
        (None, true) => match_count - 1,
        (Some(cur), false) => (cur + 1) % match_count,
        (Some(cur), true) => {
            if cur == 0 || cur >= match_count {
                match_count - 1
            } else {
                cur - 1
            }
        }
    };
    *cursor = Some(next);
    Some(next)
}

pub(super) fn render_search_footer(
    ui: &mut Ui,
    width: f32,
    id_prefix: &str,
    search_text: &mut String,
    focus_search: &mut bool,
    has_log: bool,
    match_count: usize,
) -> (bool, bool, bool) {
    let mut find_forward = false;
    let mut find_backward = false;
    let mut scroll_bottom = false;

    let ctrl_f = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F));
    if ctrl_f {
        *focus_search = true;
    }
    let f3 = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F3));
    let shift_f3 = ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F3));
    if f3 {
        find_forward = true;
    }
    if shift_f3 {
        find_backward = true;
    }

    ui.allocate_ui_with_layout(
        vec2(width, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.x = 6.0;
            let trailing_w = 56.0 + 6.0 + 9.0 + 6.0 + 64.0 + 4.0;
            let search_w = (width - trailing_w).max(120.0);
            let search_resp = ui.add(
                egui::TextEdit::singleline(search_text)
                    .id(Id::new((id_prefix, "search")))
                    .hint_text("Search")
                    .desired_width(search_w),
            );
            if *focus_search {
                search_resp.request_focus();
                *focus_search = false;
            }
            if search_resp.has_focus()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter))
            {
                find_backward = true;
            } else if search_resp.has_focus()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
            {
                find_forward = true;
            }

            let find_resp = ui
                .add_sized([56.0, 24.0], egui::Button::new("Find"))
                .on_hover_text(if !search_text.is_empty() && match_count > 0 {
                    format!("{match_count} matches (Shift+Click for previous)")
                } else {
                    "Find next (Enter / F3, Shift+Click for previous)".into()
                });
            if find_resp.clicked() {
                if ui.input(|i| i.modifiers.shift) {
                    find_backward = true;
                } else {
                    find_forward = true;
                }
            }
            widgets::vertical_separator(ui, 18.0);
            if ui
                .add_enabled(has_log, egui::Button::new("Bottom").min_size(vec2(64.0, 24.0)))
                .on_hover_text("Scroll all the way to bottom")
                .clicked()
            {
                scroll_bottom = true;
            }
        },
    );

    (find_forward, find_backward, scroll_bottom)
}

pub(super) fn join_log_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for (idx, line) in lines.into_iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

pub(super) fn compute_log_levels(lines: &VecDeque<String>) -> Vec<minecraft::LogLevel> {
    let mut levels = Vec::with_capacity(lines.len());
    let mut prev = minecraft::LogLevel::Unknown;
    for line in lines {
        let lvl = minecraft::LogLevel::guess(line, prev);
        levels.push(lvl);
        prev = lvl;
    }
    levels
}

pub(super) fn compute_log_levels_slice(lines: &[String]) -> Vec<minecraft::LogLevel> {
    let mut levels = Vec::with_capacity(lines.len());
    let mut prev = minecraft::LogLevel::Unknown;
    for line in lines {
        let lvl = minecraft::LogLevel::guess(line, prev);
        levels.push(lvl);
        prev = lvl;
    }
    levels
}

impl Launcher {
    pub(super) fn start_log_upload(&mut self, ctx: &Context, pending: PendingLogUpload) {
        if self.log_upload_in_flight {
            return;
        }
        self.log_upload_in_flight = true;
        if pending.is_live_log {
            self.log
                .push_back("Log upload triggered...".to_string());
            self.log_revision = self.log_revision.wrapping_add(1);
        }
        self.flash = "Uploading log to mclo.gs...".into();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = crate::services::mclogs::upload_log(&pending.text);
            let _ = tx.send(Event::LogUploaded {
                instance_id: pending.instance_id,
                is_live_log: pending.is_live_log,
                result,
            });
            ctx.request_repaint();
        });
    }

    pub(super) fn editor_log_tab(&mut self, ui: &mut Ui, instance: &Instance, width: f32, height: f32) {
        let owns_log = self.log_instance.as_ref() == Some(&instance.id);
        let has_log_lines = owns_log && !self.log.is_empty();
        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;

        ui.allocate_ui_with_layout(vec2(width, 26.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.x = 10.0;
            let mut updating = !self.log_sink.paused();
            if ui
                .add_enabled(
                    owns_log || self.log_instance.is_none(),
                    egui::Checkbox::new(&mut updating, "Keep updating"),
                )
                .changed()
            {
                self.log_sink.set_paused(!updating);
            }
            ui.checkbox(&mut self.editor_log_wrap_lines, "Wrap lines");
            ui.checkbox(&mut self.editor_log_color_lines, "Color lines");

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui
                    .add_enabled(has_log_lines, egui::Button::new("Clear").min_size(vec2(70.0, 24.0)))
                    .on_hover_text("Clear the log")
                    .clicked()
                {
                    self.log_sink.clear();
                    self.log.clear();
                    self.log_revision = self.log_sink.revision();
                    self.editor_log_match_cursor = None;
                }
                if ui
                    .add_enabled(
                        has_log_lines && !self.log_upload_in_flight,
                        egui::Button::new("Upload").min_size(vec2(70.0, 24.0)),
                    )
                    .on_hover_text("Upload the log to the paste service configured in preferences")
                    .clicked()
                {
                    let text = join_log_lines(self.log.iter().map(String::as_str));
                    self.editor_page_state.confirm_log_upload = Some(PendingLogUpload {
                        title: "Minecraft Log".into(),
                        text,
                        instance_id: instance.id.clone(),
                        is_live_log: true,
                    });
                }
                if ui
                    .add_enabled(has_log_lines, egui::Button::new("Copy").min_size(vec2(70.0, 24.0)))
                    .on_hover_text("Copy the whole log into the clipboard")
                    .clicked()
                {
                    let text = join_log_lines(self.log.iter().map(String::as_str));
                    ui.ctx().copy_text(text);
                    self.flash = "Log copied to clipboard.".into();
                }
            });
        });

        ui.add_space(6.0);
        let log_h = (height - 26.0 - 6.0 - 6.0 - 26.0).max(80.0);

        if self.editor_log_filter_cache.update(
            &self.log,
            self.log_revision,
            &self.editor_log_search,
        ) {
            self.editor_log_match_cursor = None;
        }
        let match_count = if self.editor_log_search.is_empty() {
            0
        } else {
            self.editor_log_filter_cache.indices.len()
        };
        let active_match_line = self
            .editor_log_match_cursor
            .and_then(|c| self.editor_log_filter_cache.indices.get(c).copied());

        let levels = if self.editor_log_color_lines && has_log_lines {
            compute_log_levels(&self.log)
        } else {
            Vec::new()
        };

        let scroll_id = ui.make_persistent_id(("editor_log_view", &instance.id));
        let mut tracked_scroll = None;

        egui::Frame::new()
            .fill(base_bg)
            .stroke(border)
            .corner_radius(0.0)
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(width - 14.0);
                ui.set_min_height(log_h - 14.0);
                ui.set_max_height(log_h - 14.0);
                if !has_log_lines {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new("Launch an instance to see its console output here.")
                                .color(ui.visuals().weak_text_color()),
                        );
                    });
                } else {
                    let row_h = ui.text_style_height(&egui::TextStyle::Monospace).max(16.0);
                    let target_scroll_row = if self.editor_log_scroll_to_match {
                        self.editor_log_scroll_to_match = false;
                        active_match_line
                    } else {
                        None
                    };
                    let mut scroll_area = egui::ScrollArea::both()
                        .id_salt(("editor_log_view_scroll", &instance.id))
                        .auto_shrink([false, false])
                        .stick_to_bottom(!self.log_sink.paused() && active_match_line.is_none())
                        .max_height((log_h - 14.0).max(40.0));
                    if let Some(target_row) = target_scroll_row {
                        let target_y = (target_row as f32 * row_h - (log_h - 14.0) * 0.35).max(0.0);
                        scroll_area = scroll_area.vertical_scroll_offset(target_y);
                    } else if self.editor_log_scroll_to_bottom {
                        self.editor_log_scroll_to_bottom = false;
                        let total_h = self.log.len() as f32 * row_h;
                        scroll_area = scroll_area
                            .vertical_scroll_offset((total_h - (log_h - 14.0)).max(0.0));
                    }

                    let out = scroll_area.show_rows(ui, row_h, self.log.len(), |ui, row_range| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for idx in row_range {
                            let Some(line) = self.log.get(idx) else {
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
                                self.editor_log_color_lines,
                                self.editor_log_wrap_lines,
                                &self.editor_log_search,
                                active_match_line == Some(idx),
                            );
                        }
                    });
                    tracked_scroll = Some((out.id, out.state, out.content_size, out.inner_rect));
                }
            });

        let _ = scroll_id;
        ui.add_space(6.0);
        let (find_fwd, find_back, scroll_bottom) = render_search_footer(
            ui,
            width,
            "editor_log",
            &mut self.editor_log_search,
            &mut self.editor_log_focus_search,
            has_log_lines,
            match_count,
        );
        if find_fwd || find_back {
            if step_find_cursor(&mut self.editor_log_match_cursor, match_count, find_back).is_some()
            {
                self.editor_log_scroll_to_match = true;
            }
        }
        if scroll_bottom {
            self.editor_log_match_cursor = None;
            if let Some((id, mut state, content_size, inner_rect)) = tracked_scroll {
                state.offset.y = (content_size.y - inner_rect.height()).max(0.0);
                state.store(ui.ctx(), id);
            }
            self.editor_log_scroll_to_bottom = true;
        }
    }
}
