use crate::ui::localization::tr;
use std::sync::Arc;

use eframe::egui::{self, Color32, Margin, RichText, Stroke, Ui};
use egui::cache::{ComputerMut, FrameCache};

use crate::ui::theme::{ResolvedTheme, stylesheet::{WidgetState, WidgetStyle}};
use super::parser::parse;
use super::style::Alignment;
use super::{Block, ImageDimensions, ImageStatus, InlineSpan, get_or_load_image};

#[derive(Default)]
struct ParseRichText;

impl ComputerMut<&str, Arc<[Block]>> for ParseRichText {
    fn compute(&mut self, input: &str) -> Arc<[Block]> {
        parse(input).into()
    }
}

pub fn render_pack_description(ui: &mut Ui, input: &str) {
    render_description(ui, input, &["QWidget", "QFrame", "QAbstractScrollArea", "QTextEdit", "QTextBrowser"]);
}

pub fn render_project_description(ui: &mut Ui, input: &str) {
    render_description(ui, input, &[
        "QWidget", "QFrame", "QAbstractScrollArea", "QTextEdit", "QTextBrowser", "ProjectDescriptionPage",
    ]);
}

fn render_description(ui: &mut Ui, input: &str, classes: &[&str]) {
    let theme = ResolvedTheme::from_ctx(ui.ctx());
    let state = WidgetState::default().with(WidgetState::DISABLED, !ui.is_enabled());
    let style = theme.scoped_widget(classes, &[], None, Some("packDescription"), state);
    render_document(ui, input, &style);
}

fn render_document(ui: &mut Ui, input: &str, style: &WidgetStyle) {
    if style.foreground.is_none() && style.background.is_none() && style.padding.is_none()
        && !style.has_border() && !style.has_font()
    {
        render(ui, input);
        return;
    }
    let [top, right, bottom, left] = style.padding_sides(egui::Vec2::ZERO).map(|px| px.round() as i8);
    let frame = egui::Frame::NONE
        .inner_margin(Margin { left, right, top, bottom })
        .corner_radius(style.radius.unwrap_or_default())
        .fill(style.background.unwrap_or(Color32::TRANSPARENT))
        .stroke(style.stroke(Stroke::NONE));
    frame.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        if let Some(color) = style.foreground {
            ui.visuals_mut().override_text_color = Some(color);
        }
        if style.has_font() {
            let font = style.font(ui, egui::TextStyle::Body.resolve(ui.style()));
            ui.style_mut().text_styles.insert(egui::TextStyle::Body, font);
        }
        render(ui, input);
    });
}

pub fn render(ui: &mut Ui, input: &str) {
    let blocks = ui.ctx().memory_mut(|memory| {
        memory.caches.cache::<FrameCache<Arc<[Block]>, ParseRichText>>().get(input)
    });
    render_blocks(ui, &blocks);
}

pub fn render_blocks(ui: &mut Ui, blocks: &[Block]) {
    let avail_w = (ui.available_width() - 8.0).max(60.0);
    let mut idx = 0;
    while idx < blocks.len() {
        if let Block::Image { alignment, .. } = &blocks[idx] {
            let alignment = *alignment;
            let mut end = idx + 1;
            while end < blocks.len()
                && matches!(&blocks[end], Block::Image { alignment: other, .. } if *other == alignment)
            {
                end += 1;
            }
            let run = &blocks[idx..end];
            let all_compact = alignment != Alignment::Right && run.len() > 1
                && run.iter().all(|b| {
                    let Block::Image { url, dimensions, .. } = b else {
                        return false;
                    };
                    match get_or_load_image(ui.ctx(), url, false) {
                        ImageStatus::Ready(tex) => {
                            let sz = image_display_size(tex.size_vec2(), *dimensions, avail_w);
                            sz.y <= 56.0 && sz.x <= avail_w * 0.75
                        }
                        ImageStatus::Loading | ImageStatus::Failed => true,
                    }
                });
            if all_compact {
                let paint = |ui: &mut Ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                        for b in run {
                            if let Block::Image { url, alt, link_url, dimensions, .. } = b {
                                render_image(ui, url, alt, link_url.as_deref(), *dimensions, Alignment::Left);
                            }
                        }
                    });
                };
                with_alignment(ui, alignment, paint);
                idx = end;
                continue;
            }
        }
        ui.push_id(idx, |ui| render_block(ui, &blocks[idx]));
        idx += 1;
    }
}

