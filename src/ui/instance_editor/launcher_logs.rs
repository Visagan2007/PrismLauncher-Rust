use crate::ui::localization::tr;
use super::log::{
    LogLines, LogViewLayout, LogViewOptions, compute_log_frame_height, join_log_lines,
    render_log_view_frame, render_search_footer,
};
use super::other_logs::read_other_log_file;
use super::*;
use crate::system::launcher_log::{LOG_GENERATIONS, log_path};

pub(in crate::ui) struct LauncherLogsDraft {
    files: Vec<PathBuf>,
    selected: usize,
    content: std::io::Result<(Vec<String>, bool)>,
    layout: LogViewLayout,
    search: String,
    focus_search: bool,
    jump_to_match: bool,
    bottom: bool,
    wrap: bool,
    color: bool,
}

impl LauncherLogsDraft {
    pub(in crate::ui) fn new(root: &Path) -> Self {
        let mut draft = Self {
            files: Vec::new(),
            selected: 0,
            content: Ok((Vec::new(), false)),
            layout: LogViewLayout::default(),
            search: String::new(),
            focus_search: false,
            jump_to_match: false,
            bottom: false,
            wrap: false,
            color: true,
        };
        draft.reload(root);
        draft
    }

    fn reload(&mut self, root: &Path) {
        let previous = self.files.get(self.selected).cloned();
        self.files = (0..LOG_GENERATIONS)
            .map(|slot| log_path(root, slot))
            .filter(|path| fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()))
            .collect();
        self.selected = previous
            .and_then(|previous| self.files.iter().position(|path| *path == previous))
            .unwrap_or_default();
        self.content = self
            .files
            .get(self.selected)
            .map_or_else(|| Ok((Vec::new(), false)), |path| read_other_log_file(path));
        self.layout = LogViewLayout::default();
        self.bottom = true;
    }
}

impl Launcher {
    pub(in crate::ui) fn render_launcher_logs(
        &mut self,
        ui: &mut Ui,
        draft: &mut LauncherLogsDraft,
        height: f32,
    ) -> bool {
        let width = ui.available_width();
        let top = ui.cursor().top();
        let name = |path: &Path| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        let previous = draft.selected;
        let mut reload = false;
        let mut close = false;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("launcher_log_file")
                .selected_text(
                    draft
                        .files
                        .get(previous)
                        .map_or_else(|| "No log files found".into(), |path| name(path)),
                )
                .show_ui(ui, |ui| {
                    for (index, path) in draft.files.iter().enumerate() {
                        ui.selectable_value(&mut draft.selected, index, name(path));
                    }
                });
            reload = ui.button(tr("Reload")).clicked();
            if ui.button(tr("Open Folder")).clicked() {
                self.open_subfolder("logs");
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = ui.button(tr("Close")).clicked();
            });
        });
        if reload || previous != draft.selected {
            draft.reload(&self.store.root);
        }
        let lines = LogLines {
            first: draft
                .content
                .as_ref()
                .map_or(&[], |(lines, _)| lines.as_slice()),
            second: &[],
        };
        let has_lines = !lines.first.is_empty();
        ui.horizontal(|ui| {
            ui.checkbox(&mut draft.wrap, tr("Wrap lines"));
            ui.checkbox(&mut draft.color, tr("Color lines"));
            if ui
                .add_enabled(has_lines, egui::Button::new(tr("Copy")))
                .clicked()
            {
                let text = join_log_lines(lines.first.iter().map(String::as_str));
                ui.ctx()
                    .copy_text(crate::services::mclogs::anonymize_log(&text));
            }
        });
        ui.add_space(6.0);
        let frame_height = compute_log_frame_height(ui, top, height);
        let (base, _) = Self::prism_base_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        draft.layout.search.update(lines, 0, &draft.search);
        let match_count = draft.layout.search.count();
        let active = draft.layout.search.active().cloned();
        render_log_view_frame(
            ui,
            width,
            frame_height,
            base,
            border,
            |ui, inner_height| match &draft.content {
                Err(error) => {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        format!("Could not read the log: {error}"),
                    );
                }
                Ok((_, true)) => {
                    ui.label(tr("The log is too large to display."));
                }
                Ok((lines, false)) if lines.is_empty() => {
                    ui.label(tr("No log entries to display."));
                }
                Ok(_) => {
                    draft.layout.show(
                        ui,
                        ("launcher_log", draft.selected),
                        lines,
                        0,
                        LogViewOptions {
                            font: &crate::ui::appearance_preview::console_font_id(
                                ui,
                                &self.preferences.console_font,
                                self.preferences.console_font_size as f32,
                            ),
                            height: inner_height,
                            wrap: draft.wrap,
                            color: draft.color,
                            follow: false,
                            bottom: std::mem::take(&mut draft.bottom),
                            active_match: active.as_ref(),
                            jump_to_match: std::mem::take(&mut draft.jump_to_match),
                        },
                    );
                }
            },
        );
        ui.add_space(6.0);
        let (forward, backward, bottom) = render_search_footer(
            ui,
            width,
            "launcher_logs",
            &mut draft.search,
            &mut draft.focus_search,
            has_lines,
            match_count,
        );
        if forward || backward {
            draft.layout.search.update(lines, 0, &draft.search);
            draft.jump_to_match = draft.layout.search.find(lines, backward);
            ui.ctx().request_repaint();
        }
        if bottom {
            draft.layout.search.reset_cursor();
            draft.bottom = true;
            ui.ctx().request_repaint();
        }
        !close
    }
}
