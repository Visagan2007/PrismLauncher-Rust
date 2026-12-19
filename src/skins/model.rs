use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use image::{ImageFormat, ImageReader, Limits, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

pub const MAX_SKIN_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_CAPE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SkinArmModel {
    #[default]
    Classic,
    Slim,
}

impl SkinArmModel {
    pub fn as_api_str(self) -> &'static str {
        match self {
            Self::Classic => "CLASSIC",
            Self::Slim => "SLIM",
        }
    }

    pub fn from_api_str(value: &str) -> Self {
        if value.trim().eq_ignore_ascii_case("SLIM") {
            Self::Slim
        } else {
            Self::Classic
        }
    }

    pub fn is_slim(self) -> bool {
        matches!(self, Self::Slim)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct SkinIndexEntry {
    pub name: String,
    #[serde(default, rename = "capeId")]
    pub cape_id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_classic_model_string")]
    pub model: String,
}

fn default_classic_model_string() -> String {
    "CLASSIC".to_owned()
}

#[derive(Clone, PartialEq)]
pub struct SkinModel {
    pub path: PathBuf,
    pub texture: RgbaImage,
    pub preview: RgbaImage,
    pub cape_id: String,
    pub model: SkinArmModel,
    pub url: String,
}

impl SkinModel {
    pub fn from_path(path: PathBuf) -> Result<Self> {
        let texture = load_skin_image(&path)?;
        Ok(Self::with_texture(path, texture))
    }

    pub(super) fn with_texture(path: PathBuf, texture: RgbaImage) -> Self {
        let model = SkinArmModel::Classic;
        let preview = generate_preview(&texture, model);
        Self {
            path,
            texture,
            preview,
            cape_id: String::new(),
            model,
            url: String::new(),
        }
    }

    pub fn from_index_entry(skin_dir: &Path, entry: &SkinIndexEntry) -> Result<Self> {
        let stem = sanitize_skin_stem(&entry.name)?;
        let path = skin_dir.join(format!("{stem}.png"));
        let texture = load_skin_image(&path)?;
        let model = SkinArmModel::from_api_str(&entry.model);
        let preview = generate_preview(&texture, model);
        Ok(Self {
            path,
            texture,
            preview,
            cape_id: entry.cape_id.clone(),
            model,
            url: entry.url.clone(),
        })
    }

    pub fn name(&self) -> String {
        self.name_str().to_owned()
    }

    pub(crate) fn name_str(&self) -> &str {
        self.path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
    }

    pub fn set_model(&mut self, model: SkinArmModel) {
        if self.model != model {
            self.model = model;
            self.preview = generate_preview(&self.texture, model);
        }
    }

    pub(super) fn rename_to(&mut self, new_path: PathBuf) -> Result<()> {
        if new_path == self.path {
            return Ok(());
        }
        let parent = self
            .path
            .parent()
            .context("Skin file has no parent folder")?;
        if !new_path.symlink_metadata().is_err_and(|error| error.kind() == ErrorKind::NotFound) {
            let old_file = self.path.file_name().and_then(|name| name.to_str());
            let new_file = new_path.file_name().and_then(|name| name.to_str());
            let case_only = old_file.zip(new_file)
                .is_some_and(|(old, new)| old.to_lowercase() == new.to_lowercase());
            ensure!(case_only, "A skin already exists at {}", new_path.display());
            // A case-insensitive lookup can resolve the destination to the current file.
            // Reject an actual second directory entry before renaming over it.
            for entry in fs::read_dir(parent)? {
                let entry = entry?;
                if let Some(file) = entry.file_name().to_str()
                    && Some(file) != old_file
                    && new_file.is_some_and(|new| file.to_lowercase() == new.to_lowercase())
                {
                    anyhow::bail!("A skin already exists at {}", new_path.display());
                }
            }
        }
        fs::rename(&self.path, &new_path)
            .with_context(|| format!("Rename skin to {}", new_path.display()))?;
        self.path = new_path;
        Ok(())
    }

    pub fn to_index_entry(&self) -> SkinIndexEntry {
        SkinIndexEntry {
            name: self.name(),
            cape_id: self.cape_id.clone(),
            url: self.url.clone(),
            model: self.model.as_api_str().to_owned(),
        }
    }
}

pub fn sanitize_skin_stem(name: &str) -> Result<String> {
    let trimmed = name.trim();
    let stem = trimmed
        .strip_suffix(".png")
        .or_else(|| trimmed.strip_suffix(".PNG"))
        .unwrap_or(trimmed);
    ensure!(
        !stem.is_empty()
            && !matches!(stem, "." | "..")
            && !stem.contains('/')
            && !stem.contains('\\')
            && !stem.contains(':')
            && !stem.chars().any(char::is_control),
        "Invalid skin name: {name}"
    );
    Ok(stem.to_owned())
}

pub fn is_valid_skin_dimensions(width: u32, height: u32) -> bool {
    width == 64 && (height == 32 || height == 64)
}

pub fn load_skin_image(path: &Path) -> Result<RgbaImage> {
    let bytes = read_skin_png(path)?;
    decode_skin_bytes(&bytes).with_context(|| format!("Read skin {}", path.display()))
}

pub fn read_skin_png(path: &Path) -> Result<Vec<u8>> {
    read_bounded_png_file(path, MAX_SKIN_BYTES, "skin")
}

pub fn decode_skin_bytes(bytes: &[u8]) -> Result<RgbaImage> {
    Ok(improve_skin(&decode_original_skin_bytes(bytes)?))
}

pub(crate) fn decode_original_skin_bytes(bytes: &[u8]) -> Result<RgbaImage> {
    let img = decode_png(bytes, MAX_SKIN_BYTES, 64, 64, "Skin")?;
    ensure!(
        is_valid_skin_dimensions(img.width(), img.height()),
        "Skin images must be 64x64 or 64x32 pixel PNG files (got {}x{})",
        img.width(),
        img.height()
    );
    Ok(img)
}

pub fn is_valid_cape_dimensions(width: u32, height: u32) -> bool {
    width >= 64
        && height >= 32
        && width <= 1024
        && height <= 512
        && width.is_multiple_of(64)
        && height.is_multiple_of(32)
}

pub fn load_cape_image(path: &Path) -> Result<RgbaImage> {
    let bytes = read_bounded_png_file(path, MAX_CAPE_BYTES, "cape")?;
    decode_cape_bytes(&bytes).with_context(|| format!("Read cape {}", path.display()))
}

pub fn decode_cape_bytes(bytes: &[u8]) -> Result<RgbaImage> {
    let img = decode_png(bytes, MAX_CAPE_BYTES, 1024, 512, "Cape")?;
    ensure!(
        is_valid_cape_dimensions(img.width(), img.height()),
        "Cape images must use 64x32 proportions (got {}x{})",
        img.width(),
        img.height()
    );
    Ok(img)
}

fn decode_png(
    bytes: &[u8],
    size_limit: u64,
    width: u32,
    height: u32,
    kind: &str,
) -> Result<RgbaImage> {
    ensure!(
        bytes.len() as u64 <= size_limit,
        "{kind} PNG exceeds the size limit"
    );
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(width);
    limits.max_image_height = Some(height);
    reader.limits(limits);
    Ok(reader
        .decode()
        .with_context(|| format!("{kind} file is not a valid PNG of the supported size"))?
        .to_rgba8())
}

fn read_bounded_png_file(path: &Path, limit: u64, kind: &str) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("Inspect {kind} {}", path.display()))?;
    ensure!(
        metadata.is_file() && !metadata.is_symlink(),
        "Expected a regular local {kind} PNG file"
    );
    ensure!(
        metadata.len() <= limit,
        "The {kind} file exceeds the {} MiB size limit",
        limit / (1024 * 1024)
    );
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        (bytes.len() as u64) <= limit,
        "The {kind} file exceeds the {} MiB size limit",
        limit / (1024 * 1024)
    );
    Ok(bytes)
}

