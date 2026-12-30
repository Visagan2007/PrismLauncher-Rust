use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::Color32;

use crate::minecraft::LogLevel;

use super::{LogColors, PaletteRoles, ThemeColorScheme, rainbow};
use super::stylesheet::{StyleSheet, WidgetState};

#[derive(Clone, Debug)]
pub(in crate::ui) struct CustomThemeEntry {
    pub(in crate::ui) id: String,
    pub(in crate::ui) name: String,
    pub(in crate::ui) tooltip: String,
    pub(in crate::ui) active: PaletteRoles,
    pub(in crate::ui) fade_color: Color32,
    pub(in crate::ui) fade_amount: f64,
    pub(in crate::ui) log_colors: LogColors,
    pub(in crate::ui) color_scheme: ThemeColorScheme,
    pub(in crate::ui) widget_style: String,
    pub(in crate::ui) sheet: StyleSheet,
}

pub(in crate::ui) fn parse_qcolor(value: &str) -> Option<Color32> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(hex) = trimmed.strip_prefix('#') {
        return parse_hex_color(hex);
    }

    if let Some(inner) = trimmed
        .strip_prefix("rgb(")
        .or_else(|| trimmed.strip_prefix("RGB("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 {
            let r = parse_channel(parts[0])?;
            let g = parse_channel(parts[1])?;
            let b = parse_channel(parts[2])?;
            return Some(Color32::from_rgb(r, g, b));
        }
    }

    if let Some(inner) = trimmed
        .strip_prefix("rgba(")
        .or_else(|| trimmed.strip_prefix("RGBA("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 4 {
            let r = parse_channel(parts[0])?;
            let g = parse_channel(parts[1])?;
            let b = parse_channel(parts[2])?;
            let a = parse_alpha(parts[3])?;
            return Some(Color32::from_rgba_unmultiplied(r, g, b, a));
        }
    }

    named_qt_color(trimmed)
}

fn parse_hex_color(hex: &str) -> Option<Color32> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(Color32::from_rgb(r, g, b))
        }
        4 => {
            // Qt #ARGB
            let a = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let r = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
            Some(Color32::from_rgba_unmultiplied(r, g, b, a))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(Color32::from_rgb(r, g, b))
        }
        8 => {
            // Qt QColor uses #AARRGGBB for 8-digit hex strings
            let a = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let r = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let g = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let b = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(Color32::from_rgba_unmultiplied(r, g, b, a))
        }
        12 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let b = u8::from_str_radix(&hex[8..10], 16).ok()?;
            Some(Color32::from_rgb(r, g, b))
        }
        _ => None,
    }
}

fn parse_channel(token: &str) -> Option<u8> {
    if let Some(pct) = token.strip_suffix('%') {
        let v = pct.trim().parse::<f64>().ok()?;
        Some(((v / 100.0).clamp(0.0, 1.0) * 255.0).round() as u8)
    } else if let Ok(int_val) = token.parse::<i64>() {
        Some(int_val.clamp(0, 255) as u8)
    } else if let Ok(float_val) = token.parse::<f64>() {
        Some((float_val.clamp(0.0, 255.0)).round() as u8)
    } else {
        None
    }
}

fn parse_alpha(token: &str) -> Option<u8> {
    if let Some(pct) = token.strip_suffix('%') {
        let v = pct.trim().parse::<f64>().ok()?;
        Some(((v / 100.0).clamp(0.0, 1.0) * 255.0).round() as u8)
    } else if token.contains('.') {
        let v = token.parse::<f64>().ok()?;
        Some((v.clamp(0.0, 1.0) * 255.0).round() as u8)
    } else {
        let v = token.parse::<i64>().ok()?;
        if v <= 1 {
            Some((v as u8) * 255)
        } else {
            Some(v.clamp(0, 255) as u8)
        }
    }
}

