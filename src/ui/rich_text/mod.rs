mod parser;
mod renderer;
mod style;
#[cfg(test)]
mod tests;

pub use renderer::{render, render_pack_description, render_project_description};

use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;

use super::browser_ui::IconCache;

pub(crate) const MAX_RICH_TEXT_IMAGES: usize = 128;
const MAX_RICH_TEXT_IMAGE_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_IMAGE_WORKERS: usize = 6;
const MAX_IMAGE_SIDE: u32 = 1_200;
const MAX_RASTER_INPUT_SIDE: u32 = 16_384;
const MAX_RASTER_DECODE_BYTES: u64 = 128 * 1024 * 1024;
const FAILED_IMAGE_RETRY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ImageDimensions {
    width: Option<f32>,
    height: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InlineSpan {
    Text(String),
    Bold(String),
    Italic(String),
    BoldItalic(String),
    Code(String),
    Link { text: String, url: String },
    Styled { text: String, url: Option<String>, style: Box<style::InlineStyle> },
    Image { alt: String, url: String, link_url: Option<String>, dimensions: ImageDimensions },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading { level: u8, spans: Vec<InlineSpan>, alignment: style::Alignment },
    Paragraph { spans: Vec<InlineSpan>, alignment: style::Alignment },
    Image {
        url: String,
        alt: String,
        link_url: Option<String>,
        alignment: style::Alignment,
        dimensions: ImageDimensions,
    },
    Quote { lines: Vec<Vec<InlineSpan>> },
    List { ordered: bool, items: Vec<Vec<InlineSpan>> },
    Table { headers: Vec<Vec<InlineSpan>>, rows: Vec<Vec<Vec<InlineSpan>>> },
    Code { language: Option<String>, code: String },
    Separator,
    Collapsible { summary: String, content: Vec<Block> },
    Video { url: String, title: String },
}

#[derive(Clone)]
pub enum ImageStatus {
    Ready(egui::TextureHandle),
    Loading,
    Failed,
}

struct CachedImage {
    status: ImageStatus,
    retry_after: Option<Instant>,
    bytes: usize,
}

/// Bounded LRU cache for rich-text remote image textures and load states.
pub(crate) struct LruImageCache {
    inner: IconCache<String, CachedImage>,
    bytes: usize,
    generation: u64,
}

impl Default for LruImageCache {
    fn default() -> Self {
        Self::new(MAX_RICH_TEXT_IMAGES)
    }
}

impl LruImageCache {
    /// Creates an image cache holding at most `capacity` entries.
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            inner: IconCache::new(capacity),
            bytes: 0,
            generation: 0,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.inner.len()
    }

    pub(crate) fn get(&mut self, url: &str) -> Option<&ImageStatus> {
        self.get_at(url, Instant::now())
    }

    fn get_at(&mut self, url: &str, now: Instant) -> Option<&ImageStatus> {
        if self.inner.peek(url).and_then(|entry| entry.retry_after).is_some_and(|retry| now >= retry) {
            self.remove(url);
            return None;
        }
        self.inner.get(url).map(|entry| &entry.status)
    }

    pub(crate) fn remove(&mut self, url: &str) -> Option<ImageStatus> {
        let entry = self.inner.remove(url)?;
        self.bytes -= entry.bytes;
        Some(entry.status)
    }

    /// Inserts or updates `url` while enforcing `len() <= capacity`, evicting
    /// non-loading entries before falling back to oldest overall.
    pub(crate) fn insert(&mut self, url: String, status: ImageStatus) -> Option<ImageStatus> {
        self.insert_at(url, status, Instant::now())
    }

    fn insert_at(&mut self, url: String, status: ImageStatus, now: Instant) -> Option<ImageStatus> {
        if self.inner.capacity() == 0 {
            return None;
        }
        let (status, bytes) = match status {
            ImageStatus::Ready(texture) => {
                let bytes = texture.byte_size();
                if bytes <= MAX_RICH_TEXT_IMAGE_BYTES {
                    (ImageStatus::Ready(texture), bytes)
                } else {
                    (ImageStatus::Failed, 0)
                }
            }
            status => (status, 0),
        };
        let old = self.remove(&url);
        loop {
            let over_size = self.bytes + bytes > MAX_RICH_TEXT_IMAGE_BYTES;
            if !over_size && self.len() < self.inner.capacity() {
                break;
            }
            let Some(evicted) = self.inner.remove_oldest(|entry| {
                if over_size {
                    entry.bytes == 0
                } else {
                    matches!(entry.status, ImageStatus::Loading)
                }
            }) else {
                break;
            };
            self.bytes -= evicted.bytes;
        }
        let retry_after = matches!(status, ImageStatus::Failed).then(|| now + FAILED_IMAGE_RETRY);
        self.inner.insert(url, CachedImage { status, retry_after, bytes });
        self.bytes += bytes;
        old
    }
}

static ACTIVE_IMAGE_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// RAII guard that releases a worker pool slot when an image fetch thread exits.
struct WorkerSlotGuard<'a>(&'a AtomicUsize);

impl Drop for WorkerSlotGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Attempts to acquire one of the `MAX_IMAGE_WORKERS` concurrent fetch slots.
fn try_acquire_worker_slot(active: &AtomicUsize) -> Option<WorkerSlotGuard<'_>> {
    let mut current = active.load(Ordering::Acquire);
    while current < MAX_IMAGE_WORKERS {
        match active.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Some(WorkerSlotGuard(active)),
            Err(actual) => current = actual,
        }
    }
    None
}

