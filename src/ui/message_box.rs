use std::borrow::Cow;

use super::*;

pub(in crate::ui) const MESSAGE_BOX_DEFAULT_MIN_WIDTH: f32 = 430.0;
const STATUS_ICON_SIZE: f32 = 36.0;
const BODY_ICON_GAP: f32 = 14.0;
const DETAILS_SCROLL_MAX_HEIGHT: f32 = 160.0;
const FOOTER_BUTTON_MIN_SIZE: Vec2 = vec2(78.0, 24.0);
const FOOTER_BUTTON_PADDING_X: f32 = 12.0;
const FOOTER_ITEM_SPACING_X: f32 = 6.0;
const MODAL_HORIZONTAL_MARGIN: f32 = 32.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) enum MessageBoxIcon {
    #[default]
    None,
    Information,
    Warning,
    Critical,
    Question,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum MessageButtonRole {
    Accept,
    Reject,
    Destructive,
    Help,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) struct MessageButton {
    pub(in crate::ui) id: &'static str,
    pub(in crate::ui) label: Cow<'static, str>,
    pub(in crate::ui) role: MessageButtonRole,
}

impl MessageButton {
    pub(in crate::ui) fn ok() -> Self {
        Self {
            id: "ok",
            label: Cow::Borrowed("OK"),
            role: MessageButtonRole::Accept,
        }
    }

    pub(in crate::ui) fn yes() -> Self {
        Self {
            id: "yes",
            label: Cow::Borrowed("Yes"),
            role: MessageButtonRole::Accept,
        }
    }

    pub(in crate::ui) fn no() -> Self {
        Self {
            id: "no",
            label: Cow::Borrowed("No"),
            role: MessageButtonRole::Reject,
        }
    }

    pub(in crate::ui) fn cancel() -> Self {
        Self {
            id: "cancel",
            label: Cow::Borrowed("Cancel"),
            role: MessageButtonRole::Reject,
        }
    }

    pub(in crate::ui) fn help() -> Self {
        Self {
            id: "help",
            label: Cow::Borrowed("Help"),
            role: MessageButtonRole::Help,
        }
    }

    pub(in crate::ui) fn custom(
        id: &'static str,
        label: impl Into<Cow<'static, str>>,
        role: MessageButtonRole,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            role,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) enum MessageSegment {
    Text(String),
    Link { label: String, url: String },
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct MessageBoxSpec {
    pub(in crate::ui) id: &'static str,
    pub(in crate::ui) title: String,
    pub(in crate::ui) icon: MessageBoxIcon,
    pub(in crate::ui) segments: Vec<MessageSegment>,
    pub(in crate::ui) buttons: Vec<MessageButton>,
    pub(in crate::ui) default_button: Option<&'static str>,
    pub(in crate::ui) check_box: Option<String>,
    pub(in crate::ui) detailed_text: Option<String>,
    pub(in crate::ui) min_width: f32,
    pub(in crate::ui) escape_closes: bool,
}

impl MessageBoxSpec {
    pub(in crate::ui) fn new(
        id: &'static str,
        title: impl Into<String>,
        icon: MessageBoxIcon,
        body: impl Into<String>,
    ) -> Self {
        let (buttons, default_button) = match icon {
            MessageBoxIcon::Question => (
                vec![MessageButton::yes(), MessageButton::no()],
                Some("yes"),
            ),
            _ => (vec![MessageButton::ok()], Some("ok")),
        };
        Self {
            id,
            title: title.into(),
            icon,
            segments: vec![MessageSegment::Text(body.into())],
            buttons,
            default_button,
            check_box: None,
            detailed_text: None,
            min_width: MESSAGE_BOX_DEFAULT_MIN_WIDTH,
            escape_closes: false,
        }
    }

    pub(in crate::ui) fn warning(
        id: &'static str,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self::new(id, title, MessageBoxIcon::Warning, body)
    }

    pub(in crate::ui) fn question(
        id: &'static str,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self::new(id, title, MessageBoxIcon::Question, body)
    }

    pub(in crate::ui) fn information(
        id: &'static str,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self::new(id, title, MessageBoxIcon::Information, body)
    }

    pub(in crate::ui) fn critical(
        id: &'static str,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self::new(id, title, MessageBoxIcon::Critical, body)
    }

    pub(in crate::ui) fn with_buttons(
        mut self,
        buttons: impl IntoIterator<Item = MessageButton>,
    ) -> Self {
        let buttons: Vec<MessageButton> = buttons.into_iter().collect();
        if let Some(default_id) = self.default_button
            && !buttons.iter().any(|button| button.id == default_id)
        {
            self.default_button = (buttons.len() == 1).then(|| buttons[0].id);
        }
        self.buttons = buttons;
        self
    }

    pub(in crate::ui) fn with_default(
        mut self,
        button_id: impl Into<Option<&'static str>>,
    ) -> Self {
        self.default_button = button_id.into();
        self
    }

    pub(in crate::ui) fn with_checkbox(mut self, label: impl Into<String>) -> Self {
        self.check_box = Some(label.into());
        self
    }

    pub(in crate::ui) fn with_details(mut self, details: impl Into<String>) -> Self {
        self.detailed_text = Some(details.into());
        self
    }

    pub(in crate::ui) fn with_segments(
        mut self,
        segments: impl IntoIterator<Item = MessageSegment>,
    ) -> Self {
        self.segments = segments.into_iter().collect();
        self
    }

    pub(in crate::ui) fn with_min_width(mut self, min_width: f32) -> Self {
        self.min_width = min_width;
        self
    }

    pub(in crate::ui) fn with_escape_closes(mut self, escape_closes: bool) -> Self {
        self.escape_closes = escape_closes;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) struct MessageBoxState {
    pub(in crate::ui) checked: bool,
    pub(in crate::ui) details_expanded: bool,
    pub(in crate::ui) focus_applied: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum MessageBoxResult {
    Pending,
    Triggered(&'static str),
    Closed,
}

/// Returns `"Recycle Bin"` on Windows and `"Trash"` on other targets, matching
/// upstream `GuiUtil::trashName()`.
pub(in crate::ui) fn trash_display_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "Recycle Bin"
    } else {
        "Trash"
    }
}

/// Formats the message box window/caption title matching upstream
/// `"<Title> - Prism Launcher <version>"`.
pub(in crate::ui) fn message_viewport_title(title: &str) -> String {
    let title = super::localization::tr(title);
    let trimmed = title.trim();
    if trimmed.is_empty() {
        format!("Prism Launcher {}", env!("CARGO_PKG_VERSION"))
    } else {
        format!("{trimmed} - Prism Launcher {}", env!("CARGO_PKG_VERSION"))
    }
}

/// Paints a crisp vector status icon (`Warning`, `Critical`, `Information`,
/// `Question`) sized at `size × size` pixels using `egui::Painter`.
pub(in crate::ui) fn paint_status_icon(ui: &mut Ui, icon: MessageBoxIcon, size: f32) {
    if icon == MessageBoxIcon::None {
        return;
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let scale = size / STATUS_ICON_SIZE;
    let center = rect.center();

    match icon {
        MessageBoxIcon::None => {}
        MessageBoxIcon::Warning => paint_warning_triangle(painter, rect, size, scale),
        MessageBoxIcon::Critical => {
            let radius = size * 0.45;
            painter.circle_filled(center, radius, Color32::from_rgb(0xE8, 0x11, 0x23));
            let stroke_w = 2.6 * scale;
            let arm = radius * 0.42;
            let stroke = Stroke::new(stroke_w, Color32::WHITE);
            let p1 = center + vec2(-arm, -arm);
            let p2 = center + vec2(arm, arm);
            let p3 = center + vec2(-arm, arm);
            let p4 = center + vec2(arm, -arm);
            painter.line_segment([p1, p2], stroke);
            painter.line_segment([p3, p4], stroke);
            for end in [p1, p2, p3, p4] {
                painter.circle_filled(end, stroke_w * 0.5, Color32::WHITE);
            }
        }
        MessageBoxIcon::Information => {
            let radius = size * 0.45;
            painter.circle_filled(center, radius, Color32::from_rgb(0x00, 0x78, 0xD4));
            painter.circle_filled(
                pos2(center.x, center.y - radius * 0.40),
                size * 0.055,
                Color32::WHITE,
            );
            let stem_half_w = size * 0.052;
            painter.rect_filled(
                egui::Rect::from_min_max(
                    pos2(center.x - stem_half_w, center.y - radius * 0.14),
                    pos2(center.x + stem_half_w, center.y + radius * 0.50),
                ),
                stem_half_w.max(1.0),
                Color32::WHITE,
            );
        }
        MessageBoxIcon::Question => {
            let radius = size * 0.45;
            painter.circle_filled(center, radius, Color32::from_rgb(0x00, 0x78, 0xD4));
            let hook_center = pos2(center.x, center.y - radius * 0.22);
            let hook_r = radius * 0.25;
            let start = 195.0_f32.to_radians();
            let end = 395.0_f32.to_radians();
            let steps = 14;
            let mut points = Vec::with_capacity(steps + 4);
            for i in 0..=steps {
                let angle = start + (end - start) * (i as f32 / steps as f32);
                points.push(hook_center + vec2(angle.cos(), angle.sin()) * hook_r);
            }
            points.push(pos2(center.x + hook_r * 0.22, center.y + radius * 0.02));
            points.push(pos2(center.x, center.y + radius * 0.08));
            points.push(pos2(center.x, center.y + radius * 0.20));
            let stroke_w = 2.8 * scale;
            if let (Some(&first), Some(&last)) = (points.first(), points.last()) {
                painter.add(egui::Shape::line(points, Stroke::new(stroke_w, Color32::WHITE)));
                painter.circle_filled(first, stroke_w * 0.5, Color32::WHITE);
                painter.circle_filled(last, stroke_w * 0.5, Color32::WHITE);
            }
            painter.circle_filled(
                pos2(center.x, center.y + radius * 0.44),
                size * 0.055,
                Color32::WHITE,
            );
        }
    }
}

fn paint_warning_triangle(painter: &egui::Painter, rect: egui::Rect, size: f32, scale: f32) {
    let corner_r = size * 0.10;
    let side = size * 0.72;
    let cx = rect.center().x;
    let cy = rect.center().y + size * 0.02;
    let half_h = side * 0.433_012_7;
    let top = pos2(cx, cy - half_h);
    let right = pos2(cx + side * 0.5, cy + half_h);
    let left = pos2(cx - side * 0.5, cy + half_h);

    let arc_steps = 8;
    let mut points = Vec::with_capacity((arc_steps + 1) * 3);
    for (center, start_deg, end_deg) in [
        (top, -150.0_f32, -30.0_f32),
        (right, -30.0_f32, 90.0_f32),
        (left, 90.0_f32, 210.0_f32),
    ] {
        let start = start_deg.to_radians();
        let end = end_deg.to_radians();
        for i in 0..=arc_steps {
            let angle = start + (end - start) * (i as f32 / arc_steps as f32);
            points.push(center + vec2(angle.cos(), angle.sin()) * corner_r);
        }
    }

    painter.add(egui::Shape::convex_polygon(
        points,
        Color32::from_rgb(0xFF, 0xC8, 0x00),
        Stroke::new(scale.max(1.0), Color32::from_rgb(0xE0, 0xA8, 0x00)),
    ));

    let glyph = Color32::from_rgb(0x1E, 0x1E, 0x1E);
    let stem_w = size * 0.095;
    painter.rect_filled(
        egui::Rect::from_center_size(
            pos2(cx, rect.top() + size * 0.485),
            vec2(stem_w, size * 0.30),
        ),
        (stem_w * 0.5).max(1.0),
        glyph,
    );
    painter.circle_filled(pos2(cx, rect.top() + size * 0.74), size * 0.055, glyph);
}

fn plain_body_text(segments: &[MessageSegment]) -> String {
    let mut out = String::new();
    for segment in segments {
        if let MessageSegment::Text(text) = segment {
            out.push_str(text);
        }
    }
    super::localization::tr(&out).into_owned()
}

fn split_segments_into_lines(segments: &[MessageSegment]) -> Vec<Vec<MessageSegment>> {
    let mut lines = vec![Vec::new()];
    for segment in segments {
        match segment {
            MessageSegment::Text(text) => {
                let text = super::localization::tr(text);
                let mut parts = text.split('\n');
                if let Some(first) = parts.next()
                    && !first.is_empty()
                {
                    lines
                        .last_mut()
                        .expect("at least one line")
                        .push(MessageSegment::Text(first.to_owned()));
                }
                for part in parts {
                    lines.push(Vec::new());
                    if !part.is_empty() {
                        lines
                            .last_mut()
                            .expect("at least one line")
                            .push(MessageSegment::Text(part.to_owned()));
                    }
                }
            }
            MessageSegment::Link { label, url } => {
                lines.last_mut().expect("at least one line").push(MessageSegment::Link {
                    label: super::localization::tr(label).into_owned(),
                    url: url.clone(),
                });
            }
        }
    }
    lines
}

fn render_inline_line(ui: &mut Ui, segments: &[MessageSegment]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut prev_ended_with_space = true;
        for segment in segments {
            match segment {
                MessageSegment::Text(text) => {
                    let starts_punct_or_space = text.starts_with(char::is_whitespace)
                        || text.starts_with(['.', ',', '!', '?', ':', ';', ')']);
                    if !prev_ended_with_space && !starts_punct_or_space {
                        ui.add_space(4.0);
                    }
                    ui.add(egui::Label::new(text.as_str()).selectable(true));
                    prev_ended_with_space = text.ends_with(char::is_whitespace);
                }
                MessageSegment::Link { label, url } => {
                    if !prev_ended_with_space {
                        ui.add_space(4.0);
                    }
                    ui.hyperlink_to(label.as_str(), url.as_str());
                    prev_ended_with_space = false;
                }
            }
        }
    });
}

fn estimate_body_height_with_style(
    style: &egui::Style,
    ctx: &Context,
    spec: &MessageBoxSpec,
    state: &MessageBoxState,
    right_col_w: f32,
) -> f32 {
    let font = egui::TextStyle::Body.resolve(style);
    let row_h = ctx.fonts(|fonts| fonts.row_height(&font));
    let has_links = spec
        .segments
        .iter()
        .any(|segment| matches!(segment, MessageSegment::Link { .. }));
    let text_h = if !has_links {
        let body = plain_body_text(&spec.segments);
        let job = egui::text::LayoutJob::simple(body, font, Color32::WHITE, right_col_w);
        ctx.fonts(|fonts| fonts.layout_job(job)).size().y
    } else {
        let mut chars = 0usize;
        let mut breaks = 1usize;
        for segment in &spec.segments {
            match segment {
                MessageSegment::Text(text) => {
                    chars += text.chars().count();
                    breaks += text.matches('\n').count();
                }
                MessageSegment::Link { label, .. } => {
                    chars += label.chars().count();
                }
            }
        }
        let chars_per_line = (right_col_w / 7.0).max(1.0);
        let wrapped_lines = ((chars as f32 / chars_per_line).ceil() as usize).max(breaks);
        (wrapped_lines as f32) * (row_h + 4.0) * 1.15
    };
    let mut total = text_h.max(if spec.icon == MessageBoxIcon::None { 0.0 } else { STATUS_ICON_SIZE });
    if spec.check_box.is_some() {
        total += 10.0 + 18.0;
    }
    if spec.detailed_text.is_some() {
        total += 8.0 + 26.0;
        if state.details_expanded {
            total += 6.0 + DETAILS_SCROLL_MAX_HEIGHT + 16.0;
        }
    }
    total
}

fn required_footer_width(style: &egui::Style, ctx: &Context, spec: &MessageBoxSpec) -> f32 {
    if spec.buttons.is_empty() {
        return MODAL_HORIZONTAL_MARGIN;
    }
    let font = egui::TextStyle::Button.resolve(style);
    let buttons_w: f32 = ctx.fonts(|fonts| {
        spec.buttons
            .iter()
            .map(|button| {
                let job = egui::text::LayoutJob::simple_singleline(
                    super::localization::tr(button.label.as_ref()).into_owned(),
                    font.clone(),
                    Color32::WHITE,
                );
                let text_w = fonts.layout_job(job).size().x.ceil();
                (text_w + FOOTER_BUTTON_PADDING_X * 2.0).max(FOOTER_BUTTON_MIN_SIZE.x)
            })
            .sum()
    });
    let spacing_w = (spec.buttons.len().saturating_sub(1) as f32) * FOOTER_ITEM_SPACING_X;
    (buttons_w + spacing_w + MODAL_HORIZONTAL_MARGIN + 4.0).ceil()
}

/// Computes compact detached window dimensions matching the message box content
/// (`~[430.0, 175.0]` for typical prompts, growing when wrapped or details expand).
pub(in crate::ui) fn detached_message_box_size(
    ctx: &Context,
    spec: &MessageBoxSpec,
    state: &MessageBoxState,
) -> Vec2 {
    let monitor = ctx.input(|input| input.viewport().monitor_size);
    let max_w = monitor.map_or(640.0, |m| (m.x - 80.0).max(320.0));
    let max_h = monitor.map_or(600.0, |m| (m.y - 98.0).max(240.0));
    let style = ctx.style();
    let footer_req = required_footer_width(&style, ctx, spec);
    let width = spec
        .min_width
        .max(footer_req)
        .max(100.0)
        .min(max_w);
    let icon_offset = if spec.icon == MessageBoxIcon::None {
        0.0
    } else {
        STATUS_ICON_SIZE + BODY_ICON_GAP
    };
    let right_col_w = (width - MODAL_HORIZONTAL_MARGIN - icon_offset).max(120.0);
    let body_h = estimate_body_height_with_style(&style, ctx, spec, state, right_col_w);
    let height = (body_h + 84.0).clamp(140.0, max_h);
    vec2(width, height)
}

fn render_body_row(
    ui: &mut Ui,
    spec: &MessageBoxSpec,
    state: &mut MessageBoxState,
    details_focus: &mut bool,
    details_toggled: &mut bool,
) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = BODY_ICON_GAP;
        if spec.icon != MessageBoxIcon::None {
            paint_status_icon(ui, spec.icon, STATUS_ICON_SIZE);
        }
        let right_w = ui.available_width().max(120.0);
        ui.vertical(|ui| {
            ui.set_width(right_w);
            ui.set_max_width(right_w);

            let has_links = spec
                .segments
                .iter()
                .any(|segment| matches!(segment, MessageSegment::Link { .. }));
            if !has_links {
                let body = plain_body_text(&spec.segments);
                ui.add(egui::Label::new(body).selectable(true).wrap());
            } else {
                for line in split_segments_into_lines(&spec.segments) {
                    if line.is_empty() {
                        ui.add_space(6.0);
                    } else {
                        render_inline_line(ui, &line);
                    }
                }
            }

            if let Some(label) = &spec.check_box {
                ui.add_space(10.0);
                super::widgets::prism_checkbox(ui, &mut state.checked, label);
            }

            if let Some(details) = &spec.detailed_text {
                ui.add_space(8.0);
                let toggle_label = if state.details_expanded {
                    "Hide Details..."
                } else {
                    "Show Details..."
                };
                let toggle_resp = ui.add(
                    egui::Button::new(toggle_label).min_size(vec2(104.0, 24.0)),
                );
                *details_focus = toggle_resp.has_focus();
                if toggle_resp.clicked() {
                    state.details_expanded = !state.details_expanded;
                    *details_toggled = true;
                }
                if state.details_expanded {
                    ui.add_space(6.0);
                    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
                    let border = ui.visuals().widgets.noninteractive.bg_stroke;
                    egui::Frame::new()
                        .fill(base_bg)
                        .stroke(border)
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt((spec.id, "details_scroll"))
                                .max_height(DETAILS_SCROLL_MAX_HEIGHT)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.add(egui::Label::new(details.as_str()).selectable(true).wrap());
                                });
                        });
                }
            }
        });
    });
}

