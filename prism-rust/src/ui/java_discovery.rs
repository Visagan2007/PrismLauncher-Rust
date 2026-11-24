use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::java_detector::{JavaRuntime, discover_java_runtimes};
#[cfg(all(windows, target_arch = "x86_64"))]
use crate::managed_java;
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
use crate::managed_java::InstallProgress;

#[cfg(all(windows, target_arch = "x86_64"))]
use super::run_guarded;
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

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
pub(super) struct ManagedJavaInstall {
    open: bool,
    major: u32,
    job: Option<InstallJob>,
    message: Option<Result<String, String>>,
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
struct InstallJob {
    id: u64,
    cancelled: Arc<AtomicBool>,
    progress: InstallProgress,
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
impl Drop for InstallJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
impl Default for ManagedJavaInstall {
    fn default() -> Self {
        Self {
            open: false,
            major: 21,
            job: None,
            message: None,
        }
    }
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
impl ManagedJavaInstall {
    pub(super) fn close(&mut self) {
        self.open = false;
        self.major = 21;
        self.message = None;
        if let Some(job) = &self.job {
            job.cancelled.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn progress(&mut self, id: u64, progress: InstallProgress) {
        if let Some(job) = self.job.as_mut().filter(|job| job.id == id) {
            job.progress = progress;
        }
    }

    /// Returns whether a runtime was published and discovery needs a refresh.
    pub(super) fn finish(&mut self, id: u64, result: anyhow::Result<JavaRuntime>) -> bool {
        let Some(job) = &self.job else { return false };
        if job.id != id {
            return false;
        }
        let cancelled = job.cancelled.load(Ordering::Relaxed);
        self.job = None;
        let installed = result.is_ok();
        if self.open {
            self.message = Some(match result {
                Ok(runtime) => Ok(format!("Installed Java {}.", runtime.version)),
                Err(_) if cancelled => Ok("Java installation cancelled.".into()),
                Err(error) => Err(format!("Could not install Java. {error:#}")),
            });
        }
        installed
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
        #[cfg(all(windows, target_arch = "x86_64"))]
        if self.managed_java_install.job.is_some() {
            return;
        }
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
        #[cfg(all(windows, target_arch = "x86_64"))]
        let installing = self.managed_java_install.job.is_some();
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        let installing = false;
        if matches!(self.java_discovery, JavaDiscovery::Idle) && !installing && !ui.is_sizing_pass()
        {
            self.start_java_discovery(ui.ctx());
        }
        ui.horizontal(|ui| {
            #[cfg(all(windows, target_arch = "x86_64"))]
            if ui
                .add_enabled(
                    !self.managed_java_install.open && !installing,
                    egui::Button::new("Download"),
                )
                .clicked()
            {
                self.managed_java_install.open = true;
            }
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            if ui.button("Download").clicked() {
                ui.ctx()
                    .open_url(egui::OpenUrl::new_tab("https://adoptium.net/"));
            }
            if matches!(self.java_discovery, JavaDiscovery::Searching { .. }) {
                if ui.button("Cancel").clicked() {
                    self.java_discovery = JavaDiscovery::Cancelled;
                }
            } else if ui
                .add_enabled(!installing, egui::Button::new("Refresh"))
                .clicked()
            {
                self.start_java_discovery(ui.ctx());
            }
        });
        #[cfg(all(windows, target_arch = "x86_64"))]
        self.managed_java_controls(ui);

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

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn managed_java_controls(&mut self, ui: &mut Ui) {
        let panel = &mut self.managed_java_install;
        if !panel.open && panel.job.is_none() {
            return;
        }
        let mut start = false;
        ui.group(|ui| {
            ui.strong("Install Java");
            if let Some(job) = &panel.job {
                if job.cancelled.load(Ordering::Relaxed) {
                    ui.spinner();
                    ui.label("Cancelling Java installation…");
                    return;
                }
                match &job.progress {
                    InstallProgress::ReadingMetadata => {
                        ui.label("Reading Mojang Java metadata…");
                    }
                    InstallProgress::Downloading { completed, total } => {
                        let progress = *completed as f32 / (*total).max(1) as f32;
                        ui.add(
                            egui::ProgressBar::new(progress)
                                .text(format!("Downloading Java files ({completed}/{total})")),
                        );
                    }
                    InstallProgress::Verifying => {
                        ui.label("Verifying Java installation…");
                    }
                }
                if ui.button("Cancel").clicked() {
                    job.cancelled.store(true, Ordering::Relaxed);
                }
                return;
            }
            ui.label("Mojang · Windows x64");
            ui.horizontal(|ui| {
                for major in managed_java::SUPPORTED_MAJORS {
                    ui.radio_value(&mut panel.major, major, format!("Java {major}"));
                }
            });
            if let Some(message) = &panel.message {
                match message {
                    Ok(text) => {
                        ui.label(text);
                    }
                    Err(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                }
            }
            ui.horizontal(|ui| {
                start = ui.button("Install").clicked();
                if ui.button("Close").clicked() {
                    panel.close();
                }
            });
        });
        if start && !ui.is_sizing_pass() {
            self.start_managed_java_install(ui.ctx());
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn start_managed_java_install(&mut self, ctx: &Context) {
        let id = self.next_request_id();
        let major = self.managed_java_install.major;
        let directory = self.preferences.java_managed_directory(&self.store.root);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, ctx, worker_cancelled) = (self.tx.clone(), ctx.clone(), cancelled.clone());
        if matches!(self.java_discovery, JavaDiscovery::Searching { .. }) {
            self.java_discovery = JavaDiscovery::Idle;
        }
        self.managed_java_install.message = None;
        match thread::Builder::new()
            .name("managed-java-install".into())
            .spawn(move || {
                let result = run_guarded(|| {
                    managed_java::install(&directory, major, &worker_cancelled, |progress| {
                        let _ = tx.send(Event::ManagedJavaProgress(id, progress));
                        ctx.request_repaint();
                    })
                });
                let _ = tx.send(Event::ManagedJavaFinished(id, result));
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.managed_java_install.job = Some(InstallJob {
                    id,
                    cancelled,
                    progress: InstallProgress::ReadingMetadata,
                })
            }
            Err(error) => {
                self.managed_java_install.message =
                    Some(Err(format!("Could not start Java installation. {error}")))
            }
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

    #[test]
    fn managed_java_close_cancels_without_allowing_stale_results() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut install = ManagedJavaInstall {
            open: true,
            major: 8,
            job: Some(InstallJob {
                id: 2,
                cancelled: cancelled.clone(),
                progress: InstallProgress::ReadingMetadata,
            }),
            ..Default::default()
        };
        let runtime = || JavaRuntime {
            path: PathBuf::from("java/jre-legacy/bin/java.exe"),
            version: "8".into(),
            major_version: 8,
            arch: "amd64".into(),
            vendor: "Mojang".into(),
        };
        install.progress(1, InstallProgress::Verifying);
        assert!(!install.finish(1, Ok(runtime())));
        assert!(matches!(
            install.job.as_ref().unwrap().progress,
            InstallProgress::ReadingMetadata
        ));
        assert!(!cancelled.load(Ordering::Relaxed));
        install.progress(2, InstallProgress::Verifying);
        assert!(matches!(
            install.job.as_ref().unwrap().progress,
            InstallProgress::Verifying
        ));

        install.close();
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(install.job.is_some());
        assert!(!install.finish(2, Err(anyhow::anyhow!("Cancelled worker"))));
        assert!(install.job.is_none());
        assert!(install.message.is_none());
        assert_eq!(install.major, 21);
    }

    #[test]
    fn managed_java_discovery_refreshes_after_publication() {
        let mut install = ManagedJavaInstall {
            open: true,
            job: Some(InstallJob {
                id: 1,
                cancelled: Arc::new(AtomicBool::new(false)),
                progress: InstallProgress::Verifying,
            }),
            ..Default::default()
        };
        assert!(install.finish(
            1,
            Ok(JavaRuntime {
                path: PathBuf::from("java/java-runtime-delta/bin/java.exe"),
                version: "21.0.7".into(),
                major_version: 21,
                arch: "amd64".into(),
                vendor: "Mojang".into(),
            })
        ));
        assert_eq!(install.message, Some(Ok("Installed Java 21.0.7.".into())));
        assert!(install.job.is_none());
    }
}
