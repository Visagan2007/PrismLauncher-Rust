use crate::ui::localization::tr;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use egui::{Align, Align2, CornerRadius, Key, Layout, Margin, Rect, RichText, StrokeKind};

use super::theme::{ResolvedTheme, ThemeColorScheme};
use super::widgets::{
    DialogButtonGroup, SpinboxSpec, platform_button_order, settings_group_box, settings_spinbox,
};
use super::{
    Dialog, Event, Instance, Launcher, Result, Store, custom_icons, egui, thread, Arc, Color32,
    FontId, Pos2, Sense, Stroke, Ui, pos2, vec2,
};
use crate::instances::{FlameExportOptions, MrpackExportOptions};
use crate::platform::natural_compare;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    PrismZip,
    Modrinth,
    CurseForge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CheckState {
    Unchecked,
    Checked,
    PartiallyChecked,
}

#[derive(Clone, Debug)]
pub(super) struct ExportTreeNode {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub checked: bool,
    pub expanded: bool,
    pub children: Vec<ExportTreeNode>,
}

impl ExportTreeNode {
    pub fn check_state(&self) -> CheckState {
        if !self.is_dir || self.children.is_empty() {
            if self.checked {
                CheckState::Checked
            } else {
                CheckState::Unchecked
            }
        } else {
            let mut any_checked = false;
            let mut any_unchecked = false;
            for child in &self.children {
                match child.check_state() {
                    CheckState::Checked => any_checked = true,
                    CheckState::Unchecked => any_unchecked = true,
                    CheckState::PartiallyChecked => {
                        any_checked = true;
                        any_unchecked = true;
                    }
                }
                if any_checked && any_unchecked {
                    return CheckState::PartiallyChecked;
                }
            }
            if any_checked {
                CheckState::Checked
            } else {
                CheckState::Unchecked
            }
        }
    }

    pub fn set_checked_recursive(&mut self, checked: bool) {
        self.checked = checked;
        for child in &mut self.children {
            child.set_checked_recursive(checked);
        }
    }

    pub fn collect_included_files(&self, list: &mut Vec<PathBuf>) {
        if self.is_dir {
            for child in &self.children {
                child.collect_included_files(list);
            }
        } else if self.checked {
            list.push(PathBuf::from(&self.rel_path));
        }
    }

    #[cfg(test)]
    pub fn collect_blocked_paths(&self, list: &mut Vec<String>) {
        match self.check_state() {
            CheckState::Unchecked => list.push(self.rel_path.clone()),
            CheckState::PartiallyChecked => {
                if self.is_dir {
                    for child in &self.children {
                        child.collect_blocked_paths(list);
                    }
                }
            }
            CheckState::Checked => {}
        }
    }
}

fn format_file_size(bytes: u64) -> String {
    let formatted = |value: &str, unit: &str| format!("{} {}", super::localization::number(value), tr(unit));
    if bytes == 0 {
        return formatted("0", "bytes");
    }
    if bytes < 1024 {
        return formatted(&bytes.to_string(), "bytes");
    }
    let kib = bytes as f64 / 1024.0;
    if kib < 1024.0 {
        return formatted(&format!("{kib:.2}"), "KiB");
    }
    let mib = kib / 1024.0;
    if mib < 1024.0 {
        return formatted(&format!("{mib:.2}"), "MiB");
    }
    let gib = mib / 1024.0;
    formatted(&format!("{gib:.2}"), "GiB")
}

fn load_packignore(instance_root: &Path) -> BTreeSet<String> {
    let path = instance_root.join(".packignore");
    let Ok(content) = fs::read_to_string(&path) else {
        return BTreeSet::new();
    };
    content
        .lines()
        .map(|line| line.trim().trim_end_matches('/').replace('\\', "/"))
        .filter(|line| !line.is_empty())
        .collect()
}

fn normalized_export_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_matches('/')
        .to_owned()
}

fn join_rel(prefix: &str, rel: &str) -> String {
    match (prefix.is_empty(), rel.is_empty()) {
        (true, _) => rel.to_owned(),
        (false, true) => prefix.to_owned(),
        (false, false) => format!("{prefix}/{rel}"),
    }
}

fn path_matches_rule(path: &str, rule: &str) -> bool {
    path == rule
        || path
            .strip_prefix(rule)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn resolve_tree_root_and_prefix(instance: &Instance, format: Format) -> (PathBuf, String) {
    match format {
        Format::PrismZip => (instance.path.clone(), String::new()),
        Format::Modrinth | Format::CurseForge => {
            let game = instance.game_dir();
            if game.is_dir() {
                let prefix = game
                    .strip_prefix(&instance.path)
                    .map(normalized_export_path)
                    .unwrap_or_default();
                (game, prefix)
            } else {
                (instance.path.clone(), String::new())
            }
        }
    }
}

fn is_excluded_tree_entry(
    file_name: &str,
    tree_rel: &str,
    inst_rel: &str,
    is_dir: bool,
    format: Format,
) -> bool {
    if matches!(file_name, ".DS_Store" | "thumbs.db" | "Thumbs.db")
        || file_name.starts_with(".prism-rust-")
    {
        return true;
    }
    if matches!(
        inst_rel,
        "logs"
            | "crash-reports"
            | ".cache"
            | ".fabric"
            | ".quilt"
            | "minecraft/logs"
            | "minecraft/crash-reports"
            | "minecraft/.cache"
            | "minecraft/.fabric"
            | "minecraft/.quilt"
            | ".minecraft/logs"
            | ".minecraft/crash-reports"
            | ".minecraft/.cache"
            | ".minecraft/.fabric"
            | ".minecraft/.quilt"
    ) {
        return true;
    }
    if format != Format::PrismZip {
        if !is_dir && file_name.to_ascii_lowercase().ends_with(".pw.toml") {
            return true;
        }
        if is_dir
            && matches!(
                tree_rel,
                "mods/.index"
                    | "coremods/.index"
                    | "nilmods/.index"
                    | "resourcepacks/.index"
                    | "texturepacks/.index"
                    | "shaderpacks/.index"
                    | "datapacks/.index"
            )
        {
            return true;
        }
    }
    false
}

fn sort_tree_nodes(nodes: &mut [ExportTreeNode], sort_col: usize, sort_asc: bool) {
    nodes.sort_by(|a, b| {
        // Upstream FileIgnoreProxy::lessThan: ascending places dirs before files; descending flips it.
        let dir_ord = match (a.is_dir, b.is_dir) {
            (true, false) => {
                if sort_asc {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                }
            }
            (false, true) => {
                if sort_asc {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Less
                }
            }
            _ => std::cmp::Ordering::Equal,
        };
        if dir_ord != std::cmp::Ordering::Equal {
            return dir_ord;
        }
        let primary = match sort_col {
            1 => {
                let cmp = a.size.cmp(&b.size);
                if sort_asc { cmp } else { cmp.reverse() }
            }
            _ => std::cmp::Ordering::Equal,
        };
        if primary != std::cmp::Ordering::Equal {
            return primary;
        }
        let name_cmp = natural_compare(&a.name, &b.name);
        if sort_col == 0 && !sort_asc {
            name_cmp.reverse()
        } else {
            name_cmp
        }
    });
    for node in nodes {
        if !node.children.is_empty() {
            sort_tree_nodes(&mut node.children, sort_col, sort_asc);
        }
    }
}

fn scan_export_tree(
    tree_root: &Path,
    tree_prefix_rel: &str,
    rel_dir: &Path,
    blocked: &BTreeSet<String>,
    format: Format,
    sort_col: usize,
    sort_asc: bool,
) -> Vec<ExportTreeNode> {
    let dir_path = tree_root.join(rel_dir);
    let Ok(entries) = fs::read_dir(&dir_path) else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().to_string();
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !crate::instances::icon::plain_entry(&metadata)
            || !(metadata.is_dir() || metadata.is_file())
        {
            continue;
        }
        let rel_path_buf = if rel_dir.as_os_str().is_empty() {
            PathBuf::from(&file_name)
        } else {
            rel_dir.join(&file_name)
        };
        let tree_rel = normalized_export_path(&rel_path_buf);
        let inst_rel = join_rel(tree_prefix_rel, &tree_rel);
        let is_dir = metadata.is_dir();
        if is_excluded_tree_entry(&file_name, &tree_rel, &inst_rel, is_dir, format) {
            continue;
        }
        let is_blocked = blocked.iter().any(|rule| path_matches_rule(&inst_rel, rule));

        if is_dir {
            let children = scan_export_tree(
                tree_root,
                tree_prefix_rel,
                &rel_path_buf,
                blocked,
                format,
                sort_col,
                sort_asc,
            );
            let dir_size: u64 = children.iter().map(|child| child.size).sum();
            let mut node = ExportTreeNode {
                name: file_name,
                rel_path: tree_rel,
                is_dir: true,
                size: dir_size,
                checked: !is_blocked,
                expanded: false,
                children,
            };
            if format == Format::PrismZip && node.check_state() == CheckState::PartiallyChecked {
                node.expanded = true;
            }
            nodes.push(node);
        } else {
            nodes.push(ExportTreeNode {
                name: file_name,
                rel_path: tree_rel,
                is_dir: false,
                size: metadata.len(),
                checked: !is_blocked,
                expanded: false,
                children: Vec::new(),
            });
        }
    }
    sort_tree_nodes(&mut nodes, sort_col, sort_asc);
    nodes
}

