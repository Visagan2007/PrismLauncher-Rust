use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Rect, Response, Sense, Stroke, StrokeKind, Ui,
    Vec2, pos2, vec2,
};

pub struct ProjectItemResponse {
    pub row: Response,
    pub checkbox_clicked: bool,
    #[cfg(test)]
    pub checkbox_rect: Option<Rect>,
}

pub(super) const PROJECT_ROW_HEIGHT: f32 = 58.0;

pub struct ProjectItem<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub icon: Option<&'a egui::TextureHandle>,
    pub placeholder: Option<&'a egui::TextureHandle>,
    pub icon_size: Vec2,
    pub selected: bool,
    pub checkable: bool,
    pub checked: bool,
    pub installed: bool,
    pub multiline_description: bool,
    pub sharp_selection: bool,
    pub alternate_row: bool,
    pub height: f32,
}

impl<'a> ProjectItem<'a> {
    pub fn new(
        title: &'a str,
        description: &'a str,
        icon: Option<&'a egui::TextureHandle>,
        icon_size: Vec2,
        selected: bool,
    ) -> Self {
        Self {
            title,
            description,
            icon,
            placeholder: None,
            icon_size,
            selected,
            checkable: false,
            checked: false,
            installed: false,
            multiline_description: false,
            sharp_selection: false,
            alternate_row: false,
            height: PROJECT_ROW_HEIGHT,
        }
    }

    pub fn with_placeholder(mut self, placeholder: Option<&'a egui::TextureHandle>) -> Self {
        self.placeholder = placeholder;
        self
    }

    pub fn with_checkbox(mut self, checked: bool) -> Self {
        self.checkable = true;
        self.checked = checked;
        self
    }

    pub fn with_installed(mut self, installed: bool) -> Self {
        self.installed = installed;
        self
    }

    pub fn with_multiline_description(mut self, multiline: bool) -> Self {
        self.multiline_description = multiline;
        self
    }

    pub fn with_sharp_selection(mut self, sharp: bool) -> Self {
        self.sharp_selection = sharp;
        self
    }

    pub fn with_alternate_row(mut self, alternate: bool) -> Self {
        self.alternate_row = alternate;
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        self.show_interactive(ui).row
    }

