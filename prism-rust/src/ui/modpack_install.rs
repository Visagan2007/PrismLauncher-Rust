use std::collections::BTreeMap;
use std::fs::File;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use anyhow::Context as _;

use super::atl_install::{AtlInstall, AtlReview, AtlReviewEvent};
use super::flame_install::{FlameManual, FlameReview};
use super::{
    Arc, AtomicBool, Context, Event, Instance, Launcher, Ordering, PathBuf, Result, Store,
    dialog_buttons, egui, thread,
};
use crate::archive_input;
use crate::atlauncher::{self, AtlContentSource, AtlDownload, AtlPack, AtlRelease};
use crate::curseforge::{self, FlameResolvedFile, FlameSearchItem, FlameVersion};
use crate::ftb::{self, FtbManifest, FtbPack, FtbRelease};
use crate::ftb_legacy::{self, LegacyFtbPack};
use crate::instances::{
    ArchiveKind, AtlAsset, AtlInstallOptions, FlameInstallOptions, FlameOrigin, FlameUpdateOptions,
    FtbAppPack, MrpackInstallOptions, MrpackOrigin, MrpackUpdateOptions, PreparedFlamePack,
    PreparedMrpack, atlauncher_loader_choices, atlauncher_selected_mods, fetch_atlauncher_asset,
    install_icon_from_raw_bytes, install_icon_image, sanitize_icon_key,
};
use crate::instances::{FtbDownloads, FtbInstallOptions, ftb_curseforge_references};
use crate::instances::{LegacyFtbInstallOptions, TechnicArchive, TechnicInstallOptions};
use crate::modrinth::{self, PackProject, PackVersion};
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
}

pub(super) struct PackInstallSelection {
    pub(super) name: String,
    pub(super) group: String,
    pub(super) icon: String,
    pub(super) cached_icon: Option<Arc<image::RgbaImage>>,
}

#[derive(Clone)]
struct InstallTarget {
    name: String,
    group: String,
    icon: String,
    icons_dir: Option<PathBuf>,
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

#[derive(Default)]
pub(super) struct Progress {
    done: AtomicU64,
    total: AtomicU64,
}

impl Progress {
    pub(super) fn set(&self, done: u64, total: u64) {
        self.total.store(total, Ordering::Relaxed);
        self.done.store(done, Ordering::Relaxed);
    }