pub fn render_block(ui: &mut Ui, block: &Block) {
    match block {
        Block::Heading { level, spans, alignment } => {
            ui.add_space(match level {
                1 => 8.0,
                2 => 6.0,
                3 => 4.0,
                _ => 2.0,
            });
            render_text_chunk(ui, spans, *alignment, Some(heading_size(*level)));
            ui.add_space(match level {
                1 => 4.0,
                2 => 3.0,
                _ => 1.0,
            });
        }
        Block::Image { url, alt, link_url, alignment, dimensions } => {
            render_image(ui, url, alt, link_url.as_deref(), *dimensions, *alignment);
        }
        Block::Paragraph { spans, alignment } => {
            if spans.is_empty() {
                ui.add_space(3.0);
                return;
            }
            render_spans_flow(ui, spans, *alignment);
        }
        Block::Quote { lines } => {
            let quote_color = ui.visuals().hyperlink_color;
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
                            render_spans_flow(ui, line, Alignment::Left);
                        }
                    });
                });
        }
        Block::List { ordered, items } => {
            ui.vertical(|ui| {
                for (idx, item) in items.iter().enumerate() {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let bullet = if *ordered {
                            format!("{}.", idx + 1)
                        } else {
                            "•".to_owned()
                        };
                        let bullet_color = ui.visuals().hyperlink_color;
                        ui.label(RichText::new(bullet).color(bullet_color).strong());
                        ui.vertical(|ui| {
                            render_spans_flow(ui, item, Alignment::Left);
                        });
                    });
                }
            });
        }
        Block::Table { headers, rows } => {
            let max_w = ui.available_width().max(60.0);
            egui::ScrollArea::horizontal()
                .id_salt("rich_text_table")
                .auto_shrink([true, true])
                .min_scrolled_width(0.0)
                .max_width(max_w)
                .show(ui, |ui| {
                    egui::Grid::new("rich_text_table_grid")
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
                                        render_spans_flow(ui, cell, Alignment::Left);
                                    });
                                }
                                ui.end_row();
                            }
                        });
                });
        }
        Block::Code { code, .. } => {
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
            let max_w = ui.available_width().max(60.0);
            egui::Frame::canvas(ui.style())
                .fill(ui.visuals().extreme_bg_color)
                .corner_radius(4)
                .inner_margin(6)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .show(ui, |ui| {
                    ui.set_max_width((max_w - 14.0).max(40.0));
                    ui.horizontal_wrapped(|ui| {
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
        | InlineSpan::Link { text: s, .. }
        | InlineSpan::Styled { text: s, .. } => s,
        InlineSpan::Image { alt, .. } => alt,
    }
}

pub(super) fn image_display_size(
    intrinsic: egui::Vec2,
    dimensions: ImageDimensions,
    available_width: f32,
) -> egui::Vec2 {
    let size = match (dimensions.width, dimensions.height) {
        (Some(width), Some(height)) => egui::vec2(width, height),
        (Some(width), None) => intrinsic * (width / intrinsic.x),
        (None, Some(height)) => intrinsic * (height / intrinsic.y),
        (None, None) => intrinsic,
    };
    if size.x > available_width {
        size * (available_width / size.x)
    } else {
        size
    }
}

fn with_alignment(ui: &mut Ui, alignment: Alignment, paint: impl FnOnce(&mut Ui)) {
    match alignment {
        Alignment::Center => { ui.vertical_centered(paint); }
        Alignment::Right => { ui.with_layout(egui::Layout::top_down(egui::Align::RIGHT), paint); }
        Alignment::Left | Alignment::Justify => paint(ui),
    }
}

fn render_image(
    ui: &mut Ui,
    url: &str,
    alt: &str,
    link_url: Option<&str>,
    dimensions: ImageDimensions,
    alignment: Alignment,
) {
    if url.trim().is_empty() {
        return;
    }
    let y = ui.next_widget_position().y;
    let clip = ui.clip_rect();
    let visible = y + 30.0 >= clip.top() && y <= clip.bottom() && !ui.is_sizing_pass();
    let status = get_or_load_image(ui.ctx(), url, visible);
    match status {
        ImageStatus::Ready(texture) => {
            let available_w = (ui.available_width() - 8.0).max(1.0);
            let display_size = image_display_size(texture.size_vec2(), dimensions, available_w);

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
                        resp.on_hover_text(tr("Click to view full image ↗"));
                    }
                }
            };

            ui.add_space(2.0);
            with_alignment(ui, alignment, add_content);
            ui.add_space(2.0);
        }
        ImageStatus::Loading => {
            ui.add_space(2.0);
            let max_w = (ui.available_width() - 8.0).max(60.0);
            let add_loading = |ui: &mut Ui| {
                egui::Frame::canvas(ui.style())
                    .fill(ui.visuals().extreme_bg_color)
                    .corner_radius(4)
                    .inner_margin(Margin { left: 8, right: 8, top: 4, bottom: 4 })
                    .show(ui, |ui| {
                        ui.set_max_width((max_w - 18.0).max(40.0));
                        ui.horizontal(|ui| {
                            ui.spinner();
                            let label = if !alt.is_empty() {
                                format!("Loading {alt}…")
                            } else {
                                "Loading image…".to_owned()
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(label)
                                        .color(ui.visuals().weak_text_color())
                                        .size(11.5),
                                )
                                .truncate(),
                            );
                        });
                    });
            };
            with_alignment(ui, alignment, add_loading);
            ui.add_space(2.0);
        }
        ImageStatus::Failed => {
            let target = link_url.unwrap_or(url);
            let label = if !alt.is_empty() {
                format!("🖼 {alt} ↗")
            } else {
                "🖼 [Image] ↗".to_owned()
            };
            with_alignment(ui, alignment, |ui| {
                ui.hyperlink_to(label, target);
            });
        }
    }
}

