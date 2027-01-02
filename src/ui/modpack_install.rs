use crate::ui::localization::tr;
use std::collections::BTreeMap;
use std::fs::File;

use anyhow::Context as _;

use super::atl_install::{AtlInstall, AtlReview, AtlReviewEvent};
use super::flame_install::{FlameManual, FlameReview};
use super::{
    Arc, AtomicBool, Context, Event, Instance, Launcher, Ordering, PathBuf,
    ProgressDialogUiState, Result, Store, TaskProgress, dialog_buttons, egui,
    show_progress_dialog, thread,
};
use crate::archive_input;
use crate::atlauncher::{self, AtlContentSource, AtlDownload, AtlPack, AtlRelease};
use crate::curseforge::{self, FlameResolvedFile, FlameSearchItem, FlameVersion};
use crate::ftb::{self, FtbManifest, FtbPack, FtbRelease};
use crate::ftb_legacy::{self, LegacyFtbPack};
use crate::instances::{
    ArchiveKind, AtlAsset, AtlInstallOptions, FlameInstallOptions, FlameOrigin, FlameUpdateOptions,
    FtbAppPack, InstanceTemplate, MrpackInstallOptions, MrpackOrigin, MrpackUpdateOptions, PreparedFlamePack,
    PreparedMrpack, atlauncher_loader_choices, atlauncher_selected_mods,
    download_atlauncher_asset_for_job, install_icon_from_raw_bytes, install_icon_image,
    sanitize_icon_key,
};
use crate::instances::{FtbDownloads, FtbInstallOptions, ftb_curseforge_references};
use crate::instances::{LegacyFtbInstallOptions, TechnicArchive, TechnicInstallOptions};
use crate::instances::resource_import::{self as resource_files, FileSource, ImportKind, ResourceImport};
use crate::instances::resources::{PwTomlDependency, PwTomlMetadata, ResourceKind};
use crate::modrinth::{self, PackProject, PackVersion};
use crate::system::http::TransferError;
use crate::technic::{
    SolderMod, TechnicClient, TechnicPackDetails, TechnicSource, public_transport,
};

pub(super) struct AtLauncherInstallRequest {
    pub name: String,
    pub group: String,
    pub icon: String,
    pub pack: AtlPack,
    pub release: AtlRelease,
    pub source: AtlContentSource,
    pub suggested_icon: Option<Arc<image::RgbaImage>>,
    pub template: Option<InstanceTemplate>,
    pub target_dir: Option<PathBuf>,
}

pub(super) struct PackInstallSelection {
    pub(super) name: String,
    pub(super) group: String,
    pub(super) icon: String,
    pub(super) cached_icon: Option<Arc<image::RgbaImage>>,
    pub(super) template: Option<InstanceTemplate>,
    pub(super) target_dir: Option<PathBuf>,
}

#[derive(Clone)]
struct InstallTarget {
    target_dir: Option<PathBuf>,
    name: String,
    group: String,
    icon: String,
    icons_dir: Option<PathBuf>,
    template: Option<InstanceTemplate>,
    origin: Option<ManagedOrigin>,
    trusted_source: bool,
    update: Option<UpdateTarget>,
}

#[derive(Clone)]
enum ManagedOrigin {
    Modrinth {
        project_id: String,
        version_id: String,
        version_name: String,
    },
    CurseForge(FlameOrigin),
}

#[derive(Clone)]
struct UpdateTarget {
    instance: Instance,
    keep_saves: bool,
    allow_missing_index: bool,
}

pub(super) enum ModrinthUpdateSource {
    File(PathBuf),
    Url(reqwest::Url),
    Release {
        archive: modrinth::PackArchive,
        id: String,
        name: String,
    },
}

pub(super) struct ModrinthUpdate {
    pub instance: Instance,
    pub project_id: String,
    pub source: ModrinthUpdateSource,
    pub keep_saves: bool,
    pub allow_missing_index: bool,
}

pub(super) enum FlameUpdateSource {
    File(PathBuf),
    Url(reqwest::Url),
    Release {
        project_id: u32,
        file_id: u32,
    },
}

pub(super) struct FlameUpdate {
    pub instance: Instance,
    pub project_id: Option<u32>,
    pub source: FlameUpdateSource,
    pub keep_saves: bool,
}

fn progress_title(_name: &str) -> String {
    "Please wait...".to_owned()
}

fn new_progress_state(
    ctx: &Context,
    title: impl Into<String>,
    status: impl Into<String>,
    show_abort: bool,
    can_abort: bool,
) -> (Arc<TaskProgress>, ProgressDialogUiState, Arc<AtomicBool>) {
    let wake_ctx = ctx.clone();
    let progress = TaskProgress::new(title, Arc::new(move || wake_ctx.request_repaint()));
    let status = status.into();
    if !status.is_empty() {
        progress.set_status(status);
    }
    progress.set_abortable(show_abort, can_abort);
    let cancelled = progress.cancelled_arc();
    let state = ProgressDialogUiState::new(Arc::clone(&progress));
    ctx.request_repaint();
    (progress, state, cancelled)
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InstallStageKindForTest {
    InspectingLocal,
    Downloading,
    ResolvingCurseForge,
    Installing,
}

struct OptionalMod<K> {
    key: K,
    path: String,
    selected: bool,
}

/// Preserve the provider key (a Modrinth path or a CurseForge file ID) independently
/// of how the path is displayed during the two review steps.
pub(super) struct FileReview<K> {
    optional: Vec<OptionalMod<K>>,
    untrusted: Vec<String>,
    choosing: bool,
    warning_shown: Option<std::time::Instant>,
    confirmed: bool,
}

impl<K> FileReview<K> {
    fn new(files: impl Iterator<Item = (K, String)>, untrusted: Vec<String>) -> Self {
        let optional: Vec<_> = files.map(|(key, path)| OptionalMod {
            key,
            path,
            selected: false,
        }).collect();
        Self {
            choosing: !optional.is_empty(),
            optional,
            untrusted,
            warning_shown: None,
            confirmed: false,
        }
    }

    fn selected(self) -> Vec<K> {
        self.optional.into_iter().filter(|file| file.selected).map(|file| file.key).collect()
    }

    fn title(&self) -> &'static str {
        if self.choosing { "Select Optional Mods" } else { "Easy There!" }
    }

    fn show(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        ui.heading(tr(self.title()));
        if self.choosing {
            ui.horizontal_top(|ui| {
                egui::ScrollArea::both().id_salt("optional-mods").max_height(240.0)
                    .max_width((ui.available_width() - 114.0).max(80.0))
                    .show(ui, |ui| {
                        for file in &mut self.optional {
                            ui.checkbox(&mut file.selected, &file.path);
                        }
                    });
                ui.vertical(|ui| {
                    for (label, selected) in [("Select All", true), ("Deselect All", false)] {
                        if ui.button(tr(label)).clicked() {
                            for file in &mut self.optional {
                                file.selected = selected;
                            }
                        }
                    }
                });
            });
            ui.label(tr("Unchecked mods will be disabled."));
            let (ok, cancel) = dialog_buttons(ui, |ui| {
                let cancel = ui.button(tr("Cancel")).clicked();
                (ui.button(tr("OK")).clicked(), cancel)
            });
            if ok && !self.untrusted.is_empty() {
                self.choosing = false;
                ui.ctx().request_repaint();
                return (false, false);
            }
            return (ok, cancel);
        }

        let started = self.warning_shown.get_or_insert_with(std::time::Instant::now);
        let remaining = std::time::Duration::from_secs(3).saturating_sub(started.elapsed());
        if !remaining.is_zero() {
            ui.ctx().request_repaint_after(remaining);
        }
        ui.horizontal_top(|ui| {
            super::message_box::paint_status_icon(ui, super::MessageBoxIcon::Warning, 36.0);
            ui.add(egui::Label::new(tr("The modpack you are installing includes mods which are not hosted on Modrinth or CurseForge:")).wrap());
        });
        egui::ScrollArea::vertical().id_salt("untrusted-mods").max_height(120.0).show(ui, |ui| {
            for path in &self.untrusted {
                if self.optional.iter().any(|f| !f.selected && f.path == *path) {
                    ui.label(format!("{path}.disabled"));
                } else {
                    ui.label(path);
                }
            }
        });
        ui.strong(tr("Malicious mods are often distributed through links sent on platforms such as Discord."));
        ui.label(tr("We strongly recommend only importing modpacks from trusted sources."));
        ui.add_enabled(remaining.is_zero(), egui::Checkbox::new(
            &mut self.confirmed, tr("I trust this modpack and wish to proceed regardless"),
        ));
        dialog_buttons(ui, |ui| {
            let cancel = ui.button(tr("Cancel")).clicked();
            let ok = ui.add_enabled(remaining.is_zero() && self.confirmed, egui::Button::new(tr("OK"))).clicked();
            (ok, cancel)
        })
    }
}

enum InstallStage {
    InspectingLocal,
    ConfirmRemote(reqwest::Url, super::MessageBoxState),
    Downloading,
    ResolvingCurseForge,
    ReviewingAtLauncher(Box<AtlReview>),
    Selecting {
        pack: PreparedMrpack,
        review: FileReview<String>,
    },
    ReviewingCurseForge(FlameReview),
    AcquiringCurseForge(FlameReview, FlameManual),
    AcquiringFtb(Box<FtbInstall>, FlameManual),
    Installing,
}

pub(super) struct PackInstall {
    target: InstallTarget,
    cancelled: Arc<AtomicBool>,
    progress: ProgressDialogUiState,
    stage: InstallStage,
}

impl Drop for PackInstall {
    fn drop(&mut self) {
        self.progress.progress.finish();
    }
}

impl PackInstall {
    pub(super) fn is_progress_stage(&self) -> bool {
        matches!(
            self.stage,
            InstallStage::InspectingLocal
                | InstallStage::Downloading
                | InstallStage::ResolvingCurseForge
                | InstallStage::Installing
        )
    }

    pub(super) fn has_unfinished_progress(&self) -> bool {
        self.is_progress_stage() && !self.progress.progress.is_finished()
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || self.progress.progress.is_cancelled()
    }

