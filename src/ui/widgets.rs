use crate::ui::localization::tr;
use super::*;

/// Shared by the global and per-instance Minecraft Tweaks pages.
/// Checkbox changes save immediately; typing a path uses the editor debounce.
pub(super) fn native_library_fields(
    ui: &mut Ui,
    glfw: (&mut bool, &mut String),
    openal: (&mut bool, &mut String),
    sdl: (&mut bool, &mut String),
) -> (bool, bool) {
    let filenames = if cfg!(windows) {
        ["glfw.dll", "OpenAL.dll", "SDL3.dll"]
    } else if cfg!(target_os = "macos") {
        ["libglfw.dylib", "libopenal.dylib", "libSDL3.dylib"]
    } else {
        ["libglfw.so", "libopenal.so", "libSDL3.so"]
    };
    let mut toggled = false;
    let mut edited = false;
    for (idx, (name, (enabled, path))) in [("GLFW", glfw), ("OpenAL", openal), ("SDL", sdl)].into_iter().enumerate() {
        if idx != 0 {
            ui.add_space(4.0);
        }
        toggled |= prism_checkbox(ui, enabled, &format!("Use system installation of {name}")).changed();
        ui.add_enabled_ui(*enabled, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized([134.0, 22.0], egui::Label::new(tr(&format!("{name} library path:"))));
                let hint = super::localization::tr_args("Path to %1 library file", &[filenames[idx]]);
                edited |= ui.add_sized(
                    [ui.available_width(), 22.0],
                    egui::TextEdit::singleline(path).hint_text(hint),
                ).changed();
            });
        });
    }
    (toggled, edited)
}

pub(super) fn vertical_separator(ui: &mut Ui, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(1.0, height), Sense::hover());
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter().vline(rect.center().x, rect.top()..=rect.bottom(), stroke);
}

/// Interactive drag grip for dockable toolbars matching Qt `QToolBar::handle`.
///
/// Horizontal toolbars show a vertical 2x4 grip on the left; vertical toolbars
/// show a rotated 4x2 grip on top.
pub(super) fn toolbar_drag_handle(
    ui: &mut Ui,
    id: Id,
    horizontal_bar: bool,
    dragging: bool,
) -> Response {
    let size = if horizontal_bar {
        vec2(9.0, 19.0)
    } else {
        vec2(ui.available_width().max(16.0), 9.0)
    };
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    let active = dragging || resp.is_pointer_button_down_on();
    let hovered = resp.hovered();
    if active {
        let fill = ui.visuals().selection.bg_fill.gamma_multiply(0.35);
        ui.painter().rect_filled(rect, 3.0, fill);
    } else if hovered {
        ui.painter().rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
    }
    let dot_color = if active || hovered {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let (cols, rows): (&[f32], &[f32]) = if horizontal_bar {
        (&[-2.5, 0.5], &[-5.5, -2.5, 0.5, 3.5])
    } else {
        (&[-5.5, -2.5, 0.5, 3.5], &[-2.5, 0.5])
    };
    let cx = rect.center().x.round();
    let cy = rect.center().y.round();
    for &dx in cols {
        for &dy in rows {
            let dot = egui::Rect::from_min_size(pos2(cx + dx, cy + dy), Vec2::splat(2.0));
            ui.painter().rect_filled(dot, 1.0, dot_color);
        }
    }
    let cursor = if active {
        egui::CursorIcon::Grabbing
    } else {
        egui::CursorIcon::Grab
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, resp.enabled(), "Toolbar options"));
    super::accessibility::paint_focus(ui, &resp);
    resp.on_hover_cursor(cursor).on_hover_text(tr("Drag to move toolbar"))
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum DialogButtonGroup {
    Accept,
    Destructive,
    Reject,
}

/// Orders footer buttons for a `right_to_left` layout matching Qt's
/// `QDialogButtonBox` convention (affirmative actions left of reject actions on
/// Windows/Linux, rightmost on macOS).
pub(in crate::ui) fn platform_button_order<T>(
    items: &[T],
    group_of: impl Fn(&T) -> DialogButtonGroup,
) -> Vec<&T> {
    let mut accept = Vec::new();
    let mut destructive = Vec::new();
    let mut reject = Vec::new();
    for item in items {
        match group_of(item) {
            DialogButtonGroup::Accept => accept.push(item),
            DialogButtonGroup::Destructive => destructive.push(item),
            DialogButtonGroup::Reject => reject.push(item),
        }
    }
    // Within each group, reverse for `right_to_left` so visual left-to-right
    // preserves the caller's declaration order.
    accept.reverse();
    destructive.reverse();
    reject.reverse();
    if cfg!(target_os = "macos") {
        accept.into_iter().chain(reject).chain(destructive).collect()
    } else {
        reject.into_iter().chain(destructive).chain(accept).collect()
    }
}

pub(super) fn group_dialog_buttons(ui: &mut Ui, confirm: &str, cancel: &str) -> (Response, Response) {
    dialog_buttons(ui, |ui| {
        // The footer is laid out from the right. Qt places the affirmative action
        // first on Windows and the default Linux layout, and last on macOS.
        let pair = [
            (confirm, DialogButtonGroup::Accept),
            (cancel, DialogButtonGroup::Reject),
        ];
        let mut accept = None;
        let mut reject = None;
        for &(label, group) in platform_button_order(&pair, |(_, group)| *group) {
            let response = ui.button(tr(label));
            match group {
                DialogButtonGroup::Accept => accept = Some(response),
                DialogButtonGroup::Destructive | DialogButtonGroup::Reject => reject = Some(response),
            }
        }
        (
            accept.expect("confirm button rendered"),
            reject.expect("cancel button rendered"),
        )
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
        return super::localization::date(year.parse().unwrap_or_default(), month.parse().unwrap_or_default(), day.parse().unwrap_or_default())
            .unwrap_or_else(|| format!("{day}-{month}-{year}"));
    }
    iso.to_string()
}

pub(super) struct VersionSelectSpec<'a> {
    pub(super) id_salt: &'a str,
    pub(super) accessible_name: &'a str,
    pub(super) width: f32,
    pub(super) section_height: f32,
    pub(super) loading: bool,
    pub(super) error: Option<&'a str>,
    pub(super) empty_message: &'a str,
    pub(super) star_tex_id: Option<egui::TextureId>,
    pub(super) allow_manual_entry: bool,
    pub(super) scroll_to_selection: bool,
}

pub(super) struct VersionTableCell<'a> {
    pub(super) version: &'a str,
    pub(super) release_time: &'a str,
    pub(super) kind: &'a str,
    pub(super) recommended: bool,
    pub(super) installed: bool,
}

#[derive(Default)]
pub(super) struct VersionSelectOutcome {
    pub(super) search_changed: bool,
    pub(super) retry_clicked: bool,
    pub(super) manual_enter: bool,
    pub(super) double_clicked: Option<String>,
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
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let background = theme.active.text;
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
        tr(message).into_owned(),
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
pub(super) const WINDOWS_UI_BOLD: &str = "Segoe UI Bold";

#[cfg(windows)]
pub(super) fn windows_fonts_dir() -> PathBuf {
    std::env::var_os("WINDIR")
        .map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from)
        .join("Fonts")
}

#[cfg(windows)]
pub(super) fn add_windows_ui_fonts(defs: &mut egui::FontDefinitions) {
    static FONTS: std::sync::LazyLock<[Option<Vec<u8>>; 3]> = std::sync::LazyLock::new(|| {
        let directory = windows_fonts_dir();
        [
            fs::read(directory.join("segoeui.ttf")).ok(),
            fs::read(directory.join("segoeuib.ttf")).or_else(|_| fs::read(directory.join("seguisb.ttf"))).ok(),
            fs::read(directory.join("tahomabd.ttf")).ok(),
        ]
    });
    let [regular, ui_bold, welcome_bold] = &*FONTS;
    if let Some(data) = regular {
        let name = "Segoe UI".to_owned();
        defs.font_data
            .insert(name.clone(), Arc::new(egui::FontData::from_static(data)));
        defs.families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, name);
    }
    let base_family = defs
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .clone();
    for (family_name, bytes) in [(WINDOWS_UI_BOLD, ui_bold), (WINDOWS_WELCOME_BOLD, welcome_bold)] {
        let Some(bytes) = bytes else { continue };
        let key = family_name.to_owned();
        defs.font_data
            .insert(key.clone(), Arc::new(egui::FontData::from_static(bytes)));
        let mut family = base_family.clone();
        family.insert(0, key);
        defs.families
            .insert(egui::FontFamily::Name(Arc::from(family_name)), family);
    }
}

pub(super) fn ui_bold_font(ui: &Ui, size: f32) -> FontId {
    #[cfg(target_os = "linux")]
    {
        let family = egui::FontFamily::Name(Arc::from(super::appearance_preview::LINUX_UI_BOLD));
        if ui.fonts(|fonts| fonts.families().contains(&family)) {
            return FontId::new(size, family);
        }
    }
    let bold_family = egui::FontFamily::Name(Arc::from(WINDOWS_UI_BOLD));
    if ui.fonts(|fonts| fonts.families().contains(&bold_family)) {
        FontId::new(size, bold_family)
    } else {
        FontId::proportional(size)
    }
}

pub(super) fn page_navigation_font(ui: &Ui) -> FontId {
    #[cfg(target_os = "linux")]
    {
        let family = egui::FontFamily::Name(Arc::from(super::appearance_preview::LINUX_UI_REGULAR));
        const SIZE: f32 = 12.0;
        if ui.fonts(|fonts| fonts.families().contains(&family)) {
            return FontId::new(SIZE, family);
        }
        return FontId::proportional(SIZE);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = ui;
        FontId::proportional(12.5)
    }
}

pub(super) fn page_heading_label(ui: &mut Ui, title: &str) -> Response {
    ui.label(
        RichText::new(tr(title))
            .font(ui_bold_font(ui, 15.0))
            .strong()
            .color(ui.visuals().strong_text_color()),
    )
}

pub(super) fn load_system_cjk_fonts() -> &'static [(&'static str, Vec<u8>)] {
    // Egui's borrowed font data can share these immutable system font bytes
    // with its parsed font faces instead of cloning entire font collections.
    static FONTS: std::sync::LazyLock<Vec<(&'static str, Vec<u8>)>> =
        std::sync::LazyLock::new(read_system_cjk_fonts);
    &FONTS
}

fn read_system_cjk_fonts() -> Vec<(&'static str, Vec<u8>)> {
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

/// Shows an [`egui::Modal`] when `enabled` is true, or renders the equivalent
/// non-interactive modal area and backdrop without claiming `top_modal_layer`
/// when disabled by an overlapping dialog.
pub(super) fn show_modal_with_enabled<T>(
    ctx: &Context,
    modal_id: Id,
    area: egui::Area,
    backdrop_color: Option<Color32>,
    frame: Option<egui::Frame>,
    enabled: bool,
    content: impl FnOnce(&mut Ui) -> T,
) -> egui::ModalResponse<T> {
    if enabled {
        let mut modal = egui::Modal::new(modal_id).area(area);
        if let Some(color) = backdrop_color {
            modal = modal.backdrop_color(color);
        }
        if let Some(frame) = frame {
            modal = modal.frame(frame);
        }
        return modal.show(ctx, content);
    }

    // Disabled lower modals must not call `egui::Modal::show`: `Modal::show`
    // unconditionally calls `Memory::set_modal_layer`, which keeps the lower
    // modal as `top_modal_layer` during the frame a new upper modal opens (not
    // yet in `order_map`), letting clicks outside the upper modal's box raise
    // the disabled modal on top on the next frame.
    let backdrop_color = backdrop_color.unwrap_or_else(|| Color32::from_black_alpha(100));
    let egui::InnerResponse {
        inner: (inner, backdrop_response),
        response,
    } = area.interactable(false).show(ctx, |ui| {
        let bg_rect = ui.ctx().screen_rect();
        let mut backdrop = ui.new_child(
            egui::UiBuilder::new()
                .sense(Sense::hover())
                .max_rect(bg_rect),
        );
        backdrop.set_min_size(bg_rect.size());
        ui.painter().rect_filled(bg_rect, 0.0, backdrop_color);
        let backdrop_response = backdrop.response();
        let frame = frame.unwrap_or_else(|| egui::Frame::popup(ui.style()));
        let inner = ui
            .scope_builder(egui::UiBuilder::new().sense(Sense::hover()), |ui| {
                frame
                    .show(ui, |ui| {
                        ui.disable();
                        content(ui)
                    })
                    .inner
            })
            .inner;
        (inner, backdrop_response)
    });

    egui::ModalResponse {
        response,
        backdrop_response,
        inner,
        is_top_modal: false,
        any_popup_open: ctx.memory(|m| m.any_popup_open()),
    }
}

pub(super) fn group_box<R>(ui: &mut Ui, title: &str, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let title = tr(title);
    let title = title.as_ref();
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
    super::accessibility::paint_focus(ui, &response);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::CollapsingHeader, response.enabled(), label));
    ui.ctx().accesskit_node_builder(response.id, |node| {
        use egui::accesskit::{Action, Role};
        node.set_role(Role::DisclosureTriangle);
        node.set_expanded(!collapsed);
        if response.enabled() {
            node.add_action(if collapsed { Action::Expand } else { Action::Collapse });
        }
    });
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
    let title = tr(title);
    let title = title.as_ref();
    use super::theme::stylesheet::WidgetState;
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let state = WidgetState::default().with(WidgetState::DISABLED, !ui.is_enabled());
    let group = theme.widget(&["QWidget", "QGroupBox"], None, state);
    let title_style = theme.widget(&["QGroupBox"], Some("title"), state);
    let title_font = title_style.font(ui, group.font(ui, FontId::proportional(12.5)));
    let text_color = title_style.foreground.or(group.foreground).unwrap_or_else(|| if ui.is_enabled() {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    });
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
    let border = group.stroke(ui.visuals().widgets.noninteractive.bg_stroke);
    let pad_x = group.padding.map_or(if align_left { 9.0 } else { 6.0 }, |padding| padding.x);
    let background_shape = group.background.map(|_| ui.painter().add(egui::Shape::Noop));

    ui.add_space(if title_galley.is_some() {
        title_h + 2.0
    } else {
        9.0
    });
    let group_id = ui.next_auto_id().with("group_accessibility");
    let ctx = ui.ctx().clone();
    if !title.is_empty() {
        super::accessibility::container(&ctx, group_id, egui::accesskit::Role::Group, title);
    }
    let draw_body = |ui: &mut Ui| ui
        .horizontal(|ui| {
            ui.add_space(pad_x);
            ui.vertical(|ui| {
                let inner_w = (width - pad_x * 2.0).max(40.0);
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                ui.spacing_mut().item_spacing.y = group.spacing.unwrap_or(item_gap);
                body(ui)
            })
            .inner
        })
        .inner;
    let inner = if title.is_empty() {
        draw_body(ui)
    } else {
        ctx.with_accessibility_parent(group_id, || draw_body(ui))
    };
    let bottom_pad = group.padding.map_or(if align_left { 8.0 } else { 5.0 }, |padding| padding.y);
    let box_bottom = ui.cursor().top() + bottom_pad;
    ui.add_space(bottom_pad);

    let right_x = left_x + width;
    let p = ui.painter();
    if let Some((index, fill)) = background_shape.zip(group.background) {
        p.set(index, egui::Shape::rect_filled(egui::Rect::from_min_max(pos2(left_x, border_top_y), pos2(right_x, box_bottom)), group.radius.unwrap_or(CornerRadius::ZERO), fill));
    }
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
    let (highlight_bg, _) = Launcher::prism_highlight_colors(ui.visuals());
    prism_checkbox_with_accent(ui, checked, label, highlight_bg)
}

