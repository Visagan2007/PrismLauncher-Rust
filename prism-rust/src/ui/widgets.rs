use super::*;

pub(super) fn vertical_separator(ui: &mut Ui, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(1.0, height), Sense::hover());
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter().vline(rect.center().x, rect.top()..=rect.bottom(), stroke);
}

pub(super) fn dialog_body<R>(ui: &mut Ui, max_height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::ScrollArea::vertical()
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, add)
        .inner
}

pub(super) fn dialog_buttons<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(6.0);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 26.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().button_padding = vec2(14.0, 4.0);
            ui.spacing_mut().interact_size.x = 75.0;
            ui.spacing_mut().interact_size.y = 24.0;
            add(ui)
        },
    )
    .inner
}

pub(super) fn group_dialog_buttons(ui: &mut Ui, confirm: &str, cancel: &str) -> (Response, Response) {
    dialog_buttons(ui, |ui| {
        // The footer is laid out from the right. Qt places the affirmative action
        // first on Windows and the default Linux layout, and last on macOS.
        if cfg!(target_os = "macos") {
            (ui.button(confirm), ui.button(cancel))
        } else {
            let cancel = ui.button(cancel);
            (ui.button(confirm), cancel)
        }
    })
}

pub(super) fn last_launch_time(config: &str) -> Option<u64> {
    config.lines().find_map(|line| {
        let (key, value) = line.trim_start_matches('\u{feff}').split_once('=')?;
        if key.trim() != "lastLaunchTime" {
            return None;
        }
        value.trim().parse::<u64>().ok().filter(|&timestamp| timestamp > 0)
    })
}

pub(super) fn format_date(iso: &str) -> String {
    let date = iso.split_once('T').map_or(iso, |(date, _)| date);
    if let Some((year, month_day)) = date.split_once('-')
        && let Some((month, day)) = month_day.split_once('-')
        && year.len() == 4
        && year.bytes().all(|digit| digit.is_ascii_digit())
        && month.len() == 2
        && month.bytes().all(|digit| digit.is_ascii_digit())
        && month.parse::<u8>().is_ok_and(|month| (1..=12).contains(&month))
        && day.len() == 2
        && day.bytes().all(|digit| digit.is_ascii_digit())
        && day.parse::<u8>().is_ok_and(|day| (1..=31).contains(&day))
    {
        return format!("{day}-{month}-{year}");
    }
    iso.to_string()
}

pub(super) struct VersionSelectSpec<'a> {
    pub(super) id_salt: &'a str,
    pub(super) width: f32,
    pub(super) section_height: f32,
    pub(super) loading: bool,
    pub(super) error: Option<&'a str>,
    pub(super) empty_message: &'a str,
    pub(super) star_tex_id: Option<egui::TextureId>,
    pub(super) allow_manual_entry: bool,
}

pub(super) struct VersionTableCell<'a> {
    pub(super) version: &'a str,
    pub(super) release_time: &'a str,
    pub(super) kind: &'a str,
    pub(super) recommended: bool,
}

#[derive(Default)]
pub(super) struct VersionSelectOutcome {
    pub(super) search_changed: bool,
    pub(super) retry_clicked: bool,
    pub(super) manual_enter: bool,
}

pub(super) fn filter_loader_versions(versions: &[minecraft::LoaderVersionInfo], query: &str) -> Vec<usize> {
    let search = query.trim().to_ascii_lowercase();
    versions
        .iter()
        .enumerate()
        .filter(|(_, info)| search.is_empty() || contains_ignore_ascii_case(&info.version, &search))
        .map(|(idx, _)| idx)
        .collect()
}

pub(super) fn paint_info_label(ui: &Ui, rect: egui::Rect, fill: Color32, message: &str, font_size: f32) {
    let padding = 10.0;
    let background = if ui.visuals().dark_mode {
        Color32::WHITE
    } else {
        ui.visuals().text_color()
    };
    let foreground = fill.gamma_multiply_u8(190);
    let text_color = background.blend(foreground);
    let bold = egui::FontFamily::Name(Arc::from(WINDOWS_WELCOME_BOLD));
    let real_bold = ui.fonts(|fonts| fonts.families().contains(&bold));
    let font_family = if real_bold {
        bold
    } else {
        egui::FontFamily::Proportional
    };
    let mut layout = egui::text::LayoutJob::simple(
        message.to_owned(),
        FontId::new(font_size, font_family),
        text_color,
        (rect.width() - 2.0 * padding).max(1.0),
    );
    layout.halign = Align::Center;
    let text = ui.fonts(|fonts| fonts.layout_job(layout));
    let origin = rect.center() - text.rect.center().to_vec2();
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect(
        text.rect.translate(origin.to_vec2()).expand(padding),
        5,
        background,
        Stroke::new(1.0_f32, foreground),
        egui::StrokeKind::Inside,
    );
    if real_bold {
        painter.galley(origin, text, text_color);
    } else {
        let offset = vec2(0.5, 0.0);
        painter.galley(origin - offset, text.clone(), text_color);
        painter.galley(origin + offset, text, text_color);
    }
}

