use eframe::egui::Color32;

use crate::minecraft::LogLevel;

use super::LogColors;

#[derive(Default)]
pub(in crate::ui) struct Konami {
    progress: usize,
    pub(in crate::ui) enabled: bool,
}

impl Konami {
    pub(in crate::ui) fn key_pressed(&mut self, key: eframe::egui::Key) {
        use eframe::egui::Key::*;
        const CODE: [eframe::egui::Key; 10] =
            [ArrowUp, ArrowUp, ArrowDown, ArrowDown, ArrowLeft, ArrowRight, ArrowLeft, ArrowRight, B, A];
        if key == CODE[self.progress] {
            self.progress += 1;
            if self.progress == CODE.len() {
                self.enabled = !self.enabled;
                self.progress = 0;
            }
        } else {
            self.progress = usize::from(key == CODE[0]);
        }
    }

    pub(in crate::ui) fn reset_sequence(&mut self) {
        self.progress = 0;
    }
}

#[cfg(test)]
#[test]
fn konami_sequence_toggles_and_discards_partial_input() {
    use eframe::egui::Key::*;
    let sequence = [
        ArrowUp, ArrowUp, ArrowDown, ArrowDown, ArrowLeft, ArrowRight,
        ArrowLeft, ArrowRight, B, A,
    ];
    let mut konami = Konami::default();
    for key in &sequence[..5] {
        konami.key_pressed(*key);
    }
    konami.reset_sequence();
    for key in &sequence[5..] {
        konami.key_pressed(*key);
    }
    assert!(!konami.enabled);
    for expected in [true, false] {
        for key in sequence {
            konami.key_pressed(key);
        }
        assert_eq!(konami.enabled, expected);
    }
}

pub(in crate::ui) fn paint_secret_gradient(ui: &eframe::egui::Ui, vertical: bool, diagonal: bool) {
    use eframe::egui::{Mesh, pos2};
    let rect = ui.max_rect();
    let colors = [
        (125, 0, 0), (125, 125, 0), (0, 125, 0), (0, 125, 125),
        (0, 0, 125), (125, 0, 125), (125, 0, 0),
    ];
    let mut mesh = Mesh::default();
    // The diagonal uses triangular bands, with the same six stops as the toolbars.
    if diagonal {
        for (index, (r, g, b)) in colors.into_iter().enumerate() {
            let t = index as f32 / 3.0;
            let a = t.min(1.0);
            let b_offset = (t - 1.0).max(0.0);
            let color = Color32::from_rgb(r, g, b);
            mesh.colored_vertex(pos2(rect.left() + a * rect.width(), rect.top() + b_offset * rect.height()), color);
            mesh.colored_vertex(pos2(rect.left() + b_offset * rect.width(), rect.top() + a * rect.height()), color);
        }
    } else {
        for (index, (r, g, b)) in colors.into_iter().enumerate() {
            let t = index as f32 / 6.0;
            let color = Color32::from_rgb(r, g, b);
            let (a, b) = if vertical {
                let y = rect.top() + rect.height() * t;
                (pos2(rect.left(), y), pos2(rect.right(), y))
            } else {
                let x = rect.left() + rect.width() * t;
                (pos2(x, rect.top()), pos2(x, rect.bottom()))
            };
            mesh.colored_vertex(a, color);
            mesh.colored_vertex(b, color);
        }
    }
    for i in (0..12).step_by(2) {
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 2, i + 3);
    }
    ui.painter().add(eframe::egui::Shape::mesh(mesh));
}

const YC: [f64; 3] = [0.2126, 0.7152, 0.0722];

#[inline]
fn wrap(a: f64, d: f64) -> f64 {
    let r = a % d;
    if r < 0.0 {
        d + r
    } else if r > 0.0 {
        r
    } else {
        0.0
    }
}

#[inline]
fn normalize(a: f64) -> f64 {
    if a < 1.0 {
        if a > 0.0 { a } else { 0.0 }
    } else {
        1.0
    }
}

#[inline]
fn mix_f64(a: f64, b: f64, bias: f64) -> f64 {
    a + (b - a) * bias
}

#[inline]
fn color_channels(color: Color32) -> [f64; 4] {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    [
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
        f64::from(a) / 255.0,
    ]
}

#[inline]
fn color_from_rgbf(r: f64, g: f64, b: f64, a: f64) -> Color32 {
    let to_u8 = |v: f64| -> u8 { (normalize(v) * 255.0).round() as u8 };
    Color32::from_rgba_unmultiplied(to_u8(r), to_u8(g), to_u8(b), to_u8(a))
}

#[derive(Clone, Copy, Debug)]
struct Khcy {
    h: f64,
    c: f64,
    y: f64,
    a: f64,
}

impl Khcy {
    #[inline]
    fn gamma(n: f64) -> f64 {
        normalize(n).powf(2.2)
    }

    #[inline]
    fn igamma(n: f64) -> f64 {
        normalize(n).powf(1.0 / 2.2)
    }

