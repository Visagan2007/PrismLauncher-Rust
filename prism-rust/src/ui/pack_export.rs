use std::time::Duration;

use super::modpack_install::Progress;
use super::{
    Arc, AtomicBool, Dialog, Event, Instance, Launcher, Ordering, PathBuf, Result, Store, Ui,
    dialog_buttons, egui, thread,
};
use crate::instances::MrpackExportOptions;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    PrismZip,
    Modrinth,
    CurseForge,
}

struct ExportTask {
    cancelled: Arc<AtomicBool>,
    progress: Arc<Progress>,
}

pub(super) struct PackExportForm {
    instance: Instance,
    format: Format,
    name: String,
    version: String,
    summary: String,
    optional_files: bool,
    files: Option<Vec<(PathBuf, bool)>>,
    job: Option<ExportTask>,
}

impl PackExportForm {
    pub(super) fn new(instance: Instance) -> Self {
        Self::new_with_format(instance, Format::PrismZip)
    }

    pub(super) fn new_with_format(instance: Instance, format: Format) -> Self {
        Self {
            name: instance.name.clone(),
            version: String::from("1.0.0"),
            summary: String::new(),
            optional_files: true,
            instance,
            format,
            files: None,
            job: None,
        }
    }

    pub(super) fn cancel_if_working(&self) -> bool {
        if let Some(job) = &self.job {
            job.cancelled.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    fn mrpack_fields(&mut self, ui: &mut Ui, height: f32) {
        ui.group(|ui| {
            ui.label(egui::RichText::new("Description").strong());
            ui.horizontal(|ui| {
                ui.label("Name:");
                ui.text_edit_singleline(&mut self.name);
                ui.label("Version:");
                ui.text_edit_singleline(&mut self.version);
            });
            ui.label("Summary:");
            ui.add(
                egui::TextEdit::multiline(&mut self.summary)
                    .desired_rows(2)
                    .desired_width(ui.available_width()),
            );
        });

        ui.add_space(4.0);
        ui.checkbox(&mut self.optional_files, "Mark disabled files as optional");

        if let Some(files) = &mut self.files {
            ui.add_space(4.0);
            ui.group(|ui| {
                ui.label(egui::RichText::new("Files to include").strong());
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
                egui::ScrollArea::vertical()
                    .id_salt("pack_export_files")
                    .max_height((height - 180.0).max(90.0))
                    .show_rows(ui, ui.spacing().interact_size.y, files.len(), |ui, rows| {
                        for (path, selected) in &mut files[rows] {
                            ui.checkbox(selected, path.display().to_string());
                        }
                    });
            });
        }
    }
}

impl Launcher {
    pub(super) fn pack_export_dialog(
        &mut self,
        ui: &mut Ui,
        form: &mut PackExportForm,
        height: f32,
    ) -> bool {
        if let Some(job) = &form.job {
            let cancelling = job.cancelled.load(Ordering::Relaxed);
            ui.label(if cancelling {
                "Cancelling…"
            } else {
                "Exporting modpack…"
            });
            let (done, total) = job.progress.counts();
            if total == 0 {
                ui.spinner();
            } else {
                ui.add(egui::ProgressBar::new(done as f32 / total as f32).show_percentage());
            }
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            let cancel = dialog_buttons(ui, |ui| {
                ui.add_enabled(!cancelling, egui::Button::new("Cancel"))
                    .clicked()
            });
            if cancel {
                form.cancel_if_working();
            }
            return true;
        }

        ui.horizontal(|ui| {
            ui.label("Format:");
            ui.selectable_value(&mut form.format, Format::PrismZip, "Prism Launcher (zip)");
            ui.selectable_value(&mut form.format, Format::Modrinth, "Modrinth (mrpack)");
            ui.selectable_value(&mut form.format, Format::CurseForge, "CurseForge (zip)");
        });
        if form.format == Format::Modrinth {
            if form.files.is_none() && !ui.is_sizing_pass() {
                match self.store.mrpack_export_files(&form.instance) {
                    Ok(files) => {
                        form.files = Some(files.into_iter().map(|path| (path, true)).collect())
                    }
                    Err(error) => {
                        self.show_error(error);
                        form.format = Format::PrismZip;
                        return true;
                    }
                }
            }
            form.mrpack_fields(ui, height);
        }

        let ready = form.format != Format::Modrinth
            || (!form.version.trim().is_empty() && form.files.is_some());
        let (export, cancel) = dialog_buttons(ui, |ui| {
            (
                ui.add_enabled(ready, egui::Button::new("Export")).clicked(),
                ui.button("Cancel").clicked(),
            )
        });
        if cancel {
            return false;
        }
        if !export {
            return true;
        }
        let (filter, extension) = match form.format {
            Format::PrismZip => ("Prism Launcher", "zip"),
            Format::Modrinth => ("Modrinth", "mrpack"),
            Format::CurseForge => ("CurseForge", "zip"),
        };
        let Some(mut destination) = rfd::FileDialog::new()
            .add_filter(filter, &[extension])
            .set_file_name(format!("{}.{extension}", form.instance.id))
            .save_file()
        else {
            return true;
        };
        if destination.extension().is_none() {
            destination.set_extension(extension);
        }
        if form.format == Format::PrismZip || form.format == Format::CurseForge {
            return match self.store.export_zip(&form.instance, &destination) {
                Ok(()) => {
                    self.flash = format!("Exported {}.", form.instance.name);
                    false
                }
                Err(error) => {
                    self.show_error(error);
                    true
                }
            };
        }
        let Some(files) = &form.files else {
            return true;
        };
        let included = files
            .iter()
            .filter(|(_, selected)| *selected)
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        let (tx, ctx, root) = (self.tx.clone(), ui.ctx().clone(), self.store.root.clone());
        let instance = form.instance.clone();
        let (name, version, summary, optional) = (
            form.name.clone(),
            form.version.clone(),
            form.summary.clone(),
            form.optional_files,
        );
        let cancelled = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        form.job = Some(ExportTask {
            cancelled: cancelled.clone(),
            progress: progress.clone(),
        });
        thread::spawn(move || {
            let result = Store::new(root).and_then(|store| {
                store.export_mrpack(
                    &instance,
                    &destination,
                    MrpackExportOptions {
                        name: name.trim(),
                        version: version.trim(),
                        summary: summary.trim(),
                        optional_files: optional,
                        included_files: &included,
                        cancelled: Some(&cancelled),
                        on_progress: Some(&|done, total| progress.set(done as u64, total as u64)),
                    },
                )
            });
            let _ = tx.send(Event::PackExported(result));
            ctx.request_repaint();
        });
        true
    }

    pub(super) fn finish_pack_export(&mut self, result: Result<()>) {
        let Some(Dialog::Export(form)) = &mut self.dialog else {
            return;
        };
        let Some(job) = form.job.take() else { return };
        match result {
            Ok(()) => {
                self.flash = format!("Exported {}.", form.instance.name);
                self.dialog = None;
            }
            Err(_) if job.cancelled.load(Ordering::Relaxed) => {
                self.flash = "Export cancelled.".into();
            }
            Err(error) => self.show_error(error),
        }
    }
}
