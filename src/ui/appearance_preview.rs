use std::sync::{Arc, LazyLock};

use eframe::egui::{FontData, FontDefinitions, FontFamily, FontId, Frame, RichText, Ui};
use resvg::usvg::fontdb;

use crate::minecraft::LogLevel;
use crate::ui::theme::ResolvedTheme;

/// Extend the ordinary egui font families with installed fonts for the scripts
/// used by the translation catalog. Preserve the platform's primary UI face.
pub(super) fn add_language_fonts(definitions: &mut FontDefinitions) {
    static FONTS: LazyLock<Vec<(String, Vec<u8>, u32)>> = LazyLock::new(|| {
    let mut result = Vec::new();
    let db = super::rich_text::svg_fontdb();
    let mut loaded = std::collections::HashSet::new();
    for names in [
        &["Nirmala UI", "Noto Sans Devanagari", "Kohinoor Devanagari"][..],
        &["Nirmala UI", "Noto Sans Tamil", "Tamil Sangam MN"][..],
        &["Nirmala UI", "Noto Sans Bengali", "Bangla Sangam MN"][..],
        &["Noto Sans Arabic", "Tahoma", "Geeza Pro"][..],
        &["Noto Sans Hebrew", "Arial", "Arial Hebrew"][..],
        &["Leelawadee UI", "Noto Sans Thai", "Thonburi"][..],
        &["Leelawadee UI", "Noto Sans Khmer", "Khmer Sangam MN"][..],
        &["Leelawadee UI", "Noto Sans Lao", "Lao Sangam MN"][..],
        &["Noto Sans Georgian", "Sylfaen", "Arial Unicode MS"][..],
        &["Noto Sans Armenian", "Sylfaen", "Mshtakan"][..],
        &["Noto Sans", "Segoe UI Symbol", "Arial Unicode MS"][..],
    ] {
        let families: Vec<_> = names.iter().map(|name| fontdb::Family::Name(name)).collect();
        let Some(id) = db.query(&fontdb::Query { families: &families, ..Default::default() }) else { continue; };
        if !loaded.insert(id) { continue; }
        if let Some((bytes, index)) = db.with_face_data(id, |bytes, index| (bytes.to_vec(), index)) {
            let key = format!("language:{}", loaded.len());
            result.push((key, bytes, index));
        }
    }
    result
    });
    for (key, bytes, index) in FONTS.iter() {
        let mut font = FontData::from_static(bytes);
        font.index = *index;
        definitions.font_data.insert(key.clone(), Arc::new(font));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            if let Some(fonts) = definitions.families.get_mut(&family) {
                fonts.push(key.clone());
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) const LINUX_UI_REGULAR: &str = "System UI Regular";
#[cfg(target_os = "linux")]
pub(super) const LINUX_UI_BOLD: &str = "System UI Bold";

/// Qt page navigation uses the system sans-serif face on Linux. Register the
/// matching regular and bold faces while retaining egui's language fallbacks.
#[cfg(target_os = "linux")]
pub(super) fn add_linux_page_fonts(definitions: &mut FontDefinitions) {
    static FONTS: LazyLock<Vec<(&'static str, Arc<FontData>)>> = LazyLock::new(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let families = [
            fontdb::Family::SansSerif,
            fontdb::Family::Name("DejaVu Sans"),
            fontdb::Family::Name("Noto Sans"),
            fontdb::Family::Name("Liberation Sans"),
        ];
        let Some(regular) = db.query(&fontdb::Query {
            families: &families,
            ..Default::default()
        }) else {
            return Vec::new();
        };
        let bold = db.face(regular).and_then(|face| {
            let family = fontdb::Family::Name(&face.families.first()?.0);
            db.query(&fontdb::Query {
                families: &[family],
                weight: fontdb::Weight::BOLD,
                ..Default::default()
            })
        });
        [(LINUX_UI_REGULAR, Some(regular)), (LINUX_UI_BOLD, bold)]
            .into_iter()
            .filter_map(|(name, id)| {
                let data = db.with_face_data(id?, |bytes, index| {
                    let mut data = FontData::from_owned(bytes.to_vec());
                    data.index = index;
                    data
                })?;
                Some((name, Arc::new(data)))
            })
            .collect()
    });
    for (name, data) in FONTS.iter() {
        definitions.font_data.insert((*name).to_owned(), data.clone());
        let mut family = definitions.families[&FontFamily::Proportional].clone();
        family.insert(0, (*name).to_owned());
        definitions.families.insert(FontFamily::Name(Arc::from(*name)), family);
    }
}