fn collect_blocked_tree_nodes(nodes: &[ExportTreeNode], prefix: &str, out: &mut BTreeSet<String>) {
    for node in nodes {
        match node.check_state() {
            CheckState::Unchecked => {
                out.insert(join_rel(prefix, &node.rel_path));
            }
            CheckState::PartiallyChecked => {
                if node.is_dir {
                    collect_blocked_tree_nodes(&node.children, prefix, out);
                }
            }
            CheckState::Checked => {}
        }
    }
}

fn save_custom_icon_to_instance(store: &Store, instance: &Instance) -> Result<bool> {
    let Some(icon_src) = custom_icons::find_icon(store.icons_dir(), &instance.icon) else {
        return Ok(false);
    };
    let Some(file_name) = icon_src.file_name() else {
        return Ok(false);
    };
    let dest = instance.path.join(file_name);
    if dest != icon_src {
        fs::copy(&icon_src, &dest)?;
    }
    Ok(true)
}

pub(super) struct PackExportForm {
    instance: Instance,
    instance_name: String,
    format: Format,
    name: String,
    version: String,
    summary: String,
    author: String,
    recommended_memory_enabled: bool,
    recommended_memory_mb: u32,
    optional_files: bool,
    settings_loaded: bool,
    tree_prefix_rel: String,
    tree: Option<Vec<ExportTreeNode>>,
    sort_col: usize,
    sort_asc: bool,
    selected_rel_paths: BTreeSet<String>,
    anchor_rel_path: Option<String>,
    focused_rel_path: Option<String>,
    focus_name_requested: bool,
    pub(super) working: bool,
    #[cfg(test)]
    pub(super) test_destination: Option<PathBuf>,
}

impl PackExportForm {
    pub(super) fn new(instance: Instance) -> Self {
        Self::new_with_format(instance, Format::PrismZip)
    }

    pub(super) fn new_with_format(instance: Instance, format: Format) -> Self {
        let instance_name = instance.name.clone();
        let (_, tree_prefix_rel) = resolve_tree_root_and_prefix(&instance, format);
        Self {
            instance,
            instance_name,
            format,
            name: String::new(),
            version: String::from("1.0.0"),
            summary: String::new(),
            author: String::new(),
            recommended_memory_enabled: false,
            recommended_memory_mb: 4096,
            optional_files: true,
            settings_loaded: false,
            tree_prefix_rel,
            tree: None,
            sort_col: 0,
            sort_asc: true,
            selected_rel_paths: BTreeSet::new(),
            anchor_rel_path: None,
            focused_rel_path: None,
            focus_name_requested: format != Format::PrismZip,
            working: false,
            #[cfg(test)]
            test_destination: None,
        }
    }

    pub(super) fn format(&self) -> Format {
        self.format
    }

    pub(super) fn is_working(&self) -> bool {
        self.working
    }

    fn effective_pack_name(&self) -> &str {
        let trimmed = self.name.trim();
        if trimmed.is_empty() {
            &self.instance.name
        } else {
            trimmed
        }
    }

    pub(super) fn can_export(&self) -> bool {
        if self.working {
            return false;
        }
        !(self.format == Format::Modrinth && self.version.trim().is_empty())
    }

    fn reload_tree(&mut self) {
        let blocked = load_packignore(&self.instance.path);
        let (tree_root, prefix) = resolve_tree_root_and_prefix(&self.instance, self.format);
        self.tree_prefix_rel = prefix;
        self.tree = Some(scan_export_tree(
            &tree_root,
            &self.tree_prefix_rel,
            Path::new(""),
            &blocked,
            self.format,
            self.sort_col,
            self.sort_asc,
        ));
    }

    fn ensure_loaded(&mut self, store: &Store, global_max_mb: u32) {
        if !self.settings_loaded {
            if self.format != Format::PrismZip {
                let _ = self.restore_settings_with_global_max(store, global_max_mb);
            }
            self.settings_loaded = true;
        }
        if self.tree.is_none() {
            self.reload_tree();
        }
    }

    #[cfg(test)]
    fn restore_settings(&mut self, store: &Store) -> Result<()> {
        self.restore_settings_with_global_max(store, 4096)
    }

    fn restore_settings_with_global_max(
        &mut self,
        store: &Store,
        global_max_mb: u32,
    ) -> Result<()> {
        let settings = store.export_settings(&self.instance)?;
        self.name = settings.get("ExportName").unwrap_or_default().trim().to_owned();
        if let Some(value) = settings.get("ExportVersion").filter(|v| !v.trim().is_empty()) {
            self.version = value;
        } else {
            self.version = String::from("1.0.0");
        }
        self.optional_files = settings
            .get("ExportOptionalFiles")
            .map(|value| value.eq_ignore_ascii_case("true") || value == "1")
            .unwrap_or(true);
        self.summary = settings.get("ExportSummary").unwrap_or_default();
        self.author = settings.get("ExportAuthor").unwrap_or_default();
        let memory = settings
            .get("ExportRecommendedRAM")
            .and_then(|value| value.parse::<u32>().ok());
        self.recommended_memory_enabled = memory.is_some_and(|value| value > 0);
        if let Some(memory) = memory.filter(|value| *value > 0) {
            self.recommended_memory_mb = memory.clamp(8, 32 * 1024);
        } else {
            let inst_override = settings
                .get("OverrideMemory")
                .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
                .unwrap_or(true);
            let inst_max = if inst_override {
                settings
                    .get("MaxMemAlloc")
                    .or_else(|| settings.get("MaxMemoryAlloc"))
                    .and_then(|v| v.trim().parse::<u32>().ok())
            } else {
                None
            };
            let resolved = inst_max.unwrap_or(global_max_mb);
            self.recommended_memory_mb = resolved.clamp(8, 12 * 1024);
        }
        Ok(())
    }

    pub(super) fn save_choices(&self, store: &Store) -> Result<()> {
        self.persist_choices(store)
    }

    pub(super) fn persist_choices(&self, store: &Store) -> Result<()> {
        if !self.settings_loaded {
            return Ok(());
        }
        let memory = self.recommended_memory_mb.to_string();
        let trimmed_name = self.name.trim();
        let mut settings = Vec::new();
        if self.format != Format::PrismZip {
            settings.extend([
                ("ExportName", (!trimmed_name.is_empty()).then_some(trimmed_name)),
                ("ExportVersion", Some(self.version.trim())),
                (
                    "ExportOptionalFiles",
                    Some(if self.optional_files { "true" } else { "false" }),
                ),
            ]);
            if self.format == Format::Modrinth {
                settings.push(("ExportSummary", Some(self.summary.as_str())));
            } else {
                settings.extend([
                    ("ExportAuthor", Some(self.author.trim())),
                    (
                        "ExportRecommendedRAM",
                        self.recommended_memory_enabled.then_some(memory.as_str()),
                    ),
                ]);
            }
        }
        let blocked = self.tree.as_ref().map(|tree| {
            let mut merged = if self.tree_prefix_rel.is_empty() {
                BTreeSet::new()
            } else {
                load_packignore(&self.instance.path)
                    .into_iter()
                    .filter(|entry| !path_matches_rule(entry, &self.tree_prefix_rel))
                    .collect()
            };
            collect_blocked_tree_nodes(tree, &self.tree_prefix_rel, &mut merged);
            merged.into_iter().collect::<Vec<_>>().join("\n")
        });
        store.save_export_settings(&self.instance, &settings, blocked.as_deref())
    }

    fn set_sort(&mut self, sort_col: usize, sort_asc: bool) {
        self.sort_col = sort_col;
        self.sort_asc = sort_asc;
        if let Some(tree) = &mut self.tree {
            sort_tree_nodes(tree, sort_col, sort_asc);
        }
    }

    fn toggle_sort(&mut self, col: usize) {
        let asc = if self.sort_col == col { !self.sort_asc } else { true };
        self.set_sort(col, asc);
    }

    fn collect_included_for_export(&self) -> Vec<PathBuf> {
        let mut included = Vec::new();
        if let Some(tree) = &self.tree {
            for node in tree {
                node.collect_included_files(&mut included);
            }
        }
        included
    }
}

struct ExportPalette {
    win11_dark: bool,
    window_bg: Color32,
    input_bg: Color32,
    summary_bg: Color32,
    input_border: Color32,
    resting_underline: Color32,
    tree_border: Color32,
    tree_header_bg: Color32,
    tree_header_border: Color32,
    tree_header_divider: Color32,
    tree_base: Color32,
    tree_alt: Color32,
    tree_hover: Color32,
    tree_selected: Color32,
    accent: Color32,
    accent_fg: Color32,
    checkbox_unchecked_bg: Color32,
    checkbox_unchecked_border: Color32,
    text: Color32,
    muted_text: Color32,
    chevron: Color32,
    button_bg: Color32,
    button_hover: Color32,
    button_border: Color32,
}