    #[inline]
    fn lumag(r: f64, g: f64, b: f64) -> f64 {
        r * YC[0] + g * YC[1] + b * YC[2]
    }

    fn from_color(color: Color32) -> Self {
        let [rf, gf, bf, af] = color_channels(color);
        let r = Self::gamma(rf);
        let g = Self::gamma(gf);
        let b = Self::gamma(bf);

        let y = Self::lumag(r, g, b);

        let p = r.max(g).max(b);
        let n = r.min(g).min(b);
        let d = 6.0 * (p - n);
        let h = if n == p {
            0.0
        } else if r == p {
            (g - b) / d
        } else if g == p {
            ((b - r) / d) + (1.0 / 3.0)
        } else {
            ((r - g) / d) + (2.0 / 3.0)
        };

        let c = if r == g && g == b {
            0.0
        } else {
            ((y - n) / y).max((p - y) / (1.0 - y))
        };

        Self { h, c, y, a: af }
    }

    fn to_color(self) -> Color32 {
        let h = wrap(self.h, 1.0);
        let c = normalize(self.c);
        let y = normalize(self.y);

        let hs = h * 6.0;
        let (th, tm) = if hs < 1.0 {
            let th = hs;
            (th, YC[0] + YC[1] * th)
        } else if hs < 2.0 {
            let th = 2.0 - hs;
            (th, YC[1] + YC[0] * th)
        } else if hs < 3.0 {
            let th = hs - 2.0;
            (th, YC[1] + YC[2] * th)
        } else if hs < 4.0 {
            let th = 4.0 - hs;
            (th, YC[2] + YC[1] * th)
        } else if hs < 5.0 {
            let th = hs - 4.0;
            (th, YC[2] + YC[0] * th)
        } else {
            let th = 6.0 - hs;
            (th, YC[0] + YC[2] * th)
        };

        let (tp, to, tn) = if tm >= y {
            (
                y + y * c * (1.0 - tm) / tm,
                y + y * c * (th - tm) / tm,
                y - (y * c),
            )
        } else {
            (
                y + (1.0 - y) * c,
                y + (1.0 - y) * c * (th - tm) / (1.0 - tm),
                y - (1.0 - y) * c * tm / (1.0 - tm),
            )
        };

        if hs < 1.0 {
            color_from_rgbf(Self::igamma(tp), Self::igamma(to), Self::igamma(tn), self.a)
        } else if hs < 2.0 {
            color_from_rgbf(Self::igamma(to), Self::igamma(tp), Self::igamma(tn), self.a)
        } else if hs < 3.0 {
            color_from_rgbf(Self::igamma(tn), Self::igamma(tp), Self::igamma(to), self.a)
        } else if hs < 4.0 {
            color_from_rgbf(Self::igamma(tn), Self::igamma(to), Self::igamma(tp), self.a)
        } else if hs < 5.0 {
            color_from_rgbf(Self::igamma(to), Self::igamma(tn), Self::igamma(tp), self.a)
        } else {
            color_from_rgbf(Self::igamma(tp), Self::igamma(tn), Self::igamma(to), self.a)
        }
    }

    fn luma(color: Color32) -> f64 {
        let [rf, gf, bf, _] = color_channels(color);
        Self::lumag(Self::gamma(rf), Self::gamma(gf), Self::gamma(bf))
    }
}

pub(in crate::ui) fn luma(color: Color32) -> f64 {
    Khcy::luma(color)
}

#[inline]
fn contrast_ratio_for_luma(y1: f64, y2: f64) -> f64 {
    if y1 > y2 {
        (y1 + 0.05) / (y2 + 0.05)
    } else {
        (y2 + 0.05) / (y1 + 0.05)
    }
}

fn tint_helper(base: Color32, base_luma: f64, color: Color32, amount: f64) -> Color32 {
    let mut result = Khcy::from_color(mix(base, color, amount.powf(0.3)));
    result.y = mix_f64(base_luma, result.y, amount);
    result.to_color()
}

pub(in crate::ui) fn tint(base: Color32, color: Color32, amount: f64) -> Color32 {
    if amount <= 0.0 || amount.is_nan() {
        return base;
    }
    if amount >= 1.0 {
        return color;
    }

    let base_luma = luma(base);
    let ri = contrast_ratio_for_luma(base_luma, luma(color));
    let rg = 1.0 + ((ri + 1.0) * amount * amount * amount);
    let mut u = 1.0;
    let mut l = 0.0;
    let mut result = base;
    for _ in 0..12 {
        let a = 0.5 * (l + u);
        result = tint_helper(base, base_luma, color, a);
        let ra = contrast_ratio_for_luma(base_luma, luma(result));
        if ra > rg {
            u = a;
        } else {
            l = a;
        }
    }
    result
}

