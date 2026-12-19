use super::custom::parse_qcolor;
use eframe::egui::{self, Color32, CornerRadius, Stroke};
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(in crate::ui) struct WidgetState(u16);

impl WidgetState {
    pub const HOVER: Self = Self(1);
    pub const PRESSED: Self = Self(2);
    pub const DISABLED: Self = Self(4);
    pub const CHECKED: Self = Self(8);
    pub const SELECTED: Self = Self(16);
    pub const FOCUS: Self = Self(32);
    pub const OPEN: Self = Self(64);
    pub const INACTIVE_WINDOW: Self = Self(128);

    pub fn with(self, state: Self, present: bool) -> Self {
        if present {
            Self(self.0 | state.0)
        } else {
            Self(self.0 & !state.0)
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(in crate::ui) struct WidgetStyle {
    pub background: Option<Color32>,
    gradient: Option<Gradient>,
    pub foreground: Option<Color32>,
    pub border_color: Option<Color32>,
    pub border_width: Option<f32>,
    pub radius: Option<u8>,
    pub padding: Option<egui::Vec2>,
    pub minimum: Option<egui::Vec2>,
    pub spacing: Option<f32>,
    pub image: Option<PathBuf>,
}

impl WidgetStyle {
    pub fn has_gradient(&self) -> bool {
        self.gradient.is_some()
    }

    pub fn paint_background(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        radius: impl Into<CornerRadius>,
        fallback: Color32,
    ) {
        let radius = radius.into();
        if let Some(gradient) = &self.gradient {
            gradient.paint(painter, rect, radius);
        } else {
            painter.rect_filled(rect, radius, self.background.unwrap_or(fallback));
        }
    }

    pub fn stroke(&self, fallback: Stroke) -> Stroke {
        Stroke::new(
            self.border_width.unwrap_or(fallback.width),
            self.border_color.unwrap_or(fallback.color),
        )
    }

    pub fn apply(&self, visuals: &mut egui::style::WidgetVisuals) {
        if let Some(background) = self.background {
            visuals.bg_fill = background;
            visuals.weak_bg_fill = background;
        }
        if let Some(foreground) = self.foreground {
            visuals.fg_stroke.color = foreground;
        }
        visuals.bg_stroke = self.stroke(visuals.bg_stroke);
        if let Some(radius) = self.radius {
            visuals.corner_radius = CornerRadius::same(radius);
        }
    }
}

#[derive(Clone, Debug)]
struct Gradient {
    geometry: GradientGeometry,
    spread: GradientSpread,
    stops: Vec<(f32, Color32)>,
    texture_key: egui::Id,
}

#[derive(Clone, Copy, Debug)]
enum GradientGeometry {
    Linear {
        start: egui::Vec2,
        end: egui::Vec2,
    },
    Radial {
        center: egui::Vec2,
        focus: egui::Vec2,
        radius: f32,
    },
    Conical {
        center: egui::Vec2,
        angle: f32,
    },
}

#[derive(Clone, Copy, Debug, Default)]
enum GradientSpread {
    #[default]
    Pad,
    Repeat,
    Reflect,
}

impl Gradient {
    fn parse(value: &str) -> Option<Self> {
        let (kind, arguments) = value.trim().split_once('(')?;
        let arguments = arguments.strip_suffix(')')?;
        let mut start = egui::Vec2::ZERO;
        let mut end = egui::vec2(1.0, 1.0);
        let mut center = egui::vec2(0.5, 0.5);
        let mut focus_x = None;
        let mut focus_y = None;
        let mut radius = 0.5;
        let mut angle = 0.0;
        let mut spread = GradientSpread::Pad;
        let mut stops = Vec::new();
        for entry in split_css(arguments, ',') {
            let (name, value) = entry.split_once(':')?;
            let value = value.trim();
            let coordinate = |value: &str| {
                let number = value.parse::<f32>().ok()?;
                (number.is_finite() && (0.0..=1.0).contains(&number)).then_some(number)
            };
            match (kind, name.trim()) {
                ("qlineargradient", "x1") => start.x = coordinate(value)?,
                ("qlineargradient", "y1") => start.y = coordinate(value)?,
                ("qlineargradient", "x2") => end.x = coordinate(value)?,
                ("qlineargradient", "y2") => end.y = coordinate(value)?,
                ("qradialgradient" | "qconicalgradient", "cx") => center.x = coordinate(value)?,
                ("qradialgradient" | "qconicalgradient", "cy") => center.y = coordinate(value)?,
                ("qradialgradient", "fx") => focus_x = Some(coordinate(value)?),
                ("qradialgradient", "fy") => focus_y = Some(coordinate(value)?),
                ("qradialgradient", "radius") => radius = coordinate(value)?,
                ("qconicalgradient", "angle") => {
                    angle = value.parse::<f32>().ok()?;
                    if !angle.is_finite() {
                        return None;
                    }
                }
                (_, "spread") => {
                    spread = match value {
                        "pad" => GradientSpread::Pad,
                        "repeat" => GradientSpread::Repeat,
                        "reflect" => GradientSpread::Reflect,
                        _ => return None,
                    }
                }
                (_, "stop") => {
                    let (position, color) = value.split_once(char::is_whitespace)?;
                    stops.push((coordinate(position)?, parse_qcolor(color.trim())?));
                }
                _ => return None,
            }
        }
        if stops.is_empty() || stops.len() > 64 {
            return None;
        }
        let geometry = match kind {
            "qlineargradient" if (end - start).length_sq() > f32::EPSILON => {
                GradientGeometry::Linear { start, end }
            }
            "qradialgradient" if radius > f32::EPSILON => {
                let requested_focus =
                    egui::vec2(focus_x.unwrap_or(center.x), focus_y.unwrap_or(center.y));
                let offset = requested_focus - center;
                // QRadialGradient adjusts a focal point outside the circle.
                let focus = if offset.length() >= radius {
                    center + offset.normalized() * (radius * 0.9999)
                } else {
                    requested_focus
                };
                GradientGeometry::Radial {
                    center,
                    focus,
                    radius,
                }
            }
            "qconicalgradient" => GradientGeometry::Conical {
                center,
                angle: angle.to_radians(),
            },
            _ => return None,
        };
        stops.sort_by(|left, right| left.0.total_cmp(&right.0));
        // As with QGradient::setColorAt, the last declaration at a
        // particular position replaces the color previously set there.
        stops.dedup_by(|later, earlier| {
            if later.0 != earlier.0 {
                return false;
            }
            earlier.1 = later.1;
            true
        });
        // Qt extends the first and last colors to the ends of the gradient.
        let first = stops[0].1;
        let last = stops.last()?.1;
        if stops[0].0 > 0.0 {
            stops.insert(0, (0.0, first));
        }
        if stops.last()?.0 < 1.0 {
            stops.push((1.0, last));
        }
        Some(Self {
            geometry,
            spread,
            stops,
            texture_key: egui::Id::new(("qss-gradient", value)),
        })
    }

    fn position(&self, point: egui::Vec2) -> f32 {
        match self.geometry {
            GradientGeometry::Linear { start, end } => {
                let direction = end - start;
                (point - start).dot(direction) / direction.length_sq()
            }
            GradientGeometry::Radial {
                center,
                focus,
                radius,
            } => {
                let ray = point - focus;
                let offset = focus - center;
                let a = ray.length_sq();
                if a <= f32::EPSILON {
                    return 0.0;
                }
                let b = ray.dot(offset);
                let c = offset.length_sq() - radius * radius;
                // Intersect the ray from the focal point with the outer circle.
                a / ((b * b - a * c).max(0.0).sqrt() - b)
            }
            GradientGeometry::Conical { center, angle } => {
                let offset = point - center;
                ((-offset.y).atan2(offset.x) - angle).rem_euclid(std::f32::consts::TAU)
                    / std::f32::consts::TAU
            }
        }
    }

    fn color_at(&self, point: egui::Vec2) -> Color32 {
        let position = self.position(point);
        let position = match self.spread {
            GradientSpread::Pad => position.clamp(0.0, 1.0),
            GradientSpread::Repeat => position.rem_euclid(1.0),
            GradientSpread::Reflect => 1.0 - (position.rem_euclid(2.0) - 1.0).abs(),
        };
        for pair in self.stops.windows(2) {
            let [(start, first), (end, last)] = pair else {
                continue;
            };
            if position <= *end && end > start {
                return super::rainbow::mix(
                    *first,
                    *last,
                    f64::from((position - start) / (end - start)),
                );
            }
        }
        self.stops
            .last()
            .map_or(Color32::TRANSPARENT, |stop| stop.1)
    }

    fn paint(&self, painter: &egui::Painter, rect: egui::Rect, radius: CornerRadius) {
        if !rect.is_positive() || !rect.min.is_finite() || !rect.max.is_finite() {
            return;
        }
        let mut polygon = Vec::with_capacity(36);
        let corners = [
            (
                rect.left_top(),
                egui::vec2(1.0, 1.0),
                radius.nw,
                std::f32::consts::PI,
            ),
            (
                rect.right_top(),
                egui::vec2(-1.0, 1.0),
                radius.ne,
                1.5 * std::f32::consts::PI,
            ),
            (rect.right_bottom(), egui::vec2(-1.0, -1.0), radius.se, 0.0),
            (
                rect.left_bottom(),
                egui::vec2(1.0, -1.0),
                radius.sw,
                0.5 * std::f32::consts::PI,
            ),
        ];
        for (corner, direction, radius, angle) in corners {
            let radius = f32::from(radius).min(rect.width().min(rect.height()) * 0.5);
            let center = corner + direction * radius;
            for segment in 0..=8 {
                let angle = angle + segment as f32 / 8.0 * std::f32::consts::FRAC_PI_2;
                let point = center + egui::vec2(angle.cos(), angle.sin()) * radius;
                polygon.push((point - rect.min) / rect.size());
            }
        }
        // Curved and repeating gradients need interior samples as well as
        // polygon vertices. Share a normalized texture between widget sizes.
        if !matches!(self.geometry, GradientGeometry::Linear { .. })
            || !matches!(self.spread, GradientSpread::Pad)
        {
            let ctx = painter.ctx();
            let texture = ctx
                .data(|data| data.get_temp::<egui::TextureHandle>(self.texture_key))
                .unwrap_or_else(|| {
                    const SIDE: usize = 256;
                    let pixels = (0..SIDE * SIDE)
                        .map(|index| {
                            self.color_at(
                                egui::vec2((index % SIDE) as f32, (index / SIDE) as f32)
                                    / (SIDE - 1) as f32,
                            )
                        })
                        .collect();
                    let image = egui::ColorImage {
                        size: [SIDE, SIDE],
                        pixels,
                    };
                    let texture =
                        ctx.load_texture("qss-gradient", image, egui::TextureOptions::LINEAR);
                    ctx.data_mut(|data| data.insert_temp(self.texture_key, texture.clone()));
                    texture
                });
            let mut mesh = egui::Mesh::with_texture(texture.id());
            for point in &polygon {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos: rect.min + *point * rect.size(),
                    uv: egui::pos2(point.x, point.y),
                    color: Color32::WHITE,
                });
            }
            for index in 1..polygon.len() as u32 - 1 {
                mesh.add_triangle(0, index, index + 1);
            }
            painter.add(egui::Shape::mesh(mesh));
            return;
        }
        // Split the polygon at each stop so interpolated mesh colors retain
        // intermediate stops, including short spans.
        let mut mesh = egui::Mesh::default();
        let mut bounds = vec![f32::NEG_INFINITY];
        bounds.extend(self.stops.iter().map(|stop| stop.0));
        bounds.push(f32::INFINITY);
        for pair in bounds.windows(2) {
            if pair[0] == pair[1] {
                continue;
            }
            let mut strip = polygon.clone();
            for (bound, sign) in [(pair[0], 1.0), (pair[1], -1.0)] {
                if !bound.is_finite() || strip.is_empty() {
                    continue;
                }
                let mut clipped = Vec::new();
                let mut previous = *strip.last().unwrap();
                let mut distance = (self.position(previous) - bound) * sign;
                for &point in &strip {
                    let next_distance = (self.position(point) - bound) * sign;
                    if (distance >= 0.0) != (next_distance >= 0.0) {
                        clipped.push(
                            previous + (point - previous) * (distance / (distance - next_distance)),
                        );
                    }
                    if next_distance >= 0.0 {
                        clipped.push(point);
                    }
                    previous = point;
                    distance = next_distance;
                }
                strip = clipped;
            }
            if strip.len() < 3 {
                continue;
            }
            let first = mesh.vertices.len() as u32;
            for point in &strip {
                mesh.colored_vertex(rect.min + *point * rect.size(), self.color_at(*point));
            }
            for index in 1..strip.len() as u32 - 1 {
                mesh.add_triangle(first, first + index, first + index + 1);
            }
        }
        painter.add(egui::Shape::mesh(mesh));
    }
}

#[derive(Clone, Debug)]
struct SimpleSelector {
    class: String,
    object_name: Option<String>,
    property_name: Option<String>,
    subcontrol: Option<String>,
    required: WidgetState,
    forbidden: WidgetState,
    specificity: u16,
}

impl SimpleSelector {
    fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let end = value.find(['#', ':', '[']).unwrap_or(value.len());
        let class = value[..end].trim().to_ascii_lowercase();
        if class.contains(char::is_whitespace) || class.contains(['>', '+', '~', '.']) {
            return None;
        }
        let mut selector = Self {
            specificity: u16::from(!class.is_empty() && class != "*"),
            class,
            object_name: None,
            property_name: None,
            subcontrol: None,
            required: WidgetState::default(),
            forbidden: WidgetState::default(),
        };
        let mut rest = &value[end..];
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix("::") {
                let end = after.find([':', '#', '[']).unwrap_or(after.len());
                selector.subcontrol = Some(after[..end].trim().to_ascii_lowercase());
                selector.specificity = selector.specificity.saturating_add(1);
                rest = &after[end..];
            } else if let Some(after) = rest.strip_prefix('#') {
                let end = after.find([':', '[']).unwrap_or(after.len());
                let name = after[..end].trim();
                if name.contains(char::is_whitespace) || name.is_empty() {
                    return None;
                }
                selector.object_name = Some(name.to_owned());
                selector.specificity = selector.specificity.saturating_add(100);
                rest = &after[end..];
            } else if let Some(after) = rest.strip_prefix(':') {
                let end = after.find([':', '#', '[']).unwrap_or(after.len());
                let raw = after[..end].trim();
                let (raw, negate) = raw
                    .strip_prefix('!')
                    .map_or((raw, false), |value| (value, true));
                let (state, inverse) = match raw.to_ascii_lowercase().as_str() {
                    "hover" => (WidgetState::HOVER, false),
                    "pressed" | "sunken" => (WidgetState::PRESSED, false),
                    "disabled" => (WidgetState::DISABLED, false),
                    "enabled" => (WidgetState::DISABLED, true),
                    "checked" | "on" => (WidgetState::CHECKED, false),
                    "unchecked" | "off" => (WidgetState::CHECKED, true),
                    "selected" => (WidgetState::SELECTED, false),
                    "focus" => (WidgetState::FOCUS, false),
                    "open" => (WidgetState::OPEN, false),
                    "closed" => (WidgetState::OPEN, true),
                    "inactive" => (WidgetState::INACTIVE_WINDOW, false),
                    "active" => (WidgetState::INACTIVE_WINDOW, true),
                    _ => return None,
                };
                if negate ^ inverse {
                    selector.forbidden.0 |= state.0;
                } else {
                    selector.required.0 |= state.0;
                }
                selector.specificity = selector.specificity.saturating_add(10);
                rest = &after[end..];
            } else if let Some(after) = rest.strip_prefix('[') {
                let (property, remaining) = after.split_once(']')?;
                let (name, value) = property.split_once('=')?;
                let value = value.trim().trim_matches(['\'', '"']);
                if name.trim() == "objectName" {
                    if value.is_empty() {
                        return None;
                    }
                    selector.property_name = Some(value.to_owned());
                    selector.specificity = selector.specificity.saturating_add(10);
                    rest = remaining;
                    continue;
                }
                let present = match value {
                    "true" => true,
                    "false" => false,
                    _ => return None,
                };
                let (state, inverse) = match name.trim() {
                    "checked" => (WidgetState::CHECKED, false),
                    "enabled" => (WidgetState::DISABLED, true),
                    "disabled" => (WidgetState::DISABLED, false),
                    "selected" => (WidgetState::SELECTED, false),
                    "pressed" => (WidgetState::PRESSED, false),
                    "hover" => (WidgetState::HOVER, false),
                    "focus" => (WidgetState::FOCUS, false),
                    _ => return None,
                };
                if present ^ inverse {
                    selector.required.0 |= state.0;
                } else {
                    selector.forbidden.0 |= state.0;
                }
                selector.specificity = selector.specificity.saturating_add(10);
                rest = remaining;
            } else {
                return None;
            }
        }
        Some(selector)
    }

    fn matches(
        &self,
        classes: &[&str],
        subcontrol: Option<&str>,
        object_name: Option<&str>,
        state: WidgetState,
    ) -> bool {
        (self.class.is_empty()
            || self.class == "*"
            || classes
                .iter()
                .any(|class| class.eq_ignore_ascii_case(&self.class)))
            && self.subcontrol.as_deref() == subcontrol
            && self
                .object_name
                .as_deref()
                .is_none_or(|id| Some(id) == object_name)
            && self.property_name.as_deref().is_none_or(|id| Some(id) == object_name)
            && state.0 & self.required.0 == self.required.0
            && state.0 & self.forbidden.0 == 0
    }
}