impl ExportPalette {
    fn from_ctx(ctx: &egui::Context) -> Self {
        let theme = ResolvedTheme::from_ctx(ctx);
        let win11_dark =
            theme.uses_windows11_controls() && theme.color_scheme == ThemeColorScheme::Dark;
        if win11_dark {
            Self {
                win11_dark: true,
                window_bg: Color32::from_gray(30),
                input_bg: Color32::from_rgb(43, 43, 43),
                summary_bg: Color32::from_rgb(45, 45, 45),
                input_border: Color32::from_rgb(56, 56, 56),
                resting_underline: Color32::from_rgb(99, 99, 99),
                tree_border: Color32::from_rgb(56, 56, 56),
                tree_header_bg: Color32::from_rgb(60, 60, 60),
                tree_header_border: Color32::from_rgb(74, 74, 74),
                tree_header_divider: Color32::from_rgb(80, 80, 80),
                tree_base: Color32::from_rgb(45, 45, 45),
                tree_alt: Color32::from_rgb(57, 57, 57),
                tree_hover: Color32::from_rgb(68, 68, 68),
                tree_selected: Color32::from_rgb(46, 86, 118),
                accent: Color32::from_rgb(76, 194, 255),
                accent_fg: Color32::from_rgb(17, 17, 17),
                checkbox_unchecked_bg: Color32::from_rgb(51, 51, 51),
                checkbox_unchecked_border: Color32::from_rgb(144, 144, 144),
                text: Color32::from_rgb(243, 243, 243),
                muted_text: Color32::from_rgb(154, 154, 154),
                chevron: Color32::from_rgb(200, 200, 200),
                button_bg: Color32::from_rgb(43, 43, 43),
                button_hover: Color32::from_rgb(54, 54, 54),
                button_border: Color32::from_rgb(62, 62, 62),
            }
        } else {
            Self {
                win11_dark: false,
                window_bg: theme.active.window,
                input_bg: theme.active.base,
                summary_bg: theme.active.base,
                input_border: theme.control_border_color(),
                resting_underline: theme.control_border_color(),
                tree_border: theme.control_border_color(),
                tree_header_bg: theme.table_header_fill(),
                tree_header_border: theme.border_color(),
                tree_header_divider: theme.border_color(),
                tree_base: theme.active.base,
                tree_alt: theme.active.alternate_base,
                tree_hover: theme.hover_fill(),
                tree_selected: theme.active.highlight.gamma_multiply(0.32),
                accent: theme.active.highlight,
                accent_fg: theme.active.highlighted_text,
                checkbox_unchecked_bg: theme.active.base,
                checkbox_unchecked_border: theme.control_border_color(),
                text: theme.active.text,
                muted_text: theme.muted_text_color(),
                chevron: theme.active.text,
                button_bg: theme.active.button,
                button_hover: theme.hover_fill(),
                button_border: theme.control_border_color(),
            }
        }
    }
}

pub(super) fn export_dialog_window_fill(ctx: &egui::Context) -> Color32 {
    ExportPalette::from_ctx(ctx).window_bg
}

fn paint_checkbox_indicator(
    painter: &egui::Painter,
    rect: Rect,
    state: CheckState,
    hovered: bool,
    pal: &ExportPalette,
) {
    let radius = CornerRadius::same(3);
    match state {
        CheckState::Unchecked => {
            painter.rect_filled(rect, radius, pal.checkbox_unchecked_bg);
            let stroke_color = if hovered {
                pal.text
            } else {
                pal.checkbox_unchecked_border
            };
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(1.0_f32, stroke_color),
                StrokeKind::Inside,
            );
        }
        CheckState::Checked => {
            painter.rect_filled(rect, radius, pal.accent);
            let stroke = Stroke::new(1.7_f32, pal.accent_fg);
            let p1 = pos2(rect.left() + 3.5, rect.center().y + 0.4);
            let p2 = pos2(rect.left() + 6.6, rect.bottom() - 4.0);
            let p3 = pos2(rect.right() - 3.3, rect.top() + 4.0);
            painter.line_segment([p1, p2], stroke);
            painter.line_segment([p2, p3], stroke);
        }
        CheckState::PartiallyChecked => {
            painter.rect_filled(rect, radius, pal.accent);
            let stroke = Stroke::new(1.7_f32, pal.accent_fg);
            painter.line_segment(
                [
                    pos2(rect.left() + 4.0, rect.center().y),
                    pos2(rect.right() - 4.0, rect.center().y),
                ],
                stroke,
            );
        }
    }
}

fn export_checkbox(
    ui: &mut Ui,
    pal: &ExportPalette,
    checked: &mut bool,
    label: &str,
) -> egui::Response {
    let font_id = FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_id, pal.text);
    let box_size = 16.0_f32;
    let gap = 8.0_f32;
    let width = box_size + gap + galley.size().x + 2.0;
    let height = 20.0_f32;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
    }
    let state = if *checked {
        CheckState::Checked
    } else {
        CheckState::Unchecked
    };
    let ind_rect = Rect::from_min_size(
        pos2(rect.left(), rect.center().y - box_size * 0.5),
        vec2(box_size, box_size),
    );
    paint_checkbox_indicator(ui.painter(), ind_rect, state, resp.hovered(), pal);
    let text_color = if ui.is_enabled() {
        pal.text
    } else {
        pal.muted_text
    };
    ui.painter().galley(
        pos2(ind_rect.right() + gap, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *checked, label));
    resp
}

fn paint_disclosure_chevron(
    painter: &egui::Painter,
    center: Pos2,
    expanded: bool,
    color: Color32,
) {
    let stroke = Stroke::new(1.3_f32, color);
    if expanded {
        let p1 = pos2(center.x - 3.3, center.y - 1.6);
        let p2 = pos2(center.x, center.y + 1.9);
        let p3 = pos2(center.x + 3.3, center.y - 1.6);
        painter.line_segment([p1, p2], stroke);
        painter.line_segment([p2, p3], stroke);
    } else {
        let p1 = pos2(center.x - 1.6, center.y - 3.3);
        let p2 = pos2(center.x + 1.9, center.y);
        let p3 = pos2(center.x - 1.6, center.y + 3.3);
        painter.line_segment([p1, p2], stroke);
        painter.line_segment([p2, p3], stroke);
    }
}

fn paint_header_sort_chevron(painter: &egui::Painter, col_rect: Rect, asc: bool, color: Color32) {
    let center = pos2(col_rect.center().x, col_rect.top() + 5.0);
    let stroke = Stroke::new(1.2_f32, color);
    if asc {
        painter.line_segment(
            [pos2(center.x - 3.0, center.y + 1.6), pos2(center.x, center.y - 1.4)],
            stroke,
        );
        painter.line_segment(
            [pos2(center.x, center.y - 1.4), pos2(center.x + 3.0, center.y + 1.6)],
            stroke,
        );
    } else {
        painter.line_segment(
            [pos2(center.x - 3.0, center.y - 1.4), pos2(center.x, center.y + 1.6)],
            stroke,
        );
        painter.line_segment(
            [pos2(center.x, center.y + 1.6), pos2(center.x + 3.0, center.y - 1.4)],
            stroke,
        );
    }
}

fn paint_folder_icon(painter: &egui::Painter, rect: Rect) {
    let tab = Rect::from_min_max(
        pos2(rect.left() + 1.0, rect.top() + 2.0),
        pos2(rect.left() + 7.2, rect.top() + 5.0),
    );
    painter.rect_filled(tab, CornerRadius::same(1), Color32::from_rgb(223, 169, 44));
    let body = Rect::from_min_max(
        pos2(rect.left() + 1.0, rect.top() + 4.0),
        pos2(rect.right() - 1.0, rect.bottom() - 2.0),
    );
    painter.rect_filled(body, CornerRadius::same(2), Color32::from_rgb(255, 220, 123));
    let lower = Rect::from_min_max(
        pos2(rect.left() + 1.0, rect.top() + 6.5),
        pos2(rect.right() - 1.0, rect.bottom() - 2.0),
    );
    painter.rect_filled(lower, CornerRadius::same(2), Color32::from_rgb(255, 210, 90));
    painter.hline(
        (body.left() + 1.5)..=(body.right() - 1.5),
        lower.top(),
        Stroke::new(1.0_f32, Color32::from_rgb(255, 232, 163)),
    );
    painter.rect_stroke(
        body,
        CornerRadius::same(2),
        Stroke::new(0.8_f32, Color32::from_rgb(120, 96, 38)),
        StrokeKind::Inside,
    );
}

fn paint_file_icon(painter: &egui::Painter, rect: Rect) {
    let page = Rect::from_min_max(
        pos2(rect.left() + 2.5, rect.top() + 1.5),
        pos2(rect.right() - 2.5, rect.bottom() - 1.5),
    );
    let fold = 4.0_f32;
    let pts = vec![
        pos2(page.left(), page.top()),
        pos2(page.right() - fold, page.top()),
        pos2(page.right(), page.top() + fold),
        pos2(page.right(), page.bottom()),
        pos2(page.left(), page.bottom()),
    ];
    painter.add(egui::Shape::convex_polygon(
        pts,
        Color32::from_rgb(245, 245, 245),
        Stroke::new(0.9_f32, Color32::from_rgb(138, 138, 138)),
    ));
    let fold_pts = vec![
        pos2(page.right() - fold, page.top()),
        pos2(page.right(), page.top() + fold),
        pos2(page.right() - fold, page.top() + fold),
    ];
    painter.add(egui::Shape::convex_polygon(
        fold_pts,
        Color32::from_rgb(218, 218, 218),
        Stroke::new(0.7_f32, Color32::from_rgb(138, 138, 138)),
    ));
}

