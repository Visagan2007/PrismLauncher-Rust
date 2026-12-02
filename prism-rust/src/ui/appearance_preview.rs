use std::sync::Arc;

use eframe::egui::{FontFamily, FontId, Frame, RichText, Ui};

use crate::minecraft::LogLevel;
use crate::ui::theme::ResolvedTheme;

const LAUNCHER: &str = concat!("Prism Launcher (Rust) version: ", env!("CARGO_PKG_VERSION"));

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
    let size = font_size.clamp(5.0, 24.0);
    let named = FontFamily::Name(Arc::from(font_family));
    let family = if ui.fonts(|fonts| fonts.families().contains(&named)) {
        named
    } else if font_family.eq_ignore_ascii_case("proportional")
        || font_family.eq_ignore_ascii_case("segoe ui")
    {
        FontFamily::Proportional
    } else {
        FontFamily::Monospace
    };
    let font_id = FontId::new(size, family);

    Frame::new()
        .fill(visuals.extreme_bg_color)
        .stroke(visuals.widgets.noninteractive.bg_stroke)
        .inner_margin(8)
        .corner_radius(0)
        .show(ui, |ui| {
            ui.set_min_size(eframe::egui::vec2(width, 125.0));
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
                matches!(&shape.shape, Shape::Rect(rect) if rect.fill == background && rect.rect.width() >= 400.0)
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