static IMAGE_CACHE: OnceLock<Mutex<LruImageCache>> = OnceLock::new();

fn image_cache() -> &'static Mutex<LruImageCache> {
    IMAGE_CACHE.get_or_init(|| Mutex::new(LruImageCache::default()))
}

pub(super) fn clear_image_cache() {
    let mut cache = image_cache().lock().unwrap_or_else(|error| error.into_inner());
    cache.inner = IconCache::new(MAX_RICH_TEXT_IMAGES);
    cache.bytes = 0;
    cache.generation = cache.generation.wrapping_add(1);
}

fn get_or_load_image(ctx: &egui::Context, url: &str, visible: bool) -> ImageStatus {
    let mut cache = image_cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !visible {
        return cache.inner.peek(url).map_or(ImageStatus::Loading, |entry| entry.status.clone());
    }
    if let Some(status) = cache.get(url) {
        return status.clone();
    }

    let Some(slot) = try_acquire_worker_slot(&ACTIVE_IMAGE_WORKERS) else {
        ctx.request_repaint_after(Duration::from_millis(80));
        return ImageStatus::Loading;
    };

    cache.insert(url.to_owned(), ImageStatus::Loading);
    let generation = cache.generation;
    let ctx_worker = ctx.clone();
    let url_owned = url.to_owned();

    if std::thread::Builder::new()
        .name("rich-text-img".into())
        .spawn(move || {
            let _slot = slot;
            let handle = fetch_and_decode_image(&ctx_worker, &url_owned);
            let status = match handle {
                Some(h) => ImageStatus::Ready(h),
                None => ImageStatus::Failed,
            };
            let mut cache = image_cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if cache.generation == generation && matches!(cache.get(&url_owned), Some(ImageStatus::Loading)) {
                cache.insert(url_owned, status);
            }
            ctx_worker.request_repaint();
        })
        .is_err()
    {
        cache.remove(url);
        ctx.request_repaint_after(Duration::from_millis(80));
    }

    ImageStatus::Loading
}

fn fetch_and_decode_image(ctx: &egui::Context, url: &str) -> Option<egui::TextureHandle> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return None;
    }

    let client = crate::system::http::asset_client().ok()?;

    let request = client
        .get(url)
        .header(
            reqwest::header::ACCEPT,
            "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        );
    let max_side = ctx.input(|input| input.max_texture_side.min(MAX_IMAGE_SIDE as usize)) as u32;
    if max_side == 0 {
        return None;
    }

    use crate::system::http_cache::{self, Family, ARTWORK_MODE};
    let color_image = http_cache::request(Family::Artwork, request, 16 * 1024 * 1024, ARTWORK_MODE, None,
        http_cache::success, |bytes| {
            decode_raster_image(bytes, max_side).or_else(|| {
                bytes.windows(4).any(|window| window == b"<svg").then(|| rasterize_svg_image(bytes, max_side)).flatten()
            }).ok_or_else(|| anyhow::anyhow!("Unsupported remote image"))
        }).ok()?;
    Some(ctx.load_texture(url, color_image, egui::TextureOptions::LINEAR))
}

fn fit_image_size(width: f64, height: f64, max_side: u32) -> [u32; 2] {
    let scale = (f64::from(max_side) / width.max(height)).min(1.0);
    [width, height].map(|side| ((side * scale).round() as u32).clamp(1, max_side))
}

fn decode_raster_image(bytes: &[u8], max_side: u32) -> Option<egui::ColorImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_RASTER_INPUT_SIDE);
    limits.max_image_height = Some(MAX_RASTER_INPUT_SIDE);
    limits.max_alloc = Some(MAX_RASTER_DECODE_BYTES);
    reader.limits(limits);
    let mut image = reader.decode().ok()?;
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return None;
    }
    let [target_width, target_height] = fit_image_size(width.into(), height.into(), max_side);
    if (target_width, target_height) != (width, height) {
        image = image.resize_exact(target_width, target_height, image::imageops::FilterType::Triangle);
    }
    let rgba = image.into_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [target_width as usize, target_height as usize],
        rgba.as_raw(),
    ))
}

fn rasterize_svg_image(bytes: &[u8], max_side: u32) -> Option<egui::ColorImage> {
    let svg_options = resvg::usvg::Options {
        font_family: "sans-serif".to_owned(),
        fontdb: svg_fontdb(),
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_data(bytes, &svg_options).ok()?;
    let size = tree.size();
    let [target_w, target_h] = fit_image_size(size.width().into(), size.height().into(), max_side);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(target_w, target_h)?;
    let sx = target_w as f32 / size.width();
    let sy = target_h as f32 / size.height();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(sx, sy),
        &mut pixmap.as_mut(),
    );
    Some(egui::ColorImage::from_rgba_premultiplied(
        [pixmap.width() as usize, pixmap.height() as usize],
        pixmap.data(),
    ))
}

pub(in crate::ui) fn svg_fontdb() -> Arc<resvg::usvg::fontdb::Database> {
    static FONTDB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    Arc::clone(FONTDB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        for family in [
            "Verdana",
            "Segoe UI",
            "DejaVu Sans",
            "Liberation Sans",
            "Arial",
            "Helvetica",
            "Noto Sans",
        ] {
            if db.faces().any(|f| f.families.iter().any(|(name, _)| name.eq_ignore_ascii_case(family))) {
                db.set_sans_serif_family(family);
                break;
            }
        }
        Arc::new(db)
    }))
}

