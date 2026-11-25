use eframe::egui::{
    self, AboveOrBelow, Color32, Margin, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};

pub(super) const BOTTOM_BAR_HEIGHT: f32 = 24.0;
pub(super) const BOTTOM_BAR_TOTAL: f32 = 28.0; // 4px spacing + 24px bar height

/// Paints a crisp downward open chevron matching Qt / Windows 11 ComboBoxes.
pub(super) fn combo_chevron_icon(
    ui: &Ui,
    rect: Rect,
    visuals: &egui::style::WidgetVisuals,
    _is_open: bool,
    _above_or_below: AboveOrBelow,
) {
    let color = visuals.fg_stroke.color;
    let cx = rect.center().x;
    let cy = rect.center().y;
    let stroke = Stroke::new(1.3_f32, color);
    let p1 = pos2(cx - 3.5, cy - 1.5);
    let p2 = pos2(cx, cy + 2.0);
    let p3 = pos2(cx + 3.5, cy - 1.5);
    ui.painter().line_segment([p1, p2], stroke);
    ui.painter().line_segment([p2, p3], stroke);
}

/// Renders a sunken bordered single-line search box matching upstream `QLineEdit`.
pub(super) fn search_input(ui: &mut Ui, search: &mut String, width: f32, hint: &str) -> Response {
    let (base_bg, _) = super::Launcher::prism_base_colors(ui.visuals());
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let inner_w = (width - 14.0).max(40.0);
    let mut response = None;
    egui::Frame::new()
        .fill(base_bg)
        .stroke(border)
        .corner_radius(2.0)
        .inner_margin(Margin {
            left: 6,
            right: 6,
            top: 2,
            bottom: 2,
        })
        .show(ui, |ui| {
            ui.spacing_mut().interact_size.y = 17.0;
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_height(17.0);
            response = Some(
                ui.add(
                    egui::TextEdit::singleline(search)
                        .frame(false)
                        .margin(Margin::ZERO)
                        .desired_width(inner_w)
                        .hint_text(hint),
                ),
            );
        });
    response.expect("search input renders text edit")
}

/// Centered italic advisory/warning banner displayed above Search on ATLauncher, CurseForge, and FTB App Import.
pub(super) fn centered_italic_note(ui: &mut Ui, text: &str) {
    ui.vertical_centered(|ui| {
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .italics()
                    .color(ui.visuals().weak_text_color()),
            )
            .wrap(),
        );
    });
}

/// Bordered sunken scrollable pane with fixed outer size matching `QListView` / `QTextBrowser`.
pub(super) fn single_pane_frame<R>(
    ui: &mut Ui,
    id_salt: &str,
    width: f32,
    height: f32,
    inner_margin: Margin,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let (base_bg, _) = super::Launcher::prism_base_colors(ui.visuals());
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let total_pad_x = (inner_margin.left as f32) + (inner_margin.right as f32) + 2.0;
    let total_pad_y = (inner_margin.top as f32) + (inner_margin.bottom as f32) + 2.0;
    let inner_w = (width - total_pad_x).max(20.0);
    let inner_h = (height - total_pad_y).max(20.0);
    egui::Frame::new()
        .fill(base_bg)
        .stroke(border)
        .corner_radius(2.0)
        .inner_margin(inner_margin)
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                vec2(inner_w, inner_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_size(vec2(inner_w, inner_h));
                    ui.set_max_size(vec2(inner_w, inner_h));
                    ui.shrink_clip_rect(ui.max_rect());
                    egui::ScrollArea::vertical()
                        .id_salt(id_salt)
                        .auto_shrink([false, false])
                        .max_width(inner_w)
                        .max_height(inner_h)
                        .show(ui, |ui| {
                            ui.set_width((inner_w - 6.0).max(16.0));
                            ui.set_max_width((inner_w - 6.0).max(16.0));
                            ui.with_layout(
                                egui::Layout::top_down(egui::Align::Min),
                                add_contents,
                            )
                            .inner
                        })
                        .inner
                },
            )
            .inner
        })
        .inner
}

pub(super) struct SplitPaneLayout {
    pub(super) filter_w: f32,
    pub(super) list_w: f32,
    pub(super) desc_w: f32,
    pub(super) pane_height: f32,
}

