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
use super::{
    Align, Align2, Context, Event, FontId, JavaSubTab, Launcher, Preferences, Sense,
    TableFrameSpec, Ui, egui, pos2, prism_radio, settings_table_frame, thread, vec2,
};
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
    pub(super) open: bool,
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
            let selected_managed = self.preferences.java.trim().to_owned();
            let managed_root = self.preferences.java_managed_directory(&self.store.root);
            let can_remove = !selected_managed.is_empty()
                && !installing
                && managed_runtime_dir(Path::new(&selected_managed), &managed_root).is_some();
            if ui
                .add_enabled(can_remove, egui::Button::new("Remove"))
                .on_disabled_hover_text("Select a managed Java installation to remove.")
                .clicked()
            {
                match remove_managed_runtime(Path::new(&selected_managed), &managed_root) {
                    Ok(()) => {
                        self.preferences.java.clear();
                        self.java_test_request = None;
                        self.java_test_status = None;
                        self.start_java_discovery(ui.ctx());
                    }
                    Err(error) => self.show_error(error),
                }
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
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
        });
        ui.add_space(4.0);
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
                let table_w = ui.available_width().max(240.0);
                let table_h = ui.available_height().max(180.0);
                settings_table_frame(
                    ui,
                    TableFrameSpec {
                        id_salt: "java_installs_table_empty",
                        width: table_w,
                        height: table_h,
                        headers: &[("Version", 75.0), ("Vendor", 110.0), ("Architecture", 85.0), ("Path", 150.0)],
                        empty_hint: Some("No managed Java versions are installed"),
                        row_count: 0,
                    },
                    |_, _, _| {},
                );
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
        let table_w = ui.available_width().max(240.0);
        let table_h = ui.available_height().max(180.0);
        let col_ver = 72.0_f32;
        let col_vendor = 104.0_f32;
        let col_arch = 80.0_f32;
        let col_path = (table_w - col_ver - col_vendor - col_arch - 6.0).max(80.0);
        let mut selected = None;
        let (highlight_bg, highlight_fg) = Launcher::prism_highlight_colors(ui.visuals());
        let (base_bg, alt_bg) = Launcher::prism_base_colors(ui.visuals());
        settings_table_frame(
            ui,
            TableFrameSpec {
                id_salt: "java_installs_grid",
                width: table_w,
                height: table_h,
                headers: &[("Version", col_ver), ("Vendor", col_vendor), ("Architecture", col_arch), ("Path", col_path)],
                empty_hint: None,
                row_count: runtimes.len(),
            },
            |ui, idx, row_w| {
                let runtime = &runtimes[idx];
                let path = runtime.path.to_string_lossy();
                let is_sel = self.preferences.java == path;
                let (rect, resp) = ui.allocate_exact_size(vec2(row_w, 22.0), Sense::click());
                let bg = if is_sel {
                    highlight_bg
                } else if resp.hovered() {
                    ui.visuals().widgets.hovered.bg_fill
                } else if idx % 2 == 1 {
                    alt_bg
                } else {
                    base_bg
                };
                ui.painter().rect_filled(rect, 0.0, bg);
                let fg = if is_sel { highlight_fg } else { ui.visuals().text_color() };
                let font = FontId::proportional(12.0);
                let mut x = rect.left();
                for (text, w) in [
                    (runtime.version.as_str(), col_ver),
                    (runtime.vendor.as_str(), col_vendor),
                    (runtime.arch.as_str(), col_arch),
                    (path.as_ref(), (rect.right() - (rect.left() + col_ver + col_vendor + col_arch)).max(40.0)),
                ] {
                    let clip = egui::Rect::from_min_max(pos2(x, rect.top()), pos2(x + w - 4.0, rect.bottom()));
                    ui.painter().with_clip_rect(clip).text(
                        pos2(x + 6.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        text,
                        font.clone(),
                        fg,
                    );
                    x += w;
                }
                if resp.clicked() {
                    selected = Some(runtime.clone());
                }
                resp.on_hover_text(path);
            },
        );
        if let Some(runtime) = selected {
            self.preferences.java = runtime.path.to_string_lossy().into_owned();
            self.java_test_request = None;
            self.java_test_status = None;
            self.java_subtab = JavaSubTab::General;
            let max_mb = self
                .preferences
                .max_mb
                .unwrap_or_else(|| self.preferences.launch_settings().max_mb);
            if !super::runtime_is_64bit(&runtime) && max_mb > 2048 {
                self.pending_settings_modal = Some(super::SettingsMessageModal::Notice {
                    id: "settings-java-32bit-confirm",
                    title: "Confirm Selection".to_owned(),
                    icon: super::MessageBoxIcon::Warning,
                    body: "You selected a 32-bit version of Java.\nThis installation does not support more than 2048MiB of RAM.\nPlease make sure that the maximum memory value is lower.".to_owned(),
                    state: super::MessageBoxState::default(),
                });
            }
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(super) fn managed_java_controls(&mut self, ui: &mut Ui) {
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
                    prism_radio(ui, &mut panel.major, major, &format!("Java {major}"));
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
        let workers = self.preferences.concurrent_downloads as usize;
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
                    managed_java::install(
                        &directory,
                        major,
                        &worker_cancelled,
                        workers,
                        |progress| {
                            let _ = tx.send(Event::ManagedJavaProgress(id, progress));
                            ctx.request_repaint();
                        },
                    )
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

fn managed_runtime_dir(selected: &Path, managed_root: &Path) -> Option<PathBuf> {
    let relative = selected.strip_prefix(managed_root).ok()?;
    let mut components = relative.components();
    let Some(std::path::Component::Normal(dir_name)) = components.next() else {
        return None;
    };
    Some(managed_root.join(dir_name))
}

fn remove_managed_runtime(selected: &Path, managed_root: &Path) -> anyhow::Result<()> {
    let runtime_dir = managed_runtime_dir(selected, managed_root)
        .ok_or_else(|| anyhow::anyhow!("Selected Java runtime is outside the managed Java directory"))?;
    let root_meta = std::fs::symlink_metadata(managed_root)?;
    anyhow::ensure!(
        !root_meta.file_type().is_symlink() && root_meta.is_dir(),
        "Managed Java root is not a real directory"
    );
    let runtime_meta = std::fs::symlink_metadata(&runtime_dir)?;
    anyhow::ensure!(
        !runtime_meta.file_type().is_symlink() && runtime_meta.is_dir(),
        "Selected managed Java runtime is not a real directory"
    );
    std::fs::remove_dir_all(&runtime_dir)?;
    Ok(())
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

    #[test]
    fn managed_runtime_removal_stays_inside_managed_root() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let managed_root = temp.path().join("java");
        let runtime_bin = managed_root.join("java-runtime-delta").join("bin");
        std::fs::create_dir_all(&runtime_bin)?;
        let exe = runtime_bin.join("java.exe");
        std::fs::write(&exe, b"")?;

        let outside = temp.path().join("outside").join("java.exe");
        assert!(remove_managed_runtime(&outside, &managed_root).is_err());
        assert!(remove_managed_runtime(&managed_root, &managed_root).is_err());

        remove_managed_runtime(&exe, &managed_root)?;
        assert!(!managed_root.join("java-runtime-delta").exists());
        assert!(managed_root.is_dir());
        Ok(())
    }
}