    fn reset_progress(
        &mut self,
        ctx: &Context,
        status: impl Into<String>,
        show_abort: bool,
        can_abort: bool,
    ) -> Arc<TaskProgress> {
        self.progress.progress.finish();
        let (progress, state, cancelled) = new_progress_state(
            ctx,
            progress_title(&self.target.name),
            status,
            show_abort,
            can_abort,
        );
        self.cancelled = cancelled;
        self.progress = state;
        progress
    }

    fn enter_interactive(&mut self, stage: InstallStage) {
        self.progress.progress.finish();
        self.stage = stage;
    }

    #[cfg(test)]
    pub(super) fn task_progress(&self) -> Arc<TaskProgress> {
        Arc::clone(&self.progress.progress)
    }

    #[cfg(test)]
    pub(super) fn is_cancelled_for_test(&self) -> bool {
        self.is_cancelled()
    }

    pub(super) fn request_close(&self) -> bool {
        match self.stage {
            InstallStage::ConfirmRemote(..)
            | InstallStage::Selecting { .. }
            | InstallStage::ReviewingCurseForge(_) => {
                self.progress.progress.finish();
                true
            }
            InstallStage::AcquiringCurseForge(..)
            | InstallStage::AcquiringFtb(..)
            | InstallStage::ReviewingAtLauncher(_) => {
                self.cancelled.store(true, Ordering::Relaxed);
                self.progress.progress.finish();
                true
            }
            InstallStage::InspectingLocal => false,
            InstallStage::Downloading
            | InstallStage::ResolvingCurseForge
            | InstallStage::Installing => {
                self.progress.progress.abort();
                false
            }
        }
    }
}

pub(super) enum PreparedArchive {
    AtLauncher(Box<AtlReview>, Option<String>),
    Ftb(Box<FtbInstall>),
    Technic(TechnicInstall),
    Modrinth(PreparedMrpack, Option<String>),
    CurseForge(PreparedFlamePack, Option<String>),
    Imported(Instance),
    Resource(ResourceImport),
}

pub(super) struct FtbInstall {
    pack: FtbPack,
    release: FtbRelease,
    manifest: FtbManifest,
    resolved: Vec<FlameResolvedFile>,
    cached_icon: Option<Arc<image::RgbaImage>>,
}

pub(super) struct TechnicInstall {
    slug: String,
    logo: Option<reqwest::Url>,
    minecraft: String,
    archives: Vec<SolderMod>,
    cached_icon: Option<Arc<image::RgbaImage>>,
}

fn resolve_pack_icon(
    icons_dir: &std::path::Path,
    key: &str,
    cached: Option<&image::RgbaImage>,
    fetch: impl FnOnce() -> Result<image::RgbaImage>,
) -> Option<String> {
    if let Some(rgba) = cached
        && let Ok(installed) = install_icon_image(icons_dir, key, rgba, true)
    {
        return Some(installed);
    }
    fetch()
        .ok()
        .and_then(|rgba| install_icon_image(icons_dir, key, &rgba, true).ok())
}

fn legacy_ftb_icon_key(logo: &str) -> String {
    let stem = std::path::Path::new(logo)
        .file_stem()
        .and_then(|part| part.to_str())
        .unwrap_or(logo);
    let raw = if stem.to_ascii_lowercase().starts_with("ftb") {
        stem.to_owned()
    } else {
        format!("ftb_{stem}")
    };
    sanitize_icon_key(&raw, "ftb_logo")
}

fn open_install_store(root: PathBuf, target: &InstallTarget) -> Result<Store> {
    let mut store = Store::new(root)?.with_instance_template(target.template.clone());
    if let Some(update) = &target.update {
        store = store.for_instance(&update.instance)?;
    } else if let Some(directory) = &target.target_dir {
        store = store.for_location(directory)?;
    }
    Ok(match target.icons_dir.clone() {
        Some(dir) => store.with_icons_dir(dir),
        None => store,
    })
}

impl Launcher {
    fn icons_dir(&self) -> PathBuf {
        self.configured_folder(&self.preferences.icons_folder, "icons")
    }

