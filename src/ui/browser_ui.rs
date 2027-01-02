use crate::ui::localization::tr;
use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::ops::Range;

use eframe::egui::{
    self, AboveOrBelow, Margin, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};

pub(super) const BOTTOM_BAR_HEIGHT: f32 = 24.0;
pub(super) const BOTTOM_BAR_TOTAL: f32 = 28.0; // 4px spacing + 24px bar height
pub(super) const MAX_BROWSER_ICONS: usize = 96;

pub(super) fn end_of_results_visible(ui: &mut Ui) -> bool {
    let (_, end) = ui.allocate_space(vec2(ui.available_width(), 1.0));
    ui.is_enabled() && !ui.is_sizing_pass() && ui.is_rect_visible(end)
}

/// Skips layout work for rows outside the existing scroll pane, keeping their scroll space.
pub(super) fn show_project_rows(
    ui: &mut Ui,
    count: usize,
    draw: impl FnOnce(&mut Ui, Range<usize>),
) {
    let list = ui.make_persistent_id("project_results");
    let ctx = ui.ctx().clone();
    super::accessibility::container(&ctx, list, egui::accesskit::Role::ListBox, &tr("Search results"));
    ctx.with_accessibility_parent(list, || {
        show_fixed_rows(ui, super::project_item::PROJECT_ROW_HEIGHT, count, draw);
    });
}

pub(super) fn show_fixed_rows(
    ui: &mut Ui,
    row_height: f32,
    count: usize,
    draw: impl FnOnce(&mut Ui, Range<usize>),
) {
    if count == 0 {
        return;
    }
    let spacing = ui.spacing().item_spacing.y;
    let stride = row_height + spacing;
    let top = ui.next_widget_position().y;
    let clip = ui.clip_rect();
    let first = (((clip.top() - top) / stride).floor() as usize).min(count);
    let end = (((clip.bottom() - top) / stride).ceil() as usize).clamp(first, count);
    if first == end {
        ui.allocate_space(vec2(0.0, count as f32 * stride - spacing));
        return;
    }
    ui.add_space(first as f32 * stride);
    ui.skip_ahead_auto_ids(first);
    draw(ui, first..end);
    if end < count {
        ui.allocate_space(vec2(0.0, (count - end) as f32 * stride - spacing));
    }
}

/// Bounded LRU cache for browser icon requests and decoded GPU texture handles.
pub(super) struct IconCache<K, V> {
    capacity: usize,
    stamp: u64,
    entries: HashMap<K, (u64, V)>,
}

impl<K, V> Default for IconCache<K, V> {
    fn default() -> Self {
        Self::new(MAX_BROWSER_ICONS)
    }
}

impl<K, V> IconCache<K, V> {
    /// Creates an `IconCache` bounded to at most `capacity` entries.
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            stamp: 0,
            entries: HashMap::new(),
        }
    }

    pub(super) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.values().map(|(_, value)| value)
    }

    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.entries.values_mut().map(|(_, value)| value)
    }
}

impl<K: Eq + Hash, V> IconCache<K, V> {
    pub(super) fn contains_key<Q: ?Sized + Eq + Hash>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        self.entries.contains_key(key)
    }

    /// Reads an entry without updating its LRU recency stamp.
    pub(super) fn peek<Q: ?Sized + Eq + Hash>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.entries.get(key).map(|(_, value)| value)
    }

    /// Reads an entry and refreshes its LRU recency stamp.
    pub(super) fn get<Q: ?Sized + Eq + Hash>(&mut self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        let next = self.stamp.wrapping_add(1);
        let entry = self.entries.get_mut(key)?;
        self.stamp = next;
        entry.0 = next;
        Some(&entry.1)
    }

    /// Mutably borrows an entry and refreshes its LRU recency stamp.
    pub(super) fn get_mut<Q: ?Sized + Eq + Hash>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
    {
        let next = self.stamp.wrapping_add(1);
        let entry = self.entries.get_mut(key)?;
        self.stamp = next;
        entry.0 = next;
        Some(&mut entry.1)
    }

    pub(super) fn remove<Q: ?Sized + Eq + Hash>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        self.entries.remove(key).map(|(_, value)| value)
    }
}

impl<K: Eq + Hash + Clone, V> IconCache<K, V> {
    /// Evicts the least-recently-used non-loading entry first, falling back to
    /// the oldest entry overall if every cached item is currently loading.
    pub(super) fn evict_oldest(&mut self, is_loading: impl Fn(&V) -> bool) -> bool {
        self.remove_oldest(is_loading).is_some()
    }