    pub fn show_interactive(self, ui: &mut Ui) -> ProjectItemResponse {
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(vec2(width, self.height), Sense::click());

        super::accessibility::selectable(
            &response,
            egui::accesskit::Role::ListBoxOption,
            self.title,
            self.selected,
        );
        response.ctx.accesskit_node_builder(response.id, |node| {
            node.set_description(self.description.chars().take(512).collect::<String>());
        });
        if response.clicked() {
            response.request_focus();
        }

        let cb_rect = self.checkable.then(|| {
            let cb_size = 14.0_f32;
            let cb_x = rect.min.x + 8.0;
            let cb_y = rect.center().y - cb_size * 0.5;
            Rect::from_min_size(pos2(cb_x, cb_y), vec2(cb_size, cb_size))
        });
        let cb_hit_rect = cb_rect.map(|r| r.expand(5.0));
        let checkbox_response = cb_hit_rect.map(|hit| {
            let ctx = ui.ctx().clone();
            ctx.with_accessibility_parent(response.id, || {
                let checkbox = ui.interact(hit, response.id.with("checkbox"), Sense::click());
                checkbox.widget_info(|| egui::WidgetInfo::selected(
                    egui::WidgetType::Checkbox, checkbox.enabled(), self.checked, self.title,
                ));
                checkbox
            })
        });
        let checkbox_clicked = checkbox_response.as_ref().is_some_and(Response::clicked)
            || response.clicked()
            && cb_hit_rect.is_some_and(|hit| {
                response
                    .interact_pointer_pos()
                    .is_some_and(|pos| hit.contains(pos))
            });

        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            let visuals = ui.visuals();

            // Qt ProjectItemDelegate dims unselected + unchecked installed items to 0.4 opacity
            let alpha = if self.installed && !self.selected && !self.checked {
                0.4_f32
            } else {
                1.0_f32
            };

            let corner_radius = if self.sharp_selection { 0.0 } else { 4.0 };
            if self.selected {
                painter.rect_filled(rect, corner_radius, visuals.selection.bg_fill);
            } else if response.hovered() {
                painter.rect_filled(rect, corner_radius, visuals.widgets.hovered.bg_fill);
            } else if self.alternate_row {
                painter.rect_filled(rect, corner_radius, visuals.faint_bg_color);
            }

            super::accessibility::paint_focus(ui, &response);
            if let Some(checkbox) = &checkbox_response {
                super::accessibility::paint_focus(ui, checkbox);
            }
            if let Some(cb_rect) = cb_rect {
                let cb_hovered = cb_hit_rect.is_some_and(|hit| ui.rect_contains_pointer(hit));
                let widget_vis = if cb_hovered {
                    &visuals.widgets.hovered
                } else {
                    &visuals.widgets.inactive
                };
                painter.rect(
                    cb_rect,
                    2.0,
                    if self.checked {
                        visuals.selection.bg_fill
                    } else {
                        visuals.extreme_bg_color
                    },
                    Stroke::new(1.0_f32, widget_vis.bg_stroke.color),
                    StrokeKind::Inside,
                );
                if self.checked {
                    let check_color = visuals.selection.stroke.color;
                    let p0 = pos2(cb_rect.min.x + 3.0, cb_rect.center().y + 0.5);
                    let p1 = pos2(cb_rect.center().x - 0.5, cb_rect.max.y - 3.5);
                    let p2 = pos2(cb_rect.max.x - 3.0, cb_rect.min.y + 3.5);
                    painter.line_segment([p0, p1], Stroke::new(1.8_f32, check_color));
                    painter.line_segment([p1, p2], Stroke::new(1.8_f32, check_color));
                }
            }

            // Left icon area: centered vertically in the row
            let icon_w = self.icon_size.x;
            let icon_h = self.icon_size.y;
            let icon_x = cb_rect
                .map(|r| r.max.x + 8.0)
                .unwrap_or_else(|| rect.min.x + 5.0);
            let icon_y = rect.min.y + (self.height - icon_h) / 2.0;
            let icon_rect = Rect::from_min_size(pos2(icon_x, icon_y), vec2(icon_w, icon_h));
            let tint = Color32::from_white_alpha((255.0 * alpha).round() as u8);

            if let Some(texture) = self.icon.or(self.placeholder) {
                let tex_size = texture.size_vec2();
                if tex_size.x > 0.0 && tex_size.y > 0.0 {
                    let scale = (icon_w / tex_size.x).min(icon_h / tex_size.y);
                    let draw_size = tex_size * scale;
                    let draw_rect = Rect::from_center_size(icon_rect.center(), draw_size);
                    painter.image(
                        texture.id(),
                        draw_rect,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        tint,
                    );
                }
            } else {
                // Placeholder rectangle while loading
                let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
                painter.rect(
                    icon_rect,
                    3.0,
                    theme.active.alternate_base.gamma_multiply(alpha),
                    Stroke::new(1.0_f32, theme.border_color().gamma_multiply(alpha)),
                    StrokeKind::Inside,
                );
            }

            // Right text area
            let text_x = icon_rect.max.x + 8.0;
            let text_max_x = rect.max.x - 8.0;
            let available_w = (text_max_x - text_x).max(10.0);

            let bold_family = FontFamily::Name(Arc::from(super::widgets::WINDOWS_WELCOME_BOLD));
            let title_font = if self.checked && ui.fonts(|f| f.families().contains(&bold_family)) {
                FontId::new(13.0, bold_family)
            } else if self.multiline_description {
                FontId::proportional(13.0)
            } else {
                FontId::proportional(13.5)
            };
            let selected_fg = visuals.selection.stroke.color;
            let title_color = if self.selected {
                selected_fg
            } else {
                visuals.strong_text_color()
            }
            .gamma_multiply(alpha);

            let title_single = self.title.lines().next().unwrap_or("").trim();
            let raw_title = if self.installed {
                format!("{title_single} [installed]")
            } else {
                title_single.to_owned()
            };
            let elided_title = elide_text(painter, &raw_title, &title_font, available_w);
            let title_y = if self.multiline_description {
                rect.min.y + 6.0
            } else {
                rect.min.y + 10.0
            };
            painter.text(
                pos2(text_x, title_y),
                Align2::LEFT_TOP,
                elided_title,
                title_font,
                title_color,
            );

            let desc_font = FontId::proportional(if self.multiline_description { 11.2 } else { 11.5 });
            let desc_color = if self.selected {
                Color32::from_rgba_unmultiplied(
                    selected_fg.r(),
                    selected_fg.g(),
                    selected_fg.b(),
                    220,
                )
            } else {
                visuals.weak_text_color()
            }
            .gamma_multiply(alpha);

            if self.multiline_description {
                let compact_desc: String = self
                    .description
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut job = egui::text::LayoutJob::simple(
                    compact_desc,
                    desc_font,
                    desc_color,
                    available_w,
                );
                job.wrap = egui::text::TextWrapping {
                    max_width: available_w,
                    max_rows: 2,
                    break_anywhere: false,
                    overflow_character: Some('…'),
                };
                let galley = painter.layout_job(job);
                painter.galley(pos2(text_x, rect.min.y + 24.0), galley, desc_color);
            } else {
                let desc_single = self.description.lines().next().unwrap_or("").trim();
                let elided_desc = elide_text(painter, desc_single, &desc_font, available_w);
                painter.text(
                    pos2(text_x, rect.min.y + 31.0),
                    Align2::LEFT_TOP,
                    elided_desc,
                    desc_font,
                    desc_color,
                );
            }
        }