    pub(super) fn start_legacy_ftb_install(
        &mut self,
        ctx: &Context,
        selection: PackInstallSelection,
        pack: LegacyFtbPack,
        version: String,
    ) {
        let PackInstallSelection { name, group, icon, cached_icon, template, target_dir } = selection;
        let name = if name.is_empty() {
            pack.name.clone()
        } else {
            name
        };
        let target = InstallTarget {
            target_dir,
            name,
            group,
            icon,
            icons_dir: Some(self.icons_dir()),
            template,
            origin: None,
            trusted_source: true,
            update: None,
        };
        let (progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&target.name),
            "Downloading modpack...",
            true,
            true,
        );
        self.modpack_install = Some(PackInstall {
            target: target.clone(),
            cancelled: cancelled.clone(),
            progress: progress_state,
            stage: InstallStage::Downloading,
        });
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let archive = ftb_legacy::download_archive_with_progress(
                    &pack,
                    &version,
                    &cancelled,
                    Some(&progress),
                    |_, _| {},
                )?;
                progress.set_status("Installing modpack...");
                progress.set_details("");
                progress.set_progress(0, None);
                let store = open_install_store(root, &target)?;
                let mut icon = target.icon;
                if icon.is_empty() && (!pack.logo.trim().is_empty() || cached_icon.is_some()) {
                    let key = legacy_ftb_icon_key(&pack.logo);
                    if let Some(installed) = resolve_pack_icon(
                        store.icons_dir(),
                        &key,
                        cached_icon.as_deref(),
                        || {
                            anyhow::ensure!(
                                !pack.logo.trim().is_empty(),
                                "Missing Legacy FTB pack logo"
                            );
                            ftb_legacy::pack_icon(&pack)
                        },
                    ) {
                        icon = installed;
                    }
                }
                store.install_legacy_ftb(
                    &pack,
                    &version,
                    archive,
                    LegacyFtbInstallOptions {
                        name: Some(&target.name),
                        group: &target.group,
                        icon: &icon,
                        cancelled: Some(&cancelled),
                        on_progress: Some(&|done, total| {
                            progress.set_progress(done as u64, Some(total as u64));
                        }),
                    },
                )
            });
            let _ = tx.send(Event::ModpackInstalled(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn start_technic_install(
        &mut self,
        ctx: &Context,
        selection: PackInstallSelection,
        pack: TechnicPackDetails,
        version: String,
    ) {
        let PackInstallSelection { name, group, icon, cached_icon, template, target_dir } = selection;
        let target = InstallTarget {
            target_dir,
            name,
            group,
            icon,
            icons_dir: Some(self.icons_dir()),
            template,
            origin: None,
            trusted_source: false,
            update: None,
        };
        let (_progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&target.name),
            "Downloading modpack...",
            true,
            true,
        );
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: progress_state,
            stage: InstallStage::Downloading,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let mut minecraft = pack.minecraft_version;
                let slug = pack.slug;
                let logo = pack.logo;
                let archives = match pack.source {
                    TechnicSource::Standalone(url) => vec![SolderMod {
                        name: pack.name,
                        version,
                        url,
                        md5: None,
                        size: None,
                    }],
                    TechnicSource::Solder(url) => {
                        let build = TechnicClient::new()?.solder_build(&url, &slug, &version)?;
                        if !build.minecraft_version.is_empty() {
                            minecraft = build.minecraft_version;
                        }
                        build.mods
                    }
                };
                anyhow::ensure!(!cancelled.load(Ordering::Relaxed), "Cancelled");
                Ok(PreparedArchive::Technic(TechnicInstall {
                    slug,
                    logo,
                    minecraft,
                    archives,
                    cached_icon,
                }))
            });
            let _ = tx.send(Event::ModpackPrepared(result));
            ctx.request_repaint();
        });
    }

    fn install_technic(&mut self, ctx: &Context, mut job: PackInstall, install: TechnicInstall) {
        let progress = job.reset_progress(ctx, "Downloading modpack", true, true);
        job.stage = InstallStage::Installing;
        let target = job.target.clone();
        let cancelled = job.cancelled.clone();
        self.modpack_install = Some(job);
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let store = open_install_store(root, &target)?;
                let mut icon = target.icon;
                if icon.is_empty() {
                    let key = sanitize_icon_key(&format!("technic_{}", install.slug), "technic");
                    if let Some(rgba) = install.cached_icon.as_deref()
                        && let Ok(installed) =
                            install_icon_image(store.icons_dir(), &key, rgba, true)
                    {
                        icon = installed;
                    } else if let Some(logo_url) = &install.logo
                        && let Ok(bytes) = TechnicClient::new().and_then(|c| c.image(logo_url))
                        && let Ok(installed) =
                            install_icon_from_raw_bytes(store.icons_dir(), &key, &bytes, true)
                    {
                        icon = installed;
                    }
                }
                store.install_technic_mods_with_progress(
                    &install.archives,
                    public_transport,
                    TechnicInstallOptions {
                        name: &target.name,
                        group: &target.group,
                        icon: &icon,
                        minecraft: Some(&install.minecraft),
                        cancelled: Some(&cancelled),
                        on_progress: None,
                    },
                    Some(&progress),
                )
            });
            let _ = tx.send(Event::ModpackInstalled(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn start_ftb_install(
        &mut self,
        ctx: &Context,
        selection: PackInstallSelection,
        pack: FtbPack,
        release: FtbRelease,
    ) {
        let PackInstallSelection { name, group, icon, cached_icon, template, target_dir } = selection;
        let target = InstallTarget {
            target_dir,
            name,
            group,
            icon,
            icons_dir: Some(self.icons_dir()),
            template,
            origin: None,
            trusted_source: true,
            update: None,
        };
        let (_progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&target.name),
            "Downloading modpack...",
            true,
            true,
        );
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: progress_state,
            stage: InstallStage::Downloading,
        });
        let client = self.curseforge_client();
        let fallback = self.preferences.fallback_mr_blocked_mods;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let manifest = ftb::fetch_manifest(pack.id, release.id)?;
                anyhow::ensure!(!cancelled.load(Ordering::Relaxed), "Cancelled");
                let references = ftb_curseforge_references(&manifest)?;
                let mut resolved = if references.is_empty() {
                    Vec::new()
                } else {
                    client?
                        .resolve_pack_files(&references)
                        .context("Resolve CurseForge files for FTB")?
                };
                curseforge::resolve_modrinth_fallback(&mut resolved, fallback, &cancelled);
                Ok(PreparedArchive::Ftb(Box::new(FtbInstall {
                    pack,
                    release,
                    manifest,
                    resolved,
                    cached_icon,
                })))
            });
            let _ = tx.send(Event::ModpackPrepared(result));
            ctx.request_repaint();
        });
    }

    fn install_ftb(
        &mut self,
        ctx: &Context,
        mut job: PackInstall,
        install: Box<FtbInstall>,
        manual: BTreeMap<u32, PathBuf>,
    ) {
        let progress = job.reset_progress(ctx, "Downloading mods...", true, true);
        job.stage = InstallStage::Installing;
        let target = job.target.clone();
        let cancelled = job.cancelled.clone();
        self.modpack_install = Some(job);
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let skipped = install
                    .resolved
                    .iter()
                    .filter(|file| {
                        file.download_url.is_none() && !manual.contains_key(&file.file_id)
                    })
                    .map(|file| file.file_id)
                    .collect::<Vec<_>>();
                let store = open_install_store(root, &target)?;
                let mut icon = target.icon;
                if icon.is_empty() {
                    let key = sanitize_icon_key(
                        &format!("ftb_{}", install.pack.name),
                        &format!("ftb_{}", install.pack.id),
                    );
                    if let Some(installed) = resolve_pack_icon(
                        store.icons_dir(),
                        &key,
                        install.cached_icon.as_deref(),
                        || ftb::pack_icon(&install.pack),
                    ) {
                        icon = installed;
                    }
                }
                let downloader = FtbDownloads::new()?;
                store.install_ftb_pack_with_progress(
                    &install.pack,
                    &install.release,
                    &install.manifest,
                    &install.resolved,
                    FtbInstallOptions {
                        name: Some(&target.name),
                        group: &target.group,
                        icon: &icon,
                        manual_files: &manual,
                        skipped_blocked: &skipped,
                        cancelled: Some(&cancelled),
                        on_progress: None,
                    },
                    Some(&progress),
                    |asset, stage_dir, expected_size, expected_sha1, step, worker_cancel| {
                        downloader.download_for_job(
                            asset,
                            stage_dir,
                            expected_size,
                            expected_sha1,
                            worker_cancel,
                            Some(step),
                        )
                    },
                )
            });
            let _ = tx.send(Event::ModpackInstalled(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn start_atlauncher_install(
        &mut self,
        ctx: &Context,
        request: AtLauncherInstallRequest,
    ) {
        let icons_dir = self.icons_dir();
        let resolve_icon = request.icon.is_empty();
        let target = InstallTarget {
            target_dir: request.target_dir,
            name: request.name,
            group: request.group,
            icon: request.icon,
            icons_dir: Some(icons_dir.clone()),
            template: request.template,
            origin: None,
            trusted_source: true,
            update: None,
        };
        let (_progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&target.name),
            "Downloading modpack...",
            true,
            true,
        );
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: progress_state,
            stage: InstallStage::Downloading,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        let AtLauncherInstallRequest {
            pack,
            release,
            source,
            suggested_icon,
            ..
        } = request;
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let resolved_icon = if resolve_icon
                    && let Some(rgba) = suggested_icon.as_deref()
                {
                    let key =
                        sanitize_icon_key(&format!("atl_{}", pack.safe_name()), "atlauncher");
                    install_icon_image(&icons_dir, &key, rgba, true).ok()
                } else {
                    None
                };
                let manifest = atlauncher::fetch_manifest(&pack, &release)?;
                let loaders = atlauncher_loader_choices(&manifest, Some(&cancelled))?;
                Ok(PreparedArchive::AtLauncher(
                    Box::new(AtlReview::new(
                        pack, release, manifest, source, loaders,
                    )),
                    resolved_icon,
                ))
            });
            let _ = tx.send(Event::ModpackPrepared(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn receive_atlauncher_review(&mut self, event: AtlReviewEvent) {
        if let Some(job) = &mut self.modpack_install
            && let InstallStage::ReviewingAtLauncher(review) = &mut job.stage
        {
            review.receive(event);
        }
    }

    fn install_atlauncher(&mut self, ctx: &Context, mut job: PackInstall, install: AtlInstall) {
        let progress = job.reset_progress(ctx, "Installing modpack...", true, true);
        job.stage = InstallStage::Installing;
        let target = job.target.clone();
        let cancelled = job.cancelled.clone();
        self.modpack_install = Some(job);
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let skipped =
                    atlauncher_selected_mods(&install.manifest, &install.enabled_optional)?
                        .into_iter()
                        .filter(|item| {
                            item.download == AtlDownload::Browser
                                && !install.manual_files.contains_key(&item.name)
                        })
                        .map(|item| item.name.clone())
                        .collect::<Vec<_>>();
                let store = open_install_store(root, &target)?;
                let mut icon = target.icon;
                if icon.is_empty()
                    && let Ok(rgba) = crate::atlauncher::pack_icon(&install.pack)
                {
                    let key = sanitize_icon_key(
                        &format!("atl_{}", install.pack.safe_name()),
                        "atlauncher",
                    );
                    if let Ok(installed) = install_icon_image(store.icons_dir(), &key, &rgba, true)
                    {
                        icon = installed;
                    }
                }
                let resolve_display_url = |asset: AtlAsset<'_>| -> Option<reqwest::Url> {
                    match asset {
                        AtlAsset::ConfigArchive => install
                            .source
                            .config_archive_url(&install.pack, &install.release)
                            .ok(),
                        AtlAsset::ServerFile(path) => install
                            .source
                            .file_url(path)
                            .ok()
                            .or_else(|| install.source.base_url().join(path).ok()),
                        AtlAsset::DirectFile(raw) => install
                            .source
                            .direct_url(raw)
                            .ok()
                            .or_else(|| reqwest::Url::parse(raw).ok()),
                    }
                };
                store.install_atlauncher_pack_with_progress(
                    &install.pack,
                    &install.release,
                    &install.manifest,
                    AtlInstallOptions {
                        name: Some(&target.name),
                        group: &target.group,
                        icon: &icon,
                        enabled_optional: &install.enabled_optional,
                        loader_version: install.loader_version.as_deref(),
                        manual_files: &install.manual_files,
                        skipped_browser: &skipped,
                        cancelled: Some(&cancelled),
                        on_progress: None,
                    },
                    Some(&progress),
                    resolve_display_url,
                    |asset, stage_dir, expected_size, expected_hash, step, worker_cancel| {
                        let fallback_url = resolve_display_url(asset);
                        let url = match asset {
                            AtlAsset::ConfigArchive => install
                                .source
                                .config_archive_url(&install.pack, &install.release),
                            AtlAsset::ServerFile(path) => install.source.file_url(path),
                            AtlAsset::DirectFile(url) => install.source.direct_url(url),
                        }
                        .map_err(|err| TransferError::from_anyhow(fallback_url.as_ref(), err))?;
                        download_atlauncher_asset_for_job(
                            url,
                            &install.source,
                            stage_dir,
                            expected_size,
                            expected_hash,
                            worker_cancel,
                            Some(step),
                        )
                    },
                )
            });
            let _ = tx.send(Event::ModpackInstalled(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn start_ftb_app_import(
        &mut self,
        ctx: &Context,
        pack: FtbAppPack,
        name: String,
        group: String,
        icon: Option<String>,
        template: Option<InstanceTemplate>,
        target_dir: Option<PathBuf>,
    ) {
        let icons_dir = self.icons_dir();
        let (_progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&name),
            "Importing instance...",
            false,
            false,
        );
        let target = InstallTarget {
            target_dir,
            name: name.clone(),
            group: group.clone(),
            icon: String::new(),
            icons_dir: Some(icons_dir),
            template,
            origin: None,
            trusted_source: true,
            update: None,
        };
        self.modpack_install = Some(PackInstall {
            target: target.clone(),
            cancelled,
            progress: progress_state,
            stage: InstallStage::InspectingLocal,
        });
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                open_install_store(root, &target)
                    .and_then(|store| store.import_ftb_app(&pack, &name, &group, icon.as_deref()))
                    .map(PreparedArchive::Imported)
            });
            let _ = tx.send(Event::ModpackPrepared(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn start_local_import(
        &mut self,
        ctx: &Context,
        archive: PathBuf,
        name: String,
        group: String,
        icon: String,
        template: Option<InstanceTemplate>,
        target_dir: Option<PathBuf>,
    ) {
        log::info!(target: "launcher::jobs", "Preparing a local instance archive");
        let target = InstallTarget {
            target_dir,
            name,
            group,
            icon,
            icons_dir: Some(self.icons_dir()),
            template,
            origin: None,
            trusted_source: false,
            update: None,
        };
        let (_progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&target.name),
            "Importing instance...",
            false,
            false,
        );
        self.modpack_install = Some(PackInstall {
            target: target.clone(),
            cancelled,
            progress: progress_state,
            stage: InstallStage::InspectingLocal,
        });
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                if let Some(resource) = super::resource_import::local_resource(&archive)? {
                    return Ok(PreparedArchive::Resource(resource));
                }
                prepare_archive(&archive, root, &target, None)
            });
            let _ = tx.send(Event::ModpackPrepared(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn start_modrinth_install(
        &mut self,
        ctx: &Context,
        selection: PackInstallSelection,
        project: &PackProject,
        version: &PackVersion,
    ) {
        let PackInstallSelection { name, group, icon, cached_icon, template, target_dir } = selection;
        let (progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&name),
            "Downloading modpack...",
            true,
            true,
        );
        let icons_dir = self.icons_dir();
        let resolve_icon = icon.is_empty();
        let slug_or_id = project
            .slug
            .as_deref()
            .filter(|slug| !slug.is_empty())
            .unwrap_or(&project.id);
        let icon_key = sanitize_icon_key(&format!("modrinth_{slug_or_id}"), "modrinth");
        let icon_url = project
            .icon_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_owned);
        let target = InstallTarget {
            target_dir,
            name,
            group,
            icon,
            icons_dir: Some(icons_dir.clone()),
            template,
            origin: Some(ManagedOrigin::Modrinth {
                project_id: project.id.clone(),
                version_id: version.id.clone(),
                version_name: version.name.clone(),
            }),
            trusted_source: true,
            update: None,
        };
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: progress_state,
            stage: InstallStage::Downloading,
        });
        let archive = version.archive.clone();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let pack = modrinth::download_pack_archive_with_progress(
                    &archive,
                    &cancelled,
                    Some(&progress),
                    |_, _| {},
                )
                .with_context(|| format!("Download Modrinth archive {}", archive.filename))
                .and_then(Store::prepare_mrpack_file)?;
                let suggested_icon = if resolve_icon && !cancelled.load(Ordering::Relaxed) {
                    resolve_pack_icon(&icons_dir, &icon_key, cached_icon.as_deref(), || {
                        let url = icon_url.as_deref().context("Missing Modrinth icon URL")?;
                        modrinth::pack_icon(url)
                    })
                } else {
                    None
                };
                Ok(PreparedArchive::Modrinth(pack, suggested_icon))
            });
            let _ = tx.send(Event::ModpackPrepared(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn start_curseforge_install(
        &mut self,
        ctx: &Context,
        selection: PackInstallSelection,
        project: &FlameSearchItem,
        version: &FlameVersion,
    ) {
        let PackInstallSelection { name, group, icon, cached_icon, template, target_dir } = selection;
        let icons_dir = self.icons_dir();
        let resolve_icon = icon.is_empty();
        let slug_or_id = if project.slug.is_empty() {
            project.id.to_string()
        } else {
            project.slug.clone()
        };
        let icon_key = sanitize_icon_key(&format!("curseforge_{slug_or_id}"), "curseforge");
        let icon_url = project
            .logo
            .as_ref()
            .and_then(|logo| logo.download_url())
            .map(str::to_owned);
        let target = InstallTarget {
            target_dir,
            name,
            group,
            icon,
            icons_dir: Some(icons_dir.clone()),
            template,
            origin: Some(ManagedOrigin::CurseForge(FlameOrigin {
                project_id: project.id,
                version_id: version.id,
            })),
            trusted_source: true,
            update: None,
        };
        let (progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&target.name),
            "Downloading modpack...",
            true,
            true,
        );
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: progress_state,
            stage: InstallStage::Downloading,
        });
        let archive = version.archive.clone();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let pack = curseforge::download_file_with_progress(
                    &archive,
                    &cancelled,
                    Some(&progress),
                    |_, _| {},
                )
                .and_then(Store::prepare_flame_pack_file)?;
                let suggested_icon = if resolve_icon && !cancelled.load(Ordering::Relaxed) {
                    resolve_pack_icon(&icons_dir, &icon_key, cached_icon.as_deref(), || {
                        let url = icon_url.as_deref().context("Missing CurseForge logo URL")?;
                        curseforge::pack_icon(url)
                    })
                } else {
                    None
                };
                Ok(PreparedArchive::CurseForge(pack, suggested_icon))
            });
            let _ = tx.send(Event::ModpackPrepared(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn finish_archive_preparation(
        &mut self,
        ctx: &Context,
        result: Result<PreparedArchive>,
    ) {
        let Some(mut job) = self.modpack_install.take() else {
            return;
        };
        if job.is_cancelled() && !matches!(&result, Ok(PreparedArchive::Imported(_))) {
            job.progress.progress.finish();
            self.flash = "Modpack installation cancelled.".into();
            return;
        }
        match result {
            Ok(PreparedArchive::Resource(resource)) => {
                job.progress.progress.finish();
                self.open_resource_import(resource);
            }
            Ok(PreparedArchive::AtLauncher(review, suggested_icon)) => {
                if job.target.icon.is_empty()
                    && let Some(icon) = suggested_icon
                {
                    job.target.icon = icon;
                }
                job.enter_interactive(InstallStage::ReviewingAtLauncher(review));
                self.modpack_install = Some(job);
            }
            Ok(PreparedArchive::Ftb(install)) => {
                if install
                    .resolved
                    .iter()
                    .any(|file| file.download_url.is_none())
                {
                    let manual = self.manual_acquisition(&install.resolved);
                    job.enter_interactive(InstallStage::AcquiringFtb(install, manual));
                    self.modpack_install = Some(job);
                } else {
                    self.install_ftb(ctx, job, install, BTreeMap::new());
                }
            }
            Ok(PreparedArchive::Technic(install)) => {
                self.install_technic(ctx, job, install);
            }
            Ok(PreparedArchive::Imported(instance)) => {
                job.progress.progress.finish();
                self.reload();
                self.select(instance.id);
                self.flash = format!("Imported {}.", instance.name);
                self.show_instance_template_warning(job.target.template.as_ref());
            }
            Ok(PreparedArchive::Modrinth(pack, suggested_icon)) => {
                let needs_approval =
                    !job.target.trusted_source && !pack.untrusted_files().is_empty();
                if job.target.name.is_empty() {
                    job.target.name = pack.name().into();
                }
                if job.target.icon.is_empty()
                    && let Some(icon) = suggested_icon
                {
                    job.target.icon = icon;
                }
                if !needs_approval
                    && (job.target.update.is_some() || pack.optional_files().is_empty())
                {
                    self.install_modrinth(ctx, job, pack, Vec::new(), false);
                    return;
                }
                let optional = pack.optional_files().iter()
                    .filter(|_| job.target.update.is_none())
                    .map(|path| (path.clone(), path.clone()));
                let untrusted = if needs_approval { pack.untrusted_files().to_vec() } else { Vec::new() };
                let review = FileReview::new(optional, untrusted);
                job.enter_interactive(InstallStage::Selecting { pack, review });
                self.modpack_install = Some(job);
            }
            Ok(PreparedArchive::CurseForge(pack, suggested_icon)) => {
                if job.target.icon.is_empty()
                    && let Some(icon) = suggested_icon
                {
                    job.target.icon = icon;
                }
                self.resolve_curseforge(ctx, job, pack);
            }
            Err(error) => {
                job.progress.progress.finish();
                self.flash = "Instance import failed.".into();
                self.show_error(error);
            }
        }
    }

    fn install_modrinth(
        &mut self,
        ctx: &Context,
        mut job: PackInstall,
        pack: PreparedMrpack,
        enabled_optional: Vec<String>,
        approved: bool,
    ) {
        let initial_status = if job.target.update.is_some() {
            "Preparing Modrinth pack update..."
        } else {
            "Installing Modrinth pack..."
        };
        let progress = job.reset_progress(ctx, initial_status, true, true);
        job.stage = InstallStage::Installing;
        let target = job.target.clone();
        let cancelled = job.cancelled.clone();
        self.modpack_install = Some(job);
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                open_install_store(root, &target).and_then(|store| {
                    let managed = match &target.origin {
                        Some(ManagedOrigin::Modrinth {
                            project_id,
                            version_id,
                            version_name,
                        }) => Some(MrpackOrigin {
                            project_id,
                            version_id,
                            version_name,
                        }),
                        _ => None,
                    };
                    let allow_untrusted = approved || target.trusted_source;
                    if let Some(update) = &target.update {
                        return store.update_mrpack_with_progress(
                            &update.instance,
                            pack,
                            MrpackUpdateOptions {
                                name: None,
                                managed,
                                enabled_optional: &enabled_optional,
                                allow_untrusted,
                                keep_saves: update.keep_saves,
                                allow_missing_index: update.allow_missing_index,
                                cancelled: Some(&cancelled),
                                on_progress: None,
                            },
                            Some(&progress),
                        );
                    }
                    store.install_mrpack_with_progress(
                        pack,
                        MrpackInstallOptions {
                            name: Some(&target.name),
                            group: &target.group,
                            icon: &target.icon,
                            managed,
                            enabled_optional: &enabled_optional,
                            allow_untrusted,
                            cancelled: Some(&cancelled),
                            on_progress: None,
                        },
                        Some(&progress),
                    )
                })
            });
            let _ = tx.send(Event::ModpackInstalled(result));
            ctx.request_repaint();
        });
    }

    fn resolve_curseforge(&mut self, ctx: &Context, mut job: PackInstall, pack: PreparedFlamePack) {
        if job.target.name.is_empty() {
            job.target.name = pack.manifest.name.clone();
        }
        let _progress = job.reset_progress(ctx, "Resolving CurseForge files...", true, true);
        job.stage = InstallStage::ResolvingCurseForge;
        let cancelled = job.cancelled.clone();
        self.modpack_install = Some(job);
        if pack.manifest.files.is_empty() {
            self.finish_curseforge_resolution(ctx, Ok((pack, Vec::new())));
            return;
        }
        let client = self.curseforge_client();
        let fallback = self.preferences.fallback_mr_blocked_mods;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let files = pack.manifest.files.values().cloned().collect::<Vec<_>>();
                let mut resolved = client?.resolve_pack_files(&files)?;
                curseforge::resolve_modrinth_fallback(&mut resolved, fallback, &cancelled);
                anyhow::ensure!(!cancelled.load(Ordering::Relaxed), "Cancelled");
                Ok((pack, resolved))
            });
            let _ = tx.send(Event::FlameResolved(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn finish_curseforge_resolution(
        &mut self,
        ctx: &Context,
        result: Result<(PreparedFlamePack, Vec<FlameResolvedFile>)>,
    ) {
        let Some(mut job) = self.modpack_install.take() else {
            return;
        };
        if job.is_cancelled() {
            job.progress.progress.finish();
            self.flash = "Modpack installation cancelled.".into();
            return;
        }
        match result {
            Ok((pack, files)) => {
                let untrusted = if !job.target.trusted_source {
                    pack.untrusted_files()
                } else {
                    Vec::new()
                };
                let optional = files.iter().filter(|file| {
                    pack.manifest.files.get(&file.file_id).is_some_and(|entry| !entry.required)
                }).map(|file| (file.file_id, format!("{}/{}", file.target_folder, file.file_name)));
                let choices = FileReview::new(optional, untrusted);
                let needs_review = choices.choosing || !choices.untrusted.is_empty();
                let review = FlameReview { pack, files, choices };
                if needs_review {
                    job.enter_interactive(InstallStage::ReviewingCurseForge(review));
                    self.modpack_install = Some(job);
                } else {
                    self.continue_curseforge(ctx, job, review);
                }
            }
            Err(error) => {
                job.progress.progress.finish();
                self.flash = "Modpack installation failed.".into();
                self.show_error(error.context("Unable to resolve CurseForge file IDs"));
            }
        }
    }

    pub(super) fn receive_curseforge_matches(&mut self, id: u64, found: BTreeMap<u32, PathBuf>) {
        if let Some(job) = &mut self.modpack_install
            && let InstallStage::AcquiringCurseForge(_, manual)
            | InstallStage::AcquiringFtb(_, manual) = &mut job.stage
        {
            manual.receive(id, found);
        }
    }

    fn manual_acquisition(&self, files: &[FlameResolvedFile]) -> FlameManual {
        let mods = self.configured_folder(&self.preferences.mods_folder, "mods");
        let downloads = self.configured_folder(&self.preferences.downloads_folder, "downloads");
        let mut manual = FlameManual::new(files, mods, downloads);
        if self.preferences.downloads_dir_watch_recursive {
            manual.watch_downloads_recursively();
        }
        manual
    }

    fn continue_curseforge(&mut self, ctx: &Context, mut job: PackInstall, review: FlameReview) {
        if review.has_blocked_files() {
            let manual = self.manual_acquisition(&review.files);
            job.enter_interactive(InstallStage::AcquiringCurseForge(review, manual));
            self.modpack_install = Some(job);
        } else {
            self.install_curseforge(ctx, job, review, BTreeMap::new());
        }
    }

    fn install_curseforge(
        &mut self,
        ctx: &Context,
        mut job: PackInstall,
        review: FlameReview,
        manual: BTreeMap<u32, PathBuf>,
    ) {
        let skipped = review
            .files
            .iter()
            .filter(|file| file.download_url.is_none() && !manual.contains_key(&file.file_id))
            .map(|file| file.file_id)
            .collect::<Vec<_>>();
        let progress = job.reset_progress(ctx, "Downloading mods...", true, true);
        job.stage = InstallStage::Installing;
        let target = job.target.clone();
        let cancelled = job.cancelled.clone();
        self.modpack_install = Some(job);
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let enabled_optional = review.choices.selected();
                open_install_store(root, &target).and_then(|store| {
                    let managed = match target.origin {
                        Some(ManagedOrigin::CurseForge(origin)) => Some(origin),
                        _ => None,
                    };
                    if let Some(update) = &target.update {
                        return store.update_flame_pack_with_progress(
                            &update.instance,
                            review.pack,
                            &review.files,
                            FlameUpdateOptions {
                                managed,
                                enabled_optional: &enabled_optional,
                                manual_files: &manual,
                                skipped_blocked: &skipped,
                                allow_untrusted: true,
                                keep_saves: update.keep_saves,
                                cancelled: Some(&cancelled),
                                on_progress: None,
                            },
                            Some(&progress),
                            |file, stage_dir, step, worker_cancel| {
                                curseforge::download_file_for_job(
                                    file,
                                    stage_dir,
                                    worker_cancel,
                                    Some(step),
                                )
                            },
                        );
                    }
                    store.install_flame_pack_with_progress(
                        review.pack,
                        &review.files,
                        FlameInstallOptions {
                            name: Some(&target.name),
                            group: &target.group,
                            icon: &target.icon,
                            managed,
                            enabled_optional: &enabled_optional,
                            manual_files: &manual,
                            skipped_blocked: &skipped,
                            allow_untrusted: true,
                            cancelled: Some(&cancelled),
                            on_progress: None,
                        },
                        Some(&progress),
                        |file, stage_dir, step, worker_cancel| {
                            curseforge::download_file_for_job(
                                file,
                                stage_dir,
                                worker_cancel,
                                Some(step),
                            )
                        },
                    )
                })
            });
            let _ = tx.send(Event::ModpackInstalled(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn finish_modpack_install(&mut self, ctx: &Context, result: Result<Instance>) {
        let Some(job) = self.modpack_install.take() else {
            return;
        };
        job.progress.progress.finish();
        match result {
            Ok(instance) => {
                self.reload();
                self.select(instance.id.clone());
                if job.target.update.is_some() {
                    self.managed_pack = super::ManagedPackEditor::open(&instance).ok().flatten();
                    self.flash = format!("Updated {}.", instance.name);
                    let version_name = self
                        .managed_pack
                        .as_ref()
                        .map(|editor| editor.pack_version_name())
                        .unwrap_or_default();
                    let body = if version_name.is_empty() {
                        "The instance updated successfully.".to_owned()
                    } else {
                        format!("The instance updated to pack version {version_name} successfully.")
                    };
                    if matches!(&self.dialog, Some(super::Dialog::Edit(edited, ..)) if edited.id == instance.id) {
                        if self.rendering_editor.is_some() {
                            self.editor_page_state.version_page.invalidate();
                            self.editor_page_state.resource_page.reset_view();
                        } else {
                            self.dialog = None;
                            self.clear_editor_state();
                        }
                    }
                    self.show_error_box(
                        "Update Successful",
                        super::MessageBoxIcon::Information,
                        body,
                    );
                } else {
                    self.flash = format!("Added {}.", instance.name);
                    self.download_created_instance(ctx, &instance);
                    self.show_instance_template_warning(job.target.template.as_ref());
                }
            }
            Err(_) if job.is_cancelled() => {
                self.flash = "Modpack installation cancelled.".into();
            }
            Err(error) => {
                self.flash = "Modpack installation failed.".into();
                if let Some(update) = &job.target.update {
                    self.show_error_box(
                        "Update Failed",
                        super::MessageBoxIcon::Critical,
                        format!("The instance {} could not be updated.\n\n{error:#}", update.instance.name),
                    );
                } else {
                    self.show_error(error);
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn seed_modpack_progress_for_test(
        &mut self,
        ctx: &Context,
        name: &str,
        kind: InstallStageKindForTest,
    ) {
        let (status, show_abort, can_abort, stage) = match kind {
            InstallStageKindForTest::InspectingLocal => {
                ("Importing instance...", false, false, InstallStage::InspectingLocal)
            }
            InstallStageKindForTest::Downloading => {
                ("Downloading modpack...", true, true, InstallStage::Downloading)
            }
            InstallStageKindForTest::ResolvingCurseForge => (
                "Resolving CurseForge files...",
                true,
                true,
                InstallStage::ResolvingCurseForge,
            ),
            InstallStageKindForTest::Installing => {
                ("Installing modpack...", true, true, InstallStage::Installing)
            }
        };
        let (_progress, progress_state, cancelled) =
            new_progress_state(ctx, progress_title(name), status, show_abort, can_abort);
        self.modpack_install = Some(PackInstall {
            target: InstallTarget {
                target_dir: None,
                name: name.to_owned(),
                group: String::new(),
                icon: String::new(),
                icons_dir: None,
                template: None,
                origin: None,
                trusted_source: true,
                update: None,
            },
            cancelled,
            progress: progress_state,
            stage,
        });
    }

    #[cfg(test)]
    pub(super) fn show_modpack_install(&mut self, ctx: &Context) {
        let _ = self.show_modpack_install_layered(
            ctx,
            self.active_progress.is_none(),
            self.active_progress.is_some(),
        );
    }

    pub(super) fn show_modpack_install_layered(
        &mut self,
        ctx: &Context,
        allow_error_host: bool,
        background_disabled: bool,
    ) -> bool {
        let Some(mut job) = self.modpack_install.take() else {
            return false;
        };
        let detach = self.prefer_detached_dialogs();
        let app_icon = self.artwork.app_window_icon();

        if job.is_progress_stage() {
            let mut error_shown = false;
            show_progress_dialog(
                ctx,
                &mut job.progress,
                detach,
                allow_error_host && !background_disabled,
                app_icon,
                |vp_ctx| {
                    if self.error.is_some() {
                        self.show_error_dialog(vp_ctx);
                        error_shown = true;
                    }
                },
            );
            self.modpack_install = Some(job);
            return error_shown;
        }

        let disabled = background_disabled || self.active_progress.is_some() || self.error.is_some();
        if let InstallStage::ConfirmRemote(url, msg_state) = &mut job.stage {
            let spec = super::MessageBoxSpec::question(
                "confirm_remote_import",
                &job.target.name,
                format!(
                    "Download and import a modpack from {}?",
                    url.host_str().unwrap_or_default()
                ),
            )
            .with_buttons([
                super::MessageButton::custom(
                    "download",
                    "Download",
                    super::MessageButtonRole::Accept,
                ),
                super::MessageButton::cancel(),
            ])
            .with_default("download");
            let mut result = super::MessageBoxResult::Pending;
            let mut error_shown = false;
            if detach {
                let vp_id = egui::ViewportId::from_hash_of(spec.id);
                let title = super::message_viewport_title(&spec.title);
                let size = super::detached_message_box_size(ctx, &spec, msg_state);
                let mut builder = egui::ViewportBuilder::default()
                    .with_title(&title)
                    .with_inner_size([size.x, size.y])
                    .with_resizable(false);
                if let Some(icon) = app_icon {
                    builder = builder.with_icon(icon);
                }
                ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, _class| {
                    let close_requested = vp_ctx.input(|i| i.viewport().close_requested());
                    if close_requested
                        && self.should_close_detached_dialog(
                            vp_ctx,
                            allow_error_host,
                            background_disabled,
                        )
                    {
                        result = super::escape_result_for_spec(&spec);
                        vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        return;
                    }
                    let style = vp_ctx.style();
                    let fill = style.visuals.window_fill;
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::central_panel(&style)
                                .fill(fill)
                                .inner_margin(egui::Margin::symmetric(16, 14)),
                        )
                        .show(vp_ctx, |ui| {
                            if disabled {
                                ui.disable();
                            }
                            result = super::show_message_box_contents(ui, &spec, msg_state);
                        });
                    if result != super::MessageBoxResult::Pending {
                        vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    } else if allow_error_host && self.error.is_some() {
                        error_shown = true;
                        self.show_error_dialog(vp_ctx);
                    }
                });
            } else {
                result = super::show_embedded_message_modal_with_enabled(
                    ctx,
                    &mut self.artwork,
                    &self.store.root,
                    &spec,
                    msg_state,
                    !disabled,
                );
            }
            match result {
                super::MessageBoxResult::Pending => {
                    self.modpack_install = Some(job);
                }
                super::MessageBoxResult::Triggered("download") => {
                    if let InstallStage::ConfirmRemote(url, _) =
                        std::mem::replace(&mut job.stage, InstallStage::Installing)
                    {
                        self.download_remote_import(ctx, job, url);
                    }
                }
                super::MessageBoxResult::Triggered(_) | super::MessageBoxResult::Closed => {
                    job.progress.progress.finish();
                    self.flash = "Modpack installation cancelled.".into();
                }
            }
            return error_shown;
        }

        let downloads_dir = self.configured_folder(&self.preferences.downloads_folder, "downloads");
        let mods_dir = self.configured_folder(&self.preferences.mods_folder, "mods");
        let mut confirm = false;
        let mut cancel = false;
        let mut error_shown = false;

        if detach {
            let vp_id = egui::ViewportId::from_hash_of("modpack-install-dialog");
            let raw_title = match &job.stage {
                InstallStage::Selecting { review, .. } => review.title(),
                InstallStage::ReviewingCurseForge(review) => review.choices.title(),
                _ if job.target.name.trim().is_empty() => "Install Modpack",
                _ => job.target.name.as_str(),
            };
            let title = super::message_viewport_title(raw_title);
            let blocked = matches!(job.stage, InstallStage::AcquiringCurseForge(..) | InstallStage::AcquiringFtb(..));
            let mut builder = egui::ViewportBuilder::default()
                .with_title(&title)
                .with_inner_size(if blocked { [800.0, 500.0] } else { [520.0, 420.0] })
                .with_min_inner_size(if blocked { [700.0, 350.0] } else { [380.0, 260.0] })
                .with_resizable(true);
            if let Some(icon) = app_icon {
                builder = builder.with_icon(icon);
            }
            ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, _class| {
                let close_requested = vp_ctx.input(|i| i.viewport().close_requested());
                if close_requested
                    && self.should_close_detached_dialog(
                        vp_ctx,
                        allow_error_host,
                        background_disabled,
                    )
                {
                    cancel = true;
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                if !close_requested
                    && !disabled
                    && !vp_ctx.memory(|m| m.any_popup_open() || m.top_modal_layer().is_some())
                    && vp_ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    cancel = true;
                }
                let style = vp_ctx.style();
                let fill = style.visuals.window_fill;
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::central_panel(&style)
                            .fill(fill)
                            .inner_margin(egui::Margin {
                                left: 16,
                                right: 16,
                                top: 12,
                                bottom: 14,
                            }),
                    )
                    .show(vp_ctx, |ui| {
                        if disabled {
                            ui.disable();
                        }
                        let (c, k) = show_interactive_modpack_contents(
                            ui,
                            &job.target.name,
                            &mut job.stage,
                            &self.tx,
                            &job.cancelled,
                            &downloads_dir,
                            &mods_dir,
                        );
                        if !disabled {
                            confirm |= c;
                            cancel |= k;
                        }
                    });
                if cancel {
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else if !confirm && allow_error_host && self.error.is_some() {
                    error_shown = true;
                    self.show_error_dialog(vp_ctx);
                }
            });
        } else {
            let modal_id = egui::Id::new("modpack_install");
            let modal = super::widgets::show_modal_with_enabled(
                ctx,
                modal_id,
                egui::Modal::default_area(modal_id).interactable(!disabled),
                None,
                None,
                !disabled,
                |ui| {
                    if disabled {
                        ui.disable();
                    }
                    let blocked = matches!(job.stage, InstallStage::AcquiringCurseForge(..) | InstallStage::AcquiringFtb(..));
                    ui.set_width((ctx.screen_rect().width() - 56.0).clamp(150.0, if blocked { 768.0 } else { 440.0 }));
                    show_interactive_modpack_contents(
                        ui,
                        &job.target.name,
                        &mut job.stage,
                        &self.tx,
                        &job.cancelled,
                        &downloads_dir,
                        &mods_dir,
                    )
                },
            );
            confirm = modal.inner.0;
            cancel = !disabled && (modal.inner.1 || super::dialog_escape(ctx, &modal));
        }

        if !disabled && cancel {
            if job.request_close() {
                self.flash = "Modpack installation cancelled.".into();
                return error_shown;
            }
        } else if !disabled && confirm {
            match std::mem::replace(&mut job.stage, InstallStage::Installing) {
                InstallStage::Selecting { pack, review } => {
                    let approved = review.confirmed;
                    self.install_modrinth(ctx, job, pack, review.selected(), approved);
                    return error_shown;
                }
                InstallStage::ReviewingCurseForge(review) => {
                    self.continue_curseforge(ctx, job, review);
                    return error_shown;
                }
                InstallStage::AcquiringCurseForge(review, manual) => {
                    self.install_curseforge(ctx, job, review, manual.found);
                    return error_shown;
                }
                InstallStage::AcquiringFtb(install, manual) => {
                    self.install_ftb(ctx, job, install, manual.found);
                    return error_shown;
                }
                InstallStage::ReviewingAtLauncher(review) => {
                    self.install_atlauncher(ctx, job, review.install);
                    return error_shown;
                }
                other => job.stage = other,
            }
        }
        self.modpack_install = Some(job);
        error_shown
    }

    pub(super) fn confirm_remote_import(
        &mut self,
        url: reqwest::Url,
        name: String,
        group: String,
        icon: String,
        template: Option<InstanceTemplate>,
        target_dir: Option<PathBuf>,
    ) {
        let progress = TaskProgress::noop();
        progress.finish();
        let cancelled = progress.cancelled_arc();
        let progress_state = ProgressDialogUiState::new(progress);
        self.modpack_install = Some(PackInstall {
            target: InstallTarget {
                target_dir,
                name,
                group,
                icon,
                icons_dir: Some(self.icons_dir()),
                template,
                origin: None,
                trusted_source: false,
                update: None,
            },
            cancelled,
            progress: progress_state,
            stage: InstallStage::ConfirmRemote(url, super::MessageBoxState::default()),
        });
    }

    fn download_remote_import(&mut self, ctx: &Context, mut job: PackInstall, url: reqwest::Url) {
        log::info!(target: "launcher::jobs", "Downloading an instance archive");
        let progress = job.reset_progress(ctx, "Downloading archive...", true, true);
        let cancelled = job.cancelled.clone();
        let target = job.target.clone();
        job.stage = InstallStage::Downloading;
        self.modpack_install = Some(job);
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let download = archive_input::download_import_with_retry(&url, &cancelled, &progress)?;
                anyhow::ensure!(
                    !cancelled.load(Ordering::Relaxed) && !progress.is_cancelled(),
                    "Cancelled"
                );
                progress.set_status("Inspecting archive...");
                progress.set_details("");
                progress.set_progress(0, None);
                if let Some(kind) = resource_files::identify(download.file.path(), &download.filename)? {
                    return Ok(PreparedArchive::Resource(ResourceImport {
                        kind,
                        filename: download.filename,
                        source: FileSource::Download(download.file.into_file()),
                        metadata: None,
                    }));
                }
                prepare_archive(download.file.path(), root, &target, Some(&cancelled))
            });
            let _ = tx.send(Event::ModpackPrepared(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn import_curseforge_link(
        &mut self,
        ctx: &Context,
        project_id: u32,
        file_id: u32,
        name: String,
        group: String,
        icon: String,
        template: Option<InstanceTemplate>,
        target_dir: Option<PathBuf>,
    ) {
        let client = self.curseforge_client();
        let (progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&name),
            "Downloading CurseForge file...",
            true,
            true,
        );
        let icons_dir = self.icons_dir();
        let fetch_icon = icon.is_empty();
        self.modpack_install = Some(PackInstall {
            target: InstallTarget {
                target_dir,
                name,
                group,
                icon,
                icons_dir: Some(icons_dir.clone()),
                template,
                origin: Some(ManagedOrigin::CurseForge(FlameOrigin {
                    project_id,
                    version_id: file_id,
                })),
                trusted_source: false,
                update: None,
            },
            cancelled: cancelled.clone(),
            progress: progress_state,
            stage: InstallStage::Downloading,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let client = client?;
                let (project, version) = client.linked_version(project_id, file_id)?;
                let archive = &version.archive;
                anyhow::ensure!(
                    archive.download_url.is_some(),
                    "{} is blocked for third-party launchers. Download it through CurseForge and import the saved file.",
                    archive.file_name
                );
                let file = curseforge::download_file_with_progress(
                    archive,
                    &cancelled,
                    Some(&progress),
                    |_, _| {},
                )?;
                if project.class_id != Some(curseforge::MODPACK_CLASS_ID) {
                    return prepare_linked_resource(project, version, file).map(PreparedArchive::Resource);
                }
                let pack = Store::prepare_flame_pack_file(file)?;
                let suggested_icon = if fetch_icon && !cancelled.load(Ordering::Relaxed) {
                    (|| {
                        let url = project.logo.as_ref()?.download_url()?;
                        let slug_or_id = if project.slug.is_empty() {
                            project.id.to_string()
                        } else {
                            project.slug.clone()
                        };
                        let key =
                            sanitize_icon_key(&format!("curseforge_{slug_or_id}"), "curseforge");
                        curseforge::pack_icon(url)
                            .ok()
                            .and_then(|rgba| install_icon_image(&icons_dir, &key, &rgba, true).ok())
                    })()
                } else {
                    None
                };
                Ok(PreparedArchive::CurseForge(pack, suggested_icon))
            });
            let _ = tx.send(Event::ModpackPrepared(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn start_modrinth_update(&mut self, ctx: &Context, update: ModrinthUpdate) {
        let ModrinthUpdate {
            instance,
            project_id,
            source,
            keep_saves,
            allow_missing_index,
        } = update;
        let (version_id, version_name) = match &source {
            ModrinthUpdateSource::Release { id, name, .. } => (id.clone(), name.clone()),
            _ => (String::new(), String::new()),
        };
        let target = InstallTarget {
            target_dir: None,
            name: instance.name.clone(),
            group: instance.group.clone(),
            icon: instance.icon.clone(),
            icons_dir: None,
            template: None,
            origin: (!project_id.is_empty()).then_some(ManagedOrigin::Modrinth {
                project_id,
                version_id,
                version_name,
            }),
            trusted_source: matches!(&source, ModrinthUpdateSource::Release { .. }),
            update: Some(UpdateTarget {
                instance,
                keep_saves,
                allow_missing_index,
            }),
        };
        let (progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&target.name),
            "Downloading modpack...",
            true,
            true,
        );
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: progress_state,
            stage: InstallStage::Downloading,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| match source {
                ModrinthUpdateSource::File(path) => Store::prepare_mrpack(&path),
                ModrinthUpdateSource::Url(url) => archive_input::download_remote_with_progress(
                    &url,
                    &cancelled,
                    Some(&progress),
                    |_, _| {},
                )
                .and_then(|file| Store::prepare_mrpack_file(file.into_file())),
                ModrinthUpdateSource::Release { archive, .. } => {
                    modrinth::download_pack_archive_with_progress(
                        &archive,
                        &cancelled,
                        Some(&progress),
                        |_, _| {},
                    )
                    .and_then(Store::prepare_mrpack_file)
                }
            });
            let _ = tx.send(Event::ModpackPrepared(
                result.map(|pack| PreparedArchive::Modrinth(pack, None)),
            ));
            ctx.request_repaint();
        });
    }

    pub(super) fn start_flame_update(&mut self, ctx: &Context, update: FlameUpdate) {
        let FlameUpdate {
            instance,
            project_id,
            source,
            keep_saves,
        } = update;
        let version_id = match &source {
            FlameUpdateSource::Release { file_id, .. } => *file_id,
            _ => 0,
        };
        let origin = project_id.map(|pid| {
            ManagedOrigin::CurseForge(FlameOrigin {
                project_id: pid,
                version_id,
            })
        });
        let trusted_source = matches!(&source, FlameUpdateSource::Release { .. });
        let client = self.curseforge_client();
        let target = InstallTarget {
            target_dir: None,
            name: instance.name.clone(),
            group: instance.group.clone(),
            icon: instance.icon.clone(),
            icons_dir: None,
            template: None,
            origin,
            trusted_source,
            update: Some(UpdateTarget {
                instance,
                keep_saves,
                allow_missing_index: true,
            }),
        };
        let (progress, progress_state, cancelled) = new_progress_state(
            ctx,
            progress_title(&target.name),
            "Downloading modpack...",
            true,
            true,
        );
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: progress_state,
            stage: InstallStage::Downloading,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| match source {
                FlameUpdateSource::File(path) => Store::prepare_flame_pack(&path),
                FlameUpdateSource::Url(url) => archive_input::download_remote_with_progress(
                    &url,
                    &cancelled,
                    Some(&progress),
                    |_, _| {},
                )
                .and_then(|file| Store::prepare_flame_pack_file(file.into_file())),
                FlameUpdateSource::Release {
                    project_id,
                    file_id,
                } => {
                    let archive = client?.pack_archive(project_id, file_id)?;
                    anyhow::ensure!(
                        archive.download_url.is_some(),
                        "This modpack is blocked for third-party launchers. Download it through CurseForge and import via Update From File."
                    );
                    let file = curseforge::download_file_with_progress(
                        &archive,
                        &cancelled,
                        Some(&progress),
                        |_, _| {},
                    )?;
                    Store::prepare_flame_pack_file(file)
                }
            });
            let _ = tx.send(Event::ModpackPrepared(
                result.map(|pack| PreparedArchive::CurseForge(pack, None)),
            ));
            ctx.request_repaint();
        });
    }
}