pub(super) fn prism_checkbox_with_accent(
    ui: &mut Ui,
    checked: &mut bool,
    label: &str,
    accent: Color32,
) -> Response {
    paint_prism_checkbox(ui, checked, label, accent, None)
}

pub(super) fn prism_checkbox_with_icon(
    ui: &mut Ui, checked: &mut bool, label: &str, icon: Option<egui::TextureId>,
) -> Response {
    let (accent, _) = Launcher::prism_highlight_colors(ui.visuals());
    paint_prism_checkbox(ui, checked, label, accent, icon)
}

fn paint_prism_checkbox(
    ui: &mut Ui, checked: &mut bool, label: &str, accent: Color32, icon: Option<egui::TextureId>,
) -> Response {
    let label = tr(label);
    let label = label.as_ref();
    use super::theme::stylesheet::{WidgetState, image_texture};
    let enabled = ui.is_enabled();
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let initial = WidgetState::default().with(WidgetState::DISABLED, !enabled).with(WidgetState::CHECKED, *checked);
    let indicator_style = theme.widget(&["QCheckBox"], Some("indicator"), initial);
    let indicator_size = indicator_style.minimum.map_or(vec2(14.0, 14.0), |size| vec2(
        if size.x > 0.0 { size.x } else { 14.0 }, if size.y > 0.0 { size.y } else { 14.0 }));
    let checkbox_style = theme.widget(&["QWidget", "QAbstractButton", "QCheckBox"], None, initial);
    let font = checkbox_style.font(ui, FontId::proportional(12.5));
    let text_color = checkbox_style.foreground.unwrap_or(if enabled {
        theme.active.text
    } else {
        theme.disabled.text
    });
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text_color);
    let row_h = 16.5_f32.max(indicator_size.y).max(galley.size().y);
    let icon_space = if icon.is_some() { 20.0 } else { 0.0 };
    let label_spacing = checkbox_style.spacing.unwrap_or(6.0);
    let desired_w = (indicator_size.x + label_spacing + icon_space + galley.size().x + 2.0).max(20.0);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(desired_w, row_h), Sense::click());
    if resp.clicked() && enabled {
        *checked = !*checked;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, *checked, label));
    let indicator = egui::Rect::from_min_size(
        pos2(rect.left(), rect.center().y - indicator_size.y * 0.5),
        indicator_size,
    );
    let outline = theme.checkbox_border_color(enabled, resp.hovered(), accent);
    let p = ui.painter();
    let state = initial.with(WidgetState::CHECKED, *checked).with(WidgetState::HOVER, resp.hovered())
        .with(WidgetState::PRESSED, resp.is_pointer_button_down_on()).with(WidgetState::FOCUS, resp.has_focus());
    let indicator_style = theme.widget(&["QCheckBox"], Some("indicator"), state);
    let radius = indicator_style.radius.unwrap_or(CornerRadius::same(3));
    if *checked {
        let fill = indicator_style.background.unwrap_or(if enabled { accent } else { accent.gamma_multiply(0.45) });
        indicator_style.paint_background(p, indicator, radius, fill);
        p.rect_stroke(indicator, radius, indicator_style.stroke(Stroke::new(1.0_f32, fill)), egui::StrokeKind::Inside);
        if let Some(texture) = indicator_style.image.as_deref().and_then(|path| image_texture(ui.ctx(), path)) {
            p.image(texture.id(), indicator, egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            let fg = indicator_style.foreground.unwrap_or_else(|| theme.checkbox_checkmark_color(fill, enabled));
            let point = |x, y| indicator.min + vec2(x * indicator.width(), y * indicator.height());
            p.line_segment([point(3.2 / 14.0, 7.2 / 14.0), point(5.9 / 14.0, 10.1 / 14.0)], Stroke::new(1.8_f32, fg));
            p.line_segment([point(5.9 / 14.0, 10.1 / 14.0), point(10.8 / 14.0, 3.9 / 14.0)], Stroke::new(1.8_f32, fg));
        }
    } else {
        indicator_style.paint_background(p, indicator, radius, theme.active.base);
        p.rect_stroke(indicator, radius, indicator_style.stroke(Stroke::new(1.0_f32, outline)), egui::StrokeKind::Inside);
        if let Some(texture) = indicator_style.image.as_deref().and_then(|path| image_texture(ui.ctx(), path)) {
            p.image(texture.id(), indicator, egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        }
    }
    if let Some(icon) = icon {
        let image = egui::Rect::from_min_size(pos2(indicator.right() + label_spacing, rect.center().y - 8.0), vec2(16.0, 16.0));
        p.image(icon, image, egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    }
    p.galley(
        pos2(indicator.right() + label_spacing + icon_space, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    resp
}

pub(super) fn prism_radio<T: PartialEq + Copy>(ui: &mut Ui, current: &mut T, value: T, label: &str) -> Response {
    let label = tr(label);
    let label = label.as_ref();
    use super::theme::stylesheet::{WidgetState, image_texture};
    let enabled = ui.is_enabled();
    let selected = *current == value;
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let (highlight_bg, _) = theme.highlight_colors();
    let initial = WidgetState::default().with(WidgetState::DISABLED, !enabled).with(WidgetState::CHECKED, selected);
    let radio_style = theme.widget(&["QWidget", "QAbstractButton", "QRadioButton"], None, initial);
    let indicator_style = theme.widget(&["QRadioButton"], Some("indicator"), initial);
    let indicator_size = indicator_style.minimum.map_or(vec2(13.0, 13.0), |size| vec2(
        if size.x > 0.0 { size.x } else { 13.0 }, if size.y > 0.0 { size.y } else { 13.0 }));
    let font = radio_style.font(ui, FontId::proportional(12.5));
    let text_color = radio_style.foreground.unwrap_or(if enabled {
        theme.active.text
    } else {
        theme.disabled.text
    });
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text_color);
    let row_h = 16.5_f32.max(indicator_size.y).max(galley.size().y);
    let spacing = radio_style.spacing.unwrap_or(6.0);
    let desired_w = (indicator_size.x + spacing + galley.size().x + 2.0).max(20.0);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(desired_w, row_h), Sense::click());
    if resp.clicked() && enabled && !selected {
        *current = value;
        resp.mark_changed();
    }
    let selected = *current == value;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, enabled, selected, label));
    let center = pos2(rect.left() + indicator_size.x * 0.5, rect.center().y);
    let indicator = egui::Rect::from_center_size(center, indicator_size);
    let state = initial.with(WidgetState::CHECKED, selected).with(WidgetState::HOVER, resp.hovered())
        .with(WidgetState::FOCUS, resp.has_focus()).with(WidgetState::PRESSED, resp.is_pointer_button_down_on());
    let indicator_style = theme.widget(&["QRadioButton"], Some("indicator"), state);
    let ring = theme.checkbox_border_color(enabled, selected || resp.hovered(), highlight_bg);
    let p = ui.painter();
    let radius = indicator_size.min_elem() * 0.5;
    if indicator_style.has_gradient() {
        indicator_style.paint_background(
            p,
            egui::Rect::from_center_size(center, Vec2::splat(radius * 2.0)),
            radius,
            theme.active.base,
        );
    } else {
        p.circle_filled(center, radius, indicator_style.background.unwrap_or(theme.active.base));
    }
    p.circle_stroke(center, radius, indicator_style.stroke(Stroke::new(1.2_f32, ring)));
    if let Some(texture) = indicator_style.image.as_deref().and_then(|path| image_texture(ui.ctx(), path)) {
        p.image(texture.id(), indicator, egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    } else if selected {
        let dot_fill = indicator_style.foreground.unwrap_or(if enabled {
            highlight_bg
        } else {
            highlight_bg.gamma_multiply(0.45)
        });
        p.circle_filled(center, radius * (3.2 / 6.5), dot_fill);
    }
    p.galley(
        pos2(indicator.right() + spacing, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    resp
}

pub(super) struct SpinboxSpec<'a> {
    pub(super) label: &'a str,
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
            label: "Value",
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
        label,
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
                    let response = ui.add_sized([text_w, 20.0], drag);
                    ui.ctx().accesskit_node_builder(response.id, |node| node.set_label(label));
                    changed |= response.changed();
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
                up_resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, up_resp.enabled(), format!("Increase {label}")));
                dn_resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, dn_resp.enabled(), format!("Decrease {label}")));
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
                super::accessibility::paint_focus(ui, &up_resp);
                super::accessibility::paint_focus(ui, &dn_resp);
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
    tab_bar(ui, current, tabs, width, "Settings tabs");
}

pub(super) fn tab_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    tabs: &[(T, &str)],
    width: f32,
    accessible_name: &str,
) {
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let active_bg = theme.active.window;
    let inactive_bg = theme.active.alternate_base;
    use super::theme::stylesheet::WidgetState;
    let classes = &["QWidget", "QTabBar"];
    let base_font = theme.widget(classes, None, WidgetState::default()).font(ui, FontId::proportional(12.5));
    let tab_style = |state| theme.widget(classes, Some("tab"), state);
    let states = tabs.iter().enumerate().map(|(index, (tab, _))| {
        let position = match (index, tabs.len()) {
            (_, 1) => WidgetState::ONLY_ONE,
            (0, _) => WidgetState::FIRST,
            (i, len) if i + 1 == len => WidgetState::LAST,
            _ => WidgetState::MIDDLE,
        };
        let state = WidgetState::TOP
            .with(position, true)
            .with(WidgetState::SELECTED, *current == *tab)
            .with(WidgetState::DISABLED, !ui.is_enabled())
            .with(WidgetState::PREVIOUS_SELECTED, index > 0 && tabs[index - 1].0 == *current)
            .with(WidgetState::NEXT_SELECTED, tabs.get(index + 1).is_some_and(|next| next.0 == *current));
        let style = tab_style(state);
        let font = style.font(ui, base_font.clone());
        (state, style, font)
    }).collect::<Vec<_>>();
    let bar_h = states.iter().fold(25.0_f32, |height, (_, style, font)| {
        let [top, _, bottom, _] = style.tab_margin.map(|margin| margin.unwrap_or(0.0));
        let [pad_top, _, pad_bottom, _] = style.padding_sides(Vec2::ZERO);
        let text_height = ui.fonts(|fonts| fonts.row_height(font)) + pad_top + pad_bottom;
        height.max(style.minimum.map_or(0.0, |size| size.y).max(text_height) + top + bottom)
    });
    let (bar_rect, bar) = ui.allocate_exact_size(vec2(width, bar_h), Sense::hover());
    let ctx = ui.ctx().clone();
    super::accessibility::container(&ctx, bar.id, egui::accesskit::Role::TabList, accessible_name);
    let mut x = bar_rect.left();
    ctx.with_accessibility_parent(bar.id, || {
        for ((tab, source_label), (state, initial_style, font)) in tabs.iter().zip(states) {
            let label = tr(source_label);
            let selected = *current == *tab;
            let galley = ui.painter().layout_no_wrap(
                label.to_string(),
                font,
                Color32::PLACEHOLDER,
            );
            let [pad_top, pad_right, pad_bottom, pad_left] = initial_style.padding_sides(vec2(9.0, 0.0));
            let tab_w = (galley.size().x + pad_left + pad_right)
                .max(initial_style.minimum.map_or(0.0, |size| size.x));
            let [margin_top, margin_right, margin_bottom, margin_left] = initial_style.tab_margin;
            let top_offset = margin_top.unwrap_or(if selected { 0.0 } else { 2.0 });
            let left = x + margin_left.unwrap_or(0.0);
            let tab_rect = egui::Rect::from_min_max(
                pos2(left, bar_rect.top() + top_offset),
                pos2(left + tab_w, bar_rect.bottom() - margin_bottom.unwrap_or(0.0)),
            );
            let tab_hit = tab_rect.intersect(bar_rect);
            let resp = if tab_hit.is_positive() {
                Some(ui.interact(tab_hit, ui.make_persistent_id(("tab", *source_label)), Sense::click()))
            } else {
                None
            };
            if resp.as_ref().is_some_and(egui::Response::clicked) {
                *current = *tab;
            }
            let bg = if selected {
                active_bg
            } else if resp.as_ref().is_some_and(egui::Response::hovered) {
                ui.visuals().widgets.hovered.bg_fill
            } else {
                inactive_bg
            };
            let p = ui.painter().with_clip_rect(ui.clip_rect().intersect(bar_rect));
            let styled = tab_style(state.with(WidgetState::HOVER, resp.as_ref().is_some_and(egui::Response::hovered))
                .with(WidgetState::PRESSED, resp.as_ref().is_some_and(egui::Response::is_pointer_button_down_on))
                .with(WidgetState::FOCUS, resp.as_ref().is_some_and(egui::Response::has_focus)));
            if tab_rect.is_positive() {
                let radius = styled.radius.unwrap_or(CornerRadius::ZERO);
                styled.paint_background(&p, tab_rect, radius, bg);
                let edges = [0, 1, 2, 3].map(|side| styled.side_stroke(side, border));
                paint_tab_edges(&p, tab_rect, radius, edges, !selected || styled.has_border());
            }
            let label_center = tab_rect.center() + vec2(pad_left - pad_right, pad_top - pad_bottom) * 0.5;
            p.galley(
                label_center - galley.size() * 0.5,
                galley,
                styled.foreground.unwrap_or_else(|| if selected {
                    ui.visuals().strong_text_color()
                } else {
                    ui.visuals().text_color()
                }),
            );
            if let Some(response) = resp {
                super::accessibility::selectable(&response, egui::accesskit::Role::Tab, &label, selected);
                super::accessibility::paint_focus(ui, &response);
            }
            x += (tab_w + margin_left.unwrap_or(0.0) + margin_right.unwrap_or(0.0)).max(1.0);
        }
    });
    if x < bar_rect.right() {
        ui.painter().hline(x..=bar_rect.right(), bar_rect.bottom(), border);
    }
}