    pub(super) fn counts(&self) -> (u64, u64) {
        (
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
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
        optional_selected: Vec<bool>,
        needs_approval: bool,
    },
    ReviewingCurseForge(FlameReview),
    AcquiringCurseForge(FlameReview, FlameManual),
    AcquiringFtb(Box<FtbInstall>, FlameManual),
    Installing,
}

pub(super) struct PackInstall {
    target: InstallTarget,
    cancelled: Arc<AtomicBool>,
    progress: Arc<Progress>,
    stage: InstallStage,
}

impl PackInstall {
    pub(super) fn request_close(&self) -> bool {
        match self.stage {
            InstallStage::ConfirmRemote(..)
            | InstallStage::Selecting { .. }
            | InstallStage::ReviewingCurseForge(_) => true,
            InstallStage::AcquiringCurseForge(..)
            | InstallStage::AcquiringFtb(..)
            | InstallStage::ReviewingAtLauncher(_) => {
                self.cancelled.store(true, Ordering::Relaxed);
                true
            }
            InstallStage::InspectingLocal => false,
            InstallStage::Downloading
            | InstallStage::ResolvingCurseForge
            | InstallStage::Installing => {
                self.cancelled.store(true, Ordering::Relaxed);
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

fn open_install_store(root: PathBuf, icons_dir: Option<PathBuf>) -> Result<Store> {
    let store = Store::new(root)?;
    Ok(match icons_dir {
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
        let PackInstallSelection { name, group, icon, cached_icon } = selection;
        let name = if name.is_empty() {
            pack.name.clone()
        } else {
            name
        };
        let target = InstallTarget {
            name,
            group,
            icon,
            icons_dir: Some(self.icons_dir()),
            origin: None,
            trusted_source: true,
            update: None,
        };
        let cancelled = Arc::<AtomicBool>::default();
        let progress = Arc::<Progress>::default();
        self.modpack_install = Some(PackInstall {
            target: target.clone(),
            cancelled: cancelled.clone(),
            progress: progress.clone(),
            stage: InstallStage::Downloading,
        });
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let archive =
                    ftb_legacy::download_archive(&pack, &version, &cancelled, |done, total| {
                        progress.set(done, total);
                    })?;
                progress.set(0, 0);
                let store = open_install_store(root, target.icons_dir)?;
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
                        on_progress: Some(&|done, total| progress.set(done as u64, total as u64)),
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
        let PackInstallSelection { name, group, icon, cached_icon } = selection;
        let target = InstallTarget {
            name,
            group,
            icon,
            icons_dir: Some(self.icons_dir()),
            origin: None,
            trusted_source: false,
            update: None,
        };
        let cancelled = Arc::<AtomicBool>::default();
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: Arc::default(),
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
        job.stage = InstallStage::Installing;
        let target = job.target.clone();
        let (cancelled, progress) = (job.cancelled.clone(), job.progress.clone());
        self.modpack_install = Some(job);
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let store = open_install_store(root, target.icons_dir)?;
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
                let archives = install.archives.into_iter().map(|archive| {
                    let file = archive_input::download_remote_with_url_filter(
                        &archive.url,
                        &cancelled,
                        public_transport,
                        |_, _| {},
                    )
                    .with_context(|| format!("Download {} {}", archive.name, archive.version))?;
                    Ok(TechnicArchive {
                        file: file.into_file(),
                        md5: archive.md5,
                        expected_size: archive.size,
                    })
                });
                store.install_technic_pack(
                    archives,
                    TechnicInstallOptions {
                        name: &target.name,
                        group: &target.group,
                        icon: &icon,
                        minecraft: Some(&install.minecraft),
                        cancelled: Some(&cancelled),
                        on_progress: Some(&|done, total| progress.set(done as u64, total as u64)),
                    },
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
        let PackInstallSelection { name, group, icon, cached_icon } = selection;
        let cancelled = Arc::new(AtomicBool::new(false));
        self.modpack_install = Some(PackInstall {
            target: InstallTarget {
                name,
                group,
                icon,
                icons_dir: Some(self.icons_dir()),
                origin: None,
                trusted_source: true,
                update: None,
            },
            cancelled: cancelled.clone(),
            progress: Arc::default(),
            stage: InstallStage::Downloading,
        });
        let client = self.curseforge_client();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let manifest = ftb::fetch_manifest(pack.id, release.id)?;
                anyhow::ensure!(!cancelled.load(Ordering::Relaxed), "Cancelled");
                let references = ftb_curseforge_references(&manifest)?;
                let resolved = if references.is_empty() {
                    Vec::new()
                } else {
                    client?
                        .resolve_pack_files(&references)
                        .context("Resolve CurseForge files for FTB")?
                };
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
        job.stage = InstallStage::Installing;
        job.progress.set(0, 0);
        let target = job.target.clone();
        let (cancelled, progress) = (job.cancelled.clone(), job.progress.clone());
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
                let store = open_install_store(root, target.icons_dir)?;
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
                store.install_ftb_pack(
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
                        on_progress: Some(&|done, total| progress.set(done as u64, total as u64)),
                    },
                    |asset| downloader.fetch(asset, Some(&cancelled)),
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
        let cancelled = Arc::new(AtomicBool::new(false));
        self.modpack_install = Some(PackInstall {
            target: InstallTarget {
                name: request.name,
                group: request.group,
                icon: request.icon,
                icons_dir: Some(icons_dir.clone()),
                origin: None,
                trusted_source: true,
                update: None,
            },
            cancelled: cancelled.clone(),
            progress: Arc::default(),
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
        job.stage = InstallStage::Installing;
        job.progress.set(0, 0);
        let target = job.target.clone();
        let (cancelled, progress) = (job.cancelled.clone(), job.progress.clone());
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
                let store = open_install_store(root, target.icons_dir)?;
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
                store.install_atlauncher_pack(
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
                        on_progress: Some(&|done, total| progress.set(done as u64, total as u64)),
                    },
                    |asset| {
                        let url = match asset {
                            AtlAsset::ConfigArchive => install
                                .source
                                .config_archive_url(&install.pack, &install.release),
                            AtlAsset::ServerFile(path) => install.source.file_url(path),
                            AtlAsset::DirectFile(url) => install.source.direct_url(url),
                        }?;
                        fetch_atlauncher_asset(url, &install.source, Some(&cancelled))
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
    ) {
        let icons_dir = self.icons_dir();
        self.modpack_install = Some(PackInstall {
            target: InstallTarget {
                name: name.clone(),
                group: group.clone(),
                icon: String::new(),
                icons_dir: Some(icons_dir.clone()),
                origin: None,
                trusted_source: true,
                update: None,
            },
            cancelled: Arc::default(),
            progress: Arc::default(),
            stage: InstallStage::InspectingLocal,
        });
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                open_install_store(root, Some(icons_dir))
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
    ) {
        let target = InstallTarget {
            name,
            group,
            icon,
            icons_dir: Some(self.icons_dir()),
            origin: None,
            trusted_source: false,
            update: None,
        };
        self.modpack_install = Some(PackInstall {
            target: target.clone(),
            cancelled: Arc::default(),
            progress: Arc::default(),
            stage: InstallStage::InspectingLocal,
        });
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| prepare_archive(&archive, root, &target, None));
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
        let PackInstallSelection { name, group, icon, cached_icon } = selection;
        let cancelled = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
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
            name,
            group,
            icon,
            icons_dir: Some(icons_dir.clone()),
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
            progress: progress.clone(),
            stage: InstallStage::Downloading,
        });
        let archive = version.archive.clone();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let pack = modrinth::download_pack_archive(&archive, &cancelled, |done, total| {
                    progress.set(done, total);
                })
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
        let PackInstallSelection { name, group, icon, cached_icon } = selection;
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
            name,
            group,
            icon,
            icons_dir: Some(icons_dir.clone()),
            origin: Some(ManagedOrigin::CurseForge(FlameOrigin {
                project_id: project.id,
                version_id: version.id,
            })),
            trusted_source: true,
            update: None,
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: progress.clone(),
            stage: InstallStage::Downloading,
        });
        let archive = version.archive.clone();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let pack = curseforge::download_file(&archive, &cancelled, |done, total| {
                    progress.set(done, total);
                })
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
        if job.cancelled.load(Ordering::Relaxed)
            && !matches!(&result, Ok(PreparedArchive::Imported(_)))
        {
            self.flash = "Modpack installation cancelled.".into();
            return;
        }
        match result {
            Ok(PreparedArchive::AtLauncher(review, suggested_icon)) => {
                if job.target.icon.is_empty()
                    && let Some(icon) = suggested_icon
                {
                    job.target.icon = icon;
                }
                job.stage = InstallStage::ReviewingAtLauncher(review);
                self.modpack_install = Some(job);
            }
            Ok(PreparedArchive::Ftb(install)) => {
                if install
                    .resolved
                    .iter()
                    .any(|file| file.download_url.is_none())
                {
                    let manual = self.manual_acquisition(&install.resolved);
                    job.stage = InstallStage::AcquiringFtb(install, manual);
                    self.modpack_install = Some(job);
                } else {
                    self.install_ftb(ctx, job, install, BTreeMap::new());
                }
            }
            Ok(PreparedArchive::Technic(install)) => {
                self.install_technic(ctx, job, install);
            }
            Ok(PreparedArchive::Imported(instance)) => {
                self.reload();
                self.select(instance.id);
                self.flash = format!("Imported {}.", instance.name);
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
                let optional_selected = vec![false; pack.optional_files().len()];
                job.stage = InstallStage::Selecting {
                    pack,
                    optional_selected,
                    needs_approval,
                };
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
        job.stage = InstallStage::Installing;
        job.progress.set(0, 0);
        let target = job.target.clone();
        let (cancelled, progress) = (job.cancelled.clone(), job.progress.clone());
        self.modpack_install = Some(job);
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                open_install_store(root, target.icons_dir.clone()).and_then(|store| {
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
                    let on_progress = |done, total| progress.set(done as u64, total as u64);
                    let allow_untrusted = approved || target.trusted_source;
                    if let Some(update) = &target.update {
                        return store.update_mrpack(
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
                                on_progress: Some(&on_progress),
                            },
                        );
                    }
                    store.install_mrpack(
                        pack,
                        MrpackInstallOptions {
                            name: Some(&target.name),
                            group: &target.group,
                            icon: &target.icon,
                            managed,
                            enabled_optional: &enabled_optional,
                            allow_untrusted,
                            cancelled: Some(&cancelled),
                            on_progress: Some(&on_progress),
                        },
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
        job.stage = InstallStage::ResolvingCurseForge;
        job.progress.set(0, 0);
        let cancelled = job.cancelled.clone();
        self.modpack_install = Some(job);
        if pack.manifest.files.is_empty() {
            self.finish_curseforge_resolution(ctx, Ok((pack, Vec::new())));
            return;
        }
        let client = self.curseforge_client();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let files = pack.manifest.files.values().cloned().collect::<Vec<_>>();
                let resolved = client?.resolve_pack_files(&files)?;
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
        if job.cancelled.load(Ordering::Relaxed) {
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
                let needs_review = !untrusted.is_empty()
                    || pack.manifest.files.values().any(|file| !file.required);
                let review = FlameReview {
                    pack,
                    files,
                    untrusted,
                    enabled_optional: Default::default(),
                };
                if needs_review {
                    job.stage = InstallStage::ReviewingCurseForge(review);
                    self.modpack_install = Some(job);
                } else {
                    self.continue_curseforge(ctx, job, review);
                }
            }
            Err(error) => {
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
        FlameManual::new(files, mods, downloads)
    }

    fn continue_curseforge(&mut self, ctx: &Context, mut job: PackInstall, review: FlameReview) {
        if review.has_blocked_files() {
            let manual = self.manual_acquisition(&review.files);
            job.stage = InstallStage::AcquiringCurseForge(review, manual);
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
        job.stage = InstallStage::Installing;
        job.progress.set(0, 0);
        let target = job.target.clone();
        let (cancelled, progress) = (job.cancelled.clone(), job.progress.clone());
        self.modpack_install = Some(job);
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let enabled_optional = review.enabled_optional.into_iter().collect::<Vec<_>>();
                open_install_store(root, target.icons_dir.clone()).and_then(|store| {
                    let managed = match target.origin {
                        Some(ManagedOrigin::CurseForge(origin)) => Some(origin),
                        _ => None,
                    };
                    let on_progress = |done, total| {
                        progress.set(done as u64, total as u64);
                    };
                    if let Some(update) = &target.update {
                        return store.update_flame_pack(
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
                                on_progress: Some(&on_progress),
                            },
                            |file| curseforge::download_file(file, &cancelled, |_, _| {}),
                        );
                    }
                    store.install_flame_pack(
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
                            on_progress: Some(&on_progress),
                        },
                        |file| curseforge::download_file(file, &cancelled, |_, _| {}),
                    )
                })
            });
            let _ = tx.send(Event::ModpackInstalled(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn finish_modpack_install(&mut self, result: Result<Instance>) {
        let Some(job) = self.modpack_install.take() else {
            return;
        };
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
                    self.show_error_box(
                        "Update Successful",
                        super::MessageBoxIcon::Information,
                        body,
                    );
                } else {
                    self.flash = format!("Added {}.", instance.name);
                }
            }
            Err(_) if job.cancelled.load(Ordering::Relaxed) => {
                self.flash = "Modpack installation cancelled.".into();
            }
            Err(error) => {
                self.flash = "Modpack installation failed.".into();
                self.show_error(error);
            }
        }
    }

    pub(super) fn show_modpack_install(&mut self, ctx: &Context) {
        let Some(mut job) = self.modpack_install.take() else {
            return;
        };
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
            match super::show_embedded_message_modal(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                msg_state,
            ) {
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
                    self.flash = "Modpack installation cancelled.".into();
                }
            }
            return;
        }
        let modal = egui::Modal::new(egui::Id::new("modpack_install")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 56.0).clamp(150.0, 440.0));
            ui.heading(&job.target.name);
            match &mut job.stage {
                InstallStage::ConfirmRemote(..) => unreachable!("handled above"),
                InstallStage::Selecting { pack, optional_selected, needs_approval } => {
                    if *needs_approval {
                        ui.horizontal_top(|ui| {
                            super::message_box::paint_status_icon(
                                ui,
                                super::MessageBoxIcon::Warning,
                                36.0,
                            );
                            ui.add(
                                egui::Label::new(
                                    "This pack contains files from outside the Modrinth CDN or files bundled in its overrides.",
                                )
                                .wrap(),
                            );
                        });
                        ui.add_space(6.0);
                    }
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        if *needs_approval {
                            for path in pack.untrusted_files() {
                                ui.label(path);
                            }
                        }
                        if !optional_selected.is_empty() {
                            ui.label("Select optional mods to enable.");
                        }
                        for (path, selected) in pack.optional_files().iter().zip(optional_selected) {
                            ui.checkbox(selected, path);
                        }
                    });
                    let confirm_label = if *needs_approval { "Trust and install" } else { "Install" };
                    dialog_buttons(ui, |ui| (ui.button(confirm_label).clicked(), ui.button("Cancel").clicked()))
                }
                InstallStage::ReviewingCurseForge(review) => review.show(ui),
                InstallStage::AcquiringCurseForge(_, manual) | InstallStage::AcquiringFtb(_, manual) => {
                    manual.show(ui, &self.tx, &job.cancelled)
                }
                InstallStage::ReviewingAtLauncher(review) => review.show(
                    ui,
                    &self.tx,
                    &job.cancelled,
                    &self.configured_folder(&self.preferences.downloads_folder, "downloads"),
                    &self.configured_folder(&self.preferences.mods_folder, "mods"),
                ),
                InstallStage::InspectingLocal => {
                    ui.label("Importing instance…");
                    ui.spinner();
                    (false, false)
                }
                stage => {
                    let cancelling = job.cancelled.load(Ordering::Relaxed);
                    ui.label(if cancelling {
                        "Cancelling…"
                    } else {
                        match stage {
                            InstallStage::Downloading => "Downloading modpack…",
                            InstallStage::ResolvingCurseForge => "Resolving CurseForge files…",
                            _ => "Installing modpack…",
                        }
                    });
                    let (done, total) = job.progress.counts();
                    if total == 0 {
                        ui.spinner();
                    } else {
                        ui.add(egui::ProgressBar::new(done as f32 / total as f32).show_percentage());
                    }
                    ctx.request_repaint_after(Duration::from_millis(100));
                    let cancel = dialog_buttons(ui, |ui| {
                        ui.add_enabled(!cancelling, egui::Button::new("Cancel")).clicked()
                    });
                    (false, cancel)
                }
            }
        });

