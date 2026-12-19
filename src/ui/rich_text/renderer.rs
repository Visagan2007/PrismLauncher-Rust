use crate::ui::localization::tr;
use std::sync::Arc;

use eframe::egui::{self, Color32, Margin, RichText, Stroke, Ui};
use egui::cache::{ComputerMut, FrameCache};

use super::parser::parse;
use super::{Block, ImageStatus, InlineSpan, get_or_load_image};

#[derive(Default)]
struct ParseRichText;

impl ComputerMut<&str, Arc<[Block]>> for ParseRichText {
    fn compute(&mut self, input: &str) -> Arc<[Block]> {
        parse(input).into()
    }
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
        if let Block::Image { centered, .. } = &blocks[idx] {
            let run_centered = *centered;
            let mut end = idx + 1;
            while end < blocks.len()
                && matches!(&blocks[end], Block::Image { centered: c, .. } if *c == run_centered)
            {
                end += 1;
            }
            let run = &blocks[idx..end];
            let all_compact = run.len() > 1
                && run.iter().all(|b| {
                    let Block::Image { url, .. } = b else {
                        return false;
                    };
                    match get_or_load_image(ui.ctx(), url, false) {
                        ImageStatus::Ready(tex) => {
                            let sz = tex.size_vec2();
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
                            if let Block::Image { url, alt, link_url, .. } = b {
                                render_image(ui, url, alt, link_url.as_deref(), false);
                            }
                        }
                    });
                };
                if run_centered {
                    ui.vertical_centered(paint);
                } else {
                    paint(ui);
                }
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
                                .strong()
                                .color(ui.visuals().hyperlink_color);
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
                            render_spans_flow(ui, line, false);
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
                            render_spans_flow(ui, item, false);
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
                                        render_spans_flow(ui, cell, false);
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
    let y = ui.next_widget_position().y;
    let clip = ui.clip_rect();
    let visible = y + 30.0 >= clip.top() && y <= clip.bottom() && !ui.is_sizing_pass();
    let status = get_or_load_image(ui.ctx(), url, visible);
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
                        resp.on_hover_text(tr("Click to view full image ↗"));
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

    if spans.len() == 1
        && let InlineSpan::Image { alt, url, link_url } = &spans[0]
    {
        render_image(ui, url, alt, link_url.as_deref(), centered);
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
            ui.spacing_mut().item_spacing.x = 0.0;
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
                        ui.label(RichText::new(t).monospace().background_color(ui.visuals().code_bg_color));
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