pub(super) const WINDOWS_WELCOME_BOLD: &str = "Tahoma Bold";

#[cfg(windows)]
pub(super) fn windows_fonts_dir() -> PathBuf {
    std::env::var_os("WINDIR")
        .map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from)
        .join("Fonts")
}

#[cfg(windows)]
pub(super) fn add_windows_ui_fonts(defs: &mut egui::FontDefinitions) -> bool {
    let directory = windows_fonts_dir();
    let proportional = defs
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    let regular = fs::read(directory.join("segoeui.ttf")).ok();
    let has_regular = regular.is_some();
    if let Some(data) = regular {
        let name = "Segoe UI".to_owned();
        defs.font_data
            .insert(name.clone(), Arc::new(egui::FontData::from_owned(data)));
        proportional.insert(0, name);
    }
    let Ok(bold) = fs::read(directory.join("tahomabd.ttf")) else {
        return has_regular;
    };
    let name = WINDOWS_WELCOME_BOLD.to_owned();
    defs.font_data
        .insert(name.clone(), Arc::new(egui::FontData::from_owned(bold)));
    let mut bold_family = proportional.clone();
    bold_family.insert(0, name);
    defs.families.insert(
        egui::FontFamily::Name(Arc::from(WINDOWS_WELCOME_BOLD)),
        bold_family,
    );
    true
}

pub(super) fn load_system_cjk_fonts() -> Vec<(&'static str, Vec<u8>)> {
    let mut fonts = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let font_dir = windows_fonts_dir();
        for candidate in ["msyh.ttc", "msyh.ttf", "simsun.ttc", "malgun.ttf", "msgothic.ttc", "meiryo.ttc"] {
            let path = font_dir.join(candidate);
            if path.exists()
                && let Ok(data) = fs::read(&path)
            {
                fonts.push((candidate, data));
                if candidate.starts_with("msyh") {
                    let malgun_path = font_dir.join("malgun.ttf");
                    if malgun_path.exists() && let Ok(malgun_data) = fs::read(&malgun_path) {
                        fonts.push(("malgun.ttf", malgun_data));
                    }
                }
                break;
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        for candidate in [
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
            "/Library/Fonts/Arial Unicode.ttf",
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        ] {
            let path = Path::new(candidate);
            if path.exists() && let Ok(data) = fs::read(path) {
                fonts.push((candidate, data));
                break;
            }
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        for candidate in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/wqy-zenhei/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ] {
            let path = Path::new(candidate);
            if path.exists() && let Ok(data) = fs::read(path) {
                fonts.push((candidate, data));
                break;
            }
        }
    }
    fonts
}

pub(super) fn dialog_escape<T>(ctx: &Context, modal: &egui::ModalResponse<T>) -> bool {
    modal.is_top_modal
        && !modal.any_popup_open
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
}

pub(super) fn group_box<R>(ui: &mut Ui, title: &str, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let margin = egui::Margin {
        left: 12,
        right: 12,
        top: 8,
        bottom: 10,
    };
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    let title_color = ui.visuals().strong_text_color();
    egui::Frame::new()
        .stroke(stroke)
        .corner_radius(4)
        .inner_margin(margin)
        .show(ui, |ui| {
            if !title.is_empty() {
                ui.label(RichText::new(title).size(13.0).strong().color(title_color));
                ui.add_space(6.0);
            }
            add_contents(ui)
        })
        .inner
}

pub(super) fn check_tool_path(name: &str, configured: &str) -> String {
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        format!("{name} path is not configured.")
    } else if Path::new(trimmed).exists() {
        format!("{name} found at {trimmed}.")
    } else {
        format!("{name} was not found at {trimmed}.")
    }
}

pub(super) fn is_dropped_archive(path: &Path) -> bool {
    let extension = path.extension();
    if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("jar")) || !path.is_file() {
        return false;
    }
    if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("mrpack")) {
        return true;
    }
    let mut signature = [0; 4];
    fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut signature))
        .is_ok()
        && matches!(&signature, b"PK\x03\x04" | b"PK\x05\x06")
}

pub(super) fn page_tab<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, value: T, label: &str) {
    let is_selected = *current == value;
    let (rect, resp) = ui.allocate_exact_size(vec2(80.0, 26.0), Sense::click());
    if is_selected {
        ui.painter().rect_filled(rect, 4.0, ui.visuals().selection.bg_fill);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.bg_fill);
    }
    let text_color = if is_selected || resp.hovered() {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(13.0),
        text_color,
    );
    if resp.clicked() {
        *current = value;
    }
}