fn win11_focus_color(ctx: &Context, dark_mode: bool) -> Color32 {
    if let Some(theme) = ctx.data(|data| {
        data.get_temp::<super::theme::ResolvedTheme>(Id::new("prism_resolved_theme"))
    }) {
        if theme.uses_windows11_controls()
            && cfg!(target_os = "windows")
            && dark_mode
        {
            Color32::from_rgb(76, 194, 255)
        } else {
            theme.active.highlight
        }
    } else if dark_mode {
        Color32::from_rgb(76, 194, 255)
    } else {
        Color32::from_rgb(0, 120, 212)
    }
}

fn render_footer_buttons(
    ui: &mut Ui,
    spec: &MessageBoxSpec,
    state: &mut MessageBoxState,
    details_focus: bool,
    details_toggled: bool,
    allow_enter: bool,
) -> MessageBoxResult {
    let help_buttons: Vec<&MessageButton> = spec
        .buttons
        .iter()
        .filter(|button| button.role == MessageButtonRole::Help)
        .collect();
    let action_buttons: Vec<&MessageButton> = spec
        .buttons
        .iter()
        .filter(|button| button.role != MessageButtonRole::Help)
        .collect();
    let ordered_actions = super::widgets::platform_button_order(&action_buttons, |button| {
        match button.role {
            MessageButtonRole::Accept => super::widgets::DialogButtonGroup::Accept,
            MessageButtonRole::Destructive => super::widgets::DialogButtonGroup::Destructive,
            MessageButtonRole::Reject => super::widgets::DialogButtonGroup::Reject,
            MessageButtonRole::Help => unreachable!("Help buttons rendered separately"),
        }
    });

    let mut rendered: Vec<(&'static str, Response)> = Vec::with_capacity(spec.buttons.len());
    let mut triggered: Option<&'static str> = None;

    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = FOOTER_ITEM_SPACING_X;
            ui.spacing_mut().button_padding = vec2(FOOTER_BUTTON_PADDING_X, 4.0);
            for button in &help_buttons {
                let resp = ui.add(
                    egui::Button::new(super::localization::tr(button.label.as_ref())).min_size(FOOTER_BUTTON_MIN_SIZE),
                );
                if resp.clicked() {
                    triggered = Some(button.id);
                }
                rendered.push((button.id, resp));
            }

            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 26.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = FOOTER_ITEM_SPACING_X;
                    ui.spacing_mut().button_padding = vec2(FOOTER_BUTTON_PADDING_X, 4.0);
                    for &&button in &ordered_actions {
                        let resp = ui.add(
                            egui::Button::new(super::localization::tr(button.label.as_ref()))
                                .min_size(FOOTER_BUTTON_MIN_SIZE),
                        );
                        if resp.clicked() {
                            triggered = Some(button.id);
                        }
                        rendered.push((button.id, resp));
                    }
                },
            );
        },
    );

    if !ui.is_sizing_pass()
        && !state.focus_applied
        && let Some(default_id) = spec.default_button
        && let Some((_, resp)) = rendered.iter().find(|(id, _)| *id == default_id)
    {
        resp.request_focus();
        state.focus_applied = true;
    }

    let focused_button = rendered
        .iter()
        .find_map(|(id, resp)| resp.has_focus().then_some(*id));
    let focus_color = win11_focus_color(ui.ctx(), ui.visuals().dark_mode);
    for &(id, ref resp) in &rendered {
        if resp.has_focus()
            || (allow_enter && focused_button.is_none() && spec.default_button == Some(id))
        {
            ui.painter().rect_stroke(
                resp.rect,
                CornerRadius::same(4),
                Stroke::new(1.5_f32, focus_color),
                egui::StrokeKind::Inside,
            );
        }
    }

    if let Some(id) = triggered {
        if focused_button.is_some() {
            let _ = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        }
        return MessageBoxResult::Triggered(id);
    }

    if allow_enter
        && !details_toggled
        && !details_focus
        && !ui.ctx().memory(|memory| {
            memory.any_popup_open()
                || memory
                    .top_modal_layer()
                    .is_some_and(|top| top != ui.layer_id())
        })
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
    {
        if let Some(id) = focused_button {
            return MessageBoxResult::Triggered(id);
        }
        if let Some(default_id) = spec.default_button
            && spec.buttons.iter().any(|button| button.id == default_id)
        {
            return MessageBoxResult::Triggered(default_id);
        }
    }

    MessageBoxResult::Pending
}