        let row = if !self.description.is_empty() {
            response.on_hover_ui(|ui| {
                ui.label(format_tooltip_description(self.description));
            })
        } else {
            response
        };

        ProjectItemResponse {
            row,
            checkbox_clicked,
            #[cfg(test)]
            checkbox_rect: cb_rect,
        }
    }
}

fn format_tooltip_description(desc: &str) -> String {
    if desc.chars().count() > 100 {
        let mut clipped: String = desc.chars().take(97).collect();
        if let Some(idx) = clipped.rfind("<br>") {
            clipped.truncate(idx);
        } else if let Some(idx) = clipped.rfind(' ') {
            clipped.truncate(idx);
        }
        clipped.push_str("...");
        clipped
    } else {
        desc.to_owned()
    }
}

fn elide_text(
    painter: &egui::Painter,
    text: &str,
    font_id: &FontId,
    max_width: f32,
) -> String {
    if text.is_empty() {
        return String::new();
    }
    let galley = painter.layout_no_wrap(text.to_owned(), font_id.clone(), Color32::WHITE);
    if galley.rect.width() <= max_width {
        return text.to_owned();
    }
    let ellipsis = "…";
    let ellipsis_w = painter
        .layout_no_wrap(ellipsis.to_owned(), font_id.clone(), Color32::WHITE)
        .rect
        .width();
    let target_w = max_width - ellipsis_w;
    if target_w <= 0.0 {
        return ellipsis.to_owned();
    }

    let boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let mut lo = 0_usize;
    let mut hi = boundaries.len();
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        let sub = &text[..boundaries[mid]];
        let w = painter
            .layout_no_wrap(sub.to_owned(), font_id.clone(), Color32::WHITE)
            .rect
            .width();
        if w <= target_w {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let mut best = text[..boundaries[lo]].to_owned();
    best.push('…');
    best
}