fn render_spans_flow(ui: &mut Ui, spans: &[InlineSpan], alignment: Alignment) {
    if spans.is_empty() {
        return;
    }

    if spans.len() == 1
        && let InlineSpan::Image { alt, url, link_url, dimensions } = &spans[0]
    {
        render_image(ui, url, alt, link_url.as_deref(), *dimensions, alignment);
        return;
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
                        if let InlineSpan::Image { alt, url, link_url, dimensions } = span {
                            render_image(ui, url, alt, link_url.as_deref(), *dimensions, Alignment::Left);
                        }
                    }
                });
            };
            with_alignment(ui, alignment, paint_images);
            idx = end;
        } else {
            let mut end = idx + 1;
            while end < spans.len() && !matches!(spans[end], InlineSpan::Image { .. }) {
                end += 1;
            }
            render_text_chunk(ui, &spans[idx..end], alignment, None);
            idx = end;
        }
    }
}

fn rich_span<'a>(ui: &Ui, span: &'a InlineSpan, heading: Option<f32>) -> (RichText, Option<&'a str>) {
    let mut text = RichText::new(span_text(span));
    if let Some(size) = heading {
        text = text.strong().size(size);
    }
    match span {
        InlineSpan::Bold(_) => (text.strong(), None),
        InlineSpan::Italic(_) => (text.italics(), None),
        InlineSpan::BoldItalic(_) => (text.strong().italics(), None),
        InlineSpan::Code(_) => (text.monospace().background_color(ui.visuals().code_bg_color), None),
        InlineSpan::Link { url, .. } => (text, Some(url)),
        InlineSpan::Styled { style, url, .. } => (style.render(ui, text), url.as_deref()),
        _ => (text, None),
    }
}

fn render_text_chunk(ui: &mut Ui, spans: &[InlineSpan], alignment: Alignment, heading: Option<f32>) {
    let align = match alignment {
        Alignment::Center => egui::Align::Center,
        Alignment::Right => egui::Align::Max,
        Alignment::Left | Alignment::Justify => egui::Align::Min,
    };
    let has_links = spans.iter().any(|span| matches!(span,
        InlineSpan::Link { .. } | InlineSpan::Styled { url: Some(_), .. }
    ));
    if !has_links {
        // A single layout keeps mixed sizes on the same baseline and wraps paragraphs
        // as a unit. Let egui align each wrapped line and justify whole paragraphs.
        let mut job = egui::text::LayoutJob::default();
        for span in spans {
            rich_span(ui, span, heading).0.append_to(
                &mut job, ui.style(), egui::FontSelection::Default, egui::Align::BOTTOM,
            );
        }
        let layout = egui::Layout::top_down(align).with_cross_justify(alignment == Alignment::Justify);
        ui.with_layout(layout, |ui| {
            ui.add(egui::Label::new(job).wrap());
        });
        return;
    }

    // Use actual hyperlink widgets for keyboard navigation, selection and tooltips.
    ui.with_layout(egui::Layout::top_down(align), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for span in spans {
                let (text, url) = rich_span(ui, span, heading);
                if let Some(url) = url {
                    ui.hyperlink_to(text, url);
                } else {
                    ui.label(text);
                }
            }
        });
    });
}
