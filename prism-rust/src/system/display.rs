use std::sync::OnceLock;

#[cfg(windows)]
pub(crate) fn elevation_shield_pixels() -> Option<Vec<u8>> {
    use windows::Win32::{
        Foundation::HANDLE,
        Graphics::Gdi::{BI_RGB, BITMAPINFO, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
            DeleteDC, DeleteObject, HBRUSH, HDC, SelectObject},
        UI::{
            Shell::{SHGSI_ICON, SHGSI_SMALLICON, SHGetStockIconInfo, SHSTOCKICONINFO, SIID_SHIELD},
            WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx},
        },
    };

    const SIDE: i32 = 16;
    let mut icon = SHSTOCKICONINFO { cbSize: std::mem::size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
    // The stock icon and its temporary drawing surfaces are owned by this call.
    unsafe {
        SHGetStockIconInfo(SIID_SHIELD, SHGSI_ICON | SHGSI_SMALLICON, &mut icon).ok()?;
        let dc = CreateCompatibleDC(HDC::default());
        let pixels = if dc.is_invalid() {
            None
        } else {
            let mut info = BITMAPINFO::default();
            info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
            info.bmiHeader.biWidth = SIDE;
            info.bmiHeader.biHeight = -SIDE;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB.0;
            let mut bytes = std::ptr::null_mut();
            let result = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bytes, HANDLE::default(), 0)
                .ok().and_then(|bitmap| {
                    let previous = SelectObject(dc, bitmap);
                    let pixels = if previous.is_invalid() || bytes.is_null() {
                        None
                    } else {
                        const LEN: usize = SIDE as usize * SIDE as usize * 4;
                        std::ptr::write_bytes(bytes.cast::<u8>(), 0, LEN);
                        DrawIconEx(dc, 0, 0, icon.hIcon, SIDE, SIDE, 0, HBRUSH::default(), DI_NORMAL)
                            .ok().map(|_| {
                                let mut rgba = std::slice::from_raw_parts(bytes.cast::<u8>(), LEN).to_vec();
                                for pixel in rgba.chunks_exact_mut(4) { pixel.swap(0, 2); }
                                rgba
                            })
                    };
                    if !previous.is_invalid() { let _ = SelectObject(dc, previous); }
                    let _ = DeleteObject(bitmap);
                    pixels
                });
            let _ = DeleteDC(dc);
            result
        };
        let _ = DestroyIcon(icon.hIcon);
        pixels
    }
}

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

#[cfg(windows)]
pub(crate) fn window_position_visible([x, y]: [f32; 2]) -> bool {
    use windows::Win32::{Foundation::RECT, Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect}, UI::HiDpi::GetDpiForSystem};
    // SAFETY: Both Win32 calls are read-only. The monitor query receives a valid RECT.
    let scale = unsafe { GetDpiForSystem() }.max(96) as f32 / 96.0;
    let position = RECT {
        left: (x * scale) as i32,
        top: (y * scale) as i32,
        right: ((x + 64.0) * scale) as i32,
        bottom: ((y + 24.0) * scale) as i32,
    };
    !unsafe { MonitorFromRect(&position, MONITOR_DEFAULTTONULL) }.is_invalid()
}

#[cfg(not(windows))]
pub(crate) fn window_position_visible(_position: [f32; 2]) -> bool {
    true
}

#[cfg(windows)]
pub(crate) fn maximized_game_content_size() -> Option<(u32, u32)> {
    use windows::Win32::{
        Foundation::RECT,
        UI::{
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem},
            WindowsAndMessaging::{SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
                SystemParametersInfoW, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW},
        },
    };
    let mut area = RECT::default();
    let mut frame = RECT::default();
    // SAFETY: Each API fills a writable RECT. Both are owned by this invocation.
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&mut area as *mut RECT).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).ok()?;
        let dpi = GetDpiForSystem();
        if dpi == 0 {
            return None;
        }
        AdjustWindowRectExForDpi(&mut frame, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0), dpi).ok()?;
    }
    // The work area and frame are already in physical pixels. Minecraft's Windows
    // window backends use that same unit for their requested content size.
    game_content_pixels((area.right - area.left, area.bottom - area.top),
        (frame.right - frame.left, frame.bottom - frame.top))
}

#[cfg(windows)]
fn game_content_pixels(work_area: (i32, i32), frame: (i32, i32)) -> Option<(u32, u32)> {
    let size = |available: i32, margin: i32| {
        let value = u32::try_from(available.checked_sub(margin)?).ok()?;
        (value != 0).then_some(value.min(MAX_WINDOW_DIMENSION))
    };
    Some((size(work_area.0, frame.0)?, size(work_area.1, frame.1)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_returns_the_native_elevation_shield() {
        let pixels = elevation_shield_pixels().expect("Windows stock elevation shield");
        assert_eq!(pixels.len(), 16 * 16 * 4);
        assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] > 0 && pixel[0] != pixel[2]));
    }

    #[cfg(windows)]
    #[test]
    fn maximized_game_size_keeps_physical_pixels_at_high_dpi() {
        assert_eq!(game_content_pixels((2560, 1528), (22, 57)), Some((2538, 1471)));
        assert_eq!(game_content_pixels((1920, 1040), (16, 39)), Some((1904, 1001)));
        assert_eq!(game_content_pixels((12, 40), (12, 42)), None);
    }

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