        let (confirm, cancel) = modal.inner;
        if cancel || super::dialog_escape(ctx, &modal) {
            if job.request_close() {
                self.flash = "Modpack installation cancelled.".into();
                return;
            }
        } else if confirm {
            match std::mem::replace(&mut job.stage, InstallStage::Installing) {
                InstallStage::Selecting {
                    pack,
                    optional_selected,
                    needs_approval,
                } => {
                    let enabled = pack
                        .optional_files()
                        .iter()
                        .zip(optional_selected)
                        .filter(|(_, selected)| *selected)
                        .map(|(path, _)| path.clone())
                        .collect();
                    self.install_modrinth(ctx, job, pack, enabled, needs_approval);
                    return;
                }
                InstallStage::ReviewingCurseForge(review) => {
                    self.continue_curseforge(ctx, job, review);
                    return;
                }
                InstallStage::AcquiringCurseForge(review, manual) => {
                    self.install_curseforge(ctx, job, review, manual.found);
                    return;
                }
                InstallStage::AcquiringFtb(install, manual) => {
                    self.install_ftb(ctx, job, install, manual.found);
                    return;
                }
                InstallStage::ReviewingAtLauncher(review) => {
                    self.install_atlauncher(ctx, job, review.install);
                    return;
                }
                other => job.stage = other,
            }
        }
        self.modpack_install = Some(job);
    }

