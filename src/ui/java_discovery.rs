use crate::ui::localization::tr;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::java_detector::{JavaRuntime, discover_java_runtimes};
use crate::managed_java::{self, JavaProvider, RuntimeRelease};

use super::run_guarded;
use super::{
    Align, Align2, Context, Event, FontId, Launcher, Preferences, Sense,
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

use super::display_path;

pub(super) fn java_file_dialog(major: Option<u32>, current: &str) -> rfd::FileDialog {
    let mut dialog = rfd::FileDialog::new().set_title(java_file_title(major));
    if let Some(parent) = Path::new(current).parent().filter(|dir| dir.is_dir()) {
        dialog = dialog.set_directory(parent);
    }
    dialog
}

fn java_file_title(major: Option<u32>) -> String {
    match major {
        Some(v) => super::localization::tr_args("Find Java %1 executable", &[&v.to_string()]),
        None => tr("Find Java executable").into_owned(),
    }
}

#[derive(Default)]
pub(super) struct JavaList {
    query: String,
    selected: Option<PathBuf>,
}

fn java_row(ui: &mut Ui, width: f32, index: usize, active: bool, headers: &[(&str, f32)], cells: &[&str]) -> egui::Response {
    let (highlight, highlighted_text) = Launcher::prism_highlight_colors(ui.visuals());
    let (base, alternate) = Launcher::prism_base_colors(ui.visuals());
    let (rect, response) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click());
    let fill = if active { highlight } else if response.hovered() {
        ui.visuals().widgets.hovered.bg_fill
    } else if index % 2 == 0 { base } else { alternate };
    ui.painter().rect_filled(rect, 0.0, fill);
    let color = if active { highlighted_text } else { ui.visuals().text_color() };
    let mut x = rect.left();
    for ((_, column), text) in headers.iter().zip(cells) {
        let right = if *column == 0.0 { rect.right() } else { x + column };
        let clip = egui::Rect::from_min_max(pos2(x, rect.top()), pos2(right - 4.0, rect.bottom()));
        ui.painter().with_clip_rect(clip).text(
            pos2(x + 6.0, rect.center().y), Align2::LEFT_CENTER, text,
            FontId::proportional(12.0), color,
        );
        x = right;
    }
    response
}

impl JavaList {
    fn table(
        &mut self,
        ui: &mut Ui,
        discovery: &JavaDiscovery,
        major: Option<u32>,
        managed_root: Option<&Path>,
        height: f32,
    ) -> bool {
        let search = self.query.trim().to_lowercase();
        let mut visible = vec![];
        let hint = match discovery {
            JavaDiscovery::Finished(Ok(rows)) => {
                visible.extend(rows.iter().filter(|runtime| {
                    major.is_none_or(|v| v == runtime.major_version)
                        && managed_root.is_none_or(|root| managed_runtime_dir(&runtime.path, root).is_some())
                        && (search.is_empty() || [&runtime.version, &runtime.arch, &runtime.vendor, &display_path(&runtime.path)]
                            .iter().any(|field| field.to_lowercase().contains(&search)))
                }));
                match (managed_root, major) {
                    _ if !search.is_empty() => tr("No matching Java installations.").into_owned(),
                    (Some(_), _) => tr("No managed Java versions are installed").into_owned(),
                    (_, Some(v)) => super::localization::tr_args(
                        "No Java %1 installations were detected on this system.", &[&v.to_string()]),
                    _ => tr("No Java installations were detected on this system.").into_owned(),
                }
            }
            JavaDiscovery::Finished(Err(error)) => error.clone(),
            _ => tr("Searching for Java installations…").into_owned(),
        };
        if let JavaDiscovery::Finished(_) = discovery
        {
            let current = self.selected.as_ref().map(|path| display_path(path));
            let selected = visible.iter().find(|java| current.as_ref() == Some(&display_path(&java.path)));
            self.selected = selected.or_else(|| visible.first()).map(|java| java.path.clone());
        }
        let width = ui.available_width();
        let headers = [("Version", 109.0), ("Architecture", 94.0), ("Path", 0.0)];
        let mut accepted = false;
        settings_table_frame(ui, TableFrameSpec {
            id_salt: "java_runtime_rows", width, height, headers: &headers,
            empty_hint: Some(&hint), row_count: visible.len(),
        }, |ui, index, width| {
            let runtime = visible[index];
            let path = display_path(&runtime.path);
            let active = self.selected.as_ref() == Some(&runtime.path);
            let response = java_row(ui, width, index, active, &headers, &[&runtime.version, &runtime.arch, &path]);
            if response.clicked() {
                self.selected = Some(runtime.path.clone());
                accepted = response.double_clicked();
            }
            response.on_hover_text(path);
        });
        let changed = ui.add(egui::TextEdit::singleline(&mut self.query)
            .hint_text(tr("Search")).desired_width(width)).changed();
        if changed {
            self.selected = None;
            ui.ctx().request_repaint();
        }
        accepted
    }
}