fn export_singleline_edit(
    ui: &mut Ui,
    pal: &ExportPalette,
    text: &mut String,
    placeholder: &str,
    focus_on_open: &mut bool,
    width: f32,
) -> egui::Response {
    let rect_size = vec2(width.max(80.0), 22.0);
    let mut inner_resp = None;
    let frame = egui::Frame::new()
        .fill(pal.input_bg)
        .stroke(Stroke::new(1.0_f32, pal.input_border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(8, 3));
    let boxed = frame.show(ui, |ui| {
        ui.set_width((rect_size.x - 18.0).max(40.0));
        ui.set_min_height(14.0);
        let mut edit = egui::TextEdit::singleline(text)
            .frame(false)
            .desired_width(ui.available_width());
        if !placeholder.is_empty() {
            edit = edit.hint_text(RichText::new(placeholder).color(pal.muted_text));
        }
        let resp = ui.add(edit);
        if *focus_on_open && !ui.is_sizing_pass() {
            resp.request_focus();
            *focus_on_open = false;
        }
        inner_resp = Some(resp);
    });
    let resp = inner_resp.expect("singleline TextEdit response");
    let frame_rect = boxed.response.rect;
    let (underline_w, underline_color) = if resp.has_focus() {
        (2.0_f32, pal.accent)
    } else if pal.win11_dark {
        (1.0_f32, pal.resting_underline)
    } else {
        (0.0_f32, Color32::TRANSPARENT)
    };
    if underline_w > 0.0 {
        ui.painter().hline(
            (frame_rect.left() + 3.0)..=(frame_rect.right() - 3.0),
            frame_rect.bottom() - 0.5,
            Stroke::new(underline_w, underline_color),
        );
    }
    resp
}

fn export_multiline_edit(
    ui: &mut Ui,
    pal: &ExportPalette,
    text: &mut String,
    width: f32,
    height: f32,
) -> egui::Response {
    let mut inner_resp = None;
    let frame = egui::Frame::new()
        .fill(pal.summary_bg)
        .stroke(Stroke::new(1.0_f32, pal.input_border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(8, 6));
    let boxed = frame.show(ui, |ui| {
        let inner_w = (width - 18.0).max(60.0);
        let inner_h = (height - 14.0).max(40.0);
        ui.set_width(inner_w);
        ui.set_min_height(inner_h);
        ui.set_max_height(inner_h);
        egui::ScrollArea::vertical()
            .id_salt("export_summary_scroll")
            .auto_shrink([false, false])
            .max_height(inner_h)
            .show(ui, |ui| {
                let resp = ui.add_sized(
                    vec2(inner_w, inner_h),
                    egui::TextEdit::multiline(text)
                        .frame(false)
                        .lock_focus(false)
                        .desired_width(inner_w),
                );
                inner_resp = Some(resp);
            });
    });
    let resp = inner_resp.expect("multiline TextEdit response");
    let frame_rect = boxed.response.rect;
    let (underline_w, underline_color) = if resp.has_focus() {
        (2.0_f32, pal.accent)
    } else if pal.win11_dark {
        (1.0_f32, pal.resting_underline)
    } else {
        (0.0_f32, Color32::TRANSPARENT)
    };
    if underline_w > 0.0 {
        ui.painter().hline(
            (frame_rect.left() + 3.0)..=(frame_rect.right() - 3.0),
            frame_rect.bottom() - 0.5,
            Stroke::new(underline_w, underline_color),
        );
    }
    resp
}

struct VisibleTreeRow {
    rel_path: String,
    parent_rel: Option<String>,
    first_child_rel: Option<String>,
    depth: usize,
    name: String,
    is_dir: bool,
    has_children: bool,
    size: u64,
    state: CheckState,
    expanded: bool,
}

fn flatten_visible_rows(
    nodes: &[ExportTreeNode],
    depth: usize,
    parent_rel: Option<&str>,
    out: &mut Vec<VisibleTreeRow>,
) {
    for node in nodes {
        let first_child_rel = if node.is_dir && node.expanded {
            node.children.first().map(|child| child.rel_path.clone())
        } else {
            None
        };
        out.push(VisibleTreeRow {
            rel_path: node.rel_path.clone(),
            parent_rel: parent_rel.map(str::to_owned),
            first_child_rel,
            depth,
            name: node.name.clone(),
            is_dir: node.is_dir,
            has_children: !node.children.is_empty(),
            size: node.size,
            state: node.check_state(),
            expanded: node.expanded,
        });
        if node.is_dir && node.expanded && !node.children.is_empty() {
            flatten_visible_rows(&node.children, depth + 1, Some(&node.rel_path), out);
        }
    }
}

fn find_node_mut<'a>(
    nodes: &'a mut [ExportTreeNode],
    rel_path: &str,
) -> Option<&'a mut ExportTreeNode> {
    for node in nodes {
        if node.rel_path == rel_path {
            return Some(node);
        }
        if node.is_dir
            && !node.children.is_empty()
            && rel_path
                .strip_prefix(&node.rel_path)
                .is_some_and(|suffix| suffix.starts_with('/'))
            && let Some(found) = find_node_mut(&mut node.children, rel_path)
        {
            return Some(found);
        }
    }
    None
}

fn node_is_checked(nodes: &[ExportTreeNode], rel_path: &str) -> bool {
    for node in nodes {
        if node.rel_path == rel_path {
            return node.check_state() == CheckState::Checked;
        }
        if node.is_dir
            && !node.children.is_empty()
            && rel_path
                .strip_prefix(&node.rel_path)
                .is_some_and(|suffix| suffix.starts_with('/'))
        {
            return node_is_checked(&node.children, rel_path);
        }
    }
    false
}

enum TreeAction {
    ToggleExpand(String),
    SetExpand(String, bool),
    ToggleCheck(String),
    ToggleCheckSet(Vec<String>),
    SelectSingle(String),
    ToggleSelect(String),
    SelectRange(usize),
    FocusAndSelect(String),
}

