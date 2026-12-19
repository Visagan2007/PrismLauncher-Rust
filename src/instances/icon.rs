use anyhow::{Context, Result, bail, ensure};
use image::{DynamicImage, ImageFormat, ImageReader, RgbaImage};
use resvg::{tiny_skia, usvg};
use std::{
    ffi::OsStr,
    fs::{self, File, Metadata},
    io::{self, Cursor, Read, Seek, Write},
    path::{Component, Path, PathBuf},
};
use zip::ZipArchive;

use super::archive::plain_copy_entry;

pub(crate) const ICON_EXTENSIONS: &[&str] = &["svg", "png", "ico", "gif", "jpg", "jpeg", "webp"];
pub(crate) const MAX_ICON_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_SVG_BYTES: u64 = 1024 * 1024;
pub(crate) const MAX_RASTER_SIZE: u32 = 4096;
pub(crate) const ICON_TEXTURE_SIZE: u32 = 128;

pub(crate) fn catalogue_entry(path: &Path, metadata: &Metadata) -> bool {
    // Prism's directory listing excludes hidden files and folders.
    #[cfg(windows)]
    let hidden = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        let _ = path;
        metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
    };
    #[cfg(not(windows))]
    let hidden = path
        .file_name()
        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
    !hidden && plain_entry(metadata)
}

pub(crate) fn ensure_directory(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    check_directory(path)
}

pub(crate) fn check_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && plain_copy_entry(&metadata),
        "Expected a local icons directory at {}",
        path.display()
    );
    Ok(())
}

pub(crate) fn plain_entry(metadata: &Metadata) -> bool {
    plain_copy_entry(metadata)
}

pub(crate) fn icon_key(path: &Path) -> Option<&str> {
    let extension = path.extension()?.to_str()?;
    supported_extension(extension)?;
    path.file_stem()?.to_str().filter(|key| valid_key(key))
}

pub(crate) fn supported_extension(extension: &str) -> Option<&'static str> {
    ICON_EXTENSIONS
        .iter()
        .copied()
        .find(|supported| extension.eq_ignore_ascii_case(supported))
}

pub(crate) fn valid_key(key: &str) -> bool {
    if key.is_empty()
        || key.starts_with(".prism-rust-")
        || key.ends_with([' ', '.'])
        || key
            .chars()
            .any(|ch| ch.is_control() || "<>:\"/\\|?*".contains(ch))
    {
        return false;
    }
    let stem = key
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

pub(crate) fn sanitize_icon_key(raw: &str, fallback: &str) -> String {
    let mut cleaned: String = raw
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .scan(0usize, |bytes, ch| {
            *bytes += ch.len_utf8();
            (*bytes <= 120).then_some(ch)
        })
        .collect();
    while cleaned.ends_with([' ', '.']) {
        cleaned.pop();
    }
    if valid_key(&cleaned) {
        return cleaned;
    }
    let prefixed = format!("icon_{cleaned}");
    if valid_key(&prefixed) {
        return prefixed;
    }
    if valid_key(fallback) {
        fallback.to_owned()
    } else {
        "pack_icon".to_owned()
    }
}

pub(crate) fn read_icon(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && plain_copy_entry(&metadata),
        "Expected a local icon file"
    );
    let svg = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"));
    let limit = if svg { MAX_SVG_BYTES } else { MAX_ICON_BYTES };
    ensure!(metadata.len() <= limit, "Icon file is too large");
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "Icon file is too large");
    Ok(bytes)
}

pub(crate) fn decode_icon(path: &Path, bytes: &[u8]) -> Result<RgbaImage> {
    if path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
    {
        return render_svg(bytes);
    }

    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    ensure!(
        matches!(
            reader.format(),
            Some(
                ImageFormat::Png
                    | ImageFormat::Jpeg
                    | ImageFormat::Ico
                    | ImageFormat::Gif
                    | ImageFormat::WebP
            )
        ),
        "Unsupported icon image data"
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_RASTER_SIZE);
    limits.max_image_height = Some(MAX_RASTER_SIZE);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?;
    let texture = if image.width() > ICON_TEXTURE_SIZE || image.height() > ICON_TEXTURE_SIZE {
        image.thumbnail(ICON_TEXTURE_SIZE, ICON_TEXTURE_SIZE)
    } else {
        image
    };
    Ok(texture.to_rgba8())
}

