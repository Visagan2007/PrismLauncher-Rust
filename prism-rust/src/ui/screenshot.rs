use std::{
    fs::{self, File},
    io::{Cursor, Read},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use eframe::egui;
use image::{DynamicImage, ImageDecoder, Limits, codecs::png::PngDecoder};

const MAX_SCREENSHOT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DIMENSION: u32 = 8192;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;

pub(super) fn is_png(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
}

pub(super) fn readable(path: &Path) -> bool {
    path.is_file() && File::open(path).is_ok()
}

pub(super) fn writable(path: &Path) -> bool {
    path.is_file() && fs::OpenOptions::new().write(true).open(path).is_ok()
}

pub(super) fn copy_image(ctx: &egui::Context, path: &Path) -> Result<()> {
    ctx.copy_image(decode_image(path)?);
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn copy_files(
    clipboard: &mut Option<arboard::Clipboard>,
    paths: &[PathBuf],
) -> Result<()> {
    let clipboard = match clipboard {
        Some(clipboard) => clipboard,
        None => clipboard.insert(arboard::Clipboard::new().context("Open the native clipboard")?),
    };
    clipboard
        .set()
        .file_list(paths)
        .context("Write files to the native clipboard")
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(super) fn copy_files(ctx: &egui::Context, paths: &[PathBuf]) -> Result<()> {
    let uris = paths.iter().map(|path| {
        reqwest::Url::from_file_path(path).map(|url| url.to_string())
            .map_err(|_| anyhow::anyhow!("Invalid clipboard file path: {}", path.display()))
    }).collect::<Result<Vec<_>>>()?;
    ctx.copy_text(uris.join("\r\n"));
    Ok(())
}

#[cfg(windows)]
pub(super) fn copy_files(_ctx: &egui::Context, paths: &[PathBuf]) -> Result<()> {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GHND, GlobalAlloc, GlobalLock, GlobalUnlock},
        },
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    };
    const CF_HDROP: u32 = 15;
    let payload = file_drop_payload(paths);
    // Clipboard takes ownership of the allocation only after SetClipboardData succeeds.
    unsafe {
        let window = GetForegroundWindow();
        let mut owner = 0;
        GetWindowThreadProcessId(window, Some(&mut owner));
        ensure!(owner == std::process::id(), "Prism Launcher must have focus to copy files.");
        let memory = GlobalAlloc(GHND, payload.len())?;
        let pointer = GlobalLock(memory).cast::<u8>();
        if pointer.is_null() {
            let _ = GlobalFree(memory);
            anyhow::bail!("Could not allocate a clipboard file list.");
        }
        std::ptr::copy_nonoverlapping(payload.as_ptr(), pointer, payload.len());
        let _ = GlobalUnlock(memory);
        let result = OpenClipboard(window).and_then(|()| {
            let result = EmptyClipboard().and_then(|()| SetClipboardData(CF_HDROP, HANDLE(memory.0)));
            let _ = CloseClipboard();
            result
        });
        if let Err(error) = result {
            let _ = GlobalFree(memory);
            return Err(error).context("Write files to the Windows clipboard");
        }
    }
    Ok(())
}

