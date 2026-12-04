use std::sync::OnceLock;

pub(crate) const FALLBACK_WINDOW_WIDTH: u32 = 854;
pub(crate) const FALLBACK_WINDOW_HEIGHT: u32 = 480;
pub(crate) const MIN_VALID_MONITOR_WIDTH: u32 = 320;
pub(crate) const MIN_VALID_MONITOR_HEIGHT: u32 = 200;
pub(crate) const MAX_WINDOW_DIMENSION: u32 = 16_384;

fn calculate_dimension(monitor_dim: u32) -> u32 {
    let half = monitor_dim / 2;
    let quarter = half / 2;
    half.saturating_add(quarter).clamp(1, MAX_WINDOW_DIMENSION)
}

fn is_valid_monitor_resolution(width: u32, height: u32) -> bool {
    width >= MIN_VALID_MONITOR_WIDTH && height >= MIN_VALID_MONITOR_HEIGHT
}

/// Calculates the default Minecraft window `(width, height)` from a monitor's physical
/// resolution (`w1 = dim / 2`, `w2 = w1 / 2`, `w3 = w1 + w2`), returning whether a real
/// monitor resolution was resolved (`true`) or fallback `(854, 480)` was used (`false`).
pub(crate) fn default_window_size_for_display(display: Option<(u32, u32)>) -> ((u32, u32), bool) {
    match display {
        Some((width, height)) if is_valid_monitor_resolution(width, height) => {
            ((calculate_dimension(width), calculate_dimension(height)), true)
        }
        _ => ((FALLBACK_WINDOW_WIDTH, FALLBACK_WINDOW_HEIGHT), false),
    }
}

#[cfg(target_os = "windows")]
fn query_primary_display_resolution() -> Option<(u32, u32)> {
    use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    use windows::core::PCWSTR;

    let mut mode = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    // EnumDisplaySettingsW returns physical device mode dimensions independent of DPI scaling.
    let ok = unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut mode) }
        .as_bool();
    if ok && is_valid_monitor_resolution(mode.dmPelsWidth, mode.dmPelsHeight) {
        Some((mode.dmPelsWidth, mode.dmPelsHeight))
    } else {
        None
    }
}

#[cfg(not(target_os = "windows"))]
fn query_primary_display_resolution() -> Option<(u32, u32)> {
    None
}

pub(crate) fn primary_display_resolution() -> Option<(u32, u32)> {
    static RESOLUTION: OnceLock<Option<(u32, u32)>> = OnceLock::new();
    *RESOLUTION.get_or_init(query_primary_display_resolution)
}

pub(crate) fn default_window_size() -> (u32, u32) {
    default_window_size_for_display(primary_display_resolution()).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculates_exact_window_size_for_2560x1600() {
        assert_eq!(default_window_size_for_display(Some((2560, 1600))), ((1920, 1200), true));
    }

    #[test]
    fn calculates_window_size_for_common_and_odd_resolutions() {
        assert_eq!(default_window_size_for_display(Some((1920, 1080))), ((1440, 810), true));
        assert_eq!(default_window_size_for_display(Some((3840, 2160))), ((2880, 1620), true));
        // Odd integer division check: 1366/2 = 683, 683/2 = 341, 683 + 341 = 1024
        assert_eq!(default_window_size_for_display(Some((1366, 768))), ((1024, 576), true));
    }

    #[test]
    fn falls_back_for_missing_or_implausible_displays() {
        assert_eq!(default_window_size_for_display(None), ((854, 480), false));
        assert_eq!(default_window_size_for_display(Some((0, 0))), ((854, 480), false));
        assert_eq!(default_window_size_for_display(Some((319, 480))), ((854, 480), false));
        assert_eq!(default_window_size_for_display(Some((640, 199))), ((854, 480), false));
    }

    #[test]
    fn clamps_extreme_resolutions_to_max_bound() {
        assert_eq!(
            default_window_size_for_display(Some((32_768, 32_768))),
            ((MAX_WINDOW_DIMENSION, MAX_WINDOW_DIMENSION), true)
        );
    }

    #[test]
    fn host_default_window_size_is_within_valid_bounds() {
        let (width, height) = default_window_size();
        assert!((1..=MAX_WINDOW_DIMENSION).contains(&width));
        assert!((1..=MAX_WINDOW_DIMENSION).contains(&height));
    }
}