pub(super) fn instance_group_header(
    ui: &mut Ui,
    label: &str,
    collapsed: bool,
    has_icon: bool,
    paint_icon: impl FnOnce(&mut Ui, egui::Rect),
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 29.0), Sense::click());
    let painter = ui.painter().with_clip_rect(rect);
    let center = rect.min + vec2(11.0, 15.0);
    let color = ui.visuals().text_color().gamma_multiply_u8(153);
    let path = if collapsed {
        [vec2(-3.0, -6.0), vec2(3.0, 0.0), vec2(-3.0, 6.0)]
    } else {
        [vec2(-6.0, -3.0), vec2(0.0, 3.0), vec2(6.0, -3.0)]
    };
    painter.add(egui::Shape::line(path.map(|offset| center + offset).into(), Stroke::new(1.5_f32, color)));
    let font = egui::TextStyle::Body.resolve(ui.style());
    let icon_size = ui.fonts(|fonts| fonts.row_height(&font)) * 1.2;
    if has_icon && ui.is_rect_visible(rect) {
        paint_icon(ui, egui::Rect::from_min_size(
            pos2(rect.left() + 25.0, center.y - icon_size * 0.5),
            vec2(icon_size, icon_size),
        ));
    }
    let text_offset = if has_icon { 25.0 + icon_size + 3.0 } else { 25.0 };
    let text = painter.text(
        rect.min + vec2(text_offset, 15.0),
        Align2::LEFT_CENTER,
        label,
        font,
        color,
    );
    if text.right() + 8.0 < rect.right() {
        painter.hline(text.right() + 8.0..=rect.right(), center.y + 1.0, Stroke::new(1.0_f32, color.gamma_multiply_u8(32)));
    }
    if response.has_focus() {
        painter.rect_stroke(rect, 0.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    response
}

pub(super) fn fusion_group_box_impl<R>(
    ui: &mut Ui,
    title: &str,
    width: f32,
    item_gap: f32,
    align_left: bool,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let title_font = FontId::proportional(12.5);
    let text_color = if ui.is_enabled() {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let title_galley = (!title.is_empty())
        .then(|| ui.painter().layout_no_wrap(title.to_owned(), title_font, text_color));
    let title_size = title_galley.as_ref().map_or(Vec2::ZERO, |g| g.size());
    let title_h = if title_galley.is_some() {
        title_size.y.max(15.0)
    } else {
        0.0
    };
    let left_x = ui.cursor().left();
    let top_y = ui.cursor().top();
    let border_top_y = if title_galley.is_some() {
        top_y + title_h * 0.5
    } else {
        top_y + 2.0
    };
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let pad_x = if align_left { 9.0 } else { 6.0 };

    ui.add_space(if title_galley.is_some() {
        title_h + 2.0
    } else {
        9.0
    });
    let inner = ui
        .horizontal(|ui| {
            ui.add_space(pad_x);
            ui.vertical(|ui| {
                let inner_w = (width - pad_x * 2.0).max(40.0);
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                ui.spacing_mut().item_spacing.y = item_gap;
                body(ui)
            })
            .inner
        })
        .inner;
    let bottom_pad = if align_left { 8.0 } else { 5.0 };
    let box_bottom = ui.cursor().top() + bottom_pad;
    ui.add_space(bottom_pad);

    let right_x = left_x + width;
    let p = ui.painter();
    if let Some(galley) = title_galley {
        let title_x = if align_left {
            left_x + 8.0
        } else {
            (left_x + (width - title_size.x) * 0.5).max(left_x + 8.0)
        };
        let gap_left = (title_x - 4.0).max(left_x + 3.0);
        let gap_right = (title_x + title_size.x + 4.0).min(right_x - 3.0);
        p.hline(left_x..=gap_left, border_top_y, border);
        p.hline(gap_right..=right_x, border_top_y, border);
        p.galley(
            pos2(title_x, border_top_y - title_size.y * 0.5),
            galley,
            text_color,
        );
    } else {
        p.hline(left_x..=right_x, border_top_y, border);
    }
    p.vline(left_x, border_top_y..=box_bottom, border);
    p.vline(right_x, border_top_y..=box_bottom, border);
    p.hline(left_x..=right_x, box_bottom, border);
    inner
}

pub(super) fn prism_group_box(
    ui: &mut Ui,
    title: &str,
    width: f32,
    item_gap: f32,
    body: impl FnOnce(&mut Ui),
) {
    fusion_group_box_impl(ui, title, width, item_gap, false, body);
}

pub(super) fn settings_group_box<R>(
    ui: &mut Ui,
    title: &str,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let width = ui.available_width().max(80.0);
    fusion_group_box_impl(ui, title, width, 5.0, true, body)
}

pub(super) fn prism_checkbox(ui: &mut Ui, checked: &mut bool, label: &str) -> Response {
    let enabled = ui.is_enabled();
    let (highlight_bg, _) = Launcher::prism_highlight_colors(ui.visuals());
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let dark = ui.visuals().dark_mode;
    let row_h = 16.5_f32;
    let font = FontId::proportional(12.5);
    let text_color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text_color);
    let desired_w = (13.0 + 6.0 + galley.size().x + 2.0).max(20.0);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(desired_w, row_h), Sense::click());
    if resp.clicked() && enabled {
        *checked = !*checked;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, *checked, label));
    let indicator = egui::Rect::from_min_size(
        pos2(rect.left(), rect.center().y - 6.5),
        vec2(13.0, 13.0),
    );
    let outline = if !enabled {
        Color32::from_rgb(80, 80, 80)
    } else if resp.hovered() {
        highlight_bg
    } else if dark {
        Color32::from_rgb(132, 132, 132)
    } else {
        Color32::from_rgb(120, 120, 120)
    };
    let p = ui.painter();
    if *checked {
        let fill = if enabled { highlight_bg } else { highlight_bg.gamma_multiply(0.45) };
        p.rect_filled(indicator, 2.0, fill);
        p.rect_stroke(indicator, 2.0, Stroke::new(1.0_f32, fill), egui::StrokeKind::Inside);
        let check_fg = if enabled { Color32::BLACK } else { Color32::from_gray(45) };
        p.line_segment(
            [indicator.left_top() + vec2(3.0, 6.8), indicator.left_top() + vec2(5.6, 9.6)],
            Stroke::new(1.8_f32, check_fg),
        );
        p.line_segment(
            [indicator.left_top() + vec2(5.6, 9.6), indicator.left_top() + vec2(10.2, 3.6)],
            Stroke::new(1.8_f32, check_fg),
        );
    } else {
        p.rect_filled(indicator, 2.0, base_bg);
        p.rect_stroke(indicator, 2.0, Stroke::new(1.0_f32, outline), egui::StrokeKind::Inside);
    }
    p.galley(
        pos2(indicator.right() + 6.0, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    resp
}

pub(super) fn prism_radio<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, value: T, label: &str) -> Response {
    let enabled = ui.is_enabled();
    let selected = *current == value;
    let (highlight_bg, _) = Launcher::prism_highlight_colors(ui.visuals());
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let dark = ui.visuals().dark_mode;
    let row_h = 16.5_f32;
    let font = FontId::proportional(12.5);
    let text_color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text_color);
    let desired_w = (13.0 + 6.0 + galley.size().x + 2.0).max(20.0);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(desired_w, row_h), Sense::click());
    if resp.clicked() && enabled && !selected {
        *current = value;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, enabled, selected, label));
    let center = pos2(rect.left() + 6.5, rect.center().y);
    let ring = if !enabled {
        Color32::from_rgb(80, 80, 80)
    } else if selected || resp.hovered() {
        highlight_bg
    } else if dark {
        Color32::from_rgb(132, 132, 132)
    } else {
        Color32::from_rgb(120, 120, 120)
    };
    let p = ui.painter();
    p.circle_filled(center, 6.5, base_bg);
    p.circle_stroke(center, 6.5, Stroke::new(1.2_f32, ring));
    if selected {
        let dot_fill = if enabled {
            highlight_bg
        } else {
            highlight_bg.gamma_multiply(0.45)
        };
        p.circle_filled(center, 3.2, dot_fill);
    }
    p.galley(
        pos2(rect.left() + 19.0, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    resp
}

pub(super) struct SpinboxSpec<'a> {
    pub(super) range: std::ops::RangeInclusive<u32>,
    pub(super) step: u32,
    pub(super) width: f32,
    pub(super) prefix: &'a str,
    pub(super) suffix: &'a str,
    pub(super) zero_label: Option<&'a str>,
}