    pub(super) fn confirm_remote_import(
        &mut self,
        url: reqwest::Url,
        name: String,
        group: String,
        icon: String,
    ) {
        self.modpack_install = Some(PackInstall {
            target: InstallTarget {
                name,
                group,
                icon,
                icons_dir: Some(self.icons_dir()),
                origin: None,
                trusted_source: false,
                update: None,
            },
            cancelled: Arc::default(),
            progress: Arc::default(),
            stage: InstallStage::ConfirmRemote(url, super::MessageBoxState::default()),
        });
    }

    fn download_remote_import(&mut self, ctx: &Context, mut job: PackInstall, url: reqwest::Url) {
        let cancelled = job.cancelled.clone();
        let progress = job.progress.clone();
        let target = job.target.clone();
        job.stage = InstallStage::Downloading;
        self.modpack_install = Some(job);
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), self.store.root.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                archive_input::download_remote(&url, &cancelled, |done, total| {
                    progress.set(done, total)
                })
                .and_then(|file| {
                    anyhow::ensure!(!cancelled.load(Ordering::Relaxed), "Cancelled");
                    prepare_archive(file.path(), root, &target, Some(&cancelled))
                })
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
    ) {
        let client = self.curseforge_client();
        let cancelled = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        let icons_dir = self.icons_dir();
        let fetch_icon = icon.is_empty();
        self.modpack_install = Some(PackInstall {
            target: InstallTarget {
                name,
                group,
                icon,
                icons_dir: Some(icons_dir.clone()),
                origin: Some(ManagedOrigin::CurseForge(FlameOrigin {
                    project_id,
                    version_id: file_id,
                })),
                trusted_source: false,
                update: None,
            },
            cancelled: cancelled.clone(),
            progress: progress.clone(),
            stage: InstallStage::Downloading,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let client = client?;
                let archive = client.pack_archive(project_id, file_id)?;
                anyhow::ensure!(
                    archive.download_url.is_some(),
                    "This modpack is blocked for third-party launchers. Download it through CurseForge and import the local archive."
                );
                let file = curseforge::download_file(&archive, &cancelled, |done, total| {
                    progress.set(done, total);
                })?;
                let pack = Store::prepare_flame_pack_file(file)?;
                let suggested_icon = if fetch_icon && !cancelled.load(Ordering::Relaxed) {
                    client.pack_details(project_id).ok().and_then(|details| {
                        let url = details.logo.as_ref()?.download_url()?;
                        let slug_or_id = if details.slug.is_empty() {
                            details.id.to_string()
                        } else {
                            details.slug.clone()
                        };
                        let key =
                            sanitize_icon_key(&format!("curseforge_{slug_or_id}"), "curseforge");
                        curseforge::pack_icon(url)
                            .ok()
                            .and_then(|rgba| install_icon_image(&icons_dir, &key, &rgba, true).ok())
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
            name: instance.name.clone(),
            group: instance.group.clone(),
            icon: instance.icon.clone(),
            icons_dir: None,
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
        let cancelled = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: progress.clone(),
            stage: InstallStage::Downloading,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let report = |done, total| progress.set(done, total);
                match source {
                    ModrinthUpdateSource::File(path) => Store::prepare_mrpack(&path),
                    ModrinthUpdateSource::Url(url) => {
                        archive_input::download_remote(&url, &cancelled, report)
                            .and_then(|file| Store::prepare_mrpack_file(file.into_file()))
                    }
                    ModrinthUpdateSource::Release { archive, .. } => {
                        modrinth::download_pack_archive(&archive, &cancelled, report)
                            .and_then(Store::prepare_mrpack_file)
                    }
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
            name: instance.name.clone(),
            group: instance.group.clone(),
            icon: instance.icon.clone(),
            icons_dir: None,
            origin,
            trusted_source,
            update: Some(UpdateTarget {
                instance,
                keep_saves,
                allow_missing_index: true,
            }),
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        self.modpack_install = Some(PackInstall {
            target,
            cancelled: cancelled.clone(),
            progress: progress.clone(),
            stage: InstallStage::Downloading,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                let report = |done, total| progress.set(done, total);
                match source {
                    FlameUpdateSource::File(path) => Store::prepare_flame_pack(&path),
                    FlameUpdateSource::Url(url) => archive_input::download_remote(&url, &cancelled, report)
                        .and_then(|file| Store::prepare_flame_pack_file(file.into_file())),
                    FlameUpdateSource::Release { project_id, file_id } => {
                        let archive = client?.pack_archive(project_id, file_id)?;
                        anyhow::ensure!(
                            archive.download_url.is_some(),
                            "This modpack is blocked for third-party launchers. Download it through CurseForge and import via Update From File."
                        );
                        let file = curseforge::download_file(&archive, &cancelled, report)?;
                        Store::prepare_flame_pack_file(file)
                    }
                }
            });
            let _ = tx.send(Event::ModpackPrepared(
                result.map(|pack| PreparedArchive::CurseForge(pack, None)),
            ));
            ctx.request_repaint();
        });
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
            let instance = open_install_store(root, target.icons_dir.clone())?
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
            let store = open_install_store(root, target.icons_dir.clone())?;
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
        let target = InstallTarget {
            name: String::new(),
            group: "Fixtures".into(),
            icon: "grass".into(),
            icons_dir: None,
            origin: None,
            trusted_source: false,
            update: None,
        };
        let PreparedArchive::Imported(instance) = prepare_archive(&source, root, &target, None)?
        else {
            anyhow::bail!("Technic ZIP did not produce an instance");
        };
        assert_eq!(instance.name, "Technic Fixture");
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
            name: "Local Pack".into(),
            group: String::new(),
            icon: String::new(),
            icons_dir: Some(icons_dir.clone()),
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

        let store = open_install_store(root, target.icons_dir.clone())?;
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