fn render_svg(bytes: &[u8]) -> Result<RgbaImage> {
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let svg = std::str::from_utf8(bytes)?.trim_start_matches('\u{feff}');
    let tree = usvg::Tree::from_str(svg, &options)?;
    let size = tree.size();
    let scale = ICON_TEXTURE_SIZE as f32 / size.width().max(size.height());
    ensure!(scale.is_finite(), "Invalid SVG icon size");
    let width = (size.width() * scale).ceil().max(1.0) as u32;
    let height = (size.height() * scale).ceil().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).context("Invalid SVG icon size")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    RgbaImage::from_raw(width, height, rgba).context("Invalid rendered SVG icon")
}

/// Finds the best matching icon file inside `folder` for `key_or_name` (stem or full filename),
/// matching Prism's `IconUtils::findBestIconIn` behavior with PNG preferred.
pub(crate) fn find_best_icon_in(folder: &Path, key_or_name: &str) -> Option<PathBuf> {
    if key_or_name.is_empty() || check_directory(folder).is_err() {
        return None;
    }
    let Ok(entries) = fs::read_dir(folder) else {
        return None;
    };
    let target_stem = key_or_name
        .strip_suffix(".png")
        .or_else(|| {
            Path::new(key_or_name)
                .extension()
                .and_then(OsStr::to_str)
                .and_then(supported_extension)
                .and_then(|_| Path::new(key_or_name).file_stem().and_then(OsStr::to_str))
        })
        .unwrap_or(key_or_name);
    if !valid_key(target_stem) {
        return None;
    }

    let mut matches = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file() || !catalogue_entry(&path, &metadata) {
            continue;
        }
        let Some(extension) = path.extension().and_then(OsStr::to_str) else {
            continue;
        };
        if supported_extension(extension).is_none() {
            continue;
        }
        let file_name = path.file_name().and_then(OsStr::to_str);
        let file_stem = path.file_stem().and_then(OsStr::to_str);
        let exact_match =
            file_name == Some(key_or_name) || file_stem == Some(target_stem);
        let case_insensitive_match = file_name
            .is_some_and(|name| name.eq_ignore_ascii_case(key_or_name))
            || file_stem.is_some_and(|stem| stem.eq_ignore_ascii_case(target_stem));
        if exact_match || case_insensitive_match {
            matches.push((!exact_match, path));
        }
    }
    matches.sort_by(|(ci_left, left), (ci_right, right)| {
        let is_not_png = |path: &Path| {
            !path
                .extension()
                .and_then(OsStr::to_str)
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        };
        (ci_left, is_not_png(left), left).cmp(&(ci_right, is_not_png(right), right))
    });
    matches.into_iter().map(|(_, path)| path).next()
}

pub(crate) fn install_icon_bytes(
    icons_dir: &Path,
    key: &str,
    extension: &str,
    bytes: &[u8],
    replace: bool,
) -> Result<String> {
    ensure!(valid_key(key), "Invalid icon key {key}");
    let extension = supported_extension(extension).context("Unsupported icon format")?;
    let limit = if extension == "svg" {
        MAX_SVG_BYTES
    } else {
        MAX_ICON_BYTES
    };
    ensure!(bytes.len() as u64 <= limit, "Icon file is too large");
    let validation_name = format!("{key}.{extension}");
    decode_icon(Path::new(&validation_name), bytes)
        .with_context(|| format!("Decode icon {validation_name}"))?;

    ensure_directory(icons_dir)?;
    let folded_key = key.to_lowercase();
    let mut existing = Vec::new();
    for entry in fs::read_dir(icons_dir)?.flatten() {
        let path = entry.path();
        let Some(existing_key) = icon_key(&path) else {
            continue;
        };
        if existing_key.to_lowercase() != folded_key
            || !entry.metadata().is_ok_and(|meta| meta.is_file() && plain_copy_entry(&meta))
        {
            continue;
        }
        if !replace {
            return Ok(existing_key.to_owned());
        }
        existing.push(path);
    }

    let requested_path = icons_dir.join(format!("{key}.{extension}"));
    // Replace the same-format icon at its existing path, even if its casing differs.
    let target = existing
        .iter()
        .find(|path| **path == requested_path)
        .or_else(|| {
            existing.iter().find(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .and_then(supported_extension)
                    .is_some_and(|existing| existing == extension)
            })
        })
        .cloned()
        .unwrap_or(requested_path);
    let mut temp = tempfile::NamedTempFile::new_in(icons_dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    if replace {
        temp.persist(&target)
            .map_err(|error| error.error)
            .with_context(|| format!("Save icon to {}", target.display()))?;
        for old in existing {
            if old != target {
                let _ = fs::remove_file(old);
            }
        }
    } else {
        match temp.persist_noclobber(&target) {
            Ok(_) => {}
            Err(error)
                if error.error.kind() == io::ErrorKind::AlreadyExists
                    && fs::symlink_metadata(&target)
                        .is_ok_and(|meta| meta.is_file() && plain_copy_entry(&meta)) => {}
            Err(error) => {
                return Err(error.error)
                    .with_context(|| format!("Save icon to {}", target.display()));
            }
        }
    }
    Ok(icon_key(&target).unwrap_or(key).to_owned())
}

