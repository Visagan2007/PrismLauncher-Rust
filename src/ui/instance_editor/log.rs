use crate::ui::localization::tr;
use super::*;

pub(super) const MAX_MCLOGS_LINES: usize = 25_000;
pub(super) const INITIAL_MCLOGS_LINES: usize = 10_000;
pub(super) const FINAL_MCLOGS_LINES: usize = 14_900;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) enum LogUploadStage {
    #[default]
    ConfirmUpload,
    ConfirmTruncation { line_count: usize },
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct PendingLogUpload {
    pub(in crate::ui) title: String,
    pub(in crate::ui) text: String,
    pub(in crate::ui) instance_id: String,
    pub(in crate::ui) is_live_log: bool,
    pub(in crate::ui) stage: LogUploadStage,
    pub(in crate::ui) msg_state: MessageBoxState,
}

/// Truncates oversized logs for `mclo.gs` by retaining the first 10,000 lines
/// and final 14,900 lines around an upstream truncation banner.
pub(super) fn truncate_log_for_mclogs(log_content: &str) -> String {
    let lines: Vec<&str> = log_content.split('\n').collect();
    if lines.len() <= MAX_MCLOGS_LINES {
        return log_content.to_owned();
    }
    let head = lines[..INITIAL_MCLOGS_LINES].join("\n");
    let tail_start = lines.len().saturating_sub(FINAL_MCLOGS_LINES + 1);
    let tail = lines[tail_start..].join("\n");
    format!(
        "{head}\n\n\n\n\n\n\n\n\n\n\
         ------------------------------------------------------------\n\
         ----------------------- Log truncated ----------------------\n\
         ------------------------------------------------------------\n\
         ----- Middle portion omitted to fit mclo.gs size limits ----\n\
         ------------------------------------------------------------\n\
         \n\n\n\n\n\n\n\n\n\n{tail}"
    )
}

pub(super) fn log_level_colors(level: minecraft::LogLevel, ui: &Ui) -> (Option<Color32>, Color32) {
    crate::ui::theme::ResolvedTheme::from_ctx(ui.ctx()).log_level_colors(level)
}

const LOG_ROW_SPACING: f32 = 1.0;

#[derive(Clone, Copy)]
pub(super) struct LogLines<'a> {
    pub(super) first: &'a [String],
    pub(super) second: &'a [String],
}

impl<'a> LogLines<'a> {
    fn get(self, index: usize) -> &'a str {
        if index < self.first.len() {
            &self.first[index]
        } else {
            &self.second[index - self.first.len()]
        }
    }

    fn len(self) -> usize {
        self.first.len() + self.second.len()
    }

    fn iter(self) -> impl Iterator<Item = &'a str> {
        self.first.iter().chain(self.second).map(String::as_str)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LogMatch {
    row: usize,
    bytes: std::ops::Range<usize>,
}

#[derive(Default)]
pub(super) struct LogSearch {
    revision: Option<u64>,
    query: String,
    matcher: Option<regex::Regex>,
    // Cumulative match counts keep the index proportional to lines, even for a short query.
    ends: VecDeque<u64>,
    first_match: u64,
    cursor: Option<usize>,
    active: Option<LogMatch>,
}