/// A mapped Qt ancestor in root-to-parent order. Its classes include Qt base classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui) struct WidgetAncestor {
    pub classes: &'static [&'static str],
    pub name: Option<&'static str>,
    pub state: WidgetState,
}

#[derive(Clone, Debug)]
struct Selector {
    target: SimpleSelector,
    // Each flag marks a direct-child relation from this ancestor to the next part.
    ancestors: Vec<(SimpleSelector, bool)>,
    specificity: u16,
}

impl Selector {
    fn parse(value: &str) -> Option<Self> {
        let mut parts = Vec::new();
        let mut start = None;
        let mut direct_child = false;
        let mut bracket = false;
        let mut quote = None;
        for (index, ch) in value.char_indices() {
            if let Some(delimiter) = quote {
                if ch == delimiter {
                    quote = None;
                }
                continue;
            }
            if bracket {
                match ch {
                    '\'' | '"' => quote = Some(ch),
                    ']' => bracket = false,
                    _ => {}
                }
                continue;
            }
            if ch.is_whitespace() || ch == '>' {
                if let Some(begin) = start.take() {
                    parts.push((SimpleSelector::parse(&value[begin..index])?, direct_child));
                    direct_child = false;
                }
                if ch == '>' {
                    if parts.is_empty() || direct_child {
                        return None;
                    }
                    direct_child = true;
                }
            } else {
                start.get_or_insert(index);
                bracket = ch == '[';
            }
        }
        if bracket || quote.is_some() || parts.len() >= 16 {
            return None;
        }
        if let Some(begin) = start {
            parts.push((SimpleSelector::parse(&value[begin..])?, direct_child));
        } else if direct_child {
            return None;
        }
        let (target, mut relation) = parts.pop()?;
        let specificity = parts.iter().fold(target.specificity, |sum, (part, _)| sum.saturating_add(part.specificity));
        let mut ancestors: Vec<_> = parts.into_iter().rev().map(|(part, previous_relation)| {
            let direct = relation;
            relation = previous_relation;
            (part, direct)
        }).collect();
        ancestors.reverse();
        Some(Self { target, ancestors, specificity })
    }