pub(crate) fn install_icon_image(
    icons_dir: &Path,
    key: &str,
    image: &RgbaImage,
    replace: bool,
) -> Result<String> {
    let dynamic = if image.width() > MAX_RASTER_SIZE || image.height() > MAX_RASTER_SIZE {
        DynamicImage::ImageRgba8(image.clone()).thumbnail(MAX_RASTER_SIZE, MAX_RASTER_SIZE)
    } else {
        DynamicImage::ImageRgba8(image.clone())
    };
    let mut png_bytes = Vec::new();
    dynamic.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)?;
    install_icon_bytes(icons_dir, key, "png", &png_bytes, replace)
}

pub(crate) fn install_icon_from_raw_bytes(
    icons_dir: &Path,
    key: &str,
    bytes: &[u8],
    replace: bool,
) -> Result<String> {
    let extension = match image::guess_format(bytes) {
        Ok(ImageFormat::Png) => "png",
        Ok(ImageFormat::Jpeg) => "jpg",
        Ok(ImageFormat::Gif) => "gif",
        Ok(ImageFormat::Ico) => "ico",
        Ok(ImageFormat::WebP) => "webp",
        _ => {
            let trimmed = std::str::from_utf8(bytes)
                .ok()
                .map(|text| text.trim_start_matches('\u{feff}').trim_start())
                .unwrap_or_default();
            if trimmed.starts_with("<svg") || trimmed.starts_with("<?xml") {
                "svg"
            } else {
                bail!("Unsupported downloaded icon image format");
            }
        }
    };
    install_icon_bytes(icons_dir, key, extension, bytes, replace)
}

pub(crate) fn install_icon_file(
    icons_dir: &Path,
    source: &Path,
    key: &str,
    replace: bool,
) -> Result<String> {
    let extension = source
        .extension()
        .and_then(OsStr::to_str)
        .and_then(supported_extension)
        .context("Unsupported icon file format")?;
    let bytes = read_icon(source)?;
    install_icon_bytes(icons_dir, key, extension, &bytes, replace)
}

pub(crate) fn install_bundled_icon_from_dir(
    icons_dir: &Path,
    root: &Path,
    lookup_keys: &[&str],
    target_key: &str,
) -> Option<String> {
    let mut candidates = Vec::new();
    for key in lookup_keys {
        if !matches!(*key, "" | "default") {
            for folder in [root.to_path_buf(), root.join("icons")] {
                if let Some(found) = find_best_icon_in(&folder, key) {
                    candidates.push(found);
                }
            }
        }
    }
    for folder in [
        root.to_path_buf(),
        root.join("overrides"),
        root.join("client-overrides"),
        root.join("minecraft"),
        root.join(".minecraft"),
        root.join("overrides/minecraft"),
        root.join("overrides/.minecraft"),
    ] {
        if let Some(found) = find_best_icon_in(&folder, "icon") {
            candidates.push(found);
        }
    }
    for fallback_stem in ["pack", "logo"] {
        if let Some(found) = find_best_icon_in(root, fallback_stem) {
            candidates.push(found);
        }
    }
    for candidate in candidates {
        if let Ok(key) = install_icon_file(icons_dir, &candidate, target_key, true) {
            return Some(key);
        }
    }
    None
}