fn paint_tab_edges(
    painter: &egui::Painter, rect: egui::Rect, radius: CornerRadius, edges: [Stroke; 4], bottom: bool,
) {
    if radius == CornerRadius::ZERO {
        painter.hline(rect.x_range(), rect.top(), edges[0]);
        painter.vline(rect.right(), rect.y_range(), edges[1]);
        if bottom {
            painter.hline(rect.x_range(), rect.bottom(), edges[2]);
        }
        painter.vline(rect.left(), rect.y_range(), edges[3]);
        return;
    }
    let max_radius = rect.width().min(rect.height()) * 0.5;
    let corners = [
        (rect.left_top(), vec2(1.0, 1.0), radius.nw),
        (rect.right_top(), vec2(-1.0, 1.0), radius.ne),
        (rect.right_bottom(), vec2(-1.0, -1.0), radius.se),
        (rect.left_bottom(), vec2(1.0, -1.0), radius.sw),
    ];
    for (side, stroke) in edges.into_iter().enumerate() {
        if stroke.is_empty() || side == 2 && !bottom {
            continue;
        }
        let mut points = Vec::with_capacity(10);
        for (index, half) in [(side, -1.0), ((side + 1) % 4, 0.0)] {
            let (corner, direction, radius) = corners[index];
            let radius = f32::from(radius).min(max_radius);
            let center = corner + direction * radius;
            let tangent = (side as f32 - 1.0) * std::f32::consts::FRAC_PI_2;
            for sample in 0..=4 {
                let angle = tangent + (half + sample as f32 / 4.0) * std::f32::consts::FRAC_PI_4;
                points.push(center + vec2(angle.cos(), angle.sin()) * radius);
            }
        }
        painter.add(egui::Shape::line(points, stroke));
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
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let base_bg = theme.active.base;
    let header_bg = theme.table_header_fill();
    let header_style = theme.widget(&["QHeaderView"], Some("section"), super::theme::stylesheet::WidgetState::default());
    let table_style = theme.widget(&["QWidget", "QAbstractItemView", "QTableView"], None, super::theme::stylesheet::WidgetState::default());
    let border = table_style.stroke(ui.visuals().widgets.noninteractive.bg_stroke);
    let inner_w = (width - 4.0).max(80.0);
    let total_h = height.max(60.0);
    let header_font = header_style.font(ui, FontId::proportional(12.0));
    let header_h = header_style.minimum.map_or(22.0_f32, |minimum| 22.0_f32.max(minimum.y))
        .max(ui.fonts(|fonts| fonts.row_height(&header_font)));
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
                        tr(title),
                        header_font.clone(),
                        header_style.foreground.unwrap_or_else(|| ui.visuals().text_color()),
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
                        .hint_text(tr("No group")),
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
                            if ui.selectable_label(group.is_empty(), tr("No group")).clicked() {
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
                        .on_hover_text(tr("Choose an existing group"));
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
        .map(|label| ui.painter().layout_no_wrap(tr(label).into_owned(), font.clone(), Color32::WHITE).size().x)
        .fold(0.0_f32, f32::max);
    (29.0 + max_label + 13.0).ceil()
}

pub(super) fn menu_separator(ui: &mut Ui) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 3.0), Sense::hover());
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    ui.painter().hline(
        (rect.left() - 2.0)..=(rect.right() + 2.0),
        rect.center().y,
        Stroke::new(1.0_f32, theme.separator_color()),
    );
}

pub(super) fn apply_qt_menu_style(style: &mut egui::Style, theme: &super::theme::ResolvedTheme) {
    style.wrap_mode = Some(egui::TextWrapMode::Extend);
    style.spacing.menu_margin = Margin::symmetric(3, 4);
    style.spacing.item_spacing = vec2(0.0, 1.0);
    style.spacing.button_padding = vec2(10.0, 4.0);
    style.spacing.interact_size.y = 22.0;
    style.visuals.menu_corner_radius = CornerRadius::same(3);
    style.visuals.window_fill = theme.active.window;
    style.visuals.window_stroke = Stroke::new(1.0_f32, theme.border_color());
    style.visuals.widgets.noninteractive.weak_bg_fill = theme.active.window;
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
    style.visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    style.visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    style.visuals.widgets.hovered.corner_radius = CornerRadius::same(3);
    style.visuals.widgets.hovered.expansion = 0.0;
    style.visuals.widgets.active.bg_stroke = Stroke::NONE;
    style.visuals.widgets.active.corner_radius = CornerRadius::same(3);
    style.visuals.widgets.active.expansion = 0.0;
    style.visuals.widgets.open.bg_stroke = Stroke::NONE;
    style.visuals.widgets.open.corner_radius = CornerRadius::same(3);
}

pub(super) fn close_menu_or_popup(ui: &mut Ui) {
    ui.close_menu();
    ui.memory_mut(|m| m.close_popup());
}

pub(super) fn menu_item_button(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    let label = tr(label);
    let label = label.as_ref();
    if enabled {
        ui.add(egui::Button::new(label).wrap_mode(egui::TextWrapMode::Extend))
    } else {
        ui.add_enabled(
            false,
            egui::Button::new(label)
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::NONE)
                .wrap_mode(egui::TextWrapMode::Extend),
        )
    }
}

pub(super) fn popup_menu_below_widget<R>(
    parent_ui: &mut Ui,
    popup_id: Id,
    widget_response: &Response,
    close_behavior: egui::PopupCloseBehavior,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    if !parent_ui.memory(|m| m.is_popup_open(popup_id)) {
        return None;
    }

    let theme = super::theme::ResolvedTheme::from_ctx(parent_ui.ctx());
    let mut menu_style = parent_ui.style().as_ref().clone();
    apply_qt_menu_style(&mut menu_style, &theme);

    let frame = egui::Frame::menu(&menu_style);
    let min_inner_w = (widget_response.rect.width() - frame.total_margin().sum().x).max(0.0);
    let default_w = parent_ui.style().spacing.menu_width.max(min_inner_w);
    let screen_rect = parent_ui.ctx().screen_rect();
    let prev_w = egui::AreaState::load(parent_ui.ctx(), popup_id)
        .and_then(|s| s.size)
        .map_or(default_w, |s| s.x);

    let mut left_bottom = widget_response.rect.left_bottom();
    let mut right_bottom = widget_response.rect.right_bottom();
    if let Some(to_global) = parent_ui
        .ctx()
        .layer_transform_to_global(parent_ui.layer_id())
    {
        left_bottom = to_global * left_bottom;
        right_bottom = to_global * right_bottom;
    }
    let (pos, pivot) = if left_bottom.x + prev_w > screen_rect.right()
        && right_bottom.x - prev_w >= screen_rect.left()
    {
        (right_bottom, Align2::RIGHT_TOP)
    } else {
        (left_bottom, Align2::LEFT_TOP)
    };

    let response = egui::Area::new(popup_id)
        .kind(egui::UiKind::Popup)
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .pivot(pivot)
        .default_width(default_w)
        .constrain_to(screen_rect)
        .show(parent_ui.ctx(), |ui| {
            ui.set_style(menu_style);
            frame
                .show(ui, |ui| {
                    ui.with_layout(Layout::top_down_justified(Align::LEFT), |ui| {
                        ui.set_min_width(min_inner_w);
                        add_contents(ui)
                    })
                    .inner
                })
                .inner
        });

    let should_close = match close_behavior {
        egui::PopupCloseBehavior::CloseOnClick => widget_response.clicked_elsewhere(),
        egui::PopupCloseBehavior::CloseOnClickOutside => {
            widget_response.clicked_elsewhere() && response.response.clicked_elsewhere()
        }
        egui::PopupCloseBehavior::IgnoreClicks => false,
    };

    if parent_ui.input(|i| i.key_pressed(egui::Key::Escape)) || should_close {
        parent_ui.memory_mut(|mem| mem.close_popup());
    }
    Some(response.inner)
}

pub(super) fn toolbar_menu(ui: &mut Ui, id: &'static str, button: &Response, contents: impl FnOnce(&mut Ui)) {
    let popup_id = ui.make_persistent_id(id);
    if button.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(popup_id));
    }
    let expanded = ui.memory(|memory| memory.is_popup_open(popup_id));
    ui.ctx().accesskit_node_builder(button.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(expanded);
    });
    popup_menu_below_widget(
        ui,
        popup_id,
        button,
        egui::PopupCloseBehavior::CloseOnClick,
        contents,
    );
}

pub(super) fn instance_context_menu_requested(response: &Response) -> bool {
    response.enabled() && (
        super::accessibility::has_action(response, egui::accesskit::Action::ShowContextMenu)
        || (response.has_focus() && response.ctx.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10)))
    )
}

pub(super) fn instance_context_menu(ui: &mut Ui, response: &Response, invoke: bool, add_contents: impl FnOnce(&mut Ui)) {
    use egui::accesskit::{Action, HasPopup};
    let popup = response.id.with("keyboard_context_menu");
    if invoke {
        ui.memory_mut(|memory| memory.open_popup(popup));
        response.request_focus();
    }
    let keyboard_open = ui.memory(|memory| memory.is_popup_open(popup));
    let expanded = if response.enabled() && keyboard_open {
        popup_menu_below_widget(ui, popup, response, egui::PopupCloseBehavior::CloseOnClick, add_contents);
        let still_open = ui.memory(|memory| memory.is_popup_open(popup));
        if !still_open {
            response.request_focus();
        }
        still_open || response.context_menu_opened()
    } else if !response.sense.senses_click() || response.hovered() || response.context_menu_opened() {
        // Non-click widgets need egui to register click sense. For tiles the
        // pointer menu only needs processing on hover or while already open.
        response.context_menu(add_contents);
        response.context_menu_opened() || ui.memory(|memory| memory.is_popup_open(popup))
    } else {
        keyboard_open
    };
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_has_popup(HasPopup::Menu);
        if response.enabled() {
            node.add_action(Action::ShowContextMenu);
        }
        if node.role() != egui::accesskit::Role::DisclosureTriangle {
            node.set_expanded(expanded);
        }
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
    top_button_full_with_override(ui, artwork, key, None, label, false, DropdownArrow::OpenChevron)
}

pub(super) fn top_dropdown_button_with_icon(
    ui: &mut Ui,
    artwork: &Artwork,
    fallback_key: &str,
    icon_override: Option<egui::TextureId>,
    label: &str,
) -> Response {
    top_button_full_with_override(
        ui,
        artwork,
        fallback_key,
        icon_override,
        label,
        false,
        DropdownArrow::OpenChevron,
    )
}

pub(super) fn top_button_full(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    selected: bool,
    arrow: DropdownArrow,
) -> Response {
    top_button_full_with_override(ui, artwork, key, None, label, selected, arrow)
}

pub(super) fn toolbar_button_width(
    ui: &Ui,
    has_icon: bool,
    label: &str,
    icon_size: f32,
    icon_inset: f32,
    icon_gap: f32,
    arrow: DropdownArrow,
) -> f32 {
    let label = tr(label);
    let label = label.as_ref();
    if label.is_empty() {
        return icon_size + icon_inset * 2.0 + 2.0;
    }
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let text_width = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font_id, Color32::WHITE).size().x);
    let effective_icon = if has_icon { icon_size } else { 0.0 };
    let spacing = if effective_icon > 0.0 { icon_gap } else { 0.0 };
    let arrow_width = match arrow {
        DropdownArrow::OpenChevron => 10.0,
        DropdownArrow::SolidTriangleRight => 12.0,
        DropdownArrow::None => 0.0,
    };
    icon_inset + effective_icon + spacing + text_width + arrow_width + 5.0
}

pub(super) fn top_small_button_with_icon(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    icon_override: Option<egui::TextureId>,
    label: &str,
    arrow: DropdownArrow,
) -> Response {
    let has_icon = icon_override.is_some() || artwork.glyphs.contains_key(key);
    let width = toolbar_button_width(ui, has_icon, label, 16.0, 4.0, 4.0, arrow);
    icon_button_impl_with_override(
        ui,
        artwork,
        key,
        icon_override,
        label,
        "instanceToolBar",
        IconButtonSpec {
            size: vec2(width.min(ui.available_width().max(0.0)), 24.0),
            icon_size: 16.0,
            icon_inset: 4.0,
            icon_gap: 4.0,
            selected: false,
            arrow,
        },
    )
}