    fn matches_ancestors(selectors: &[(SimpleSelector, bool)], ancestors: &[WidgetAncestor]) -> bool {
        let Some(((selector, direct), preceding)) = selectors.split_last() else {
            return true;
        };
        ancestors.iter().enumerate().rev().take(if *direct { 1 } else { ancestors.len() }).any(|(index, ancestor)| {
            selector.matches(ancestor.classes, None, ancestor.name, ancestor.state)
                && Self::matches_ancestors(preceding, &ancestors[..index])
        })
    }

    fn matches(&self, classes: &[&str], ancestors: &[WidgetAncestor], subcontrol: Option<&str>, name: Option<&str>, state: WidgetState) -> bool {
        self.target.matches(classes, subcontrol, name, state) && Self::matches_ancestors(&self.ancestors, ancestors)
    }
}

#[derive(Clone, Debug, Default)]
pub(in crate::ui) struct StyleSheet {
    rules: Vec<(Selector, Vec<(String, String)>)>,
    root: PathBuf,
    cache: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<StyleKey, WidgetStyle>>>,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct StyleKey {
    classes: Vec<String>,
    ancestors: Vec<WidgetAncestor>,
    subcontrol: Option<String>,
    name: Option<String>,
    state: u16,
}

fn split_css(value: &str, delimiter: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0_u32;
    let mut quote = None;
    let mut escaped = false;
    for (position, character) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if quote.is_some() && character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(delimiter) = quote {
            if character == delimiter {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '(' | '[' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if character == delimiter && depth == 0 => {
                parts.push(&value[start..position]);
                start = position + character.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    parts
}

fn length(value: &str) -> Option<f32> {
    let value = value.trim();
    let value = value
        .strip_suffix("px")
        .unwrap_or(value)
        .parse::<f32>()
        .ok()?;
    (value.is_finite() && (0.0..=512.0).contains(&value)).then_some(value)
}

fn padding(value: &str) -> Option<egui::Vec2> {
    let values: Vec<_> = value
        .split_whitespace()
        .map(length)
        .collect::<Option<_>>()?;
    Some(match values.as_slice() {
        [all] => egui::vec2(*all, *all),
        [vertical, horizontal] => egui::vec2(*horizontal, *vertical),
        [top, horizontal, bottom] => egui::vec2(*horizontal, (top + bottom) * 0.5),
        [top, right, bottom, left] => egui::vec2((left + right) * 0.5, (top + bottom) * 0.5),
        _ => return None,
    })
}

impl StyleSheet {
    pub fn parse(source: &str, root: &Path) -> Self {
        let clean = super::custom::strip_css_comments(source);
        let mut rules = Vec::new();
        let mut rest = clean.as_str();
        while let Some((selectors, after)) = rest.split_once('{') {
            let Some((body, remainder)) = after.split_once('}') else {
                break;
            };
            let declarations = split_css(body, ';')
                .into_iter()
                .filter_map(|decl| {
                    let (key, value) = decl.split_once(':')?;
                    Some((key.trim().to_ascii_lowercase(), value.trim().to_owned()))
                })
                .collect::<Vec<_>>();
            for selector in split_css(selectors, ',')
                .into_iter()
                .filter_map(Selector::parse)
            {
                rules.push((selector, declarations.clone()));
            }
            rest = remainder;
        }
        Self {
            rules,
            root: root.to_owned(),
            cache: Default::default(),
        }
    }

    pub fn properties(
        &self,
        classes: &[&str],
        subcontrol: Option<&str>,
        object_name: Option<&str>,
        state: WidgetState,
    ) -> BTreeMap<String, String> {
        self.scoped_properties(classes, &[], subcontrol, object_name, state)
    }

    fn scoped_properties(
        &self,
        classes: &[&str],
        ancestors: &[WidgetAncestor],
        subcontrol: Option<&str>,
        object_name: Option<&str>,
        state: WidgetState,
    ) -> BTreeMap<String, String> {
        let mut rules: Vec<_> = self
            .rules
            .iter()
            .enumerate()
            .filter(|(_, (selector, _))| {
                selector.matches(classes, ancestors, subcontrol, object_name, state)
            })
            .collect();
        rules.sort_by_key(|(index, (selector, _))| (selector.specificity, *index));
        let mut properties = BTreeMap::new();
        for (_, (_, declarations)) in rules {
            for (key, value) in declarations {
                if key == "border" {
                    if value == "none" {
                        properties.insert("border-width".to_owned(), "0".to_owned());
                        properties.remove("border-color");
                    } else {
                        if let Some(width) =
                            value.split_whitespace().find(|word| length(word).is_some())
                        {
                            properties.insert("border-width".to_owned(), width.to_owned());
                        }
                        if let Some(color) = value
                            .split_whitespace()
                            .find(|word| parse_qcolor(word).is_some())
                        {
                            properties.insert("border-color".to_owned(), color.to_owned());
                        }
                    }
                } else if key == "background"
                    && (parse_qcolor(value).is_some() || Gradient::parse(value).is_some())
                {
                    properties.insert("background-color".to_owned(), value.clone());
                }
                properties.insert(key.clone(), value.clone());
            }
        }
        properties
    }

    pub fn style(
        &self,
        classes: &[&str],
        subcontrol: Option<&str>,
        state: WidgetState,
    ) -> WidgetStyle {
        self.named_style(classes, subcontrol, None, state)
    }

    pub fn named_style(
        &self,
        classes: &[&str],
        subcontrol: Option<&str>,
        name: Option<&str>,
        state: WidgetState,
    ) -> WidgetStyle {
        self.scoped_style(classes, &[], subcontrol, name, state)
    }

    pub fn scoped_style(
        &self,
        classes: &[&str],
        ancestors: &[WidgetAncestor],
        subcontrol: Option<&str>,
        name: Option<&str>,
        state: WidgetState,
    ) -> WidgetStyle {
        let key = StyleKey {
            classes: classes.iter().map(|name| (*name).to_owned()).collect(),
            ancestors: ancestors.to_vec(),
            subcontrol: subcontrol.map(str::to_owned),
            name: name.map(str::to_owned),
            state: state.0,
        };
        if let Ok(cache) = self.cache.lock()
            && let Some(style) = cache.get(&key)
        {
            return style.clone();
        }
        let props = self.scoped_properties(classes, ancestors, subcontrol, name, state);
        let color = |key: &str| props.get(key).and_then(|value| parse_qcolor(value));
        let border = props.get("border").map(String::as_str).unwrap_or_default();
        let border_width = if border == "none" {
            Some(0.0)
        } else {
            border.split_whitespace().find_map(length)
        };
        let border_color = border.split_whitespace().find_map(parse_qcolor);
        let minimum_width = props
            .get("min-width")
            .or_else(|| props.get("width"))
            .and_then(|value| length(value));
        let minimum_height = props
            .get("min-height")
            .or_else(|| props.get("height"))
            .and_then(|value| length(value));
        let gradient = props
            .get("background-color")
            .and_then(|value| Gradient::parse(value));
        let style = WidgetStyle {
            background: color("background-color").or_else(|| {
                gradient
                    .as_ref()
                    .map(|gradient| gradient.color_at(egui::vec2(0.5, 0.5)))
            }),
            gradient,
            foreground: color("color"),
            border_color: color("border-color").or(border_color),
            border_width: props
                .get("border-width")
                .and_then(|value| length(value))
                .or(border_width),
            radius: props
                .get("border-radius")
                .and_then(|value| length(value))
                .map(|value| value.min(255.0).round() as u8),
            padding: props.get("padding").and_then(|value| padding(value)),
            minimum: (minimum_width.is_some() || minimum_height.is_some())
                .then(|| egui::vec2(minimum_width.unwrap_or(0.0), minimum_height.unwrap_or(0.0))),
            spacing: props.get("spacing").and_then(|value| length(value)),
            image: props
                .get("image")
                .or_else(|| props.get("background-image"))
                .and_then(|value| self.asset(value)),
        };
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(key, style.clone());
        }
        style
    }

    fn asset(&self, value: &str) -> Option<PathBuf> {
        let raw = value
            .trim()
            .strip_prefix("url(")?
            .strip_suffix(')')?
            .trim()
            .trim_matches(['\'', '"']);
        let raw = raw
            .strip_prefix("theme:")
            .or_else(|| raw.strip_prefix("resources:"))
            .unwrap_or(raw)
            .trim_start_matches('/');
        let relative = Path::new(raw);
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
            || raw.contains(':')
        {
            return None;
        }
        let root = self.root.canonicalize().ok()?;
        [root.join(relative), root.join("resources").join(relative)]
            .into_iter()
            .filter_map(|path| path.canonicalize().ok())
            .find(|path| {
                path.starts_with(&root)
                    && path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| {
                            matches!(ext.to_ascii_lowercase().as_str(), "png" | "svg")
                        })
            })
    }
}

pub(in crate::ui) fn image_texture(
    ctx: &egui::Context,
    path: &Path,
) -> Option<egui::TextureHandle> {
    let metadata = path.metadata().ok()?;
    if metadata.len() > 4 * 1024 * 1024 {
        return None;
    }
    let key = egui::Id::new(("theme-image", path, metadata.modified().ok()));
    if let Some(texture) = ctx.data(|data| data.get_temp::<Option<egui::TextureHandle>>(key)) {
        return texture;
    }
    let bytes = std::fs::read(path).ok()?;
    let texture = if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
    {
        super::super::Artwork::load_svg_toned(
            ctx,
            &path.to_string_lossy(),
            &bytes,
            super::super::artwork::SvgTone::Normal,
        )
    } else {
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(1024);
        limits.max_image_height = Some(1024);
        limits.max_alloc = Some(8 * 1024 * 1024);
        reader.limits(limits);
        let pixels = reader.decode().ok()?.to_rgba8();
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [pixels.width() as usize, pixels.height() as usize],
            pixels.as_raw(),
        );
        Some(ctx.load_texture(path.to_string_lossy(), image, egui::TextureOptions::LINEAR))
    };
    ctx.data_mut(|data| data.insert_temp(key, texture.clone()));
    texture
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_gradient_and_boolean_selectors_respect_cascade() {
        let sheet = StyleSheet::parse(
            r#"
                QPushButton {
                    background: qlineargradient(x1: 0, y1: 0, x2: 1, y2: 0,
                        stop: 1 #ffffff, stop: 0 #000000, stop: 0.4 rgb(0, 255, 0));
                }
                QPushButton[checked="true"] { background-color: #ff0000; }
                QPushButton[enabled=false] { color: #aabbcc; }
                QPushButton[unknown="true"] { color: yellow; }
                QToolBar > QToolButton { color: #22aa44; }
                QMainWindow #centralWidget { background-color: #112233; }
                QMainWindow#MainWindow > QToolBar[objectName="mainToolBar"] QToolButton { color: #123456; }
                QMainWindow > QToolButton { color: #ff0000; }
                QToolBar#instanceToolBar > QToolButton:hover { color: #abcdef; }
            "#,
            Path::new("."),
        );
        let style = sheet.style(&["QPushButton"], None, WidgetState::default());
        let gradient = style.gradient.as_ref().unwrap();
        assert_eq!(gradient.color_at(egui::vec2(0.0, 0.5)), Color32::BLACK);
        assert_eq!(gradient.color_at(egui::vec2(0.4, 0.5)), Color32::GREEN);
        assert_eq!(gradient.color_at(egui::vec2(1.0, 0.5)), Color32::WHITE);
        let checked = sheet.style(&["QPushButton"], None, WidgetState::CHECKED);
        assert_eq!(checked.background, Some(Color32::RED));
        assert!(checked.gradient.is_none());
        let disabled = sheet.style(&["QPushButton"], None, WidgetState::DISABLED);
        assert_eq!(disabled.foreground, parse_qcolor("#aabbcc"));
        assert_eq!(style.foreground, None);
        assert_eq!(
            sheet
                .scoped_style(
                    &["QToolButton"],
                    &[WidgetAncestor { classes: &["QToolBar"], name: None, state: WidgetState::default() }],
                    None,
                    None,
                    WidgetState::default()
                )
                .foreground,
            parse_qcolor("#22aa44")
        );
        assert_eq!(
            sheet
                .style(&["QToolButton"], None, WidgetState::default())
                .foreground,
            None
        );
        assert_eq!(
            sheet
                .scoped_style(
                    &["QWidget"],
                    &[WidgetAncestor { classes: &["QMainWindow"], name: None, state: WidgetState::default() }],
                    None,
                    Some("centralWidget"),
                    WidgetState::default()
                )
                .background,
            parse_qcolor("#112233")
        );
        assert!(Gradient::parse("qlineargradient(x1: NaN, stop: 0 red)").is_none());

        let main_window = WidgetAncestor { classes: &["QWidget", "QMainWindow"], name: Some("MainWindow"), state: WidgetState::default() };
        let main_toolbar = WidgetAncestor { classes: &["QWidget", "QToolBar"], name: Some("mainToolBar"), state: WidgetState::default() };
        let instance_toolbar = WidgetAncestor { classes: &["QWidget", "QToolBar", "WideBar"], name: Some("instanceToolBar"), state: WidgetState::default() };
        assert_eq!(sheet.scoped_style(&["QToolButton"], &[main_window, main_toolbar], None, None, WidgetState::default()).foreground, parse_qcolor("#123456"));
        assert_eq!(sheet.scoped_style(&["QToolButton"], &[main_window, instance_toolbar], None, None, WidgetState::HOVER).foreground, parse_qcolor("#abcdef"));
        assert_eq!(sheet.scoped_style(&["QToolButton"], &[main_window], None, None, WidgetState::default()).foreground, parse_qcolor("#ff0000"));

        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            style.paint_background(
                &painter,
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 35.0)),
                CornerRadius::same(4),
                Color32::BLACK,
            );
        });
        let mesh = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) => Some(mesh),
                _ => None,
            })
            .expect("gradient is painted as a mesh");
        assert!(mesh.is_valid());
        assert!(
            mesh.vertices
                .iter()
                .any(|vertex| vertex.color == Color32::GREEN)
        );
        assert!(
            mesh.vertices
                .iter()
                .all(|vertex| vertex.pos.x >= -0.01 && vertex.pos.x <= 100.01)
        );
    }

    #[test]
    fn curved_gradients_use_normalized_texture_and_spread() {
        let radial = Gradient::parse("qradialgradient(cx:0.5, cy:0.5, radius:0.5, fx:0.25, fy:0.5, stop:0 black, stop:1 white)").unwrap();
        assert_eq!(radial.color_at(egui::vec2(0.25, 0.5)), Color32::BLACK);
        assert_eq!(radial.color_at(egui::vec2(1.0, 0.5)), Color32::WHITE);
        let conical = Gradient::parse(
            "qconicalgradient(cx:0.5,cy:0.5,angle:90,stop:0 red,stop:0.5 green,stop:1 blue)",
        )
        .unwrap();
        assert_eq!(conical.color_at(egui::vec2(0.5, 0.0)), Color32::RED);
        assert_eq!(
            conical.color_at(egui::vec2(0.5, 1.0)),
            parse_qcolor("green").unwrap()
        );
        let repeat = Gradient::parse(
            "qlineargradient(x1:0,y1:0,x2:0.5,y2:0,spread:repeat,stop:0 black,stop:1 white)",
        )
        .unwrap();
        assert_eq!(
            repeat.color_at(egui::vec2(0.25, 0.0)),
            repeat.color_at(egui::vec2(0.75, 0.0))
        );
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 50.0));
            radial.paint(&painter, rect, CornerRadius::same(6));
            conical.paint(&painter, rect, CornerRadius::same(6));
        });
        let meshes: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) => Some(mesh),
                _ => None,
            })
            .collect();
        assert_eq!(meshes.len(), 2);
        assert!(
            meshes
                .iter()
                .all(|mesh| mesh.is_valid() && mesh.texture_id != egui::TextureId::default())
        );
        assert_ne!(meshes[0].texture_id, meshes[1].texture_id);
    }

    #[test]
    fn resolves_selector_specificity_negated_states_and_geometry() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let sheet = StyleSheet::parse(
            r#"
            QWidget { background-color: #223344; color: #ddeeff; }
            QPushButton { border: 2px solid #112233; border-radius: 8px; padding: 3px 9px; min-height: 28px; }
            QPushButton:hover { background: #101010; border-color: #aaaaaa; }
            QPushButton:hover:pressed { background-color: #990011; border: none; }
            QPushButton:disabled { color: #776655; }
            QPushButton#launchButton { background-color: #009900; }
            QCheckBox::indicator:!checked { width: 19px; height: 17px; }
            QCheckBox::indicator:checked { background-color: #008800; }
            QWidget > QPushButton { background-color: red; }
        "#,
            root.path(),
        );
        let button = sheet.style(
            &["QWidget", "QAbstractButton", "QPushButton"],
            None,
            WidgetState::default(),
        );
        assert_eq!(button.background, parse_qcolor("#223344"));
        assert_eq!(button.radius, Some(8));
        assert_eq!(button.padding, Some(egui::vec2(9.0, 3.0)));
        assert_eq!(button.minimum, Some(egui::vec2(0.0, 28.0)));
        assert_eq!(button.border_width, Some(2.0));
        let pressed = sheet.style(
            &["QWidget", "QAbstractButton", "QPushButton"],
            None,
            WidgetState::HOVER.with(WidgetState::PRESSED, true),
        );
        assert_eq!(pressed.background, parse_qcolor("#990011"));
        assert_eq!(pressed.border_width, Some(0.0));
        let disabled = sheet.style(
            &["QWidget", "QAbstractButton", "QPushButton"],
            None,
            WidgetState::DISABLED,
        );
        assert_eq!(disabled.foreground, parse_qcolor("#776655"));
        let named = sheet.named_style(
            &["QWidget", "QPushButton"],
            None,
            Some("launchButton"),
            WidgetState::HOVER,
        );
        assert_eq!(named.background, parse_qcolor("#009900"));
        assert_eq!(
            sheet
                .style(&["QCheckBox"], Some("indicator"), WidgetState::default())
                .minimum,
            Some(egui::vec2(19.0, 17.0))
        );
        assert_eq!(
            sheet
                .style(&["QCheckBox"], Some("indicator"), WidgetState::CHECKED)
                .background,
            parse_qcolor("#008800")
        );
        Ok(())
    }

    #[test]
    fn theme_resources_are_resolved_locally_and_renderable() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let theme = root.path().join("visual theme");
        std::fs::create_dir_all(theme.join("resources"))?;
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#22ff00"/></svg>"##;
        let path = theme.join("resources/check.svg");
        std::fs::write(&path, svg)?;
        std::fs::write(root.path().join("outside.svg"), svg)?;
        let sheet = StyleSheet::parse(
            "QCheckBox::indicator:checked { image: url(theme:/check.svg); } QRadioButton::indicator { image: url(../outside.svg); } QComboBox::down-arrow { image: url(https://example.com/arrow.svg); }",
            &theme,
        );
        let asset = sheet
            .style(&["QCheckBox"], Some("indicator"), WidgetState::CHECKED)
            .image
            .unwrap();
        assert_eq!(asset, path.canonicalize()?);
        assert!(
            sheet
                .style(&["QRadioButton"], Some("indicator"), WidgetState::default())
                .image
                .is_none()
        );
        assert!(
            sheet
                .style(&["QComboBox"], Some("down-arrow"), WidgetState::default())
                .image
                .is_none()
        );
        let context = egui::Context::default();
        let first = image_texture(&context, &asset).unwrap();
        let second = image_texture(&context, &asset).unwrap();
        assert_eq!(first.id(), second.id());
        Ok(())
    }
}