fn named_qt_color(name: &str) -> Option<Color32> {
    // Check Qt GlobalColor camelCase casing first where SVG/CSS differs (e.g. darkGray = 128).
    if name == "darkGray" || name == "darkGrey" {
        return Some(Color32::from_rgb(128, 128, 128));
    }
    if name == "lightGray" || name == "lightGrey" {
        return Some(Color32::from_rgb(192, 192, 192));
    }

    match name.to_ascii_lowercase().as_str() {
        "transparent" => Some(Color32::TRANSPARENT),
        "black" => Some(Color32::BLACK),
        "white" => Some(Color32::WHITE),
        "red" => Some(Color32::from_rgb(255, 0, 0)),
        "darkred" => Some(Color32::from_rgb(139, 0, 0)),
        "green" => Some(Color32::from_rgb(0, 128, 0)),
        "darkgreen" => Some(Color32::from_rgb(0, 100, 0)),
        "lime" => Some(Color32::from_rgb(0, 255, 0)),
        "blue" => Some(Color32::from_rgb(0, 0, 255)),
        "darkblue" => Some(Color32::from_rgb(0, 0, 139)),
        "cyan" | "aqua" => Some(Color32::from_rgb(0, 255, 255)),
        "darkcyan" => Some(Color32::from_rgb(0, 139, 139)),
        "magenta" | "fuchsia" => Some(Color32::from_rgb(255, 0, 255)),
        "darkmagenta" => Some(Color32::from_rgb(139, 0, 139)),
        "yellow" => Some(Color32::from_rgb(255, 255, 0)),
        "gray" | "grey" => Some(Color32::from_rgb(128, 128, 128)),
        "darkgray" | "darkgrey" => Some(Color32::from_rgb(169, 169, 169)),
        "lightgray" | "lightgrey" => Some(Color32::from_rgb(211, 211, 211)),
        "dimgray" | "dimgrey" => Some(Color32::from_rgb(105, 105, 105)),
        "silver" => Some(Color32::from_rgb(192, 192, 192)),
        "maroon" => Some(Color32::from_rgb(128, 0, 0)),
        "olive" => Some(Color32::from_rgb(128, 128, 0)),
        "teal" => Some(Color32::from_rgb(0, 128, 128)),
        "navy" => Some(Color32::from_rgb(0, 0, 128)),
        "purple" => Some(Color32::from_rgb(128, 0, 128)),
        "rebeccapurple" => Some(Color32::from_rgb(102, 51, 153)),
        "orange" => Some(Color32::from_rgb(255, 165, 0)),
        "darkorange" => Some(Color32::from_rgb(255, 140, 0)),
        "orangered" => Some(Color32::from_rgb(255, 69, 0)),
        "gold" => Some(Color32::from_rgb(255, 215, 0)),
        "pink" => Some(Color32::from_rgb(255, 192, 203)),
        "crimson" => Some(Color32::from_rgb(220, 20, 60)),
        "coral" => Some(Color32::from_rgb(255, 127, 80)),
        "tomato" => Some(Color32::from_rgb(255, 99, 71)),
        "salmon" => Some(Color32::from_rgb(250, 128, 114)),
        "brown" => Some(Color32::from_rgb(165, 42, 42)),
        "indigo" => Some(Color32::from_rgb(75, 0, 130)),
        "violet" => Some(Color32::from_rgb(238, 130, 238)),
        "plum" => Some(Color32::from_rgb(221, 160, 221)),
        "khaki" => Some(Color32::from_rgb(240, 230, 140)),
        "wheat" => Some(Color32::from_rgb(245, 222, 179)),
        "tan" => Some(Color32::from_rgb(210, 180, 140)),
        "sienna" => Some(Color32::from_rgb(160, 82, 45)),
        "chocolate" => Some(Color32::from_rgb(210, 105, 30)),
        "turquoise" => Some(Color32::from_rgb(64, 224, 208)),
        "whitesmoke" => Some(Color32::from_rgb(245, 245, 245)),
        "aliceblue" => Some(Color32::from_rgb(240, 248, 255)),
        "slategray" | "slategrey" => Some(Color32::from_rgb(112, 128, 144)),
        "darkslateblue" => Some(Color32::from_rgb(72, 61, 139)),
        "lightsteelblue" => Some(Color32::from_rgb(176, 196, 222)),
        _ => None,
    }
}

pub(in crate::ui) fn load_custom_themes(themes_dir: &Path, dark_base: &PaletteRoles) -> Vec<CustomThemeEntry> {
    let Ok(read_dir) = fs::read_dir(themes_dir) else {
        return Vec::new();
    };

    let mut entries = Vec::new();
    let mut items: Vec<PathBuf> = read_dir
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    items.sort();

    for path in items {
        if path.is_dir() {
            let manifest = path.join("theme.json");
            if manifest.is_file()
                && let Some(theme) = load_manifest_theme(&path, &manifest, dark_base)
            {
                entries.push(theme);
            }
        } else if path.is_file()
            && let Some(ext) = path.extension().and_then(|s| s.to_str())
            && (ext.eq_ignore_ascii_case("qss") || ext.eq_ignore_ascii_case("css"))
            && let Some(theme) = load_qss_theme(&path, dark_base)
        {
            entries.push(theme);
        }
    }

    entries.sort_by_key(|a| a.id.to_ascii_lowercase());
    entries
}