pub(super) enum JavaChoice {
    Pending,
    Cancel,
    Accept(JavaRuntime),
}

pub(super) struct ManagedJavaInstall {
    installed: JavaList,
    pub(super) open: bool,
    major: u32,
    job: Option<InstallJob>,
    catalog: ManagedJavaCatalog,
    provider: JavaProvider,
    recommended: bool,
    compatible: Vec<u32>,
    major_search: String,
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
            installed: JavaList::default(),
            open: false,
            major: 25,
            job: None,
            catalog: ManagedJavaCatalog::Idle,
            provider: JavaProvider::default(),
            recommended: true,
            compatible: Vec::new(),
            major_search: String::new(),
            search: String::new(),
            release: None,
            reload_catalog: false,
            message: None,
        }
    }
}

impl ManagedJavaInstall {
    pub(super) fn open_for_instance(&mut self, root: &Path, instance: &crate::instances::Instance) {
        self.open = true;
        let patch = crate::instances::components::read_component_patch(&instance.path.join("patches"), "net.minecraft");
        let metadata = patch.filter(|value| value["compatibleJavaMajors"].is_array()).or_else(|| {
            crate::services::meta::MetaClient::cached_only(root)
                .fetch_component_raw("net.minecraft", &instance.version).ok()
        });
        self.compatible = metadata.as_ref().and_then(|value| value["compatibleJavaMajors"].as_array())
            .into_iter().flatten().filter_map(|n| u32::try_from(n.as_u64()?).ok())
            .filter(|major| *major > 0).collect();
        // A new instance may not yet have downloaded the component metadata.
        if self.compatible.is_empty() {
            let mut parts = instance.version.split('.').map(|part| part.parse::<u32>().ok());
            let major = match (parts.next().flatten(), parts.next().flatten(), parts.next().flatten()) {
                (Some(1), Some(0..=16), _) => 8,
                (Some(1), Some(17), _) => 16,
                (Some(1), Some(18..=19), _) | (Some(1), Some(20), None | Some(0..=4)) => 17,
                (Some(1), Some(20..), _) => 21,
                (Some(26..), _, _) => 25,
                _ => return,
            };
            self.compatible.push(major);
        }
        self.major = self.compatible[0];
    }

    fn reload(&mut self, force: bool) {
        self.catalog = ManagedJavaCatalog::Idle;
        self.reload_catalog = force;
        self.release = None;
        self.message = None;
    }