fn render_export_tree_view(
    ui: &mut Ui,
    pal: &ExportPalette,
    form: &mut PackExportForm,
    width: f32,
    height: f32,
) {
    let header_h = 23.0_f32;
    let row_h = 20.0_f32;
    let total_h = height.max(80.0);
    let inner_w = (width - 2.0).max(160.0);
    let size_col_w = 78.0_f32;
    let name_col_w = (inner_w - size_col_w).max(80.0);
    let body_h = (total_h - header_h - 2.0).max(40.0);

    let mut action: Option<TreeAction> = None;
    let tree_focus_id = ui.make_persistent_id(("export_tree_focus", &form.instance.id, form.format as u8));
    // Keyboard navigation stays on the tree even when its focused row scrolls out of view.
    let tree_rect = Rect::from_min_size(ui.next_widget_position(), vec2(width, total_h));
    let tree = ui.interact(tree_rect, tree_focus_id, Sense::focusable_noninteractive());
    super::accessibility::container(ui.ctx(), tree.id, egui::accesskit::Role::Tree, &tr("Files"));

    let mut visible: Vec<VisibleTreeRow> = Vec::new();
    egui::Frame::new()
        .fill(pal.tree_base)
        .stroke(Stroke::new(1.0_f32, pal.tree_border))
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(Margin::same(1))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.set_width(inner_w);
            ui.set_height(total_h - 2.0);

            let (_, hdr_rect) = ui.allocate_space(vec2(inner_w, header_h));
            let name_hdr_rect = Rect::from_min_size(hdr_rect.min, vec2(name_col_w, header_h));
            let size_hdr_rect = Rect::from_min_size(
                pos2(hdr_rect.left() + name_col_w, hdr_rect.top()),
                vec2(size_col_w, header_h),
            );
            let name_hdr_resp = ui.interact(
                name_hdr_rect,
                ui.make_persistent_id(("export_hdr_name", form.format as u8)),
                Sense::click(),
            );
            let size_hdr_resp = ui.interact(
                size_hdr_rect,
                ui.make_persistent_id(("export_hdr_size", form.format as u8)),
                Sense::click(),
            );
            if name_hdr_resp.clicked() {
                form.toggle_sort(0);
            } else if size_hdr_resp.clicked() {
                form.toggle_sort(1);
            }
            {
                let p = ui.painter();
                p.rect_filled(hdr_rect, CornerRadius::ZERO, pal.tree_header_bg);
                if name_hdr_resp.hovered() {
                    p.rect_filled(name_hdr_rect, CornerRadius::ZERO, pal.tree_hover);
                }
                if size_hdr_resp.hovered() {
                    p.rect_filled(size_hdr_rect, CornerRadius::ZERO, pal.tree_hover);
                }
                p.hline(
                    hdr_rect.x_range(),
                    hdr_rect.bottom(),
                    Stroke::new(1.0_f32, pal.tree_header_border),
                );
                p.vline(
                    name_hdr_rect.right(),
                    (hdr_rect.top() + 3.0)..=(hdr_rect.bottom() - 3.0),
                    Stroke::new(1.0_f32, pal.tree_header_divider),
                );
                p.text(
                    pos2(name_hdr_rect.left() + 26.0, name_hdr_rect.center().y),
                    Align2::LEFT_CENTER,
                    "Name",
                    FontId::proportional(12.0),
                    pal.text,
                );
                p.text(
                    pos2(size_hdr_rect.left() + 6.0, size_hdr_rect.center().y),
                    Align2::LEFT_CENTER,
                    "Size",
                    FontId::proportional(12.0),
                    pal.text,
                );
                match form.sort_col {
                    0 => paint_header_sort_chevron(p, name_hdr_rect, form.sort_asc, pal.chevron),
                    1 => paint_header_sort_chevron(p, size_hdr_rect, form.sort_asc, pal.chevron),
                    _ => {}
                }
            }

            if let Some(tree) = &form.tree {
                flatten_visible_rows(tree, 0, None, &mut visible);
            }

            let row_w = inner_w;
            egui::ScrollArea::vertical()
                .id_salt(("export_tree_scroll", &form.instance.id, form.format as u8))
                .auto_shrink([false, false])
                .min_scrolled_height(body_h)
                .max_height(body_h)
                .show_rows(ui, row_h, visible.len(), |ui, row_range| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    let content_w = ui.available_width().max(row_w);
                    let scrollbar_reserve = if visible.len() as f32 * row_h > body_h {
                        14.0
                    } else {
                        6.0
                    };
                    let size_right = (content_w - scrollbar_reserve).max(name_col_w + 16.0);
                    let name_clip_right = (content_w - size_col_w - 4.0).max(100.0);

                    for idx in row_range {
                        let row = &visible[idx];
                        let (row_rect, row_resp) =
                            ui.allocate_exact_size(vec2(content_w, row_h), Sense::click());
                        let is_selected = form.selected_rel_paths.contains(&row.rel_path);
                        let bg = if is_selected {
                            pal.tree_selected
                        } else if idx % 2 == 0 {
                            pal.tree_base
                        } else {
                            pal.tree_alt
                        };
                        let p = ui.painter();
                        p.rect_filled(row_rect, CornerRadius::ZERO, bg);
                        if !is_selected && row_resp.hovered() {
                            p.rect_filled(row_rect, CornerRadius::ZERO, pal.tree_hover.gamma_multiply(0.45));
                        }

                        let indent = row.depth as f32 * 20.0;
                        let chevron_rect = Rect::from_min_size(
                            pos2(row_rect.left() + 6.0 + indent, row_rect.top()),
                            vec2(16.0, row_h),
                        );
                        let check_rect = Rect::from_min_size(
                            pos2(chevron_rect.right() + 4.0, row_rect.center().y - 8.0),
                            vec2(16.0, 16.0),
                        );
                        let icon_rect = Rect::from_min_size(
                            pos2(check_rect.right() + 7.0, row_rect.center().y - 8.0),
                            vec2(16.0, 16.0),
                        );

                        let chevron_resp = if row.is_dir && row.has_children {
                            let resp = ui.interact(
                                chevron_rect,
                                ui.make_persistent_id(("exp_chev", &row.rel_path)),
                                Sense::click(),
                            );
                            paint_disclosure_chevron(p, chevron_rect.center(), row.expanded, pal.chevron);
                            Some(resp)
                        } else {
                            None
                        };

                        let check_resp = ui.interact(
                            check_rect.expand(2.0),
                            ui.make_persistent_id(("exp_chk", &row.rel_path)),
                            Sense::click(),
                        );
                        check_resp.widget_info(|| egui::WidgetInfo::selected(
                            egui::WidgetType::Checkbox, check_resp.enabled(),
                            row.state == CheckState::Checked, &row.name,
                        ));
                        if row.state == CheckState::PartiallyChecked {
                            ui.ctx().accesskit_node_builder(check_resp.id, |node| {
                                node.set_toggled(egui::accesskit::Toggled::Mixed);
                            });
                        }
                        paint_checkbox_indicator(p, check_rect, row.state, check_resp.hovered(), pal);

                        if row.is_dir {
                            paint_folder_icon(p, icon_rect);
                        } else {
                            paint_file_icon(p, icon_rect);
                        }

                        let text_rect = Rect::from_min_max(
                            pos2(icon_rect.right() + 6.0, row_rect.top()),
                            pos2(name_clip_right, row_rect.bottom()),
                        );
                        p.with_clip_rect(text_rect).text(
                            pos2(text_rect.left(), row_rect.center().y),
                            Align2::LEFT_CENTER,
                            &row.name,
                            FontId::proportional(12.5),
                            pal.text,
                        );

                        if !row.is_dir {
                            p.text(
                                pos2(size_right, row_rect.center().y),
                                Align2::RIGHT_CENTER,
                                format_file_size(row.size),
                                FontId::proportional(12.5),
                                pal.text,
                            );
                        }

                        if chevron_resp.as_ref().is_some_and(|r| r.clicked()) {
                            action = Some(TreeAction::ToggleExpand(row.rel_path.clone()));
                        } else if check_resp.clicked() {
                            tree.request_focus();
                            form.focused_rel_path = Some(row.rel_path.clone());
                            action = Some(TreeAction::ToggleCheck(row.rel_path.clone()));
                        } else if row.is_dir && row.has_children && row_resp.double_clicked() {
                            tree.request_focus();
                            action = Some(TreeAction::ToggleExpand(row.rel_path.clone()));
                        } else if row_resp.clicked() {
                            tree.request_focus();
                            let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
                            if shift {
                                action = Some(TreeAction::SelectRange(idx));
                            } else if ctrl {
                                action = Some(TreeAction::ToggleSelect(row.rel_path.clone()));
                            } else {
                                action = Some(TreeAction::SelectSingle(row.rel_path.clone()));
                            }
                        }
                    }
                });
        });

    if action.is_none() && tree.has_focus() && !visible.is_empty() {
        let current_idx = form
            .focused_rel_path
            .as_deref()
            .and_then(|rel| visible.iter().position(|r| r.rel_path == rel))
            .unwrap_or(0);
        ui.input(|i| {
            if i.key_pressed(Key::ArrowDown) {
                let next = (current_idx + 1).min(visible.len() - 1);
                action = Some(TreeAction::FocusAndSelect(visible[next].rel_path.clone()));
            } else if i.key_pressed(Key::ArrowUp) {
                let prev = current_idx.saturating_sub(1);
                action = Some(TreeAction::FocusAndSelect(visible[prev].rel_path.clone()));
            } else if i.key_pressed(Key::Home) {
                action = Some(TreeAction::FocusAndSelect(visible[0].rel_path.clone()));
            } else if i.key_pressed(Key::End) {
                action = Some(TreeAction::FocusAndSelect(
                    visible[visible.len() - 1].rel_path.clone(),
                ));
            } else if i.key_pressed(Key::ArrowRight) {
                let row = &visible[current_idx];
                if row.is_dir && row.has_children && !row.expanded {
                    action = Some(TreeAction::SetExpand(row.rel_path.clone(), true));
                } else if let Some(child) = &row.first_child_rel {
                    action = Some(TreeAction::FocusAndSelect(child.clone()));
                }
            } else if i.key_pressed(Key::ArrowLeft) {
                let row = &visible[current_idx];
                if row.is_dir && row.expanded {
                    action = Some(TreeAction::SetExpand(row.rel_path.clone(), false));
                } else if let Some(parent) = &row.parent_rel {
                    action = Some(TreeAction::FocusAndSelect(parent.clone()));
                }
            } else if i.key_pressed(Key::Space) {
                let targets = if form.selected_rel_paths.is_empty() {
                    vec![visible[current_idx].rel_path.clone()]
                } else {
                    form.selected_rel_paths.iter().cloned().collect()
                };
                action = Some(TreeAction::ToggleCheckSet(targets));
            }
        });
    }

    if let Some(act) = action {
        match act {
            TreeAction::ToggleExpand(rel) => {
                if let Some(tree) = &mut form.tree
                    && let Some(node) = find_node_mut(tree, &rel)
                {
                    node.expanded = !node.expanded;
                }
            }
            TreeAction::SetExpand(rel, expanded) => {
                if let Some(tree) = &mut form.tree
                    && let Some(node) = find_node_mut(tree, &rel)
                {
                    node.expanded = expanded;
                }
            }
            TreeAction::ToggleCheck(rel) => {
                if let Some(tree) = &mut form.tree
                    && let Some(node) = find_node_mut(tree, &rel)
                {
                    let next = node.check_state() == CheckState::Unchecked;
                    node.set_checked_recursive(next);
                }
            }
            TreeAction::ToggleCheckSet(targets) => {
                if let Some(tree) = &mut form.tree {
                    let any_unchecked = targets.iter().any(|rel| !node_is_checked(tree, rel));
                    for rel in targets {
                        if let Some(node) = find_node_mut(tree, &rel) {
                            node.set_checked_recursive(any_unchecked);
                        }
                    }
                }
            }
            TreeAction::SelectSingle(rel) => {
                form.selected_rel_paths.clear();
                form.selected_rel_paths.insert(rel.clone());
                form.anchor_rel_path = Some(rel.clone());
                form.focused_rel_path = Some(rel);
            }
            TreeAction::ToggleSelect(rel) => {
                if !form.selected_rel_paths.remove(&rel) {
                    form.selected_rel_paths.insert(rel.clone());
                }
                form.anchor_rel_path = Some(rel.clone());
                form.focused_rel_path = Some(rel);
            }
            TreeAction::SelectRange(end_idx) => {
                let start_idx = form
                    .anchor_rel_path
                    .as_deref()
                    .and_then(|anchor| visible.iter().position(|r| r.rel_path == anchor))
                    .unwrap_or(end_idx);
                let (lo, hi) = if start_idx <= end_idx {
                    (start_idx, end_idx)
                } else {
                    (end_idx, start_idx)
                };
                form.selected_rel_paths.clear();
                for row in &visible[lo..=hi] {
                    form.selected_rel_paths.insert(row.rel_path.clone());
                }
                form.focused_rel_path = Some(visible[end_idx].rel_path.clone());
            }
            TreeAction::FocusAndSelect(rel) => {
                form.selected_rel_paths.clear();
                form.selected_rel_paths.insert(rel.clone());
                form.anchor_rel_path = Some(rel.clone());
                form.focused_rel_path = Some(rel);
            }
        }
    }
}