fn top_button_full_with_override(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    icon_override: Option<egui::TextureId>,
    label: &str,
    selected: bool,
    arrow: DropdownArrow,
) -> Response {
    let has_icon = icon_override.is_some() || artwork.glyphs.contains_key(key);
    let width = toolbar_button_width(ui, has_icon, label, 24.0, 3.0, 6.0, arrow);
    icon_button_impl_with_override(
        ui,
        artwork,
        key,
        icon_override,
        label,
        "mainToolBar",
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
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    ui.painter().rect(
        rect,
        3.0,
        theme.button_hover_fill(),
        ui.visuals().widgets.inactive.bg_stroke,
        egui::StrokeKind::Inside,
    );
}

pub(super) fn sidebar_separator(ui: &mut Ui) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let color = super::theme::ResolvedTheme::from_ctx(ui.ctx()).separator_color();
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
        "instanceToolBar",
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
        "newsToolBar",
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

fn icon_button_impl(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    label: &str,
    toolbar: &'static str,
    spec: IconButtonSpec,
) -> Response {
    icon_button_impl_with_override(ui, artwork, key, None, label, toolbar, spec)
}

fn icon_button_impl_with_override(
    ui: &mut Ui,
    artwork: &Artwork,
    key: &str,
    icon_override: Option<egui::TextureId>,
    label: &str,
    toolbar: &'static str,
    spec: IconButtonSpec,
) -> Response {
    let label = tr(label);
    let label = label.as_ref();
    use super::theme::stylesheet::{WidgetAncestor, WidgetState};
    let IconButtonSpec {
        size,
        icon_size,
        icon_inset,
        icon_gap,
        selected,
        arrow,
    } = spec;
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let enabled = ui.is_enabled();
    let state = WidgetState::default().with(WidgetState::DISABLED, !enabled).with(WidgetState::CHECKED, selected);
    let toolbar_classes: &[&str] = if toolbar == "instanceToolBar" {
        &["QWidget", "QToolBar", "WideBar"]
    } else {
        &["QWidget", "QToolBar"]
    };
    let classes: &[&str] = if toolbar == "instanceToolBar" {
        &["QWidget", "QAbstractButton", "QToolButton", "ActionButton"]
    } else {
        &["QWidget", "QAbstractButton", "QToolButton"]
    };
    let orientation = if ui.layout().is_horizontal() { WidgetState::HORIZONTAL } else { WidgetState::VERTICAL };
    let ancestors = [
        WidgetAncestor { classes: &["QWidget", "QMainWindow"], name: Some("MainWindow"), state: WidgetState::default() },
        WidgetAncestor { classes: toolbar_classes, name: Some(toolbar), state: orientation },
    ];
    let style_for = |state| theme.scoped_widget(classes, &ancestors, None, None, state);
    let base_style = style_for(state);
    let size = base_style.minimum.map_or(size, |minimum| size.max(minimum));
    let [_, right_inset, _, icon_inset] = base_style.padding_sides(vec2(icon_inset, 0.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter().with_clip_rect(rect);
    let visuals = ui.style().interact(&response);
    let state = state.with(WidgetState::HOVER, response.hovered()).with(WidgetState::FOCUS, response.has_focus())
        .with(WidgetState::PRESSED, response.is_pointer_button_down_on());
    let styled = style_for(state);
    let radius = styled.radius.unwrap_or(CornerRadius::same(3));
    if let Some(fill) = styled.background {
        styled.paint_background(&painter, rect, radius, fill);
    } else if selected {
        painter.rect_filled(rect, radius, ui.visuals().selection.bg_fill);
    } else if response.hovered() || response.has_focus() || response.is_pointer_button_down_on() {
        painter.rect_filled(rect, radius, visuals.bg_fill);
    }
    if styled.border_width.is_some() || styled.border_color.is_some() {
        painter.rect_stroke(rect, radius, styled.stroke(visuals.bg_stroke), egui::StrokeKind::Inside);
    }
    if let Some(texture) = styled.image.as_deref().and_then(|path| super::theme::stylesheet::image_texture(ui.ctx(), path)) {
        painter.image(texture.id(), rect, egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    }
    super::accessibility::paint_focus(ui, &response);
    let mut label_x = rect.left() + icon_inset;
    if let Some(tex_id) = icon_override {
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
        } else {
            Color32::from_white_alpha(70)
        };
        painter.image(
            tex_id,
            icon_rect,
            egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            icon_tint,
        );
        label_x = icon_rect.right() + icon_gap;
    } else if let Some(icon) = artwork.glyph_for(key, enabled) {
        let icon_x = if label.is_empty() {
            rect.center().x - icon_size / 2.0
        } else {
            label_x
        };
        let icon_rect = egui::Rect::from_min_size(
            pos2(icon_x, rect.center().y - icon_size / 2.0),
            Vec2::splat(icon_size),
        );
        let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
        let icon_tint = if enabled {
            Color32::WHITE
        } else if artwork.disabled_glyphs.contains_key(key) {
            if theme.color_scheme == super::theme::ThemeColorScheme::Dark {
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
        let extra_right: f32 = match arrow {
            DropdownArrow::SolidTriangleRight => 12.0,
            DropdownArrow::OpenChevron => 10.0,
            DropdownArrow::None => 3.0,
        };
        let font = styled.font(ui, egui::TextStyle::Button.resolve(ui.style()));
        let galley = egui::WidgetText::from(egui::RichText::new(label).font(font)).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (rect.right() - label_x - extra_right.max(right_inset)).max(0.0),
            egui::TextStyle::Button,
        );
        let elided = galley.elided;
        let galley_pos = pos2(label_x, rect.center().y - galley.size().y / 2.0);
        let galley_rect = egui::Rect::from_min_size(galley_pos, galley.size());
        let text_color = styled.foreground.unwrap_or(if enabled {
            visuals.text_color()
        } else {
            theme.disabled.text
        });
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

/// Paints a crisp filled triangle (`down = true` for `▾`, `false` for `▴`) without relying on font glyphs.
pub(super) fn paint_vector_triangle(painter: &egui::Painter, center: Pos2, half_w: f32, half_h: f32, color: Color32, down: bool) {
    let pts = if down {
        vec![
            pos2(center.x - half_w, center.y - half_h),
            pos2(center.x + half_w, center.y - half_h),
            pos2(center.x, center.y + half_h),
        ]
    } else {
        vec![
            pos2(center.x - half_w, center.y + half_h),
            pos2(center.x + half_w, center.y + half_h),
            pos2(center.x, center.y - half_h),
        ]
    };
    painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Paints a crisp outline chevron (`down = true` for `⌄`, `false` for `⌃`) matching Windows 11 Qt controls.
pub(super) fn paint_vector_chevron(
    painter: &egui::Painter,
    center: Pos2,
    half_w: f32,
    half_h: f32,
    color: Color32,
    down: bool,
) {
    let pts = if down {
        vec![
            pos2(center.x - half_w, center.y - half_h),
            pos2(center.x, center.y + half_h),
            pos2(center.x + half_w, center.y - half_h),
        ]
    } else {
        vec![
            pos2(center.x - half_w, center.y + half_h),
            pos2(center.x, center.y - half_h),
            pos2(center.x + half_w, center.y + half_h),
        ]
    };
    painter.add(egui::Shape::line(pts, Stroke::new(1.2_f32, color)));
}

/// Renders a Qt-style `MenuButtonPopup` split button (main clickable action + separated vector dropdown trigger).
/// Returns `true` when the primary button body is clicked while enabled.
pub(super) fn menu_split_button(
    ui: &mut Ui,
    id_salt: &str,
    label: &str,
    size: Vec2,
    enabled: bool,
    popup_above: bool,
    menu_contents: impl FnOnce(&mut Ui),
) -> bool {
    let label = tr(label);
    let label = label.as_ref();
    use super::theme::stylesheet::WidgetState;
    let popup_id = ui.make_persistent_id(id_salt);
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let classes = &["QWidget", "QAbstractButton", "QToolButton"];
    let base_state = WidgetState::MENU_BUTTON_POPUP.with(WidgetState::DISABLED, !enabled);
    let popup_open = ui.memory(|m| m.is_popup_open(popup_id));
    let base_state = base_state.with(WidgetState::OPEN, popup_open);
    let base = theme.widget(classes, None, base_state);
    let menu_base = theme.widget(classes, Some("menu-button"), base_state);
    let size = base.minimum.map_or(size, |minimum| size.max(minimum));
    let font = base.font(ui, egui::TextStyle::Button.resolve(ui.style()));
    let text_color = base.foreground.unwrap_or(if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    });
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text_color);
    let arrow_w = menu_base.minimum.filter(|minimum| minimum.x > 0.0)
        .map_or(18.0, |minimum| minimum.x + 2.0 * menu_base.border_width.unwrap_or_default());
    let [_, pad_right, _, pad_left] = base.padding_sides(vec2(10.0, 0.0));
    // QSS tool-button right padding reserves space for the popup button.
    let actual_w = size.x.max(galley.size().x + pad_left + pad_right.max(10.0 + arrow_w));
    let (rect, resp) = ui.allocate_exact_size(
        vec2(actual_w, size.y.max(galley.size().y)),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let sep_x = rect.right() - arrow_w;
    let widget_visuals = if !enabled {
        &ui.visuals().widgets.noninteractive
    } else if popup_open {
        &ui.visuals().widgets.active
    } else if resp.hovered() || resp.has_focus() {
        &ui.visuals().widgets.hovered
    } else {
        &ui.visuals().widgets.inactive
    };
    let state = base_state
        .with(WidgetState::HOVER, resp.hovered()).with(WidgetState::PRESSED, resp.is_pointer_button_down_on())
        .with(WidgetState::FOCUS, resp.has_focus());
    let styled = theme.widget(classes, None, state);
    let bg = styled.background.unwrap_or(if !enabled {
        widget_visuals.weak_bg_fill
    } else {
        widget_visuals.bg_fill
    });
    let stroke = styled.stroke(widget_visuals.bg_stroke);
    let corner_radius = styled.radius.unwrap_or(widget_visuals.corner_radius);
    let text_color = styled.foreground.unwrap_or(text_color);

    let p = ui.painter();
    styled.paint_background(p, rect, corner_radius, bg);
    p.rect_stroke(rect, corner_radius, stroke, egui::StrokeKind::Inside);
    let menu_state = state.with(WidgetState::HOVER, resp.hovered()
        && ui.input(|input| input.pointer.hover_pos().is_some_and(|pos| pos.x >= sep_x)));
    let menu = theme.widget(classes, Some("menu-button"), menu_state);
    let menu_rect = egui::Rect::from_min_max(pos2(sep_x, rect.top()), rect.max);
    let menu_radius = menu.radius.unwrap_or(CornerRadius { ne: corner_radius.ne, se: corner_radius.se, ..CornerRadius::ZERO });
    if let Some(fill) = menu.background {
        menu.paint_background(p, menu_rect, menu_radius, fill);
    }
    if menu.has_border() {
        let edges = [0, 1, 2, 3].map(|side| menu.side_stroke(side, Stroke::NONE));
        paint_tab_edges(p, menu_rect, menu_radius, edges, true);
    } else {
        p.vline(
            sep_x,
            (rect.top() + 4.0)..=(rect.bottom() - 4.0),
            Stroke::new(1.0_f32, stroke.color.gamma_multiply(0.8)),
        );
    }
    let main_rect = egui::Rect::from_min_max(rect.min, pos2(sep_x, rect.bottom()));
    p.galley(
        pos2(main_rect.center().x - galley.size().x * 0.5, main_rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    let arrow_style = theme.widget(classes, Some("menu-arrow"), menu_state);
    let fallback_arrow = theme.widget(&["QPushButton", "QToolButton"], Some("menu-indicator"), menu_state);
    let menu_color = arrow_style.foreground.or(menu.foreground).unwrap_or(text_color);
    let arrow_center = menu_rect.center() + arrow_style.offset;
    let image = arrow_style.image.as_deref().or(fallback_arrow.image.as_deref());
    let menu_painter = p.with_clip_rect(ui.clip_rect().intersect(menu_rect));
    if let Some(texture) = image.and_then(|path| super::theme::stylesheet::image_texture(ui.ctx(), path)) {
        let minimum = arrow_style.minimum.unwrap_or_default();
        let image_size = vec2(if minimum.x > 0.0 { minimum.x } else { 12.0 }, if minimum.y > 0.0 { minimum.y } else { 12.0 });
        let area = egui::Rect::from_center_size(arrow_center, image_size);
        menu_painter.image(texture.id(), area, egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    } else if theme.uses_windows11_controls() {
        paint_vector_chevron(&menu_painter, arrow_center + vec2(0.0, 0.5), 3.0, 1.7, menu_color, true);
    } else {
        paint_vector_triangle(&menu_painter, arrow_center + vec2(0.0, 0.5), 3.2, 2.2, menu_color, true);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));

    let mut primary_clicked = false;
    if enabled {
        let arrow_clicked = resp.clicked()
            && resp.interact_pointer_pos().is_some_and(|pos| pos.x >= sep_x);
        if arrow_clicked {
            ui.memory_mut(|m| m.toggle_popup(popup_id));
        } else if resp.clicked() {
            primary_clicked = true;
        }
    }

    let placement = if popup_above {
        egui::AboveOrBelow::Above
    } else {
        egui::AboveOrBelow::Below
    };
    ui.scope(|ui| {
        let style = ui.style_mut();
        style.spacing.menu_margin = Margin::symmetric(4, 3);
        style.spacing.item_spacing = vec2(0.0, 1.0);
        style.visuals.menu_corner_radius = CornerRadius::same(3);
        style.visuals.window_fill = theme.active.window;
        style.visuals.window_stroke = Stroke::new(1.0_f32, theme.border_color());
        egui::popup_above_or_below_widget(
            ui,
            popup_id,
            &resp,
            placement,
            egui::PopupCloseBehavior::CloseOnClick,
            menu_contents,
        );
    });
    primary_clicked
}

pub(super) const WIDEBAR_BUTTON_HEIGHT: f32 = 24.0;
pub(super) const WIDEBAR_SPACING_Y: f32 = 2.0;
pub(super) const WIDEBAR_SEPARATOR_HEIGHT: f32 = 8.0;
pub(super) const WIDEBAR_MIN_WIDTH: f32 = 100.0;

/// Computes the right-hand `WideBar` width (`>= min_w`) so both plain action buttons and split
/// menu buttons render on a single line without wrapping, matching upstream Qt `WideBar`.
pub(super) fn widebar_width(ui: &Ui, buttons: &[&str], menus: &[&str], min_w: f32) -> f32 {
    let font = FontId::proportional(12.0);
    let fg = ui.visuals().text_color();
    let win11_inset = if super::theme::ResolvedTheme::from_ctx(ui.ctx()).uses_windows11_controls() {
        2.0
    } else {
        0.0
    };
    let mut width = min_w;
    for label in buttons {
        let w = ui.painter().layout_no_wrap(tr(label).into_owned(), font.clone(), fg).size().x
            + 22.0
            + win11_inset;
        width = width.max(w);
    }
    for label in menus {
        let w = ui.painter().layout_no_wrap(tr(label).into_owned(), font.clone(), fg).size().x
            + 30.0
            + win11_inset;
        width = width.max(w);
    }
    width.ceil()
}

/// Simpler two-region `WideBar` that renders top items cleanly at the top and optional bottom items flush at bottom,
/// with vertical ScrollArea fallback only when needed so nothing overflows `height`.
pub(super) fn widebar_split_panel(
    ui: &mut Ui,
    id_salt: &str,
    width: f32,
    height: f32,
    bottom_rows: usize,
    top_body: impl FnOnce(&mut Ui, f32),
    bottom_body: impl FnOnce(&mut Ui, f32),
) {
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let win11 = theme.uses_windows11_controls();
    let top_inset = if win11 { 3.0 } else { 0.0 };
    let left_inset = if win11 { 2.0 } else { 0.0 };
    let bottom_h = if bottom_rows > 0 {
        bottom_rows as f32 * WIDEBAR_BUTTON_HEIGHT
            + (bottom_rows.saturating_sub(1)) as f32 * WIDEBAR_SPACING_Y
            + 6.0
    } else {
        0.0
    };
    let top_h = (height - top_inset - bottom_h).max(WIDEBAR_BUTTON_HEIGHT);
    let outer = ui.allocate_ui_with_layout(
        vec2(width, height),
        Layout::top_down(Align::Min),
        |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.set_min_height(height);
            ui.set_max_height(height);
            ui.spacing_mut().item_spacing.y = 0.0;
            let content_w = (width - left_inset).max(1.0);

            if top_inset > 0.0 {
                ui.add_space(top_inset);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if left_inset > 0.0 {
                    ui.add_space(left_inset);
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.allocate_ui_with_layout(vec2(content_w, top_h), Layout::top_down(Align::Min), |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt(id_salt)
                            .auto_shrink([false, false])
                            .max_height(top_h)
                            .show(ui, |ui| {
                                ui.set_width(content_w);
                                ui.spacing_mut().item_spacing.y = WIDEBAR_SPACING_Y;
                                let inner_w = ui.available_width().min(content_w).max(1.0);
                                top_body(ui, inner_w);
                            });
                    });
                    if bottom_rows > 0 {
                        ui.add_space(6.0);
                        ui.allocate_ui_with_layout(
                            vec2(content_w, bottom_h - 6.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(content_w);
                                ui.spacing_mut().item_spacing.y = WIDEBAR_SPACING_Y;
                                bottom_body(ui, content_w);
                            },
                        );
                    }
                });
            });
        },
    );
    if win11 {
        let r = outer.response.rect;
        ui.painter().hline(r.left()..=r.right(), r.top(), Stroke::new(1.0_f32, theme.control_border_color()));
        ui.painter().vline(r.left(), r.top()..=r.bottom(), Stroke::new(1.0_f32, theme.separator_color()));
    }
}

fn widebar_button_layout(ui: &Ui, label: &str, max_text_w: f32, fg: Color32) -> (std::sync::Arc<egui::Galley>, f32) {
    let label = tr(label);
    let label = label.as_ref();
    let font = FontId::proportional(12.0);
    let single = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), fg);
    if single.size().x <= max_text_w {
        return (single, WIDEBAR_BUTTON_HEIGHT);
    }
    let mut job = egui::text::LayoutJob::single_section(
        label.to_owned(),
        egui::TextFormat::simple(font, fg),
    );
    job.halign = Align::Center;
    job.wrap = egui::epaint::text::TextWrapping {
        max_width: max_text_w.max(24.0),
        ..Default::default()
    };
    let wrapped = ui.painter().layout_job(job);
    let height = WIDEBAR_BUTTON_HEIGHT.max(wrapped.size().y.ceil() + 8.0);
    (wrapped, height)
}

fn widebar_fg_and_hover_frame(
    ui: &Ui,
    resp: &Response,
    enabled: bool,
    popup_open: bool,
) -> (Color32, Option<(Color32, Stroke, CornerRadius)>) {
    let fg = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let frame = if !enabled {
        None
    } else if popup_open || resp.is_pointer_button_down_on() {
        Some((
            ui.visuals().widgets.active.bg_fill,
            ui.visuals().widgets.hovered.bg_stroke,
            ui.visuals().widgets.active.corner_radius,
        ))
    } else if resp.hovered() || resp.has_focus() {
        Some((
            ui.visuals().widgets.hovered.bg_fill,
            ui.visuals().widgets.hovered.bg_stroke,
            ui.visuals().widgets.hovered.corner_radius,
        ))
    } else {
        None
    };
    (fg, frame)
}

/// Flat Qt `WideBar` `ActionButton` (centered text, wraps long labels cleanly on narrow rails).
pub(super) fn widebar_button(ui: &mut Ui, width: f32, label: &str, enabled: bool) -> Response {
    let fg_color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let max_text_w = (width - 10.0).max(24.0);
    let (galley, btn_h) = widebar_button_layout(ui, label, max_text_w, fg_color);
    let (rect, resp) = ui.allocate_exact_size(
        vec2(width, btn_h),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    if ui.is_rect_visible(rect) {
        let p = ui.painter().with_clip_rect(rect);
        let (fg, frame) = widebar_fg_and_hover_frame(ui, &resp, enabled, false);
        if let Some((fill, stroke, corner)) = frame {
            p.rect(rect, corner, fill, stroke, egui::StrokeKind::Inside);
        }
        p.galley(
            pos2(
                rect.center().x - galley.rect.center().x,
                rect.center().y - galley.rect.center().y,
            ),
            galley,
            fg,
        );
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    resp
}

/// Flat `WideBar` `ActionButton` with right-side separated dropdown triangle (Qt `MenuButtonPopup`).
/// Returns `(primary_clicked, full_response)`.
pub(super) fn widebar_menu_button(
    ui: &mut Ui,
    id_salt: &str,
    width: f32,
    label: &str,
    enabled: bool,
    menu_contents: impl FnOnce(&mut Ui),
) -> (bool, Response) {
    let popup_id = ui.make_persistent_id(id_salt);
    let fg_color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let arrow_w = 14.0_f32;
    let max_text_w = (width - arrow_w - 8.0).max(24.0);
    let (galley, btn_h) = widebar_button_layout(ui, label, max_text_w, fg_color);
    let (rect, resp) = ui.allocate_exact_size(
        vec2(width, btn_h),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let sep_x = rect.right() - arrow_w;
    let popup_open = ui.memory(|m| m.is_popup_open(popup_id));
    if ui.is_rect_visible(rect) {
        let p = ui.painter().with_clip_rect(rect);
        let (fg, frame) = widebar_fg_and_hover_frame(ui, &resp, enabled, popup_open);
        if let Some((fill, stroke, corner)) = frame {
            p.rect(rect, corner, fill, stroke, egui::StrokeKind::Inside);
            p.vline(sep_x, (rect.top() + 4.0)..=(rect.bottom() - 4.0), stroke);
        }
        let text_area = egui::Rect::from_min_max(rect.min, pos2(sep_x, rect.bottom()));
        p.galley(
            pos2(
                text_area.center().x - galley.rect.center().x,
                text_area.center().y - galley.rect.center().y,
            ),
            galley,
            fg,
        );
        if super::theme::ResolvedTheme::from_ctx(ui.ctx()).uses_windows11_controls() {
            paint_vector_chevron(&p, pos2(sep_x + arrow_w * 0.5, rect.center().y + 0.5), 2.8, 1.6, fg, true);
        } else {
            paint_vector_triangle(&p, pos2(sep_x + arrow_w * 0.5, rect.center().y + 0.5), 2.8, 1.9, fg, true);
        }
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));

    let mut primary = false;
    if enabled && resp.clicked() {
        let on_arrow = resp.interact_pointer_pos().is_some_and(|pos| pos.x >= sep_x);
        if on_arrow {
            ui.memory_mut(|m| m.toggle_popup(popup_id));
        } else {
            primary = true;
        }
    }
    popup_menu_below_widget(
        ui,
        popup_id,
        &resp,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        menu_contents,
    );
    (primary, resp)
}

pub(super) fn widebar_separator(ui: &mut Ui) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, WIDEBAR_SEPARATOR_HEIGHT), Sense::hover());
    let color = super::theme::ResolvedTheme::from_ctx(ui.ctx()).separator_color();
    ui.painter().hline((rect.left() + 4.0)..=(rect.right() - 4.0), rect.center().y, Stroke::new(1.0_f32, color));
}

/// Qt checkable `QGroupBox` matching `settings_group_box` border & header layout with an inline checkbox on the top border.
pub(super) fn checkable_settings_group_box<R>(
    ui: &mut Ui,
    title: &str,
    checked: &mut bool,
    body: impl FnOnce(&mut Ui) -> R,
) -> (bool, R) {
    let title = tr(title);
    let title = title.as_ref();
    let width = ui.available_width().max(80.0);
    let parent_enabled = ui.is_enabled();
    let title_font = FontId::proportional(12.5);
    let text_color = if parent_enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let title_galley = ui.painter().layout_no_wrap(title.to_owned(), title_font, text_color);
    let title_size = title_galley.size();
    let header_h = title_size.y.max(16.5);
    let left_x = ui.cursor().left();
    let top_y = ui.cursor().top();
    let border_top_y = top_y + header_h * 0.5;
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let (highlight_bg, _) = theme.highlight_colors();
    let base_bg = theme.active.base;

    let cb_row_w = (13.0 + 6.0 + title_size.x + 6.0).min(width - 12.0).max(24.0);
    let check_rect = egui::Rect::from_min_size(pos2(left_x + 8.0, top_y), vec2(cb_row_w, header_h));
    let check_resp = ui.interact(
        check_rect,
        ui.make_persistent_id(("chk_group_box", title, left_x as i32, top_y as i32)),
        if parent_enabled { Sense::click() } else { Sense::hover() },
    );
    let toggled = if parent_enabled && check_resp.clicked() {
        *checked = !*checked;
        true
    } else {
        false
    };
    check_resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, parent_enabled, *checked, title));

    ui.add_space(header_h + 2.0);
    let pad_x = 9.0_f32;
    let inner = ui
        .horizontal(|ui| {
            ui.add_space(pad_x);
            ui.add_enabled_ui(*checked, |ui| {
                ui.vertical(|ui| {
                    let inner_w = (width - pad_x * 2.0).max(40.0);
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    ui.spacing_mut().item_spacing.y = 5.0;
                    body(ui)
                })
                .inner
            })
            .inner
        })
        .inner;
    let bottom_pad = 8.0_f32;
    let box_bottom = ui.cursor().top() + bottom_pad;
    ui.add_space(bottom_pad);

    let right_x = left_x + width;
    let gap_left = (check_rect.left() - 3.0).max(left_x + 2.0);
    let gap_right = (check_rect.right() + 2.0).min(right_x - 2.0);
    let p = ui.painter();
    p.hline(left_x..=gap_left, border_top_y, border);
    p.hline(gap_right..=right_x, border_top_y, border);
    p.vline(left_x, border_top_y..=box_bottom, border);
    p.vline(right_x, border_top_y..=box_bottom, border);
    p.hline(left_x..=right_x, box_bottom, border);

    let ind = egui::Rect::from_min_size(pos2(check_rect.left(), border_top_y - 6.5), vec2(13.0, 13.0));
    let outline = theme.checkbox_border_color(parent_enabled, check_resp.hovered(), highlight_bg);
    if *checked {
        let fill = if parent_enabled { highlight_bg } else { highlight_bg.gamma_multiply(0.45) };
        p.rect_filled(ind, 2.0, fill);
        p.rect_stroke(ind, 2.0, Stroke::new(1.0_f32, fill), egui::StrokeKind::Inside);
        let check_fg = theme.checkbox_checkmark_color(fill, parent_enabled);
        p.line_segment([ind.left_top() + vec2(3.0, 6.8), ind.left_top() + vec2(5.6, 9.6)], Stroke::new(1.8_f32, check_fg));
        p.line_segment([ind.left_top() + vec2(5.6, 9.6), ind.left_top() + vec2(10.2, 3.6)], Stroke::new(1.8_f32, check_fg));
    } else {
        p.rect_filled(ind, 2.0, base_bg);
        p.rect_stroke(ind, 2.0, Stroke::new(1.0_f32, outline), egui::StrokeKind::Inside);
    }
    p.galley(pos2(ind.right() + 6.0, border_top_y - title_size.y * 0.5), title_galley, text_color);

    (toggled, inner)
}