impl Default for SpinboxSpec<'_> {
    fn default() -> Self {
        Self {
            range: 0..=100,
            step: 1,
            width: 80.0,
            prefix: "",
            suffix: "",
            zero_label: None,
        }
    }
}

pub(super) fn settings_spinbox(ui: &mut Ui, value: &mut u32, spec: SpinboxSpec<'_>) -> bool {
    let SpinboxSpec {
        range,
        step,
        width,
        prefix,
        suffix,
        zero_label,
    } = spec;
    let min = *range.start();
    let max = *range.end();
    let mut changed = false;
    let enabled = ui.is_enabled();
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let step_w = 15.0_f32;
    let inner_w = width.max(54.0);
    let text_w = (inner_w - step_w - 6.0).max(28.0);
    let fill = if enabled { base_bg } else { ui.visuals().panel_fill };
    let text_color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };

    egui::Frame::new()
        .fill(fill)
        .stroke(border)
        .corner_radius(2.0)
        .inner_margin(Margin {
            left: 5,
            right: 0,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.set_width(inner_w - 6.0);
            ui.set_height(22.0);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.scope(|ui| {
                    let visuals = ui.visuals_mut();
                    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                    visuals.widgets.hovered.weak_bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.hovered.bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
                    let mut drag = egui::DragValue::new(value)
                        .range(min..=max)
                        .speed(step.max(1) as f64 * 0.2);
                    if let Some(zlabel) = zero_label {
                        let z = zlabel.to_owned();
                        let p = prefix.to_owned();
                        let s = suffix.to_owned();
                        drag = drag.custom_formatter(move |n, _| {
                            let v = n.round().clamp(min as f64, max as f64) as u32;
                            if v == 0 {
                                z.clone()
                            } else {
                                format!("{p}{v}{s}")
                            }
                        });
                    } else {
                        if !prefix.is_empty() {
                            drag = drag.prefix(prefix);
                        }
                        if !suffix.is_empty() {
                            drag = drag.suffix(suffix);
                        }
                    }
                    changed |= ui.add_sized([text_w, 20.0], drag).changed();
                });

                let (step_rect, _) = ui.allocate_exact_size(vec2(step_w, 22.0), Sense::hover());
                let up_rect = egui::Rect::from_min_max(
                    step_rect.min,
                    pos2(step_rect.right(), step_rect.center().y),
                );
                let dn_rect = egui::Rect::from_min_max(
                    pos2(step_rect.left(), step_rect.center().y),
                    step_rect.max,
                );
                let up_resp = ui.interact(up_rect, ui.make_persistent_id(("spin_up", step_rect.min.x as i32, step_rect.min.y as i32)), Sense::click());
                let dn_resp = ui.interact(dn_rect, ui.make_persistent_id(("spin_dn", step_rect.min.x as i32, step_rect.min.y as i32)), Sense::click());
                if enabled && up_resp.clicked() {
                    let next = value.saturating_add(step).min(max);
                    if next != *value {
                        *value = next;
                        changed = true;
                    }
                }
                if enabled && dn_resp.clicked() {
                    let next = value.saturating_sub(step).max(min);
                    if next != *value {
                        *value = next;
                        changed = true;
                    }
                }
                let p = ui.painter();
                let btn_hover = ui.visuals().widgets.hovered.bg_fill;
                if enabled && up_resp.hovered() {
                    p.rect_filled(up_rect, 0.0, btn_hover);
                }
                if enabled && dn_resp.hovered() {
                    p.rect_filled(dn_rect, 0.0, btn_hover);
                }
                p.vline(step_rect.left(), step_rect.y_range(), border);
                p.hline(step_rect.x_range(), step_rect.center().y, border);
                let up_c = up_rect.center();
                let dn_c = dn_rect.center();
                let tri = Stroke::new(1.2_f32, text_color);
                p.line_segment([up_c + vec2(-3.0, 1.5), up_c + vec2(0.0, -1.5)], tri);
                p.line_segment([up_c + vec2(0.0, -1.5), up_c + vec2(3.0, 1.5)], tri);
                p.line_segment([dn_c + vec2(-3.0, -1.5), dn_c + vec2(0.0, 1.5)], tri);
                p.line_segment([dn_c + vec2(0.0, 1.5), dn_c + vec2(3.0, -1.5)], tri);
            });
        });
    changed
}

