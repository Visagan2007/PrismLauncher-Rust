#![allow(clippy::collapsible_if)]

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use eframe::egui::{self, Color32, Margin, RichText, Stroke, Ui};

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
#[allow(clippy::enum_variant_names)]
pub enum Block {
    Heading { level: u8, spans: Vec<InlineSpan> },
    Paragraph { spans: Vec<InlineSpan>, centered: bool },
    Image { url: String, alt: String, link_url: Option<String>, centered: bool },
    Blockquote { lines: Vec<Vec<InlineSpan>> },
    List { ordered: bool, items: Vec<Vec<InlineSpan>> },
    Table { headers: Vec<Vec<InlineSpan>>, rows: Vec<Vec<Vec<InlineSpan>>> },
    CodeBlock { language: Option<String>, code: String },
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

static IMAGE_CACHE: OnceLock<Mutex<HashMap<String, ImageStatus>>> = OnceLock::new();

fn image_cache() -> &'static Mutex<HashMap<String, ImageStatus>> {
    IMAGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn get_or_load_image(ctx: &egui::Context, url: &str) -> ImageStatus {
    let mut cache = image_cache().lock().unwrap();
    if let Some(status) = cache.get(url) {
        return status.clone();
    }

    cache.insert(url.to_owned(), ImageStatus::Loading);
    let ctx = ctx.clone();
    let url_owned = url.to_owned();

    std::thread::spawn(move || {
        let handle = fetch_and_decode_image(&ctx, &url_owned);
        let mut cache = image_cache().lock().unwrap();
        match handle {
            Some(h) => {
                cache.insert(url_owned, ImageStatus::Ready(h));
            }
            None => {
                cache.insert(url_owned, ImageStatus::Failed);
            }
        }
        ctx.request_repaint();
    });

    ImageStatus::Loading
}

fn fetch_and_decode_image(ctx: &egui::Context, url: &str) -> Option<egui::TextureHandle> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return None;
    }

    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .ok()?;

    let response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "PrismLauncher/1.0 (Rust)")
        .header(
            reqwest::header::ACCEPT,
            "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        )
        .send()
        .ok()?;

    if !response.status().is_success() {
        return None;
    }

    let bytes = response.bytes().ok()?;
    if bytes.len() > 16 * 1024 * 1024 {
        return None;
    }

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
    if bytes.starts_with(b"<svg") || bytes.windows(5).any(|w| w == b"<svg") {
        let svg_options = resvg::usvg::Options::default();
        if let Ok(tree) = resvg::usvg::Tree::from_data(&bytes, &svg_options) {
            let size = tree.size();
            let (w, h) = (size.width().max(1.0) as u32, size.height().max(1.0) as u32);
            let (target_w, target_h) = if w > 1200 {
                (1200, ((h as f32 * 1200.0) / w as f32).max(1.0) as u32)
            } else {
                (w, h)
            };
            if let Some(mut pixmap) = resvg::tiny_skia::Pixmap::new(target_w, target_h) {
                let sx = target_w as f32 / size.width();
                let sy = target_h as f32 / size.height();
                resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(sx, sy), &mut pixmap.as_mut());
                let color_image = egui::ColorImage::from_rgba_unmultiplied(
                    [pixmap.width() as usize, pixmap.height() as usize],
                    pixmap.data(),
                );
                return Some(ctx.load_texture(url, color_image, egui::TextureOptions::LINEAR));
            }
        }
    }

    None
}

pub fn render(ui: &mut Ui, input: &str) {
    let blocks = parse(input);
    render_blocks(ui, &blocks);
}

pub fn render_blocks(ui: &mut Ui, blocks: &[Block]) {
    for block in blocks {
        render_block(ui, block);
    }
}

pub fn render_block(ui: &mut Ui, block: &Block) {
    match block {
        Block::Heading { level, spans } => {
            ui.add_space(match level {
                1 => 8.0,
                2 => 6.0,
                3 => 4.0,
                _ => 2.0,
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for span in spans {
                    match span {
                        InlineSpan::Link { text, url } => {
                            let text = RichText::new(text)
                                .size(heading_size(*level))
                                .strong();
                            ui.hyperlink_to(text, url);
                        }
                        _ => {
                            let text = RichText::new(span_text(span))
                                .size(heading_size(*level))
                                .strong();
                            ui.label(text);
                        }
                    }
                }
            });
            ui.add_space(match level {
                1 => 4.0,
                2 => 3.0,
                _ => 1.0,
            });
        }
        Block::Image { url, alt, link_url, centered } => {
            render_image(ui, url, alt, link_url.as_deref(), *centered);
        }
        Block::Paragraph { spans, centered } => {
            if spans.is_empty() {
                ui.add_space(3.0);
                return;
            }
            render_spans_flow(ui, spans, *centered);
        }
        Block::Blockquote { lines } => {
            let quote_color = Color32::from_rgb(56, 149, 131);
            egui::Frame::NONE
                .stroke(Stroke::new(3.0_f32, quote_color))
                .inner_margin(Margin {
                    left: 10,
                    right: 4,
                    top: 2,
                    bottom: 2,
                })
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        for line in lines {
                            render_spans_flow(ui, line, false);
                        }
                    });
                });
        }
        Block::List { ordered, items } => {
            ui.vertical(|ui| {
                for (idx, item) in items.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let bullet = if *ordered {
                            format!("{}.", idx + 1)
                        } else {
                            "•".to_owned()
                        };
                        ui.label(RichText::new(bullet).color(Color32::from_rgb(56, 149, 131)).strong());
                        render_spans_flow(ui, item, false);
                    });
                }
            });
        }
        Block::Table { headers, rows } => {
            egui::Grid::new(ui.next_auto_id())
                .striped(true)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    if !headers.is_empty() {
                        for header in headers {
                            ui.horizontal(|ui| {
                                for span in header {
                                    ui.strong(span_text(span));
                                }
                            });
                        }
                        ui.end_row();
                    }
                    for row in rows {
                        for cell in row {
                            ui.horizontal(|ui| {
                                render_spans_flow(ui, cell, false);
                            });
                        }
                        ui.end_row();
                    }
                });
        }
        Block::CodeBlock { code, .. } => {
            egui::Frame::canvas(ui.style())
                .fill(ui.visuals().extreme_bg_color)
                .corner_radius(4)
                .inner_margin(8)
                .show(ui, |ui| {
                    ui.monospace(code);
                });
        }
        Block::Separator => {
            ui.add_space(3.0);
            ui.separator();
            ui.add_space(3.0);
        }
        Block::Collapsible { summary, content } => {
            egui::CollapsingHeader::new(RichText::new(summary).strong())
                .default_open(false)
                .show(ui, |ui| {
                    render_blocks(ui, content);
                });
        }
        Block::Video { url, title } => {
            egui::Frame::canvas(ui.style())
                .fill(ui.visuals().extreme_bg_color)
                .corner_radius(4)
                .inner_margin(6)
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(60, 60, 60)))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("▶").color(Color32::from_rgb(230, 40, 40)).size(16.0));
                        ui.hyperlink_to(format!("{} ↗", title), url);
                    });
                });
        }
    }
}

fn heading_size(level: u8) -> f32 {
    match level {
        1 => 20.0,
        2 => 17.0,
        3 => 15.0,
        4 => 13.5,
        5 => 12.5,
        _ => 12.0,
    }
}

fn span_text(span: &InlineSpan) -> &str {
    match span {
        InlineSpan::Text(s)
        | InlineSpan::Bold(s)
        | InlineSpan::Italic(s)
        | InlineSpan::BoldItalic(s)
        | InlineSpan::Code(s)
        | InlineSpan::Link { text: s, .. } => s,
        InlineSpan::Image { alt, .. } => alt,
    }
}