pub(super) fn split_pane_layout(ui: &Ui, show_filters: bool) -> SplitPaneLayout {
    let avail_w = ui.available_width().max(220.0);
    let pane_height = (ui.available_height() - BOTTOM_BAR_TOTAL).max(80.0);
    let filter_w = if show_filters {
        (avail_w * 0.27).clamp(150.0, 210.0)
    } else {
        0.0
    };
    let rest_w = if show_filters {
        (avail_w - filter_w - 6.0).max(150.0)
    } else {
        avail_w
    };
    let list_w = ((rest_w - 6.0) * 0.5).floor().max(70.0);
    let desc_w = (rest_w - list_w - 6.0).max(70.0);
    SplitPaneLayout {
        filter_w,
        list_w,
        desc_w,
        pane_height,
    }
}

pub(super) struct BottomBarLayout {
    pub(super) sort_w: f32,
    pub(super) remaining_w: f32,
    pub(super) combo_w: f32,
}

pub(super) fn bottom_bar_layout(ui: &Ui, has_sort: bool) -> BottomBarLayout {
    let avail_w = ui.available_width().max(240.0);
    let left_pane_w = ((avail_w - 6.0) * 0.5).floor();
    let sort_w = left_pane_w.clamp(145.0, 185.0);
    let used_left = if has_sort { sort_w + 6.0 } else { 0.0 };
    let remaining_w = (avail_w - used_left).max(160.0);
    let combo_w = ((avail_w * 0.35).clamp(130.0, 215.0)).min((remaining_w - 110.0).max(70.0));
    BottomBarLayout {
        sort_w,
        remaining_w,
        combo_w,
    }
}

/// Renders a disabled version ComboBox placeholder when no pack/version is active.
pub(super) fn disabled_version_combo(ui: &mut Ui, id_salt: &str, text: &str, width: f32) {
    ui.add_enabled_ui(false, |ui| {
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(text)
            .width(width)
            .truncate()
            .icon(combo_chevron_icon)
            .show_ui(ui, |_| {});
    });
}

/// Right-aligned `"Version selected:"` + width-clamped ComboBox ending flush with the right pane edge.
pub(super) fn right_version_slot(
    ui: &mut Ui,
    bar: &BottomBarLayout,
    version_fn: impl FnOnce(&mut Ui, f32),
) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let label_w = ui
        .painter()
        .layout_no_wrap("Version selected:".to_owned(), font, ui.visuals().text_color())
        .size()
        .x;
    let max_combo_w = (bar.remaining_w - label_w - 12.0).max(60.0);
    let combo_w = bar.combo_w.min(max_combo_w);
    ui.allocate_ui_with_layout(
        vec2(bar.remaining_w, BOTTOM_BAR_HEIGHT),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.allocate_ui_with_layout(
                vec2(combo_w, BOTTOM_BAR_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(combo_w);
                    ui.set_max_width(combo_w);
                    ui.shrink_clip_rect(ui.max_rect());
                    version_fn(ui, combo_w);
                },
            );
            ui.label("Version selected:");
        },
    );
}

/// Renders a compact `QTabBar`-style tab button above the FTB Legacy dual panes.
pub(super) fn legacy_tab_button(ui: &mut Ui, selected: bool, label: &str) -> Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        font,
        ui.visuals().text_color(),
    );
    let size = vec2(galley.size().x + 20.0, 24.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let (base_bg, _) = super::Launcher::prism_base_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        let painter = ui.painter();
        if selected {
            let fill = if ui.visuals().dark_mode {
                Color32::from_rgb(44, 44, 44)
            } else {
                base_bg
            };
            painter.rect_filled(rect, 2.0, fill);
            painter.rect_stroke(rect, 2.0, border, StrokeKind::Inside);
        } else {
            let fill = if response.hovered() {
                ui.visuals().widgets.hovered.weak_bg_fill
            } else {
                ui.visuals().panel_fill
            };
            let muted_border = Stroke::new(1.0_f32, border.color.gamma_multiply(0.65));
            painter.rect_filled(rect, 2.0, fill);
            painter.rect_stroke(rect, 2.0, muted_border, StrokeKind::Inside);
        }
        let text_color = if selected {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        let text_pos = pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, text_color);
    }
    response
}