pub(super) fn settings_scroll_frame<R>(
    ui: &mut Ui,
    id_salt: &str,
    width: f32,
    height: f32,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let margin = Margin::same(6);
    egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(border)
        .corner_radius(0.0)
        .inner_margin(margin)
        .show(ui, |ui| {
            let inner_w = (width - 14.0).max(80.0);
            let inner_h = (height - 14.0).max(80.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_min_height(inner_h);
            egui::ScrollArea::vertical()
                .id_salt(id_salt)
                .auto_shrink([false, false])
                .min_scrolled_height(inner_h)
                .max_height(inner_h)
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 4.0).max(60.0));
                    body(ui)
                })
                .inner
        })
        .inner
}

pub(super) fn settings_tab_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    tabs: &[(T, &str)],
    width: f32,
) {
    let dark = ui.visuals().dark_mode;
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let active_bg = ui.visuals().panel_fill;
    let inactive_bg = if dark {
        Color32::from_rgb(38, 38, 38)
    } else {
        Color32::from_rgb(225, 225, 225)
    };
    let bar_h = 25.0_f32;
    let (bar_rect, _) = ui.allocate_exact_size(vec2(width, bar_h), Sense::hover());
    let mut x = bar_rect.left();
    for (tab, label) in tabs {
        let selected = *current == *tab;
        let galley = ui.painter().layout_no_wrap(
            (*label).to_owned(),
            FontId::proportional(12.5),
            if selected {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            },
        );
        let tab_w = galley.size().x + 18.0;
        let top_offset = if selected { 0.0 } else { 2.0 };
        let tab_rect = egui::Rect::from_min_max(
            pos2(x, bar_rect.top() + top_offset),
            pos2(x + tab_w, bar_rect.bottom()),
        );
        let resp = ui.interact(tab_rect, ui.make_persistent_id(("tab", *label)), Sense::click());
        if resp.clicked() {
            *current = *tab;
        }
        let bg = if selected {
            active_bg
        } else if resp.hovered() {
            ui.visuals().widgets.hovered.bg_fill
        } else {
            inactive_bg
        };
        let p = ui.painter();
        p.rect_filled(tab_rect, 0.0, bg);
        p.hline(tab_rect.x_range(), tab_rect.top(), border);
        p.vline(tab_rect.left(), tab_rect.y_range(), border);
        p.vline(tab_rect.right(), tab_rect.y_range(), border);
        if !selected {
            p.hline(tab_rect.x_range(), bar_rect.bottom(), border);
        }
        p.galley(
            pos2(tab_rect.center().x - galley.size().x * 0.5, tab_rect.center().y - galley.size().y * 0.5),
            galley,
            if selected {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            },
        );
        x += tab_w;
    }
    if x < bar_rect.right() {
        ui.painter().hline(x..=bar_rect.right(), bar_rect.bottom(), border);
    }
}