fn show_interactive_modpack_contents(
    ui: &mut egui::Ui,
    title: &str,
    stage: &mut InstallStage,
    tx: &std::sync::mpsc::Sender<Event>,
    cancelled: &Arc<AtomicBool>,
    downloads_dir: &std::path::Path,
    mods_dir: &std::path::Path,
) -> (bool, bool) {
    match stage {
        InstallStage::Selecting { review, .. } => return review.show(ui),
        InstallStage::ReviewingCurseForge(review) => return review.choices.show(ui),
        _ => ui.heading(title),
    };
    match stage {
        InstallStage::Selecting { .. } | InstallStage::ReviewingCurseForge(_) => unreachable!(),
        InstallStage::AcquiringCurseForge(_, manual) | InstallStage::AcquiringFtb(_, manual) => {
            manual.show(ui, tx, cancelled)
        }
        InstallStage::ReviewingAtLauncher(review) => {
            review.show(ui, tx, cancelled, downloads_dir, mods_dir)
        }
        InstallStage::ConfirmRemote(..)
        | InstallStage::InspectingLocal
        | InstallStage::Downloading
        | InstallStage::ResolvingCurseForge
        | InstallStage::Installing => unreachable!("progress stage handled before interactive modal"),
    }
}

fn prepare_linked_resource(project: FlameSearchItem, version: FlameVersion, file: File) -> Result<ResourceImport> {
    let filename = std::ffi::OsString::from(&version.archive.file_name);
    resource_files::validate_filename(&filename)?;
    let detected = resource_files::identify_file(file.try_clone()?, &filename)?;
    let kind = if project.class_id == Some(curseforge::DATAPACK_CLASS_ID) {
        ImportKind::Resource(ResourceKind::DataPacks)
    } else if let Some(kind) = detected {
        kind
    } else if project.class_id == Some(curseforge::MOD_CLASS_ID)
        && std::path::Path::new(&filename).extension().is_some_and(|extension| extension.eq_ignore_ascii_case("jar"))
        && zip::ZipArchive::new(file.try_clone()?).is_ok()
    {
        ImportKind::Resource(ResourceKind::Mods)
    } else {
        anyhow::bail!("Could not identify the CurseForge resource {}", version.archive.file_name);
    };
    let metadata = matches!(kind, ImportKind::Resource(_))
        .then(|| Box::new(linked_resource_metadata(project, version)));
    Ok(ResourceImport { kind, filename, source: FileSource::Download(file), metadata })
}

