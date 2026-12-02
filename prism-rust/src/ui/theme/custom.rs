use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::Color32;

use crate::minecraft::LogLevel;

use super::{LogColors, PaletteRoles, ThemeColorScheme, fade_inactive, rainbow};

#[derive(Clone, Debug)]
pub(in crate::ui) struct CustomThemeEntry {
    pub(in crate::ui) id: String,
    pub(in crate::ui) name: String,
    pub(in crate::ui) qt_style: String,
    pub(in crate::ui) tooltip: String,
    pub(in crate::ui) active: PaletteRoles,
    pub(in crate::ui) fade_color: Color32,
    pub(in crate::ui) fade_amount: f64,
    pub(in crate::ui) log_colors: LogColors,
    pub(in crate::ui) color_scheme: ThemeColorScheme,
    pub(in crate::ui) resource_paths: Vec<PathBuf>,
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
    let qt_style = obj
        .get("widgets")
        .and_then(|v| v.as_str())
        .unwrap_or("Fusion")
        .to_owned();
    let tooltip = obj
        .get("tooltip")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    let qss_rel = obj
        .get("qssFilePath")
        .and_then(|v| v.as_str())
        .unwrap_or("themeStyle.css");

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

    let qss_path = theme_dir.join(qss_rel);
    if qss_path.is_file()
        && let Ok(qss_src) = fs::read_to_string(&qss_path)
    {
        apply_qss_color_hints(&qss_src, &mut active, &overridden);
    }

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

    let mut resource_paths = Vec::new();
    let res_dir = theme_dir.join("resources");
    if res_dir.is_dir() {
        resource_paths.push(res_dir);
    }

    let color_scheme = if rainbow::luma(active.window) < 0.5 {
        ThemeColorScheme::Dark
    } else {
        ThemeColorScheme::Light
    };

    // Ensure fade_inactive validates disabled roles consistently when constructing ResolvedTheme
    let _ = fade_inactive(&active, fade_amount, fade_color);

    Some(CustomThemeEntry {
        id,
        name,
        qt_style,
        tooltip,
        active,
        fade_color,
        fade_amount,
        log_colors,
        color_scheme,
        resource_paths,
    })
}

fn load_qss_theme(path: &Path, dark_base: &PaletteRoles) -> Option<CustomThemeEntry> {
    let id = path.file_name()?.to_str()?.to_owned();
    let name = path.file_stem()?.to_str()?.to_owned();
    let qss_src = fs::read_to_string(path).ok()?;

    let mut active = dark_base.clone();
    let overridden = OverriddenRoles::default();
    apply_qss_color_hints(&qss_src, &mut active, &overridden);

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
        qt_style: "Fusion".to_owned(),
        tooltip: String::new(),
        active,
        fade_color,
        fade_amount,
        log_colors,
        color_scheme,
        resource_paths: Vec::new(),
    })
}

fn strip_css_comments(src: &str) -> String {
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

fn apply_qss_color_hints(src: &str, roles: &mut PaletteRoles, locked: &OverriddenRoles) {
    let clean = strip_css_comments(src);
    let mut rules: Vec<(String, HashMap<String, String>)> = Vec::new();
    let mut rest = clean.as_str();

    while let Some(open) = rest.find('{') {
        let selector = rest[..open].trim().to_owned();
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            break;
        };
        let body = &after_open[..close];
        let mut props = HashMap::new();
        for decl in body.split(';') {
            if let Some((prop, val)) = decl.split_once(':') {
                let prop = prop.trim().to_ascii_lowercase();
                let val = val.trim().to_owned();
                if !prop.is_empty() && !val.is_empty() {
                    props.insert(prop, val);
                }
            }
        }
        if !selector.is_empty() && !props.is_empty() {
            rules.push((selector, props));
        }
        rest = &after_open[close + 1..];
    }

    let lookup = |targets: &[&str], prop_keys: &[&str]| -> Option<Color32> {
        let mut found = None;
        for (selector, props) in &rules {
            let matches = selector
                .split(',')
                .map(str::trim)
                .any(|part| {
                    let head = part.split([':', '#', '.', ' ', '>']).next().unwrap_or(part).trim();
                    !part.contains(":disabled")
                        && !part.contains(":pressed")
                        && !part.contains(":hover")
                        && targets.iter().any(|t| head.eq_ignore_ascii_case(t))
                });
            if matches {
                for key in prop_keys {
                    if let Some(raw) = props.get(*key)
                        && let Some(c) = parse_qcolor(raw)
                    {
                        found = Some(c);
                    }
                }
            }
        }
        found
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
        std::fs::create_dir_all(theme_dir.join("resources")).expect("create theme dir");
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
        assert_eq!(entry.qt_style, "Fusion");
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
        assert_eq!(entry.resource_paths, vec![theme_dir.join("resources")]);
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
        assert_eq!(
            ids,
            vec![
                "system",
                "dark",
                "bright",
                "windows11",
                "windowsvista",
                "windows",
                "fusion",
                "custom_one",
            ]
        );
    }
}