/// One parsed Minecraft `§` styled span for `InfoFrame`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct McSpan {
    pub(super) text: String,
    pub(super) color: Option<Color32>,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) underline: bool,
    pub(super) strikethrough: bool,
}

pub(super) fn parse_mc_color_codes(input: &str) -> Vec<McSpan> {
    let color_for = |code: char| -> Option<Color32> {
        Some(match code.to_ascii_lowercase() {
            '0' => Color32::from_rgb(0x00, 0x00, 0x00),
            '1' => Color32::from_rgb(0x00, 0x00, 0xAA),
            '2' => Color32::from_rgb(0x00, 0xAA, 0x00),
            '3' => Color32::from_rgb(0x00, 0xAA, 0xAA),
            '4' => Color32::from_rgb(0xAA, 0x00, 0x00),
            '5' => Color32::from_rgb(0xAA, 0x00, 0xAA),
            '6' => Color32::from_rgb(0xFF, 0xAA, 0x00),
            '7' => Color32::from_rgb(0xAA, 0xAA, 0xAA),
            '8' => Color32::from_rgb(0x55, 0x55, 0x55),
            '9' => Color32::from_rgb(0x55, 0x55, 0xFF),
            'a' => Color32::from_rgb(0x55, 0xFF, 0x55),
            'b' => Color32::from_rgb(0x55, 0xFF, 0xFF),
            'c' => Color32::from_rgb(0xFF, 0x55, 0x55),
            'd' => Color32::from_rgb(0xFF, 0x55, 0xFF),
            'e' => Color32::from_rgb(0xFF, 0xFF, 0x55),
            'f' => Color32::from_rgb(0xFF, 0xFF, 0xFF),
            _ => return None,
        })
    };
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut cur_color = None;
    let mut bold = false;
    let mut italic = false;
    let mut underline = false;
    let mut strikethrough = false;
    let flush = |spans: &mut Vec<McSpan>, buf: &mut String, color, bold, italic, underline, strikethrough| {
        if !buf.is_empty() {
            spans.push(McSpan {
                text: std::mem::take(buf),
                color,
                bold,
                italic,
                underline,
                strikethrough,
            });
        }
    };
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '§'
            && let Some(&code) = chars.peek()
        {
            chars.next();
            if let Some(c) = color_for(code) {
                flush(&mut spans, &mut buf, cur_color, bold, italic, underline, strikethrough);
                cur_color = Some(c);
            } else {
                match code.to_ascii_lowercase() {
                    'l' => {
                        flush(&mut spans, &mut buf, cur_color, bold, italic, underline, strikethrough);
                        bold = true;
                    }
                    'o' => {
                        flush(&mut spans, &mut buf, cur_color, bold, italic, underline, strikethrough);
                        italic = true;
                    }
                    'n' => {
                        flush(&mut spans, &mut buf, cur_color, bold, italic, underline, strikethrough);
                        underline = true;
                    }
                    'm' => {
                        flush(&mut spans, &mut buf, cur_color, bold, italic, underline, strikethrough);
                        strikethrough = true;
                    }
                    'r' => {
                        flush(&mut spans, &mut buf, cur_color, bold, italic, underline, strikethrough);
                        cur_color = None;
                        bold = false;
                        italic = false;
                        underline = false;
                        strikethrough = false;
                    }
                    _ => {
                        buf.push('§');
                        buf.push(code);
                    }
                }
            }
        } else {
            buf.push(ch);
        }
    }
    flush(&mut spans, &mut buf, cur_color, bold, italic, underline, strikethrough);
    spans
}