fn linked_resource_metadata(project: FlameSearchItem, version: FlameVersion) -> PwTomlMetadata {
    let version = super::resource_browser::UnifiedVersion::from_curseforge(version);
    let (hash_format, hash) = if let Some(sha1) = version.sha1 {
        ("sha1", sha1)
    } else {
        ("md5", version.md5.unwrap_or_default())
    };
    let slug = if !project.slug.is_empty()
        && project.slug.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        project.slug
    } else {
        format!("curseforge-{}", project.id)
    };
    PwTomlMetadata {
        slug,
        name: project.name,
        filename: version.filename,
        side: "both".into(),
        loaders: version.loaders,
        mc_versions: version.game_versions,
        release_type: version.version_type,
        version_number: version.version_number,
        dependencies: version.dependencies.into_iter().filter_map(|dependency| {
            Some(PwTomlDependency {
                addon_id: dependency.project_id?,
                dep_type: dependency.dep_type,
                version: dependency.version_id.unwrap_or_default(),
            })
        }).collect(),
        lock_update: false,
        download_mode: "url".into(),
        download_url: version.download_url.unwrap_or_default(),
        hash_format: hash_format.to_owned(),
        hash,
        provider: "curseforge".into(),
        project_id: version.project_id,
        version_id: version.id,
    }
}