fn render_export_footer_button(
    ui: &mut Ui,
    pal: &ExportPalette,
    label: &str,
    enabled: bool,
    primary_accent: bool,
) -> egui::Response {
    let size = vec2(78.0, 24.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let p = ui.painter();
    let fill = if !enabled {
        pal.button_bg.gamma_multiply(0.75)
    } else if resp.hovered() {
        pal.button_hover
    } else {
        pal.button_bg
    };
    let stroke = if enabled && primary_accent && pal.win11_dark {
        Stroke::new(1.0_f32, pal.accent)
    } else {
        Stroke::new(1.0_f32, pal.button_border)
    };
    let text_color = if enabled { pal.text } else { pal.muted_text };
    p.rect(rect, CornerRadius::same(4), fill, stroke, StrokeKind::Inside);
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.5),
        text_color,
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    resp
}

enum FooterAction {
    None,
    Ok,
    Cancel,
}

fn render_export_footer(
    ui: &mut Ui,
    pal: &ExportPalette,
    ok_enabled: bool,
    allow_enter_submit: bool,
) -> FooterAction {
    let mut result = FooterAction::None;
    let buttons = platform_button_order(
        &[DialogButtonGroup::Accept, DialogButtonGroup::Reject],
        |group| *group,
    );
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 24.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for group in buttons {
                match group {
                    DialogButtonGroup::Accept
                        if render_export_footer_button(ui, pal, "OK", ok_enabled, true).clicked() =>
                    {
                        result = FooterAction::Ok;
                    }
                    DialogButtonGroup::Reject
                        if render_export_footer_button(ui, pal, "Cancel", true, false).clicked() =>
                    {
                        result = FooterAction::Cancel;
                    }
                    _ => {}
                }
            }
        },
    );
    if matches!(result, FooterAction::None) {
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            return FooterAction::Cancel;
        }
        if allow_enter_submit && ok_enabled && ui.input(|i| i.key_pressed(Key::Enter)) {
            return FooterAction::Ok;
        }
    }
    result
}

fn pick_export_destination(
    form: &mut PackExportForm,
    title: String,
    filter_name: &str,
    extensions: &[&str],
    default_file_name: String,
    default_extension: &str,
) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(mut destination) = form.test_destination.take() {
        if destination.extension().is_none() {
            destination.set_extension(default_extension);
        }
        return Some(destination);
    }
    #[cfg(not(test))]
    let _ = form;
    let mut destination = rfd::FileDialog::new()
        .set_title(title)
        .add_filter(filter_name, extensions)
        .set_file_name(default_file_name)
        .save_file()?;
    if destination.extension().is_none() {
        destination.set_extension(default_extension);
    }
    Some(destination)
}

impl Launcher {
    pub(super) fn pack_export_dialog(
        &mut self,
        ui: &mut Ui,
        form: &mut PackExportForm,
        _height: f32,
    ) -> bool {
        let global_max_mb = self
            .preferences
            .max_mb
            .unwrap_or_else(|| self.preferences.launch_settings().max_mb);
        if !ui.is_sizing_pass() {
            form.ensure_loaded(&self.store, global_max_mb);
        }
        let pal = ExportPalette::from_ctx(ui.ctx());
        ui.visuals_mut().window_fill = pal.window_bg;
        if form.working {
            ui.disable();
        }
        let keep_open = match form.format {
            Format::PrismZip => self.render_export_instance_zip(ui, &pal, form),
            Format::Modrinth | Format::CurseForge => self.render_export_pack_dialog(ui, &pal, form),
        };
        form.working || keep_open
    }

    fn render_export_instance_zip(
        &mut self,
        ui: &mut Ui,
        pal: &ExportPalette,
        form: &mut PackExportForm,
    ) -> bool {
        let footer_reserve = 32.0;
        let tree_h = (ui.available_height() - footer_reserve).max(120.0);
        let tree_w = ui.available_width();
        render_export_tree_view(ui, pal, form, tree_w, tree_h);
        ui.add_space(8.0);

        match render_export_footer(ui, pal, form.can_export(), true) {
            FooterAction::Cancel => {
                if let Err(error) = form.persist_choices(&self.store) {
                    self.show_error(error.context("Save export settings"));
                }
                false
            }
            FooterAction::Ok => self.handle_export_ok(ui.ctx(), form),
            FooterAction::None => true,
        }
    }

