use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::java_detector::{JavaRuntime, discover_java_runtimes};

use super::{Context, Event, JavaSubTab, Launcher, Preferences, Ui, egui, thread};
use std::path::{Path, PathBuf};

pub(super) type DiscoveryResult = Result<Vec<JavaRuntime>, String>;

#[derive(Default)]
pub(super) enum JavaDiscovery {
    #[default]
    Idle,
    Searching {
        id: u64,
        cancelled: Arc<AtomicBool>,
    },
    Finished(DiscoveryResult),
    Cancelled,
}

impl Drop for JavaDiscovery {
    fn drop(&mut self) {
        if let Self::Searching { cancelled, .. } = self {
            cancelled.store(true, Ordering::Relaxed);
        }
    }
}

impl JavaDiscovery {
    pub(super) fn finish(&mut self, id: u64, result: DiscoveryResult) {
        if matches!(self, Self::Searching { id: active, .. } if *active == id) {
            *self = Self::Finished(result);
        }
    }
}

impl Preferences {
    pub(super) fn java_managed_directory(&self, root: &Path) -> PathBuf {
        let directory = self.auto_java_folder.trim();
        root.join(if directory.is_empty() {
            "java"
        } else {
            directory
        })
    }
}

impl Launcher {
    pub(super) fn start_java_discovery(&mut self, ctx: &Context) {
        let id = self.next_request_id();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.java_discovery = JavaDiscovery::Searching {
            id,
            cancelled: cancelled.clone(),
        };
        let managed = self.preferences.java_managed_directory(&self.store.root);
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = std::panic::catch_unwind(|| discover_java_runtimes(&managed, &cancelled))
                .map_err(|_| "Java detection stopped unexpectedly.".to_owned());
            let _ = tx.send(Event::JavaDiscovered(id, result));
            ctx.request_repaint();
        });
    }

    pub(super) fn java_installations(&mut self, ui: &mut Ui) {
        if matches!(self.java_discovery, JavaDiscovery::Idle) && !ui.is_sizing_pass() {
            self.start_java_discovery(ui.ctx());
        }
        ui.horizontal(|ui| {
            if ui.button("Download").clicked() {
                ui.ctx()
                    .open_url(egui::OpenUrl::new_tab("https://adoptium.net/"));
            }
            if matches!(self.java_discovery, JavaDiscovery::Searching { .. }) {
                if ui.button("Cancel").clicked() {
                    self.java_discovery = JavaDiscovery::Cancelled;
                }
            } else if ui.button("Refresh").clicked() {
                self.start_java_discovery(ui.ctx());
            }
        });

        let runtimes = match &self.java_discovery {
            JavaDiscovery::Idle => return,
            JavaDiscovery::Searching { .. } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking installed Java runtimes…");
                });
                return;
            }
            JavaDiscovery::Finished(Ok(runtimes)) if !runtimes.is_empty() => runtimes,
            JavaDiscovery::Finished(Ok(_)) => {
                ui.label("No usable Java installation found.");
                return;
            }
            JavaDiscovery::Finished(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return;
            }
            JavaDiscovery::Cancelled => {
                ui.label("Java detection was cancelled.");
                return;
            }
        };
        let mut selected = None;
        egui::Grid::new("java_installs_grid")
            .num_columns(4)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                for header in ["Version", "Vendor", "Architecture", "Path"] {
                    ui.strong(header);
                }
                ui.end_row();
                for runtime in runtimes {
                    let path = runtime.path.to_string_lossy();
                    if ui
                        .selectable_label(self.preferences.java == path, &runtime.version)
                        .clicked()
                    {
                        selected = Some(path.clone().into_owned());
                    }
                    ui.label(&runtime.vendor);
                    ui.label(&runtime.arch);
                    ui.add(egui::Label::new(path.as_ref()).truncate())
                        .on_hover_text(path);
                    ui.end_row();
                }
            });
        if let Some(path) = selected {
            self.preferences.java = path;
            self.java_test_request = None;
            self.java_test_status = None;
            self.java_subtab = JavaSubTab::General;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_discovery_results_leave_the_active_request_intact() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut job = JavaDiscovery::Searching {
            id: 2,
            cancelled: cancelled.clone(),
        };
        job.finish(1, Ok(Vec::new()));
        assert!(matches!(job, JavaDiscovery::Searching { id: 2, .. }));
        assert!(!cancelled.load(Ordering::Relaxed));
        job.finish(2, Ok(Vec::new()));
        assert!(matches!(job, JavaDiscovery::Finished(Ok(_))));
    }
}