fn prepare_archive(
    source: &std::path::Path,
    root: PathBuf,
    target: &InstallTarget,
    cancelled: Option<&AtomicBool>,
) -> Result<PreparedArchive> {
    match Store::inspect_archive(source)? {
        ArchiveKind::Modrinth => {
            Store::prepare_mrpack(source).map(|pack| PreparedArchive::Modrinth(pack, None))
        }
        ArchiveKind::Flame => {
            Store::prepare_flame_pack(source).map(|pack| PreparedArchive::CurseForge(pack, None))
        }
        ArchiveKind::Technic => {
            let fallback;
            let name = if target.name.trim().is_empty() {
                fallback = archive_input::ArchiveInput::Local(source.to_owned()).suggested_name();
                fallback.as_str()
            } else {
                target.name.as_str()
            };
            let archive = TechnicArchive {
                file: File::open(source).context("Open Technic archive")?,
                md5: None,
                expected_size: None,
            };
            let instance = open_install_store(root, target)?
                .install_technic_pack(
                    std::iter::once(Ok(archive)),
                    TechnicInstallOptions {
                        name,
                        group: &target.group,
                        icon: &target.icon,
                        minecraft: None,
                        cancelled,
                        on_progress: None,
                    },
                )?;
            Ok(PreparedArchive::Imported(instance))
        }
        ArchiveKind::Prism | ArchiveKind::Unknown => {
            let name = (!target.name.is_empty()).then_some(target.name.as_str());
            let store = open_install_store(root, target)?;
            let instance = if cancelled.is_some() || !target.icon.is_empty() {
                let icon = (!target.icon.is_empty()).then_some(target.icon.as_str());
                store.import_zip_with_options(source, name, &target.group, icon, cancelled)?
            } else {
                store.import_zip(source, name, &target.group)?
            };
            Ok(PreparedArchive::Imported(instance))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn optional_mod_review_preserves_choices_and_requires_separate_timed_trust() -> Result<()> {
        use crate::ui::shell_tests::find_label_recursive;
        fn frame<K>(review: &mut FileReview<K>, ctx: &Context, events: Vec<egui::Event>) -> (egui::FullOutput, (bool, bool)) {
            let mut result = (false, false);
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 420.0))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| result = review.show(ui));
            });
            (output, result)
        }
        fn click<K>(review: &mut FileReview<K>, ctx: &Context, label: &str) -> Result<(bool, bool)> {
            let pos = find_label_recursive(&frame(review, ctx, vec![]).0, label)?;
            let mut result = (false, false);
            for pressed in [true, false] {
                result = frame(review, ctx, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
                }]).1;
            }
            Ok(result)
        }
        fn choose<K>(review: &mut FileReview<K>, ctx: &Context) -> Result<()> {
            let out = frame(review, ctx, vec![]).0;
            find_label_recursive(&out, "Unchecked mods will be disabled.")?;
            assert!(find_label_recursive(&out, "Easy There!").is_err());
            assert!(review.optional.iter().all(|f| !f.selected));
            click(review, ctx, "Select All")?;
            assert!(review.optional.iter().all(|f| f.selected));
            click(review, ctx, "Deselect All")?;
            assert!(review.optional.iter().all(|f| !f.selected));
            click(review, ctx, "mods/one.jar")?;
            Ok(())
        }
        let ctx = Context::default();
        let paths = vec![String::from("mods/one.jar"), String::from("mods/two.jar")];
        let mut flame = FileReview::new([8u32, 19].into_iter().zip(paths.clone()), vec![]);
        choose(&mut flame, &ctx)?;
        assert_eq!(click(&mut flame, &ctx, "OK")?, (true, false));
        assert_eq!(flame.selected(), [8]);
        let mut mr = FileReview::new(paths.iter().cloned().zip(paths.clone()), paths.clone());
        choose(&mut mr, &ctx)?;
        assert_eq!(click(&mut mr, &ctx, "OK")?, (false, false));
        let out = frame(&mut mr, &ctx, vec![]).0;
        find_label_recursive(&out, "Easy There!")?;
        find_label_recursive(&out, "mods/one.jar")?;
        find_label_recursive(&out, "mods/two.jar.disabled")?;
        let trust = "I trust this modpack and wish to proceed regardless";
        click(&mut mr, &ctx, trust)?;
        assert!(!mr.confirmed);
        assert_eq!(click(&mut mr, &ctx, "OK")?, (false, false));
        assert_eq!(click(&mut mr, &ctx, "Cancel")?, (false, true));
        mr.warning_shown = Some(std::time::Instant::now() - std::time::Duration::from_secs(3));
        assert_eq!(click(&mut mr, &ctx, "OK")?, (false, false));
        click(&mut mr, &ctx, trust)?;
        assert_eq!(click(&mut mr, &ctx, "OK")?, (true, false));
        assert_eq!(mr.selected(), ["mods/one.jar"]);
        Ok(())
    }

    #[test]
    fn curseforge_resource_install_records_download_and_project_metadata() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let file = temporary.path().join("download");
        let mut zip = zip::ZipWriter::new(File::create(&file)?);
        zip.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
        zip.write_all(br#"{"id":"linkedmod"}"#)?;
        zip.finish()?;
        let project: FlameSearchItem = serde_json::from_value(serde_json::json!({
            "id": 125, "classId": 6, "name": "Linked Mod", "slug": "linked-mod"
        }))?;
        let version = FlameVersion {
            id: 400,
            name: "1.2.3".into(),
            date_published: String::new(),
            game_versions: vec!["1.21.1".into()],
            loaders: vec!["fabric".into()],
            release_type: 1,
            dependencies: Vec::new(),
            archive: FlameResolvedFile {
                project_id: 125, project_class_id: Some(6), file_id: 400,
                file_name: "Linked Mod 1.2.3.jar".into(), target_folder: "mods".into(),
                size: std::fs::metadata(&file)?.len(),
                sha1: Some("42".repeat(20)), md5: None,
                download_url: Some("https://edge.forgecdn.net/files/fixture.jar".into()),
                browser_download_url: None,
            },
        };
        let resource = prepare_linked_resource(project, version, File::open(&file)?)?;
        let store = Store::new(temporary.path().join("data"))?;
        let instance = store.create("Receiver", "", "1.21.1", "default")?;
        let installed = resource.install(&store, &instance, &TaskProgress::noop())?;
        assert_eq!(std::fs::read(installed)?, std::fs::read(file)?);
        let metadata = instance.game_dir().join("mods/.index/linked-mod.pw.toml");
        let raw = std::fs::read_to_string(metadata)?;
        let parsed = crate::instances::resources::parse_pw_toml("linked-mod", &raw);
        assert_eq!(parsed.provider, "curseforge");
        assert_eq!(parsed.project_id, "125");
        assert_eq!(parsed.version_id, "400");
        assert_eq!(parsed.loaders, ["fabric"]);
        assert_eq!(parsed.hash, "42".repeat(20));
        Ok(())
    }

    #[test]
    fn import_dispatches_technic_zip_by_content() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let source = temporary.path().join("Technic Fixture.zip");
        let mut zip = zip::ZipWriter::new(File::create(&source)?);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("bin/version.json", options)?;
        zip.write_all(br#"{"inheritsFrom":"1.21.1","libraries":[{"name":"net.fabricmc:fabric-loader:0.16.10"}]}"#)?;
        zip.start_file("config/fixture.cfg", options)?;
        zip.write_all(b"technic fixture\n")?;
        zip.finish()?;

        let root = temporary.path().join("data");
        let extra = temporary.path().join("Additional Instances");
        std::fs::create_dir(&extra)?;
        std::fs::create_dir(&root)?;
        std::fs::write(root.join("prism-rust.json"), serde_json::to_vec(&serde_json::json!({
            "additional_instance_dirs": [extra.to_str().unwrap()]
        }))?)?;
        let target = InstallTarget {
            target_dir: Some(extra.clone()),
            name: String::new(),
            group: "Fixtures".into(),
            icon: "grass".into(),
            icons_dir: None,
            template: None,
            origin: None,
            trusted_source: false,
            update: None,
        };
        let PreparedArchive::Imported(instance) = prepare_archive(&source, root.clone(), &target, None)?
        else {
            anyhow::bail!("Technic ZIP did not produce an instance");
        };
        assert_eq!(instance.name, "Technic Fixture");
        assert_eq!(instance.path.parent(), Some(extra.canonicalize()?.as_path()));
        assert_eq!(Store::new(root)?.list()?.len(), 1);
        assert_eq!(instance.group, "Fixtures");
        assert_eq!(instance.icon, "grass");
        assert_eq!(
            std::fs::read(instance.path.join("minecraft/config/fixture.cfg"))?,
            b"technic fixture\n"
        );
        let profile: serde_json::Value =
            serde_json::from_reader(File::open(instance.path.join("mmc-pack.json"))?)?;
        let components = profile["components"].as_array().unwrap();
        assert!(components.iter().any(
            |component| component["uid"] == "net.minecraft" && component["version"] == "1.21.1"
        ));
        assert!(
            components
                .iter()
                .any(|component| component["uid"] == "net.fabricmc.fabric-loader"
                    && component["version"] == "0.16.10")
        );
        Ok(())
    }

    #[test]
    fn prepare_archive_uses_configured_icons_dir_and_bundled_pack_icon() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            16,
            16,
            image::Rgba([85, 170, 255, 255]),
        ))
        .write_to(
            &mut std::io::Cursor::new(&mut png),
            image::ImageFormat::Png,
        )?;

        let mrpack = temporary.path().join("LocalPack.mrpack");
        {
            let mut zip = zip::ZipWriter::new(File::create(&mrpack)?);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("modrinth.index.json", options)?;
            zip.write_all(br#"{"formatVersion":1,"game":"minecraft","versionId":"1.0","name":"Local Pack","dependencies":{"minecraft":"1.21.1"},"files":[]}"#)?;
            zip.start_file("icon.png", options)?;
            zip.write_all(&png)?;
            zip.finish()?;
        }

        let root = temporary.path().join("data");
        let icons_dir = temporary.path().join("my-custom-icons");
        let target = InstallTarget {
            target_dir: None,
            name: "Local Pack".into(),
            group: String::new(),
            icon: String::new(),
            icons_dir: Some(icons_dir.clone()),
            template: None,
            origin: None,
            trusted_source: false,
            update: None,
        };
        let PreparedArchive::Modrinth(prepared, suggested) =
            prepare_archive(&mrpack, root.clone(), &target, None)?
        else {
            anyhow::bail!("Expected Modrinth archive");
        };
        assert!(suggested.is_none());

        let store = open_install_store(root, &target)?;
        let installed = store.install_mrpack(
            prepared,
            MrpackInstallOptions {
                name: Some(&target.name),
                group: &target.group,
                icon: &target.icon,
                managed: None,
                enabled_optional: &[],
                allow_untrusted: false,
                cancelled: None,
                on_progress: None,
            },
        )?;
        assert_eq!(installed.icon, "Modrinth_Local Pack_Icon");
        assert_eq!(
            std::fs::read(icons_dir.join("Modrinth_Local Pack_Icon.png"))?,
            png
        );
        Ok(())
    }

    #[test]
    fn resolve_pack_icon_prefers_cached_image_over_network_fetch() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let icons_dir = temporary.path().join("icons");
        let cached = image::RgbaImage::from_pixel(64, 64, image::Rgba([20, 120, 220, 255]));

        let resolved = resolve_pack_icon(&icons_dir, "modrinth_cached", Some(&cached), || {
            unreachable!("network fetch should not run when cached icon is available")
        });
        assert_eq!(resolved.as_deref(), Some("modrinth_cached"));
        let written = image::open(icons_dir.join("modrinth_cached.png"))?;
        assert_eq!(written.width(), 64);
        assert_eq!(written.height(), 64);

        let fallback = resolve_pack_icon(&icons_dir, "modrinth_fetched", None, || {
            Ok(image::RgbaImage::from_pixel(
                48,
                48,
                image::Rgba([200, 80, 40, 255]),
            ))
        });
        assert_eq!(fallback.as_deref(), Some("modrinth_fetched"));
        assert!(icons_dir.join("modrinth_fetched.png").is_file());
        Ok(())
    }
}
