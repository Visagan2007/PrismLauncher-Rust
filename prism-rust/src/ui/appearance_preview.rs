use std::sync::Arc;

use eframe::egui::{Color32, FontFamily, FontId, Frame, RichText, Ui};

const LAUNCHER: &str = concat!("Prism Launcher (Rust) version: ", env!("CARGO_PKG_VERSION"));

#[cfg(test)]
pub(super) fn console(ui: &mut Ui, width: f32) {
    console_with_font(ui, width, "Courier New", 11.0);
}

pub(super) fn console_with_font(ui: &mut Ui, width: f32, font_family: &str, font_size: f32) {
    let visuals = ui.visuals();
    let (launcher, error, warning, debug) = if visuals.dark_mode {
        (
            Color32::from_rgb(179, 136, 255),
            Color32::from_rgb(255, 83, 112),
            Color32::from_rgb(255, 203, 107),
            Color32::from_rgb(195, 232, 141),
        )
    } else {
        (
            Color32::from_rgb(128, 0, 128),
            Color32::RED,
            Color32::from_rgb(255, 165, 0),
            Color32::from_rgb(0, 128, 0),
        )
    };
    let lines = [
        (LAUNCHER, launcher),
        ("[ERROR] A spooky error!", error),
        ("[INFO] A harmless message...", visuals.text_color()),
        ("[WARN] A not so spooky warning.", warning),
        ("[DEBUG] A secret debugging message...", debug),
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
                for (text, color) in lines {
                    ui.label(RichText::new(text).font(font_id.clone()).color(color));
                }
                ui.label(
                    RichText::new("[FATAL] A terrifying fatal error!")
                        .font(font_id)
                        .color(error)
                        .background_color(Color32::BLACK),
                );
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, Shape, ThemePreference};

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
}
