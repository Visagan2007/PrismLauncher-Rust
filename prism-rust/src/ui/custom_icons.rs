use anyhow::{Context, Result, ensure};
use image::{ImageFormat, ImageReader, RgbaImage};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, File, Metadata},
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

const EXTENSIONS: &[&str] = &["svg", "png", "ico", "gif", "jpg", "jpeg", "webp"];
const MAX_ICON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SVG_BYTES: u64 = 1024 * 1024;
const MAX_RASTER_SIZE: u32 = 1024;
const ICON_TEXTURE_SIZE: u32 = 128;

#[derive(PartialEq, Eq)]
struct IconEntry {
    path: PathBuf,
    label: String,
    bytes: u64,
    modified: Option<SystemTime>,
}

#[derive(PartialEq, Eq)]
pub(super) struct IconLibrary {
    root: PathBuf,
    entries: BTreeMap<String, IconEntry>,
}

impl IconLibrary {
    pub(super) fn read(root: PathBuf) -> Result<Self> {
        let mut library = Self {
            root,
            entries: BTreeMap::new(),
        };
        match fs::symlink_metadata(&library.root) {
            Ok(metadata) => ensure!(
                metadata.is_dir() && plain_entry(&metadata),
                "Expected a local icons directory at {}",
                library.root.display()
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(library),
            Err(error) => return Err(error.into()),
        }

        let mut subdirectories = Vec::new();
        for (entry, metadata) in sorted_entries(&library.root)? {
            if metadata.is_file() {
                library.add_entry(entry, &metadata, None);
            } else if metadata.is_dir() {
                subdirectories.push(entry);
            }
        }
        for directory in subdirectories {
            let Some(name) = directory
                .file_name()
                .and_then(OsStr::to_str)
                .filter(|name| valid_key(name))
            else {
                continue;
            };
            if check_directory(&directory).is_err() {
                continue;
            }
            for (entry, metadata) in sorted_entries(&directory)? {
                if metadata.is_file() {
                    library.add_entry(entry, &metadata, Some(name));
                }
            }
        }
        Ok(library)
    }

    fn add_entry(&mut self, path: PathBuf, metadata: &Metadata, parent_name: Option<&str>) {
        let Some(key) = icon_key(&path) else { return };
        let label = parent_name.map_or_else(|| key.to_owned(), |name| format!("{name} » {key}"));
        self.entries.entry(key.to_owned()).or_insert(IconEntry {
            path,
            label,
            bytes: metadata.len(),
            modified: metadata.modified().ok(),
        });
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    pub(super) fn path(&self, key: &str) -> Option<&Path> {
        self.entries.get(key).map(|entry| entry.path.as_path())
    }

    pub(super) fn label(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(|entry| entry.label.as_str())
    }

    pub(super) fn import(&self, source: &Path) -> Result<String> {
        let key = icon_key(source).context("Invalid icon filename or unsupported format")?;
        let bytes = read_icon(source)?;
        decode_icon(source, &bytes).with_context(|| format!("Read icon {}", source.display()))?;
        let current = Self::read(self.root.clone())?;
        let folded_key = key.to_lowercase();
        ensure!(
            !current
                .keys()
                .any(|existing| existing.to_lowercase() == folded_key),
            "A custom icon named {key} already exists"
        );

        ensure_directory(&self.root)?;
        let target = self
            .root
            .join(source.file_name().context("Missing icon filename")?);
        let mut temporary = tempfile::NamedTempFile::new_in(&self.root)?;
        temporary.write_all(&bytes)?;
        temporary
            .persist_noclobber(&target)
            .with_context(|| format!("Save icon to {}", target.display()))?;
        Ok(key.to_owned())
    }

    pub(super) fn remove(&self, key: &str) -> Result<()> {
        self.remove_with(key, move_to_trash)
    }

    fn remove_with(&self, key: &str, trash_icon: impl FnOnce(&Path) -> bool) -> Result<()> {
        let path = self
            .path(key)
            .context("Only custom icon files can be removed")?;
        let parent = path.parent().context("The icon has no parent folder")?;
        check_directory(&self.root)?;
        check_directory(parent)?;
        let metadata = fs::symlink_metadata(path)?;
        ensure!(
            metadata.is_file() && plain_entry(&metadata),
            "Expected a local icon file"
        );

        if trash_icon(path) {
            return Ok(());
        }
        unlink_icon(path)
    }

    pub(super) fn open_directory(&self, key: &str) -> Result<PathBuf> {
        ensure_directory(&self.root)?;
        let directory = self.path(key).and_then(Path::parent).unwrap_or(&self.root);
        check_directory(directory)?;
        Ok(directory.to_owned())
    }
}

pub(super) fn find_icon(root: &Path, key: &str) -> Option<PathBuf> {
    if !valid_key(key) {
        return None;
    }
    check_directory(root).ok()?;
    // Most custom icons live at the root. Check PNG first for existing projects,
    // then inspect the remaining formats and nested files using catalogue order.
    let png = root.join(format!("{key}.png"));
    if fs::symlink_metadata(&png).is_ok_and(|info| info.is_file() && catalogue_entry(&png, &info)) {
        return Some(png);
    }
    IconLibrary::read(root.to_owned())
        .ok()?
        .path(key)
        .map(Path::to_owned)
}

pub(super) fn load_image(path: &Path) -> Result<RgbaImage> {
    decode_icon(path, &read_icon(path)?)
}

fn sorted_entries(directory: &Path) -> io::Result<Vec<(PathBuf, Metadata)>> {
    let mut entries = Vec::new();
    let directory = match fs::read_dir(directory) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(entries),
        Err(error) => return Err(error),
    };
    for entry in directory {
        let path = entry?.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if catalogue_entry(&path, &metadata) {
            entries.push((path, metadata));
        }
    }
    let is_not_png = |path: &Path| {
        !path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
    };
    entries.sort_unstable_by(|(left, _), (right, _)| {
        (is_not_png(left), left).cmp(&(is_not_png(right), right))
    });
    Ok(entries)
}

fn catalogue_entry(path: &Path, metadata: &Metadata) -> bool {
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

fn plain_entry(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !metadata.is_symlink()
}

fn ensure_directory(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    check_directory(path)
}

fn check_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && plain_entry(&metadata),
        "Expected a local icons directory at {}",
        path.display()
    );
    Ok(())
}

