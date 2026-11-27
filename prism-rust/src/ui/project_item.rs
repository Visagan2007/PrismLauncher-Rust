use eframe::egui::{
    self, Align2, Color32, FontId, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};

pub struct ProjectItem<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub icon: Option<&'a egui::TextureHandle>,
    pub icon_size: Vec2,
    pub selected: bool,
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
            icon_size,
            selected,
            height: 58.0,
        }
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(vec2(width, self.height), Sense::click());

        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            let visuals = ui.visuals();

            // Row background
            if self.selected {
                painter.rect_filled(rect, 4.0, visuals.selection.bg_fill);
            } else if response.hovered() {
                painter.rect_filled(rect, 4.0, visuals.widgets.hovered.bg_fill);
            }

            // Left icon area: centered vertically in the row
            let icon_w = self.icon_size.x;
            let icon_h = self.icon_size.y;
            let icon_x = rect.min.x + 5.0;
            let icon_y = rect.min.y + (self.height - icon_h) / 2.0;
            let icon_rect = Rect::from_min_size(pos2(icon_x, icon_y), vec2(icon_w, icon_h));

            if let Some(texture) = self.icon {
                let tex_size = texture.size_vec2();
                if tex_size.x > 0.0 && tex_size.y > 0.0 {
                    let scale = (icon_w / tex_size.x).min(icon_h / tex_size.y);
                    let draw_size = tex_size * scale;
                    let draw_rect = Rect::from_center_size(icon_rect.center(), draw_size);
                    painter.image(
                        texture.id(),
                        draw_rect,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
            } else {
                // Placeholder rectangle while loading
                painter.rect(
                    icon_rect,
                    3.0,
                    Color32::from_rgb(30, 31, 33),
                    Stroke::new(1.0_f32, Color32::from_rgb(52, 54, 58)),
                    StrokeKind::Inside,
                );
            }

            // Right text area
            let text_x = icon_rect.max.x + 8.0;
            let text_max_x = rect.max.x - 8.0;
            let available_w = (text_max_x - text_x).max(10.0);

            let title_font = FontId::proportional(13.5);
            let selected_fg = visuals.selection.stroke.color;
            let title_color = if self.selected {
                selected_fg
            } else {
                visuals.strong_text_color()
            };

            let title_single = self.title.lines().next().unwrap_or("").trim();
            let elided_title = elide_text(painter, title_single, &title_font, available_w);
            painter.text(
                pos2(text_x, rect.min.y + 10.0),
                Align2::LEFT_TOP,
                elided_title,
                title_font,
                title_color,
            );

            let desc_font = FontId::proportional(11.5);
            let desc_color = if self.selected {
                Color32::from_rgba_unmultiplied(
                    selected_fg.r(),
                    selected_fg.g(),
                    selected_fg.b(),
                    220,
                )
            } else {
                visuals.weak_text_color()
            };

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

        if !self.description.is_empty() {
            response.on_hover_text(self.description)
        } else {
            response
        }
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