pub(super) fn settings_tab_pane<R>(
    ui: &mut Ui,
    width: f32,
    height: f32,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let margin = Margin::same(6);
    let inner = egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(Stroke::NONE)
        .corner_radius(0.0)
        .inner_margin(margin)
        .show(ui, |ui| {
            let inner_w = (width - 14.0).max(80.0);
            let inner_h = (height - 14.0).max(80.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_min_height(inner_h);
            body(ui)
        });
    let r = inner.response.rect;
    let p = ui.painter();
    p.vline(r.left(), r.y_range(), border);
    p.vline(r.right(), r.y_range(), border);
    p.hline(r.x_range(), r.bottom(), border);
    inner.inner
}

pub(super) struct TableFrameSpec<'a> {
    pub(super) id_salt: &'a str,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) headers: &'a [(&'a str, f32)],
    pub(super) empty_hint: Option<&'a str>,
    pub(super) row_count: usize,
}

pub(super) fn settings_table_frame(
    ui: &mut Ui,
    spec: TableFrameSpec<'_>,
    mut draw_row: impl FnMut(&mut Ui, usize, f32),
) {
    let TableFrameSpec {
        id_salt,
        width,
        height,
        headers,
        empty_hint,
        row_count,
    } = spec;
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let dark = ui.visuals().dark_mode;
    let header_bg = if dark {
        Color32::from_rgb(56, 56, 56)
    } else {
        Color32::from_rgb(232, 232, 232)
    };
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let inner_w = (width - 4.0).max(80.0);
    let total_h = height.max(60.0);
    let header_h = 22.0_f32;
    let inner_total_h = (total_h - 4.0).max(56.0);
    let body_h = (inner_total_h - header_h - 1.0).max(32.0);

    egui::Frame::new()
        .fill(base_bg)
        .stroke(border)
        .corner_radius(0.0)
        .inner_margin(Margin::same(1))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_height(inner_total_h);

            let (hdr_rect, _) = ui.allocate_exact_size(vec2(inner_w, header_h), Sense::hover());
            let p = ui.painter();
            p.rect_filled(hdr_rect, 0.0, header_bg);
            p.hline(hdr_rect.x_range(), hdr_rect.bottom(), border);
            let mut x = hdr_rect.left();
            for (idx, (title, col_w)) in headers.iter().enumerate() {
                let w = if idx + 1 == headers.len() {
                    (hdr_rect.right() - x).max(10.0)
                } else {
                    *col_w
                };
                if !title.is_empty() {
                    p.text(
                        pos2(x + 6.0, hdr_rect.center().y),
                        Align2::LEFT_CENTER,
                        *title,
                        FontId::proportional(12.0),
                        ui.visuals().text_color(),
                    );
                }
                x += w;
                if idx + 1 < headers.len() {
                    p.vline(x, hdr_rect.top() + 3.0..=hdr_rect.bottom() - 3.0, border);
                }
            }

            egui::ScrollArea::vertical()
                .id_salt(id_salt)
                .auto_shrink([false, false])
                .min_scrolled_height(body_h)
                .max_height(body_h)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if row_count == 0
                        && let Some(hint) = empty_hint
                    {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), body_h),
                            Layout::centered_and_justified(egui::Direction::TopDown),
                            |ui| {
                                ui.label(RichText::new(hint).weak().size(12.5));
                            },
                        );
                    } else {
                        for row in 0..row_count {
                            let row_w = ui.available_width();
                            draw_row(ui, row, row_w);
                        }
                    }
                });
        });
}

pub(super) fn new_instance_group_field(
    ui: &mut Ui,
    group: &mut String,
    instances: &[Instance],
    width: f32,
) -> Response {
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let border = ui.visuals().widgets.inactive.bg_stroke;
    let menu_width = 18.0;
    let mut edit_response: Option<Response> = None;
    let inner_w = (width - 10.0).max(80.0);
    egui::Frame::new()
        .fill(base_bg)
        .stroke(border)
        .corner_radius(2.0)
        .inner_margin(Margin {
            left: 6,
            right: 2,
            top: 2,
            bottom: 2,
        })
        .show(ui, |ui| {
            ui.spacing_mut().interact_size.y = 17.0;
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_height(17.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let edit = ui.add(
                    egui::TextEdit::singleline(group)
                        .frame(false)
                        .margin(Margin::ZERO)
                        .desired_width((inner_w - menu_width - 2.0).max(40.0))
                        .hint_text("No group"),
                );
                edit_response = Some(edit);

                ui.scope(|ui| {
                    ui.spacing_mut().button_padding = vec2(2.0, 0.0);
                    ui.spacing_mut().interact_size.y = 17.0;
                    ui.spacing_mut().icon_spacing = 0.0;
                    let visuals = ui.visuals_mut();
                    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
                    visuals.widgets.active.bg_stroke = Stroke::NONE;
                    egui::ComboBox::from_id_salt("new_instance_group")
                        .icon(crate::ui::browser_ui::combo_chevron_icon)
                        .width(menu_width)
                        .show_ui(ui, |ui| {
                            ui.set_min_width(width);
                            if ui.selectable_label(group.is_empty(), "No group").clicked() {
                                group.clear();
                            }
                            let groups: BTreeSet<&str> = instances
                                .iter()
                                .map(|instance| instance.group.as_str())
                                .filter(|group| !group.is_empty())
                                .collect();
                            for existing in groups {
                                if ui.selectable_label(group.as_str() == existing, existing).clicked() {
                                    *group = existing.to_owned();
                                }
                            }
                        })
                        .response
                        .on_hover_text("Choose an existing group");
                });
            });
        });
    edit_response.expect("group field renders edit")
}

