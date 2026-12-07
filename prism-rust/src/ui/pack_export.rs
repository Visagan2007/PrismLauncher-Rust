use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::{
    dialog_buttons, egui, thread, Arc, Artwork, Color32, Dialog, Event, FontId, Instance,
    Launcher, Pos2, Result, Sense, Store, Stroke, Ui, pos2, vec2,
};
use egui::Rect;
use crate::instances::MrpackExportOptions;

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

    pub fn has_included_files(&self) -> bool {
        if self.is_dir {
            self.children.iter().any(Self::has_included_files)
        } else {
            self.checked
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

    pub fn collect_blocked_paths(&self, list: &mut Vec<String>) {
        match self.check_state() {
            CheckState::Unchecked => {
                list.push(self.rel_path.clone());
            }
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
    if bytes == 0 {
        return "0 bytes".to_string();
    }
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let kib = bytes as f64 / 1024.0;
    if kib < 1024.0 {
        return format!("{kib:.2} KiB");
    }
    let mib = kib / 1024.0;
    if mib < 1024.0 {
        return format!("{mib:.2} MiB");
    }
    let gib = mib / 1024.0;
    format!("{gib:.2} GiB")
}

fn load_packignore(instance_root: &Path) -> HashSet<String> {
    let path = instance_root.join(".packignore");
    let Ok(content) = fs::read_to_string(&path) else {
        return HashSet::new();
    };
    content
        .lines()
        .map(|line| line.trim().replace('\\', "/"))
        .filter(|line| !line.is_empty())
        .collect()
}

fn normalized_export_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn blocked_path(path: &str, entry: &str) -> bool {
    path == entry || path.strip_prefix(entry).is_some_and(|suffix| suffix.starts_with('/'))
}

fn scan_export_tree(
    instance_root: &Path,
    rel_dir: &Path,
    blocked: &HashSet<String>,
) -> Vec<ExportTreeNode> {
    let dir_path = instance_root.join(rel_dir);
    let Ok(entries) = fs::read_dir(&dir_path) else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().to_string();
        if matches!(file_name.as_str(), ".DS_Store" | "thumbs.db" | "Thumbs.db") {
            continue;
        }
        let rel_path_buf = if rel_dir.as_os_str().is_empty() {
            PathBuf::from(&file_name)
        } else {
            rel_dir.join(&file_name)
        };
        let rel_path_str = rel_path_buf.to_string_lossy().replace('\\', "/");
        if matches!(
            rel_path_str.as_str(),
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
            continue;
        }

        let Ok(metadata) = fs::symlink_metadata(entry.path()) else { continue };
        if !crate::instances::icon::plain_entry(&metadata) || !(metadata.is_dir() || metadata.is_file()) {
            continue;
        }
        let is_dir = metadata.is_dir();
        let is_blocked = blocked.iter().any(|entry| blocked_path(&rel_path_str, entry));

        if is_dir {
            let children = scan_export_tree(instance_root, &rel_path_buf, blocked);
            let size = children.iter().map(|c| c.size).sum();
            let has_unchecked = children.iter().any(|c| !c.checked);
            nodes.push(ExportTreeNode {
                name: file_name,
                rel_path: rel_path_str,
                is_dir: true,
                size,
                checked: !is_blocked && !has_unchecked,
                expanded: false,
                children,
            });
        } else {
            let size = metadata.len();
            nodes.push(ExportTreeNode {
                name: file_name,
                rel_path: rel_path_str,
                is_dir: false,
                size,
                checked: !is_blocked,
                expanded: false,
                children: Vec::new(),
            });
        }
    }

    nodes.sort_by_cached_key(|node| (!node.is_dir, node.name.to_lowercase()));

    nodes
}

fn render_tree_header(ui: &mut Ui, width: f32) {
    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let height = 24.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme.active.base);
    ui.painter().line_segment(
        [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
        Stroke::new(1.0_f32, theme.border_color()),
    );

    ui.painter().text(
        pos2(rect.left() + 28.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        "Name",
        FontId::proportional(12.0),
        theme.active.text,
    );

    // Centered sort indicator for Section 0 (Name) matching upstream Qt QHeaderView
    let name_sec_width = (rect.width() - 90.0).max(60.0);
    ui.painter().text(
        pos2(rect.left() + name_sec_width * 0.5, rect.top() + 4.0),
        egui::Align2::CENTER_TOP,
        "^",
        FontId::proportional(11.0),
        theme.muted_text_color(),
    );

    ui.painter().text(
        pos2(rect.right() - 20.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        "Size",
        FontId::proportional(12.0),
        theme.active.text,
    );
}

fn render_tree_node(
    ui: &mut Ui,
    artwork: &Artwork,
    node: &mut ExportTreeNode,
    depth: usize,
    row_index: &mut usize,
    table_width: f32,
) {
    let row_height = 22.0;
    let (row_rect, row_resp) = ui.allocate_exact_size(vec2(table_width, row_height), Sense::click());
    *row_index += 1;

    let theme = super::theme::ResolvedTheme::from_ctx(ui.ctx());
    let bg_color = if row_resp.hovered() {
        theme.hover_fill()
    } else if *row_index % 2 == 1 {
        theme.active.alternate_base
    } else {
        Color32::TRANSPARENT
    };
    if bg_color != Color32::TRANSPARENT {
        ui.painter().rect_filled(row_rect, 0.0, bg_color);
    }

    let indent = depth as f32 * 18.0 + 8.0;
    let x_cursor = row_rect.left() + indent;

    if node.is_dir {
        let arrow_rect = Rect::from_min_size(pos2(x_cursor, row_rect.top() + 3.0), vec2(14.0, 16.0));
        let arrow_resp = ui.interact(
            arrow_rect,
            ui.id().with("arr").with(&node.rel_path),
            Sense::click(),
        );
        let arrow_symbol = if node.expanded { "▾" } else { "▸" };
        ui.painter().text(
            arrow_rect.center(),
            egui::Align2::CENTER_CENTER,
            arrow_symbol,
            FontId::proportional(11.0),
            if arrow_resp.hovered() { theme.active.text } else { theme.muted_text_color() },
        );
        if arrow_resp.clicked() {
            node.expanded = !node.expanded;
        }
    }

    // Checkbox is aligned at x_cursor + 16.0 for both folders and files
    let cb_rect = Rect::from_min_size(pos2(x_cursor + 16.0, row_rect.top() + 4.0), vec2(14.0, 14.0));
    let cb_resp = ui.interact(
        cb_rect,
        ui.id().with("cb").with(&node.rel_path),
        Sense::click(),
    );
    let state = node.check_state();

    let (cb_fill, cb_stroke, mark_color) = match state {
        CheckState::Checked | CheckState::PartiallyChecked => (
            theme.active.highlight,
            Stroke::new(1.0_f32, theme.active.highlight),
            theme.active.highlighted_text,
        ),
        CheckState::Unchecked => (
            if cb_resp.hovered() { theme.button_hover_fill() } else { theme.active.base },
            Stroke::new(
                1.0_f32,
                if cb_resp.hovered() { theme.active.highlight } else { theme.control_border_color() },
            ),
            Color32::TRANSPARENT,
        ),
    };
    ui.painter().rect(cb_rect, 2.0, cb_fill, cb_stroke, egui::StrokeKind::Inside);
    match state {
        CheckState::Checked => {
            let p1 = pos2(cb_rect.left() + 3.0, cb_rect.center().y);
            let p2 = pos2(cb_rect.left() + 5.5, cb_rect.bottom() - 3.5);
            let p3 = pos2(cb_rect.right() - 3.0, cb_rect.top() + 3.5);
            ui.painter().line_segment([p1, p2], Stroke::new(1.6_f32, mark_color));
            ui.painter().line_segment([p2, p3], Stroke::new(1.6_f32, mark_color));
        }
        CheckState::PartiallyChecked => {
            let p1 = pos2(cb_rect.left() + 3.0, cb_rect.center().y);
            let p2 = pos2(cb_rect.right() - 3.0, cb_rect.center().y);
            ui.painter().line_segment([p1, p2], Stroke::new(1.6_f32, mark_color));
        }
        CheckState::Unchecked => {}
    }

    if cb_resp.clicked() {
        let new_val = match state {
            CheckState::Checked => false,
            CheckState::Unchecked | CheckState::PartiallyChecked => true,
        };
        node.set_checked_recursive(new_val);
    }

    // Icon slot at x_cursor + 36.0 (16x16px)
    let icon_rect = Rect::from_min_size(pos2(x_cursor + 36.0, row_rect.top() + 3.0), vec2(16.0, 16.0));
    let glyph_key = if node.is_dir { "viewfolder" } else { "notes" };
    if let Some(tex) = artwork.glyphs.get(glyph_key) {
        ui.painter().image(
            tex.id(),
            icon_rect,
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        ui.painter().text(
            icon_rect.center(),
            egui::Align2::CENTER_CENTER,
            if node.is_dir { "📁" } else { "📄" },
            FontId::proportional(12.0),
            theme.active.text,
        );
    }

    let text_x = x_cursor + 58.0;
    let text_color = if row_resp.hovered() {
        theme.active.window_text
    } else {
        theme.active.text
    };
    ui.painter().text(
        pos2(text_x, row_rect.center().y),
        egui::Align2::LEFT_CENTER,
        &node.name,
        FontId::proportional(12.5),
        text_color,
    );

    if !node.is_dir {
        let size_str = format_file_size(node.size);
        ui.painter().text(
            pos2(row_rect.right() - 20.0, row_rect.center().y),
            egui::Align2::RIGHT_CENTER,
            size_str,
            FontId::proportional(12.0),
            theme.muted_text_color(),
        );
    }

    if node.is_dir && row_resp.double_clicked() {
        node.expanded = !node.expanded;
    }

    if node.is_dir && node.expanded {
        for child in &mut node.children {
            render_tree_node(ui, artwork, child, depth + 1, row_index, table_width);
        }
    }
}

pub(super) struct PackExportForm {
    instance: Instance,
    format: Format,
    name: String,
    version: String,
    summary: String,
    author: String,
    recommended_memory_enabled: bool,
    recommended_memory_mb: u32,
    optional_files: bool,
    files: Option<Vec<(PathBuf, bool)>>,
    settings_loaded: bool,
    tree: Option<Vec<ExportTreeNode>>,
    pub(super) working: bool,
    #[cfg(test)]
    pub(super) test_destination: Option<PathBuf>,
}

impl PackExportForm {
    pub(super) fn new(instance: Instance) -> Self {
        Self::new_with_format(instance, Format::PrismZip)
    }

    fn restore_settings(&mut self, store: &Store) -> Result<()> {
        let settings = store.export_settings(&self.instance)?;
        if let Some(value) = settings.get("ExportName") {
            self.name = value;
        }
        if let Some(value) = settings.get("ExportVersion") {
            self.version = value;
        }
        if let Some(value) = settings.get("ExportOptionalFiles") {
            self.optional_files = value.eq_ignore_ascii_case("true") || value == "1";
        }
        self.summary = settings.get("ExportSummary").unwrap_or_default();
        self.author = settings.get("ExportAuthor").unwrap_or_default();
        let memory = settings.get("ExportRecommendedRAM").and_then(|value| value.parse::<u32>().ok());
        self.recommended_memory_enabled = memory.is_some_and(|value| value > 0);
        if let Some(memory) = memory.filter(|value| *value > 0) {
            self.recommended_memory_mb = memory;
        } else if let Some(max) = settings.get("MaxMemAlloc").and_then(|value| value.parse::<u32>().ok()) {
            self.recommended_memory_mb = max.min(12 * 1024);
        }
        Ok(())
    }

    pub(super) fn save_choices(&self, store: &Store) -> Result<()> {
        if !self.settings_loaded {
            return Ok(());
        }
        let memory = self.recommended_memory_mb.to_string();
        let mut settings = Vec::new();
        if self.format != Format::PrismZip {
            settings.extend([
                ("ExportName", Some(self.name.as_str())),
                ("ExportVersion", Some(self.version.as_str())),
                ("ExportOptionalFiles", Some(if self.optional_files { "true" } else { "false" })),
            ]);
            if self.format == Format::Modrinth {
                settings.push(("ExportSummary", Some(self.summary.as_str())));
            } else {
                settings.extend([
                    ("ExportAuthor", Some(self.author.as_str())),
                    ("ExportRecommendedRAM", self.recommended_memory_enabled.then_some(memory.as_str())),
                ]);
            }
        }
        let blocked = match self.format {
            Format::Modrinth => self.files.as_ref().map(|files| {
                let mut blocked = load_packignore(&self.instance.path);
                let game = self.instance.game_dir();
                let prefix = game.strip_prefix(&self.instance.path).unwrap_or(Path::new(""));
                for (path, selected) in files {
                    if *selected {
                        let path = normalized_export_path(&prefix.join(path));
                        blocked.retain(|entry| !blocked_path(&path, entry));
                    }
                }
                for (path, selected) in files {
                    if !selected {
                        let path = normalized_export_path(&prefix.join(path));
                        if !blocked.iter().any(|entry| blocked_path(&path, entry)) {
                            blocked.insert(path);
                        }
                    }
                }
                let mut blocked: Vec<_> = blocked.into_iter().collect();
                blocked.sort_unstable();
                blocked.join("\n")
            }),
            _ => self.tree.as_ref().map(|tree| {
                let mut blocked = Vec::new();
                for node in tree {
                    node.collect_blocked_paths(&mut blocked);
                }
                blocked.join("\n")
            }),
        };
        store.save_export_settings(&self.instance, &settings, blocked.as_deref())
    }

    pub(super) fn new_with_format(instance: Instance, format: Format) -> Self {
        let blocked = load_packignore(&instance.path);
        let tree = scan_export_tree(&instance.path, Path::new(""), &blocked);
        Self {
            name: instance.name.clone(),
            version: String::from("1.0.0"),
            summary: String::new(),
            author: String::new(),
            recommended_memory_enabled: false,
            recommended_memory_mb: 4096,
            optional_files: true,
            instance,
            format,
            files: None,
            settings_loaded: false,
            tree: Some(tree),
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
        if !form.settings_loaded && !ui.is_sizing_pass() {
            if form.format != Format::PrismZip && let Err(error) = form.restore_settings(&self.store) {
                self.show_error(error.context("Read export settings"));
                return false;
            }
            form.settings_loaded = true;
        }
        if form.working {
            ui.disable();
        }
        let keep_open = match form.format {
            Format::PrismZip => self.render_export_instance_zip(ui, form),
            Format::Modrinth => self.render_export_modrinth_pack(ui, form),
            Format::CurseForge => self.render_export_curseforge_pack(ui, form),
        };
        form.working || keep_open
    }

    fn render_export_instance_zip(&mut self, ui: &mut Ui, form: &mut PackExportForm) -> bool {
        if form.tree.is_none() && !ui.is_sizing_pass() {
            let blocked = load_packignore(&form.instance.path);
            form.tree = Some(scan_export_tree(&form.instance.path, Path::new(""), &blocked));
        }

        let table_width = ui.available_width();
        render_tree_header(ui, table_width);

        let tree_height = (ui.available_height() - 48.0).max(120.0);
        egui::ScrollArea::vertical()
            .id_salt("export_tree_scroll")
            .auto_shrink([false, false])
            .max_height(tree_height)
            .show(ui, |ui| {
                let mut row_index = 0;
                if let Some(tree) = &mut form.tree {
                    for node in tree {
                        render_tree_node(ui, &self.artwork, node, 0, &mut row_index, table_width);
                    }
                }
            });

        let ready = form
            .tree
            .as_deref()
            .is_some_and(|tree| tree.iter().any(ExportTreeNode::has_included_files));

        let (ok, cancel) = dialog_buttons(ui, |ui| {
            let cancel = ui.button("Cancel").clicked();
            let ok = ui.add_enabled(ready, egui::Button::new("OK")).clicked();
            (ok, cancel)
        });

        if form.working {
            return true;
        }
        if cancel {
            return false;
        }
        if !ok {
            return true;
        }
        if let Err(error) = form.save_choices(&self.store) {
            self.show_error(error.context("Save export settings"));
            return true;
        }

        let mut included = Vec::new();
        if let Some(tree) = &form.tree {
            for node in tree {
                node.collect_included_files(&mut included);
            }
        }

        let Some(destination) = pick_export_destination(
            form,
            format!("Export {}", form.instance.name),
            "Zip (*.zip)",
            &["zip"],
            format!("{}.zip", form.instance.name),
            "zip",
        ) else {
            return true;
        };

        self.start_zip_export(ui.ctx(), form, destination, included);
        true
    }

    fn render_export_modrinth_pack(&mut self, ui: &mut Ui, form: &mut PackExportForm) -> bool {
        if form.files.is_none() && !ui.is_sizing_pass() {
            match self.store.mrpack_export_files(&form.instance) {
                Ok(files) => {
                    let blocked = load_packignore(&form.instance.path);
                    let game = form.instance.game_dir();
                    let prefix = game.strip_prefix(&form.instance.path).unwrap_or(Path::new(""));
                    form.files = Some(files.into_iter().map(|path| {
                        let key = normalized_export_path(&prefix.join(&path));
                        let selected = !blocked.iter().any(|entry| blocked_path(&key, entry));
                        (path, selected)
                    }).collect());
                }
                Err(error) => {
                    self.show_error(error);
                    return false;
                }
            }
        }

        ui.group(|ui| {
            ui.label(egui::RichText::new("Description").strong());
            egui::Grid::new("mrpack_desc_grid")
                .num_columns(2)
                .spacing(vec2(8.0, 6.0))
                .show(ui, |ui| {
                    ui.label("Name:");
                    ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(ui.available_width()));
                    ui.end_row();

                    ui.label("Version:");
                    ui.add(egui::TextEdit::singleline(&mut form.version).desired_width(ui.available_width()));
                    ui.end_row();
                });
            ui.add_space(4.0);
            ui.label("Summary:");
            ui.add(
                egui::TextEdit::multiline(&mut form.summary)
                    .desired_rows(3)
                    .desired_width(ui.available_width()),
            );
        });

        ui.add_space(4.0);
        let max_opts_h = (ui.available_height() - 48.0).max(120.0);
        ui.group(|ui| {
            ui.set_max_height(max_opts_h);
            ui.label(egui::RichText::new("Options").strong());
            ui.label("Files");
            if let Some(files) = &mut form.files {
                ui.horizontal(|ui| {
                    if ui.button("Select all").clicked() {
                        for (_, selected) in files.iter_mut() {
                            *selected = true;
                        }
                    }
                    if ui.button("Clear selection").clicked() {
                        for (_, selected) in files.iter_mut() {
                            *selected = false;
                        }
                    }
                });
                let files_height = (ui.available_height() - 56.0).max(80.0);
                egui::ScrollArea::vertical()
                    .id_salt("mrpack_files_scroll")
                    .max_height(files_height)
                    .show_rows(ui, ui.spacing().interact_size.y, files.len(), |ui, rows| {
                        for (path, selected) in &mut files[rows] {
                            ui.checkbox(selected, path.display().to_string());
                        }
                    });
            }
            ui.add_space(4.0);
            ui.checkbox(&mut form.optional_files, "Mark disabled files as optional");
        });

        let ready = !form.name.trim().is_empty() && !form.version.trim().is_empty() && form.files.is_some();
        let (ok, cancel) = dialog_buttons(ui, |ui| {
            let cancel = ui.button("Cancel").clicked();
            let ok = ui.add_enabled(ready, egui::Button::new("OK")).clicked();
            (ok, cancel)
        });

        if form.working {
            return true;
        }
        if cancel {
            return false;
        }
        if !ok {
            return true;
        }
        if let Err(error) = form.save_choices(&self.store) {
            self.show_error(error.context("Save export settings"));
            return true;
        }

        let name = if form.name.trim().is_empty() {
            form.instance.name.clone()
        } else {
            form.name.trim().to_string()
        };
        let Some(destination) = pick_export_destination(
            form,
            format!("Export {name}"),
            "Modrinth pack (*.mrpack *.zip)",
            &["mrpack", "zip"],
            format!("{name}.mrpack"),
            "mrpack",
        ) else {
            return true;
        };
        let Some(files) = &form.files else {
            return true;
        };
        let included = files
            .iter()
            .filter(|(_, selected)| *selected)
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        self.start_mrpack_export(ui.ctx(), form, destination, name, included);
        true
    }

    fn render_export_curseforge_pack(&mut self, ui: &mut Ui, form: &mut PackExportForm) -> bool {
        if form.tree.is_none() && !ui.is_sizing_pass() {
            let blocked = load_packignore(&form.instance.path);
            form.tree = Some(scan_export_tree(&form.instance.path, Path::new(""), &blocked));
        }

        ui.group(|ui| {
            ui.label(egui::RichText::new("Description").strong());
            egui::Grid::new("curseforge_desc_grid")
                .num_columns(2)
                .spacing(vec2(8.0, 6.0))
                .show(ui, |ui| {
                    ui.label("Name:");
                    ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(ui.available_width()));
                    ui.end_row();

                    ui.label("Version:");
                    ui.add(egui::TextEdit::singleline(&mut form.version).desired_width(ui.available_width()));
                    ui.end_row();

                    ui.label("Author:");
                    ui.add(egui::TextEdit::singleline(&mut form.author).desired_width(ui.available_width()));
                    ui.end_row();
                });
        });

        ui.add_space(4.0);
        let max_opts_h = (ui.available_height() - 48.0).max(120.0);
        ui.group(|ui| {
            ui.set_max_height(max_opts_h);
            ui.label(egui::RichText::new("Options").strong());
            ui.horizontal(|ui| {
                ui.checkbox(&mut form.recommended_memory_enabled, "Recommended Memory:");
                ui.add_enabled(
                    form.recommended_memory_enabled,
                    egui::DragValue::new(&mut form.recommended_memory_mb)
                        .speed(128.0)
                        .range(8..=32768)
                        .suffix(" MiB"),
                );
            });
            ui.add_space(4.0);
            ui.label("Files");
            let table_width = ui.available_width();
            render_tree_header(ui, table_width);
            let tree_height = (ui.available_height() - 56.0).max(80.0);
            egui::ScrollArea::vertical()
                .id_salt("curseforge_tree_scroll")
                .max_height(tree_height)
                .show(ui, |ui| {
                    let mut row_index = 0;
                    if let Some(tree) = &mut form.tree {
                        for node in tree {
                            render_tree_node(ui, &self.artwork, node, 0, &mut row_index, table_width);
                        }
                    }
                });
            ui.add_space(4.0);
            ui.checkbox(&mut form.optional_files, "Mark disabled files as optional");
        });

        let ready = !form.name.trim().is_empty()
            && !form.version.trim().is_empty()
            && form
                .tree
                .as_deref()
                .is_some_and(|tree| tree.iter().any(ExportTreeNode::has_included_files));

        let (ok, cancel) = dialog_buttons(ui, |ui| {
            let cancel = ui.button("Cancel").clicked();
            let ok = ui.add_enabled(ready, egui::Button::new("OK")).clicked();
            (ok, cancel)
        });

        if form.working {
            return true;
        }
        if cancel {
            return false;
        }
        if !ok {
            return true;
        }
        if let Err(error) = form.save_choices(&self.store) {
            self.show_error(error.context("Save export settings"));
            return true;
        }

        let mut included = Vec::new();
        if let Some(tree) = &form.tree {
            for node in tree {
                node.collect_included_files(&mut included);
            }
        }

        let name = if form.name.trim().is_empty() {
            form.instance.name.clone()
        } else {
            form.name.trim().to_string()
        };
        let Some(destination) = pick_export_destination(
            form,
            format!("Export {name}"),
            "CurseForge pack (*.zip)",
            &["zip"],
            format!("{name}.zip"),
            "zip",
        ) else {
            return true;
        };

        self.start_zip_export(ui.ctx(), form, destination, included);
        true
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
        if let Err(error) = thread::Builder::new()
            .name("pack-export-zip".into())
            .spawn(move || {
                let result = super::run_guarded(|| {
                    Store::new(root).and_then(|store| {
                        store.export_zip_filtered_with_progress(
                            &instance,
                            &destination,
                            Some(&included),
                            Some(&worker_progress),
                            &cancelled,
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
    fn export_settings_and_modrinth_selection_are_shared_across_formats() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::new(tmp.path().to_owned())?;
        let instance = store.create("Example", "", "1.21.1", "grass")?;
        let mut modrinth = PackExportForm::new_with_format(instance.clone(), Format::Modrinth);
        modrinth.settings_loaded = true;
        modrinth.name = "Pack".into();
        modrinth.version = "2.0.0".into();
        modrinth.summary = "First line\nSecond line".into();
        modrinth.optional_files = false;
        modrinth.files = Some(vec![(PathBuf::from("options.txt"), false)]);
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

        nodes.sort_by(|a, b| {
            match (a.is_dir, b.is_dir) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            }
        });

        // Verifies exact order in media_1795280640520_460b1116.png
        assert_eq!(nodes[0].name, "minecraft");
        assert_eq!(nodes[1].name, ".packignore");
        assert_eq!(nodes[2].name, "instance.cfg");
        assert_eq!(nodes[3].name, "mmc-pack.json");
    }
}
