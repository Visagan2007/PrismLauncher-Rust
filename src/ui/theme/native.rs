#[cfg(any(windows, target_os = "linux"))]
use super::*;

#[cfg(windows)]
pub(super) fn windows_11() -> bool {
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
    static VERSION: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *VERSION.get_or_init(|| {
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn RtlGetVersion(version: *mut OSVERSIONINFOW) -> i32;
        }
        let mut version = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        unsafe { RtlGetVersion(&mut version) == 0 && version.dwBuildNumber >= 22000 }
    })
}

#[cfg(not(windows))]
pub(super) fn windows_11() -> bool {
    false
}

#[cfg(windows)]
pub(super) fn windows_system(os_dark: bool) -> ResolvedTheme {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{
            SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
        },
    };
    let mut theme = if windows_11() {
        ResolvedTheme::windows11(os_dark)
    } else if os_dark {
        ResolvedTheme::fusion(true)
    } else {
        ResolvedTheme::windows_vista()
    };
    // The Win32 system palette is authoritative for classic and high-contrast
    // surfaces. The modern dark palette follows the native light/dark setting.
    let color = |index: SYS_COLOR_INDEX| {
        let rgb = unsafe { GetSysColor(index) };
        Color32::from_rgb(rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8)
    };
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let high_contrast = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some((&mut contrast as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && contrast.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0
    };
    if high_contrast || !windows_11() && !os_dark {
        theme.active.window = color(COLOR_BTNFACE);
        theme.active.window_text = color(COLOR_BTNTEXT);
        theme.active.base = color(COLOR_WINDOW);
        theme.active.text = color(COLOR_WINDOWTEXT);
        theme.active.button = color(COLOR_BTNFACE);
        theme.active.button_text = color(COLOR_BTNTEXT);
        theme.active.highlight = color(COLOR_HIGHLIGHT);
        theme.active.highlighted_text = color(COLOR_HIGHLIGHTTEXT);
        theme.active.tooltip_base = color(COLOR_INFOBK);
        theme.active.tooltip_text = color(COLOR_INFOTEXT);
        theme.active.alternate_base = if high_contrast {
            theme.active.base
        } else {
            rainbow::mix(theme.active.base, theme.active.window, 0.35)
        };
        theme.active.link = color(COLOR_HOTLIGHT);
        theme.color_scheme = if rainbow::luma(theme.active.window) < 0.5 {
            ThemeColorScheme::Dark
        } else {
            ThemeColorScheme::Light
        };
        theme.disabled = fade_inactive(&theme.active, 0.5, theme.active.window);
        theme.disabled.text = color(COLOR_GRAYTEXT);
        theme.disabled.button_text = theme.disabled.text;
        theme.disabled.window_text = theme.disabled.text;
        theme.log_colors = rainbow::default_log_colors(theme.active.base, theme.active.text);
    }
    theme
}

#[cfg(target_os = "linux")]
pub(super) fn kde_desktop() -> bool {
    ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .any(|desktop| {
            desktop.to_ascii_lowercase().contains("kde")
                || desktop.to_ascii_lowercase().contains("plasma")
        })
}

#[cfg(target_os = "linux")]
pub(super) fn kde_colors() -> Option<PaletteRoles> {
    let directory = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".config"))
        })?;
    let source = std::fs::read_to_string(directory.join("kdeglobals")).ok()?;
    parse_kde_colors(&source)
}

#[cfg(any(target_os = "linux", test))]
fn parse_kde_colors(source: &str) -> Option<super::PaletteRoles> {
    use eframe::egui::Color32;
    use std::collections::HashMap;
    let mut values = HashMap::new();
    let mut group = "";
    for line in source.lines().map(str::trim) {
        if let Some(section) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            group = section;
        } else if let Some((key, value)) = line.split_once('=') {
            if !group.starts_with("Colors:") {
                continue;
            }
            let channels: Vec<_> = value
                .split(',')
                .map(|part| part.trim().parse::<u8>())
                .collect::<Result<_, _>>()
                .ok()
                .unwrap_or_default();
            if let [r, g, b] = channels.as_slice() {
                values.insert((group, key.trim()), Color32::from_rgb(*r, *g, *b));
            }
        }
    }
    let color = |group: &str, key: &str| values.get(&(group, key)).copied();
    let window = color("Colors:Window", "BackgroundNormal")?;
    let dark = super::rainbow::luma(window) < 0.5;
    let mut palette = super::ResolvedTheme::fusion(dark).active;
    palette.window = window;
    for (field, section, key) in [
        (
            &mut palette.window_text,
            "Colors:Window",
            "ForegroundNormal",
        ),
        (&mut palette.base, "Colors:View", "BackgroundNormal"),
        (
            &mut palette.alternate_base,
            "Colors:View",
            "BackgroundAlternate",
        ),
        (&mut palette.text, "Colors:View", "ForegroundNormal"),
        (&mut palette.button, "Colors:Button", "BackgroundNormal"),
        (
            &mut palette.button_text,
            "Colors:Button",
            "ForegroundNormal",
        ),
        (
            &mut palette.tooltip_base,
            "Colors:Tooltip",
            "BackgroundNormal",
        ),
        (
            &mut palette.tooltip_text,
            "Colors:Tooltip",
            "ForegroundNormal",
        ),
        (
            &mut palette.highlight,
            "Colors:Selection",
            "BackgroundNormal",
        ),
        (
            &mut palette.highlighted_text,
            "Colors:Selection",
            "ForegroundNormal",
        ),
        (&mut palette.link, "Colors:View", "ForegroundLink"),
        (
            &mut palette.bright_text,
            "Colors:View",
            "ForegroundNegative",
        ),
        (
            &mut palette.placeholder_text,
            "Colors:View",
            "ForegroundInactive",
        ),
    ] {
        if let Some(value) = color(section, key) {
            *field = value;
        }
    }
    Some(palette)
}

#[cfg(test)]
mod tests {
    use super::parse_kde_colors;
    use eframe::egui::Color32;

    #[test]
    fn reads_kde_palette_groups_without_mixing_roles() {
        let palette = parse_kde_colors("[Colors:Window]\nBackgroundNormal=31,32,33\nForegroundNormal=240,241,242\n[Colors:View]\nBackgroundNormal=21,22,23\nBackgroundAlternate=26,27,28\n[Colors:Selection]\nBackgroundNormal=80,166,210\nForegroundNormal=0,0,0\n").unwrap();
        assert_eq!(palette.window, Color32::from_rgb(31, 32, 33));
        assert_eq!(palette.base, Color32::from_rgb(21, 22, 23));
        assert_eq!(palette.highlight, Color32::from_rgb(80, 166, 210));
    }
}
#[cfg(target_os = "macos")]
pub(in crate::ui) fn sync_titlebars(color: eframe::egui::Color32) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSColor, NSWindowStyleMask};

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    let [red, green, blue, alpha] = color.to_srgba_unmultiplied().map(|channel| f64::from(channel) / 255.0);
    let color = NSColor::colorWithRed_green_blue_alpha(red, green, blue, alpha);
    for window in app.windows().to_vec() {
        if !window.styleMask().contains(NSWindowStyleMask::Titled) {
            continue;
        }
        if !window.titlebarAppearsTransparent() {
            window.setTitlebarAppearsTransparent(true);
        }
        if window.backgroundColor() != color {
            window.setBackgroundColor(Some(&color));
        }
    }
}

