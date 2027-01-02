use super::log::{
    LogLines, LogViewLayout, LogViewOptions, compute_log_frame_height, join_log_lines,
    render_log_view_frame, render_search_footer,
};
use super::other_logs::read_other_log_file;
use super::*;
use crate::system::launcher_log::{LOG_GENERATIONS, log_path};
use crate::ui::localization::tr;

pub(in crate::ui) struct LauncherLogsDraft {
    files: Vec<PathBuf>,
    selected: Option<usize>,
    tracking: bool,
    cleared_lines: usize,
    last_poll: std::time::Instant,
    stamp: Option<(u64, std::time::SystemTime)>,
    confirm_delete: Option<(Vec<PathBuf>, MessageBoxState)>,
    upload: Option<super::log::PendingLogUpload>,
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
            selected: None,
            tracking: true,
            cleared_lines: 0,
            last_poll: std::time::Instant::now(),
            stamp: None,
            confirm_delete: None,
            upload: None,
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

    fn file_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
        let parent = fs::symlink_metadata(path.parent()?).ok()?;
        let meta = fs::symlink_metadata(path).ok()?;
        if !parent.is_dir() || !meta.is_file() {
            return None;
        }
        Some((meta.len(), meta.modified().ok()?))
    }

    fn refresh_live(&mut self, root: &Path, force: bool) {
        let path = log_path(root, 0);
        self.last_poll = std::time::Instant::now();
        let stamp = Self::file_stamp(&path);
        if !force && self.stamp == stamp {
            return;
        }
        if stamp.as_ref().map(|s| s.0) < self.stamp.as_ref().map(|s| s.0) {
            self.cleared_lines = 0;
        }
        self.stamp = stamp;
        self.content = if self.stamp.is_some() {
            read_other_log_file(&path).map(|(mut lines, limited)| {
                lines.drain(..self.cleared_lines.min(lines.len()));
                (lines, limited)
            })
        } else {
            Ok((Vec::new(), false))
        };
        self.layout = LogViewLayout::default();
    }

    fn delete_archived(&mut self, root: &Path, files: &[PathBuf]) -> Result<()> {
        for path in files {
            anyhow::ensure!(
                (1..LOG_GENERATIONS).any(|slot| log_path(root, slot) == *path)
                    && Self::file_stamp(path).is_some(),
                "Not a saved launcher log"
            );
        }
        for path in files {
            fs::remove_file(path)?;
        }
        self.reload(root);
        Ok(())
    }

    fn reload(&mut self, root: &Path) {
        let previous = self.selected.and_then(|i| self.files.get(i)).cloned();
        self.files = (1..LOG_GENERATIONS)
            .map(|slot| log_path(root, slot))
            .filter(|path| Self::file_stamp(path).is_some())
            .collect();
        self.selected = previous.and_then(|old| self.files.iter().position(|p| p == &old));
        if let Some(i) = self.selected {
            self.content = read_other_log_file(&self.files[i]);
        } else {
            self.refresh_live(root, true);
        }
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
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("launcher_log_file")
                .width(235.0)
                .selected_text(
                    previous
                        .and_then(|i| draft.files.get(i))
                        .map_or_else(|| tr("Current logs").into_owned(), |p| name(p)),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut draft.selected, None, tr("Current logs"));
                    for (index, path) in draft.files.iter().enumerate() {
                        ui.selectable_value(&mut draft.selected, Some(index), name(path));
                    }
                });
            let archived = draft.selected.and_then(|i| draft.files.get(i));
            if ui
                .add_enabled(archived.is_some(), egui::Button::new(tr("Delete Selected")))
                .clicked()
                && let Some(file) = archived
            {
                draft.confirm_delete = Some((vec![file.clone()], Default::default()));
            }
            if ui
                .add_enabled(archived.is_some(), egui::Button::new(tr("Delete All")))
                .clicked()
            {
                draft.confirm_delete = Some((draft.files.clone(), Default::default()));
            }
        });
        if previous != draft.selected {
            draft.reload(&self.store.root);
        }
        let live = draft.selected.is_none();
        if live && draft.tracking {
            let interval = std::time::Duration::from_millis(300);
            if draft.last_poll.elapsed() >= interval {
                draft.refresh_live(&self.store.root, false);
            }
            ui.ctx().request_repaint_after(interval);
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut draft.wrap, tr("Wrap lines"));
            ui.checkbox(&mut draft.color, tr("Color lines"));
            ui.add_enabled(
                live,
                egui::Checkbox::new(&mut draft.tracking, tr("Keep updating")),
            );
            if live {
                if ui.button(tr("Clear")).clicked() {
                    if let Ok((lines, _)) = &mut draft.content {
                        draft.cleared_lines += lines.len();
                        lines.clear();
                        draft.layout = LogViewLayout::default();
                    }
                }
            } else if ui.button(tr("Reload")).clicked() {
                draft.reload(&self.store.root);
            }
        });
        let lines = LogLines {
            first: draft
                .content
                .as_ref()
                .map_or(&[], |(lines, _)| lines.as_slice()),
            second: &[],
        };
        let has_lines = !lines.first.is_empty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    has_lines && !self.log_upload_in_flight,
                    egui::Button::new(tr("Upload")),
                )
                .clicked()
            {
                draft.upload = Some(super::log::PendingLogUpload {
                    title: draft
                        .selected
                        .and_then(|i| draft.files.get(i))
                        .map_or_else(|| tr("Current logs").into_owned(), |p| name(p)),
                    text: crate::services::mclogs::anonymize_log(&join_log_lines(
                        lines.first.iter().map(String::as_str),
                    )),
                    instance_id: String::new(),
                    is_live_log: false,
                    stage: Default::default(),
                    msg_state: Default::default(),
                });
            }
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
                            follow: live && draft.tracking,
                            bottom: std::mem::take(&mut draft.bottom),
                            active_match: active.as_ref(),
                            jump_to_match: std::mem::take(&mut draft.jump_to_match),
                        },
                    );
                }
            },
        );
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
        if let Some((files, mut state)) = draft.confirm_delete.take() {
            let names = files
                .iter()
                .map(|file| name(file))
                .collect::<Vec<_>>()
                .join("\n");
            let spec = MessageBoxSpec::warning(
                "delete_saved_launcher_logs",
                "Confirm Deletion",
                format!("Are you sure you want to delete all these files?\n{names}"),
            )
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("no");
            match show_embedded_message_modal_with_enabled(
                ui.ctx(),
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut state,
                ui.is_enabled(),
            ) {
                MessageBoxResult::Pending => draft.confirm_delete = Some((files, state)),
                MessageBoxResult::Triggered("yes") => {
                    if let Err(error) = draft.delete_archived(&self.store.root, &files) {
                        draft.reload(&self.store.root);
                        self.show_error(error);
                    }
                }
                _ => {}
            }
        }
        self.show_log_upload_dialogs(ui, "", &mut draft.upload);
        true
    }
}

#[test]
fn launcher_logs_archive_reload_and_delete_protect_current_session() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    fs::create_dir(dir.join("logs"))?;
    for i in 0..=3 {
        fs::write(log_path(dir, i), format!("saved {i}"))?;
    }
    let mut logs = LauncherLogsDraft::new(dir);
    logs.selected = Some(0);
    logs.reload(dir);
    assert_eq!(logs.content.as_ref().unwrap().0, ["saved 1"]);
    fs::write(log_path(dir, 1), "new contents")?;
    logs.reload(dir);
    assert_eq!(logs.content.as_ref().unwrap().0, ["new contents"]);
    assert!(logs.delete_archived(dir, &[log_path(dir, 0)]).is_err());
    logs.delete_archived(dir, &[log_path(dir, 1)])?;
    assert_eq!(logs.files.len(), 2);
    logs.delete_archived(dir, &logs.files.clone())?;
    assert_eq!(fs::read_to_string(log_path(dir, 0))?, "saved 0");
    assert!(logs.files.is_empty());
    Ok(())
}