    pub(super) fn remove_oldest(&mut self, skip: impl Fn(&V) -> bool) -> Option<V> {
        if self.is_empty() {
            return None;
        }
        let victim = self
            .entries
            .iter()
            .filter(|(_, (_, value))| !skip(value))
            .min_by_key(|(_, (stamp, _))| *stamp)
            .or_else(|| self.entries.iter().min_by_key(|(_, (stamp, _))| *stamp))
            .map(|(key, _)| key.clone())?;
        self.remove(&victim)
    }

    /// Inserts or replaces an entry while enforcing the configured capacity bound.
    pub(super) fn insert(&mut self, key: K, value: V) -> Option<V> {
        if self.capacity == 0 {
            return None;
        }
        if let Some((stamp, existing)) = self.entries.get_mut(&key) {
            let next = self.stamp.wrapping_add(1);
            self.stamp = next;
            *stamp = next;
            return Some(std::mem::replace(existing, value));
        }
        while self.len() >= self.capacity {
            if !self.evict_oldest(|_| false) {
                break;
            }
        }
        let next = self.stamp.wrapping_add(1);
        self.stamp = next;
        self.entries.insert(key, (next, value));
        None
    }

    /// Returns a mutable reference to an existing entry (refreshing LRU) or inserts `make()`.
    pub(super) fn insert_or_get(&mut self, key: K, make: impl FnOnce() -> V) -> Option<&mut V> {
        if self.capacity == 0 {
            return None;
        }
        if self.entries.contains_key(&key) {
            return self.get_mut(&key);
        }
        while self.len() >= self.capacity {
            if !self.evict_oldest(|_| false) {
                break;
            }
        }
        let next = self.stamp.wrapping_add(1);
        self.stamp = next;
        let entry = self.entries.entry(key).or_insert((next, make()));
        Some(&mut entry.1)
    }
}

pub(super) struct CachedIcon {
    pub(super) texture: egui::TextureHandle,
    pub(super) image: std::sync::Arc<image::RgbaImage>,
}

impl CachedIcon {
    pub(super) fn from_rgba(
        ctx: &egui::Context,
        name: impl Into<String>,
        rgba: image::RgbaImage,
    ) -> Self {
        let size = [rgba.width() as usize, rgba.height() as usize];
        let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        let texture = ctx.load_texture(name, color, egui::TextureOptions::LINEAR);
        Self {
            texture,
            image: std::sync::Arc::new(rgba),
        }
    }
}

/// Inserts a new icon request into `cache`, evicting completed/idle LRU icons before
/// falling back to in-flight requests so total cached icons never exceed `cache.capacity()`.
pub(super) fn insert_icon_request<K, T>(
    cache: &mut IconCache<K, super::modpack_browser::Request<T>>,
    key: K,
    make: impl FnOnce() -> super::modpack_browser::Request<T>,
) where
    K: Eq + Hash + Clone,
{
    if !cache.contains_key(&key) {
        while cache.len() >= cache.capacity() && cache.capacity() > 0 {
            if !cache.evict_oldest(|request| {
                matches!(request, super::modpack_browser::Request::Loading(_))
            }) {
                break;
            }
        }
    }
    cache.insert_or_get(key, make);
}

