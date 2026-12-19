use crate::ui::localization::tr;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::java_detector::{JavaRuntime, discover_java_runtimes};
use crate::managed_java::{self, JavaProvider, RuntimeRelease};

use super::run_guarded;
use super::{
    Align, Align2, Context, Event, FontId, JavaSubTab, Launcher, Preferences, Sense,
    TableFrameSpec, Ui, egui, pos2, settings_table_frame, thread, vec2,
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

pub(super) struct ManagedJavaInstall {
    pub(super) open: bool,
    major: u32,
    job: Option<InstallJob>,
    catalog: ManagedJavaCatalog,
    provider: JavaProvider,
    recommended: bool,
    search: String,
    release: Option<usize>,
    reload_catalog: bool,
    message: Option<Result<String, String>>,
}

#[derive(Default)]
enum ManagedJavaCatalog {
    #[default]
    Idle,
    Loading(InstallJob),
    Ready(Vec<RuntimeRelease>),
    Failed(String),
}

struct InstallJob {
    id: u64,
    cancelled: Arc<AtomicBool>,
}

impl Drop for InstallJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Default for ManagedJavaInstall {
    fn default() -> Self {
        Self {
            open: false,
            major: 21,
            job: None,
            catalog: ManagedJavaCatalog::Idle,
            provider: JavaProvider::default(),
            recommended: true,
            search: String::new(),
            release: None,
            reload_catalog: false,
            message: None,
        }
    }
}

impl ManagedJavaInstall {
    pub(super) fn close(&mut self) {
        self.open = false;
        self.major = 21;
        self.message = None;
        self.catalog = ManagedJavaCatalog::Idle;
        self.search.clear();
        self.release = None;
        self.reload_catalog = false;
        if let Some(job) = &self.job {
            job.cancelled.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn is_active_job(&self, id: u64) -> bool {
        self.job.as_ref().is_some_and(|job| job.id == id)
    }

    pub(super) fn finish_catalog(&mut self, id: u64, result: anyhow::Result<Vec<RuntimeRelease>>) {
        if !self.open || !matches!(&self.catalog, ManagedJavaCatalog::Loading(job) if job.id == id) {
            return;
        }
        self.catalog = match result {
            Ok(releases) => ManagedJavaCatalog::Ready(releases),
            Err(error) => ManagedJavaCatalog::Failed(format!("Could not load Java versions. {error:#}")),
        };
    }

    pub(super) fn is_job_cancelled(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| job.cancelled.load(Ordering::Relaxed))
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
        let installing = self.managed_java_install.job.is_some();
        if matches!(self.java_discovery, JavaDiscovery::Idle) && !installing && !ui.is_sizing_pass()
        {
            self.start_java_discovery(ui.ctx());
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.managed_java_install.open && !installing,
                    egui::Button::new(tr("Download")),
                )
                .clicked()
            {
                self.managed_java_install.open = true;
            }
            let selected_managed = self.preferences.java.trim().to_owned();
            let managed_root = self.preferences.java_managed_directory(&self.store.root);
            let runtime_dir = managed_runtime_dir(Path::new(&selected_managed), &managed_root);
            if ui
                .add_enabled(!installing && runtime_dir.is_some(), egui::Button::new(tr("Remove")))
                .on_disabled_hover_text(tr("Select a managed Java installation to remove."))
                .clicked()
                && let Some(runtime_dir) = runtime_dir
            {
                self.pending_settings_modal = Some(super::SettingsMessageModal::RemoveJava {
                    path: PathBuf::from(selected_managed),
                    name: runtime_dir.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    state: super::MessageBoxState::default(),
                });
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if matches!(self.java_discovery, JavaDiscovery::Searching { .. }) {
                    if ui.button(tr("Cancel")).clicked() {
                        self.java_discovery = JavaDiscovery::Cancelled;
                    }
                } else if ui
                    .add_enabled(!installing, egui::Button::new(tr("Refresh")))
                    .clicked()
                {
                    self.start_java_discovery(ui.ctx());
                }
            });
        });
        ui.add_space(4.0);
        self.managed_java_controls(ui);

        let runtimes = match &self.java_discovery {
            JavaDiscovery::Idle => return,
            JavaDiscovery::Searching { .. } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Checking installed Java runtimes…"));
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
                ui.label(tr("Java detection was cancelled."));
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

    pub(super) fn confirm_managed_java_removal(&mut self, ctx: &Context, path: &Path) {
        if self.managed_java_install.job.is_some() {
            return;
        }
        let managed_root = self.preferences.java_managed_directory(&self.store.root);
        match remove_managed_runtime(path, &managed_root) {
            Ok(()) => {
                if Path::new(self.preferences.java.trim()) == path {
                    self.preferences.java.clear();
                    self.java_test_request = None;
                    self.java_test_status = None;
                }
                self.start_java_discovery(ctx);
            }
            Err(error) => self.show_error(error),
        }
    }

    pub(super) fn managed_java_controls(&mut self, ui: &mut Ui) {
        let platform = managed_java::platform_name();
        if self.managed_java_install.open && platform.is_some()
            && matches!(self.managed_java_install.catalog, ManagedJavaCatalog::Idle)
            && !ui.is_sizing_pass()
        {
            self.load_managed_java_catalog(ui.ctx());
        }
        let panel = &mut self.managed_java_install;
        if !panel.open && panel.job.is_none() {
            return;
        }
        let installing = panel.job.is_some();
        let mut start = None;
        ui.group(|ui| {
            ui.strong(tr("Install Java"));
            if platform.is_some() {
                ui.add_enabled_ui(!installing, |ui| {
                    let previous = panel.provider;
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("java-provider")
                            .selected_text(panel.provider.label())
                            .show_ui(ui, |ui| for provider in JavaProvider::ALL {
                                ui.selectable_value(&mut panel.provider, provider, provider.label());
                            });
                        ui.checkbox(&mut panel.recommended, tr("Recommended"));
                        if ui.button(tr("Refresh")).clicked() {
                            panel.catalog = ManagedJavaCatalog::Idle;
                            panel.reload_catalog = true;
                            panel.release = None;
                            ui.ctx().request_repaint();
                        }
                    });
                    if panel.provider != previous {
                        panel.catalog = ManagedJavaCatalog::Idle;
                        panel.reload_catalog = false;
                        panel.release = None;
                        panel.message = None;
                        ui.ctx().request_repaint();
                    }
                    ui.add(egui::TextEdit::singleline(&mut panel.search).hint_text(tr("Search Java releases")));
                });
            }
            let chosen = match &panel.catalog {
                ManagedJavaCatalog::Ready(releases) => {
                    let query = panel.search.trim().to_ascii_lowercase();
                    let matching: Vec<_> = releases.iter().enumerate().filter(|(_, release)| {
                        (!panel.recommended || release.recommended)
                            && (query.is_empty() || release.version.to_ascii_lowercase().contains(&query)
                                || release.name.to_ascii_lowercase().contains(&query)
                                || format!("java {}", release.major).contains(&query))
                    }).collect();
                    let mut majors: Vec<_> = matching.iter().map(|(_, release)| release.major).collect();
                    majors.dedup();
                    if !majors.contains(&panel.major) && let Some(&major) = majors.first() {
                        panel.major = major;
                    }
                    if !majors.is_empty() {
                        ui.add_enabled_ui(!installing, |ui| {
                            egui::ComboBox::from_id_salt("java-major").selected_text(format!("Java {}", panel.major))
                                .show_ui(ui, |ui| for major in majors {
                                    ui.selectable_value(&mut panel.major, major, format!("Java {major}"));
                                });
                        });
                    }
                    let choices: Vec<_> = matching.into_iter().filter(|(_, release)| release.major == panel.major).collect();
                    if !choices.iter().any(|(index, _)| Some(*index) == panel.release) {
                        panel.release = choices.first().map(|(index, _)| *index);
                    }
                    if choices.is_empty() {
                        ui.label(tr("No Java releases match your selection."));
                    } else {
                        let selected = panel.release.and_then(|index| releases.get(index));
                        ui.add_enabled_ui(!installing, |ui| {
                            egui::ComboBox::from_id_salt("java-release")
                                .selected_text(selected.map_or("Select a release", |release| release.name.as_str()))
                                .show_ui(ui, |ui| for (index, release) in choices {
                                    ui.selectable_value(&mut panel.release, Some(index), &release.name)
                                        .on_hover_text(&release.version);
                                });
                        });
                    }
                    panel.release.and_then(|index| releases.get(index))
                }
                ManagedJavaCatalog::Failed(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                    if ui.button(tr("Retry")).clicked() {
                        panel.catalog = ManagedJavaCatalog::Idle;
                        ui.ctx().request_repaint();
                    }
                    None
                }
                ManagedJavaCatalog::Idle | ManagedJavaCatalog::Loading(_) if platform.is_some() => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr("Checking available Java versions…"));
                    });
                    None
                }
                _ => {
                    ui.label(tr("Managed Java downloads are unavailable for this operating system and architecture."));
                    ui.hyperlink_to(tr("Download Java manually"), "https://adoptium.net/");
                    None
                }
            };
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
            let mut close = false;
            ui.horizontal(|ui| {
                if ui.add_enabled(!installing && chosen.is_some(), egui::Button::new(tr("Install"))).clicked() {
                    start = chosen.cloned();
                }
                if ui.add_enabled(!installing, egui::Button::new(tr("Close"))).clicked() {
                    close = true;
                }
            });
            if close {
                panel.close();
            }
        });
        if let Some(release) = start && !ui.is_sizing_pass() {
            self.start_managed_java_install(ui.ctx(), release);
        }
    }

    fn load_managed_java_catalog(&mut self, ctx: &Context) {
        let id = self.next_request_id();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.managed_java_install.catalog = ManagedJavaCatalog::Loading(InstallJob { id, cancelled: cancelled.clone() });
        let root = self.store.root.clone();
        let provider = self.managed_java_install.provider;
        let reload = std::mem::take(&mut self.managed_java_install.reload_catalog);
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = run_guarded(|| managed_java::provider_releases(&root, provider, reload, &cancelled));
            let _ = tx.send(Event::ManagedJavaCatalog(id, result));
            ctx.request_repaint();
        });
    }

    fn start_managed_java_install(&mut self, ctx: &Context, release: RuntimeRelease) {
        let id = self.next_request_id();
        let workers = self.preferences.concurrent_downloads as usize;
        let directory = self.preferences.java_managed_directory(&self.store.root);
        if matches!(self.java_discovery, JavaDiscovery::Searching { .. }) {
            self.java_discovery = JavaDiscovery::Idle;
        }
        self.managed_java_install.message = None;
        let progress = self.begin_active_progress(
            ctx,
            "Please wait...",
            managed_java::METADATA_STATUS,
        );
        progress.set_abortable(true, true);
        let cancelled = progress.cancelled_arc();
        let worker_progress = Arc::clone(&progress);
        let tx_worker = self.tx.clone();
        let worker_ctx = ctx.clone();
        let worker_cancelled = Arc::clone(&cancelled);
        match thread::Builder::new()
            .name("managed-java-install".into())
            .spawn(move || {
                let result = run_guarded(|| {
                    managed_java::install_catalog_release(
                        &directory,
                        release,
                        &worker_cancelled,
                        workers,
                        Some(&worker_progress),
                    )
                });
                let _ = tx_worker.send(Event::ManagedJavaFinished(id, result));
                worker_ctx.request_repaint();
            }) {
            Ok(_) => {
                self.managed_java_install.job = Some(InstallJob { id, cancelled });
            }
            Err(error) => {
                self.clear_active_progress();
                self.managed_java_install.message =
                    Some(Err(format!("Could not start Java installation. {error}")));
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
    fn managed_java_catalog_shows_available_versions_and_discards_closed_results() {
        let mut install = ManagedJavaInstall { open: true, ..Default::default() };
        let cancelled = Arc::new(AtomicBool::new(false));
        install.catalog = ManagedJavaCatalog::Loading(InstallJob { id: 1, cancelled: cancelled.clone() });
        install.finish_catalog(2, Ok(Vec::new()));
        assert!(matches!(install.catalog, ManagedJavaCatalog::Loading(_)));
        install.finish_catalog(1, Ok(Vec::new()));
        assert!(matches!(&install.catalog, ManagedJavaCatalog::Ready(releases) if releases.is_empty()));
        install.close();
        install.finish_catalog(1, Ok(Vec::new()));
        assert!(matches!(install.catalog, ManagedJavaCatalog::Idle));
        assert!(cancelled.load(Ordering::Relaxed));
    }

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
        assert!(!install.is_active_job(1));
        assert!(install.is_active_job(2));
        assert!(!install.finish(1, Ok(runtime())));
        assert!(install.is_active_job(2));
        assert!(!cancelled.load(Ordering::Relaxed));

        install.close();
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(install.is_job_cancelled());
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