#[derive(Default)]
struct OverriddenRoles {
    window: bool,
    window_text: bool,
    base: bool,
    alternate_base: bool,
    tooltip_base: bool,
    tooltip_text: bool,
    text: bool,
    button: bool,
    button_text: bool,
    bright_text: bool,
    link: bool,
    highlight: bool,
    highlighted_text: bool,
    placeholder_text: bool,
}

fn load_manifest_theme(
    theme_dir: &Path,
    manifest_path: &Path,
    dark_base: &PaletteRoles,
) -> Option<CustomThemeEntry> {
    let id = theme_dir.file_name()?.to_str()?.to_owned();
    let raw = fs::read_to_string(manifest_path).ok()?;
    let root: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let obj = root.as_object()?;

    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| id.clone());
    let tooltip = obj
        .get("tooltip")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    let qss_rel = obj
        .get("qssFilePath")
        .and_then(|v| v.as_str())
        .unwrap_or("themeStyle.css");
    let widget_style = obj.get("widgets").and_then(|value| value.as_str()).unwrap_or("Fusion").to_ascii_lowercase();

    let mut active = dark_base.clone();
    let mut overridden = OverriddenRoles::default();
    let mut fade_color = Color32::from_rgb(49, 49, 49);
    let mut fade_amount = 0.5_f64;

    if let Some(colors) = obj.get("colors").and_then(|v| v.as_object()) {
        let set_role = |key: &str, target: &mut Color32, flag: &mut bool| {
            if let Some(color) = colors
                .get(key)
                .and_then(|v| v.as_str())
                .and_then(parse_qcolor)
            {
                *target = color;
                *flag = true;
            }
        };
        set_role("Window", &mut active.window, &mut overridden.window);
        set_role("WindowText", &mut active.window_text, &mut overridden.window_text);
        set_role("Base", &mut active.base, &mut overridden.base);
        set_role("AlternateBase", &mut active.alternate_base, &mut overridden.alternate_base);
        set_role("ToolTipBase", &mut active.tooltip_base, &mut overridden.tooltip_base);
        set_role("ToolTipText", &mut active.tooltip_text, &mut overridden.tooltip_text);
        set_role("Text", &mut active.text, &mut overridden.text);
        set_role("Button", &mut active.button, &mut overridden.button);
        set_role("ButtonText", &mut active.button_text, &mut overridden.button_text);
        set_role("BrightText", &mut active.bright_text, &mut overridden.bright_text);
        set_role("Link", &mut active.link, &mut overridden.link);
        set_role("Highlight", &mut active.highlight, &mut overridden.highlight);
        set_role("HighlightedText", &mut active.highlighted_text, &mut overridden.highlighted_text);
        set_role("PlaceholderText", &mut active.placeholder_text, &mut overridden.placeholder_text);

        if let Some(fc) = colors
            .get("fadeColor")
            .and_then(|v| v.as_str())
            .and_then(parse_qcolor)
        {
            fade_color = fc;
        }
        if let Some(amount) = colors.get("fadeAmount").and_then(|v| v.as_f64()) {
            fade_amount = amount.clamp(0.0, 1.0);
        }
    }

    let sheet = theme_dir.canonicalize().ok().and_then(|root| {
        let path = root.join(qss_rel).canonicalize().ok()?;
        if !path.starts_with(&root) || path.metadata().ok()?.len() > 4 * 1024 * 1024 { return None; }
        let source = fs::read_to_string(path).ok()?;
        Some(StyleSheet::parse(&source, &root).with_palette(
            &active,
            super::fade_inactive(&active, fade_amount, fade_color),
        ))
    }).unwrap_or_default();
    apply_qss_color_hints(&sheet, &mut active, &overridden);

    let log_colors = if let Some(log_obj) = obj.get("logColors").and_then(|v| v.as_object()) {
        let mut custom_logs = LogColors::default();
        let mut read_log = |level: LogLevel, fg: bool, key: &str| {
            if let Some(color) = log_obj
                .get(key)
                .and_then(|v| v.as_str())
                .and_then(parse_qcolor)
            {
                if fg {
                    custom_logs.set_foreground(level, Some(color));
                } else {
                    custom_logs.set_background(level, Some(color));
                }
            }
        };
        read_log(LogLevel::Message, false, "MessageHighlight");
        read_log(LogLevel::Launcher, false, "LauncherHighlight");
        read_log(LogLevel::Debug, false, "DebugHighlight");
        read_log(LogLevel::Warning, false, "WarningHighlight");
        read_log(LogLevel::Error, false, "ErrorHighlight");
        read_log(LogLevel::Fatal, false, "FatalHighlight");
        read_log(LogLevel::Message, true, "Message");
        read_log(LogLevel::Launcher, true, "Launcher");
        read_log(LogLevel::Debug, true, "Debug");
        read_log(LogLevel::Warning, true, "Warning");
        read_log(LogLevel::Error, true, "Error");
        read_log(LogLevel::Fatal, true, "Fatal");
        custom_logs
    } else {
        rainbow::default_log_colors(active.base, active.text)
    };

    let color_scheme = if rainbow::luma(active.window) < 0.5 {
        ThemeColorScheme::Dark
    } else {
        ThemeColorScheme::Light
    };

    Some(CustomThemeEntry {
        id,
        name,
        tooltip,
        active,
        fade_color,
        fade_amount,
        log_colors,
        color_scheme,
        widget_style,
        sheet,
    })
}