#[cfg(windows)]
fn file_drop_payload(paths: &[PathBuf]) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    // DROPFILES header, with the UTF-16 file list starting after its 20 bytes.
    let mut bytes = vec![0; 20];
    bytes[0] = 20;
    bytes[16] = 1;
    for path in paths {
        for code_unit in path.as_os_str().encode_wide().chain([0]) {
            bytes.extend_from_slice(&code_unit.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

/// Decodes a screenshot PNG and scales it down to fit within `max_side x max_side` straight RGBA bytes.
pub(super) fn decode_thumbnail_rgba(path: &Path, max_side: u32) -> Result<(Vec<u8>, u32, u32)> {
    ensure!(is_png(path), "Screenshot must be a PNG file");
    let metadata = fs::symlink_metadata(path).context("Read screenshot metadata")?;
    ensure!(metadata.is_file(), "Screenshot must be a regular file");
    ensure!(
        metadata.len() <= MAX_SCREENSHOT_BYTES,
        "Screenshot file exceeds 64 MiB"
    );
    let file = File::open(path).context("Open screenshot file")?;
    let mut bytes = Vec::new();
    file.take(MAX_SCREENSHOT_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("Read screenshot file")?;
    ensure!(
        bytes.len() as u64 <= MAX_SCREENSHOT_BYTES,
        "Screenshot file exceeds 64 MiB"
    );

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let decoder =
        PngDecoder::with_limits(Cursor::new(bytes), limits).context("Read PNG screenshot")?;
    let (width, height) = decoder.dimensions();
    ensure!(
        u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "Screenshot exceeds the pixel limit"
    );
    let img = DynamicImage::from_decoder(decoder).context("Decode PNG screenshot")?;
    let thumb = if width > max_side || height > max_side {
        img.thumbnail(max_side, max_side)
    } else {
        img
    };
    let rgba = thumb.into_rgba8();
    let (tw, th) = rgba.dimensions();
    Ok((rgba.into_raw(), tw, th))
}

fn decode_image(path: &Path) -> Result<egui::ColorImage> {
    ensure!(is_png(path), "Select a PNG screenshot");
    let metadata = fs::symlink_metadata(path).context("Read screenshot metadata")?;
    ensure!(metadata.is_file(), "Screenshot must be a regular file");
    ensure!(
        metadata.len() <= MAX_SCREENSHOT_BYTES,
        "Screenshot file exceeds 64 MiB"
    );
    let file = File::open(path).context("Open screenshot file")?;
    let mut bytes = Vec::new();
    file.take(MAX_SCREENSHOT_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("Read screenshot file")?;
    ensure!(
        bytes.len() as u64 <= MAX_SCREENSHOT_BYTES,
        "Screenshot file exceeds 64 MiB"
    );

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let decoder =
        PngDecoder::with_limits(Cursor::new(bytes), limits).context("Read PNG screenshot")?;
    let (width, height) = decoder.dimensions();
    ensure!(
        u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "Screenshot exceeds the pixel limit"
    );
    let rgba = DynamicImage::from_decoder(decoder)
        .context("Decode PNG screenshot")?
        .into_rgba8();

    // egui-winit 0.31 passes ColorImage bytes directly to the native RGBA
    // clipboard encoder. Keep straight alpha here, which is only used for copy.
    Ok(egui::ColorImage::from_rgba_premultiplied(
        [width as usize, height as usize],
        rgba.as_raw(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_actions_require_accessible_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("screenshot.png");
        assert!(!readable(&file));
        assert!(!writable(&file));
        assert!(!readable(directory.path()));
        assert!(!writable(directory.path()));
        fs::write(&file, [])?;
        assert!(readable(&file));
        assert!(writable(&file));
        #[cfg(windows)]
        {
            let permissions = fs::metadata(&file)?.permissions();
            let mut readonly = permissions.clone();
            readonly.set_readonly(true);
            fs::set_permissions(&file, readonly)?;
            assert!(readable(&file));
            assert!(!writable(&file));
            fs::set_permissions(&file, permissions)?;
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_clipboard_payload_has_a_unicode_file_drop_list() -> Result<()> {
        use std::os::windows::ffi::OsStringExt;
        use windows::Win32::{
            Foundation::GlobalFree,
            System::Memory::{GHND, GlobalAlloc, GlobalLock, GlobalUnlock},
            UI::Shell::{DragQueryFileW, HDROP},
        };

        let paths = [PathBuf::from(r"C:\Fixture\My World.png"), PathBuf::from(r"C:\Fixture\家.png")];
        let bytes = file_drop_payload(&paths);
        // Use the Windows shell's CF_HDROP reader without replacing the desktop clipboard.
        let (count, decoded) = unsafe {
            let memory = GlobalAlloc(GHND, bytes.len())?;
            let buffer = GlobalLock(memory).cast::<u8>();
            if buffer.is_null() {
                let _ = GlobalFree(memory);
                anyhow::bail!("Could not allocate a file-drop test buffer");
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
            let _ = GlobalUnlock(memory);
            let drop = HDROP(memory.0);
            let count = DragQueryFileW(drop, u32::MAX, None);
            let decoded = (0..paths.len())
                .map(|index| {
                    let index = index as u32;
                    let len = DragQueryFileW(drop, index, None) as usize;
                    let mut path = vec![0; len + 1];
                    let read = DragQueryFileW(drop, index, Some(&mut path)) as usize;
                    PathBuf::from(std::ffi::OsString::from_wide(&path[..read]))
                })
                .collect::<Vec<_>>();
            let _ = GlobalFree(memory);
            (count, decoded)
        };
        assert_eq!(count as usize, paths.len());
        assert_eq!(decoded, paths);
        Ok(())
    }
    use image::{Rgba, RgbaImage};

    #[test]
    fn screenshot_copy_emits_image_pixels_with_straight_alpha() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("fixture.PNG");
        let pixels = [[42, 171, 0, 255], [240, 19, 128, 75]];
        RgbaImage::from_fn(2, 1, |x, _| Rgba(pixels[x as usize])).save(&path)?;

        let context = egui::Context::default();
        let mut result = Ok(());
        let output = context.run(Default::default(), |context| {
            result = copy_image(context, &path)
        });
        result?;
        let [egui::OutputCommand::CopyImage(image)] = output.platform_output.commands.as_slice()
        else {
            anyhow::bail!("Expected a clipboard image");
        };
        assert_eq!(image.size, [2, 1]);
        assert_eq!(
            image
                .pixels
                .iter()
                .map(|pixel| pixel.to_array())
                .collect::<Vec<_>>(),
            pixels
        );
        Ok(())
    }

    #[test]
    fn screenshot_copy_rejects_invalid_and_excessive_images() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("fixture.png");
        let context = egui::Context::default();

        fs::write(&path, b"not a PNG")?;
        let output = context.run(Default::default(), |context| {
            assert!(copy_image(context, &path).is_err())
        });
        assert!(output.platform_output.commands.is_empty());

        RgbaImage::new(MAX_DIMENSION + 1, 1).save(&path)?;
        assert!(decode_image(&path).is_err());
        assert!(decode_image(directory.path()).is_err());
        Ok(())
    }
}