impl LogSearch {
    pub(super) fn update(&mut self, lines: LogLines<'_>, revision: u64, query: &str) -> bool {
        if self.revision == Some(revision) && self.query == query {
            return false;
        }

        let same_query = self.query == query;
        let retained = same_query.then(|| self.revision.and_then(|prior| {
            let added = usize::try_from(revision.wrapping_sub(prior)).ok()?;
            lines.len().checked_sub(added).filter(|&count| count <= self.ends.len())
        })).flatten();
        self.revision = Some(revision);
        if !same_query {
            self.query.clear();
            self.query.push_str(query);
            self.matcher = (!query.is_empty()).then(|| {
                regex::RegexBuilder::new(&regex::escape(query)).case_insensitive(true).build().ok()
            }).flatten();
        }
        if self.matcher.is_none() {
            self.ends = VecDeque::new();
            self.first_match = 0;
            self.reset_cursor();
            return true;
        }

        let retained = retained.unwrap_or_default();
        if retained == 0 {
            self.ends.clear();
            self.first_match = 0;
            self.reset_cursor();
        } else {
            let discarded = self.ends.len() - retained;
            if discarded > 0 {
                let first_match = self.ends[discarded - 1];
                let removed = (first_match - self.first_match) as usize;
                self.first_match = first_match;
                self.ends.drain(..discarded);
                if let (Some(cursor), Some(active)) = (&mut self.cursor, &mut self.active) {
                    if active.row >= discarded {
                        *cursor -= removed;
                        active.row -= discarded;
                    } else {
                        self.reset_cursor();
                    }
                }
            }
        }

        let matcher = self.matcher.as_ref().expect("nonempty search has a matcher");
        let ascii_needle = match query.as_bytes() {
            [byte] if byte.is_ascii() => Some(*byte),
            _ => None,
        };
        let mut end = self.ends.back().copied().unwrap_or(self.first_match);
        for line in lines.iter().skip(retained) {
            let count = match ascii_needle {
                Some(needle) if line.is_ascii() => line.as_bytes().iter()
                    .filter(|byte| byte.eq_ignore_ascii_case(&needle)).count(),
                _ => matcher.find_iter(line).count(),
            };
            end += count as u64;
            self.ends.push_back(end);
        }
        true
    }

    pub(super) fn active(&self) -> Option<&LogMatch> {
        self.active.as_ref()
    }

    pub(super) fn count(&self) -> usize {
        (self.ends.back().copied().unwrap_or(self.first_match) - self.first_match) as usize
    }

    pub(super) fn find(&mut self, lines: LogLines<'_>, reverse: bool) -> bool {
        let count = self.count();
        let previous = self.cursor;
        let Some(index) = step_find_cursor(&mut self.cursor, count, reverse) else {
            self.active = None;
            return false;
        };
        let target = self.first_match + index as u64;
        let row = self.ends.partition_point(|&end| end <= target);
        let preceding = if row == 0 { self.first_match } else { self.ends[row - 1] };
        let line = lines.get(row);
        let matcher = self.matcher.as_ref().expect("matches have a matcher");
        let found = if !reverse && previous.is_some_and(|old| old + 1 == index)
            && let Some(active) = self.active.as_ref().filter(|active| active.row == row)
        {
            matcher.find_at(line, active.bytes.end)
        } else {
            matcher.find_iter(line).nth((target - preceding) as usize)
        };
        self.active = found.map(|found| LogMatch { row, bytes: found.range() });
        true
    }

    pub(super) fn reset_cursor(&mut self) {
        self.cursor = None;
        self.active = None;
    }
}

pub(super) struct LogViewOptions<'a> {
    pub(super) font: &'a FontId,
    pub(super) height: f32,
    pub(super) wrap: bool,
    pub(super) color: bool,
    pub(super) follow: bool,
    pub(super) bottom: bool,
    pub(super) active_match: Option<&'a LogMatch>,
    pub(super) jump_to_match: bool,
}

#[derive(Default)]
pub(super) struct LogViewLayout {
    layout_key: Option<(u64, f32, f32, FontId)>,
    pub(super) search: LogSearch,
    row_tops: Vec<f32>,
    levels: Vec<minecraft::LogLevel>,
    row_widths: Vec<f32>,
    widest: f32,
}