pub(super) fn collapse_double_newlines_and_elide(raw: &str, max_chars: usize) -> (String, bool) {
    let trimmed = raw.trim();
    let mut collapsed = String::with_capacity(trimmed.len());
    let mut prev_nl = false;
    for ch in trimmed.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            if prev_nl {
                continue;
            }
            prev_nl = true;
        } else {
            prev_nl = false;
        }
        collapsed.push(ch);
    }
    let char_count = collapsed.chars().count();
    if char_count > max_chars {
        let elided: String = collapsed.chars().take(max_chars.saturating_sub(3)).collect();
        (elided, true)
    } else {
        (collapsed, false)
    }
}

#[derive(Clone, Default)]
pub(super) struct InfoFrameContent {
    pub(super) name: String,
    pub(super) homepage: String,
    pub(super) authors: Vec<String>,
    pub(super) description: String,
    pub(super) issue_tracker: String,
    pub(super) licenses: Vec<(String, String, String)>,
    pub(super) icon: Option<egui::TextureId>,
}

impl InfoFrameContent {
    pub(super) fn is_empty(&self) -> bool {
        self.name.is_empty()
            && self.description.is_empty()
            && self.issue_tracker.is_empty()
            && self.licenses.is_empty()
    }
}

pub(super) const EDITOR_SEARCH_HEIGHT: f32 = 24.0;
pub(super) const EDITOR_SEARCH_MARGIN: Margin = Margin::symmetric(6, 2);

/// Draw the search field inside the space reserved at the bottom of the page.
pub(super) fn editor_search_edit(
    ui: &mut Ui,
    edit: egui::TextEdit<'_>,
    width: f32,
) -> egui::text_edit::TextEditOutput {
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.hovered.expansion = 0.0;
        widgets.active.expansion = 0.0;
        edit.hint_text(tr("Search"))
            .margin(EDITOR_SEARCH_MARGIN)
            .desired_width((width - EDITOR_SEARCH_MARGIN.sum().x).max(24.0))
            .min_size(vec2(width, EDITOR_SEARCH_HEIGHT))
            .vertical_align(Align::Center)
            .show(ui)
    }).inner
}

const INFO_FRAME_MAX_HEIGHT: f32 = 120.0;
const INFO_FRAME_ICON_SIZE: f32 = 64.0;

fn draw_info_frame_sections(
    ui: &mut Ui,
    content: &InfoFrameContent,
    full_popup: &mut Option<String>,
) {
    if !content.name.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let display_name = parse_mc_color_codes(&content.name)
                .into_iter()
                .map(|s| s.text)
                .collect::<String>();
            if !content.homepage.is_empty() {
                ui.hyperlink_to(RichText::new(display_name).strong(), &content.homepage)
                    .on_hover_text(&content.homepage);
            } else {
                render_mc_spans(ui, &parse_mc_color_codes(&content.name));
            }
            if !content.authors.is_empty() {
                ui.label(localization::tr_args("by %1", &[&content.authors.join(", ")]));
            }
        });
    }
    if !content.description.is_empty() {
        let (shown, elided) = collapse_double_newlines_and_elide(&content.description, 290);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            render_mc_spans(ui, &parse_mc_color_codes(&shown));
            if elided && ui.link("...").clicked() {
                *full_popup = Some(content.description.clone());
            }
        });
    }
    if !content.issue_tracker.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.label(tr("Report issues to:"));
            ui.hyperlink_to(&content.issue_tracker, &content.issue_tracker);
        });
    }
    if !content.licenses.is_empty() {
        let joined_full = content
            .licenses
            .iter()
            .map(|(n, u, d)| {
                let base = if !n.is_empty() { n.as_str() } else { u.as_str() };
                if !d.is_empty() && d != n {
                    format!("{base} {d}")
                } else {
                    base.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(tr("License:"));
            if joined_full.chars().count() > 290 {
                let (short, _) = collapse_double_newlines_and_elide(&joined_full, 290);
                ui.label(short);
                if ui.link("...").clicked() {
                    *full_popup = Some(format!("License: {joined_full}"));
                }
            } else {
                for (idx, (name, url, desc)) in content.licenses.iter().enumerate() {
                    if idx > 0 {
                        ui.label(",");
                    }
                    let lbl = if !name.is_empty() { name } else { url };
                    if !url.is_empty() {
                        ui.hyperlink_to(lbl, url);
                    } else if !lbl.is_empty() {
                        ui.label(lbl);
                    }
                    if !desc.is_empty() && desc != name {
                        ui.label(desc);
                    }
                }
            }
        });
    }
}

/// Computes the rendered outer height of [`info_frame`] at `width`, clamped to `120px`.
pub(super) fn measure_info_frame_height(
    ui: &mut Ui,
    width: f32,
    fixed_height: Option<f32>,
    content: &InfoFrameContent,
) -> f32 {
    if content.is_empty() {
        return 0.0;
    }
    if let Some(h) = fixed_height {
        return h.min(INFO_FRAME_MAX_HEIGHT);
    }
    let icon_space = if content.icon.is_some() {
        INFO_FRAME_ICON_SIZE + 6.0
    } else {
        0.0
    };
    let vertical_padding = 6;
    let margin_x = 14.0;
    let margin_y = (vertical_padding * 2 + 2) as f32;
    let text_w = (width - icon_space - margin_x).max(40.0);
    let mut measure_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("info_frame_measure", &content.name, width.round() as i32))
            .invisible()
            .sizing_pass()
            .max_rect(egui::Rect::from_min_size(
                ui.next_widget_position(),
                vec2(text_w, INFO_FRAME_MAX_HEIGHT),
            ))
            .layout(Layout::top_down(Align::Min)),
    );
    measure_ui.set_width(text_w);
    measure_ui.set_max_width(text_w);
    measure_ui.spacing_mut().item_spacing.y = 3.0;
    let mut unused_popup = None;
    draw_info_frame_sections(&mut measure_ui, content, &mut unused_popup);
    let natural_h = (measure_ui.min_rect().height() + margin_y).ceil();
    natural_h
        .max(if content.icon.is_some() { INFO_FRAME_ICON_SIZE } else { 0.0 })
        .min(INFO_FRAME_MAX_HEIGHT)
}

/// Renders upstream `InfoFrame` (max height 120px, collapsible to 0 when empty, `...` detail trigger).
/// Returns `Some(full_text)` when user clicks an elided `...` link to open full selectable dialog.
pub(super) fn info_frame(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    fixed_height: Option<f32>,
    content: &InfoFrameContent,
) -> Option<String> {
    if content.is_empty() {
        return None;
    }
    let mut full_popup = None;
    let (base_bg, _) = Launcher::prism_base_colors(ui.visuals());
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let height = fixed_height.unwrap_or(INFO_FRAME_MAX_HEIGHT);

    egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(Stroke::NONE)
        .inner_margin(Margin::ZERO)
        .show(ui, |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.set_max_height(height);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let icon = content.icon.map(|texture| {
                    let (_, rect) = ui.allocate_space(Vec2::splat(INFO_FRAME_ICON_SIZE));
                    (texture, rect)
                });
                let vertical_padding = if fixed_height.is_some() { 3 } else { 6 };
                let details_frame = egui::Frame::new()
                    .fill(base_bg)
                    .stroke(border)
                    .corner_radius(0.0)
                    .inner_margin(Margin::symmetric(6, vertical_padding));
                let margin_height = details_frame.total_margin().sum().y;
                let details = ui.vertical(|ui| {
                    details_frame.show(ui, |ui| {
                        if icon.is_some() {
                            ui.set_min_height(INFO_FRAME_ICON_SIZE - margin_height);
                        }
                        let scroll_height = height - margin_height;
                        let mut scroll = egui::ScrollArea::vertical()
                            .id_salt(id_salt)
                            .auto_shrink([false, fixed_height.is_none()])
                            .max_height(scroll_height);
                        if fixed_height.is_some() {
                            scroll = scroll.min_scrolled_height(scroll_height);
                        }
                        scroll
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 3.0;
                                draw_info_frame_sections(ui, content, &mut full_popup);
                            });
                    });
                });
                if let Some((texture, rect)) = icon {
                    let offset_y = details.response.rect.center().y - rect.center().y;
                    ui.painter().image(
                        texture,
                        rect.translate(vec2(0.0, offset_y)),
                        egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
            });
        });

    full_popup
}

fn render_mc_spans(ui: &mut Ui, spans: &[McSpan]) {
    let mut job = egui::text::LayoutJob::default();
    let default_color = ui.visuals().text_color();
    for span in spans {
        let mut fmt = egui::TextFormat {
            font_id: FontId::proportional(12.5),
            color: span.color.unwrap_or(default_color),
            italics: span.italic,
            underline: if span.underline {
                Stroke::new(1.0_f32, span.color.unwrap_or(default_color))
            } else {
                Stroke::NONE
            },
            strikethrough: if span.strikethrough {
                Stroke::new(1.0_f32, span.color.unwrap_or(default_color))
            } else {
                Stroke::NONE
            },
            ..Default::default()
        };
        if span.bold {
            fmt.color = span.color.unwrap_or_else(|| ui.visuals().strong_text_color());
        }
        job.append(&span.text, 0.0, fmt);
    }
    ui.label(job);
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum ColumnSizing {
    Fixed(f32),
    Stretch { min: f32 },
    Interactive(f32),
}

pub(super) struct DataTableColumn<'a> {
    pub(super) id: &'a str,
    pub(super) title: &'a str,
    pub(super) sizing: ColumnSizing,
    pub(super) sortable: bool,
    pub(super) tooltip: Option<&'a str>,
}

pub(super) struct DataTableSpec<'a> {
    pub(super) id_salt: &'a str,
    pub(super) accessible_name: &'a str,
    pub(super) multiselect: bool,
    pub(super) size: Vec2,
    pub(super) columns: &'a [DataTableColumn<'a>],
    pub(super) empty_hint: Option<&'a str>,
    pub(super) row_count: usize,
    pub(super) row_height: Option<f32>,
}

/// Generalized upstream `QTreeView` framed alternating table supporting Stretch columns, clickable sort headers,
/// optional header right-click column visibility menu, and fixed vertical height.
/// Paints alternating stripe and optional hover/selection overlay on a table row, using Windows 11
/// inset rounded pills or full-bleed Classic/Fusion fills.
pub(super) fn paint_table_row_background(
    painter: &egui::Painter,
    row_rect: egui::Rect,
    theme: &super::theme::ResolvedTheme,
    alternate: bool,
    overlay_fill: Option<Color32>,
) {
    if alternate {
        painter.rect_filled(row_rect, 0.0, theme.active.alternate_base);
    }
    if let Some(color) = overlay_fill {
        if theme.uses_windows11_controls() {
            painter.rect_filled(row_rect.shrink2(vec2(2.0, 0.0)), 3.5, color);
        } else {
            painter.rect_filled(row_rect, 0.0, color);
        }
    }
}