const LAUNCHER: &str = concat!("Prism Launcher (Rust) version: ", env!("CARGO_PKG_VERSION"));
static CONSOLE_FONT_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut names = std::collections::BTreeSet::from(["Monospace".to_owned()]);
    for face in super::rich_text::svg_fontdb().faces() {
        if let Some((name, _)) = face.families.first() {
            names.insert(name.clone());
        }
    }
    names.into_iter().collect()
});

pub(super) fn console_font_names() -> &'static [String] {
    &CONSOLE_FONT_NAMES
}

pub(super) fn add_console_font(definitions: &mut FontDefinitions, name: &str) {
    if name.is_empty() || name.eq_ignore_ascii_case("Monospace") {
        return;
    }
    let family = FontFamily::Name(Arc::from(name));
    if definitions.families.contains_key(&family) {
        return;
    }
    let query = fontdb::Query { families: &[fontdb::Family::Name(name)], ..Default::default() };
    let fontdb = super::rich_text::svg_fontdb();
    if let Some(id) = fontdb.query(&query)
        && let Some(data) = fontdb.with_face_data(id, |bytes, index| {
            let mut data = FontData::from_owned(bytes.to_vec());
            data.index = index;
            data
        })
    {
        let key = format!("console:{name}");
        definitions.font_data.insert(key.clone(), Arc::new(data));
        let mut fonts = vec![key];
        fonts.extend(definitions.families[&FontFamily::Monospace].iter().cloned());
        definitions.families.insert(family, fonts);
    }
}

pub(super) fn console_font_id(ui: &Ui, name: &str, size: f32) -> FontId {
    let family = ui
        .fonts(|fonts| {
            fonts.families().into_iter().find(|fam| {
                matches!(fam, FontFamily::Name(registered) if registered.as_ref() == name)
            })
        })
        .unwrap_or_else(|| {
            if name.eq_ignore_ascii_case("proportional") || name.eq_ignore_ascii_case("segoe ui") {
                FontFamily::Proportional
            } else {
                FontFamily::Monospace
            }
        });
    FontId::new(size.clamp(5.0, 24.0), family)
}

#[cfg(test)]
pub(super) fn console(ui: &mut Ui, width: f32) {
    console_with_font(ui, width, "Courier New", 11.0);
}