impl LogViewLayout {
    fn measure(&mut self, ui: &Ui, lines: LogLines<'_>, revision: u64, wrap_width: f32, font: &FontId) {
        let key = (revision, wrap_width, ui.ctx().pixels_per_point(), font.clone());
        if self.layout_key.as_ref() == Some(&key) {
            return;
        }
        let retained = self.layout_key.as_ref().and_then(|(prior_revision, prior_width, prior_scale, prior_font)| {
            if *prior_width != wrap_width || *prior_scale != key.2 || prior_font != font {
                return None;
            }
            let added = revision.wrapping_sub(*prior_revision) as usize;
            let retained = lines.len().checked_sub(added)?;
            (retained <= self.levels.len()).then_some(retained)
        }).unwrap_or(0);
        self.layout_key = Some(key);
        if retained == 0 {
            self.row_tops.clear();
            self.levels.clear();
            self.row_widths.clear();
        } else {
            let discarded = self.levels.len() - retained;
            let shift = self.row_tops[discarded];
            self.levels.drain(..discarded);
            self.row_widths.drain(..discarded);
            self.row_tops.drain(..discarded);
            if shift > 0.0 {
                for top in &mut self.row_tops {
                    *top -= shift;
                }
            }
        }
        self.widest = self.row_widths.iter().copied().fold(0.0, f32::max);
        let mut bottom = self.row_tops.pop().unwrap_or_default();
        let mut previous = self.levels.last().copied().unwrap_or_default();
        ui.fonts(|fonts| {
            let mut fonts = fonts.lock();
            for line in lines.iter().skip(retained) {
                self.row_tops.push(bottom);
                let job = egui::text::LayoutJob::simple(
                    line.to_owned(), font.clone(), Color32::WHITE, wrap_width,
                );
                // Measure without retaining an offscreen galley for every line in a disk log.
                let size = egui::epaint::text::layout(&mut fonts.fonts, Arc::new(job)).size();
                self.widest = self.widest.max(size.x);
                self.row_widths.push(size.x);
                bottom += size.y + LOG_ROW_SPACING;
                previous = minecraft::LogLevel::guess(line, previous);
                self.levels.push(previous);
            }
        });
        self.row_tops.push(bottom);
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        id: impl std::hash::Hash,
        lines: LogLines<'_>,
        revision: u64,
        options: LogViewOptions<'_>,
    ) -> egui::scroll_area::ScrollAreaOutput<()> {
        let scrollbar = ui.spacing().scroll.allocated_width();
        let wrap_width = if options.wrap {
            (ui.available_width() - scrollbar).floor().max(1.0)
        } else {
            f32::INFINITY
        };
        self.measure(ui, lines, revision, wrap_width, options.font);

        let height = self.row_tops.last().copied().unwrap_or_default();
        let mut scroll = if options.wrap {
            egui::ScrollArea::vertical()
        } else {
            egui::ScrollArea::both()
        }
        .id_salt(id)
        .auto_shrink([false, false])
        .max_height(options.height)
        .stick_to_bottom(options.follow);

        if options.jump_to_match
            && let Some(found) = options.active_match
            && let Some(&top) = self.row_tops.get(found.row)
        {
            let line = lines.get(found.row);
            let galley = ui.fonts(|fonts| {
                fonts.layout(line.to_owned(), options.font.clone(), Color32::WHITE, wrap_width)
            });
            let cursor = egui::text::CCursor::new(line[..found.bytes.start].chars().count());
            let hit = galley.pos_from_cursor(&galley.from_ccursor(cursor));
            scroll = scroll.scroll_offset(vec2(
                (hit.min.x - ui.available_width() * 0.3).max(0.0),
                (top + hit.min.y - options.height * 0.35).max(0.0),
            ));
        } else if options.bottom {
            let viewport_height = if !options.wrap && self.widest > ui.available_width() - scrollbar {
                options.height - scrollbar
            } else {
                options.height
            };
            scroll = scroll.vertical_scroll_offset((height - viewport_height).max(0.0));
        }

        scroll.show_viewport(ui, |ui, viewport| {
            let count = self.levels.len();
            let start = self.row_tops.partition_point(|top| *top < viewport.min.y)
                .saturating_sub(1).min(count);
            let end = self.row_tops.partition_point(|top| *top <= viewport.max.y).min(count);
            ui.set_min_height(height);
            if !options.wrap {
                ui.set_min_width(self.widest);
            }
            let rect = egui::Rect::from_x_y_ranges(
                ui.max_rect().x_range(),
                (ui.max_rect().top() + self.row_tops[start])..=(ui.max_rect().top() + self.row_tops[end]),
            );
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.skip_ahead_auto_ids(start);
                ui.spacing_mut().item_spacing.y = LOG_ROW_SPACING;
                ui.style_mut().interaction.multi_widget_text_select = true;
                for (offset, &level) in self.levels[start..end].iter().enumerate() {
                    let row = start + offset;
                    render_log_line(
                        ui, lines.get(row), level, options.color, wrap_width, options.font,
                        options.active_match.filter(|found| found.row == row).map(|found| found.bytes.clone()),
                    );
                }
            });
        })
    }
}