pub(super) fn data_table_frame(
    ui: &mut Ui,
    spec: DataTableSpec<'_>,
    sort_col: &mut Option<(usize, bool)>,
    mut header_menu: Option<&mut dyn FnMut(&mut Ui)>,
    mut draw_row: impl FnMut(&mut Ui, usize, &[f32], f32),
) -> Option<(usize, f32)> {
    let DataTableSpec { id_salt, accessible_name, multiselect, size, columns, empty_hint, row_count, row_height } = spec;
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let base_bg = theme.active.base;
    let header_bg = theme.table_header_fill();
    let win11 = theme.uses_windows11_controls();
    let frame_corner = if win11 { 4.0 } else { 0.0 };
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let inner_w = (size.x - 4.0).max(80.0);
    let total_h = size.y.max(60.0);
    let header_h = if win11 { 24.0_f32 } else { 22.0_f32 };
    let inner_total_h = (total_h - 4.0).max(56.0);

    // Compute exact pixel widths matching Qt QHeaderView::Stretch / Interactive / Fixed
    let mut fixed_sum = 0.0_f32;
    let mut stretch_count = 0usize;
    let mut col_widths: Vec<f32> = columns
        .iter()
        .map(|col| match col.sizing {
            ColumnSizing::Fixed(w) | ColumnSizing::Interactive(w) => {
                fixed_sum += w;
                w
            }
            ColumnSizing::Stretch { min } => {
                stretch_count += 1;
                min
            }
        })
        .collect();
    let reserve_scroll = 14.0_f32;
    let usable_w = (inner_w - reserve_scroll).max(60.0);
    if stretch_count > 0 {
        let stretch_total = (usable_w - fixed_sum).max(0.0);
        let each = stretch_total / stretch_count as f32;
        for (idx, col) in columns.iter().enumerate() {
            if let ColumnSizing::Stretch { min } = col.sizing {
                col_widths[idx] = each.max(min);
            }
        }
    }

    let resizable = header_menu.is_some();
    let table_w = if resizable {
        inner_w.max(col_widths.iter().sum::<f32>() + reserve_scroll)
    } else {
        inner_w
    };
    let scroll_h = if table_w > inner_w { 14.0 } else { 0.0 };
    let body_h = (inner_total_h - header_h - scroll_h - 1.0).max(32.0);
    let mut resized = None;

    let ctx = ui.ctx().clone();
    let grid = ui.make_persistent_id((id_salt, "data_table_accessibility"));
    super::accessibility::container(&ctx, grid, egui::accesskit::Role::Grid, &tr(accessible_name));
    ctx.accesskit_node_builder(grid, |node| {
        node.set_row_count(row_count);
        node.set_column_count(columns.len());
        if multiselect { node.set_multiselectable(); }
    });
    ctx.with_accessibility_parent(grid, || egui::Frame::new()
        .fill(base_bg)
        .stroke(border)
        .corner_radius(frame_corner)
        .inner_margin(Margin::same(1))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_height(inner_total_h);

            let viewport = egui::Rect::from_min_size(
                ui.next_widget_position(),
                vec2(inner_w, inner_total_h),
            );
            let visible_clip = ui.clip_rect().intersect(viewport);
            let viewport_hdr = egui::Rect::from_min_size(viewport.min, vec2(inner_w, header_h));
            let hdr_corner = if frame_corner > 0.0 {
                egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }
            } else {
                egui::CornerRadius::ZERO
            };
            {
                let bg_painter = ui.painter().with_clip_rect(visible_clip);
                bg_painter.rect_filled(viewport_hdr, hdr_corner, header_bg);
                bg_painter.hline(viewport_hdr.x_range(), viewport_hdr.bottom(), border);
            }
            ui.set_clip_rect(visible_clip);

            let render_table = |ui: &mut Ui| {
                ui.set_width(table_w);
                ui.set_clip_rect(ui.clip_rect().intersect(viewport));
                let (hdr_rect, hdr_resp) = ui.allocate_exact_size(vec2(table_w, header_h), Sense::click());
                let hdr_clip = ui.clip_rect().intersect(viewport_hdr);
                let title_y = if win11 {
                    hdr_rect.center().y + 1.5
                } else {
                    hdr_rect.center().y
                };

                let mut x = hdr_rect.left();
                for (idx, (col, &col_w)) in columns.iter().zip(col_widths.iter()).enumerate() {
                    let cell_rect = egui::Rect::from_min_size(pos2(x, hdr_rect.top()), vec2(col_w, header_h));
                    let cell_resp = ui.interact(cell_rect, ui.make_persistent_id((id_salt, "hdr", idx, col.id)), Sense::click());
                    let column_title = if col.title.is_empty() { tr("Enabled") } else { tr(col.title) };
                    cell_resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, cell_resp.enabled(), &column_title));
                    ctx.accesskit_node_builder(cell_resp.id, |node| {
                        node.set_role(egui::accesskit::Role::ColumnHeader);
                        node.set_column_index(idx);
                        if let Some((column, ascending)) = *sort_col && column == idx {
                            node.set_sort_direction(if ascending { egui::accesskit::SortDirection::Ascending } else { egui::accesskit::SortDirection::Descending });
                        }
                    });
                    let cell_clip = hdr_clip.intersect(cell_rect);
                    if cell_resp.hovered() && col.sortable && cell_clip.is_positive() {
                        ui.painter().with_clip_rect(cell_clip).rect_filled(cell_rect, 0.0, ui.visuals().widgets.hovered.bg_fill);
                    }
                    if !col.title.is_empty() && cell_clip.is_positive() {
                        ui.painter().with_clip_rect(cell_clip).text(
                            pos2(x + 6.0, title_y),
                            Align2::LEFT_CENTER,
                            tr(col.title),
                            FontId::proportional(12.0),
                            ui.visuals().text_color(),
                        );
                    }
                    if let Some((scol, asc)) = *sort_col
                        && scol == idx
                        && cell_clip.is_positive()
                    {
                        if win11 {
                            paint_vector_chevron(
                                &ui.painter().with_clip_rect(cell_clip),
                                pos2(cell_rect.center().x, cell_rect.top() + 3.5),
                                3.0,
                                1.5,
                                ui.visuals().weak_text_color(),
                                !asc,
                            );
                        } else {
                            paint_vector_triangle(
                                &ui.painter().with_clip_rect(cell_clip),
                                pos2((cell_rect.right() - 10.0).max(cell_rect.left() + 8.0), cell_rect.center().y),
                                3.0,
                                2.0,
                                ui.visuals().weak_text_color(),
                                !asc,
                            );
                        }
                    }
                    if col.sortable && cell_resp.clicked() {
                        *sort_col = match *sort_col {
                            Some((sc, asc)) if sc == idx => Some((idx, !asc)),
                            _ => Some((idx, true)),
                        };
                    }
                    if let Some(tip) = col.tooltip {
                        let resp = cell_resp.on_hover_text(tip);
                        if let Some(ref mut menu_fn) = header_menu {
                            resp.context_menu(|ui| menu_fn(ui));
                        }
                    } else if let Some(ref mut menu_fn) = header_menu {
                        cell_resp.context_menu(|ui| menu_fn(ui));
                    }
                    x += col_w;
                    if resizable && matches!(col.sizing, ColumnSizing::Interactive(_)) {
                        let handle = ui.interact(
                            egui::Rect::from_center_size(pos2(x, cell_rect.center().y), vec2(8.0, header_h)),
                            ui.make_persistent_id((id_salt, "resize", col.id)),
                            Sense::drag(),
                        ).on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal);
                        if let Some(pointer) = handle.interact_pointer_pos() {
                            if handle.dragged() {
                                ui.painter().with_clip_rect(visible_clip).vline(pointer.x, hdr_rect.y_range(), ui.visuals().selection.stroke);
                            }
                            if handle.drag_stopped() {
                                let width = (col_w + pointer.x - x).clamp(36.0, 1200.0).round();
                                resized = Some((idx, width));
                            }
                        }
                    }
                    if (idx + 1 < columns.len() || x + 4.0 < hdr_rect.right()) && hdr_clip.is_positive() {
                        ui.painter().with_clip_rect(hdr_clip).vline(x, (hdr_rect.top() + 3.0)..=(hdr_rect.bottom() - 3.0), border);
                    }
                }
                if let Some(menu_fn) = header_menu {
                    hdr_resp.context_menu(menu_fn);
                }

                let v_scroll = egui::ScrollArea::vertical()
                    .id_salt(id_salt)
                    .auto_shrink([false, false])
                    .min_scrolled_height(body_h)
                    .max_height(body_h);
                if row_count > 0 && let Some(row_h) = row_height {
                    v_scroll.show_rows(ui, row_h, row_count, |ui, row_range| {
                        ui.set_clip_rect(ui.clip_rect().intersect(viewport));
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let row_w = ui.available_width();
                        for row in row_range {
                            draw_row(ui, row, &col_widths, row_w);
                        }
                    });
                } else {
                    v_scroll.show(ui, |ui| {
                        ui.set_clip_rect(ui.clip_rect().intersect(viewport));
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if row_count == 0
                            && let Some(hint) = empty_hint
                        {
                            let body = egui::Rect::from_min_size(
                                ui.next_widget_position(),
                                vec2(ui.available_width(), body_h),
                            );
                            let visible = body.intersect(ui.clip_rect()).intersect(viewport);
                            if visible.is_positive() {
                                ui.scope_builder(
                                    egui::UiBuilder::new().max_rect(visible).layout(
                                        Layout::centered_and_justified(egui::Direction::TopDown),
                                    ),
                                    |ui| ui.label(RichText::new(tr(hint)).weak().size(12.5)),
                                );
                            }
                        } else {
                            let row_w = ui.available_width();
                            for row in 0..row_count {
                                draw_row(ui, row, &col_widths, row_w);
                            }
                        }
                    });
                }
            };
            if scroll_h > 0.0 {
                egui::ScrollArea::horizontal()
                    .id_salt((id_salt, "horizontal"))
                    .max_width(inner_w)
                    .auto_shrink([false, true])
                    .show(ui, render_table);
            } else {
                render_table(ui);
            }
        }));
    resized
}

pub(in crate::ui) fn prism_progress_bar(
    ui: &mut Ui,
    ctx: &Context,
    progress: Option<(u64, u64)>,
    height: f32,
    font_size: f32,
    animate: bool,
) -> egui::Response {
    use super::theme::{ResolvedTheme, ThemeColorScheme};
    use super::theme::stylesheet::WidgetState;

    let theme = ResolvedTheme::from_ctx(ctx);
    let determinate = progress.filter(|&(_, total)| total > 0);
    let state = WidgetState::default().with(WidgetState::DISABLED, !ui.is_enabled());
    let track_style = theme.widget(&["QWidget", "QProgressBar"], None, state);
    let chunk_style = theme.widget(&["QProgressBar"], Some("chunk"), state);
    let custom_track = track_style.background.is_some() || track_style.border_width.is_some()
        || track_style.border_color.is_some() || track_style.radius.is_some() || track_style.foreground.is_some();
    let custom_chunk = chunk_style.background.is_some() || chunk_style.radius.is_some()
        || chunk_style.foreground.is_some() || chunk_style.border_color.is_some() || chunk_style.border_width.is_some();
    let width = ui.available_width().max(1.0);
    let height = track_style.minimum.map_or(height, |minimum| height.max(minimum.y));
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::WidgetType::ProgressIndicator, ui.is_enabled(), tr("Progress"));
        info.value = determinate.map(|(current, total)| (current.min(total) as f64 * 100.0 / total as f64).floor());
        info
    });
    ctx.accesskit_node_builder(resp.id, |node| {
        node.set_role(egui::accesskit::Role::ProgressIndicator);
        if let Some((current, total)) = determinate {
            node.set_min_numeric_value(0.0);
            node.set_max_numeric_value(100.0);
            node.set_numeric_value((current.min(total) as f64 * 100.0 / total as f64).floor());
        }
    });
    if !ui.is_rect_visible(rect) {
        return resp;
    }

    let painter = ui.painter();
    if theme.uses_windows11_controls() && !custom_track && !custom_chunk {
        let font_id = FontId::proportional(font_size);
        let track_right = if let Some((current, total)) = determinate {
            let pct = ((current.min(total) as u128 * 100) / (total as u128)) as u32;
            let pct_text = format!("{}%", localization::number(&pct.to_string()));
            let max_label_w = painter
                .layout_no_wrap("100%".to_owned(), font_id.clone(), theme.active.text)
                .size()
                .x
                .ceil();
            let pct_galley = painter.layout_no_wrap(pct_text, font_id, theme.active.text);
            let label_w = pct_galley.size().x.ceil().max(max_label_w);
            let trailing_inset = 8.0_f32.min(rect.width() * 0.1);
            let gap = 8.0;
            let reserved = (label_w + gap + trailing_inset).min(rect.width());
            let text_pos = pos2(
                rect.right() - trailing_inset - pct_galley.size().x,
                rect.center().y - pct_galley.size().y * 0.5,
            );
            painter.with_clip_rect(rect).galley(text_pos, pct_galley, theme.active.text);
            rect.right() - reserved
        } else {
            rect.right()
        };

        let track = match theme.color_scheme {
            ThemeColorScheme::Dark => Color32::from_gray(114),
            ThemeColorScheme::Light => Color32::from_gray(138),
        };
        let track_width = (track_right - rect.left()).max(0.0);
        painter.rect_filled(
            egui::Rect::from_min_size(pos2(rect.left(), rect.center().y - 0.5), vec2(track_width, 1.0)),
            1.0,
            track,
        );

        let accent = match theme.color_scheme {
            ThemeColorScheme::Dark => Color32::from_rgb(76, 194, 255),
            ThemeColorScheme::Light => theme.active.highlight,
        };
        let fill_top = rect.center().y - 1.5;

        if let Some((current, total)) = determinate {
            let frac = (current as f64 / total as f64).clamp(0.0, 1.0) as f32;
            if frac > 0.0 && track_width > 0.0 {
                let fill_w = (track_width * frac).clamp(3.0_f32.min(track_width), track_width);
                let fill_rect =
                    egui::Rect::from_min_size(pos2(rect.left(), fill_top), vec2(fill_w, 3.0));
                painter.rect_filled(fill_rect, 2.0, accent);
            }
        } else {
            if animate {
                ctx.request_repaint();
            }
            if track_width > 0.0 {
                let pill_w = (track_width * 0.28).clamp(12.0_f32.min(track_width), track_width);
                let time = ctx.input(|i| i.time);
                let phase = (0.5 - 0.5 * ((time / 1.4) * std::f64::consts::TAU).cos()) as f32;
                let x = rect.left() + (track_width - pill_w) * phase;
                let pill_rect = egui::Rect::from_min_size(
                    pos2(x, fill_top),
                    vec2(pill_w, 3.0),
                );
                painter.rect_filled(pill_rect, 2.0, accent);
            }
        }
    } else {
        let radius = if let Some(radius) = track_style.radius {
            radius
        } else if matches!(theme.id.as_str(), "windows" | "windows9x") {
            CornerRadius::same(1)
        } else if theme.id == "windowsvista" {
            CornerRadius::same(2)
        } else {
            CornerRadius::same(3)
        };
        let border = track_style.stroke(Stroke::new(1.0_f32, theme.control_border_color()));
        if track_style.has_gradient() {
            track_style.paint_background(painter, rect, radius, theme.active.base);
            painter.rect_stroke(rect, radius, border, egui::StrokeKind::Inside);
        } else {
            painter.rect(rect, radius, track_style.background.unwrap_or(theme.active.base), border, egui::StrokeKind::Inside);
        }

        let inset = border.width.min(rect.width().min(rect.height()) * 0.5);
        let inner_rect = rect.shrink(inset);
        let inner_radius = chunk_style.radius.unwrap_or(radius - inset.round() as u8);

        if let Some((current, total)) = determinate {
            let frac = (current as f64 / total as f64).clamp(0.0, 1.0) as f32;
            let pct = ((current.min(total) as u128 * 100) / (total as u128)) as u32;
            let pct_text = format!("{}%", localization::number(&pct.to_string()));

            let fill_w = (inner_rect.width() * frac).clamp(0.0, inner_rect.width());
            let fill_rect =
                egui::Rect::from_min_size(inner_rect.min, vec2(fill_w, inner_rect.height()));
            let unfilled_rect = egui::Rect::from_min_max(
                pos2(fill_rect.right(), inner_rect.top()),
                inner_rect.max,
            );

            if fill_rect.width() > 0.0 {
                chunk_style.paint_background(&painter.with_clip_rect(fill_rect),
                    inner_rect,
                    inner_radius,
                    theme.active.highlight,
                );
                if chunk_style.border_width.is_some() || chunk_style.border_color.is_some() {
                    painter.with_clip_rect(fill_rect).rect_stroke(fill_rect, inner_radius, chunk_style.stroke(Stroke::NONE), egui::StrokeKind::Inside);
                }
            }

            let font_id = FontId::proportional(font_size);
            if unfilled_rect.width() > 0.0 {
                painter.with_clip_rect(unfilled_rect).text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    &pct_text,
                    font_id.clone(),
                    track_style.foreground.unwrap_or(theme.active.text),
                );
            }
            if fill_rect.width() > 0.0 {
                painter.with_clip_rect(fill_rect).text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    &pct_text,
                    font_id,
                    chunk_style.foreground.or(track_style.foreground).unwrap_or(theme.active.highlighted_text),
                );
            }
        } else {
            if animate {
                ctx.request_repaint();
            }
            let inner_w = inner_rect.width();
            if inner_w > 0.0 {
                let block_w = (inner_w * 0.28).clamp(12.0_f32.min(inner_w), inner_w);
                let time = ctx.input(|i| i.time);
                let phase = (0.5 - 0.5 * ((time / 1.4) * std::f64::consts::TAU).cos()) as f32;
                let x = inner_rect.left() + (inner_w - block_w) * phase;
                let block_rect = egui::Rect::from_min_size(
                    pos2(x, inner_rect.top()),
                    vec2(block_w, inner_rect.height()),
                );
                chunk_style.paint_background(&painter.with_clip_rect(inner_rect),
                    block_rect,
                    inner_radius,
                    theme.active.highlight,
                );
                if chunk_style.border_width.is_some() || chunk_style.border_color.is_some() {
                    painter.with_clip_rect(inner_rect).rect_stroke(block_rect, inner_radius, chunk_style.stroke(Stroke::NONE), egui::StrokeKind::Inside);
                }
            }
        }
    }

    resp
}

