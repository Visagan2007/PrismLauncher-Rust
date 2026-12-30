use std::sync::Arc;

use eframe::egui::{Color32, RichText, Ui};

use super::parser::extract_html_attribute;
use crate::ui::theme::custom::parse_qcolor;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InlineStyle {
    pub(super) color: Option<Color32>,
    pub(super) background: Option<Color32>,
    pub(super) size: Option<f32>,
    pub(super) family: Option<Arc<str>>,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) underline: bool,
    pub(super) strike: bool,
    pub(super) code: bool,
}

pub(super) fn alignment(tag: &str) -> Option<Alignment> {
    let mut value = extract_html_attribute(tag, "align");
    if let Some(style) = extract_html_attribute(tag, "style") {
        for (key, item) in style.split(';').filter_map(|part| part.split_once(':')) {
            if key.trim().eq_ignore_ascii_case("text-align") {
                value = Some(item.trim().to_owned());
            }
        }
    }
    match value?.to_ascii_lowercase().as_str() {
        "left" => Some(Alignment::Left),
        "center" => Some(Alignment::Center),
        "right" => Some(Alignment::Right),
        "justify" => Some(Alignment::Justify),
        _ => None,
    }
}

impl InlineStyle {
    pub(super) fn apply_tag(&mut self, name: &str, tag: &str) {
        match name {
            "b" | "strong" => self.bold = true,
            "i" | "em" => self.italic = true,
            "u" => self.underline = true,
            "s" | "del" | "strike" => self.strike = true,
            "code" | "tt" => self.code = true,
            "font" => {
                if let Some(color) =
                    extract_html_attribute(tag, "color").and_then(|v| parse_qcolor(&v))
                {
                    self.color = Some(color);
                }
                if let Some(face) = extract_html_attribute(tag, "face") {
                    self.family = Some(face.into());
                }
                if let Some(value) = extract_html_attribute(tag, "size")
                    && let Ok(index) = value.parse::<i32>()
                {
                    let index = if value.starts_with(['+', '-']) {
                        index.saturating_add(3)
                    } else {
                        index
                    };
                    self.size =
                        Some([10., 12., 14., 17., 21., 28., 36.][index.clamp(1, 7) as usize - 1]);
                }
            }
            _ => {}
        }
        let Some(style) = extract_html_attribute(tag, "style") else {
            return;
        };
        for (key, value) in style.split(';').filter_map(|part| part.split_once(':')) {
            let value = value.trim();
            let lower = value.to_ascii_lowercase();
            match key.trim().to_ascii_lowercase().as_str() {
                "color" => self.color = parse_qcolor(&lower).or(self.color),
                "background" | "background-color" => {
                    self.background = parse_qcolor(&lower).or(self.background)
                }
                "font-size" => self.size = crate::ui::theme::font_size(&lower).or(self.size),
                "font-family" => self.family = Some(value.into()),
                "font-weight" => match lower.as_str() {
                    "bold" | "bolder" => self.bold = true,
                    "normal" | "lighter" => self.bold = false,
                    _ => {
                        if let Ok(weight) = lower.parse::<u16>() {
                            self.bold = weight >= 600
                        }
                    }
                },
                "font-style" => match lower.as_str() {
                    "italic" | "oblique" => self.italic = true,
                    "normal" => self.italic = false,
                    _ => {}
                },
                "text-decoration" => {
                    self.underline = lower.contains("underline");
                    self.strike = lower.contains("line-through");
                }
                _ => {}
            }
        }
    }

    pub(super) fn render(&self, ui: &Ui, mut text: RichText) -> RichText {
        if self.bold {
            text = text.strong();
        }
        if self.italic {
            text = text.italics();
        }
        if self.underline {
            text = text.underline();
        }
        if self.strike {
            text = text.strikethrough();
        }
        if self.code {
            text = text
                .monospace()
                .background_color(ui.visuals().code_bg_color);
        }
        if let Some(size) = self.size {
            text = text.size(size);
        }
        if let Some(color) = self.color {
            text = text.color(color);
        }
        if let Some(color) = self.background {
            text = text.background_color(color);
        }
        if let Some(family) = self.family.as_deref().and_then(|names| crate::ui::theme::font_family(ui, names)) {
            text = text.family(family);
        }
        text
    }
}