pub fn render_image(
    ui: &mut Ui,
    url: &str,
    alt: &str,
    link_url: Option<&str>,
    centered: bool,
) {
    if url.trim().is_empty() {
        return;
    }
    let status = get_or_load_image(ui.ctx(), url);
    match status {
        ImageStatus::Ready(texture) => {
            let tex_size = texture.size_vec2();
            let available_w = (ui.available_width() - 8.0).max(60.0);
            let display_size = if tex_size.x > available_w && tex_size.x > 0.0 {
                let scale = available_w / tex_size.x;
                egui::vec2(available_w, (tex_size.y * scale).max(1.0))
            } else {
                tex_size
            };

            let add_content = |ui: &mut Ui| {
                let img_widget = egui::Image::new((texture.id(), display_size))
                    .corner_radius(4)
                    .sense(egui::Sense::click());
                let resp = ui.add(img_widget);
                if resp.clicked() {
                    let target = link_url.unwrap_or(url);
                    ui.ctx().open_url(egui::OpenUrl::new_tab(target));
                }
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    if let Some(link) = link_url {
                        resp.on_hover_text(format!("Open {link} ↗"));
                    } else if !alt.is_empty() {
                        resp.on_hover_text(alt);
                    } else {
                        resp.on_hover_text("Click to view full image ↗");
                    }
                }
            };

            ui.add_space(2.0);
            if centered {
                ui.vertical_centered(|ui| add_content(ui));
            } else {
                add_content(ui);
            }
            ui.add_space(2.0);
        }
        ImageStatus::Loading => {
            ui.add_space(2.0);
            let add_loading = |ui: &mut Ui| {
                egui::Frame::canvas(ui.style())
                    .fill(ui.visuals().extreme_bg_color)
                    .corner_radius(4)
                    .inner_margin(Margin { left: 8, right: 8, top: 4, bottom: 4 })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            let label = if !alt.is_empty() {
                                format!("Loading {alt}…")
                            } else {
                                "Loading image…".to_owned()
                            };
                            ui.label(RichText::new(label).color(ui.visuals().weak_text_color()).size(11.5));
                        });
                    });
            };
            if centered {
                ui.vertical_centered(|ui| add_loading(ui));
            } else {
                add_loading(ui);
            }
            ui.add_space(2.0);
        }
        ImageStatus::Failed => {
            let target = link_url.unwrap_or(url);
            let label = if !alt.is_empty() {
                format!("🖼 {alt} ↗")
            } else {
                "🖼 [Image] ↗".to_owned()
            };
            if centered {
                ui.vertical_centered(|ui| {
                    ui.hyperlink_to(label, target);
                });
            } else {
                ui.hyperlink_to(label, target);
            }
        }
    }
}

fn render_spans_flow(ui: &mut Ui, spans: &[InlineSpan], centered: bool) {
    if spans.is_empty() {
        return;
    }

    if spans.len() == 1 {
        if let InlineSpan::Image { alt, url, link_url } = &spans[0] {
            render_image(ui, url, alt, link_url.as_deref(), centered);
            return;
        }
    }

    let mut idx = 0;
    while idx < spans.len() {
        if matches!(spans[idx], InlineSpan::Image { .. }) {
            let mut end = idx + 1;
            while end < spans.len() {
                let is_img_or_space = matches!(spans[end], InlineSpan::Image { .. })
                    || matches!(&spans[end], InlineSpan::Text(t) if t.trim().is_empty());
                if !is_img_or_space {
                    break;
                }
                end += 1;
            }
            while end > idx + 1 && !matches!(spans[end - 1], InlineSpan::Image { .. }) {
                end -= 1;
            }
            let image_slice = &spans[idx..end];
            let paint_images = |ui: &mut Ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    for span in image_slice {
                        if let InlineSpan::Image { alt, url, link_url } = span {
                            render_image(ui, url, alt, link_url.as_deref(), false);
                        }
                    }
                });
            };
            if centered {
                ui.vertical_centered(paint_images);
            } else {
                paint_images(ui);
            }
            idx = end;
        } else {
            let mut end = idx + 1;
            while end < spans.len() && !matches!(spans[end], InlineSpan::Image { .. }) {
                end += 1;
            }
            render_text_chunk(ui, &spans[idx..end], centered);
            idx = end;
        }
    }
}

fn render_text_chunk(ui: &mut Ui, spans: &[InlineSpan], centered: bool) {
    let add_spans = |ui: &mut Ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for span in spans {
                match span {
                    InlineSpan::Text(t) => {
                        ui.label(t);
                    }
                    InlineSpan::Bold(t) => {
                        ui.label(RichText::new(t).strong());
                    }
                    InlineSpan::Italic(t) => {
                        ui.label(RichText::new(t).italics());
                    }
                    InlineSpan::BoldItalic(t) => {
                        ui.label(RichText::new(t).strong().italics());
                    }
                    InlineSpan::Code(t) => {
                        ui.label(RichText::new(t).monospace().background_color(Color32::from_rgb(40, 40, 40)));
                    }
                    InlineSpan::Link { text, url } => {
                        ui.hyperlink_to(text, url);
                    }
                    InlineSpan::Image { .. } => {}
                }
            }
        });
    };

    if centered {
        ui.vertical_centered(|ui| add_spans(ui));
    } else {
        add_spans(ui);
    }
}

pub fn parse(input: &str) -> Vec<Block> {
    let normalized = normalize_html_input(input);
    let mut blocks = Vec::new();
    let mut lines = normalized.lines().peekable();

    while let Some(&line) = lines.peek() {
        let trimmed = line.trim();

        if trimmed.is_empty() {
            lines.next();
            continue;
        }

        // 1. Details / Summary blocks
        if trimmed.starts_with("<details") {
            lines.next();
            let mut summary = "Details".to_owned();
            let mut inner_text = String::new();
            let mut found_closing = false;

            for next_line in lines.by_ref() {
                let next_trim = next_line.trim();
                if next_trim.starts_with("<summary") {
                    let mut s = next_trim.trim_start_matches("<summary").to_owned();
                    if let Some(pos) = s.find('>') {
                        s = s[pos + 1..].to_owned();
                    }
                    if let Some(pos) = s.find("</summary>") {
                        s.truncate(pos);
                    }
                    summary = decode_html_entities(s.trim()).into_owned();
                } else if next_trim.contains("</details>") {
                    let before = next_trim.split("</details>").next().unwrap_or_default();
                    if !before.trim().is_empty() {
                        inner_text.push_str(before);
                        inner_text.push('\n');
                    }
                    found_closing = true;
                    break;
                } else {
                    inner_text.push_str(next_line);
                    inner_text.push('\n');
                }
            }
            let content = if found_closing {
                parse(&inner_text)
            } else {
                Vec::new()
            };
            blocks.push(Block::Collapsible { summary, content });
            continue;
        }

        // 2. Iframe video embeds
        if trimmed.contains("<iframe") {
            lines.next();
            let mut iframe_snippet = line.to_owned();
            while !iframe_snippet.contains("</iframe>") && !iframe_snippet.contains("/>") {
                if let Some(next_l) = lines.next() {
                    iframe_snippet.push(' ');
                    iframe_snippet.push_str(next_l);
                } else {
                    break;
                }
            }
            if let Some((url, title)) = parse_iframe_video(&iframe_snippet) {
                blocks.push(Block::Video { url, title });
            }
            continue;
        }

        // 3. Standalone Image Block
        if let Some(img_block) = try_parse_image_line(trimmed) {
            lines.next();
            blocks.push(img_block);
            continue;
        }

        // 4. Fenced code blocks
        if trimmed.starts_with("```") {
            lines.next();
            let language = trimmed.trim_start_matches('`').trim();
            let language = (!language.is_empty()).then(|| language.to_owned());
            let mut code = String::new();
            for next_line in lines.by_ref() {
                if next_line.trim().starts_with("```") {
                    break;
                }
                code.push_str(next_line);
                code.push('\n');
            }
            blocks.push(Block::CodeBlock { language, code: code.trim_end().to_owned() });
            continue;
        }

        // 5. Pre / Code HTML blocks
        if trimmed.starts_with("<pre>") {
            lines.next();
            let mut code = trimmed.trim_start_matches("<pre>").to_owned();
            if code.starts_with("<code>") {
                code = code.trim_start_matches("<code>").to_owned();
            }
            let mut full_code = code;
            full_code.push('\n');
            for next_line in lines.by_ref() {
                if next_line.contains("</pre>") {
                    let before = next_line.split("</pre>").next().unwrap_or_default();
                    let before = before.replace("</code>", "");
                    full_code.push_str(&before);
                    break;
                }
                full_code.push_str(next_line);
                full_code.push('\n');
            }
            blocks.push(Block::CodeBlock {
                language: None,
                code: decode_html_entities(full_code.trim_end()).into_owned(),
            });
            continue;
        }

        // 6. Horizontal rule
        if is_horizontal_rule(trimmed) {
            lines.next();
            blocks.push(Block::Separator);
            continue;
        }

        // 7. Tables
        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.contains('|') {
            let mut table_lines = Vec::new();
            while let Some(&tbl_line) = lines.peek() {
                let tbl_trim = tbl_line.trim();
                if tbl_trim.starts_with('|') && tbl_trim.contains('|') {
                    table_lines.push(tbl_trim);
                    lines.next();
                } else {
                    break;
                }
            }
            if let Some(table) = parse_markdown_table(&table_lines) {
                blocks.push(table);
                continue;
            }
        }

        // 8. Markdown headings: #, ##, ###, ####, #####, ######
        if trimmed.starts_with('#') {
            let hash_count = trimmed.chars().take_while(|&c| c == '#').count();
            if hash_count <= 6 {
                let rest = trimmed[hash_count..].trim();
                lines.next();
                blocks.push(Block::Heading {
                    level: hash_count as u8,
                    spans: parse_inline(rest),
                });
                continue;
            }
        }

        // 9. HTML headings: <h1>..<h6>
        if let Some((level, content)) = parse_html_heading(trimmed) {
            lines.next();
            blocks.push(Block::Heading {
                level,
                spans: parse_inline(&content),
            });
            continue;
        }

        // 10. Blockquote: >
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while let Some(&q_line) = lines.peek() {
                let q_trim = q_line.trim();
                if q_trim.starts_with('>') {
                    let text = q_trim.trim_start_matches('>').trim();
                    quote_lines.push(parse_inline(text));
                    lines.next();
                } else {
                    break;
                }
            }
            blocks.push(Block::Blockquote { lines: quote_lines });
            continue;
        }

        // 11. List items: - , * , + , or 1.
        if is_list_item(trimmed) {
            let ordered = is_ordered_list_item(trimmed);
            let mut items = Vec::new();
            while let Some(&l_line) = lines.peek() {
                let l_trim = l_line.trim();
                if (ordered && is_ordered_list_item(l_trim)) || (!ordered && is_unordered_list_item(l_trim)) {
                    let content = strip_list_prefix(l_trim);
                    items.push(parse_inline(&content));
                    lines.next();
                } else {
                    break;
                }
            }
            blocks.push(Block::List { ordered, items });
            continue;
        }

        // 12. HTML lists: <ul> or <ol>
        if trimmed.starts_with("<ul>") || trimmed.starts_with("<ol>") {
            let ordered = trimmed.starts_with("<ol>");
            let close_tag = if ordered { "</ol>" } else { "</ul>" };
            lines.next();
            let mut items = Vec::new();
            for next_line in lines.by_ref() {
                let next_trim = next_line.trim();
                if next_trim.contains(close_tag) {
                    break;
                }
                if next_trim.starts_with("<li>") {
                    let mut s = next_trim.trim_start_matches("<li>").to_owned();
                    if let Some(pos) = s.find("</li>") {
                        s.truncate(pos);
                    }
                    items.push(parse_inline(&s));
                }
            }
            blocks.push(Block::List { ordered, items });
            continue;
        }

        // 13. General paragraph
        lines.next();
        let centered = is_centered(trimmed);
        let spans = parse_inline(trimmed);
        if !spans.is_empty() {
            blocks.push(Block::Paragraph { spans, centered });
        }
    }

    blocks
}