pub(super) fn console_with_font(ui: &mut Ui, width: f32, font_family: &str, font_size: f32) {
    let visuals = ui.visuals().clone();
    let theme = ResolvedTheme::from_ctx(ui.ctx());
    let lines = [
        (LogLevel::Launcher, LAUNCHER),
        (LogLevel::Error, "[ERROR] A spooky error!"),
        (LogLevel::Info, "[INFO] A harmless message..."),
        (LogLevel::Warning, "[WARN] A not so spooky warning."),
        (LogLevel::Debug, "[DEBUG] A secret debugging message..."),
        (LogLevel::Fatal, "[FATAL] A terrifying fatal error!"),
    ];
    let font_id = console_font_id(ui, font_family, font_size);

    Frame::new()
        .fill(visuals.extreme_bg_color)
        .stroke(visuals.widgets.noninteractive.bg_stroke)
        .inner_margin(8)
        .corner_radius(0)
        .show(ui, |ui| {
            ui.set_min_size(eframe::egui::vec2(width, 145.0));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                for (level, text) in lines {
                    let (bg, fg) = theme.log_level_colors(level);
                    let mut rich = RichText::new(text).font(font_id.clone()).color(fg);
                    if let Some(bg_color) = bg {
                        rich = rich.background_color(bg_color);
                    }
                    ui.label(rich);
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, Color32, Shape, ThemePreference};

    #[test]
    fn appearance_console_preview_adapts_to_the_active_theme() {
        let ctx = egui::Context::default();
        let mut palettes = Vec::new();
        for theme in [ThemePreference::Dark, ThemePreference::Light] {
            ctx.set_theme(theme);
            let mut background = Color32::TRANSPARENT;
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    background = ui.visuals().extreme_bg_color;
                    console(ui, 400.0);
                });
            });
            let launcher = output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == LAUNCHER => {
                    Some(text.galley.job.sections[0].format.color)
                }
                _ => None,
            });
            let launcher = launcher.expect("Preview shows the running launcher version");
            assert!(output.shapes.iter().any(|shape| {
                matches!(&shape.shape, Shape::Rect(rect) if rect.fill == background && rect.rect.width() >= 400.0 && rect.rect.height() >= 145.0)
            }));
            palettes.push((background, launcher));
        }
        assert_ne!(palettes[0].0, palettes[1].0, "preview panel background");
        assert_ne!(
            palettes[0].1, palettes[1].1,
            "preview launcher message color"
        );
    }

    #[test]
    fn console_preview_uses_resolved_theme_log_colors_and_custom_overrides() {
        use crate::minecraft::LogLevel;
        use crate::ui::theme::{LogColors, ResolvedTheme};

        let ctx = egui::Context::default();

        // 1. BrightTheme matches exact PrismLauncher defaultLogColors (purple/red/orange/green)
        let bright = ResolvedTheme::bright();
        bright.store_in_ctx(&ctx);
        ctx.all_styles_mut(|s| bright.apply_to_egui_visuals(&mut s.visuals));
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                console(ui, 400.0);
            });
        });
        let find_section = |needle: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == needle => {
                    Some(text.galley.job.sections[0].format.clone())
                }
                _ => None,
            })
        };
        let warn_fmt = find_section("[WARN] A not so spooky warning.").expect("warn line");
        assert_eq!(warn_fmt.color, Color32::from_rgb(255, 165, 0));
        let debug_fmt = find_section("[DEBUG] A secret debugging message...").expect("debug line");
        assert_eq!(debug_fmt.color, Color32::from_rgb(0, 128, 0));

        // 2. DarkTheme matches Rainbow::tint defaultLogColors
        let dark = ResolvedTheme::dark();
        dark.store_in_ctx(&ctx);
        ctx.all_styles_mut(|s| dark.apply_to_egui_visuals(&mut s.visuals));
        let dark_out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                console(ui, 400.0);
            });
        });
        let dark_launcher_color = dark_out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == LAUNCHER => {
                    Some(text.galley.job.sections[0].format.color)
                }
                _ => None,
            })
            .expect("launcher line");
        assert_eq!(
            dark_launcher_color,
            dark.log_level_colors(LogLevel::Launcher).1
        );

        // 3. Custom logColors highlights & foregrounds pass through cleanly
        let mut custom = ResolvedTheme::dark();
        let mut logs = LogColors::default();
        logs.set_foreground(LogLevel::Warning, Some(Color32::from_rgb(249, 226, 175)));
        logs.set_background(LogLevel::Error, Some(Color32::from_rgb(69, 18, 27)));
        logs.set_foreground(LogLevel::Error, Some(Color32::from_rgb(243, 139, 168)));
        custom.log_colors = logs;
        custom.store_in_ctx(&ctx);
        let custom_out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                console(ui, 400.0);
            });
        });
        let custom_err = custom_out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == "[ERROR] A spooky error!" => {
                    Some(text.galley.job.sections[0].format.clone())
                }
                _ => None,
            })
            .expect("custom error line");
        assert_eq!(custom_err.color, Color32::from_rgb(243, 139, 168));
        assert_eq!(custom_err.background, Color32::from_rgb(69, 18, 27));
    }
}