pub(in crate::ui) fn mix(c1: Color32, c2: Color32, bias: f64) -> Color32 {
    if bias <= 0.0 || bias.is_nan() {
        return c1;
    }
    if bias >= 1.0 {
        return c2;
    }

    let [r1, g1, b1, a1] = color_channels(c1);
    let [r2, g2, b2, a2] = color_channels(c2);

    color_from_rgbf(
        mix_f64(r1, r2, bias),
        mix_f64(g1, g2, bias),
        mix_f64(b1, b2, bias),
        mix_f64(a1, a2, bias),
    )
}

/// 1:1 port of PrismLauncher's `ITheme::defaultLogColors`.
pub(in crate::ui) fn default_log_colors(bg: Color32, fg: Color32) -> LogColors {
    let mut result = LogColors::default();

    let lighten_foreground = luma(fg) > luma(bg);
    let blend = |color: Color32| -> Color32 {
        if lighten_foreground {
            tint(fg, color, 0.5)
        } else {
            color
        }
    };

    result.set_background(LogLevel::Fatal, Some(Color32::BLACK));

    // CSS named colors matching Qt's QColor("purple"), QColor("green"), QColor("orange"), QColor("red")
    result.set_foreground(LogLevel::Launcher, Some(blend(Color32::from_rgb(128, 0, 128))));
    result.set_foreground(LogLevel::Debug, Some(blend(Color32::from_rgb(0, 128, 0))));
    result.set_foreground(LogLevel::Warning, Some(blend(Color32::from_rgb(255, 165, 0))));
    result.set_foreground(LogLevel::Error, Some(blend(Color32::from_rgb(255, 0, 0))));
    result.set_foreground(LogLevel::Fatal, Some(blend(Color32::from_rgb(255, 0, 0))));

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rec709_luma_matches_rainbow() {
        assert!((luma(Color32::BLACK) - 0.0).abs() < 1e-6);
        assert!((luma(Color32::WHITE) - 1.0).abs() < 1e-6);
        assert!((luma(Color32::from_rgb(255, 0, 0)) - 0.2126).abs() < 1e-6);
        assert!((luma(Color32::from_rgb(0, 255, 0)) - 0.7152).abs() < 1e-6);
        assert!((luma(Color32::from_rgb(0, 0, 255)) - 0.0722).abs() < 1e-6);
        let contrast = contrast_ratio_for_luma(luma(Color32::BLACK), luma(Color32::WHITE));
        assert!((contrast - 21.0).abs() < 1e-6);
    }

    #[test]
    fn mix_matches_upstream_rainbow() {
        // DarkTheme::fadeInactive: WindowText (255,255,255) toward (49,49,49) by 0.5 -> (152,152,152)
        assert_eq!(
            mix(Color32::WHITE, Color32::from_rgb(49, 49, 49), 0.5),
            Color32::from_rgb(152, 152, 152)
        );
        // DarkTheme::fadeInactive: Highlight (150,219,89) toward (49,49,49) by 0.5 -> (100,134,69)
        assert_eq!(
            mix(Color32::from_rgb(150, 219, 89), Color32::from_rgb(49, 49, 49), 0.5),
            Color32::from_rgb(100, 134, 69)
        );
        // BrightTheme::fadeInactive: Highlight (137,207,84) toward White by 0.5 -> (196,231,170)
        assert_eq!(
            mix(Color32::from_rgb(137, 207, 84), Color32::WHITE, 0.5),
            Color32::from_rgb(196, 231, 170)
        );
    }

    #[test]
    fn default_log_colors_match_bright_and_dark_themes() {
        let bright = default_log_colors(Color32::from_rgb(250, 250, 250), Color32::BLACK);
        assert_eq!(bright.background(LogLevel::Fatal), Some(Color32::BLACK));
        assert_eq!(bright.foreground(LogLevel::Launcher), Some(Color32::from_rgb(128, 0, 128)));
        assert_eq!(bright.foreground(LogLevel::Debug), Some(Color32::from_rgb(0, 128, 0)));
        assert_eq!(bright.foreground(LogLevel::Warning), Some(Color32::from_rgb(255, 165, 0)));
        assert_eq!(bright.foreground(LogLevel::Error), Some(Color32::from_rgb(255, 0, 0)));
        assert_eq!(bright.foreground(LogLevel::Fatal), Some(Color32::from_rgb(255, 0, 0)));
        assert_eq!(bright.foreground(LogLevel::Info), None);

        let dark = default_log_colors(Color32::from_rgb(34, 34, 34), Color32::WHITE);
        assert_eq!(dark.background(LogLevel::Fatal), Some(Color32::BLACK));
        for level in [
            LogLevel::Launcher,
            LogLevel::Debug,
            LogLevel::Warning,
            LogLevel::Error,
            LogLevel::Fatal,
        ] {
            let color = dark.foreground(level).expect("level should have foreground color");
            assert!(
                luma(color) > 0.35,
                "dark theme {level:?} log color {color:?} should be lightened for contrast"
            );
        }
    }
}