fn is_centered(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("<center>")
        || lower.contains("</center>")
        || lower.contains("align=\"center\"")
        || lower.contains("align='center'")
        || lower.contains("align=center")
        || lower.contains("text-align:center")
        || lower.contains("text-align: center")
        || lower.contains("text-align : center")
        || lower.contains("margin-left:auto;margin-right:auto")
        || lower.contains("margin-left: auto; margin-right: auto")
        || lower.contains("margin-left:auto; margin-right:auto")
        || lower.contains("margin: auto")
        || lower.contains("margin:auto")
}

fn normalize_html_input(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut in_tag = false;
    for ch in normalized.chars() {
        if ch == '<' {
            in_tag = true;
            out.push(ch);
        } else if ch == '>' && in_tag {
            in_tag = false;
            out.push(ch);
        } else if in_tag && ch == '\n' {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    collapse_html_blocks(&out)
}

fn collapse_html_blocks(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut lines = input.lines().peekable();
    let mut in_code_block = false;

    while let Some(&line) = lines.peek() {
        let trimmed = line.trim();

        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            out.push_str(line);
            out.push('\n');
            lines.next();
            continue;
        }

        if in_code_block || trimmed.starts_with("<pre") {
            out.push_str(line);
            out.push('\n');
            lines.next();
            continue;
        }

        let lower = trimmed.to_ascii_lowercase();

        // Check if this line opens an unclosed container tag that spans multiple lines
        let opens_a = find_tag_pos(&lower, "a").is_some() && !lower.contains("</a>");
        let opens_p = (lower.starts_with("<p>")
            || lower.starts_with("<p ")
            || lower.starts_with("<p\t")
            || lower.starts_with("<p\n")
            || lower.starts_with("<p\r"))
            && !lower.contains("</p>");
        let opens_center = (lower.starts_with("<center>")
            || lower.starts_with("<center ")
            || lower.starts_with("<center\t")
            || lower.starts_with("<center\n"))
            && !lower.contains("</center>");

        if opens_a || opens_p || opens_center {
            let mut combined = line.to_owned();
            lines.next();

            let target_close = if opens_a {
                "</a>"
            } else if opens_p {
                "</p>"
            } else {
                "</center>"
            };

            while let Some(&next_l) = lines.peek() {
                let next_trim = next_l.trim();
                let next_lower = next_trim.to_ascii_lowercase();

                if (!opens_a && next_trim.is_empty())
                    || next_trim.starts_with("```")
                    || next_trim.starts_with("<pre")
                    || next_trim.starts_with('#')
                    || next_trim.starts_with("- ")
                    || next_trim.starts_with("* ")
                    || next_trim.starts_with("<h")
                    || (opens_p && (next_lower.starts_with("<p ") || next_lower.starts_with("<p>") || next_lower.starts_with("<p\n")))
                {
                    break;
                }

                combined.push(' ');
                combined.push_str(next_trim);
                lines.next();

                if next_lower.contains(target_close) {
                    break;
                }
            }

            out.push_str(&combined);
            out.push('\n');
            continue;
        }

        out.push_str(line);
        out.push('\n');
        lines.next();
    }

    out
}

fn is_tag_start(sub: &str, tag_name: &str) -> bool {
    let lower = sub.to_ascii_lowercase();
    let prefix = format!("<{tag_name}");
    if !lower.starts_with(&prefix) {
        return false;
    }
    let rest = &lower[prefix.len()..];
    rest.starts_with(' ')
        || rest.starts_with('\t')
        || rest.starts_with('\n')
        || rest.starts_with('\r')
        || rest.starts_with('>')
        || rest.starts_with('/')
}

fn find_tag_pos(lower: &str, tag_name: &str) -> Option<usize> {
    let prefix = format!("<{tag_name}");
    let mut search_from = 0;
    while let Some(pos) = lower[search_from..].find(&prefix) {
        let abs_pos = search_from + pos;
        let rest = &lower[abs_pos + prefix.len()..];
        if rest.starts_with(' ')
            || rest.starts_with('\t')
            || rest.starts_with('\n')
            || rest.starts_with('\r')
            || rest.starts_with('>')
            || rest.starts_with('/')
        {
            return Some(abs_pos);
        }
        search_from = abs_pos + prefix.len();
    }
    None
}

fn is_pure_wrapper_or_empty(s: &str) -> bool {
    strip_tags(s).trim().is_empty()
}

fn try_parse_image_line(line: &str) -> Option<Block> {
    let trimmed = line.trim();
    let centered = is_centered(trimmed);
    let lower = trimmed.to_ascii_lowercase();

    // 1. Check for <a ...><img ...></a>
    if let Some(a_pos) = find_tag_pos(&lower, "a") {
        if let Some(close_a) = lower.find("</a>") {
            let a_tag = &trimmed[a_pos..close_a + 4];
            let a_lower = &lower[a_pos..close_a + 4];
            if a_lower.contains("<img") {
                let open_a_end = a_tag.find('>')?;
                let href = extract_clean_url(extract_html_attribute(&a_tag[..open_a_end + 1], "href")?)?;
                let img_snippet = &a_tag[open_a_end + 1..];
                let img_lower = &a_lower[open_a_end + 1..];
                let img_rel_pos = find_tag_pos(img_lower, "img")?;
                let img_tag_snippet = &img_snippet[img_rel_pos..];
                let img_end = img_tag_snippet.find('>')?;
                let img_tag = &img_tag_snippet[..img_end + 1];
                let src = extract_clean_url(extract_html_attribute(img_tag, "src")?)?;
                let alt = extract_html_attribute(img_tag, "alt").unwrap_or_default();
                let before = &trimmed[..a_pos];
                let after = &trimmed[close_a + 4..];
                if is_pure_wrapper_or_empty(before) && is_pure_wrapper_or_empty(after) {
                    return Some(Block::Image {
                        url: src,
                        alt,
                        link_url: Some(href),
                        centered,
                    });
                }
            }
        }
    }

    // 2. Check for standalone <img ...>
    if let Some(img_pos) = find_tag_pos(&lower, "img") {
        let rest = &trimmed[img_pos..];
        let end = rest.find('>')?;
        let img_tag = &rest[..end + 1];
        let src = extract_clean_url(extract_html_attribute(img_tag, "src")?)?;
        let alt = extract_html_attribute(img_tag, "alt").unwrap_or_default();
        let before = &trimmed[..img_pos];
        let after = &trimmed[img_pos + end + 1..];
        if is_pure_wrapper_or_empty(before) && is_pure_wrapper_or_empty(after) {
            return Some(Block::Image {
                url: src,
                alt,
                link_url: None,
                centered,
            });
        }
    }

    // 3. Check for Markdown linked image: [![alt](img_url)](link_url)
    if let Some(pos) = trimmed.find('[') {
        let sub = &trimmed[pos..];
        if sub.len() > 1 && sub[1..].trim_start().starts_with("![") {
            if let Some((InlineSpan::Image { alt, url, link_url }, len)) = parse_md_linked_image(sub) {
                let before = &trimmed[..pos];
                let after = &trimmed[pos + len..];
                if is_pure_wrapper_or_empty(before) && is_pure_wrapper_or_empty(after) {
                    return Some(Block::Image {
                        url,
                        alt,
                        link_url,
                        centered,
                    });
                }
            }
        }
    }

    // 4. Check for Markdown standalone image: ![alt](img_url)
    if let Some(pos) = trimmed.find("![") {
        let snippet = &trimmed[pos..];
        if let Some((InlineSpan::Image { alt, url, link_url }, len)) = parse_md_image(snippet) {
            let before = &trimmed[..pos];
            let after = &trimmed[pos + len..];
            if is_pure_wrapper_or_empty(before) && is_pure_wrapper_or_empty(after) {
                return Some(Block::Image {
                    url,
                    alt,
                    link_url,
                    centered,
                });
            }
        }
    }

    None
}

fn is_horizontal_rule(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    if lower == "<hr>" || lower == "<hr/>" || lower == "<hr />" {
        return true;
    }
    let s_clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (s_clean.len() >= 3 && s_clean.chars().all(|c| c == '-'))
        || (s_clean.len() >= 3 && s_clean.chars().all(|c| c == '*'))
        || (s_clean.len() >= 3 && s_clean.chars().all(|c| c == '_'))
}

fn is_list_item(s: &str) -> bool {
    is_unordered_list_item(s) || is_ordered_list_item(s)
}

fn is_unordered_list_item(s: &str) -> bool {
    s.starts_with("- ") || s.starts_with("* ") || s.starts_with("+ ")
}

fn is_ordered_list_item(s: &str) -> bool {
    let mut parts = s.splitn(2, '.');
    if let (Some(num), Some(rest)) = (parts.next(), parts.next()) {
        num.chars().all(|c| c.is_ascii_digit()) && rest.starts_with(' ')
    } else {
        false
    }
}

fn strip_list_prefix(s: &str) -> String {
    if is_unordered_list_item(s) {
        let content = &s[2..];
        if let Some(stripped) = content.strip_prefix("[ ] ") {
            format!("☐ {stripped}")
        } else if let Some(stripped) = content.strip_prefix("[x] ").or_else(|| content.strip_prefix("[X] ")) {
            format!("☑ {stripped}")
        } else {
            content.to_owned()
        }
    } else if is_ordered_list_item(s) {
        if let Some(pos) = s.find(". ") {
            s[pos + 2..].to_owned()
        } else {
            s.to_owned()
        }
    } else {
        s.to_owned()
    }
}

fn parse_html_heading(s: &str) -> Option<(u8, String)> {
    let lower = s.to_ascii_lowercase();
    for level in 1..=6 {
        let open = format!("<h{level}");
        let close = format!("</h{level}>");
        if lower.starts_with(&open) {
            let mut content = s.to_owned();
            if let Some(pos) = content.find('>') {
                content = content[pos + 1..].to_owned();
            }
            if let Some(pos) = content.find(&close) {
                content.truncate(pos);
            }
            return Some((level, content));
        }
    }
    None
}

fn parse_iframe_video(snippet: &str) -> Option<(String, String)> {
    let src = extract_html_attribute(snippet, "src")?;
    let title = extract_html_attribute(snippet, "title")
        .unwrap_or_else(|| "Watch Video".to_owned());
    let url = if src.contains("youtube.com/embed/") {
        let vid = src.split("youtube.com/embed/").nth(1)?
            .split('?').next()?
            .split('&').next()?;
        format!("https://www.youtube.com/watch?v={vid}")
    } else if src.starts_with("//") {
        format!("https:{src}")
    } else {
        src
    };
    Some((url, title))
}

fn extract_html_attribute(tag: &str, attr: &str) -> Option<String> {
    let attr_lower = attr.to_ascii_lowercase();
    let mut rest = tag;
    while !rest.is_empty() {
        let lower_rest = rest.to_ascii_lowercase();
        let pos = lower_rest.find(&attr_lower)?;
        let after_attr = &rest[pos + attr.len()..];
        let is_start = pos == 0 || rest[..pos].ends_with(|c: char| c.is_whitespace() || c == '<');
        let trimmed_after = after_attr.trim_start();
        if is_start && trimmed_after.starts_with('=') {
            let after_eq = trimmed_after[1..].trim_start();
            if let Some(quote) = after_eq.chars().next() {
                if quote == '"' || quote == '\'' {
                    let val = &after_eq[1..];
                    if let Some(end) = val.find(quote) {
                        return Some(val[..end].to_owned());
                    }
                } else if !quote.is_whitespace() && quote != '>' {
                    let end = after_eq
                        .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
                        .unwrap_or(after_eq.len());
                    return Some(after_eq[..end].to_owned());
                }
            }
        }
        rest = &rest[pos + attr.len()..];
    }
    None
}

fn url_decode(s: &str) -> String {
    let mut result = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16) {
                result.push(byte);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            result.push(b' ');
            i += 1;
            continue;
        }
        result.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&result).into_owned()
}