    fn tables(&mut self, ui: &mut Ui, height: f32) -> bool {
        let ManagedJavaCatalog::Ready(releases) = &self.catalog else { return false };
        let search = self.major_search.trim().to_lowercase();
        let mut majors: Vec<_> = releases.iter().filter(|release| {
            (!self.recommended || if self.compatible.is_empty() { release.recommended }
                else { self.compatible.contains(&release.major) })
                && format!("java {}", release.major).contains(&search)
        }).map(|release| release.major).collect();
        majors.dedup();
        if !majors.contains(&self.major) {
            self.major = majors.first().copied().unwrap_or_default();
            self.release = None;
        }
        let major_width = 105.0;
        let width = ui.available_width() - major_width - ui.spacing().item_spacing.x;
        ui.vertical(|ui| {
            ui.set_width(major_width);
            let headers = [("Version", 0.0)];
            settings_table_frame(ui, TableFrameSpec {
                id_salt: "java_majors", width: major_width, height, headers: &headers,
                empty_hint: Some("No versions"), row_count: majors.len(),
            }, |ui, index, width| {
                let major = majors[index];
                if java_row(ui, width, index, self.major == major, &headers, &[&format!("Java {major}")]).clicked()
                    && self.major != major
                {
                    self.major = major;
                    self.release = None;
                }
            });
            if ui.add(egui::TextEdit::singleline(&mut self.major_search).desired_width(major_width)
                .hint_text(tr("Search"))).changed() {
                self.release = None;
            }
        });
        let query = self.search.trim().to_lowercase();
        let visible: Vec<_> = releases.iter().enumerate().filter(|(_, release)| {
            release.major == self.major && (query.is_empty()
                || [&release.name, &release.version, &release.release_date, &release.package_type]
                    .iter().any(|s| s.to_lowercase().contains(&query)))
        }).collect();
        if !visible.iter().any(|(index, _)| Some(*index) == self.release) {
            self.release = None;
        }
        let mut download = false;
        ui.vertical(|ui| {
            ui.set_width(width);
            let headers = [("Release Date", 95.0), ("Name", (width - 300.0).max(85.0)), ("Version", 104.0), ("Package Type", 0.0)];
            settings_table_frame(ui, TableFrameSpec {
                id_salt: "java_releases", width, height, headers: &headers,
                empty_hint: Some("No Java versions are currently available for your OS."), row_count: visible.len(),
            }, |ui, row, width| {
                let (index, release) = visible[row];
                let response = java_row(ui, width, row, self.release == Some(index), &headers,
                    &[&release.release_date, &release.name, &release.version, &release.package_type]);
                if response.clicked() {
                    self.release = Some(index);
                    download = response.double_clicked();
                }
                response.on_hover_text(&release.name);
            });
            if ui.add(egui::TextEdit::singleline(&mut self.search).desired_width(width)
                .hint_text(tr("Search"))).changed() {
                self.release = None;
            }
        });
        download
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.major = 25;
        self.provider = JavaProvider::default();
        self.recommended = true;
        self.compatible.clear();
        self.major_search.clear();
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
                Ok(runtime) => {
                    self.installed.query.clear();
                    self.installed.selected = Some(runtime.path);
                    self.close();
                    return true;
                }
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

// Show the PATH alias in the chooser without duplicating candidates for automatic launch.
#[cfg(windows)]
fn include_javaw_alias(mut runtimes: Vec<JavaRuntime>, path: Option<&std::ffi::OsStr>) -> Vec<JavaRuntime> {
    let Some(javaw) = crate::java_detector::resolve_java_pair_on_path(path, true) else { return runtimes };
    if javaw.is_absolute() && let Some(index) = runtimes.iter().position(|r| {
        r.path == javaw || (r.path.parent() == javaw.parent()
            && r.path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("java.exe")))
    }) {
        let mut alias = runtimes[index].clone();
        alias.path = "javaw".into();
        runtimes.insert(index + 1, alias);
    }
    runtimes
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
            let result = std::panic::catch_unwind(|| {
                let runtimes = discover_java_runtimes(&managed, &cancelled);
                #[cfg(windows)]
                let runtimes = include_javaw_alias(runtimes, std::env::var_os("PATH").as_deref());
                runtimes
            })
                .map_err(|_| "Java detection stopped unexpectedly.".to_owned());
            let _ = tx.send(Event::JavaDiscovered(id, result));
            ctx.request_repaint();
        });
    }

    pub(super) fn java_picker(
        &mut self,
        ctx: &Context,
        major: Option<u32>,
        list: &mut JavaList,
        enabled: bool,
    ) -> JavaChoice {
        let id = egui::Id::new(("java_detect_picker", major));
        let modal = super::widgets::show_modal_with_enabled(
            ctx, id, egui::Modal::default_area(id).interactable(enabled), None, None, enabled,
            |ui| {
                if !enabled { ui.disable(); }
                ui.set_width(530.0);
                ui.heading(match major {
                    Some(v) => super::localization::tr_args("Select a Java %1 installation", &[&v.to_string()]),
                    None => tr("Select a Java version").into_owned(),
                });
                ui.separator();
                let double = list.table(ui, &self.java_discovery, major, None, 238.0);
                ui.horizontal(|ui| {
                    if ui.button(tr("Refresh")).clicked() {
                        self.start_java_discovery(ctx);
                        return JavaChoice::Pending;
                    }
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(tr("Cancel")).clicked() { return JavaChoice::Cancel; }
                        let ok = ui.add_enabled(list.selected.is_some(), egui::Button::new(tr("OK"))).clicked();
                        if (ok || double) && let JavaDiscovery::Finished(Ok(rows)) = &self.java_discovery
                            && let Some(java) = rows.iter().find(|row| list.selected.as_ref() == Some(&row.path))
                        {
                            return JavaChoice::Accept(java.clone());
                        }
                        JavaChoice::Pending
                    }).inner
                }).inner
            },
        );
        if enabled && super::widgets::dialog_escape(ctx, &modal) { JavaChoice::Cancel } else { modal.inner }
    }

    pub(super) fn java_installations(&mut self, ui: &mut Ui) {
        let installing = self.managed_java_install.job.is_some();
        if matches!(self.java_discovery, JavaDiscovery::Idle) && !installing && !ui.is_sizing_pass() {
            self.start_java_discovery(ui.ctx());
        }
        let managed = self.preferences.java_managed_directory(&self.store.root);
        let height = (ui.available_height() - 66.0).max(120.0);
        self.managed_java_install.installed.table(ui, &self.java_discovery, None, Some(&managed), height);
        ui.horizontal(|ui| {
            if ui.add_enabled(!installing && !self.managed_java_install.open, egui::Button::new(tr("Download"))).clicked() {
                self.managed_java_install.open = true;
            }
            if ui.add_enabled(!installing, egui::Button::new(tr("Remove"))).clicked()
                && let Some(path) = &self.managed_java_install.installed.selected
                && let Some(directory) = managed_runtime_dir(path, &managed)
            {
                self.pending_settings_modal = Some(super::SettingsMessageModal::RemoveJava {
                    path: path.clone(),
                    name: directory.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    state: super::MessageBoxState::default(),
                });
            }
            if ui.add_enabled(!installing, egui::Button::new(tr("Refresh"))).clicked() {
                self.start_java_discovery(ui.ctx());
            }
        });
        self.managed_java_dialog(ui.ctx(), ui.is_enabled());
    }

    pub(super) fn apply_java_choice(&mut self, runtime: JavaRuntime, major: Option<u32>) {
        if let Some(major) = major {
            if runtime.major_version == major {
                self.preferences.pinned_java_paths.insert(major.to_string(), display_path(&runtime.path));
            }
            return;
        }
        self.preferences.java = display_path(&runtime.path);
        self.java_test_request = None;
        let max_mb = self.preferences.max_mb.unwrap_or_else(|| self.preferences.launch_settings().max_mb);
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

    pub(super) fn confirm_managed_java_removal(&mut self, ctx: &Context, path: &Path) {
        if self.managed_java_install.job.is_some() {
            return;
        }
        let managed_root = self.preferences.java_managed_directory(&self.store.root);
        match remove_managed_runtime(path, &managed_root) {
            Ok(()) => {
                if Path::new(self.preferences.java.trim()) == Path::new(&display_path(path)) || Path::new(self.preferences.java.trim()) == path {
                    self.preferences.java.clear();
                    self.java_test_request = None;
                }
                self.start_java_discovery(ctx);
            }
            Err(error) => self.show_error(error),
        }
    }

    pub(super) fn managed_java_dialog(&mut self, ctx: &Context, enabled: bool) {
        if !self.managed_java_install.open { return; }
        let supported = managed_java::platform_name().is_some();
        if supported && matches!(self.managed_java_install.catalog, ManagedJavaCatalog::Idle) {
            self.load_managed_java_catalog(ctx);
        }
        let panel = &mut self.managed_java_install;
        let enabled = enabled && panel.job.is_none();
        let id = egui::Id::new("managed_java_downloader");
        let mut start = None;
        let mut close = false;
        let modal = super::widgets::show_modal_with_enabled(
            ctx, id, egui::Modal::default_area(id).interactable(enabled), None, None, enabled,
            |ui| {
                if !enabled { ui.disable(); }
                let width = (ctx.screen_rect().width() - 48.0).clamp(580.0, 780.0);
                let height = (ctx.screen_rect().height() - 195.0).clamp(120.0, 340.0);
                ui.set_width(width);
                ui.heading(tr("Install Java"));
                ui.separator();
                let mut download = false;
                ui.horizontal_top(|ui| {
                    ui.set_min_height(height + 30.0);
                    ui.vertical(|ui| {
                        ui.set_width(117.0);
                        for provider in JavaProvider::ALL {
                            if ui.selectable_value(&mut panel.provider, provider, provider.label()).changed() {
                                panel.reload(false);
                                ctx.request_repaint();
                            }
                        }
                    });
                    match &panel.catalog {
                        ManagedJavaCatalog::Ready(_) => download = panel.tables(ui, height),
                        ManagedJavaCatalog::Failed(error) => { ui.colored_label(ui.visuals().error_fg_color, error); }
                        _ if supported => {
                            ui.spinner();
                            ui.label(tr("Checking available Java versions…"));
                        }
                        _ => { ui.hyperlink_to(tr("Download Java manually"), "https://adoptium.net/"); }
                    }
                });
                if let Some(message) = &panel.message {
                    match message {
                        Ok(text) => { ui.label(text); }
                        Err(text) => { ui.colored_label(ui.visuals().error_fg_color, text); }
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button(tr("Refresh")).clicked() {
                        panel.reload(true);
                        ctx.request_repaint();
                    }
                    if ui.checkbox(&mut panel.recommended, tr("Recommended")).changed() { panel.release = None; }
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        close = ui.button(tr("Cancel")).clicked();
                        if let ManagedJavaCatalog::Ready(releases) = &panel.catalog {
                            let chosen = panel.release.and_then(|i| releases.get(i));
                            if ui.add_enabled(chosen.is_some(), egui::Button::new(tr("Download"))).clicked() || download {
                                start = chosen.cloned();
                            }
                        } else {
                            ui.add_enabled(false, egui::Button::new(tr("Download")));
                        }
                    });
                });
            },
        );
        if enabled && (close || super::widgets::dialog_escape(ctx, &modal)) {
            panel.close();
        } else if enabled && let Some(release) = start {
            self.start_managed_java_install(ctx, release);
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
    use crate::instances::components::strip_windows_verbatim;
    let selected = strip_windows_verbatim(selected.to_owned());
    let relative = selected.strip_prefix(strip_windows_verbatim(managed_root.to_owned())).ok()?;
    if relative.components().any(|part| part == std::path::Component::ParentDir) {
        return None;
    }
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

    fn runtime_at(path: PathBuf, major: u32) -> JavaRuntime {
        JavaRuntime { path, major_version: major, version: format!("{major}.0.1"), arch: "amd64".into(), vendor: "Audit".into() }
    }

    #[cfg(windows)]
    #[test]
    fn javaw_alias_requires_verified_runtime_on_path() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let java = root.path().join("java.exe");
        std::fs::write(&java, [])?;
        let path = Some(root.path().as_os_str());
        let runtimes = vec![runtime_at(java.canonicalize()?, 21)];
        assert_eq!(include_javaw_alias(runtimes.clone(), path).len(), 1);
        std::fs::write(root.path().join("javaw.exe"), [])?;
        assert!(include_javaw_alias(vec![], path).is_empty());
        let rows = include_javaw_alias(runtimes, path);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].path, Path::new("javaw"));
        assert_eq!(rows[1].major_version, 21);
        Ok(())
    }

    #[test]
    fn detect_java_honors_majors_and_does_not_overwrite_the_global_executable() -> anyhow::Result<()> {
        use super::super::{Dialog, JavaSubTab, SettingPage, SettingsMessageModal, Store, shell_tests::find_label_recursive};
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
        launcher.preferences.java = "global-java".into();
        launcher.dialog = Some(Dialog::Settings(SettingPage::Java));
        let path = root.path().canonicalize()?.join("jdk-21").join("bin").join("javaw.exe");
        let display = display_path(&path);
        assert!(!display.contains('\\'));
        launcher.java_discovery = JavaDiscovery::Finished(Ok(vec![
            runtime_at(root.path().join("jdk-27/bin/javaw.exe"), 27), runtime_at(path, 21),
        ]));
        let frame = |launcher: &mut Launcher, events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(950.0, 750.0))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.settings(ui, &mut SettingPage::Java, 700.0));
        });
        for major in [Some(8), Some(17), Some(25), Some(21), None] {
            let title = major.map_or("Find Java executable".into(), |v| format!("Find Java {v} executable"));
            assert_eq!(java_file_title(major), title);
            launcher.pending_settings_modal = Some(SettingsMessageModal::SelectJava { major, list: JavaList::default() });
            let _ = frame(&mut launcher, vec![]);
            let out = frame(&mut launcher, vec![]);
            find_label_recursive(&out, "Search")?;
            if let Some(v) = major {
                assert!(find_label_recursive(&out, "27.0.1").is_err());
                if v == 21 {
                    find_label_recursive(&out, "21.0.1")?;
                } else {
                    find_label_recursive(&out, &format!("No Java {v} installations were detected on this system."))?;
                }
            } else {
                find_label_recursive(&out, "27.0.1")?;
                find_label_recursive(&out, "21.0.1")?;
            }
            let label = if major == Some(21) { "OK" } else { "Cancel" };
            let pos = super::super::shell_tests::collect_all_texts(&out).into_iter().rev()
                .find(|(text, _)| text == label).unwrap().1.center();
            let _ = frame(&mut launcher, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let _ = frame(&mut launcher, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
                }]);
            }
            assert!(launcher.pending_settings_modal.is_none(), "{major:?} {pos:?}");
            assert!(matches!(launcher.java_subtab, JavaSubTab::General));
            assert_eq!(launcher.preferences.java, "global-java");
        }
        assert_eq!(launcher.preferences.pinned_java_paths.len(), 1);
        assert_eq!(launcher.preferences.pinned_java_paths["21"], display);
        Ok(())
    }

    #[test]
    fn java_installations_search_and_selection_are_managed_only() -> anyhow::Result<()> {
        use super::super::{JavaSubTab, Store, shell_tests::find_label_recursive};
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
        launcher.preferences.java = "global-java".into();
        launcher.java_subtab = JavaSubTab::Installations;
        let managed = launcher.preferences.java_managed_directory(&launcher.store.root);
        let selected = managed.join("delta/bin/javaw.exe");
        launcher.java_discovery = JavaDiscovery::Finished(Ok(vec![
            runtime_at(root.path().join("system/bin/javaw.exe"), 27),
            runtime_at(managed.join("gamma/bin/javaw.exe"), 17),
            runtime_at(selected.clone(), 21),
        ]));
        let frame = |launcher: &mut Launcher, events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(740.0, 510.0))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.java_installations(ui));
        });
        let _ = frame(&mut launcher, vec![]);
        let out = frame(&mut launcher, vec![]);
        assert!(find_label_recursive(&out, "27.0.1").is_err());
        find_label_recursive(&out, "Search")?;
        let pos = find_label_recursive(&out, "21.0.1")?;
        for pressed in [true, false] {
            let _ = frame(&mut launcher, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert_eq!(launcher.managed_java_install.installed.selected, Some(selected));
        assert_eq!(launcher.preferences.java, "global-java");
        assert!(matches!(launcher.java_subtab, JavaSubTab::Installations));
        launcher.managed_java_install.installed.query = "gamma".into();
        let out = frame(&mut launcher, vec![]);
        find_label_recursive(&out, "17.0.1")?;
        assert!(find_label_recursive(&out, "21.0.1").is_err());
        launcher.managed_java_install.installed.query.clear();
        launcher.java_discovery = JavaDiscovery::Finished(Ok(vec![runtime_at(root.path().join("system/bin/javaw.exe"), 27)]));
        let out = frame(&mut launcher, vec![]);
        find_label_recursive(&out, "No managed Java versions are installed")?;
        assert!(launcher.managed_java_install.installed.selected.is_none());
        Ok(())
    }

    #[test]
    fn java_downloader_filters_switches_providers_and_requires_selection() -> anyhow::Result<()> {
        use super::super::{Store, shell_tests::find_label_recursive};
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Legacy", "", "1.8.9", "default")?;
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let ready = || ManagedJavaCatalog::Ready(vec![
            RuntimeRelease::fixture(25, "25.0.1"), RuntimeRelease::fixture(23, "23.0.2+7"),
            RuntimeRelease::fixture(23, "23.0.1+11"), RuntimeRelease::fixture(23, "23+37"),
            RuntimeRelease::fixture(8, "8.0.412"),
        ]);
        let frame = |launcher: &mut Launcher, events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(940.0, 700.0))),
            events, ..Default::default()
        }, |ctx| launcher.managed_java_dialog(ctx, true));
        let click = |launcher: &mut Launcher, label| -> anyhow::Result<()> {
            let out = frame(launcher, vec![]);
            let pos = find_label_recursive(&out, label)?;
            for pressed in [true, false] {
                let _ = frame(launcher, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
                }]);
            }
            Ok(())
        };
        launcher.preferences.java = "previous".into();
        launcher.managed_java_install.open = true;
        launcher.managed_java_install.catalog = ready();
        let _ = frame(&mut launcher, vec![]);
        let out = frame(&mut launcher, vec![]);
        for label in ["Mojang", "Adoptium", "Azul Zulu", "IBM Semeru Open", "Java 25", "25.0.1", "2025-01-21", "JRE"] {
            find_label_recursive(&out, label)?;
        }
        assert!(launcher.managed_java_install.release.is_none());
        click(&mut launcher, "Cancel")?;
        assert!(!launcher.managed_java_install.open);
        assert_eq!(launcher.preferences.java, "previous");
        launcher.managed_java_install.open_for_instance(root.path(), &instance);
        launcher.managed_java_install.catalog = ready();
        let out = frame(&mut launcher, vec![]);
        find_label_recursive(&out, "8.0.412")?;
        assert!(find_label_recursive(&out, "Java 25").is_err());
        click(&mut launcher, "Adoptium")?;
        assert_eq!(launcher.managed_java_install.provider, JavaProvider::Adoptium);
        assert!(matches!(launcher.managed_java_install.catalog, ManagedJavaCatalog::Idle));
        launcher.managed_java_install.catalog = ready();
        let out = frame(&mut launcher, vec![]);
        find_label_recursive(&out, "8.0.412")?;
        click(&mut launcher, "Recommended")?;
        click(&mut launcher, "Java 23")?;
        click(&mut launcher, "23.0.1+11")?;
        assert_eq!(launcher.managed_java_install.release, Some(2));
        launcher.managed_java_install.major_search = "23".into();
        launcher.managed_java_install.search = "23.0.2".into();
        let out = frame(&mut launcher, vec![]);
        find_label_recursive(&out, "23.0.2+7")?;
        assert!(find_label_recursive(&out, "23.0.1+11").is_err());
        assert!(find_label_recursive(&out, "Java 8").is_err());
        assert!(launcher.managed_java_install.release.is_none());
        click(&mut launcher, "23.0.2+7")?;
        assert_eq!(launcher.managed_java_install.release, Some(1));
        click(&mut launcher, "Refresh")?;
        assert!(launcher.managed_java_install.release.is_none());
        assert!(launcher.managed_java_install.reload_catalog);
        assert_eq!(launcher.managed_java_install.search, "23.0.2");
        launcher.managed_java_install.catalog = ready();
        let _ = frame(&mut launcher, vec![egui::Event::Key {
            key: egui::Key::Escape, physical_key: None, pressed: true,
            repeat: false, modifiers: egui::Modifiers::NONE,
        }]);
        assert!(!launcher.managed_java_install.open);
        assert_eq!(launcher.preferences.java, "previous");
        Ok(())
    }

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
        assert_eq!(install.major, 25);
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
        assert!(!install.open);
        assert_eq!(install.installed.selected.as_deref(), Some(Path::new("java/java-runtime-delta/bin/java.exe")));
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

        assert!(managed_runtime_dir(&managed_root.join("foo/../outside"), &managed_root).is_none());
        remove_managed_runtime(&exe.canonicalize()?, &managed_root)?;
        assert!(!managed_root.join("java-runtime-delta").exists());
        assert!(managed_root.is_dir());
        Ok(())
    }
}