#[cfg(test)]
mod widget_parity_tests {
    use super::*;

    #[test]
    fn parses_minecraft_section_formatting_and_elides_cleanly() {
        let spans = parse_mc_color_codes("§aHello §lWorld§r!");
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].text, "Hello ");
        assert_eq!(spans[0].color, Some(Color32::from_rgb(0x55, 0xFF, 0x55)));
        assert!(!spans[0].bold);
        assert_eq!(spans[1].text, "World");
        assert!(spans[1].bold);
        assert_eq!(spans[2].text, "!");
        assert!(!spans[2].bold);
        assert_eq!(spans[2].color, None);

        let long = "a\n\nb".repeat(120);
        let (shown, elided) = collapse_double_newlines_and_elide(&long, 290);
        assert!(elided);
        assert!(!shown.contains("\n\n"));
        assert_eq!(shown.chars().count(), 287);
    }

    #[test]
    fn data_table_frame_virtualizes_rows_with_fixed_row_height() {
        let ctx = egui::Context::default();
        let cols = [DataTableColumn {
            id: "name",
            title: "Name",
            sizing: ColumnSizing::Stretch { min: 100.0 },
            sortable: false,
            tooltip: None,
        }];
        let mut sort = None;
        let mut drawn = 0usize;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 220.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    data_table_frame(
                        ui,
                        DataTableSpec {
                            id_salt: "virtual_rows_test",
                            accessible_name: "Test entries",
                            multiselect: false,
                            size: vec2(380.0, 200.0),
                            columns: &cols,
                            empty_hint: None,
                            row_count: 500,
                            row_height: Some(22.0),
                        },
                        &mut sort,
                        None,
                        |ui, idx, _, row_w| {
                            drawn += 1;
                            ui.allocate_exact_size(vec2(row_w, 22.0), Sense::hover());
                            let _ = idx;
                        },
                    );
                });
            },
        );
        assert!(drawn > 0 && drawn <= 20, "Expected only visible window rows drawn, got {drawn}");
    }

    fn collect_shapes_recursive<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        out.push(shape);
        if let egui::Shape::Vec(children) = shape {
            for child in children {
                collect_shapes_recursive(child, out);
            }
        }
    }

    fn all_shapes(output: &egui::FullOutput) -> Vec<&egui::Shape> {
        let mut out = Vec::new();
        for clipped in &output.shapes {
            collect_shapes_recursive(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn data_table_centers_its_empty_message_inside_the_visible_width() {
        let ctx = egui::Context::default();
        let cols = [DataTableColumn {
            id: "name",
            title: "Name",
            sizing: ColumnSizing::Interactive(720.0),
            sortable: false,
            tooltip: None,
        }];
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(340.0, 220.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    data_table_frame(
                        ui,
                        DataTableSpec {
                            id_salt: "narrow_empty_table",
                            accessible_name: "Empty table",
                            multiselect: false,
                            size: vec2(240.0, 180.0),
                            columns: &cols,
                            empty_hint: Some("No items found."),
                            row_count: 0,
                            row_height: None,
                        },
                        &mut None,
                        Some(&mut |_| {}),
                        |_, _, _, _| unreachable!(),
                    );
                });
            },
        );
        let message = all_shapes(&output).into_iter().find_map(|shape| match shape {
            egui::Shape::Text(text) if text.galley.text() == "No items found." => Some(text),
            _ => None,
        }).expect("empty message is visible on a narrow table");
        let center = message.visual_bounding_rect().center().x;
        assert!((center - 128.0).abs() < 8.0, "empty message center was {center}");
    }

    #[test]
    fn prism_progress_bar_determinate_floors_percentage_and_renders_win11_dark_and_light() {
        use super::theme::{ResolvedTheme, ThemeColorScheme};

        for (dark, expected_accent) in [
            (true, Color32::from_rgb(76, 194, 255)),
            (false, Color32::from_rgb(0, 120, 212)),
        ] {
            let ctx = Context::default();
            let theme = ResolvedTheme::windows11(dark);
            assert_eq!(
                theme.color_scheme,
                if dark { ThemeColorScheme::Dark } else { ThemeColorScheme::Light }
            );
            theme.store_in_ctx(&ctx);

            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(400.0, 120.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let _ = prism_progress_bar(ui, ctx, Some((12, 164)), 24.0, 12.5, true);
                        let _ = prism_progress_bar(ui, ctx, Some((29, 100)), 24.0, 12.5, true);
                    });
                },
            );

            let shapes = all_shapes(&output);
            assert!(
                shapes.iter().any(|s| matches!(s, egui::Shape::Text(t) if t.galley.job.text == "7%")),
                "Expected floored 7% text for 12/164"
            );
            assert!(
                shapes.iter().any(|s| matches!(s, egui::Shape::Text(t) if t.galley.job.text == "29%")),
                "Expected exact 29% text for 29/100"
            );

            assert!(shapes.iter().any(|s| matches!(
                s, egui::Shape::Rect(r) if r.fill == expected_accent && r.rect.height() == 3.0
            )), "Expected Windows 11 accent pill {expected_accent:?}");
            let track = if dark { Color32::from_gray(114) } else { Color32::from_gray(138) };
            assert!(shapes.iter().any(|s| matches!(
                s, egui::Shape::Rect(r) if r.fill == track && r.rect.height() == 1.0
            )));
        }
    }

    #[test]
    fn prism_progress_bar_fusion_and_dark_themes_render_contrast_split_text() {
        use super::theme::ResolvedTheme;

        for (theme, expected_radius) in [
            (ResolvedTheme::fusion(false), CornerRadius::same(3)),
            (ResolvedTheme::fusion(true), CornerRadius::same(3)),
            (ResolvedTheme::dark(), CornerRadius::same(3)),
            (ResolvedTheme::windows_vista(), CornerRadius::same(2)),
            (ResolvedTheme::windows_9x(), CornerRadius::same(1)),
        ] {
            let ctx = Context::default();
            theme.store_in_ctx(&ctx);

            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(400.0, 80.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let _ = prism_progress_bar(ui, ctx, Some((50, 100)), 24.0, 12.5, true);
                    });
                },
            );

            let shapes = all_shapes(&output);
            assert!(
                shapes.iter().any(|s| matches!(
                    s,
                    egui::Shape::Rect(r)
                        if r.fill == theme.active.base
                            && r.stroke.color == theme.control_border_color()
                            && r.corner_radius == expected_radius
                )),
                "Missing framed box for theme {}",
                theme.id
            );
            assert!(
                shapes.iter().any(|s| matches!(
                    s,
                    egui::Shape::Rect(r) if r.fill == theme.active.highlight
                )),
                "Missing highlight fill for theme {}",
                theme.id
            );
            let has_unfilled_text = output.shapes.iter().any(|clipped| {
                let mut found = false;
                let mut all = Vec::new();
                collect_shapes_recursive(&clipped.shape, &mut all);
                for s in all {
                    if let egui::Shape::Text(t) = s
                        && t.galley.job.text == "50%"
                        && t.fallback_color == theme.active.text
                        && clipped.clip_rect.left() >= 190.0
                    {
                        found = true;
                    }
                }
                found
            });
            let has_filled_text = output.shapes.iter().any(|clipped| {
                let mut found = false;
                let mut all = Vec::new();
                collect_shapes_recursive(&clipped.shape, &mut all);
                for s in all {
                    if let egui::Shape::Text(t) = s
                        && t.galley.job.text == "50%"
                        && t.fallback_color == theme.active.highlighted_text
                        && clipped.clip_rect.right() <= 210.0
                    {
                        found = true;
                    }
                }
                found
            });
            assert!(
                has_unfilled_text && has_filled_text,
                "Expected split contrast percentage labels for theme {}",
                theme.id
            );
        }
    }

    #[test]
    fn prism_progress_bar_indeterminate_omits_percentage_and_requests_repaint_only_when_animated() {
        use super::theme::ResolvedTheme;

        for theme in [ResolvedTheme::fusion(false), ResolvedTheme::windows11(true)] {
            let ctx = Context::default();
            theme.store_in_ctx(&ctx);

            let animated_out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(320.0, 60.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let _ = prism_progress_bar(ui, ctx, None, 16.0, 10.5, true);
                    });
                },
            );
            let shapes = all_shapes(&animated_out);
            assert!(
                !shapes.iter().any(|s| matches!(s, egui::Shape::Text(t) if t.galley.job.text.contains('%'))),
                "Indeterminate bar must not show percentage text"
            );
            assert_eq!(
                animated_out.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                Duration::ZERO,
                "Animated indeterminate bar must request immediate repaint"
            );

            let paused_ctx = Context::default();
            theme.store_in_ctx(&paused_ctx);
            let run_paused = || {
                paused_ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(320.0, 60.0))),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let _ = prism_progress_bar(ui, ctx, Some((10, 0)), 16.0, 10.5, false);
                        });
                    },
                )
            };
            let _ = run_paused();
            let paused_out = run_paused();
            let paused_shapes = all_shapes(&paused_out);
            assert!(
                !paused_shapes.iter().any(|s| matches!(s, egui::Shape::Text(t) if t.galley.job.text.contains('%'))),
                "Zero-total bar must be indeterminate without percentage text"
            );
            assert!(
                paused_out.viewport_output[&egui::ViewportId::ROOT].repaint_delay > Duration::ZERO,
                "Paused indeterminate bar must not request continuous immediate repaints"
            );
        }
    }

    #[test]
    fn prism_progress_bar_offscreen_indeterminate_does_not_busy_repaint() {
        use super::theme::ResolvedTheme;

        for theme in [ResolvedTheme::fusion(false), ResolvedTheme::windows11(true)] {
            let ctx = Context::default();
            theme.store_in_ctx(&ctx);

            let run_offscreen = |time: f64| {
                let mut bar_visible = None;
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(320.0, 80.0))),
                        time: Some(time),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            egui::ScrollArea::vertical()
                                .max_height(40.0)
                                .show(ui, |ui| {
                                    ui.add_space(200.0);
                                    let resp =
                                        prism_progress_bar(ui, ctx, None, 16.0, 10.5, true);
                                    bar_visible = Some(ui.is_rect_visible(resp.rect));
                                });
                        });
                    },
                );
                (output, bar_visible)
            };

            let _ = run_offscreen(0.0);
            let _ = run_offscreen(5.0);
            let (output, bar_visible) = run_offscreen(10.0);
            assert_eq!(
                bar_visible,
                Some(false),
                "Progress bar must be clipped below the visible ScrollArea bounds"
            );
            assert!(
                output.viewport_output[&egui::ViewportId::ROOT].repaint_delay > Duration::ZERO,
                "Offscreen animated indeterminate bar must not request immediate repaints for theme {}",
                theme.id
            );
        }
    }
}

