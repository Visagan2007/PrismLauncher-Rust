mod parser;
mod renderer;
#[cfg(test)]
mod tests;

pub use renderer::render;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use eframe::egui;

use super::browser_ui::IconCache;

pub(crate) const MAX_RICH_TEXT_IMAGES: usize = 128;
pub(crate) const MAX_IMAGE_WORKERS: usize = 6;

#[derive(Debug, Clone, PartialEq)]
pub enum InlineSpan {
    Text(String),
    Bold(String),
    Italic(String),
    BoldItalic(String),
    Code(String),
    Link { text: String, url: String },
    Image { alt: String, url: String, link_url: Option<String> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading { level: u8, spans: Vec<InlineSpan> },
    Paragraph { spans: Vec<InlineSpan>, centered: bool },
    Image { url: String, alt: String, link_url: Option<String>, centered: bool },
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

/// Bounded LRU cache for rich-text remote image textures and load states.
pub(crate) struct LruImageCache {
    inner: IconCache<String, ImageStatus>,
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
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.inner.len()
    }

    pub(crate) fn get(&mut self, url: &str) -> Option<&ImageStatus> {
        self.inner.get(url)
    }

    pub(crate) fn get_mut(&mut self, url: &str) -> Option<&mut ImageStatus> {
        self.inner.get_mut(url)
    }

    pub(crate) fn remove(&mut self, url: &str) -> Option<ImageStatus> {
        self.inner.remove(url)
    }

    /// Inserts or updates `url` while enforcing `len() <= capacity`, evicting
    /// non-loading entries before falling back to oldest overall.
    pub(crate) fn insert(&mut self, url: String, status: ImageStatus) -> Option<ImageStatus> {
        if self.inner.capacity() > 0 && !self.inner.contains_key(&url) {
            while self.len() >= self.inner.capacity() {
                if !self
                    .inner
                    .evict_oldest(|existing| matches!(existing, ImageStatus::Loading))
                {
                    break;
                }
            }
        }
        self.inner.insert(url, status)
    }
}

static ACTIVE_IMAGE_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// RAII guard that releases a worker pool slot when an image fetch thread exits.
pub(crate) struct WorkerSlotGuard;

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        ACTIVE_IMAGE_WORKERS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Attempts to acquire one of the `MAX_IMAGE_WORKERS` concurrent fetch slots.
pub(crate) fn try_acquire_worker_slot() -> Option<WorkerSlotGuard> {
    let mut current = ACTIVE_IMAGE_WORKERS.load(Ordering::Acquire);
    while current < MAX_IMAGE_WORKERS {
        match ACTIVE_IMAGE_WORKERS.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Some(WorkerSlotGuard),
            Err(actual) => current = actual,
        }
    }
    None
}

static IMAGE_CACHE: OnceLock<Mutex<LruImageCache>> = OnceLock::new();

fn image_cache() -> &'static Mutex<LruImageCache> {
    IMAGE_CACHE.get_or_init(|| Mutex::new(LruImageCache::default()))
}

pub fn get_or_load_image(ctx: &egui::Context, url: &str) -> ImageStatus {
    let mut cache = image_cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(status) = cache.get(url) {
        return status.clone();
    }

    let Some(slot) = try_acquire_worker_slot() else {
        ctx.request_repaint_after(Duration::from_millis(80));
        return ImageStatus::Loading;
    };

    cache.insert(url.to_owned(), ImageStatus::Loading);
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
            if let Some(entry) = cache.get_mut(&url_owned)
                && matches!(entry, ImageStatus::Loading)
            {
                *entry = status;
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

    let response = client
        .get(url)
        .header(
            reqwest::header::ACCEPT,
            "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        )
        .send()
        .ok()?;

    if !response.status().is_success() {
        return None;
    }

    let bytes = crate::system::http::read_limited_bytes(response, 16 * 1024 * 1024, None).ok()?;

    // 1. Try decoding with `image` (PNG, JPEG, WebP)
    if let Ok(img) = image::load_from_memory(&bytes) {
        let rgba = img.to_rgba8();
        let (w, h) = (rgba.width(), rgba.height());
        if w == 0 || h == 0 {
            return None;
        }
        let (w_final, h_final, raw_pixels) = if w > 1200 {
            let h_scaled = ((h as f32 * 1200.0) / w as f32).max(1.0) as u32;
            let resized = image::imageops::resize(
                &rgba,
                1200,
                h_scaled,
                image::imageops::FilterType::Triangle,
            );
            (1200, h_scaled, resized.into_raw())
        } else {
            (w, h, rgba.into_raw())
        };

        let color_image = egui::ColorImage::from_rgba_unmultiplied(
            [w_final as usize, h_final as usize],
            &raw_pixels,
        );
        return Some(ctx.load_texture(url, color_image, egui::TextureOptions::LINEAR));
    }

    // 2. Try SVG with resvg
    if (bytes.starts_with(b"<svg") || bytes.windows(5).any(|w| w == b"<svg"))
        && let Some(color_image) = rasterize_svg_image(&bytes)
    {
        return Some(ctx.load_texture(url, color_image, egui::TextureOptions::LINEAR));
    }

    None
}

fn rasterize_svg_image(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut svg_options = resvg::usvg::Options::default();
    svg_options.font_family = "sans-serif".to_owned();
    svg_options.fontdb = svg_fontdb();
    let tree = resvg::usvg::Tree::from_data(bytes, &svg_options).ok()?;
    let size = tree.size();
    let (w, h) = (size.width().max(1.0) as u32, size.height().max(1.0) as u32);
    let (target_w, target_h) = if w > 1200 {
        (1200, ((h as f32 * 1200.0) / w as f32).max(1.0) as u32)
    } else {
        (w, h)
    };
    let mut pixmap = resvg::tiny_skia::Pixmap::new(target_w, target_h)?;
    let sx = target_w as f32 / size.width();
    let sy = target_h as f32 / size.height();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(sx, sy),
        &mut pixmap.as_mut(),
    );
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [pixmap.width() as usize, pixmap.height() as usize],
        pixmap.data(),
    ))
}

fn svg_fontdb() -> Arc<resvg::usvg::fontdb::Database> {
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