fn set_alpha_region(image: &mut RgbaImage, left: u32, top: u32, width: u32, height: u32, alpha: u8) {
    for y in top..(top + height) {
        for x in left..(left + width) {
            let p = image.get_pixel_mut(x, y);
            p[3] = alpha;
        }
    }
}

fn do_notch_transparency_hack(image: &mut RgbaImage) {
    for y in 0..32 {
        for x in 32..64 {
            if image.get_pixel(x, y)[3] < 128 {
                return;
            }
        }
    }
    set_alpha_region(image, 32, 0, 32, 32, 0);
}

/// Converts legacy 64x32 skins into normalized 64x64 skins and fixes opaque/legacy alpha regions.
pub fn improve_skin(skin: &RgbaImage) -> RgbaImage {
    let width = skin.width();
    let height = skin.height();
    if width != 64 || (height != 32 && height != 64) {
        return skin.clone();
    }

    let mut out = if height == 32 {
        let mut expanded = RgbaImage::from_pixel(64, 64, Rgba([0, 0, 0, 0]));
        for y in 0..32 {
            for x in 0..64 {
                expanded.put_pixel(x, y, *skin.get_pixel(x, y));
            }
        }

        const LEGACY_FACES: [(i32, i32, i32, i32, u32, u32); 12] = [
            (4, 16, 16, 32, 4, 4),
            (8, 16, 16, 32, 4, 4),
            (0, 20, 24, 32, 4, 12),
            (4, 20, 16, 32, 4, 12),
            (8, 20, 8, 32, 4, 12),
            (12, 20, 16, 32, 4, 12),
            (44, 16, -8, 32, 4, 4),
            (48, 16, -8, 32, 4, 4),
            (40, 20, 0, 32, 4, 12),
            (44, 20, -8, 32, 4, 12),
            (48, 20, -16, 32, 4, 12),
            (52, 20, -8, 32, 4, 12),
        ];

        for &(sx, sy, ox, oy, w, h) in &LEGACY_FACES {
            for py in 0..h {
                for px in 0..w {
                    let src = *expanded.get_pixel((sx as u32) + px, (sy as u32) + py);
                    let mirrored_x = w - 1 - px;
                    let dx = (sx + ox) as u32 + mirrored_x;
                    let dy = (sy + oy) as u32 + py;
                    composite_pixel(&mut expanded, dx, dy, src);
                }
            }
        }

        do_notch_transparency_hack(&mut expanded);
        expanded
    } else {
        skin.clone()
    };

    const OPAQUE_PARTS: [(u32, u32, u32, u32); 3] =
        [(0, 0, 32, 16), (0, 16, 64, 16), (16, 48, 32, 16)];
    for &(left, top, w, h) in &OPAQUE_PARTS {
        set_alpha_region(&mut out, left, top, w, h, 255);
    }
    out
}