fn extract_clean_url(s: String) -> Option<String> {
    let mut clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.is_empty() {
        return None;
    }

    // CurseForge and external redirectors: /linkout?remoteUrl=... or ?remoteUrl=...
    if let Some(pos) = clean.find("remoteUrl=") {
        let param_val = &clean[pos + "remoteUrl=".len()..];
        let end = param_val.find('&').unwrap_or(param_val.len());
        let target = &param_val[..end];
        let mut decoded = target.to_owned();
        for _ in 0..3 {
            if decoded.contains('%') {
                decoded = url_decode(&decoded);
            } else {
                break;
            }
        }
        clean = decoded;
    }

    if clean.starts_with("//") {
        return Some(format!("https:{clean}"));
    }

    if clean.starts_with("http://") || clean.starts_with("https://") {
        Some(clean)
    } else {
        None
    }
}

fn parse_markdown_table(lines: &[&str]) -> Option<Block> {
    if lines.len() < 2 {
        return None;
    }
    let parse_row = |row: &str| -> Vec<Vec<InlineSpan>> {
        row.trim_matches('|')
            .split('|')
            .map(|cell| parse_inline(cell.trim()))
            .collect()
    };
    let headers = parse_row(lines[0]);
    let delimiter_line = lines[1];
    let is_valid_delimiter = delimiter_line.trim_matches('|').split('|').all(|cell| {
        let c = cell.trim();
        !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')
    });
    if !is_valid_delimiter {
        return None;
    }
    let mut rows = Vec::new();
    for line in &lines[2..] {
        rows.push(parse_row(line));
    }
    Some(Block::Table { headers, rows })
}