pub(in crate::ui) fn escape_result_for_spec(spec: &MessageBoxSpec) -> MessageBoxResult {
    if spec.escape_closes {
        MessageBoxResult::Closed
    } else if spec.buttons.iter().any(|button| button.id == "cancel") {
        MessageBoxResult::Triggered("cancel")
    } else if spec.buttons.iter().any(|button| button.id == "no") {
        MessageBoxResult::Triggered("no")
    } else {
        MessageBoxResult::Closed
    }
}

fn show_message_box_inner(
    ui: &mut Ui,
    spec: &MessageBoxSpec,
    state: &mut MessageBoxState,
    handle_escape: bool,
    allow_enter: bool,
    body_overhead: f32,
) -> MessageBoxResult {
    let enabled = ui.is_enabled();
    let icon_offset = if spec.icon == MessageBoxIcon::None {
        0.0
    } else {
        STATUS_ICON_SIZE + BODY_ICON_GAP
    };
    let right_col_w = (ui.available_width() - icon_offset).max(120.0);
    let max_body_h = (ui.ctx().screen_rect().height() - body_overhead).max(180.0);
    let estimated_h = estimate_body_height_with_style(ui.style(), ui.ctx(), spec, state, right_col_w);

    let mut details_focus = false;
    let mut details_toggled = false;
    if estimated_h > max_body_h {
        egui::ScrollArea::vertical()
            .id_salt((spec.id, "body_scroll"))
            .max_height(max_body_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                render_body_row(ui, spec, state, &mut details_focus, &mut details_toggled);
            });
    } else {
        render_body_row(ui, spec, state, &mut details_focus, &mut details_toggled);
    }

    ui.add_space(16.0);
    let footer_result = render_footer_buttons(
        ui,
        spec,
        state,
        details_focus,
        details_toggled,
        allow_enter && enabled,
    );
    if footer_result != MessageBoxResult::Pending {
        return footer_result;
    }

    if handle_escape
        && enabled
        && !ui.ctx().memory(|memory| {
            memory.any_popup_open()
                || memory
                    .top_modal_layer()
                    .is_some_and(|top| top != ui.layer_id())
        })
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        return escape_result_for_spec(spec);
    }

    MessageBoxResult::Pending
}