fn render_log_line(
    ui: &mut Ui,
    line: &str,
    level: minecraft::LogLevel,
    color_lines: bool,
    wrap_width: f32,
    font: &FontId,
    match_range: Option<std::ops::Range<usize>>,
) {
    let (bg, fg) = if color_lines {
        log_level_colors(level, ui)
    } else {
        (None, ui.visuals().text_color())
    };
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = wrap_width;
    let normal_fmt = egui::TextFormat {
        font_id: font.clone(),
        color: fg,
        background: bg.unwrap_or(Color32::TRANSPARENT),
        ..Default::default()
    };
    if let Some(hit) = match_range {
        job.append(&line[..hit.start], 0.0, normal_fmt.clone());
        let highlight = egui::TextFormat {
            color: ui.visuals().selection.stroke.color,
            background: ui.visuals().selection.bg_fill,
            ..normal_fmt.clone()
        };
        job.append(&line[hit.clone()], 0.0, highlight);
        job.append(&line[hit.end..], 0.0, normal_fmt);
    } else {
        job.append(line, 0.0, normal_fmt);
    }

    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    ui.add(egui::Label::new(galley).selectable(true));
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

pub(super) fn compute_log_frame_height(ui: &Ui, page_top: f32, page_height: f32) -> f32 {
    let used_top = (ui.cursor().top() - page_top).max(0.0);
    let bottom_reserved = ui.spacing().item_spacing.y + widgets::EDITOR_SEARCH_HEIGHT;
    (page_height - used_top - bottom_reserved).max(80.0)
}

pub(super) fn render_log_view_frame(
    ui: &mut Ui,
    width: f32,
    log_h: f32,
    base_bg: Color32,
    border: egui::Stroke,
    add_contents: impl FnOnce(&mut Ui, f32),
) {
    let inner_h = (log_h - 14.0).max(40.0);
    ui.allocate_ui_with_layout(vec2(width, log_h), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        ui.set_max_width(width);
        ui.set_min_height(log_h);
        ui.set_max_height(log_h);
        egui::Frame::new()
            .fill(base_bg)
            .stroke(border)
            .corner_radius(0.0)
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(width - 14.0);
                ui.set_min_height(inner_h);
                ui.set_max_height(inner_h);
                add_contents(ui, inner_h);
            });
    });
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

    let input_enabled = ui.is_enabled()
        && !ui.ctx().memory(|m| {
            m.any_popup_open()
                || m.top_modal_layer()
                    .is_some_and(|top| top != ui.layer_id())
        });
    let ctrl_f = input_enabled
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F));
    if ctrl_f {
        *focus_search = true;
    }
    let shift_f3 = input_enabled
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F3));
    if shift_f3 {
        find_backward = true;
    } else if input_enabled && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F3))
    {
        find_forward = true;
    }

    ui.allocate_ui_with_layout(
        vec2(width, widgets::EDITOR_SEARCH_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.x = 6.0;
            // Exact trailing width: gap(6) + Find(56) + gap(6) + vertical_separator(1) + gap(6) + Bottom(64).
            let trailing_w = 56.0 + 6.0 + 1.0 + 6.0 + 64.0 + 6.0;
            let search_w = (width - trailing_w).max(120.0);
            let search_id = Id::new((id_prefix, "search"));
            let edit = egui::TextEdit::singleline(search_text).id(search_id).return_key(None);
            let mut search = widgets::editor_search_edit(ui, edit, search_w);
            if input_enabled && *focus_search {
                search.response.request_focus();
                search.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(search_text.chars().count()),
                )));
                search.state.store(ui.ctx(), search_id);
                *focus_search = false;
            }
            if input_enabled
                && search.response.has_focus()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter))
            {
                find_backward = true;
            } else if input_enabled
                && search.response.has_focus()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
            {
                find_forward = true;
            }

            let find_resp = ui
                .add_sized([56.0, 24.0], egui::Button::new(tr("Find")))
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
                .add_enabled(has_log, egui::Button::new(tr("Bottom")).min_size(vec2(64.0, 24.0)))
                .on_hover_text(tr("Scroll all the way to bottom"))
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