pub fn parse_inline(input: &str) -> Vec<InlineSpan> {
    let clean = preprocess_html(input);
    let mut spans = Vec::new();
    let chars: Vec<(usize, char)> = clean.char_indices().collect();
    let mut i = 0;
    let mut buf = String::new();

    let flush_buf = |spans: &mut Vec<InlineSpan>, buf: &mut String| {
        if !buf.is_empty() {
            let decoded = decode_html_entities(buf);
            if !decoded.is_empty() {
                split_and_push_text(spans, &decoded);
            }
            buf.clear();
        }
    };

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        let sub = &clean[byte_idx..];

        // 0. Markdown Linked Image [![alt](img_url)](link_url)
        if ch == '[' && sub.len() > 1 && sub[1..].trim_start().starts_with("![") {
            if let Some((span, len)) = parse_md_linked_image(sub) {
                flush_buf(&mut spans, &mut buf);
                spans.push(span);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }

        // 1. Markdown Image ![alt](url)
        if ch == '!' && sub.starts_with("![") {
            if let Some((span, len)) = parse_md_image(sub) {
                flush_buf(&mut spans, &mut buf);
                spans.push(span);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }

        // 2. Markdown Link [text](url)
        if ch == '[' {
            if let Some((span, len)) = parse_md_link(sub) {
                flush_buf(&mut spans, &mut buf);
                spans.push(span);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }

        // 3. HTML <a> link: <a href="url">text</a>
        if ch == '<' && is_tag_start(sub, "a") {
            if let Some((span, len)) = parse_html_a_tag(sub) {
                flush_buf(&mut spans, &mut buf);
                spans.push(span);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }

        // Dangling </a> closing tag (skip without outputting literal tag)
        if ch == '<' && (sub.starts_with("</a>") || sub.starts_with("</A>") || sub.starts_with("</a >") || sub.starts_with("</A >")) {
            let close_len = sub.find('>').map(|idx| idx + 1).unwrap_or(4);
            advance_bytes(&chars, &mut i, byte_idx + close_len);
            continue;
        }

        // 4. HTML <img>: <img src="url" alt="alt">
        if ch == '<' && is_tag_start(sub, "img") {
            if let Some((span, len)) = parse_html_img_tag(sub) {
                flush_buf(&mut spans, &mut buf);
                spans.push(span);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }

        // 5. Bold + Italic: ***text***
        if ch == '*' && sub.starts_with("***") {
            if let Some((text, len)) = parse_enclosed(sub, "***", "***") {
                flush_buf(&mut spans, &mut buf);
                spans.push(InlineSpan::BoldItalic(decode_html_entities(&text).into_owned()));
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }

        // 6. Bold: **text** or <strong>text</strong> or <b>text</b>
        if ch == '*' && sub.starts_with("**") {
            if let Some((text, len)) = parse_enclosed(sub, "**", "**") {
                flush_buf(&mut spans, &mut buf);
                push_bold_spans(&mut spans, &text);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }
        if ch == '<' && (sub.starts_with("<strong>") || sub.starts_with("<strong ") || sub.starts_with("<strong\t")) {
            if let Some((text, len)) = parse_tag_enclosed(sub, "strong") {
                flush_buf(&mut spans, &mut buf);
                push_bold_spans(&mut spans, &text);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }
        if ch == '<' && (sub.starts_with("<b>") || sub.starts_with("<b ") || sub.starts_with("<b\t")) {
            if let Some((text, len)) = parse_tag_enclosed(sub, "b") {
                flush_buf(&mut spans, &mut buf);
                push_bold_spans(&mut spans, &text);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }

        // 7. Italic: *text* or <em>text</em> or <i>text</i>
        if ch == '*' && !sub.starts_with("**") {
            if let Some((text, len)) = parse_enclosed(sub, "*", "*") {
                flush_buf(&mut spans, &mut buf);
                push_italic_spans(&mut spans, &text);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }
        if ch == '<' && (sub.starts_with("<em>") || sub.starts_with("<em ") || sub.starts_with("<em\t")) {
            if let Some((text, len)) = parse_tag_enclosed(sub, "em") {
                flush_buf(&mut spans, &mut buf);
                push_italic_spans(&mut spans, &text);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }
        if ch == '<' && (sub.starts_with("<i>") || sub.starts_with("<i ") || sub.starts_with("<i\t")) {
            if let Some((text, len)) = parse_tag_enclosed(sub, "i") {
                flush_buf(&mut spans, &mut buf);
                push_italic_spans(&mut spans, &text);
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }

        // 8. Inline Code: `text` or <code>text</code>
        if ch == '`' {
            if let Some((text, len)) = parse_enclosed(sub, "`", "`") {
                flush_buf(&mut spans, &mut buf);
                spans.push(InlineSpan::Code(decode_html_entities(&text).into_owned()));
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }
        if ch == '<' && sub.starts_with("<code>") {
            if let Some((text, len)) = parse_enclosed(sub, "<code>", "</code>") {
                flush_buf(&mut spans, &mut buf);
                spans.push(InlineSpan::Code(decode_html_entities(&text).into_owned()));
                advance_bytes(&chars, &mut i, byte_idx + len);
                continue;
            }
        }

        buf.push(ch);
        i += 1;
    }

    flush_buf(&mut spans, &mut buf);
    spans
}

fn advance_bytes(chars: &[(usize, char)], i: &mut usize, target_byte: usize) {
    while *i < chars.len() && chars[*i].0 < target_byte {
        *i += 1;
    }
}

fn split_and_push_text(spans: &mut Vec<InlineSpan>, text: &str) {
    let mut remaining = text;
    while let Some(http_pos) = remaining.find("http://").or_else(|| remaining.find("https://")) {
        let before = &remaining[..http_pos];
        if !before.is_empty() {
            spans.push(InlineSpan::Text(before.to_owned()));
        }
        let url_part = &remaining[http_pos..];
        let end_pos = url_part.find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == ')' || c == ']')
            .unwrap_or(url_part.len());
        let url = &url_part[..end_pos];
        spans.push(InlineSpan::Link {
            text: url.to_owned(),
            url: url.to_owned(),
        });
        remaining = &url_part[end_pos..];
    }
    if !remaining.is_empty() {
        spans.push(InlineSpan::Text(remaining.to_owned()));
    }
}

fn parse_enclosed(s: &str, open: &str, close: &str) -> Option<(String, usize)> {
    if !s.starts_with(open) {
        return None;
    }
    let rest = &s[open.len()..];
    let end = rest.find(close)?;
    let content = &rest[..end];
    if content.is_empty() {
        return None;
    }
    let total_len = open.len() + end + close.len();
    Some((content.to_owned(), total_len))
}

fn parse_tag_enclosed(s: &str, tag_name: &str) -> Option<(String, usize)> {
    let lower = s.to_ascii_lowercase();
    let open_prefix = format!("<{tag_name}");
    if !lower.starts_with(&open_prefix) {
        return None;
    }
    let after_prefix = &lower[open_prefix.len()..];
    if !after_prefix.starts_with('>') && !after_prefix.starts_with(' ') && !after_prefix.starts_with('\t') {
        return None;
    }
    let open_end = s.find('>')?;
    let close_tag = format!("</{tag_name}>");
    let close_pos = lower.find(&close_tag)?;
    if close_pos < open_end {
        return None;
    }
    let content = &s[open_end + 1..close_pos];
    let total_len = close_pos + close_tag.len();
    Some((content.to_owned(), total_len))
}

fn push_bold_spans(spans: &mut Vec<InlineSpan>, text: &str) {
    if !text.contains('<') && !text.contains('*') && !text.contains('[') {
        spans.push(InlineSpan::Bold(decode_html_entities(text).into_owned()));
        return;
    }
    let inner = parse_inline(text);
    for span in inner {
        match span {
            InlineSpan::Text(t) => spans.push(InlineSpan::Bold(t)),
            InlineSpan::Italic(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Bold(t) => spans.push(InlineSpan::Bold(t)),
            InlineSpan::BoldItalic(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Code(c) => spans.push(InlineSpan::Code(c)),
            InlineSpan::Link { text, url } => spans.push(InlineSpan::Link { text, url }),
            InlineSpan::Image { alt, url, link_url } => spans.push(InlineSpan::Image { alt, url, link_url }),
        }
    }
}

fn push_italic_spans(spans: &mut Vec<InlineSpan>, text: &str) {
    if !text.contains('<') && !text.contains('*') && !text.contains('[') {
        spans.push(InlineSpan::Italic(decode_html_entities(text).into_owned()));
        return;
    }
    let inner = parse_inline(text);
    for span in inner {
        match span {
            InlineSpan::Text(t) => spans.push(InlineSpan::Italic(t)),
            InlineSpan::Bold(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Italic(t) => spans.push(InlineSpan::Italic(t)),
            InlineSpan::BoldItalic(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Code(c) => spans.push(InlineSpan::Code(c)),
            InlineSpan::Link { text, url } => spans.push(InlineSpan::Link { text, url }),
            InlineSpan::Image { alt, url, link_url } => spans.push(InlineSpan::Image { alt, url, link_url }),
        }
    }
}

fn parse_md_linked_image(s: &str) -> Option<(InlineSpan, usize)> {
    if !s.starts_with('[') {
        return None;
    }
    let after_bracket = &s[1..];
    let trimmed_inner = after_bracket.trim_start();
    let lead_spaces = after_bracket.len() - trimmed_inner.len();
    if !trimmed_inner.starts_with("![") {
        return None;
    }
    let (img_span, img_len) = parse_md_image(trimmed_inner)?;
    let (alt, img_url) = match img_span {
        InlineSpan::Image { alt, url, .. } => (alt, url),
        _ => return None,
    };
    let rest = &trimmed_inner[img_len..];
    let trimmed_rest = rest.trim_start();
    if !trimmed_rest.starts_with(']') {
        return None;
    }
    let after_close_b = &trimmed_rest[1..];
    let trimmed_after_close = after_close_b.trim_start();
    if !trimmed_after_close.starts_with('(') {
        return None;
    }
    let after_link_open = &trimmed_after_close[1..];
    let close_paren = after_link_open.find(')')?;
    let raw_link = after_link_open[..close_paren].trim();
    let link_url = extract_clean_url(raw_link.to_owned()).unwrap_or_else(|| raw_link.to_owned());
    let bytes_consumed = 1
        + lead_spaces
        + img_len
        + (rest.len() - trimmed_rest.len())
        + 1
        + (after_close_b.len() - trimmed_after_close.len())
        + 1
        + close_paren
        + 1;
    Some((
        InlineSpan::Image {
            alt,
            url: img_url,
            link_url: Some(link_url),
        },
        bytes_consumed,
    ))
}

fn parse_md_link(s: &str) -> Option<(InlineSpan, usize)> {
    if !s.starts_with('[') || (s.len() > 1 && s[1..].trim_start().starts_with("![")) {
        return None;
    }
    let close_bracket = s.find(']')?;
    let text = &s[1..close_bracket];
    let after = &s[close_bracket + 1..];
    let trimmed_after = after.trim_start();
    let spaces_len = after.len() - trimmed_after.len();
    if !trimmed_after.starts_with('(') {
        return None;
    }
    let close_paren = trimmed_after.find(')')?;
    let raw_url = trimmed_after[1..close_paren].trim();
    let clean_url = extract_clean_url(raw_url.to_owned()).unwrap_or_else(|| raw_url.to_owned());
    let total_len = close_bracket + 1 + spaces_len + close_paren + 1;
    Some((
        InlineSpan::Link {
            text: decode_html_entities(text).into_owned(),
            url: clean_url,
        },
        total_len,
    ))
}

fn parse_md_image(s: &str) -> Option<(InlineSpan, usize)> {
    if !s.starts_with("![") {
        return None;
    }
    let close_bracket = s.find(']')?;
    let alt = &s[2..close_bracket];
    let after = &s[close_bracket + 1..];
    let trimmed_after = after.trim_start();
    let spaces_len = after.len() - trimmed_after.len();
    if !trimmed_after.starts_with('(') {
        return None;
    }
    let close_paren = trimmed_after.find(')')?;
    let raw_url = trimmed_after[1..close_paren].trim();
    let clean_url = extract_clean_url(raw_url.to_owned()).unwrap_or_else(|| raw_url.to_owned());
    let total_len = close_bracket + 1 + spaces_len + close_paren + 1;
    Some((
        InlineSpan::Image {
            alt: decode_html_entities(alt).into_owned(),
            url: clean_url,
            link_url: None,
        },
        total_len,
    ))
}

fn parse_html_a_tag(s: &str) -> Option<(InlineSpan, usize)> {
    if !is_tag_start(s, "a") {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let open_end = s.find('>')?;
    let open_tag = &s[..open_end + 1];
    let href = extract_clean_url(extract_html_attribute(open_tag, "href")?)?;
    let close_tag = "</a>";
    let body_end = lower.find(close_tag)?;
    let body = &s[open_end + 1..body_end];
    let total_len = body_end + close_tag.len();

    // Check if body is an <img>
    let body_lower = body.to_ascii_lowercase();
    if let Some(img_pos) = find_tag_pos(&body_lower, "img") {
        let img_snippet = &body[img_pos..];
        if let Some(img_end) = img_snippet.find('>') {
            let img_tag = &img_snippet[..img_end + 1];
            let src = extract_clean_url(extract_html_attribute(img_tag, "src").unwrap_or_default())
                .unwrap_or_default();
            let alt = extract_html_attribute(img_tag, "alt").unwrap_or_default();
            if !src.is_empty() {
                return Some((
                    InlineSpan::Image {
                        alt,
                        url: src,
                        link_url: Some(href),
                    },
                    total_len,
                ));
            }
        }
    }

    let clean_text = strip_tags(body);
    let display_text = if !clean_text.trim().is_empty() {
        clean_text.trim().to_owned()
    } else {
        href.clone()
    };

    Some((
        InlineSpan::Link {
            text: decode_html_entities(&display_text).into_owned(),
            url: href,
        },
        total_len,
    ))
}

fn parse_html_img_tag(s: &str) -> Option<(InlineSpan, usize)> {
    if !is_tag_start(s, "img") {
        return None;
    }
    let end = s.find('>')?;
    let tag = &s[..end + 1];
    let src = extract_clean_url(extract_html_attribute(tag, "src")?)?;
    let alt = extract_html_attribute(tag, "alt").unwrap_or_default();
    Some((
        InlineSpan::Image {
            alt,
            url: src,
            link_url: None,
        },
        end + 1,
    ))
}

fn preprocess_html(input: &str) -> String {
    let mut out = input.to_owned();
    out = out.replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n");

    // Remove comments <!-- ... -->
    while let Some(start) = out.find("<!--") {
        if let Some(end) = out[start..].find("-->") {
            out.replace_range(start..start + end + 3, "");
        } else {
            break;
        }
    }

    // Strip wrappers and formatting tags
    for tag in ["p", "span", "div", "font", "center"] {
        out = strip_html_tag_family(&out, tag);
    }

    out
}

fn strip_html_tag_family(s: &str, tag_name: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    let open_prefix = format!("<{tag_name}");
    let close_tag = format!("</{tag_name}>");
    let close_tag_spaced = format!("</{tag_name} >");

    while !rest.is_empty() {
        let rest_lower = rest.to_ascii_lowercase();
        let open_pos = rest_lower.find(&open_prefix);
        let close_pos = rest_lower.find(&close_tag);
        let close_sp_pos = rest_lower.find(&close_tag_spaced);

        let mut earliest: Option<(usize, usize)> = None;
        if let Some(pos) = open_pos {
            let after = &rest[pos + open_prefix.len()..];
            if after.starts_with('>')
                || after.starts_with(' ')
                || after.starts_with('/')
                || after.starts_with('\t')
                || after.starts_with('\n')
            {
                if let Some(end) = after.find('>') {
                    let tag_len = open_prefix.len() + end + 1;
                    earliest = Some((pos, tag_len));
                }
            }
        }
        if let Some(pos) = close_pos {
            if earliest.is_none() || pos < earliest.unwrap().0 {
                earliest = Some((pos, close_tag.len()));
            }
        }
        if let Some(pos) = close_sp_pos {
            if earliest.is_none() || pos < earliest.unwrap().0 {
                earliest = Some((pos, close_tag_spaced.len()));
            }
        }

        if let Some((pos, len)) = earliest {
            out.push_str(&rest[..pos]);
            rest = &rest[pos + len..];
        } else {
            out.push_str(rest);
            break;
        }
    }
    out
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

pub fn decode_html_entities(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('&') {
        return std::borrow::Cow::Borrowed(s);
    }

    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '&' {
            let mut entity = String::new();
            let mut found_semi = false;
            while let Some(&next) = chars.peek() {
                if next == ';' {
                    chars.next();
                    found_semi = true;
                    break;
                } else if next.is_alphanumeric() || next == '#' {
                    entity.push(next);
                    chars.next();
                    if entity.len() > 10 {
                        break;
                    }
                } else {
                    break;
                }
            }

            if found_semi {
                match entity.as_str() {
                    "amp" => out.push('&'),
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    "quot" => out.push('"'),
                    "apos" | "#39" => out.push('\''),
                    "nbsp" => out.push(' '),
                    "copy" => out.push('©'),
                    "reg" => out.push('®'),
                    "trade" => out.push('™'),
                    "deg" => out.push('°'),
                    "plusmn" => out.push('±'),
                    "times" => out.push('×'),
                    "divide" => out.push('÷'),
                    "bull" => out.push('•'),
                    "hellip" => out.push('…'),
                    "mdash" => out.push('—'),
                    "ndash" => out.push('–'),
                    "lsquo" => out.push('‘'),
                    "rsquo" => out.push('’'),
                    "ldquo" => out.push('“'),
                    "rdquo" => out.push('”'),
                    "laquo" => out.push('«'),
                    "raquo" => out.push('»'),
                    // Accents
                    "eacute" => out.push('é'),
                    "Eacute" => out.push('É'),
                    "egrave" => out.push('è'),
                    "Egrave" => out.push('È'),
                    "ecirc" => out.push('ê'),
                    "Ecirc" => out.push('Ê'),
                    "euml" => out.push('ë'),
                    "Euml" => out.push('Ë'),
                    "aacute" => out.push('á'),
                    "Aacute" => out.push('Á'),
                    "agrave" => out.push('à'),
                    "Agrave" => out.push('À'),
                    "acirc" => out.push('â'),
                    "Acirc" => out.push('Â'),
                    "atilde" => out.push('ã'),
                    "Atilde" => out.push('Ã'),
                    "auml" => out.push('ä'),
                    "Auml" => out.push('Ä'),
                    "aring" => out.push('å'),
                    "Aring" => out.push('Å'),
                    "iacute" => out.push('í'),
                    "Iacute" => out.push('Í'),
                    "igrave" => out.push('ì'),
                    "Igrave" => out.push('Ì'),
                    "icirc" => out.push('î'),
                    "Icirc" => out.push('Î'),
                    "iuml" => out.push('ï'),
                    "Iuml" => out.push('Ï'),
                    "oacute" => out.push('ó'),
                    "Oacute" => out.push('Ó'),
                    "ograve" => out.push('ò'),
                    "Ograve" => out.push('Ò'),
                    "ocirc" => out.push('ô'),
                    "Ocirc" => out.push('Ô'),
                    "otilde" => out.push('õ'),
                    "Otilde" => out.push('Õ'),
                    "ouml" => out.push('ö'),
                    "Ouml" => out.push('Ö'),
                    "uacute" => out.push('ú'),
                    "Uacute" => out.push('Ú'),
                    "ugrave" => out.push('ù'),
                    "Ugrave" => out.push('Ù'),
                    "ucirc" => out.push('û'),
                    "Ucirc" => out.push('Û'),
                    "uuml" => out.push('ü'),
                    "Uuml" => out.push('Ü'),
                    "ntilde" => out.push('ñ'),
                    "Ntilde" => out.push('Ñ'),
                    "ccedil" => out.push('ç'),
                    "Ccedil" => out.push('Ç'),
                    "szlig" => out.push('ß'),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        if let Ok(code) = u32::from_str_radix(&entity[2..], 16) {
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            } else {
                                out.push('&');
                                out.push_str(&entity);
                                out.push(';');
                            }
                        } else {
                            out.push('&');
                            out.push_str(&entity);
                            out.push(';');
                        }
                    }
                    _ if entity.starts_with('#') => {
                        if let Ok(code) = entity[1..].parse::<u32>() {
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            } else {
                                out.push('&');
                                out.push_str(&entity);
                                out.push(';');
                            }
                        } else {
                            out.push('&');
                            out.push_str(&entity);
                            out.push(';');
                        }
                    }
                    _ => {
                        out.push('&');
                        out.push_str(&entity);
                        out.push(';');
                    }
                }
            } else {
                out.push('&');
                out.push_str(&entity);
            }
        } else {
            out.push(c);
        }
    }

    std::borrow::Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cobblemon_html_description() {
        let snippet = r#"<p><center><a title="https://cobblemon.com" href="https://cobblemon.com"><img src="https://gitlab.com/cable-mc/cobblemon-assets/-/raw/master/graphics/aerodactyl_banner.png" alt=""/></a></center></p>
<p><center><span><strong><font size="5">The Official Modpack of the Cobblemon Mod </font></strong><em>for Fabric</em></span></center></p>
<center><iframe width="560" height="315" src="https://www.youtube.com/embed/nKokFJ1Nn2E?si=2FaoRtpvdoCCdMJU" title="YouTube video player" frameborder="0"></iframe></center>"#;

        let blocks = parse(snippet);
        assert!(!blocks.is_empty());
        assert!(blocks.iter().any(|b| matches!(b, Block::Image { .. })));
        assert!(blocks.iter().any(|b| matches!(b, Block::Video { .. })));
    }

    #[test]
    fn parses_linked_image_with_spaces() {
        let snippet = "[ ![COBBLEVERSE SERVER Apex Hosting Minecraft]( https://cdn.modrinth.com/image.webp ) ] ( https://apexhost.gg/LUMYVERSE )";
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Image { url, alt, link_url, .. } = &blocks[0] {
            assert_eq!(url, "https://cdn.modrinth.com/image.webp");
            assert_eq!(alt, "COBBLEVERSE SERVER Apex Hosting Minecraft");
            assert_eq!(link_url.as_deref(), Some("https://apexhost.gg/LUMYVERSE"));
        } else {
            panic!("Expected Block::Image, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn parses_multiline_curseforge_image_tag() {
        let snippet = r#"<img
src="https://media.forgecdn.net/attachments/description/
1769568/description_9898df01-55ce-402d-8497-
caa360ebaffa.png" alt="">
All the Mods 9: Expert is a rebuilt, GregTech-driven take on"#;

        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 2);
        if let Block::Image { url, .. } = &blocks[0] {
            assert_eq!(url, "https://media.forgecdn.net/attachments/description/1769568/description_9898df01-55ce-402d-8497-caa360ebaffa.png");
        } else {
            panic!("Expected Block::Image");
        }
    }

    #[test]
    fn parses_zombie_invade_markdown_with_details() {
        let snippet = "丧尸围城 100 天\n## 简体中文 (Simplified Chinese)\n### 提示 ( v2.3 )\n- 项目 1\n- 项目 2\n<details>\n<summary>更新日志</summary>\n#### v2.0~2.2\n- 修复 Bug\n</details>";
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 5);
        assert!(matches!(&blocks[1], Block::Heading { level: 2, .. }));
        assert!(matches!(&blocks[2], Block::Heading { level: 3, .. }));
        assert!(matches!(&blocks[3], Block::List { ordered: false, .. }));
        if let Block::Collapsible { summary, content } = &blocks[4] {
            assert_eq!(summary, "更新日志");
            assert_eq!(content.len(), 2);
        } else {
            panic!("Expected collapsible block");
        }
    }

    #[test]
    fn parses_battlearmory_table_and_blockquote() {
        let snippet = "# 军备竞赛\n> 全新的军备竞赛模式\n\n| 模式 | 描述 |\n| :--- | :--- |\n| 单人 | 本地单人对抗 |\n| 多人 | 联机模式 |";
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 3);
        assert!(matches!(&blocks[0], Block::Heading { level: 1, .. }));
        assert!(matches!(&blocks[1], Block::Blockquote { .. }));
        assert!(matches!(&blocks[2], Block::Table { headers, rows } if headers.len() == 2 && rows.len() == 2));
    }

    #[test]
    fn decodes_html_entities() {
        assert_eq!(decode_html_entities("&amp;&lt;&gt;&quot;&#39;&nbsp;&copy;&eacute;"), "&<>\"' ©é");
        assert_eq!(decode_html_entities("Pok&eacute;mon"), "Pokémon");
    }

    #[test]
    fn test_parse_cobblemon_divider() {
        let snippet = r#"<p><center><span><em><img src="https://gitlab.com/cable-mc/cobblemon-assets/-/raw/master/graphics/cobblemon_divider.png?ref_type=heads" /></em></span></center></p>"#;
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        assert!(matches!(&blocks[0], Block::Image { .. }), "Expected Block::Image, got {:?}", blocks[0]);
    }

    #[test]
    fn parses_cobbleverse_apex_linked_image() {
        let snippet = "[![COBBLEVERSE SERVER Apex Hosting Minecraft](https://cdn.modrinth.com/data/cached_images/666aaeb3086b1bbef81003dd533ef497c91cc24b_0.webp)](https://apexhost.gg/LUMYVERSE)";
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Image { url, alt, link_url, .. } = &blocks[0] {
            assert_eq!(url, "https://cdn.modrinth.com/data/cached_images/666aaeb3086b1bbef81003dd533ef497c91cc24b_0.webp");
            assert_eq!(alt, "COBBLEVERSE SERVER Apex Hosting Minecraft");
            assert_eq!(link_url.as_deref(), Some("https://apexhost.gg/LUMYVERSE"));
        } else {
            panic!("Expected Block::Image, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn parses_create_astral_curseforge_html() {
        let snippet = r#"<p style="text-align:center"><a href="/linkout?remoteUrl=https%253a%252f%252fdiscord.com%252finvite%252fStW3Q5K8dJ" target="_blank" rel="nofollow">
<img src="https://media.forgecdn.net/attachments/description/123/discord.png" alt="" />
</a></p>
<p style="text-align:center">Version 2.1 is OUT after a year and a half. We hope you enjoy the QoL and features we've been cooking :)</p>
<p style="text-align:center"><a href="/linkout?remoteUrl=https%253a%252f%252fopen.spotify.com%252falbum%252f5z6NRIdWGJ6tpRC36mrxx3%253fsi%253dFTlZfvR4RYOH4SWWqvD6WA" rel="nofollow">Link to the Official OST!</a></p>
<p style="text-align:center"><em>Waking up on a planet underneath a shattered moon, you begin discovering the technology of a civilisation long past.</em></p>
<p style="text-align:center"><em>The cogwheels must turn. The planet is not your boundary: you must expand to the stars above. Automate, industrialize, revolutionize the solar system.</em></p>
<p style="text-align:center"><img src="https://media.forgecdn.net/attachments/description/123/astral_summary.png" alt="Create: Astral Summary" /></p>
<p style="text-align:center">Are you disappointed that many modpacks get to the end of progression before you can access the moon? Are their planets barren and uninspired most of the time? We're fixing that.</p>"#;

        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 7);

        // 1. Linked Discord badge
        if let Block::Image { url, link_url, centered, .. } = &blocks[0] {
            assert_eq!(url, "https://media.forgecdn.net/attachments/description/123/discord.png");
            assert_eq!(link_url.as_deref(), Some("https://discord.com/invite/StW3Q5K8dJ"));
            assert!(centered);
        } else {
            panic!("Expected linked Discord image, got {:?}", blocks[0]);
        }

        // 2. Centered announcement text
        if let Block::Paragraph { spans, centered } = &blocks[1] {
            assert!(centered);
            assert_eq!(spans.len(), 1);
            if let InlineSpan::Text(t) = &spans[0] {
                assert!(t.contains("Version 2.1 is OUT"));
                assert!(!t.contains("<p"));
                assert!(!t.contains("</p>"));
            } else {
                panic!("Expected Text span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected centered paragraph, got {:?}", blocks[1]);
        }

        // 3. Centered Spotify link
        if let Block::Paragraph { spans, centered } = &blocks[2] {
            assert!(centered);
            assert_eq!(spans.len(), 1);
            if let InlineSpan::Link { text, url } = &spans[0] {
                assert_eq!(text, "Link to the Official OST!");
                assert_eq!(url, "https://open.spotify.com/album/5z6NRIdWGJ6tpRC36mrxx3?si=FTlZfvR4RYOH4SWWqvD6WA");
            } else {
                panic!("Expected Link span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected centered paragraph with link, got {:?}", blocks[2]);
        }

        // 4. Centered Italic 1
        if let Block::Paragraph { spans, centered } = &blocks[3] {
            assert!(centered);
            if let InlineSpan::Italic(t) = &spans[0] {
                assert!(t.contains("Waking up on a planet"));
            } else {
                panic!("Expected Italic span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected centered paragraph, got {:?}", blocks[3]);
        }

        // 5. Centered Italic 2
        if let Block::Paragraph { spans, centered } = &blocks[4] {
            assert!(centered);
            if let InlineSpan::Italic(t) = &spans[0] {
                assert!(t.contains("The cogwheels must turn"));
            } else {
                panic!("Expected Italic span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected centered paragraph, got {:?}", blocks[4]);
        }

        // 6. Centered Summary Banner
        if let Block::Image { url, alt, centered, link_url } = &blocks[5] {
            assert_eq!(url, "https://media.forgecdn.net/attachments/description/123/astral_summary.png");
            assert_eq!(alt, "Create: Astral Summary");
            assert!(centered);
            assert!(link_url.is_none());
        } else {
            panic!("Expected centered banner image, got {:?}", blocks[5]);
        }

        // 7. Centered question paragraph
        if let Block::Paragraph { spans, centered } = &blocks[6] {
            assert!(centered);
            if let InlineSpan::Text(t) = &spans[0] {
                assert!(t.contains("Are you disappointed"));
                assert!(!t.contains("<p"));
                assert!(!t.contains("</p>"));
            } else {
                panic!("Expected Text span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected centered paragraph, got {:?}", blocks[6]);
        }
    }

    #[test]
    fn decodes_curseforge_linkout_url() {
        let url1 = "/linkout?remoteUrl=https%253a%252f%252fdiscord.com%252finvite%252fStW3Q5K8dJ";
        assert_eq!(
            extract_clean_url(url1.to_owned()),
            Some("https://discord.com/invite/StW3Q5K8dJ".to_owned())
        );

        let url2 = "https://curseforge.com/linkout?remoteUrl=https%3A%2F%2Fgithub.com%2Ffoo%2Fbar&other=1";
        assert_eq!(
            extract_clean_url(url2.to_owned()),
            Some("https://github.com/foo/bar".to_owned())
        );
    }

    #[test]
    fn parses_user_spotify_link_snippet() {
        let snippet = r#"<a href="/linkout?remoteUrl=https%253a%252f%252fopen.spotify.com%252falbum%252f5z6NRIdWGJ6tpRC36mrxx3%253fsi%253dFTIZfVr4RYOH4SWWqvD6WA" rel="nofollow">Link to the Official OST!</a>"#;
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Paragraph { spans, .. } = &blocks[0] {
            assert_eq!(spans.len(), 1);
            if let InlineSpan::Link { text, url } = &spans[0] {
                assert_eq!(text, "Link to the Official OST!");
                assert_eq!(url, "https://open.spotify.com/album/5z6NRIdWGJ6tpRC36mrxx3?si=FTIZfVr4RYOH4SWWqvD6WA");
            } else {
                panic!("Expected Link span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected paragraph, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn parses_user_spotify_link_with_centered_p_and_spaces() {
        let snippet = r#"<p style="text-align:center"> <a href="/linkout?remoteUrl=https%253a%252f%252fopen.spotify.com%252falbum%252f5z6NRIdWGJ6tpRC36mrxx3%253fsi%253dFTIZfVr4RYOH4SWWqvD6WA" rel="nofollow">Link to the Official OST!</a> </p>"#;
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Paragraph { spans, centered } = &blocks[0] {
            assert!(centered);
            let link = spans.iter().find(|s| matches!(s, InlineSpan::Link { .. }));
            assert!(link.is_some(), "Expected Link span in {:?}", spans);
            if let Some(InlineSpan::Link { text, url }) = link {
                assert_eq!(text, "Link to the Official OST!");
                assert_eq!(url, "https://open.spotify.com/album/5z6NRIdWGJ6tpRC36mrxx3?si=FTIZfVr4RYOH4SWWqvD6WA");
            }
        } else {
            panic!("Expected centered paragraph, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn parses_create_astral_real_line_6_spotify() {
        let snippet = r#"<p style="text-align:center"><span style="font-size:14px;color:#000"><strong><span style="font-size:18px"><a href="/linkout?remoteUrl=https%253a%252f%252fopen.spotify.com%252falbum%252f5z6NRIdWGJ6tpRC36mrxx3%253fsi%253dFTIZfVr4RYOH4SWWqvD6WA" rel="nofollow"><span style="color:#36f">Link to the Official OST!</span></a></span></strong></span></p>"#;
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Paragraph { spans, centered } = &blocks[0] {
            assert!(centered);
            assert_eq!(spans.len(), 1);
            if let InlineSpan::Link { text, url } = &spans[0] {
                assert_eq!(text, "Link to the Official OST!");
                assert_eq!(url, "https://open.spotify.com/album/5z6NRIdWGJ6tpRC36mrxx3?si=FTIZfVr4RYOH4SWWqvD6WA");
            } else {
                panic!("Expected Link span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected paragraph, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn parses_entire_create_astral_curseforge_html() {
        let path = std::path::Path::new("create_astral_desc.html");
        if let Ok(content) = std::fs::read_to_string(path) {
            let blocks = parse(&content);
            assert!(!blocks.is_empty());
            let has_spotify_link = blocks.iter().any(|b| {
                if let Block::Paragraph { spans, .. } = b {
                    spans.iter().any(|s| match s {
                        InlineSpan::Link { text, .. } => text.contains("Official OST"),
                        _ => false,
                    })
                } else {
                    false
                }
            });
            assert!(has_spotify_link, "Expected Spotify link in parsed blocks of Create: Astral");
        }
    }

    #[test]
    fn parses_multiline_a_tag_with_newline_after_tag_name() {
        let snippet = "<a\nhref=\"/linkout?remoteUrl=https%253a%252f%252fopen.spotify.com%252falbum%252f5z6NRIdWGJ6tpRC36mrxx3%253fsi%253dFTIZfVr4RYOH4SWWqvD6WA\" rel=\"nofollow\">\nLink to the Official OST!</a>";
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Paragraph { spans, .. } = &blocks[0] {
            let link = spans.iter().find(|s| matches!(s, InlineSpan::Link { .. }));
            assert!(link.is_some(), "Expected Link span, got {:?}", spans);
            if let Some(InlineSpan::Link { text, url }) = link {
                assert!(text.contains("Link to the Official OST!"));
                assert_eq!(url, "https://open.spotify.com/album/5z6NRIdWGJ6tpRC36mrxx3?si=FTIZfVr4RYOH4SWWqvD6WA");
            }
        } else {
            panic!("Expected paragraph, got {:?}", blocks[0]);
        }
    }
}