fn icon_key(path: &Path) -> Option<&str> {
    let extension = path.extension()?.to_str()?;
    if !EXTENSIONS
        .iter()
        .any(|supported| extension.eq_ignore_ascii_case(supported))
    {
        return None;
    }
    path.file_stem()?.to_str().filter(|key| valid_key(key))
}

fn valid_key(key: &str) -> bool {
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

fn read_icon(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && plain_entry(&metadata),
        "Expected a local icon file"
    );
    let svg = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"));
    let limit = if svg { MAX_SVG_BYTES } else { MAX_ICON_BYTES };
    ensure!(metadata.len() <= limit, "Icon file is too large");
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "Icon file is too large");
    Ok(bytes)
}

fn unlink_icon(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => ensure!(
            metadata.is_file() && plain_entry(&metadata),
            "Expected a local icon file"
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    fs::remove_file(path).with_context(|| format!("Remove icon {}", path.display()))
}

fn move_to_trash(path: &Path) -> bool {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    return trash::delete(path).is_ok();
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = path;
        false
    }
}

fn decode_icon(path: &Path, bytes: &[u8]) -> Result<RgbaImage> {
    if path
        .extension()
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
    limits.max_alloc = Some(32 * 1024 * 1024);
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
    use resvg::{tiny_skia, usvg};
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

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, Rgba};

    const RECT_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="24">
        <rect width="48" height="24" fill="red"/>
    </svg>"#;

    #[test]
    fn import_and_load_supported_icon_formats() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let folder = temporary.path().join("icons");
        let library = IconLibrary::read(folder.clone())?;
        assert_eq!(library.keys().count(), 0);
        let pixel =
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(16, 16, Rgba([220, 90, 70, 255])));
        for (key, extension, format) in [
            ("picture", "PNG", ImageFormat::Png),
            ("photo", "jpeg", ImageFormat::Jpeg),
            ("snapshot", "jpg", ImageFormat::Jpeg),
            ("loop", "gif", ImageFormat::Gif),
            ("multi", "ico", ImageFormat::Ico),
            ("web", "webp", ImageFormat::WebP),
        ] {
            let filename = format!("{key}.{extension}");
            let source = temporary.path().join(&filename);
            pixel.save_with_format(&source, format)?;
            assert_eq!(library.import(&source)?, key);
            let destination = folder.join(filename);
            assert_eq!(fs::read(&destination)?, fs::read(source)?);
            assert_eq!(load_image(&destination)?.dimensions(), (16, 16));
            assert_eq!(
                fs::read(find_icon(&folder, key).unwrap())?,
                fs::read(&destination)?
            );
        }
        let svg = temporary.path().join("shape.name.svg");
        fs::write(&svg, RECT_SVG)?;
        assert_eq!(library.import(&svg)?, "shape.name");
        let shape = load_image(&folder.join("shape.name.svg"))?;
        assert_eq!(shape.dimensions(), (128, 64));
        assert_eq!(*shape.get_pixel(63, 30), Rgba([255, 0, 0, 255]));
        Ok(())
    }

    #[test]
    fn catalogue_tracks_nested_labels_and_external_changes() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let nested = folder.path().join("My Collection");
        let deep = nested.join("invisible");
        fs::create_dir_all(&deep)?;
        fs::write(nested.join("Sapphire.svg"), RECT_SVG)?;
        fs::write(nested.join("Duplicate.svg"), RECT_SVG)?;
        fs::write(folder.path().join("Duplicate.svg"), RECT_SVG)?;
        fs::write(deep.join("Not indexed.svg"), RECT_SVG)?;
        fs::write(folder.path().join("ignored.txt"), RECT_SVG)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;

            let mut hidden = File::options()
                .write(true)
                .create_new(true)
                .attributes(0x2)
                .open(folder.path().join("Hidden.svg"))?;
            hidden.write_all(RECT_SVG.as_bytes())?;
        }
        #[cfg(not(windows))]
        fs::write(folder.path().join(".hidden.svg"), RECT_SVG)?;

        let library = IconLibrary::read(folder.path().to_owned())?;
        assert_eq!(library.root(), folder.path());
        assert_eq!(
            library.keys().collect::<Vec<_>>(),
            ["Duplicate", "Sapphire"]
        );
        assert_eq!(library.label("Sapphire"), Some("My Collection » Sapphire"));
        assert_eq!(library.label("Duplicate"), Some("Duplicate"));
        assert_eq!(library.open_directory("Sapphire")?, nested);
        assert_eq!(library.open_directory("Builtin")?, folder.path());
        assert!(library == IconLibrary::read(folder.path().to_owned())?);

        fs::write(folder.path().join("Duplicate.svg"), format!("{RECT_SVG} "))?;
        assert!(library != IconLibrary::read(folder.path().to_owned())?);
        Ok(())
    }

    #[test]
    fn removal_tries_trash_then_unlinks_only_the_chosen_icon() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let first = folder.path().join("first.svg");
        let second = folder.path().join("second.svg");
        fs::write(&first, RECT_SVG)?;
        fs::write(&second, RECT_SVG)?;
        let library = IconLibrary::read(folder.path().to_owned())?;
        assert!(library.remove("Builtin").is_err());
        let moved = folder.path().join("disposable");
        library.remove_with("first", |path| {
            assert_eq!(path, first);
            fs::rename(path, &moved).is_ok()
        })?;
        assert!(moved.is_file());
        assert!(second.is_file());
        library.remove_with("second", |_| false)?;
        assert!(!second.exists());
        Ok(())
    }

    #[test]
    fn rejects_corrupt_oversized_and_clashing_imports() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let folder = temporary.path().join("icons");
        let library = IconLibrary::read(folder.clone())?;
        let corrupt = temporary.path().join("broken.png");
        fs::write(&corrupt, "not a PNG")?;
        assert!(library.import(&corrupt).is_err());
        assert!(!folder.exists());

        let oversized = temporary.path().join("big.svg");
        File::create(&oversized)?.set_len(MAX_SVG_BYTES + 1)?;
        assert!(library.import(&oversized).is_err());
        assert!(!folder.exists());

        let original = temporary.path().join("MyShape.svg");
        let duplicate = temporary.path().join("duplicate").join("myshape.SVG");
        fs::create_dir_all(duplicate.parent().unwrap())?;
        fs::write(&original, RECT_SVG)?;
        fs::write(&duplicate, RECT_SVG.replace("red", "blue"))?;
        assert_eq!(library.import(&original)?, "MyShape");
        assert!(library.import(&duplicate).is_err());
        assert_eq!(fs::read_to_string(folder.join("MyShape.svg"))?, RECT_SVG);
        for key in [
            "./horse", "../horse", "a\\horse", "a:horse", "CON", "COM1.foo", "LPT²",
        ] {
            assert!(!valid_key(key));
            assert_eq!(find_icon(&folder, key), None);
        }
        Ok(())
    }
}