pub fn composite_pixel(dst: &mut RgbaImage, dx: u32, dy: u32, src: Rgba<u8>) {
    if dx >= dst.width() || dy >= dst.height() || src[3] == 0 {
        return;
    }
    if src[3] == 255 {
        dst.put_pixel(dx, dy, src);
        return;
    }
    let bg = *dst.get_pixel(dx, dy);
    if bg[3] == 0 {
        dst.put_pixel(dx, dy, src);
        return;
    }
    let sa = f32::from(src[3]) / 255.0;
    let ba = f32::from(bg[3]) / 255.0;
    let out_a = sa + ba * (1.0 - sa);
    if out_a <= 0.0 {
        dst.put_pixel(dx, dy, Rgba([0, 0, 0, 0]));
        return;
    }
    let blend = |sc: u8, bc: u8| -> u8 {
        let num = f32::from(sc) * sa + f32::from(bc) * ba * (1.0 - sa);
        (num / out_a).round().clamp(0.0, 255.0) as u8
    };
    dst.put_pixel(
        dx,
        dy,
        Rgba([
            blend(src[0], bg[0]),
            blend(src[1], bg[1]),
            blend(src[2], bg[2]),
            (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
        ]),
    );
}

fn blit_region(
    dst: &mut RgbaImage,
    [dx, dy]: [u32; 2],
    src: &RgbaImage,
    [sx, sy]: [u32; 2],
    [width, height]: [u32; 2],
) {
    for py in 0..height {
        for px in 0..width {
            if sx + px < src.width() && sy + py < src.height() {
                composite_pixel(dst, dx + px, dy + py, *src.get_pixel(sx + px, sy + py));
            }
        }
    }
}

/// Generates the 36x36 front+back 2D skin preview matching upstream `SkinModel.cpp`.
pub fn generate_preview(texture: &RgbaImage, model: SkinArmModel) -> RgbaImage {
    let mut preview = RgbaImage::from_pixel(36, 36, Rgba([0, 0, 0, 0]));
    let slim = model.is_slim();
    let arm_w = if slim { 3 } else { 4 };
    let arm_x = if slim { 1 } else { 0 };

    // Front view
    blit_region(&mut preview, [4, 2], texture, [8, 8], [8, 8]);
    blit_region(&mut preview, [4, 2], texture, [40, 8], [8, 8]);
    blit_region(&mut preview, [4, 10], texture, [20, 20], [8, 12]);
    blit_region(&mut preview, [4, 10], texture, [20, 36], [8, 12]);
    blit_region(&mut preview, [4, 22], texture, [4, 20], [4, 12]);
    blit_region(&mut preview, [4, 22], texture, [4, 36], [4, 12]);
    blit_region(&mut preview, [8, 22], texture, [20, 52], [4, 12]);
    blit_region(&mut preview, [8, 22], texture, [4, 52], [4, 12]);
    blit_region(&mut preview, [arm_x, 10], texture, [44, 20], [arm_w, 12]);
    blit_region(&mut preview, [arm_x, 10], texture, [44, 36], [arm_w, 12]);
    blit_region(&mut preview, [12, 10], texture, [36, 52], [arm_w, 12]);
    blit_region(&mut preview, [12, 10], texture, [52, 52], [arm_w, 12]);

    // Back view
    blit_region(&mut preview, [24, 2], texture, [24, 8], [8, 8]);
    blit_region(&mut preview, [24, 2], texture, [56, 8], [8, 8]);
    blit_region(&mut preview, [24, 10], texture, [32, 20], [8, 12]);
    blit_region(&mut preview, [24, 10], texture, [32, 36], [8, 12]);
    blit_region(&mut preview, [24, 22], texture, [12, 20], [4, 12]);
    blit_region(&mut preview, [24, 22], texture, [12, 36], [4, 12]);
    blit_region(&mut preview, [28, 22], texture, [28, 52], [4, 12]);
    blit_region(&mut preview, [28, 22], texture, [12, 52], [4, 12]);
    blit_region(&mut preview, [arm_x + 20, 10], texture, [48 + arm_w, 20], [arm_w, 12]);
    blit_region(&mut preview, [arm_x + 20, 10], texture, [48 + arm_w, 36], [arm_w, 12]);
    blit_region(&mut preview, [32, 10], texture, [40 + arm_w, 52], [arm_w, 12]);
    blit_region(&mut preview, [32, 10], texture, [56 + arm_w, 52], [arm_w, 12]);

    preview
}

/// Generates the 8x8 front head + hat overlay icon matching `MinecraftAccount::getFace`.
pub fn generate_face(texture: &RgbaImage) -> RgbaImage {
    let mut face = RgbaImage::from_pixel(8, 8, Rgba([0, 0, 0, 0]));
    blit_region(&mut face, [0, 0], texture, [8, 8], [8, 8]);
    blit_region(&mut face, [0, 0], texture, [40, 8], [8, 8]);
    face
}

/// Generates the 2D cape or elytra preview matching upstream `SkinManageDialog.cpp`.
pub fn generate_cape_preview(cape: &RgbaImage, elytra: bool) -> RgbaImage {
    let sx = (cape.width() / 64).max(1);
    let sy = (cape.height() / 32).max(1);
    if elytra {
        let wing_x = 34 * sx;
        let wing_y = 2 * sy;
        let wing_w = (12 * sx).min(cape.width().saturating_sub(wing_x));
        let wing_h = (20 * sy).min(cape.height().saturating_sub(wing_y));
        if wing_w == 0 || wing_h == 0 {
            return RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 0]));
        }
        let mut out = RgbaImage::from_pixel(wing_w * 2 + sx, wing_h + 14 * sy, Rgba([0, 0, 0, 0]));
        blit_region(&mut out, [0, 7 * sy], cape, [wing_x, wing_y], [wing_w, wing_h]);
        for py in 0..wing_h {
            for px in 0..wing_w {
                let pixel = *cape.get_pixel(wing_x + (wing_w - 1 - px), wing_y + py);
                composite_pixel(&mut out, wing_w + sx + px, 7 * sy + py, pixel);
            }
        }
        out
    } else {
        let crop_w = (10 * sx).min(cape.width().saturating_sub(sx));
        let crop_h = (16 * sy).min(cape.height().saturating_sub(sy));
        if crop_w == 0 || crop_h == 0 {
            return RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 0]));
        }
        let mut out = RgbaImage::from_pixel(crop_w, crop_h, Rgba([0, 0, 0, 0]));
        blit_region(&mut out, [0, 0], cape, [sx, sy], [crop_w, crop_h]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_legacy_64x32_skins_and_applies_notch_hack() {
        // Construct a legacy 64x32 skin with opaque unused overlay (32..64, 0..32)
        // and distinct pixels on right leg & right arm to verify mirrored limb copies.
        let mut legacy = RgbaImage::from_pixel(64, 32, Rgba([10, 20, 30, 255]));
        legacy.put_pixel(4, 20, Rgba([200, 10, 10, 255]));
        legacy.put_pixel(44, 20, Rgba([10, 200, 10, 255]));

        let improved = improve_skin(&legacy);
        assert_eq!((improved.width(), improved.height()), (64, 64));
        // Notch hack cleared solid opaque alpha in hat overlay (32..64, 0..32)
        assert_eq!(improved.get_pixel(40, 8)[3], 0);
        // Mirrored right leg front pixel (4, 20) copied to left leg (23, 52)
        assert_eq!(improved.get_pixel(23, 52), &Rgba([200, 10, 10, 255]));
        // Mirrored right arm front pixel (44, 20) copied to left arm (39, 52)
        assert_eq!(improved.get_pixel(39, 52), &Rgba([10, 200, 10, 255]));
        // Base face region alpha forced opaque
        assert_eq!(improved.get_pixel(8, 8)[3], 255);
    }

    #[test]
    fn preview_and_face_respect_slim_arms_and_overlay_alpha() {
        let mut skin = RgbaImage::from_pixel(64, 64, Rgba([0, 0, 0, 0]));
        skin.put_pixel(8, 8, Rgba([50, 60, 70, 255]));
        skin.put_pixel(40, 8, Rgba([250, 200, 100, 128]));
        skin.put_pixel(47, 20, Rgba([0, 255, 0, 255])); // 4th right arm column, classic only
        skin.put_pixel(39, 52, Rgba([255, 0, 0, 255])); // 4th left arm column, classic only

        let improved = improve_skin(&skin);
        let face = generate_face(&improved);
        assert_eq!((face.width(), face.height()), (8, 8));
        assert!(face.get_pixel(0, 0)[0] > 50);

        let classic = generate_preview(&improved, SkinArmModel::Classic);
        let slim = generate_preview(&improved, SkinArmModel::Slim);
        assert_eq!((classic.width(), classic.height()), (36, 36));
        assert_eq!(classic.get_pixel(3, 10), &Rgba([0, 255, 0, 255]));
        assert_eq!(classic.get_pixel(15, 10), &Rgba([255, 0, 0, 255]));
        assert_eq!(slim.get_pixel(0, 10), &Rgba([0, 0, 0, 0]));
        assert_eq!(slim.get_pixel(3, 10), &Rgba([0, 0, 0, 255]));
        assert_eq!(slim.get_pixel(15, 10), &Rgba([0, 0, 0, 0]));
    }

    #[test]
    fn cape_preview_crops_cape_and_mirrors_elytra() {
        let mut cape = RgbaImage::from_pixel(64, 32, Rgba([10, 10, 10, 255]));
        cape.put_pixel(1, 1, Rgba([100, 150, 200, 255]));
        cape.put_pixel(34, 2, Rgba([220, 40, 40, 255]));

        let standard = generate_cape_preview(&cape, false);
        assert_eq!((standard.width(), standard.height()), (10, 16));
        assert_eq!(standard.get_pixel(0, 0), &Rgba([100, 150, 200, 255]));

        let elytra = generate_cape_preview(&cape, true);
        assert_eq!((elytra.width(), elytra.height()), (25, 34));
        assert_eq!(elytra.get_pixel(0, 7), &Rgba([220, 40, 40, 255]));
        assert_eq!(elytra.get_pixel(24, 7), &Rgba([220, 40, 40, 255]));
    }
}