fn load_qss_theme(path: &Path, dark_base: &PaletteRoles) -> Option<CustomThemeEntry> {
    let id = path.file_name()?.to_str()?.to_owned();
    let name = path.file_stem()?.to_str()?.to_owned();
    if path.metadata().ok()?.len() > 4 * 1024 * 1024 { return None; }
    let qss_src = fs::read_to_string(path).ok()?;
    let sheet = StyleSheet::parse(&qss_src, path.parent()?).with_palette(
        dark_base,
        super::fade_inactive(dark_base, 0.5, dark_base.window),
    );

    let mut active = dark_base.clone();
    let overridden = OverriddenRoles::default();
    apply_qss_color_hints(&sheet, &mut active, &overridden);

    let fade_color = active.window;
    let fade_amount = 0.5;
    let log_colors = rainbow::default_log_colors(active.base, active.text);
    let color_scheme = if rainbow::luma(active.window) < 0.5 {
        ThemeColorScheme::Dark
    } else {
        ThemeColorScheme::Light
    };

    Some(CustomThemeEntry {
        id,
        name,
        tooltip: String::new(),
        active,
        fade_color,
        fade_amount,
        log_colors,
        color_scheme,
        widget_style: "fusion".to_owned(),
        sheet,
    })
}

pub(super) fn strip_css_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn apply_qss_color_hints(sheet: &StyleSheet, roles: &mut PaletteRoles, locked: &OverriddenRoles) {
    let lookup = |targets: &[&str], prop_keys: &[&str]| -> Option<Color32> {
        let props = sheet.properties(targets, None, None, WidgetState::default());
        prop_keys.iter().find_map(|key| props.get(*key).and_then(|raw| parse_qcolor(raw)))
    };

    if !locked.window
        && let Some(c) = lookup(&["QWidget", "QMainWindow", "QDialog", "*"], &["background-color", "background"])
    {
        roles.window = c;
    }
    if !locked.text
        && let Some(c) = lookup(&["QWidget", "QMainWindow", "QAbstractItemView", "QLineEdit", "*"], &["color"])
    {
        roles.text = c;
        if !locked.window_text {
            roles.window_text = c;
        }
    }
    if !locked.window_text
        && let Some(c) = lookup(&["QWidget", "QMainWindow", "QLabel", "*"], &["color"])
    {
        roles.window_text = c;
    }
    if !locked.base
        && let Some(c) = lookup(
            &["QAbstractItemView", "QTreeView", "QListView", "QTableView", "QLineEdit", "QTextEdit", "QPlainTextEdit"],
            &["background-color", "background"],
        )
    {
        roles.base = c;
    }
    if !locked.alternate_base
        && let Some(c) = lookup(
            &["QAbstractItemView", "QTreeView", "QListView", "QTableView"],
            &["alternate-background-color"],
        )
    {
        roles.alternate_base = c;
    }
    if !locked.button
        && let Some(c) = lookup(&["QPushButton", "QToolButton"], &["background-color", "background"])
    {
        roles.button = c;
    }
    if !locked.button_text
        && let Some(c) = lookup(&["QPushButton", "QToolButton"], &["color"])
    {
        roles.button_text = c;
    }
    if !locked.tooltip_base
        && let Some(c) = lookup(&["QToolTip"], &["background-color", "background"])
    {
        roles.tooltip_base = c;
    }
    if !locked.tooltip_text
        && let Some(c) = lookup(&["QToolTip"], &["color"])
    {
        roles.tooltip_text = c;
    }
    if !locked.highlight
        && let Some(c) = lookup(
            &["QAbstractItemView", "QTreeView", "QListView", "QTableView", "QWidget", "*"],
            &["selection-background-color"],
        )
    {
        roles.highlight = c;
    }
    if !locked.highlighted_text
        && let Some(c) = lookup(
            &["QAbstractItemView", "QTreeView", "QListView", "QTableView", "QWidget", "*"],
            &["selection-color"],
        )
    {
        roles.highlighted_text = c;
    }
    if !locked.placeholder_text
        && let Some(c) = lookup(&["QLineEdit", "QTextEdit", "QPlainTextEdit"], &["placeholder-text-color"])
    {
        roles.placeholder_text = c;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft::LogLevel;
    use crate::ui::theme::{ResolvedTheme, ThemeRegistry};

    #[test]
    fn parses_hex_rgb_rgba_and_qt_named_colors() {
        assert_eq!(parse_qcolor("#313131"), Some(Color32::from_rgb(49, 49, 49)));
        assert_eq!(parse_qcolor("#fff"), Some(Color32::WHITE));
        assert_eq!(
            parse_qcolor("#80ff0000"),
            Some(Color32::from_rgba_unmultiplied(255, 0, 0, 128))
        );
        assert_eq!(parse_qcolor("darkGray"), Some(Color32::from_rgb(128, 128, 128)));
        assert_eq!(parse_qcolor("purple"), Some(Color32::from_rgb(128, 0, 128)));
        assert_eq!(parse_qcolor("rgb(150, 219, 89)"), Some(Color32::from_rgb(150, 219, 89)));
        assert_eq!(
            parse_qcolor("rgba(47, 163, 198, 0.5)"),
            Some(Color32::from_rgba_unmultiplied(47, 163, 198, 128))
        );
    }

    #[test]
    fn loads_custom_theme_json_with_dark_inheritance_and_custom_log_colors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let theme_dir = dir.path().join("catppuccin");
        std::fs::create_dir_all(&theme_dir).expect("create theme dir");
        std::fs::write(
            theme_dir.join("theme.json"),
            r##"{
                "name": "Catppuccin Mocha",
                "widgets": "Fusion",
                "colors": {
                    "Window": "#1e1e2e",
                    "Base": "#181825",
                    "Text": "#cdd6f4",
                    "Highlight": "#cba6f7",
                    "fadeColor": "#1e1e2e",
                    "fadeAmount": 0.5
                },
                "logColors": {
                    "Warning": "#f9e2af",
                    "ErrorHighlight": "#45121b",
                    "Error": "#f38ba8"
                }
            }"##,
        )
        .expect("write theme.json");

        let dark = ResolvedTheme::dark();
        let entries = load_custom_themes(dir.path(), &dark.active);
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.id, "catppuccin");
        assert_eq!(entry.name, "Catppuccin Mocha");
        assert_eq!(entry.active.window, Color32::from_rgb(30, 30, 46));
        assert_eq!(entry.active.base, Color32::from_rgb(24, 24, 37));
        assert_eq!(entry.active.highlight, Color32::from_rgb(203, 166, 247));
        assert_eq!(entry.active.window_text, Color32::WHITE);
        assert_eq!(
            entry.log_colors.foreground(LogLevel::Warning),
            Some(Color32::from_rgb(249, 226, 175))
        );
        assert_eq!(
            entry.log_colors.background(LogLevel::Error),
            Some(Color32::from_rgb(69, 18, 27))
        );
        assert_eq!(entry.log_colors.foreground(LogLevel::Launcher), None);
    }

    #[test]
    fn loads_standalone_qss_theme_and_extracts_base_colors() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("nord.qss"),
            r#"
                QWidget {
                    background-color: #2e3440;
                    color: #eceff4;
                }
                QAbstractItemView {
                    background-color: #242933;
                    selection-background-color: #88c0d0;
                    selection-color: #2e3440;
                }
            "#,
        )
        .expect("write qss");

        let dark = ResolvedTheme::dark();
        let entries = load_custom_themes(dir.path(), &dark.active);
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.id, "nord.qss");
        assert_eq!(entry.name, "nord");
        assert_eq!(entry.active.window, Color32::from_rgb(46, 52, 64));
        assert_eq!(entry.active.text, Color32::from_rgb(236, 239, 244));
        assert_eq!(entry.active.base, Color32::from_rgb(36, 41, 51));
        assert_eq!(entry.active.highlight, Color32::from_rgb(136, 192, 208));
        assert_eq!(entry.active.highlighted_text, Color32::from_rgb(46, 52, 64));
    }

    #[test]
    fn registry_orders_builtins_then_custom_themes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let custom_dir = dir.path().join("custom_one");
        std::fs::create_dir_all(&custom_dir).expect("mkdir");
        std::fs::write(
            custom_dir.join("theme.json"),
            r#"{"name": "Custom One", "widgets": "Fusion"}"#,
        )
        .expect("write");

        let mut registry = ThemeRegistry::default();
        registry.reload(Some(dir.path()));
        let ids: Vec<&str> = registry.descriptors().iter().map(|d| d.id.as_str()).collect();
        let builtins = ThemeRegistry::builtin_descriptors();
        let mut expected: Vec<_> = builtins.iter().map(|descriptor| descriptor.id.as_str()).collect();
        expected.push("custom_one");
        assert_eq!(ids, expected);
    }

    #[test]
    fn custom_widget_styles_drive_visuals_layout_and_disabled_palette() -> anyhow::Result<()> {
        use eframe::egui;
        let root = tempfile::tempdir()?;
        let directory = root.path().join("stateful");
        fs::create_dir(&directory)?;
        fs::write(directory.join("theme.json"), r#"{"name":"Stateful","widgets":"Windows","qssFilePath":"style.qss"}"#)?;
        fs::write(directory.join("style.qss"), r#"
            QMainWindow { background-color: #202830; border: 2px solid #808080; border-radius: 10px; }
            QPushButton { background-color: #334455; color: #ddeeff; border: 2px solid #556677; border-radius: 7px; min-height: 32px; padding: 4px 8px; }
            QPushButton:hover { background-color: #44aa66; }
            QPushButton:pressed { background-color: #aa4422; }
            QPushButton:disabled { color: #777788; background-color: #222233; }
            QHeaderView::section { background-color: #455566; }
            QGroupBox { background-color: #123456; border: 2px solid #556677; padding: 8px; }
            QGroupBox::title { color: #abcdef; }
            QTabBar::tab:selected { background-color: #456789; min-width: 90px; }
            QTabBar::tab:top:last:previous-selected { background-color: #405060; }
            QTabBar::tab:first:next-selected { background-color: #606060; }
            QTabBar::tab:only-one { background-color: #616161; }
            QProgressBar { background-color: #112233; border: 2px solid #778899; min-height: 30px; }
            QProgressBar::chunk { background-color: #669944; }
            QToolButton[popupMode="1"]::menu-button {
                width: 17px;
                border: 2px solid #334455;
                border-top-right-radius: 7px;
                background-color: #875643;
            }
        "#)?;
        let mut registry = ThemeRegistry::default();
        registry.reload(Some(root.path()));
        let theme = registry.resolve("stateful", true);
        assert_eq!(theme.widget_style, "windows");
        assert!(!theme.uses_windows11_controls());
        assert_eq!(theme.disabled.button_text, parse_qcolor("#777788").unwrap());
        assert_eq!(theme.table_header_fill(), parse_qcolor("#455566").unwrap());
        let mut style = egui::Style::default();
        theme.apply_to_egui_visuals(&mut style.visuals);
        crate::ui::Launcher::apply_layout_style(&theme, &mut style);
        assert_eq!(style.visuals.window_fill, parse_qcolor("#202830").unwrap());
        assert_eq!(style.visuals.widgets.inactive.bg_fill, parse_qcolor("#334455").unwrap());
        assert_eq!(style.visuals.widgets.hovered.bg_fill, parse_qcolor("#44aa66").unwrap());
        assert_eq!(style.visuals.widgets.active.bg_fill, parse_qcolor("#aa4422").unwrap());
        assert_eq!(style.visuals.widgets.inactive.bg_stroke.width, 2.0);
        assert_eq!(style.visuals.widgets.inactive.corner_radius, egui::CornerRadius::same(7));
        assert_eq!(style.spacing.button_padding, egui::vec2(8.0,4.0));
        assert!(style.spacing.interact_size.y >= 32.0);
        let context = egui::Context::default();
        context.enable_accesskit();
        context.set_style(style.clone());
        theme.store_in_ctx(&context);
        let mut selected = 0;
        let output = context.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.push_id("second", |ui| {
                    crate::ui::widgets::settings_tab_bar(ui, &mut selected, &[(0, "General"), (1, "Java")], 300.0);
                });
                selected = 1;
                ui.push_id("last", |ui| {
                    crate::ui::widgets::settings_tab_bar(ui, &mut selected, &[(0, "General"), (1, "Java")], 300.0);
                });
                ui.push_id("only", |ui| {
                    crate::ui::widgets::settings_tab_bar(ui, &mut selected, &[(1, "Java")], 300.0);
                });
                crate::ui::widgets::menu_split_button(
                    ui, "launch-mode", "Launch", egui::vec2(100.0, 30.0), true, false, |_| {},
                );
                crate::ui::widgets::settings_group_box(ui, "Memory", |ui| {
                    let progress = crate::ui::widgets::prism_progress_bar(ui, ctx, Some((1, 4)), 20.0, 12.0, false);
                    assert!(progress.rect.height() >= 30.0);
                });
            });
        });
        for color in ["#123456", "#456789", "#405060", "#606060", "#616161", "#112233", "#669944"] {
            assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(rect) if rect.fill == parse_qcolor(color).unwrap())), "Missing widget background {color}");
        }
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Rect(rect) if rect.fill == parse_qcolor("#875643").unwrap()
                && rect.corner_radius.ne == 7 && (rect.rect.width() - 21.0).abs() < 0.01
        )), "Missing the styled launch split-button menu segment");
        let tree = output.platform_output.accesskit_update.expect("AccessKit tree");
        assert!(tree.nodes.iter().any(|(_, node)| node.role() == egui::accesskit::Role::ProgressIndicator
            && node.numeric_value() == Some(25.0) && node.max_numeric_value() == Some(100.0)));
        let dark = ResolvedTheme::dark();
        dark.apply_to_egui_visuals(&mut style.visuals);
        crate::ui::Launcher::apply_layout_style(&dark, &mut style);
        assert_ne!(style.spacing.button_padding, egui::vec2(8.0,4.0));
        Ok(())
    }

    #[test]
    fn themed_checkbox_uses_indicator_geometry_and_local_resource() -> anyhow::Result<()> {
        use eframe::egui;
        let root = tempfile::tempdir()?;
        let directory = root.path().join("checks");
        fs::create_dir_all(directory.join("resources"))?;
        fs::write(directory.join("theme.json"), r#"{"name":"Checks","widgets":"Fusion"}"#)?;
        fs::write(directory.join("themeStyle.css"),
            "QCheckBox::indicator { width: 24px; height: 22px; border: 1px solid #ff00ff; } QCheckBox::indicator:checked { background-color: #22aa44; image: url(theme:/check.svg); }")?;
        let asset = directory.join("resources/check.svg");
        fs::write(&asset, br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><path stroke="#ffffff" d="M 2 10 L 7 15 L 18 3"/></svg>"##)?;
        let mut registry = ThemeRegistry::default();
        registry.reload(Some(root.path()));
        let theme = registry.resolve("checks", true);
        let context = egui::Context::default();
        theme.store_in_ctx(&context);
        let texture = crate::ui::theme::stylesheet::image_texture(&context, &asset.canonicalize()?).unwrap();
        let mut checked = true;
        let output = context.run(egui::RawInput::default(), |context| {
            egui::CentralPanel::default().show(context, |ui| {
                let response = crate::ui::widgets::prism_checkbox(ui, &mut checked, "Example");
                assert!(response.rect.height() >= 22.0);
            });
        });
        assert!(output.shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Mesh(mesh) => mesh.texture_id == texture.id(),
            _ => false,
        }));
        Ok(())
    }
}