fn normalized_zip_icon_path<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> Option<String> {
    let mode = entry.unix_mode().unwrap_or_default() & 0o170000;
    if !matches!(mode, 0 | 0o100000) {
        return None;
    }
    let raw = entry.name().ok()?;
    if raw.chars().any(char::is_control) || (cfg!(windows) && raw.contains(':')) {
        return None;
    }
    let replaced = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for part in Path::new(&replaced).components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(segment) => parts.push(segment.to_str()?),
            Component::RootDir | Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

pub(crate) fn install_bundled_icon_from_zip<R: Read + Seek>(
    icons_dir: &Path,
    archive: &mut ZipArchive<R>,
    search_folders: &[&str],
    target_key: &str,
) -> Option<String> {
    let mut matches: Vec<(usize, bool, String, usize, String)> = Vec::new();
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(index) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let Some(normalized) = normalized_zip_icon_path(&entry) else {
            continue;
        };
        let (parent, filename) = match normalized.rsplit_once('/') {
            Some((dir, name)) => (dir, name),
            None => ("", normalized.as_str()),
        };
        let Some((stem, ext)) = filename.rsplit_once('.') else {
            continue;
        };
        let Some(extension) = supported_extension(ext) else {
            continue;
        };
        let priority = if stem.eq_ignore_ascii_case("icon") {
            search_folders
                .iter()
                .position(|folder| parent.eq_ignore_ascii_case(folder.trim_end_matches('/')))
        } else if parent.is_empty() && stem.eq_ignore_ascii_case("pack") {
            Some(search_folders.len())
        } else if parent.is_empty() && stem.eq_ignore_ascii_case("logo") {
            Some(search_folders.len() + 1)
        } else {
            None
        };
        let Some(priority) = priority else {
            continue;
        };
        let is_not_png = extension != "png";
        matches.push((priority, is_not_png, normalized, index, extension.to_owned()));
    }
    matches.sort();

    for (_, _, _, index, extension) in matches {
        let limit = if extension == "svg" {
            MAX_SVG_BYTES
        } else {
            MAX_ICON_BYTES
        };
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        if entry.size() > limit {
            continue;
        }
        let mut bytes = Vec::new();
        if entry.take(limit + 1).read_to_end(&mut bytes).is_err() {
            continue;
        }
        if bytes.len() as u64 > limit {
            continue;
        }
        if let Ok(key) = install_icon_bytes(icons_dir, target_key, &extension, &bytes, true) {
            return Some(key);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const SAMPLE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><rect width="12" height="12"/></svg>"#;

    #[test]
    fn failed_icon_replacement_preserves_the_previous_format() -> Result<()> {
        let dir = tempfile::tempdir()?;
        install_icon_bytes(dir.path(), "fixture", "svg", SAMPLE_SVG, true)?;
        let png = RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
        let target = dir.path().join("fixture.png");
        fs::create_dir(&target)?;

        assert!(install_icon_image(dir.path(), "fixture", &png, true).is_err());
        assert_eq!(fs::read(dir.path().join("fixture.svg"))?, SAMPLE_SVG);

        fs::remove_dir(&target)?;
        install_icon_image(dir.path(), "fixture", &png, true)?;
        assert!(!dir.path().join("fixture.svg").exists());
        assert!(target.is_file());
        Ok(())
    }

    #[test]
    fn icon_reuse_ignores_same_stem_directories() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("fixture.png"))?;

        install_icon_bytes(dir.path(), "fixture", "svg", SAMPLE_SVG, false)?;
        assert_eq!(fs::read(dir.path().join("fixture.svg"))?, SAMPLE_SVG);
        Ok(())
    }

    #[test]
    fn bundled_zip_icon_normalizes_dot_slash_and_backslashes_and_pack_fallback() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let icons_dir = temp.path().join("icons");
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            24,
            24,
            image::Rgba([10, 20, 30, 255]),
        ))
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)?;

        let backslash_zip = temp.path().join("backslash.zip");
        {
            let mut writer = zip::ZipWriter::new(File::create(&backslash_zip)?);
            let opts = zip::write::SimpleFileOptions::default();
            writer.start_file("./overrides\\icon.png", opts)?;
            writer.write_all(&png)?;
            writer.finish()?;
        }
        let mut archive = ZipArchive::new(File::open(&backslash_zip)?)?;
        let installed = install_bundled_icon_from_zip(
            &icons_dir,
            &mut archive,
            &["", "overrides"],
            "pack_backslash",
        );
        assert_eq!(installed.as_deref(), Some("pack_backslash"));
        assert_eq!(fs::read(icons_dir.join("pack_backslash.png"))?, png);

        let fallback_zip = temp.path().join("logo.zip");
        {
            let mut writer = zip::ZipWriter::new(File::create(&fallback_zip)?);
            let opts = zip::write::SimpleFileOptions::default();
            writer.start_file("logo.png", opts)?;
            writer.write_all(&png)?;
            writer.finish()?;
        }
        let mut logo_archive = ZipArchive::new(File::open(&fallback_zip)?)?;
        let fallback_installed = install_bundled_icon_from_zip(
            &icons_dir,
            &mut logo_archive,
            &["", "overrides"],
            "pack_logo",
        );
        assert_eq!(fallback_installed.as_deref(), Some("pack_logo"));
        Ok(())
    }
}