pub(in crate::ui) fn show_message_box_contents(
    ui: &mut Ui,
    spec: &MessageBoxSpec,
    state: &mut MessageBoxState,
) -> MessageBoxResult {
    show_message_box_inner(ui, spec, state, true, true, 84.0)
}

pub(in crate::ui) fn show_embedded_message_modal(
    ctx: &Context,
    artwork: &mut Artwork,
    root: &Path,
    spec: &MessageBoxSpec,
    state: &mut MessageBoxState,
) -> MessageBoxResult {
    show_embedded_message_modal_with_enabled(ctx, artwork, root, spec, state, true)
}

pub(in crate::ui) fn show_embedded_message_modal_with_enabled(
    ctx: &Context,
    artwork: &mut Artwork,
    root: &Path,
    spec: &MessageBoxSpec,
    state: &mut MessageBoxState,
    enabled: bool,
) -> MessageBoxResult {
    let available = ctx.screen_rect().size();
    let style = ctx.style();
    let footer_req = required_footer_width(&style, ctx, spec);
    let width = spec
        .min_width
        .max(footer_req)
        .max(100.0)
        .min((available.x - 40.0).max(160.0));
    let dark = style.visuals.dark_mode;
    let theme = super::theme::ResolvedTheme::from_ctx(ctx);
    let modal_fill = style.visuals.window_fill;
    let modal_stroke = style.visuals.window_stroke;
    let backdrop = if dark {
        Color32::from_black_alpha(180)
    } else {
        Color32::from_black_alpha(110)
    };
    let titlebar_fill = theme.active.alternate_base;

    let modal_frame = egui::Frame::new()
        .fill(modal_fill)
        .stroke(modal_stroke)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::ZERO);
    let modal_area = egui::Modal::default_area(Id::new(spec.id))
        .constrain(true)
        .interactable(enabled);

    let modal = super::widgets::show_modal_with_enabled(
        ctx,
        Id::new(spec.id),
        modal_area,
        Some(backdrop),
        Some(modal_frame),
        enabled,
        |ui| {
            if !enabled {
                ui.disable();
            }
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;

            let mut close_clicked = false;
            let mut close_has_focus = false;
            egui::Frame::new()
                .fill(titlebar_fill)
                .corner_radius(CornerRadius {
                    nw: 8,
                    ne: 8,
                    sw: 0,
                    se: 0,
                })
                .inner_margin(Margin::ZERO)
                .show(ui, |ui| {
                    ui.allocate_ui_with_layout(
                        vec2(width, 32.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(12.0);
                            artwork.instance_icon(ui, root, "prismlauncher", 16.0);
                            ui.add_space(8.0);
                            let close_w = 36.0;
                            let title_w = (ui.available_width() - close_w - 6.0).max(40.0);
                            let caption = message_viewport_title(&spec.title);
                            ui.allocate_ui_with_layout(
                                vec2(title_w, 32.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(RichText::new(caption).size(12.0))
                                            .truncate(),
                                    );
                                },
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (close_rect, close_resp) =
                                    ui.allocate_exact_size(vec2(close_w, 32.0), Sense::click());
                                close_resp.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        true,
                                        "Close",
                                    )
                                });
                                close_has_focus = close_resp.has_focus();
                                let hovered = close_resp.hovered();
                                if hovered {
                                    ui.painter().rect_filled(
                                        close_rect,
                                        CornerRadius {
                                            nw: 0,
                                            ne: 8,
                                            sw: 0,
                                            se: 0,
                                        },
                                        Color32::from_rgb(0xE8, 0x11, 0x23),
                                    );
                                }
                                if close_has_focus {
                                    ui.painter().rect_stroke(
                                        close_rect.shrink(1.5),
                                        CornerRadius {
                                            nw: 0,
                                            ne: 6,
                                            sw: 0,
                                            se: 0,
                                        },
                                        Stroke::new(1.5_f32, win11_focus_color(ui.ctx(), dark)),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                let x_color = if hovered {
                                    Color32::WHITE
                                } else {
                                    ui.visuals().text_color()
                                };
                                let c = close_rect.center();
                                let d = 4.2_f32;
                                let p = ui.painter();
                                p.line_segment(
                                    [c + vec2(-d, -d), c + vec2(d, d)],
                                    Stroke::new(1.25_f32, x_color),
                                );
                                p.line_segment(
                                    [c + vec2(-d, d), c + vec2(d, -d)],
                                    Stroke::new(1.25_f32, x_color),
                                );
                                close_clicked = close_resp.clicked();
                            });
                        },
                    );
                });

            let allow_footer_enter = enabled && !close_clicked && !close_has_focus;
            let body_res = egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 14))
                .show(ui, |ui| {
                    show_message_box_inner(ui, spec, state, false, allow_footer_enter, 140.0)
                })
                .inner;

            if enabled
                && (close_clicked
                    || (close_has_focus
                        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))))
            {
                let _ = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                escape_result_for_spec(spec)
            } else if body_res != MessageBoxResult::Pending {
                body_res
            } else {
                MessageBoxResult::Pending
            }
        });

    if modal.inner != MessageBoxResult::Pending {
        modal.inner
    } else if enabled && super::widgets::dialog_escape(ctx, &modal) {
        escape_result_for_spec(spec)
    } else {
        MessageBoxResult::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_event(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click_events(pos: Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    fn run_contents(
        ctx: &Context,
        spec: &MessageBoxSpec,
        state: &mut MessageBoxState,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, MessageBoxResult) {
        let mut result = MessageBoxResult::Pending;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 360.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    result = show_message_box_contents(ui, spec, state);
                });
            },
        );
        (output, result)
    }

    fn find_text_rect(output: &egui::FullOutput, needle: &str) -> Result<egui::Rect> {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == needle => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                }
                _ => None,
            })
            .with_context(|| format!("Missing text shape '{needle}'"))
    }

    fn find_text_row_rects(output: &egui::FullOutput, needle: &str) -> Result<Vec<egui::Rect>> {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == needle => Some(
                    text.galley
                        .rows
                        .iter()
                        .map(|row| row.rect.translate(text.pos.to_vec2()))
                        .collect(),
                ),
                _ => None,
            })
            .with_context(|| format!("Missing text shape '{needle}'"))
    }

    fn find_button_rect(output: &egui::FullOutput, label: &str) -> Result<egui::Rect> {
        let text_rect = find_text_rect(output, label)?;
        let center = text_rect.center();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.rect.contains(center) && rect.rect.height() < 60.0 =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .with_context(|| format!("Missing button background rect for '{label}'"))
    }

    #[test]
    fn confirm_deletion_layout_places_warning_icon_left_of_text_and_no_right_of_yes_on_windows()
    -> Result<()> {
        let body = "You are about to delete \"Dawn 1.21.11\".\nThis may be permanent and will completely delete the instance.\n\nAre you sure?";
        let spec = MessageBoxSpec::warning("confirm_deletion", "Confirm Deletion", body)
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("no");
        let mut state = MessageBoxState::default();
        let ctx = Context::default();

        let _ = run_contents(&ctx, &spec, &mut state, vec![]);
        let (output, _) = run_contents(&ctx, &spec, &mut state, vec![]);

        let text_rect = find_text_rect(&output, body)?;
        let yes_rect = find_button_rect(&output, "Yes")?;
        let no_rect = find_button_rect(&output, "No")?;

        if cfg!(target_os = "macos") {
            assert!(yes_rect.center().x > no_rect.center().x);
        } else {
            assert!(yes_rect.center().x < no_rect.center().x);
        }

        let warning_fill = Color32::from_rgb(0xFF, 0xC8, 0x00);
        let icon_rect = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Path(path) if path.fill == warning_fill => {
                    Some(path.visual_bounding_rect())
                }
                _ => None,
            })
            .context("Missing golden-yellow warning triangle shape")?;
        assert!(icon_rect.right() < text_rect.left());
        assert!(icon_rect.width() >= 24.0 && icon_rect.height() >= 24.0);

        let gap_top = text_rect.bottom();
        let gap_bottom = yes_rect.top().min(no_rect.top());
        let has_separator = output.shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, .. } => {
                let y0 = points[0].y;
                let y1 = points[1].y;
                (y0 - y1).abs() < 1.5
                    && (points[1].x - points[0].x).abs() > 80.0
                    && y0 > gap_top
                    && y0 < gap_bottom
            }
            egui::Shape::Path(path) if path.points.len() == 2 => {
                let y0 = path.points[0].y;
                let y1 = path.points[1].y;
                (y0 - y1).abs() < 1.5
                    && (path.points[1].x - path.points[0].x).abs() > 80.0
                    && y0 > gap_top
                    && y0 < gap_bottom
            }
            egui::Shape::Rect(rect) => {
                rect.rect.height() <= 2.5
                    && rect.rect.width() > 80.0
                    && rect.rect.center().y > gap_top
                    && rect.rect.center().y < gap_bottom
            }
            _ => false,
        });
        assert!(
            !has_separator,
            "Message box must not draw a separator above footer buttons"
        );

        let (hover_out, _) = run_contents(
            &ctx,
            &spec,
            &mut state,
            vec![egui::Event::PointerMoved(text_rect.center())],
        );
        assert_eq!(hover_out.platform_output.cursor_icon, egui::CursorIcon::Text);
        Ok(())
    }

    #[test]
    fn default_button_gets_initial_focus_and_enter_triggers_safe_default() -> Result<()> {
        let spec = MessageBoxSpec::warning(
            "confirm_deletion",
            "Confirm Deletion",
            "Delete this instance?",
        )
        .with_buttons([MessageButton::yes(), MessageButton::no()])
        .with_default("no");
        let mut state = MessageBoxState::default();
        let ctx = Context::default();

        let _ = run_contents(&ctx, &spec, &mut state, vec![]);
        let (frame2, result2) = run_contents(&ctx, &spec, &mut state, vec![]);
        assert_eq!(result2, MessageBoxResult::Pending);
        assert!(state.focus_applied);

        let no_rect = find_button_rect(&frame2, "No")?;
        let focus_stroke_color = if ctx.style().visuals.dark_mode {
            Color32::from_rgb(76, 194, 255)
        } else {
            Color32::from_rgb(0, 120, 212)
        };
        let has_focus_outline = frame2.shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Rect(rect) => {
                rect.stroke.color == focus_stroke_color
                    && rect.stroke.width >= 1.4
                    && rect.rect.center().distance(no_rect.center()) < 2.0
            }
            _ => false,
        });
        assert!(
            has_focus_outline,
            "Default 'No' button must render Win11 accent focus outline"
        );

        let (_, enter_result) = run_contents(
            &ctx,
            &spec,
            &mut state,
            vec![key_event(egui::Key::Enter, true), key_event(egui::Key::Enter, false)],
        );
        assert_eq!(enter_result, MessageBoxResult::Triggered("no"));
        Ok(())
    }

    #[test]
    fn escape_triggers_reject_button_or_close() {
        let cancel_spec = MessageBoxSpec::warning("cancel_box", "Confirm", "Save changes?")
            .with_buttons([
                MessageButton::yes(),
                MessageButton::no(),
                MessageButton::cancel(),
            ])
            .with_default("no");
        let mut state = MessageBoxState::default();
        let ctx = Context::default();
        let _ = run_contents(&ctx, &cancel_spec, &mut state, vec![]);
        let (_, res) = run_contents(
            &ctx,
            &cancel_spec,
            &mut state,
            vec![key_event(egui::Key::Escape, true)],
        );
        assert_eq!(res, MessageBoxResult::Triggered("cancel"));

        let no_spec = MessageBoxSpec::warning("no_box", "Confirm", "Delete?")
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("no");
        let mut state = MessageBoxState::default();
        let ctx = Context::default();
        let _ = run_contents(&ctx, &no_spec, &mut state, vec![]);
        let (_, res) = run_contents(
            &ctx,
            &no_spec,
            &mut state,
            vec![key_event(egui::Key::Escape, true)],
        );
        assert_eq!(res, MessageBoxResult::Triggered("no"));

        let ok_spec = MessageBoxSpec::information("ok_box", "Info", "All set.");
        let mut state = MessageBoxState::default();
        let ctx = Context::default();
        let _ = run_contents(&ctx, &ok_spec, &mut state, vec![]);
        let (_, res) = run_contents(
            &ctx,
            &ok_spec,
            &mut state,
            vec![key_event(egui::Key::Escape, true)],
        );
        assert_eq!(res, MessageBoxResult::Closed);
    }

    #[test]
    fn selectable_label_and_link_segments_render_without_clipping() -> Result<()> {
        let spec = MessageBoxSpec::information("upload_done", "Upload finished", "")
            .with_segments([
                MessageSegment::Text("First paragraph.\n\nThe ".into()),
                MessageSegment::Link {
                    label: "link to the uploaded log".into(),
                    url: "https://mclo.gs/example".into(),
                },
                MessageSegment::Text(" has been placed in your clipboard.".into()),
            ])
            .with_checkbox("Remember my choice")
            .with_details("Line 1\nLine 2\nLine 3");
        let mut state = MessageBoxState::default();
        let ctx = Context::default();

        let _ = run_contents(&ctx, &spec, &mut state, vec![]);
        let (frame2, _) = run_contents(&ctx, &spec, &mut state, vec![]);

        let link_rows = find_text_row_rects(&frame2, "link to the uploaded log")?;
        let suffix_rows = find_text_row_rects(&frame2, " has been placed in your clipboard.")?;
        let bounds = egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 360.0));
        for link_row in &link_rows {
            assert!(bounds.contains_rect(*link_row), "Link row clipped: {link_row:?}");
            for suffix_row in &suffix_rows {
                assert!(bounds.contains_rect(*suffix_row), "Suffix row clipped: {suffix_row:?}");
                let overlap = link_row.intersect(*suffix_row);
                assert!(
                    !overlap.is_positive(),
                    "Link row {link_row:?} and suffix row {suffix_row:?} must not overlap"
                );
            }
        }

        let checkbox_rect = find_text_rect(&frame2, "Remember my choice")?;
        let (_, cb_res) =
            run_contents(&ctx, &spec, &mut state, click_events(checkbox_rect.center()));
        assert_eq!(cb_res, MessageBoxResult::Pending);
        assert!(state.checked);

        let show_details_rect = find_text_rect(&frame2, "Show Details...")?;
        let (_, details_res) = run_contents(
            &ctx,
            &spec,
            &mut state,
            click_events(show_details_rect.center()),
        );
        assert_eq!(details_res, MessageBoxResult::Pending);
        assert!(state.details_expanded);
        let (after_details, _) = run_contents(&ctx, &spec, &mut state, vec![]);
        find_text_rect(&after_details, "Hide Details...")?;
        find_text_rect(&after_details, "Line 1\nLine 2\nLine 3")?;
        Ok(())
    }

    #[test]
    fn embedded_modal_renders_caption_strip_help_left_and_caches_app_icon() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut artwork = Artwork::new(&ctx);

        let first_icon = artwork.app_window_icon().context("Missing app icon")?;
        let second_icon = artwork.app_window_icon().context("Missing cached app icon")?;
        assert_eq!((first_icon.width, first_icon.height), (64, 64));
        assert_eq!(first_icon.rgba.len(), 64 * 64 * 4);
        assert!(Arc::ptr_eq(&first_icon, &second_icon));

        let spec = MessageBoxSpec::question("embedded_q", "No Java version selected", "Proceed?")
            .with_buttons([
                MessageButton::yes(),
                MessageButton::no(),
                MessageButton::help(),
            ])
            .with_default("no");
        let mut state = MessageBoxState::default();

        let mut render_modal = |events: Vec<egui::Event>| {
            let mut result = MessageBoxResult::Pending;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    result =
                        show_embedded_message_modal(ctx, &mut artwork, root.path(), &spec, &mut state);
                },
            );
            (output, result)
        };

        let _ = render_modal(vec![]);
        let (output, _) = render_modal(vec![]);
        let expected_title = message_viewport_title("No Java version selected");
        find_text_rect(&output, &expected_title)?;
        let help_rect = find_button_rect(&output, "Help")?;
        let yes_rect = find_button_rect(&output, "Yes")?;
        let no_rect = find_button_rect(&output, "No")?;
        assert!(help_rect.right() < yes_rect.left().min(no_rect.left()));

        let (_, esc_result) = render_modal(vec![key_event(egui::Key::Escape, true)]);
        assert_eq!(esc_result, MessageBoxResult::Triggered("no"));

        // Clicking the caption close button [x] triggers the same safe reject/close semantics.
        let caption_rect = find_text_rect(&output, &expected_title)?;
        let close_pos = pos2(output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, .. }
                if (points[0].y - caption_rect.center().y).abs() < 12.0 =>
            {
                Some((points[0].x + points[1].x) * 0.5)
            }
            _ => None,
        }).next().context("Missing caption close X")?, caption_rect.center().y);
        let (_, close_btn_res) = render_modal(click_events(close_pos));
        assert_eq!(close_btn_res, MessageBoxResult::Triggered("no"));

        assert_eq!(
            trash_display_name(),
            if cfg!(target_os = "windows") {
                "Recycle Bin"
            } else {
                "Trash"
            }
        );

        // Verify all vector status icons and bounded ScrollArea fallback render cleanly.
        let long_body = (0..60).map(|i| format!("Stack trace line {i}")).collect::<Vec<_>>().join("\n");
        for icon in [
            MessageBoxIcon::Information,
            MessageBoxIcon::Warning,
            MessageBoxIcon::Critical,
            MessageBoxIcon::Question,
            MessageBoxIcon::None,
        ] {
            let tall_spec = MessageBoxSpec::new("tall", "Details", icon, long_body.clone());
            let mut tall_state = MessageBoxState::default();
            let _ = run_contents(&ctx, &tall_spec, &mut tall_state, vec![]);
            let (tall_out, _) = run_contents(&ctx, &tall_spec, &mut tall_state, vec![]);
            let expected_btn = if icon == MessageBoxIcon::Question {
                "Yes"
            } else {
                "OK"
            };
            let btn_rect = find_button_rect(&tall_out, expected_btn)?;
            assert!(
                btn_rect.bottom() <= 360.0,
                "Bounded ScrollArea must keep footer buttons inside viewport for {icon:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn caption_close_button_focus_enter_triggers_escape_not_default() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut artwork = Artwork::new(&ctx);

        let spec = MessageBoxSpec::question("close_focus_yn", "Confirm", "Proceed with default yes?")
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("yes");
        let mut state = MessageBoxState::default();

        let mut render_modal = |events: Vec<egui::Event>| {
            let mut result = MessageBoxResult::Pending;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    result =
                        show_embedded_message_modal(ctx, &mut artwork, root.path(), &spec, &mut state);
                },
            );
            (output, result)
        };

        let _ = render_modal(vec![]);
        let (frame2, _) = render_modal(vec![]);
        let yes_rect = find_button_rect(&frame2, "Yes")?;
        let no_rect = find_button_rect(&frame2, "No")?;

        // Press Tab until focus leaves footer buttons onto the caption [x] close button.
        for _ in 0..4 {
            let (tab_out, _) = render_modal(vec![
                key_event(egui::Key::Tab, true),
                key_event(egui::Key::Tab, false),
            ]);
            let focus_on_footer = tab_out.shapes.iter().any(|shape| match &shape.shape {
                egui::Shape::Rect(rect) => {
                    rect.stroke.width >= 1.4
                        && (rect.rect.center().distance(yes_rect.center()) < 2.0
                            || rect.rect.center().distance(no_rect.center()) < 2.0)
                }
                _ => false,
            });
            if !focus_on_footer {
                break;
            }
        }

        let (_, enter_res) = render_modal(vec![
            key_event(egui::Key::Enter, true),
            key_event(egui::Key::Enter, false),
        ]);
        assert_eq!(enter_res, MessageBoxResult::Triggered("no"));

        // Same check on an OK-only modal: Enter on focused [x] returns Closed, not Triggered("ok").
        let ok_spec = MessageBoxSpec::information("close_focus_ok", "Info", "Notice");
        let mut ok_state = MessageBoxState::default();
        let ctx_ok = Context::default();
        let mut render_ok = |events: Vec<egui::Event>| {
            let mut result = MessageBoxResult::Pending;
            let output = ctx_ok.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    result = show_embedded_message_modal(
                        ctx,
                        &mut artwork,
                        root.path(),
                        &ok_spec,
                        &mut ok_state,
                    );
                },
            );
            (output, result)
        };
        let _ = render_ok(vec![]);
        let _ = render_ok(vec![]);
        let _ = render_ok(vec![
            key_event(egui::Key::Tab, true),
            key_event(egui::Key::Tab, false),
        ]);
        let (_, ok_enter_res) = render_ok(vec![
            key_event(egui::Key::Enter, true),
            key_event(egui::Key::Enter, false),
        ]);
        assert_eq!(ok_enter_res, MessageBoxResult::Closed);
        Ok(())
    }

    #[test]
    fn escape_closes_overrides_reject_buttons_and_returns_closed() -> Result<()> {
        let spec = MessageBoxSpec::question("rename_folder", "Rename instance folder", "Rename folder?")
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("no")
            .with_escape_closes(true);

        // Detached / direct content Escape
        let ctx = Context::default();
        let mut state = MessageBoxState::default();
        let _ = run_contents(&ctx, &spec, &mut state, vec![]);
        let (_, contents_esc) =
            run_contents(&ctx, &spec, &mut state, vec![key_event(egui::Key::Escape, true)]);
        assert_eq!(contents_esc, MessageBoxResult::Closed);

        // Detached viewport close path uses escape_result_for_spec
        assert_eq!(escape_result_for_spec(&spec), MessageBoxResult::Closed);

        // Embedded modal Escape and caption [x] close
        let root = tempfile::tempdir()?;
        let embed_ctx = Context::default();
        let mut artwork = Artwork::new(&embed_ctx);
        let mut embed_state = MessageBoxState::default();
        let render_modal = |artwork: &mut Artwork, state: &mut MessageBoxState, events: Vec<egui::Event>| {
            let mut result = MessageBoxResult::Pending;
            let output = embed_ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    result = show_embedded_message_modal(ctx, artwork, root.path(), &spec, state);
                },
            );
            (output, result)
        };
        let _ = render_modal(&mut artwork, &mut embed_state, vec![]);
        let _ = render_modal(&mut artwork, &mut embed_state, vec![]);
        let (_, embed_esc) =
            render_modal(&mut artwork, &mut embed_state, vec![key_event(egui::Key::Escape, true)]);
        assert_eq!(embed_esc, MessageBoxResult::Closed);

        let mut close_state = MessageBoxState::default();
        let _ = render_modal(&mut artwork, &mut close_state, vec![]);
        let (modal_out, _) = render_modal(&mut artwork, &mut close_state, vec![]);
        let modal_rect = modal_out
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Rect(rect)
                    if rect.rect.width() >= 400.0
                        && rect.rect.height() >= 100.0
                        && rect.corner_radius == CornerRadius::same(8) =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .context("Missing embedded message modal rect")?;
        let close_pos = pos2(modal_rect.right() - 18.0, modal_rect.top() + 16.0);
        let (_, close_click) = render_modal(&mut artwork, &mut close_state, click_events(close_pos));
        assert_eq!(close_click, MessageBoxResult::Closed);
        Ok(())
    }

    #[test]
    fn long_three_and_four_button_footers_fit_inside_modal_without_clipping() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut artwork = Artwork::new(&ctx);

        let three_btn_spec = MessageBoxSpec::warning(
            "confirm_mod_dependencies",
            "Confirm toggle",
            "Do you want to automatically apply these related changes?",
        )
        .with_buttons([
            MessageButton::custom("yes", "Toggle Required Mods", MessageButtonRole::Accept),
            MessageButton::custom("no", "Only Toggle Selected", MessageButtonRole::Reject),
            MessageButton::cancel(),
        ])
        .with_default("no");

        let four_btn_spec = MessageBoxSpec::warning(
            "install_loader_conflict",
            "Installing a second loader",
            "What would you like to do with Fabric Loader?",
        )
        .with_buttons([
            MessageButton::custom("keep", "Keep it", MessageButtonRole::Accept),
            MessageButton::custom("disable", "Disable it", MessageButtonRole::Reject),
            MessageButton::custom("uninstall", "Uninstall it", MessageButtonRole::Destructive),
            MessageButton::cancel(),
        ])
        .with_default("cancel");

        let overlong_three_btn_spec = MessageBoxSpec::warning(
            "overlong_footer",
            "Confirm action",
            "Choose an action.",
        )
        .with_buttons([
            MessageButton::custom("yes", "Toggle Required Mods & Dependencies", MessageButtonRole::Accept),
            MessageButton::custom("no", "Only Toggle Selected Mods", MessageButtonRole::Reject),
            MessageButton::cancel(),
        ])
        .with_default("cancel");

        for (spec, labels, expect_wider_than_default) in [
            (
                &three_btn_spec,
                vec!["Toggle Required Mods", "Only Toggle Selected", "Cancel"],
                false,
            ),
            (
                &four_btn_spec,
                vec!["Keep it", "Disable it", "Uninstall it", "Cancel"],
                false,
            ),
            (
                &overlong_three_btn_spec,
                vec!["Toggle Required Mods & Dependencies", "Only Toggle Selected Mods", "Cancel"],
                true,
            ),
        ] {
            let mut state = MessageBoxState::default();
            let mut render_modal = |state: &mut MessageBoxState| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                        ..Default::default()
                    },
                    |ctx| {
                        let _ = show_embedded_message_modal(
                            ctx,
                            &mut artwork,
                            root.path(),
                            spec,
                            state,
                        );
                    },
                )
            };

            let _ = render_modal(&mut state);
            let output = render_modal(&mut state);
            let modal_rect = output
                .shapes
                .iter()
                .find_map(|item| match &item.shape {
                    egui::Shape::Rect(rect)
                        if rect.rect.width() >= 160.0
                            && rect.rect.height() >= 80.0
                            && rect.corner_radius == CornerRadius::same(8) =>
                    {
                        Some(rect.rect)
                    }
                    _ => None,
                })
                .context("Missing embedded message modal rect")?;

            let mut rects = Vec::with_capacity(labels.len());
            for label in &labels {
                let rect = find_button_rect(&output, label)?;
                assert!(
                    rect.left() >= modal_rect.left() + 14.0,
                    "Button '{label}' clipped on left: btn={rect:?}, modal={modal_rect:?}"
                );
                assert!(
                    rect.right() <= modal_rect.right() - 14.0,
                    "Button '{label}' clipped on right: btn={rect:?}, modal={modal_rect:?}"
                );
                rects.push((*label, rect));
            }
            for i in 0..rects.len() {
                for j in (i + 1)..rects.len() {
                    let (la, ra) = &rects[i];
                    let (lb, rb) = &rects[j];
                    assert!(
                        !ra.intersect(*rb).is_positive(),
                        "Buttons '{la}' ({ra:?}) and '{lb}' ({rb:?}) must not overlap"
                    );
                    assert!(
                        (ra.center().y - rb.center().y).abs() < 2.0,
                        "Buttons '{la}' and '{lb}' must remain on one row"
                    );
                }
            }

            let detached = detached_message_box_size(&ctx, spec, &state);
            let inner_modal_w = modal_rect.width() - 2.0;
            if expect_wider_than_default {
                assert!(
                    inner_modal_w > MESSAGE_BOX_DEFAULT_MIN_WIDTH,
                    "Overlong footer must expand embedded modal past default 430px, got {inner_modal_w}"
                );
                assert!(
                    detached.x > MESSAGE_BOX_DEFAULT_MIN_WIDTH,
                    "Overlong footer must expand detached modal past default 430px, got {}",
                    detached.x
                );
            }
            assert!(
                detached.x >= inner_modal_w,
                "Detached width ({}) must be at least embedded footer-expanded width ({inner_modal_w})",
                detached.x
            );
        }
        Ok(())
    }

    #[test]
    fn smaller_explicit_min_width_override_is_respected() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut artwork = Artwork::new(&ctx);
        let spec = MessageBoxSpec::information("narrow_prompt", "Info", "Short.")
            .with_min_width(240.0);
        let mut state = MessageBoxState::default();

        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                let _ = show_embedded_message_modal(ctx, &mut artwork, root.path(), &spec, &mut state);
            },
        );
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                let _ = show_embedded_message_modal(ctx, &mut artwork, root.path(), &spec, &mut state);
            },
        );
        let modal_rect = output
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Rect(rect)
                    if rect.rect.width() >= 160.0
                        && rect.rect.height() >= 80.0
                        && rect.corner_radius == CornerRadius::same(8) =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .context("Missing embedded message modal rect")?;
        let inner_modal_w = modal_rect.width() - 2.0;
        assert!(
            (inner_modal_w - 240.0).abs() < 1.0,
            "Expected explicit 240px modal width, got {inner_modal_w}"
        );

        let detached = detached_message_box_size(&ctx, &spec, &state);
        assert!(
            (detached.x - 240.0).abs() < 2.0,
            "Expected explicit 240px detached width, got {}",
            detached.x
        );
        Ok(())
    }
}
