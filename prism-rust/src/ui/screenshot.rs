use std::{
    fs::{self, File},
    io::{Cursor, Read},
    path::Path,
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

pub(super) fn copy_image(ctx: &egui::Context, path: &Path) -> Result<()> {
    ctx.copy_image(decode_image(path)?);
    Ok(())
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