impl Launcher {
    pub(in crate::ui) fn append_editor_log_line(&mut self, line: String) {
        self.log_sink.push(line);
        self.drain_log();
    }

    pub(in crate::ui) fn append_instance_log_line(&mut self, instance_id: &str, line: String) {
        if self.log_instance.as_deref() == Some(instance_id) {
            self.append_editor_log_line(line);
        } else if let Some(console) = self.instance_consoles.get(instance_id) {
            console.sink.push(line);
            self.drain_log();
        }
    }

    pub(super) fn start_log_upload(&mut self, ctx: &Context, pending: PendingLogUpload) {
        if self.log_upload_in_flight {
            return;
        }
        self.log_upload_in_flight = true;
        let service = self.preferences.pastebin_service.clone();
        let base = self.preferences.pastebin_base_url.clone();
        self.flash = format!("Uploading log to {service}…");
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = crate::services::mclogs::upload_paste(&service, &base, &pending.text);
            let _ = tx.send(Event::LogUploaded {
                instance_id: pending.instance_id,
                is_live_log: pending.is_live_log,
                result,
            });
            ctx.request_repaint();
        });
    }

    pub(super) fn editor_log_tab(&mut self, ui: &mut Ui, instance: &Instance, width: f32, height: f32) {
        if let Some(mut console) = self.instance_consoles.remove(&instance.id) {
            let active_instance = self.log_instance.replace(instance.id.clone());
            std::mem::swap(&mut self.log, &mut console.lines);
            std::mem::swap(&mut self.log_sink, &mut console.sink);
            std::mem::swap(&mut self.log_revision, &mut console.revision);
            self.render_current_console(ui, instance, width, height);
            std::mem::swap(&mut self.log, &mut console.lines);
            std::mem::swap(&mut self.log_sink, &mut console.sink);
            std::mem::swap(&mut self.log_revision, &mut console.revision);
            self.log_instance = active_instance;
            self.instance_consoles.insert(instance.id.clone(), console);
        } else {
            self.render_current_console(ui, instance, width, height);
        }
    }

    fn render_current_console(&mut self, ui: &mut Ui, instance: &Instance, width: f32, height: f32) {
        let page_top = ui.cursor().top();
        let owns_log = self.log_instance.as_ref() == Some(&instance.id);
        let console_active = owns_log || self.log_instance.is_none();
        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;

        let (_, _, cb_fill) = self.editor_accent_colors(ui.visuals());
        ui.allocate_ui_with_layout(vec2(width, 26.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.x = 12.0;
            let mut updating = !self.log_sink.paused();
            if ui
                .add_enabled_ui(owns_log || self.log_instance.is_none(), |ui| {
                    widgets::prism_checkbox_with_accent(ui, &mut updating, "Keep updating", cb_fill)
                })
                .inner
                .changed()
            {
                self.log_sink.set_paused(!updating);
            }
            widgets::prism_checkbox_with_accent(
                ui,
                &mut self.editor_log_wrap_lines,
                "Wrap lines",
                cb_fill,
            );
            widgets::prism_checkbox_with_accent(
                ui,
                &mut self.editor_log_color_lines,
                "Color lines",
                cb_fill,
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui
                    .add_enabled(console_active, egui::Button::new(tr("Clear")).min_size(vec2(70.0, 24.0)))
                    .on_hover_text(tr("Clear the log"))
                    .clicked()
                {
                    self.log_sink.clear();
                    self.log.clear();
                    self.log_revision = self.log_sink.revision();
                    self.editor_page_state.live_log_layout.search.reset_cursor();
                    self.editor_log_scroll_to_match = false;
                }
                if ui
                    .add_enabled(
                        console_active && !self.log_upload_in_flight,
                        egui::Button::new(tr("Upload")).min_size(vec2(70.0, 24.0)),
                    )
                    .on_hover_text(tr("Upload the log to the paste service configured in preferences"))
                    .clicked()
                {
                    self.log_instance.get_or_insert_with(|| instance.id.clone());
                    self.append_editor_log_line(format!("Log upload triggered at: {}", jiff::ZonedDateTime::now().strftime("%a, %d %b %Y %H:%M:%S %z")));
                    let text = join_log_lines(self.log.iter().map(String::as_str));
                    self.editor_page_state.confirm_log_upload = Some(PendingLogUpload {
                        title: "Minecraft Log".into(),
                        text,
                        instance_id: instance.id.clone(),
                        is_live_log: true,
                        stage: LogUploadStage::ConfirmUpload,
                        msg_state: MessageBoxState::default(),
                    });
                }
                if ui
                    .add_enabled(console_active, egui::Button::new(tr("Copy")).min_size(vec2(70.0, 24.0)))
                    .on_hover_text(tr("Copy the whole log into the clipboard"))
                    .clicked()
                {
                    self.log_instance.get_or_insert_with(|| instance.id.clone());
                    self.append_editor_log_line(format!("Clipboard copy at: {}", jiff::ZonedDateTime::now().strftime("%a, %d %b %Y %H:%M:%S %z")));
                    let text = join_log_lines(self.log.iter().map(String::as_str));
                    ui.ctx().copy_text(crate::services::mclogs::anonymize_log(&text));
                    self.flash = "Log copied to clipboard.".into();
                }
            });
        });

        let log_h = compute_log_frame_height(ui, page_top, height);

        let has_log_lines = self.log_instance.as_ref() == Some(&instance.id) && !self.log.is_empty();
        let (first, second) = self.log.as_slices();
        let lines = LogLines {
            first: if has_log_lines { first } else { &[] },
            second: if has_log_lines { second } else { &[] },
        };
        let log_view = &mut self.editor_page_state.live_log_layout;
        log_view.search.update(lines, self.log_revision, &self.editor_log_search);
        let match_count = log_view.search.count();
        let active_match = log_view.search.active().cloned();

        render_log_view_frame(ui, width, log_h, base_bg, border, |ui, inner_h| {
            if has_log_lines {
                log_view.show(
                    ui,
                    ("editor_log_view_scroll", &instance.id),
                    lines,
                    self.log_revision,
                    LogViewOptions {
                        font: &crate::ui::appearance_preview::console_font_id(ui, &self.preferences.console_font, self.preferences.console_font_size as f32),
                        height: inner_h,
                        wrap: self.editor_log_wrap_lines,
                        color: self.editor_log_color_lines,
                        follow: !self.log_sink.paused() && active_match.is_none(),
                        bottom: std::mem::take(&mut self.editor_log_scroll_to_bottom),
                        active_match: active_match.as_ref(),
                        jump_to_match: std::mem::take(&mut self.editor_log_scroll_to_match),
                    },
                );
            }
        });

        let (find_fwd, find_back, scroll_bottom) = render_search_footer(
            ui,
            width,
            "editor_log",
            &mut self.editor_log_search,
            &mut self.editor_log_focus_search,
            console_active,
            match_count,
        );
        if find_fwd || find_back {
            log_view.search.update(lines, self.log_revision, &self.editor_log_search);
            if log_view.search.find(lines, find_back) {
                self.editor_log_scroll_to_match = true;
                ui.ctx().request_repaint();
            }
        }
        if scroll_bottom {
            self.editor_log_scroll_to_match = false;
            self.editor_log_scroll_to_bottom = true;
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_pause_bottom_and_empty_actions_preserve_log_state() -> anyhow::Result<()> {
        use crate::ui::{Store, shell_tests::find_label_recursive};
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().into())?;
        let inst = store.create("Console", "", "1.8.9", "default")?;
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.begin_instance_console(&inst.id);
        launcher.append_editor_log_line(r"Launch failed: C:\Users\TestUser\javaw.exe".into());
        launcher.editor_log_search = "javaw.exe".into();
        let frame = |launcher: &mut Launcher, events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(850.0, 560.0))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.editor_log_tab(ui, &inst, 805.0, 510.0));
        });
        let click = |launcher: &mut Launcher, label| -> anyhow::Result<egui::FullOutput> {
            let out = frame(launcher, vec![]);
            let pos = find_label_recursive(&out, label)?;
            let button = |pressed| egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            };
            let _ = frame(launcher, vec![egui::Event::PointerMoved(pos), button(true)]);
            Ok(frame(launcher, vec![button(false)]))
        };
        let _ = frame(&mut launcher, vec![]);
        click(&mut launcher, "Find")?;
        assert!(launcher.editor_page_state.live_log_layout.search.active().is_some());
        click(&mut launcher, "Bottom")?;
        assert!(launcher.editor_page_state.live_log_layout.search.active().is_some());
        let out = click(&mut launcher, "Copy")?;
        assert!(out.platform_output.commands.iter().any(|command| matches!(command,
            egui::OutputCommand::CopyText(text) if text.contains("********") && !text.contains("TestUser"))));
        assert_eq!(launcher.log.len(), 2);
        click(&mut launcher, "Keep updating")?;
        click(&mut launcher, "Copy")?;
        assert_eq!(launcher.log.len(), 2);
        click(&mut launcher, "Keep updating")?;
        click(&mut launcher, "Clear")?;
        assert!(launcher.log.is_empty());
        click(&mut launcher, "Bottom")?;
        assert!(launcher.editor_log_scroll_to_bottom);
        click(&mut launcher, "Copy")?;
        assert_eq!(launcher.log.len(), 1);
        click(&mut launcher, "Clear")?;
        click(&mut launcher, "Upload")?;
        assert!(launcher.editor_page_state.confirm_log_upload.is_some());
        Ok(())
    }

    #[test]
    fn search_counts_ascii_and_unicode_and_keeps_only_one_index_entry_per_line() {
        let text = ["Kk".repeat(4000), "K k".to_owned()];
        let lines = LogLines { first: &text, second: &[] };
        let mut search = LogSearch::default();
        assert!(search.update(lines, 2, "k"));
        assert_eq!(search.ends.len(), 2);
        assert_eq!(search.count(), 8002);
        assert!(search.find(lines, true));
        assert_eq!(search.active(), Some(&LogMatch { row: 1, bytes: 4..5 }));
        assert!(search.find(lines, true));
        assert_eq!(search.active(), Some(&LogMatch { row: 1, bytes: 0..3 }));

        let new = ["k!".to_owned()];
        let lines = LogLines { first: &text[1..], second: &new };
        assert!(search.update(lines, 3, "k"));
        assert_eq!(search.count(), 3);
        assert_eq!(search.active(), Some(&LogMatch { row: 0, bytes: 0..3 }));
        assert!(search.find(lines, true));
        assert_eq!(search.active(), Some(&LogMatch { row: 1, bytes: 0..1 }));
        assert!(search.update(lines, 3, ""));
        assert_eq!(search.ends.capacity(), 0);
    }

    #[test]
    fn search_finds_each_occurrence_and_preserves_selection_when_the_live_buffer_rolls() {
        let first = ["other".to_owned(), "Ä[ Ä[".to_owned(), "Ä[".to_owned()];
        let mut search = LogSearch::default();
        let lines = LogLines { first: &first[..2], second: &first[2..] };
        assert!(search.update(lines, 3, "ä["));
        assert!(!search.update(lines, 3, "ä["));
        assert_eq!(search.count(), 3);

        assert!(search.find(lines, false));
        assert_eq!(search.active(), Some(&LogMatch { row: 1, bytes: 0..3 }));
        assert!(search.find(lines, false));
        assert_eq!(search.active(), Some(&LogMatch { row: 1, bytes: 4..7 }));

        let later = ["new message".to_owned()];
        let lines = LogLines { first: &first[1..], second: &later };
        assert!(search.update(lines, 4, "ä["));
        assert_eq!(search.active(), Some(&LogMatch { row: 0, bytes: 4..7 }));
        assert!(search.find(lines, false));
        assert_eq!(search.active(), Some(&LogMatch { row: 1, bytes: 0..3 }));
        assert!(search.find(lines, false));
        assert_eq!(search.active(), Some(&LogMatch { row: 0, bytes: 0..3 }));
        assert!(search.find(lines, true));
        assert_eq!(search.active(), Some(&LogMatch { row: 1, bytes: 0..3 }));
        assert!(search.update(LogLines { first: &first[1..], second: &later }, 4, "message"));
        assert_eq!(search.count(), 1);
        assert!(search.active().is_none());
    }

    #[test]
    fn wrapped_search_scrolls_to_the_match_inside_a_tall_line() {
        let ctx = Context::default();
        let text = [format!("{} needle {}", "prefix ".repeat(150), "suffix ".repeat(150))];
        let lines = LogLines { first: &text, second: &[] };
        let mut view = LogViewLayout::default();
        view.search.update(lines, 1, "needle");
        assert!(view.search.find(lines, false));
        let hit = view.search.active().cloned();
        let mut measured = Vec2::ZERO;
        let mut offset = Vec2::ZERO;
        let _ = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(240.0, 220.0))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let rendered = view.show(ui, "wrapped_search", lines, 1, LogViewOptions {
                    font: &FontId::monospace(12.0),
                    height: 110.0, wrap: true, color: true, follow: false, bottom: false,
                    active_match: hit.as_ref(), jump_to_match: true,
                });
                measured = rendered.content_size;
                offset = rendered.state.offset;
            });
        });

        assert!(measured.y > 220.0);
        assert!(offset.y > 110.0);
        assert!(offset.y + 110.0 < measured.y);
        assert_eq!(offset.x, 0.0);
    }

    #[test]
    fn next_and_previous_wrap_without_leaving_the_match_set() {
        let mut cursor = None;
        assert_eq!(step_find_cursor(&mut cursor, 3, true), Some(2));
        assert_eq!(step_find_cursor(&mut cursor, 3, false), Some(0));
        assert_eq!(step_find_cursor(&mut cursor, 3, false), Some(1));
        assert_eq!(step_find_cursor(&mut cursor, 3, true), Some(0));
        assert_eq!(step_find_cursor(&mut cursor, 3, true), Some(2));
        assert_eq!(step_find_cursor(&mut cursor, 0, true), None);
        assert_eq!(cursor, None);
    }

    #[test]
    fn resizing_the_console_font_invalidates_cached_log_measurements() {
        let ctx = Context::default();
        let entries = ["Minecraft log output".to_owned()];
        let mut view = LogViewLayout::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let lines = LogLines { first: &entries, second: &[] };
                view.measure(ui, lines, 1, 80.0, &FontId::monospace(8.0));
                let small_height = view.row_tops[1];
                view.measure(ui, lines, 1, 80.0, &FontId::monospace(16.0));
                assert!(view.row_tops[1] > small_height);
            });
        });
    }

    #[test]
    fn mclogs_truncation_keeps_head_and_tail_at_25000_limit() {
        let within_limit = (0..25_000)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(MAX_MCLOGS_LINES, 25_000);
        assert_eq!(INITIAL_MCLOGS_LINES, 10_000);
        assert_eq!(FINAL_MCLOGS_LINES, 14_900);
        assert_eq!(truncate_log_for_mclogs(&within_limit), within_limit);

        let oversized = (0..26_000)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let truncated = truncate_log_for_mclogs(&oversized);
        let expected_banner = concat!(
            "\n\n\n\n\n\n\n\n\n\n",
            "------------------------------------------------------------\n",
            "----------------------- Log truncated ----------------------\n",
            "------------------------------------------------------------\n",
            "----- Middle portion omitted to fit mclo.gs size limits ----\n",
            "------------------------------------------------------------\n",
            "\n\n\n\n\n\n\n\n\n\n",
        );
        assert!(truncated.contains(expected_banner));
        let lines: Vec<&str> = truncated.split('\n').collect();
        assert_eq!(lines[0], "line-0");
        assert_eq!(lines[9_999], "line-9999");
        assert!(!lines.contains(&"line-10000"));
        assert!(!lines.contains(&"line-11098"));
        assert!(lines.contains(&"line-11100"));
        assert_eq!(lines.last().copied(), Some("line-25999"));
    }
}