pub(super) fn pressed_enter(ui: &Ui, edit: &Response) -> bool {
    edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))
}

pub(super) fn compact_menu_width(ui: &Ui, labels: &[&str]) -> f32 {
    let font = FontId::proportional(12.5);
    let max_label = labels
        .iter()
        .map(|label| ui.painter().layout_no_wrap((*label).to_owned(), font.clone(), Color32::WHITE).size().x)
        .fold(0.0_f32, f32::max);
    (29.0 + max_label + 13.0).ceil()
}

pub(super) fn menu_separator(ui: &mut Ui) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 3.0), Sense::hover());
    ui.painter().hline(
        (rect.left() - 2.0)..=(rect.right() + 2.0),
        rect.center().y,
        Stroke::new(
            1.0_f32,
            if ui.visuals().dark_mode {
                Color32::from_gray(46)
            } else {
                Color32::from_gray(200)
            },
        ),
    );
}

pub(super) fn toolbar_menu(ui: &mut Ui, id: &'static str, button: &Response, contents: impl FnOnce(&mut Ui)) {
    let popup_id = ui.make_persistent_id(id);
    if button.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(popup_id));
    }
    ui.scope(|ui| {
        let dark = ui.visuals().dark_mode;
        let style = ui.style_mut();
        style.spacing.menu_margin = Margin::symmetric(4, 3);
        style.spacing.item_spacing = vec2(0.0, 0.0);
        style.visuals.menu_corner_radius = CornerRadius::same(3);
        if dark {
            style.visuals.window_fill = Color32::from_rgb(24, 24, 24);
            style.visuals.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(56, 56, 56));
        }
        egui::popup_below_widget(
            ui,
            popup_id,
            button,
            egui::PopupCloseBehavior::CloseOnClick,
            contents,
        );
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DropdownArrow {
    None,
    OpenChevron,
    SolidTriangleRight,
}

pub(super) fn top_button(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str) -> Response {
    top_button_full(ui, artwork, key, label, false, DropdownArrow::None)
}

pub(super) fn top_dropdown_button(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str) -> Response {
    top_button_full(ui, artwork, key, label, false, DropdownArrow::OpenChevron)
}

pub(super) fn top_button_full(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    selected: bool,
    arrow: DropdownArrow,
) -> Response {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let icon_width = if artwork.glyphs.contains_key(key) { 24.0 } else { 0.0 };
    let width = if label.is_empty() {
        icon_width + 8.0
    } else {
        let text_width = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font_id, Color32::WHITE).size().x);
        let spacing = if icon_width > 0.0 { 6.0 } else { 0.0 };
        let arrow_width = match arrow {
            DropdownArrow::OpenChevron => 10.0,
            DropdownArrow::SolidTriangleRight => 12.0,
            DropdownArrow::None => 0.0,
        };
        icon_width + spacing + text_width + arrow_width + 6.0
    };
    icon_button_impl(
        ui,
        artwork,
        key,
        label,
        IconButtonSpec {
            size: vec2(width.min(ui.available_width().max(0.0)), TOOLBAR_ROW_HEIGHT),
            icon_size: 24.0,
            icon_inset: 3.0,
            icon_gap: 6.0,
            selected,
            arrow,
        },
    )
}

pub(super) fn paint_sidebar_info_highlight(ui: &Ui, rect: egui::Rect) {
    ui.painter().rect(
        rect,
        3.0,
        if ui.visuals().dark_mode {
            Color32::from_gray(40)
        } else {
            ui.visuals().widgets.hovered.bg_fill
        },
        ui.visuals().widgets.inactive.bg_stroke,
        egui::StrokeKind::Inside,
    );
}

pub(super) fn sidebar_separator(ui: &mut Ui) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let color = if ui.visuals().dark_mode {
        Color32::from_gray(40)
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke.color
    };
    ui.painter().hline(
        (rect.left() + 4.0)..=(rect.right() - 4.0),
        rect.center().y,
        Stroke::new(1.0_f32, color),
    );
}

pub(super) fn sidebar_button(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str) -> Response {
    sidebar_button_full(ui, artwork, key, label, DropdownArrow::None)
}