    fn render_export_pack_dialog(
        &mut self,
        ui: &mut Ui,
        pal: &ExportPalette,
        form: &mut PackExportForm,
    ) -> bool {
        let is_modrinth = form.format == Format::Modrinth;
        let footer_top = ui.max_rect().bottom() - 24.0;
        let mut summary_focused = false;
        let mut dummy_focus_false = false;

        ui.spacing_mut().item_spacing.y = 0.0;
        settings_group_box(ui, "Description", |ui| {
            ui.set_width(ui.available_width());
            let inner_w = ui.available_width();
            let label_w = 50.0_f32;
            let field_w = (inner_w - label_w - 8.0).max(100.0);

            ui.spacing_mut().item_spacing.y = 7.0;
            ui.horizontal(|ui| {
                ui.add_sized(
                    vec2(label_w, 22.0),
                    egui::Label::new(RichText::new(tr("Name:")).color(pal.text)),
                );
                let mut focus_flag = form.focus_name_requested;
                export_singleline_edit(
                    ui,
                    pal,
                    &mut form.name,
                    &form.instance_name,
                    &mut focus_flag,
                    field_w,
                );
                form.focus_name_requested = focus_flag;
            });

            ui.horizontal(|ui| {
                ui.add_sized(
                    vec2(label_w, 22.0),
                    egui::Label::new(RichText::new(tr("Version:")).color(pal.text)),
                );
                export_singleline_edit(
                    ui,
                    pal,
                    &mut form.version,
                    "",
                    &mut dummy_focus_false,
                    field_w,
                );
            });

            if is_modrinth {
                ui.label(RichText::new(tr("Summary")).color(pal.text));
                let summary_resp =
                    export_multiline_edit(ui, pal, &mut form.summary, inner_w, 96.0);
                summary_focused = summary_resp.has_focus();
            } else {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        vec2(label_w, 22.0),
                        egui::Label::new(RichText::new(tr("Author:")).color(pal.text)),
                    );
                    export_singleline_edit(
                        ui,
                        pal,
                        &mut form.author,
                        "",
                        &mut dummy_focus_false,
                        field_w,
                    );
                });
            }
        });

        ui.add_space(8.0);

        settings_group_box(ui, "Options", |ui| {
            ui.set_width(ui.available_width());
            let inner_w = ui.available_width();
            ui.spacing_mut().item_spacing.y = 6.0;

            if !is_modrinth {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    export_checkbox(
                        ui,
                        pal,
                        &mut form.recommended_memory_enabled,
                        "Recommended Memory:",
                    );
                    ui.add_enabled_ui(form.recommended_memory_enabled, |ui| {
                        settings_spinbox(
                            ui,
                            &mut form.recommended_memory_mb,
                            SpinboxSpec {
                                label: "Recommended memory",
                                range: 8..=32_768,
                                step: 128,
                                width: 118.0,
                                suffix: " MiB",
                                ..Default::default()
                            },
                        );
                    });
                });
            }

            ui.label(RichText::new(tr("Files")).color(pal.text));
            // Reserve 6px spacing + 20px optional checkbox + 10px bottom groupbox padding + 8px footer gap.
            let tree_h = (footer_top - 44.0 - ui.cursor().top()).max(80.0);
            render_export_tree_view(ui, pal, form, inner_w, tree_h);

            export_checkbox(
                ui,
                pal,
                &mut form.optional_files,
                "Mark disabled files as optional",
            );
        });

        ui.add_space(8.0);
        match render_export_footer(ui, pal, form.can_export(), !summary_focused) {
            FooterAction::Cancel => {
                if let Err(error) = form.persist_choices(&self.store) {
                    self.show_error(error.context("Save export settings"));
                }
                false
            }
            FooterAction::Ok => self.handle_export_ok(ui.ctx(), form),
            FooterAction::None => true,
        }
    }

    fn handle_export_ok(&mut self, ctx: &egui::Context, form: &mut PackExportForm) -> bool {
        if let Err(error) = form.persist_choices(&self.store) {
            self.show_error(error.context("Save export settings"));
            return true;
        }
        match form.format {
            Format::PrismZip => {
                let default_name = format!("{}.zip", form.instance.name);
                let Some(destination) = pick_export_destination(
                    form,
                    format!("Export {}", form.instance.name),
                    "ZIP Archive",
                    &["zip"],
                    default_name,
                    "zip",
                ) else {
                    return true;
                };
                if let Ok(true) = save_custom_icon_to_instance(&self.store, &form.instance) {
                    form.reload_tree();
                }
                let included = form.collect_included_for_export();
                self.start_zip_export(ctx, form, destination, included);
                true
            }
            Format::Modrinth => {
                let name = form.effective_pack_name().to_owned();
                let default_name = format!("{name}.mrpack");
                let Some(destination) = pick_export_destination(
                    form,
                    format!("Export {name}"),
                    "Modrinth pack",
                    &["mrpack"],
                    default_name,
                    "mrpack",
                ) else {
                    return true;
                };
                let included = form.collect_included_for_export();
                self.start_mrpack_export(ctx, form, destination, name, included);
                true
            }
            Format::CurseForge => {
                let name = form.effective_pack_name().to_owned();
                let default_name = format!("{name}.zip");
                let Some(destination) = pick_export_destination(
                    form,
                    format!("Export {name}"),
                    "CurseForge pack",
                    &["zip"],
                    default_name,
                    "zip",
                ) else {
                    return true;
                };
                let included = form.collect_included_for_export();
                self.start_zip_export(ctx, form, destination, included);
                true
            }
        }
    }

    fn start_zip_export(
        &mut self,
        ctx: &egui::Context,
        form: &mut PackExportForm,
        destination: PathBuf,
        included: Vec<PathBuf>,
    ) {
        form.working = true;
        let progress = self.begin_active_progress(ctx, "Please wait...", "Searching for files...");
        progress.set_abortable(true, true);
        let cancelled = progress.cancelled_arc();
        let worker_progress = Arc::clone(&progress);
        let (tx, worker_ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        let instance = form.instance.clone();
        let curseforge = (form.format == Format::CurseForge).then(|| {
            let client = self.curseforge_client().ok();
            let name = form.effective_pack_name().to_owned();
            let version = form.version.trim().to_owned();
            let author = form.author.trim().to_owned();
            let memory = form.recommended_memory_enabled.then_some(form.recommended_memory_mb);
            (client, name, version, author, memory, form.optional_files)
        });
        if let Err(error) = thread::Builder::new()
            .name("pack-export-zip".into())
            .spawn(move || {
                let result = super::run_guarded(|| {
                    Store::new(root).and_then(|store| {
                        if let Some((client, name, version, author, memory, optional)) = curseforge {
                            store.export_curseforge(&instance, &destination, FlameExportOptions {
                                name: &name, version: &version, author: &author,
                                recommended_ram: memory, optional_files: optional,
                                included_files: &included,
                            }, client.as_ref(), &worker_progress)
                        } else {
                            store.export_zip_filtered_with_progress(
                                &instance,
                                &destination,
                                Some(&included),
                                Some(&worker_progress),
                                &cancelled,
                            )
                        }
                    })
                });
                let _ = tx.send(Event::PackExported(result));
                worker_ctx.request_repaint();
            })
        {
            form.working = false;
            self.clear_active_progress();
            self.show_error(error.into());
        }
    }

    fn start_mrpack_export(
        &mut self,
        ctx: &egui::Context,
        form: &mut PackExportForm,
        destination: PathBuf,
        name: String,
        included: Vec<PathBuf>,
    ) {
        form.working = true;
        let progress = self.begin_active_progress(ctx, "Please wait...", "Searching for files...");
        progress.set_abortable(true, true);
        let cancelled = progress.cancelled_arc();
        let worker_progress = Arc::clone(&progress);
        let (tx, worker_ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        let instance = form.instance.clone();
        let (version, summary, optional) = (
            form.version.clone(),
            form.summary.clone(),
            form.optional_files,
        );
        if let Err(error) = thread::Builder::new()
            .name("pack-export-mrpack".into())
            .spawn(move || {
                let result = super::run_guarded(|| {
                    Store::new(root).and_then(|store| {
                        store.export_mrpack_with_progress(
                            &instance,
                            &destination,
                            MrpackExportOptions {
                                name: name.trim(),
                                version: version.trim(),
                                summary: summary.trim(),
                                optional_files: optional,
                                included_files: &included,
                                lookup_unindexed: true,
                                cancelled: Some(&cancelled),
                                on_progress: None,
                            },
                            Some(&worker_progress),
                        )
                    })
                });
                let _ = tx.send(Event::PackExported(result));
                worker_ctx.request_repaint();
            })
        {
            form.working = false;
            self.clear_active_progress();
            self.show_error(error.into());
        }
    }

    pub(super) fn finish_pack_export(&mut self, result: Result<()>) {
        let instance_name = {
            let Some(Dialog::Export(form)) = &mut self.dialog else {
                return;
            };
            if !form.working {
                return;
            }
            form.working = false;
            form.instance.name.clone()
        };
        let aborted = self
            .active_progress
            .as_ref()
            .is_some_and(|state| state.progress.is_cancelled());
        self.clear_active_progress();
        match result {
            Ok(()) => {
                self.flash = format!("Exported {instance_name}.");
                self.dialog = None;
            }
            Err(_) if aborted => {
                self.flash = "Export cancelled.".into();
            }
            Err(error) => self.show_error(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_formats_scan_game_dir_and_exclude_index_and_pw_toml() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("26.3 SMP", "", "1.21.1", "grass")?;
        fs::write(instance.path.join("prism-rust-launch.log"), "log")?;
        fs::create_dir_all(instance.game_dir().join("mods/.index"))?;
        fs::write(
            instance.game_dir().join("mods/.index/sodium.pw.toml"),
            "name = \"Sodium\"",
        )?;
        fs::write(instance.game_dir().join("mods/sodium.jar"), "jar")?;
        fs::create_dir_all(instance.game_dir().join("config"))?;
        fs::write(instance.game_dir().join("config/sodium.json"), "{}")?;
        fs::write(instance.game_dir().join("extra.pw.toml"), "toml")?;

        for format in [Format::Modrinth, Format::CurseForge] {
            let mut form = PackExportForm::new_with_format(instance.clone(), format);
            form.ensure_loaded(&store, 4096);
            let names: Vec<&str> = form
                .tree
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(|node| node.name.as_str())
                .collect();
            assert_eq!(names, vec!["config", "mods"]);
            let mods = &form.tree.as_ref().unwrap()[1];
            let mod_children: Vec<&str> = mods.children.iter().map(|n| n.name.as_str()).collect();
            assert_eq!(mod_children, vec!["sodium.jar"]);
        }
        Ok(())
    }

    #[test]
    fn pack_and_instance_share_packignore_relative_to_instance_root() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("26.3 SMP", "", "1.21.1", "grass")?;
        fs::create_dir_all(instance.game_dir().join("config"))?;
        fs::write(instance.game_dir().join("config/a.toml"), "a")?;
        fs::create_dir_all(instance.game_dir().join("saves"))?;
        fs::write(instance.game_dir().join("saves/world.dat"), "w")?;
        fs::write(
            instance.path.join(".packignore"),
            "instance.cfg\nminecraft/saves\n",
        )?;

        let mut modrinth = PackExportForm::new_with_format(instance.clone(), Format::Modrinth);
        modrinth.ensure_loaded(&store, 4096);
        assert_eq!(
            modrinth.collect_included_for_export(),
            vec![PathBuf::from("config/a.toml")]
        );
        // Uncheck config inside Modrinth, persist choices -> instance.cfg rule must stay intact!
        modrinth.tree.as_mut().unwrap()[0].set_checked_recursive(false);
        modrinth.persist_choices(&store)?;

        let ignore_raw = fs::read_to_string(instance.path.join(".packignore"))?;
        let lines: Vec<&str> = ignore_raw.lines().collect();
        assert!(lines.contains(&"instance.cfg"));
        assert!(lines.contains(&"minecraft/config"));
        assert!(lines.contains(&"minecraft/saves"));

        let mut cf = PackExportForm::new_with_format(instance, Format::CurseForge);
        cf.ensure_loaded(&store, 4096);
        assert!(cf.collect_included_for_export().is_empty());
        Ok(())
    }

    #[test]
    fn export_name_defaults_empty_and_validation_matches_upstream() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("26.3 SMP", "", "1.21.1", "grass")?;

        let mut mr = PackExportForm::new_with_format(instance.clone(), Format::Modrinth);
        mr.ensure_loaded(&store, 4096);
        assert_eq!(mr.name, "");
        assert_eq!(mr.instance_name, "26.3 SMP");
        assert_eq!(mr.version, "1.0.0");
        assert!(
            mr.can_export(),
            "empty Name should still permit OK via placeholder fallback"
        );

        mr.version.clear();
        assert!(
            !mr.can_export(),
            "empty Version in Modrinth should disable OK"
        );

        let mut cf = PackExportForm::new_with_format(instance, Format::CurseForge);
        cf.ensure_loaded(&store, 4096);
        assert_eq!(cf.name, "");
        cf.version.clear();
        assert!(
            cf.can_export(),
            "CurseForge OK stays enabled per ExportPackDialog::validate"
        );
        Ok(())
    }

    #[test]
    fn recommended_memory_resolves_global_and_instance_max_mem_capped_at_12288() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("26.3 SMP", "", "1.21.1", "grass")?;

        let mut cf = PackExportForm::new_with_format(instance.clone(), Format::CurseForge);
        cf.ensure_loaded(&store, 10_096);
        assert!(!cf.recommended_memory_enabled);
        assert_eq!(cf.recommended_memory_mb, 10_096);

        let mut cf_high = PackExportForm::new_with_format(instance.clone(), Format::CurseForge);
        cf_high.ensure_loaded(&store, 16_384);
        assert!(!cf_high.recommended_memory_enabled);
        assert_eq!(cf_high.recommended_memory_mb, 12_288);

        store.save_export_settings(
            &instance,
            &[
                ("OverrideMemory", Some("true")),
                ("MaxMemAlloc", Some("6144")),
            ],
            None,
        )?;
        let mut cf_inst = PackExportForm::new_with_format(instance, Format::CurseForge);
        cf_inst.ensure_loaded(&store, 10_096);
        assert!(!cf_inst.recommended_memory_enabled);
        assert_eq!(cf_inst.recommended_memory_mb, 6144);
        Ok(())
    }

    #[test]
    fn tree_sort_and_initial_expansion_match_file_ignore_proxy() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("26.3 SMP", "", "1.21.1", "grass")?;
        fs::create_dir_all(instance.game_dir().join("config"))?;
        fs::write(instance.game_dir().join("config/z.txt"), "1")?;
        fs::create_dir_all(instance.game_dir().join("coremods"))?;
        fs::write(instance.game_dir().join("coremods/a.txt"), "2")?;
        fs::write(instance.game_dir().join("pack2.txt"), "aa")?;
        fs::write(instance.game_dir().join("pack10.txt"), "bbbbbb")?;
        fs::write(instance.path.join(".packignore"), "minecraft/coremods\n")?;

        let mut zip_form = PackExportForm::new_with_format(instance.clone(), Format::PrismZip);
        zip_form.ensure_loaded(&store, 4096);
        let root_nodes = zip_form.tree.as_ref().unwrap();
        let mc = root_nodes.iter().find(|n| n.name == "minecraft").unwrap();
        assert_eq!(mc.check_state(), CheckState::PartiallyChecked);
        assert!(mc.expanded, "mixed children should auto-expand minecraft");
        assert!(
            !mc.children
                .iter()
                .find(|n| n.name == "config")
                .unwrap()
                .expanded
        );

        let mut pack_form = PackExportForm::new_with_format(instance, Format::Modrinth);
        pack_form.ensure_loaded(&store, 4096);
        let top = pack_form.tree.as_ref().unwrap();
        let names: Vec<&str> = top.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["config", "coremods", "pack2.txt", "pack10.txt"]);
        assert!(!top[0].expanded);

        pack_form.set_sort(0, false);
        let desc_names: Vec<&str> = pack_form
            .tree
            .as_ref()
            .unwrap()
            .iter()
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(
            desc_names,
            vec!["pack10.txt", "pack2.txt", "coremods", "config"]
        );
        Ok(())
    }

    #[test]
    fn save_custom_icon_copies_icon_before_zip_export() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        fs::create_dir_all(store.icons_dir())?;
        fs::write(store.icons_dir().join("custom_pack.png"), b"pngdata")?;
        let instance = store.create("26.3 SMP", "", "1.21.1", "custom_pack")?;

        assert!(!instance.path.join("custom_pack.png").exists());
        let saved = save_custom_icon_to_instance(&store, &instance)?;
        assert!(saved);
        assert_eq!(fs::read(instance.path.join("custom_pack.png"))?, b"pngdata");
        Ok(())
    }

    #[test]
    fn export_settings_and_modrinth_selection_are_shared_across_formats() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::new(tmp.path().to_owned())?;
        let instance = store.create("Example", "", "1.21.1", "grass")?;
        fs::write(instance.game_dir().join("options.txt"), "fov:70")?;

        let mut modrinth = PackExportForm::new_with_format(instance.clone(), Format::Modrinth);
        modrinth.ensure_loaded(&store, 4096);
        modrinth.name = "Pack".into();
        modrinth.version = "2.0.0".into();
        modrinth.summary = "First line\nSecond line".into();
        modrinth.optional_files = false;
        modrinth.tree.as_mut().unwrap()[0].set_checked_recursive(false);
        modrinth.save_choices(&store)?;
        assert!(load_packignore(&instance.path).contains("minecraft/options.txt"));

        let mut curseforge = PackExportForm::new_with_format(instance.clone(), Format::CurseForge);
        curseforge.restore_settings(&store)?;
        curseforge.settings_loaded = true;
        assert_eq!(curseforge.name, "Pack");
        assert_eq!(curseforge.version, "2.0.0");
        assert!(!curseforge.optional_files);
        curseforge.author = "Author".into();
        curseforge.recommended_memory_enabled = true;
        curseforge.recommended_memory_mb = 6144;
        curseforge.tree = None;
        curseforge.save_choices(&store)?;

        modrinth.restore_settings(&store)?;
        assert_eq!(modrinth.summary, "First line\nSecond line");
        assert_eq!(modrinth.author, "Author");
        assert!(modrinth.recommended_memory_enabled);
        assert_eq!(modrinth.recommended_memory_mb, 6144);
        Ok(())
    }

    #[test]
    fn format_file_size_formats_correctly() {
        assert_eq!(format_file_size(0), "0 bytes");
        assert_eq!(format_file_size(500), "500 bytes");
        assert_eq!(format_file_size(2918), "2.85 KiB");
        assert_eq!(format_file_size(1320), "1.29 KiB");
        assert_eq!(format_file_size(1048576), "1.00 MiB");
    }

    #[test]
    fn export_child_checkbox_keeps_accessible_focus() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Export", "", "1.21.1", "grass")?;
        let mods = instance.game_dir().join("mods");
        fs::create_dir_all(&mods)?;
        fs::write(mods.join("test.jar"), b"test")?;
        fs::write(mods.join("other.jar"), b"other")?;
        let mut form = PackExportForm::new_with_format(instance, Format::Modrinth);
        form.ensure_loaded(&store, 4096);
        let folder = &mut form.tree.as_mut().unwrap()[0];
        assert_eq!(folder.name, "mods");
        folder.expanded = true;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut consumer = None;
        let mut frame = |events| {
            let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_export_tree_view(ui, &ExportPalette::from_ctx(ctx), &mut form, 500.0, 300.0);
                });
            });
            super::super::accessibility::verify_tree_update(
                &mut consumer, output.platform_output.accesskit_update.unwrap(),
            );
            output.shapes
        };
        let shapes = frame(vec![]);
        let pos = shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == "test.jar" =>
                Some(pos2(t.pos.x - 37.0, t.pos.y + t.galley.size().y / 2.0)),
            _ => None,
        }).expect("test.jar row");
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            }]);
        }
        frame(vec![]);
        let folder = &form.tree.as_ref().unwrap()[0];
        assert_eq!(folder.check_state(), CheckState::PartiallyChecked);
        assert!(!folder.children.iter().find(|file| file.name == "test.jar").unwrap().checked);
        Ok(())
    }

    #[test]
    fn export_tree_node_check_states_and_recursion() {
        let child1 = ExportTreeNode {
            name: "file1.txt".into(),
            rel_path: "dir/file1.txt".into(),
            is_dir: false,
            size: 100,
            checked: true,
            expanded: false,
            children: Vec::new(),
        };
        let child2 = ExportTreeNode {
            name: "file2.txt".into(),
            rel_path: "dir/file2.txt".into(),
            is_dir: false,
            size: 200,
            checked: true,
            expanded: false,
            children: Vec::new(),
        };
        let mut parent = ExportTreeNode {
            name: "dir".into(),
            rel_path: "dir".into(),
            is_dir: true,
            size: 300,
            checked: true,
            expanded: false,
            children: vec![child1, child2],
        };

        assert_eq!(parent.check_state(), CheckState::Checked);

        // Uncheck child1 -> parent becomes partially checked
        parent.children[0].checked = false;
        assert_eq!(parent.check_state(), CheckState::PartiallyChecked);

        // Uncheck child2 -> parent becomes unchecked
        parent.children[1].checked = false;
        assert_eq!(parent.check_state(), CheckState::Unchecked);

        // Check recursive
        parent.set_checked_recursive(true);
        assert_eq!(parent.check_state(), CheckState::Checked);
        assert!(parent.children[0].checked);
        assert!(parent.children[1].checked);

        // Collect included files
        let mut included = Vec::new();
        parent.collect_included_files(&mut included);
        assert_eq!(included.len(), 2);
        assert_eq!(included[0], PathBuf::from("dir/file1.txt"));
        assert_eq!(included[1], PathBuf::from("dir/file2.txt"));

        // Uncheck recursive and collect blocked paths
        parent.children[0].checked = false;
        let mut blocked = Vec::new();
        parent.collect_blocked_paths(&mut blocked);
        assert_eq!(blocked, vec!["dir/file1.txt".to_string()]);
    }

    #[test]
    fn export_tree_sorting_directories_first_and_alphabetical() {
        let mut nodes = [
            ExportTreeNode {
                name: "instance.cfg".into(),
                rel_path: "instance.cfg".into(),
                is_dir: false,
                size: 2918,
                checked: true,
                expanded: false,
                children: Vec::new(),
            },
            ExportTreeNode {
                name: "minecraft".into(),
                rel_path: "minecraft".into(),
                is_dir: true,
                size: 0,
                checked: true,
                expanded: false,
                children: Vec::new(),
            },
            ExportTreeNode {
                name: "mmc-pack.json".into(),
                rel_path: "mmc-pack.json".into(),
                is_dir: false,
                size: 1320,
                checked: true,
                expanded: false,
                children: Vec::new(),
            },
            ExportTreeNode {
                name: ".packignore".into(),
                rel_path: ".packignore".into(),
                is_dir: false,
                size: 0,
                checked: true,
                expanded: false,
                children: Vec::new(),
            },
        ];

        sort_tree_nodes(&mut nodes, 0, true);

        assert_eq!(nodes[0].name, "minecraft");
        assert_eq!(nodes[1].name, ".packignore");
        assert_eq!(nodes[2].name, "instance.cfg");
        assert_eq!(nodes[3].name, "mmc-pack.json");
    }
}