/// Paints a crisp downward open chevron matching Qt / Windows 11 ComboBoxes.
pub(super) fn combo_chevron_icon(
    ui: &Ui,
    rect: Rect,
    visuals: &egui::style::WidgetVisuals,
    is_open: bool,
    _above_or_below: AboveOrBelow,
) {
    use super::theme::stylesheet::{WidgetState, image_texture};
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let state = WidgetState::default().with(WidgetState::DISABLED, !ui.is_enabled())
        .with(WidgetState::OPEN, is_open);
    let arrow = theme.widget(&["QComboBox"], Some("down-arrow"), state);
    if let Some(texture) = arrow.image.as_deref().and_then(|path| image_texture(ui.ctx(), path)) {
        let size = arrow.minimum.map_or(rect.size(), |size| vec2(
            if size.x > 0.0 { size.x } else { rect.width() }, if size.y > 0.0 { size.y } else { rect.height() })).min(rect.size());
        ui.painter().image(texture.id(), Rect::from_center_size(rect.center(), size),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
        return;
    }
    let color = arrow.foreground.unwrap_or(visuals.fg_stroke.color);
    let cx = rect.center().x;
    let cy = rect.center().y;
    let stroke = Stroke::new(1.3_f32, color);
    let p1 = pos2(cx - 3.5, cy - 1.5);
    let p2 = pos2(cx, cy + 2.0);
    let p3 = pos2(cx + 3.5, cy - 1.5);
    ui.painter().line_segment([p1, p2], stroke);
    ui.painter().line_segment([p2, p3], stroke);
}

/// Renders a sunken bordered single-line search box matching upstream `QLineEdit`.
pub(super) fn search_input(ui: &mut Ui, search: &mut String, width: f32, hint: &str) -> Response {
    use super::theme::stylesheet::WidgetState;
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let style = theme.widget(&["QWidget", "QLineEdit"], None, WidgetState::default().with(WidgetState::DISABLED, !ui.is_enabled()));
    let (base_bg, _) = super::Launcher::prism_base_colors(ui.visuals());
    let border = style.stroke(ui.visuals().widgets.noninteractive.bg_stroke);
    let padding = style.padding.unwrap_or(vec2(6.0, 2.0));
    let inner_w = (width - 2.0 * padding.x - 2.0).clamp(1.0, width.max(1.0));
    let mut response = None;
    egui::Frame::new()
        .fill(style.background.unwrap_or(base_bg))
        .stroke(border)
        .corner_radius(style.radius.unwrap_or(egui::CornerRadius::same(2)))
        .inner_margin(Margin::symmetric(padding.x.clamp(0.0, 127.0) as i8, padding.y.clamp(0.0, 127.0) as i8))
        .show(ui, |ui| {
            ui.spacing_mut().interact_size.y = 17.0;
            if let Some(color) = style.foreground { ui.visuals_mut().override_text_color = Some(color); }
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_height(17.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let clear = !search.is_empty() && inner_w >= 42.0;
                let edit_width = if clear { inner_w - 18.0 } else { inner_w };
                let mut edit = ui.add(
                    egui::TextEdit::singleline(search)
                        .frame(false)
                        .margin(Margin::ZERO)
                        .desired_width(edit_width)
                        .hint_text(hint),
                );
                if clear && ui.add_sized([18.0, 17.0], egui::Button::new("×").frame(false))
                    .on_hover_text(super::localization::tr("Clear")).clicked()
                {
                    search.clear();
                    edit.mark_changed();
                    edit.request_focus();
                }
                response = Some(edit);
            });
        });
    response.expect("search input renders text edit")
}

/// Renders a full-width search bar inside a 24px row so surrounding panes cannot overlap it.
pub(super) fn search_row(ui: &mut Ui, search: &mut String, hint: &str) -> Response {
    let row_w = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(row_w, 24.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_height(24.0);
            search_input(ui, search, row_w, hint)
        },
    )
    .inner
}