pub(super) fn sidebar_dropdown_button(ui: &mut Ui, artwork: &Artwork, key: &str, label: &str) -> Response {
    sidebar_button_full(ui, artwork, key, label, DropdownArrow::SolidTriangleRight)
}

pub(super) fn sidebar_button_full(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    arrow: DropdownArrow,
) -> Response {
    icon_button_impl(
        ui,
        artwork,
        key,
        label,
        IconButtonSpec {
            size: vec2(ui.available_width(), ACTION_ROW_HEIGHT),
            icon_size: 16.0,
            icon_inset: 4.0,
            icon_gap: 3.0,
            selected: false,
            arrow,
        },
    )
}

pub(super) struct IconButtonSpec {
    pub(super) size: Vec2,
    pub(super) icon_size: f32,
    pub(super) icon_inset: f32,
    pub(super) icon_gap: f32,
    pub(super) selected: bool,
    pub(super) arrow: DropdownArrow,
}

pub(super) fn icon_button(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    size: Vec2,
    icon_size: f32,
) -> Response {
    icon_button_impl(
        ui,
        artwork,
        key,
        label,
        IconButtonSpec {
            size,
            icon_size,
            icon_inset: 3.0,
            icon_gap: 6.0,
            selected: false,
            arrow: DropdownArrow::None,
        },
    )
}

pub(super) fn icon_button_impl(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    spec: IconButtonSpec,
) -> Response {
    let IconButtonSpec {
        size,
        icon_size,
        icon_inset,
        icon_gap,
        selected,
        arrow,
    } = spec;
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter().with_clip_rect(rect);
    let visuals = ui.style().interact(&response);
    if selected {
        painter.rect_filled(rect, 3.0, ui.visuals().selection.bg_fill);
    } else if response.hovered() || response.has_focus() || response.is_pointer_button_down_on() {
        painter.rect_filled(rect, 3.0, visuals.bg_fill);
    }
    let enabled = ui.is_enabled();
    let mut label_x = rect.left() + icon_inset;
    if let Some(icon) = artwork.glyph_for(key, enabled) {
        let icon_x = if label.is_empty() {
            rect.center().x - icon_size / 2.0
        } else {
            label_x
        };
        let icon_rect = egui::Rect::from_min_size(
            pos2(icon_x, rect.center().y - icon_size / 2.0),
            Vec2::splat(icon_size),
        );
        let icon_tint = if enabled {
            Color32::WHITE
        } else if artwork.disabled_glyphs.contains_key(key) {
            if ui.visuals().dark_mode {
                Color32::WHITE
            } else {
                Color32::from_white_alpha(150)
            }
        } else {
            Color32::from_white_alpha(70)
        };
        painter.image(
            icon.id(),
            icon_rect,
            egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            icon_tint,
        );
        label_x = icon_rect.right() + icon_gap;
    }
    if !label.is_empty() {
        let extra_right = match arrow {
            DropdownArrow::SolidTriangleRight => 12.0,
            DropdownArrow::OpenChevron => 10.0,
            DropdownArrow::None => 3.0,
        };
        let galley = egui::WidgetText::from(label).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (rect.right() - label_x - extra_right).max(0.0),
            egui::TextStyle::Button,
        );
        let elided = galley.elided;
        let galley_pos = pos2(label_x, rect.center().y - galley.size().y / 2.0);
        let galley_rect = egui::Rect::from_min_size(galley_pos, galley.size());
        let text_color = if enabled {
            visuals.text_color()
        } else if ui.visuals().dark_mode {
            Color32::from_white_alpha(55)
        } else {
            Color32::from_black_alpha(95)
        };
        painter.galley(
            galley_pos,
            galley,
            text_color,
        );

        match arrow {
            DropdownArrow::OpenChevron => {
                let arrow_x = galley_rect.right() + 3.5;
                let arrow_mid_y = rect.center().y + 1.0;
                let p1 = pos2(arrow_x, arrow_mid_y - 2.5);
                let p2 = pos2(arrow_x + 2.5, arrow_mid_y + 0.5);
                let p3 = pos2(arrow_x + 5.0, arrow_mid_y - 2.5);
                let stroke = Stroke::new(1.3_f32, text_color);
                painter.line_segment([p1, p2], stroke);
                painter.line_segment([p2, p3], stroke);
            }
            DropdownArrow::SolidTriangleRight => {
                let arrow_x = rect.right() - 7.0;
                let arrow_y = rect.center().y;
                let p1 = pos2(arrow_x - 3.0, arrow_y - 1.5);
                let p2 = pos2(arrow_x + 3.0, arrow_y - 1.5);
                let p3 = pos2(arrow_x, arrow_y + 2.0);
                painter.add(egui::Shape::convex_polygon(
                    vec![p1, p2, p3],
                    text_color,
                    Stroke::NONE,
                ));
            }
            DropdownArrow::None => {}
        }

        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
        });
        if elided {
            response.on_hover_text(label)
        } else {
            response
        }
    } else {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), key)
        });
        response
    }
}

