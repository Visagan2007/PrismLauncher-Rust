pub(in crate::ui) mod custom;
pub(in crate::ui) mod rainbow;

use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, Stroke};

use crate::minecraft::LogLevel;

use self::custom::CustomThemeEntry;

pub(in crate::ui) const LOG_LEVEL_COUNT: usize = 9;

pub(in crate::ui) fn log_level_index(level: LogLevel) -> usize {
    match level {
        LogLevel::Unknown => 0,
        LogLevel::Launcher => 1,
        LogLevel::Trace => 2,
        LogLevel::Debug => 3,
        LogLevel::Info => 4,
        LogLevel::Message => 5,
        LogLevel::Warning => 6,
        LogLevel::Error => 7,
        LogLevel::Fatal => 8,
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::ui) struct LogColors {
    pub(in crate::ui) background: [Option<Color32>; LOG_LEVEL_COUNT],
    pub(in crate::ui) foreground: [Option<Color32>; LOG_LEVEL_COUNT],
}

impl LogColors {
    pub(in crate::ui) fn background(&self, level: LogLevel) -> Option<Color32> {
        self.background[log_level_index(level)]
    }

    pub(in crate::ui) fn foreground(&self, level: LogLevel) -> Option<Color32> {
        self.foreground[log_level_index(level)]
    }

    pub(in crate::ui) fn set_background(&mut self, level: LogLevel, color: Option<Color32>) {
        self.background[log_level_index(level)] = color;
    }

    pub(in crate::ui) fn set_foreground(&mut self, level: LogLevel, color: Option<Color32>) {
        self.foreground[log_level_index(level)] = color;
    }

    #[allow(dead_code)]
    pub(in crate::ui) fn default_for_palette(base: Color32, fg: Color32) -> Self {
        rainbow::default_log_colors(base, fg)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum ThemeColorScheme {
    Light,
    Dark,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::ui) struct PaletteRoles {
    pub(in crate::ui) window: Color32,
    pub(in crate::ui) window_text: Color32,
    pub(in crate::ui) base: Color32,
    pub(in crate::ui) alternate_base: Color32,
    pub(in crate::ui) tooltip_base: Color32,
    pub(in crate::ui) tooltip_text: Color32,
    pub(in crate::ui) text: Color32,
    pub(in crate::ui) button: Color32,
    pub(in crate::ui) button_text: Color32,
    pub(in crate::ui) bright_text: Color32,
    pub(in crate::ui) link: Color32,
    pub(in crate::ui) highlight: Color32,
    pub(in crate::ui) highlighted_text: Color32,
    pub(in crate::ui) placeholder_text: Color32,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(in crate::ui) struct ThemeDescriptor {
    pub(in crate::ui) id: String,
    pub(in crate::ui) name: String,
    pub(in crate::ui) tooltip: String,
    pub(in crate::ui) is_custom: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(in crate::ui) struct ResolvedTheme {
    pub(in crate::ui) id: String,
    pub(in crate::ui) name: String,
    pub(in crate::ui) tooltip: String,
    pub(in crate::ui) qt_style: String,
    pub(in crate::ui) color_scheme: ThemeColorScheme,
    pub(in crate::ui) active: PaletteRoles,
    pub(in crate::ui) disabled: PaletteRoles,
    pub(in crate::ui) fade_color: Color32,
    pub(in crate::ui) fade_amount: f64,
    pub(in crate::ui) light: Color32,
    pub(in crate::ui) midlight: Color32,
    pub(in crate::ui) mid: Color32,
    pub(in crate::ui) dark: Color32,
    pub(in crate::ui) shadow: Color32,
    pub(in crate::ui) log_colors: LogColors,
    pub(in crate::ui) resource_paths: Vec<PathBuf>,
}

pub(in crate::ui) fn fade_inactive(roles: &PaletteRoles, bias: f64, fade_color: Color32) -> PaletteRoles {
    let blend = |from: Color32| rainbow::mix(from, fade_color, bias);
    PaletteRoles {
        window: blend(roles.window),
        window_text: blend(roles.window_text),
        base: blend(roles.base),
        alternate_base: blend(roles.alternate_base),
        tooltip_base: blend(roles.tooltip_base),
        tooltip_text: blend(roles.tooltip_text),
        text: blend(roles.text),
        button: blend(roles.button),
        button_text: blend(roles.button_text),
        bright_text: blend(roles.bright_text),
        link: blend(roles.link),
        highlight: blend(roles.highlight),
        highlighted_text: blend(roles.highlighted_text),
        placeholder_text: roles.placeholder_text,
    }
}

fn scale_rgb(color: Color32, factor_pct: i32) -> Color32 {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    let scale = |c: u8| -> u8 {
        if factor_pct >= 100 {
            let v = (f64::from(c) * f64::from(factor_pct) / 100.0).round();
            v.clamp(0.0, 255.0) as u8
        } else {
            c
        }
    };
    let scale_dark = |c: u8| -> u8 {
        let div = (factor_pct.max(100)) as f64 / 100.0;
        (f64::from(c) / div).round().clamp(0.0, 255.0) as u8
    };
    let _ = scale_dark;
    Color32::from_rgba_unmultiplied(scale(r), scale(g), scale(b), a)
}

fn darker_rgb(color: Color32, factor_pct: i32) -> Color32 {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    let div = f64::from(factor_pct.max(1)) / 100.0;
    let d = |c: u8| -> u8 { (f64::from(c) / div).round().clamp(0.0, 255.0) as u8 };
    Color32::from_rgba_unmultiplied(d(r), d(g), d(b), a)
}

struct ThemeBuildSpec<'a> {
    id: &'a str,
    name: &'a str,
    tooltip: &'a str,
    qt_style: &'a str,
    color_scheme: ThemeColorScheme,
    active: PaletteRoles,
    disabled: PaletteRoles,
    fade_color: Color32,
    fade_amount: f64,
    log_colors: LogColors,
    resource_paths: Vec<PathBuf>,
}

fn build_with_bevels(spec: ThemeBuildSpec<'_>) -> ResolvedTheme {
    let light = scale_rgb(spec.active.button, 150);
    let midlight = rainbow::mix(spec.active.button, light, 0.5);
    let dark = darker_rgb(spec.active.button, 200);
    let mid = rainbow::mix(spec.active.button, dark, 0.5);
    ResolvedTheme {
        id: spec.id.to_owned(),
        name: spec.name.to_owned(),
        tooltip: spec.tooltip.to_owned(),
        qt_style: spec.qt_style.to_owned(),
        color_scheme: spec.color_scheme,
        active: spec.active,
        disabled: spec.disabled,
        fade_color: spec.fade_color,
        fade_amount: spec.fade_amount,
        light,
        midlight,
        mid,
        dark,
        shadow: Color32::BLACK,
        log_colors: spec.log_colors,
        resource_paths: spec.resource_paths,
    }
}

impl ResolvedTheme {
    pub(in crate::ui) fn dark() -> Self {
        let active = PaletteRoles {
            window: Color32::from_rgb(49, 49, 49),
            window_text: Color32::WHITE,
            base: Color32::from_rgb(34, 34, 34),
            alternate_base: Color32::from_rgb(42, 42, 42),
            tooltip_base: Color32::from_rgb(42, 130, 218),
            tooltip_text: Color32::WHITE,
            text: Color32::WHITE,
            button: Color32::from_rgb(48, 48, 48),
            button_text: Color32::WHITE,
            bright_text: Color32::from_rgb(255, 0, 0),
            link: Color32::from_rgb(47, 163, 198),
            highlight: Color32::from_rgb(150, 219, 89),
            highlighted_text: Color32::BLACK,
            placeholder_text: Color32::from_rgb(128, 128, 128),
        };
        let fade_color = Color32::from_rgb(49, 49, 49);
        let fade_amount = 0.5;
        let disabled = fade_inactive(&active, fade_amount, fade_color);
        let log_colors = rainbow::default_log_colors(active.base, active.text);
        build_with_bevels(ThemeBuildSpec {
            id: "dark",
            name: "Dark",
            tooltip: "",
            qt_style: "Fusion",
            color_scheme: ThemeColorScheme::Dark,
            active,
            disabled,
            fade_color,
            fade_amount,
            log_colors,
            resource_paths: Vec::new(),
        })
    }

    pub(in crate::ui) fn bright() -> Self {
        let active = PaletteRoles {
            window: Color32::WHITE,
            window_text: Color32::from_rgb(17, 17, 17),
            base: Color32::from_rgb(250, 250, 250),
            alternate_base: Color32::from_rgb(240, 240, 240),
            tooltip_base: Color32::from_rgb(17, 17, 17),
            tooltip_text: Color32::WHITE,
            text: Color32::BLACK,
            button: Color32::from_rgb(249, 249, 249),
            button_text: Color32::BLACK,
            bright_text: Color32::from_rgb(255, 0, 0),
            link: Color32::from_rgb(37, 137, 164),
            highlight: Color32::from_rgb(137, 207, 84),
            highlighted_text: Color32::BLACK,
            placeholder_text: Color32::from_rgba_unmultiplied(0, 0, 0, 128),
        };
        let fade_color = Color32::WHITE;
        let fade_amount = 0.5;
        let disabled = fade_inactive(&active, fade_amount, fade_color);
        let log_colors = rainbow::default_log_colors(active.base, active.text);
        build_with_bevels(ThemeBuildSpec {
            id: "bright",
            name: "Bright",
            tooltip: "",
            qt_style: "Fusion",
            color_scheme: ThemeColorScheme::Light,
            active,
            disabled,
            fade_color,
            fade_amount,
            log_colors,
            resource_paths: Vec::new(),
        })
    }

    pub(in crate::ui) fn fusion(os_dark: bool) -> Self {
        // Exact qt_fusionPalette() from qtbase qplatformtheme.cpp
        let (active, mut disabled, fade_color, light, midlight, mid, dark, scheme) = if os_dark {
            let window = Color32::from_rgb(50, 50, 50);
            let window_text = Color32::from_rgb(240, 240, 240);
            let light = Color32::from_rgb(75, 75, 75);
            let mid = Color32::from_rgb(38, 38, 38);
            let midlight = Color32::from_rgb(41, 41, 41);
            let base = Color32::from_rgb(35, 35, 35);
            let dark = Color32::from_rgb(33, 33, 33);
            let highlight = Color32::from_rgb(48, 140, 198);
            let disabled_text = Color32::from_rgb(130, 130, 130);
            let active = PaletteRoles {
                window,
                window_text,
                base,
                alternate_base: Color32::from_rgb(43, 43, 43),
                tooltip_base: window,
                tooltip_text: window_text,
                text: window_text,
                button: window,
                button_text: window_text,
                bright_text: Color32::from_rgb(255, 0, 0),
                link: highlight,
                highlight,
                highlighted_text: window_text,
                placeholder_text: Color32::from_rgba_unmultiplied(240, 240, 240, 128),
            };
            let mut disabled = active.clone();
            disabled.window_text = disabled_text;
            disabled.text = disabled_text;
            disabled.button_text = disabled_text;
            disabled.base = window;
            disabled.highlight = Color32::from_rgb(145, 145, 145);
            disabled.highlighted_text = disabled_text;
            (active, disabled, window, light, midlight, mid, dark, ThemeColorScheme::Dark)
        } else {
            let window = Color32::from_rgb(239, 239, 239);
            let window_text = Color32::BLACK;
            let light = Color32::WHITE;
            let mid = Color32::from_rgb(184, 184, 184);
            let midlight = Color32::from_rgb(202, 202, 202);
            let base = Color32::WHITE;
            let dark = Color32::from_rgb(159, 159, 159);
            let highlight = Color32::from_rgb(48, 140, 198);
            let disabled_text = Color32::from_rgb(190, 190, 190);
            let active = PaletteRoles {
                window,
                window_text,
                base,
                alternate_base: Color32::from_rgb(247, 247, 247),
                tooltip_base: Color32::from_rgb(255, 255, 220),
                tooltip_text: Color32::BLACK,
                text: Color32::BLACK,
                button: window,
                button_text: Color32::BLACK,
                bright_text: Color32::from_rgb(255, 0, 0),
                link: highlight,
                highlight,
                highlighted_text: Color32::WHITE,
                placeholder_text: Color32::from_rgba_unmultiplied(0, 0, 0, 128),
            };
            let mut disabled = active.clone();
            disabled.window_text = disabled_text;
            disabled.text = disabled_text;
            disabled.button_text = disabled_text;
            disabled.base = window;
            disabled.highlight = Color32::from_rgb(145, 145, 145);
            disabled.highlighted_text = Color32::WHITE;
            (active, disabled, window, light, midlight, mid, dark, ThemeColorScheme::Light)
        };
        disabled.placeholder_text = active.placeholder_text;
        let log_colors = rainbow::default_log_colors(active.base, active.text);
        ResolvedTheme {
            id: "fusion".to_owned(),
            name: "Fusion".to_owned(),
            tooltip: "The default Qt widget style".to_owned(),
            qt_style: "Fusion".to_owned(),
            color_scheme: scheme,
            active,
            disabled,
            fade_color,
            fade_amount: 0.5,
            light,
            midlight,
            mid,
            dark,
            shadow: Color32::BLACK,
            log_colors,
            resource_paths: Vec::new(),
        }
    }

    pub(in crate::ui) fn windows11(os_dark: bool) -> Self {
        let (active, fade_color, scheme) = if os_dark {
            // WinUI 3 Dark Fluent tokens matching QWindows11Style
            (
                PaletteRoles {
                    window: Color32::from_rgb(32, 32, 32), // #202020 SolidBackgroundFillColorBase
                    window_text: Color32::WHITE,
                    base: Color32::from_rgb(44, 44, 44), // Card/Layer background
                    alternate_base: Color32::from_rgb(37, 37, 37),
                    tooltip_base: Color32::from_rgb(44, 44, 44),
                    tooltip_text: Color32::WHITE,
                    text: Color32::WHITE,
                    button: Color32::from_rgb(45, 45, 45),
                    button_text: Color32::WHITE,
                    bright_text: Color32::from_rgb(255, 153, 164),
                    link: Color32::from_rgb(96, 205, 255),
                    highlight: Color32::from_rgb(0, 120, 212),
                    highlighted_text: Color32::WHITE,
                    placeholder_text: Color32::from_rgb(157, 157, 157),
                },
                Color32::from_rgb(32, 32, 32),
                ThemeColorScheme::Dark,
            )
        } else {
            // WinUI 3 Light Fluent tokens matching QWindows11Style
            (
                PaletteRoles {
                    window: Color32::from_rgb(243, 243, 243), // #F3F3F3 SolidBackgroundFillColorBase
                    window_text: Color32::from_rgb(27, 27, 27),
                    base: Color32::WHITE,
                    alternate_base: Color32::from_rgb(249, 249, 249),
                    tooltip_base: Color32::WHITE,
                    tooltip_text: Color32::from_rgb(27, 27, 27),
                    text: Color32::from_rgb(27, 27, 27),
                    button: Color32::from_rgb(251, 251, 251),
                    button_text: Color32::from_rgb(27, 27, 27),
                    bright_text: Color32::from_rgb(196, 43, 28),
                    link: Color32::from_rgb(0, 103, 192),
                    highlight: Color32::from_rgb(0, 120, 212),
                    highlighted_text: Color32::WHITE,
                    placeholder_text: Color32::from_rgb(97, 97, 97),
                },
                Color32::from_rgb(243, 243, 243),
                ThemeColorScheme::Light,
            )
        };
        let disabled = fade_inactive(&active, 0.5, fade_color);
        let log_colors = rainbow::default_log_colors(active.base, active.text);
        build_with_bevels(ThemeBuildSpec {
            id: "windows11",
            name: "Windows 11",
            tooltip: "WinUI 3 inspired Qt widget style",
            qt_style: "windows11",
            color_scheme: scheme,
            active,
            disabled,
            fade_color,
            fade_amount: 0.5,
            log_colors,
            resource_paths: Vec::new(),
        })
    }

    pub(in crate::ui) fn windows_vista() -> Self {
        let window = Color32::from_rgb(240, 240, 240);
        let active = PaletteRoles {
            window,
            window_text: Color32::BLACK,
            base: Color32::WHITE,
            alternate_base: Color32::from_rgb(245, 245, 245),
            tooltip_base: Color32::from_rgb(255, 255, 225),
            tooltip_text: Color32::BLACK,
            text: Color32::BLACK,
            button: window,
            button_text: Color32::BLACK,
            bright_text: Color32::from_rgb(255, 0, 0),
            link: Color32::from_rgb(0, 102, 204),
            highlight: Color32::from_rgb(0, 120, 215),
            highlighted_text: Color32::WHITE,
            placeholder_text: Color32::from_rgb(109, 109, 109),
        };
        let mut disabled = fade_inactive(&active, 0.5, window);
        let dis_text = Color32::from_rgb(109, 109, 109);
        disabled.window_text = dis_text;
        disabled.text = dis_text;
        disabled.button_text = dis_text;
        let log_colors = rainbow::default_log_colors(active.base, active.text);
        build_with_bevels(ThemeBuildSpec {
            id: "windowsvista",
            name: "Windows Vista",
            tooltip: "Widget style trying to look like your win32 theme",
            qt_style: "windowsvista",
            color_scheme: ThemeColorScheme::Light,
            active,
            disabled,
            fade_color: window,
            fade_amount: 0.5,
            log_colors,
            resource_paths: Vec::new(),
        })
    }

    pub(in crate::ui) fn windows_9x() -> Self {
        let window = Color32::from_rgb(212, 208, 200); // #d4d0c8 QStyle::standardPalette
        let active = PaletteRoles {
            window,
            window_text: Color32::BLACK,
            base: Color32::WHITE,
            alternate_base: Color32::from_rgb(244, 242, 238),
            tooltip_base: Color32::from_rgb(255, 255, 225),
            tooltip_text: Color32::BLACK,
            text: Color32::BLACK,
            button: window,
            button_text: Color32::BLACK,
            bright_text: Color32::from_rgb(255, 0, 0),
            link: Color32::from_rgb(0, 0, 255),
            highlight: Color32::from_rgb(10, 36, 106), // #0a246a
            highlighted_text: Color32::WHITE,
            placeholder_text: Color32::from_rgb(128, 128, 128),
        };
        let mut disabled = fade_inactive(&active, 0.5, window);
        let dis_text = Color32::from_rgb(128, 128, 128);
        disabled.window_text = dis_text;
        disabled.text = dis_text;
        disabled.button_text = dis_text;
        let log_colors = rainbow::default_log_colors(active.base, active.text);
        ResolvedTheme {
            id: "windows".to_owned(),
            name: "Windows 9x".to_owned(),
            tooltip: "Windows 9x inspired widget style".to_owned(),
            qt_style: "windows".to_owned(),
            color_scheme: ThemeColorScheme::Light,
            active,
            disabled,
            fade_color: window,
            fade_amount: 0.5,
            light: Color32::WHITE,
            midlight: Color32::from_rgb(233, 231, 227),
            mid: Color32::from_rgb(160, 160, 160),
            dark: Color32::from_rgb(106, 104, 100),
            shadow: Color32::BLACK,
            log_colors,
            resource_paths: Vec::new(),
        }
    }

    pub(in crate::ui) fn system(os_dark: bool) -> Self {
        #[cfg(target_os = "windows")]
        let mut theme = Self::windows11(os_dark);

        #[cfg(target_os = "macos")]
        let mut theme = {
            let (active, fade_color, scheme) = if os_dark {
                (
                    PaletteRoles {
                        window: Color32::from_rgb(38, 38, 38),
                        window_text: Color32::WHITE,
                        base: Color32::from_rgb(30, 30, 30),
                        alternate_base: Color32::from_rgb(43, 43, 43),
                        tooltip_base: Color32::from_rgb(45, 45, 45),
                        tooltip_text: Color32::WHITE,
                        text: Color32::WHITE,
                        button: Color32::from_rgb(54, 54, 54),
                        button_text: Color32::WHITE,
                        bright_text: Color32::from_rgb(255, 69, 58),
                        link: Color32::from_rgb(10, 132, 255),
                        highlight: Color32::from_rgb(10, 132, 255),
                        highlighted_text: Color32::WHITE,
                        placeholder_text: Color32::from_rgb(142, 142, 147),
                    },
                    Color32::from_rgb(38, 38, 38),
                    ThemeColorScheme::Dark,
                )
            } else {
                (
                    PaletteRoles {
                        window: Color32::from_rgb(236, 236, 236),
                        window_text: Color32::BLACK,
                        base: Color32::WHITE,
                        alternate_base: Color32::from_rgb(245, 245, 245),
                        tooltip_base: Color32::from_rgb(255, 255, 240),
                        tooltip_text: Color32::BLACK,
                        text: Color32::BLACK,
                        button: Color32::WHITE,
                        button_text: Color32::BLACK,
                        bright_text: Color32::from_rgb(255, 59, 48),
                        link: Color32::from_rgb(0, 122, 255),
                        highlight: Color32::from_rgb(0, 122, 255),
                        highlighted_text: Color32::WHITE,
                        placeholder_text: Color32::from_rgb(142, 142, 147),
                    },
                    Color32::from_rgb(236, 236, 236),
                    ThemeColorScheme::Light,
                )
            };
            let disabled = fade_inactive(&active, 0.5, fade_color);
            let log_colors = rainbow::default_log_colors(active.base, active.text);
            build_with_bevels(
                "system",
                "System",
                "",
                "",
                scheme,
                active,
                disabled,
                fade_color,
                0.5,
                log_colors,
                Vec::new(),
            )
        };

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let mut theme = Self::fusion(os_dark);

        theme.id = "system".to_owned();
        theme.name = "System".to_owned();
        theme.tooltip.clear();
        theme.qt_style.clear();
        theme
    }

    pub(in crate::ui) fn from_custom(entry: &CustomThemeEntry) -> Self {
        let disabled = fade_inactive(&entry.active, entry.fade_amount, entry.fade_color);
        build_with_bevels(ThemeBuildSpec {
            id: &entry.id,
            name: &entry.name,
            tooltip: &entry.tooltip,
            qt_style: &entry.qt_style,
            color_scheme: entry.color_scheme,
            active: entry.active.clone(),
            disabled,
            fade_color: entry.fade_color,
            fade_amount: entry.fade_amount,
            log_colors: entry.log_colors.clone(),
            resource_paths: entry.resource_paths.clone(),
        })
    }

    pub(in crate::ui) fn base_colors(&self) -> (Color32, Color32) {
        (self.active.base, self.active.text)
    }

    pub(in crate::ui) fn highlight_colors(&self) -> (Color32, Color32) {
        (self.active.highlight, self.active.highlighted_text)
    }

    pub(in crate::ui) fn hover_fill(&self) -> Color32 {
        let amount = if self.color_scheme == ThemeColorScheme::Dark {
            0.14
        } else {
            0.18
        };
        rainbow::mix(self.active.base, self.active.highlight, amount)
    }

    pub(in crate::ui) fn button_hover_fill(&self) -> Color32 {
        let amount = if self.color_scheme == ThemeColorScheme::Dark {
            0.22
        } else {
            0.16
        };
        rainbow::mix(self.active.button, self.active.highlight, amount)
    }

    pub(in crate::ui) fn border_color(&self) -> Color32 {
        let amount = if self.color_scheme == ThemeColorScheme::Dark {
            0.16
        } else {
            0.20
        };
        rainbow::mix(self.active.window, self.active.window_text, amount)
    }

    pub(in crate::ui) fn control_border_color(&self) -> Color32 {
        let amount = if self.color_scheme == ThemeColorScheme::Dark {
            0.24
        } else {
            0.28
        };
        rainbow::mix(self.active.button, self.active.window_text, amount)
    }

    pub(in crate::ui) fn separator_color(&self) -> Color32 {
        rainbow::mix(self.active.window, self.active.window_text, 0.15)
    }

    pub(in crate::ui) fn muted_text_color(&self) -> Color32 {
        self.disabled.text
    }

    pub(in crate::ui) fn log_level_colors(&self, level: LogLevel) -> (Option<Color32>, Color32) {
        (
            self.log_colors.background(level),
            self.log_colors.foreground(level).unwrap_or(self.active.text),
        )
    }

    pub(in crate::ui) fn table_header_fill(&self) -> Color32 {
        let amount = if self.color_scheme == ThemeColorScheme::Dark {
            0.04
        } else {
            0.06
        };
        rainbow::mix(self.active.button, self.active.window_text, amount)
    }

    pub(in crate::ui) fn checkbox_border_color(
        &self,
        enabled: bool,
        hovered: bool,
        accent: Color32,
    ) -> Color32 {
        if !enabled {
            self.disabled.text
        } else if hovered {
            accent
        } else {
            self.control_border_color()
        }
    }

    pub(in crate::ui) fn checkbox_checkmark_color(&self, fill: Color32, enabled: bool) -> Color32 {
        let fg = if rainbow::luma(fill) > 0.35 {
            Color32::BLACK
        } else {
            Color32::WHITE
        };
        if enabled {
            fg
        } else {
            rainbow::mix(fg, fill, 0.5)
        }
    }

    pub(in crate::ui) fn status_ok_color(&self) -> Color32 {
        if self.color_scheme == ThemeColorScheme::Dark {
            rainbow::tint(self.active.text, Color32::from_rgb(0, 148, 50), 0.5)
        } else {
            Color32::from_rgb(24, 128, 56)
        }
    }

    pub(in crate::ui) fn apply_to_egui_visuals(&self, visuals: &mut egui::Visuals) {
        let dark = self.color_scheme == ThemeColorScheme::Dark;
        let base_visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        *visuals = base_visuals;
        visuals.dark_mode = dark;
        visuals.panel_fill = self.active.window;
        visuals.window_fill = self.active.window;
        visuals.faint_bg_color = self.active.alternate_base;
        visuals.extreme_bg_color = self.active.base;
        visuals.code_bg_color = self.active.alternate_base;
        visuals.hyperlink_color = self.active.link;
        visuals.override_text_color = Some(self.active.text);
        visuals.warn_fg_color = self
            .log_colors
            .foreground(LogLevel::Warning)
            .unwrap_or_else(|| Color32::from_rgb(255, 165, 0));
        visuals.error_fg_color = self
            .log_colors
            .foreground(LogLevel::Error)
            .unwrap_or(self.active.bright_text);
        visuals.selection.bg_fill = self.active.highlight;
        visuals.selection.stroke = Stroke::new(1.0_f32, self.active.highlighted_text);
        visuals.window_stroke = Stroke::new(1.0_f32, self.border_color());

        visuals.widgets.noninteractive.bg_fill = self.active.window;
        visuals.widgets.noninteractive.weak_bg_fill = self.active.base;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.separator_color());
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, self.active.window_text);

        visuals.widgets.inactive.bg_fill = self.active.button;
        visuals.widgets.inactive.weak_bg_fill = self.active.button;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.control_border_color());
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, self.active.button_text);

        visuals.widgets.hovered.bg_fill = self.button_hover_fill();
        visuals.widgets.hovered.weak_bg_fill = self.button_hover_fill();
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.active.highlight);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, self.active.button_text);

        let active_fill = rainbow::mix(self.active.button, self.mid, 0.35);
        visuals.widgets.active.bg_fill = active_fill;
        visuals.widgets.active.weak_bg_fill = active_fill;
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, self.active.highlight);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, self.active.button_text);

        visuals.widgets.open.bg_fill = self.active.alternate_base;
        visuals.widgets.open.weak_bg_fill = self.active.alternate_base;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, self.active.highlight);
        visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, self.active.text);
    }

    pub(in crate::ui) fn store_in_ctx(&self, ctx: &egui::Context) {
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("prism_resolved_theme"), self.clone());
        });
    }

    pub(in crate::ui) fn from_ctx(ctx: &egui::Context) -> Self {
        if let Some(theme) = ctx.data(|data| data.get_temp::<Self>(egui::Id::new("prism_resolved_theme"))) {
            theme
        } else if ctx.style().visuals.dark_mode {
            Self::dark()
        } else {
            Self::bright()
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct ThemeRegistry {
    descriptors: Vec<ThemeDescriptor>,
    custom: Vec<CustomThemeEntry>,
}

impl Default for ThemeRegistry {
    fn default() -> Self {
        let mut registry = Self {
            descriptors: Vec::new(),
            custom: Vec::new(),
        };
        registry.reload(None);
        registry
    }
}

impl ThemeRegistry {
    pub(in crate::ui) fn builtin_descriptors() -> Vec<ThemeDescriptor> {
        vec![
            ThemeDescriptor {
                id: "system".to_owned(),
                name: "System".to_owned(),
                tooltip: String::new(),
                is_custom: false,
            },
            ThemeDescriptor {
                id: "dark".to_owned(),
                name: "Dark".to_owned(),
                tooltip: String::new(),
                is_custom: false,
            },
            ThemeDescriptor {
                id: "bright".to_owned(),
                name: "Bright".to_owned(),
                tooltip: String::new(),
                is_custom: false,
            },
            ThemeDescriptor {
                id: "windows11".to_owned(),
                name: "Windows 11".to_owned(),
                tooltip: "WinUI 3 inspired Qt widget style".to_owned(),
                is_custom: false,
            },
            ThemeDescriptor {
                id: "windowsvista".to_owned(),
                name: "Windows Vista".to_owned(),
                tooltip: "Widget style trying to look like your win32 theme".to_owned(),
                is_custom: false,
            },
            ThemeDescriptor {
                id: "windows".to_owned(),
                name: "Windows 9x".to_owned(),
                tooltip: "Windows 9x inspired widget style".to_owned(),
                is_custom: false,
            },
            ThemeDescriptor {
                id: "fusion".to_owned(),
                name: "Fusion".to_owned(),
                tooltip: "The default Qt widget style".to_owned(),
                is_custom: false,
            },
        ]
    }

    pub(in crate::ui) fn reload(&mut self, themes_dir: Option<&Path>) {
        self.descriptors = Self::builtin_descriptors();
        let dark = ResolvedTheme::dark();
        self.custom = themes_dir
            .map(|dir| custom::load_custom_themes(dir, &dark.active))
            .unwrap_or_default();

        for entry in &self.custom {
            self.descriptors.push(ThemeDescriptor {
                id: entry.id.clone(),
                name: entry.name.clone(),
                tooltip: entry.tooltip.clone(),
                is_custom: true,
            });
        }
    }

    pub(in crate::ui) fn descriptors(&self) -> &[ThemeDescriptor] {
        &self.descriptors
    }

    pub(in crate::ui) fn canonical_id(&self, id_or_name: &str) -> Option<String> {
        let trimmed = id_or_name.trim();
        if trimmed.eq_ignore_ascii_case("light") {
            return Some("bright".to_owned());
        }
        for desc in &self.descriptors {
            if desc.id.eq_ignore_ascii_case(trimmed) || desc.name.eq_ignore_ascii_case(trimmed) {
                return Some(desc.id.clone());
            }
        }
        None
    }

    pub(in crate::ui) fn resolve(&self, id_or_name: &str, os_dark: bool) -> ResolvedTheme {
        let key = self
            .canonical_id(id_or_name)
            .unwrap_or_else(|| "system".to_owned());
        match key.as_str() {
            "system" => ResolvedTheme::system(os_dark),
            "dark" => ResolvedTheme::dark(),
            "bright" => ResolvedTheme::bright(),
            "windows11" => ResolvedTheme::windows11(os_dark),
            "windowsvista" => ResolvedTheme::windows_vista(),
            "windows" => ResolvedTheme::windows_9x(),
            "fusion" => ResolvedTheme::fusion(os_dark),
            custom_id => self
                .custom
                .iter()
                .find(|entry| entry.id.eq_ignore_ascii_case(custom_id))
                .map(ResolvedTheme::from_custom)
                .unwrap_or_else(|| ResolvedTheme::system(os_dark)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_and_bright_themes_match_prism_launcher_qpalette() {
        let dark = ResolvedTheme::dark();
        assert_eq!(dark.id, "dark");
        assert_eq!(dark.name, "Dark");
        assert_eq!(dark.color_scheme, ThemeColorScheme::Dark);
        assert_eq!(dark.active.window, Color32::from_rgb(49, 49, 49));
        assert_eq!(dark.active.window_text, Color32::WHITE);
        assert_eq!(dark.active.base, Color32::from_rgb(34, 34, 34));
        assert_eq!(dark.active.alternate_base, Color32::from_rgb(42, 42, 42));
        assert_eq!(dark.active.tooltip_base, Color32::from_rgb(42, 130, 218));
        assert_eq!(dark.active.tooltip_text, Color32::WHITE);
        assert_eq!(dark.active.text, Color32::WHITE);
        assert_eq!(dark.active.button, Color32::from_rgb(48, 48, 48));
        assert_eq!(dark.active.button_text, Color32::WHITE);
        assert_eq!(dark.active.bright_text, Color32::from_rgb(255, 0, 0));
        assert_eq!(dark.active.link, Color32::from_rgb(47, 163, 198));
        assert_eq!(dark.active.highlight, Color32::from_rgb(150, 219, 89));
        assert_eq!(dark.active.highlighted_text, Color32::BLACK);
        assert_eq!(dark.active.placeholder_text, Color32::from_rgb(128, 128, 128));
        assert_eq!(dark.disabled.highlight, Color32::from_rgb(100, 134, 69));
        assert_eq!(dark.disabled.window_text, Color32::from_rgb(152, 152, 152));

        let bright = ResolvedTheme::bright();
        assert_eq!(bright.id, "bright");
        assert_eq!(bright.name, "Bright");
        assert_eq!(bright.color_scheme, ThemeColorScheme::Light);
        assert_eq!(bright.active.window, Color32::WHITE);
        assert_eq!(bright.active.window_text, Color32::from_rgb(17, 17, 17));
        assert_eq!(bright.active.base, Color32::from_rgb(250, 250, 250));
        assert_eq!(bright.active.alternate_base, Color32::from_rgb(240, 240, 240));
        assert_eq!(bright.active.tooltip_base, Color32::from_rgb(17, 17, 17));
        assert_eq!(bright.active.tooltip_text, Color32::WHITE);
        assert_eq!(bright.active.text, Color32::BLACK);
        assert_eq!(bright.active.button, Color32::from_rgb(249, 249, 249));
        assert_eq!(bright.active.button_text, Color32::BLACK);
        assert_eq!(bright.active.bright_text, Color32::from_rgb(255, 0, 0));
        assert_eq!(bright.active.link, Color32::from_rgb(37, 137, 164));
        assert_eq!(bright.active.highlight, Color32::from_rgb(137, 207, 84));
        assert_eq!(bright.active.highlighted_text, Color32::BLACK);
        assert_eq!(bright.disabled.highlight, Color32::from_rgb(196, 231, 170));
    }

    #[test]
    fn fusion_and_windows_themes_match_qt_styles() {
        let fusion_light = ResolvedTheme::fusion(false);
        assert_eq!(fusion_light.id, "fusion");
        assert_eq!(fusion_light.active.window, Color32::from_rgb(239, 239, 239));
        assert_eq!(fusion_light.active.base, Color32::WHITE);
        assert_eq!(fusion_light.active.highlight, Color32::from_rgb(48, 140, 198));
        assert_eq!(fusion_light.disabled.text, Color32::from_rgb(190, 190, 190));

        let fusion_dark = ResolvedTheme::fusion(true);
        assert_eq!(fusion_dark.active.window, Color32::from_rgb(50, 50, 50));
        assert_eq!(fusion_dark.active.base, Color32::from_rgb(35, 35, 35));
        assert_eq!(fusion_dark.active.window_text, Color32::from_rgb(240, 240, 240));
        assert_eq!(fusion_dark.active.highlight, Color32::from_rgb(48, 140, 198));
        assert_eq!(fusion_dark.disabled.text, Color32::from_rgb(130, 130, 130));

        let win11_dark = ResolvedTheme::windows11(true);
        assert_eq!(win11_dark.id, "windows11");
        assert_eq!(win11_dark.name, "Windows 11");
        assert_eq!(win11_dark.active.window, Color32::from_rgb(32, 32, 32));

        let win_vista = ResolvedTheme::windows_vista();
        assert_eq!(win_vista.id, "windowsvista");
        assert_eq!(win_vista.color_scheme, ThemeColorScheme::Light);
        assert_eq!(win_vista.active.window, Color32::from_rgb(240, 240, 240));

        let win9x = ResolvedTheme::windows_9x();
        assert_eq!(win9x.id, "windows");
        assert_eq!(win9x.name, "Windows 9x");
        assert_eq!(win9x.active.window, Color32::from_rgb(212, 208, 200));
        assert_eq!(win9x.active.highlight, Color32::from_rgb(10, 36, 106));
    }
}