/// Renders the `Filter options` toggle alongside `search_input` inside an explicit 24px row.
pub(super) fn filter_search_row(
    ui: &mut Ui,
    query: &mut String,
    filters_open: &mut bool,
    hint: &str,
) -> (bool, Response) {
    let row_w = ui.available_width();
    let filter_btn_w = 92.0_f32;
    let mut toggled = false;
    let mut search_resp = None;
    ui.allocate_ui_with_layout(
        vec2(row_w, 24.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_height(24.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            if ui
                .add_sized([filter_btn_w, 22.0], egui::Button::new(tr("Filter options")))
                .clicked()
            {
                *filters_open = !*filters_open;
                toggled = true;
            }
            let search_w = (row_w - filter_btn_w - 6.0).max(80.0);
            search_resp = Some(search_input(ui, query, search_w, hint));
        },
    );
    (toggled, search_resp.expect("filter search row renders text edit"))
}

/// Centered italic advisory/warning banner displayed above Search on ATLauncher, CurseForge, and FTB App Import.
pub(super) fn centered_italic_note(ui: &mut Ui, text: &str) {
    ui.vertical_centered(|ui| {
        ui.add(
            egui::Label::new(
                RichText::new(tr(text))
                    .italics()
                    .color(ui.visuals().weak_text_color()),
            )
            .wrap(),
        );
    });
}

/// Browser pane with space for the content's right inset.
pub(super) fn single_pane_frame<R>(
    ui: &mut Ui,
    id_salt: &str,
    width: f32,
    height: f32,
    inner_margin: Margin,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let scroll = egui::ScrollArea::both().id_salt(id_salt);
    scroll_pane(ui, scroll, width, height, inner_margin, |ui| {
        let content_w = (ui.available_width() - 6.0).max(1.0);
        ui.set_width(content_w);
        ui.set_max_width(content_w);
        add_contents(ui)
    })
}

/// Bordered scrollable pane with a fixed outer size and full-width content.
pub(super) fn scroll_pane<R>(
    ui: &mut Ui,
    scroll: egui::ScrollArea,
    width: f32,
    height: f32,
    inner_margin: Margin,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let (base_bg, _) = super::Launcher::prism_base_colors(ui.visuals());
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let total_pad_x = (inner_margin.left as f32) + (inner_margin.right as f32) + 2.0;
    let total_pad_y = (inner_margin.top as f32) + (inner_margin.bottom as f32) + 2.0;
    let inner_w = (width - total_pad_x).clamp(1.0, width.max(1.0));
    let inner_h = (height - total_pad_y).clamp(1.0, height.max(1.0));
    egui::Frame::new()
        .fill(base_bg)
        .stroke(border)
        .corner_radius(2.0)
        .inner_margin(inner_margin)
        .show(ui, |ui| {
            let (child_id, fixed_rect) = ui.allocate_space(vec2(inner_w, inner_h));
            let mut pane_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(child_id)
                    .max_rect(fixed_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            pane_ui.set_min_size(vec2(inner_w, inner_h));
            pane_ui.set_max_size(vec2(inner_w, inner_h));
            pane_ui.shrink_clip_rect(fixed_rect);
            scroll
                .auto_shrink([false, false])
                .min_scrolled_width(0.0)
                .min_scrolled_height(0.0)
                .max_width(inner_w)
                .max_height(inner_h)
                .show(&mut pane_ui, |ui| {
                    ui.with_layout(
                        egui::Layout::top_down(egui::Align::Min),
                        add_contents,
                    )
                    .inner
                })
                .inner
        })
        .inner
}

pub(super) struct SplitPaneLayout {
    pub(super) filter_w: f32,
    pub(super) list_w: f32,
    pub(super) desc_w: f32,
    pub(super) pane_height: f32,
}

pub(super) fn split_pane_layout(ui: &Ui, show_filters: bool) -> SplitPaneLayout {
    let avail_w = ui.available_width().max(220.0);
    let pane_height = (ui.available_height() - BOTTOM_BAR_TOTAL).max(80.0);
    let filter_w = if show_filters {
        (avail_w * 0.27).clamp(150.0, 210.0)
    } else {
        0.0
    };
    let rest_w = if show_filters {
        (avail_w - filter_w - 6.0).max(150.0)
    } else {
        avail_w
    };
    let list_w = ((rest_w - 6.0) * 0.5).floor().max(70.0);
    let desc_w = (rest_w - list_w - 6.0).max(70.0);
    SplitPaneLayout {
        filter_w,
        list_w,
        desc_w,
        pane_height,
    }
}

pub(super) struct BottomBarLayout {
    pub(super) sort_w: f32,
    pub(super) remaining_w: f32,
    pub(super) combo_w: f32,
}

pub(super) fn bottom_bar_layout(ui: &Ui, has_sort: bool) -> BottomBarLayout {
    let avail_w = ui.available_width().max(240.0);
    let left_pane_w = ((avail_w - 6.0) * 0.5).floor();
    let sort_w = left_pane_w.clamp(145.0, 185.0);
    let used_left = if has_sort { sort_w + 6.0 } else { 0.0 };
    let remaining_w = (avail_w - used_left).max(160.0);
    let combo_w = ((avail_w * 0.35).clamp(130.0, 215.0)).min((remaining_w - 110.0).max(70.0));
    BottomBarLayout {
        sort_w,
        remaining_w,
        combo_w,
    }
}

/// Renders a disabled version ComboBox placeholder when no pack/version is active.
pub(super) fn disabled_version_combo(ui: &mut Ui, id_salt: &str, text: &str, width: f32) {
    ui.add_enabled_ui(false, |ui| {
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(text)
            .width(width)
            .truncate()
            .icon(combo_chevron_icon)
            .show_ui(ui, |_| {});
    });
}

/// Right-aligned `"Version selected:"` + width-clamped ComboBox ending flush with the right pane edge.
pub(super) fn right_version_slot(
    ui: &mut Ui,
    bar: &BottomBarLayout,
    version_fn: impl FnOnce(&mut Ui, f32),
) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let label_w = ui
        .painter()
        .layout_no_wrap("Version selected:".to_owned(), font, ui.visuals().text_color())
        .size()
        .x;
    let max_combo_w = (bar.remaining_w - label_w - 12.0).max(60.0);
    let combo_w = bar.combo_w.min(max_combo_w);
    ui.allocate_ui_with_layout(
        vec2(bar.remaining_w, BOTTOM_BAR_HEIGHT),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.allocate_ui_with_layout(
                vec2(combo_w, BOTTOM_BAR_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(combo_w);
                    ui.set_max_width(combo_w);
                    ui.shrink_clip_rect(ui.max_rect());
                    version_fn(ui, combo_w);
                },
            );
            ui.label(tr("Version selected:"));
        },
    );
}

/// Renders a compact `QTabBar`-style tab button above the FTB Legacy dual panes.
pub(super) fn legacy_tab_button(ui: &mut Ui, selected: bool, label: &str) -> Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        font,
        ui.visuals().text_color(),
    );
    let size = vec2(galley.size().x + 20.0, 24.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        let painter = ui.painter();
        if selected {
            let fill = super::theme::ResolvedTheme::from_ctx(ui.ctx()).button_hover_fill();
            painter.rect_filled(rect, 2.0, fill);
            painter.rect_stroke(rect, 2.0, border, StrokeKind::Inside);
        } else {
            let fill = if response.hovered() {
                ui.visuals().widgets.hovered.weak_bg_fill
            } else {
                ui.visuals().panel_fill
            };
            let muted_border = Stroke::new(1.0_f32, border.color.gamma_multiply(0.65));
            painter.rect_filled(rect, 2.0, fill);
            painter.rect_stroke(rect, 2.0, muted_border, StrokeKind::Inside);
        }
        let text_color = if selected {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        let text_pos = pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, text_color);
    }
    response
}

/// Accepts only HTTP(S) URLs before rendering an interactive hyperlink from external metadata.
pub(super) fn safe_http_url(url: Option<&str>) -> Option<&str> {
    url.map(str::trim)
        .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_project_list_keeps_scroll_extent_without_laying_out_offscreen_rows() {
        use super::super::project_item::PROJECT_ROW_HEIGHT;

        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 540.0))),
            ..Default::default()
        };
        let mut rendered = 0..0;
        let count = 8_000;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let spacing = ui.spacing().item_spacing.y;
                let result = egui::ScrollArea::vertical()
                    .max_height(250.0)
                    .vertical_scroll_offset(60_000.0)
                    .show(ui, |ui| {
                        show_project_rows(ui, count, |ui, rows| {
                            rendered = rows.clone();
                            for _ in rows {
                                ui.allocate_space(vec2(10.0, PROJECT_ROW_HEIGHT));
                            }
                        });
                    });
                let height = count as f32 * (PROJECT_ROW_HEIGHT + spacing) - spacing;
                assert!(
                    (result.content_size.y - height).abs() <= 1.0,
                    "expected scroll extent {height}, got {}",
                    result.content_size.y
                );
            });
        });
        assert!(rendered.start > 500);
        assert!((1..=10).contains(&rendered.len()));
    }

    #[test]
    fn icon_cache_bounds_at_capacity_and_evicts_oldest_untouched() {
        let mut cache: IconCache<usize, String> = IconCache::default();
        assert_eq!(MAX_BROWSER_ICONS, 96);

        for i in 0..MAX_BROWSER_ICONS {
            cache.insert(i, format!("icon-{i}"));
        }
        assert_eq!(cache.len(), MAX_BROWSER_ICONS);

        // Touch key 0 so key 1 becomes the oldest untouched entry.
        assert_eq!(cache.get(&0).map(String::as_str), Some("icon-0"));

        for i in MAX_BROWSER_ICONS..150 {
            cache.insert(i, format!("icon-{i}"));
            assert!(cache.len() <= MAX_BROWSER_ICONS);
        }

        assert_eq!(cache.len(), MAX_BROWSER_ICONS);
        assert!(cache.contains_key(&0), "recently touched entry must stay cached");
        // 150 - 96 = 54 evictions: keys 1..=54 were untouched and oldest, so all 54 are evicted.
        for evicted in 1..=54 {
            assert!(!cache.contains_key(&evicted), "key {evicted} should be evicted");
        }
        for kept in 55..150 {
            assert!(cache.contains_key(&kept), "key {kept} should remain");
        }

        // Verify loading-aware eviction prefers non-loading entries, falling back to oldest overall.
        let mut small: IconCache<usize, bool> = IconCache::new(3);
        small.insert(1, true); // oldest, loading
        small.insert(2, false); // next oldest, non-loading
        small.insert(3, true); // newest, loading
        assert!(small.evict_oldest(|loading| *loading));
        assert!(!small.contains_key(&2), "non-loading entry should be evicted first");
        assert!(small.contains_key(&1));
        assert!(small.contains_key(&3));
        assert!(small.evict_oldest(|loading| *loading));
        assert!(!small.contains_key(&1), "fallback evicts oldest loading entry");
        assert!(small.contains_key(&3));
    }
}
