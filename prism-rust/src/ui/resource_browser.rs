use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use eframe::egui::{self, Align, Context, Id, Layout, Margin, RichText, Ui, Vec2, vec2};

use super::browser_ui::{IconCache, insert_icon_request};
use super::modpack_browser::{Request, SEARCH_DELAY, spawn_request};
use super::pressed_enter;
use super::widgets;
use super::{
    MessageBoxResult, MessageBoxSpec, MessageBoxState, MessageButton, MessageSegment,
    show_embedded_message_modal,
};
use crate::curseforge::{
    self, CurseForgeClient, FlameFilters, FlameResolvedFile, FlameSearchItem, FlameSort, FlameVersion,
};
use crate::instances::resources::{
    PwTomlDependency, PwTomlMetadata, ResourceEntry, ResourceKind, hash_file_sha512, write_pw_toml,
};
use crate::modrinth::{self, PackFilters, PackProject, PackSort, PackVersion};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) enum UpdateChannel {
    ReleasesOnly,
    ReleasesAndBetas,
    #[default]
    AllReleases,
}

impl UpdateChannel {
    pub(in crate::ui) fn from_preference(s: &str) -> Self {
        let lower = s.to_ascii_lowercase();
        if lower.contains("release") && lower.contains("only") {
            Self::ReleasesOnly
        } else if lower.contains("beta") && !lower.contains("alpha") {
            Self::ReleasesAndBetas
        } else {
            Self::AllReleases
        }
    }

    pub(in crate::ui) fn matches(self, version_type: &str) -> bool {
        let norm = normalize_release_type(version_type);
        match self {
            Self::ReleasesOnly => norm == "Release",
            Self::ReleasesAndBetas => matches!(norm, "Release" | "Beta"),
            Self::AllReleases => matches!(norm, "Release" | "Beta" | "Alpha" | "Unknown"),
        }
    }
}

pub(in crate::ui) fn normalize_release_type(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "release" | "1" => "Release",
        "beta" | "2" => "Beta",
        "alpha" | "3" => "Alpha",
        _ => "Unknown",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum ProviderTab {
    Modrinth,
    CurseForge,
}

impl ProviderTab {
    pub(in crate::ui) const ALL: [Self; 2] = [Self::Modrinth, Self::CurseForge];

    pub(in crate::ui) fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("flame") || s.eq_ignore_ascii_case("curseforge") {
            Self::CurseForge
        } else {
            Self::Modrinth
        }
    }

    pub(in crate::ui) fn as_toml_str(self) -> &'static str {
        match self {
            Self::Modrinth => "modrinth",
            Self::CurseForge => "flame",
        }
    }

    pub(in crate::ui) fn label(self) -> &'static str {
        match self {
            Self::Modrinth => "Modrinth",
            Self::CurseForge => "CurseForge",
        }
    }

    pub(in crate::ui) fn icon_key(self) -> &'static str {
        match self {
            Self::Modrinth => "modrinth",
            Self::CurseForge => "flame",
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct UnifiedDependency {
    pub(in crate::ui) project_id: Option<String>,
    pub(in crate::ui) version_id: Option<String>,
    pub(in crate::ui) dep_type: String,
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct UnifiedVersion {
    pub(in crate::ui) id: String,
    pub(in crate::ui) project_id: String,
    pub(in crate::ui) name: String,
    pub(in crate::ui) version_number: String,
    pub(in crate::ui) version_type: String,
    pub(in crate::ui) game_versions: Vec<String>,
    pub(in crate::ui) loaders: Vec<String>,
    pub(in crate::ui) changelog: Option<String>,
    pub(in crate::ui) filename: String,
    pub(in crate::ui) size: u64,
    pub(in crate::ui) download_url: Option<String>,
    pub(in crate::ui) browser_download_url: Option<String>,
    pub(in crate::ui) sha1: Option<String>,
    pub(in crate::ui) sha512: Option<String>,
    pub(in crate::ui) md5: Option<String>,
    pub(in crate::ui) curseforge_file_id: Option<u32>,
    pub(in crate::ui) dependencies: Vec<UnifiedDependency>,
}

impl UnifiedVersion {
    pub(in crate::ui) fn from_modrinth(v: PackVersion) -> Self {
        let version_type = normalize_release_type(&v.version_type).to_owned();
        Self {
            id: v.id,
            project_id: v.project_id,
            name: v.name,
            version_number: v.version_number,
            version_type,
            game_versions: v.game_versions,
            loaders: v.loaders,
            changelog: v.changelog,
            filename: v.archive.filename,
            size: v.archive.size,
            download_url: (!v.archive.url.is_empty()).then_some(v.archive.url),
            browser_download_url: None,
            sha1: v.archive.sha1,
            sha512: v.archive.sha512,
            md5: None,
            curseforge_file_id: None,
            dependencies: v
                .dependencies
                .into_iter()
                .map(|d| UnifiedDependency {
                    project_id: d.project_id,
                    version_id: d.version_id,
                    dep_type: d.dependency_type,
                })
                .collect(),
        }
    }

    pub(in crate::ui) fn from_curseforge(v: FlameVersion) -> Self {
        let release = normalize_release_type(match v.release_type {
            1 => "release",
            2 => "beta",
            3 => "alpha",
            _ => "unknown",
        });
        Self {
            id: v.id.to_string(),
            project_id: v.archive.project_id.to_string(),
            name: v.name.clone(),
            version_number: v.name,
            version_type: release.to_owned(),
            game_versions: v.game_versions,
            loaders: v.loaders,
            changelog: None,
            filename: v.archive.file_name,
            size: v.archive.size,
            download_url: v.archive.download_url,
            browser_download_url: v.archive.browser_download_url,
            sha1: v.archive.sha1,
            sha512: None,
            md5: v.archive.md5,
            curseforge_file_id: Some(v.archive.file_id),
            dependencies: Vec::new(),
        }
    }

    pub(in crate::ui) fn display_label(&self, installed: bool, selected: bool) -> String {
        let base = if !self.version_number.is_empty() {
            &self.version_number
        } else {
            &self.name
        };
        let mut text = if !self.name.is_empty() && self.name != *base {
            format!("{} ({})", self.name, base)
        } else {
            base.to_owned()
        };
        text.push_str(&format!(" [{}]", self.version_type));
        if installed {
            text.push_str(" [installed]");
        }
        if selected {
            text.push_str(" [selected]");
        }
        text
    }
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct UnifiedProject {
    pub(in crate::ui) provider: ProviderTab,
    pub(in crate::ui) id: String,
    pub(in crate::ui) slug: String,
    pub(in crate::ui) title: String,
    pub(in crate::ui) description: String,
    pub(in crate::ui) author: String,
    pub(in crate::ui) icon_url: Option<String>,
    pub(in crate::ui) website_url: Option<String>,
}

impl UnifiedProject {
    fn from_modrinth(p: PackProject, project_type: &str) -> Self {
        let slug = p.slug.unwrap_or_else(|| p.id.clone());
        let website_url = Some(format!("https://modrinth.com/{project_type}/{slug}"));
        Self {
            provider: ProviderTab::Modrinth,
            id: p.id,
            slug,
            title: p.title,
            description: p.description,
            author: p.author.unwrap_or_default(),
            icon_url: p.icon_url,
            website_url,
        }
    }

    fn from_curseforge(p: FlameSearchItem) -> Self {
        let author = p
            .authors
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let icon_url = p
            .logo
            .as_ref()
            .and_then(|l| l.download_url())
            .map(ToOwned::to_owned);
        Self {
            provider: ProviderTab::CurseForge,
            id: p.id.to_string(),
            slug: if p.slug.is_empty() {
                p.id.to_string()
            } else {
                p.slug
            },
            title: p.name,
            description: p.summary,
            author,
            icon_url,
            website_url: p.links.website_url,
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct UnifiedSearchPage {
    pub(in crate::ui) projects: Vec<UnifiedProject>,
    pub(in crate::ui) next_offset: Option<usize>,
    pub(in crate::ui) total: usize,
    pub(in crate::ui) direct_match: bool,
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct UnifiedDetails {
    pub(in crate::ui) title: String,
    pub(in crate::ui) author: String,
    pub(in crate::ui) body: String,
    pub(in crate::ui) website_url: Option<String>,
    pub(in crate::ui) issues_url: Option<String>,
    pub(in crate::ui) wiki_url: Option<String>,
    pub(in crate::ui) source_url: Option<String>,
    pub(in crate::ui) discord_url: Option<String>,
    pub(in crate::ui) archived: bool,
}

impl UnifiedDetails {
    fn from_modrinth(p: PackProject, project_type: &str) -> Self {
        let slug = p.slug.unwrap_or_else(|| p.id.clone());
        let body = p
            .body
            .filter(|b| !b.trim().is_empty())
            .unwrap_or(p.description);
        Self {
            title: p.title,
            author: p.author.unwrap_or_default(),
            body,
            website_url: Some(format!("https://modrinth.com/{project_type}/{slug}")),
            issues_url: p.issues_url,
            wiki_url: p.wiki_url,
            source_url: p.source_url,
            discord_url: p.discord_url,
            archived: p.status.as_deref() == Some("archived"),
        }
    }

    fn from_curseforge(p: FlameSearchItem) -> Self {
        let author = p
            .authors
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let body = p
            .description
            .filter(|b| !b.trim().is_empty())
            .unwrap_or(p.summary);
        Self {
            title: p.name,
            author,
            body,
            website_url: p.links.website_url,
            issues_url: p.links.issues_url,
            wiki_url: p.links.wiki_url,
            source_url: p.links.source_url,
            discord_url: None,
            archived: false,
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct DownloadReport {
    pub(in crate::ui) installed: usize,
    pub(in crate::ui) warnings: Vec<String>,
    pub(in crate::ui) blocked: Vec<(String, String, Option<String>)>,
}

pub(in crate::ui) enum ResourceBrowserEvent {
    Search(u64, ProviderTab, Result<UnifiedSearchPage>),
    Versions(u64, ProviderTab, String, Result<Vec<UnifiedVersion>>),
    Details(u64, ProviderTab, String, Result<UnifiedDetails>),
    Categories(u64, ProviderTab, Result<Vec<(String, String)>>),
    Icon(String, u64, Result<image::RgbaImage>),
    DownloadFinished(u64, Result<DownloadReport>),
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct PendingResourceUpdate {
    pub(in crate::ui) name: String,
    pub(in crate::ui) old_path: PathBuf,
    pub(in crate::ui) enabled: bool,
    pub(in crate::ui) provider: ProviderTab,
    pub(in crate::ui) old_version: String,
    pub(in crate::ui) new_version: UnifiedVersion,
    pub(in crate::ui) slug: String,
    pub(in crate::ui) required_by: Vec<String>,
    pub(in crate::ui) maybe_installed: bool,
    pub(in crate::ui) checked: bool,
    pub(in crate::ui) target_folder: PathBuf,
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct ResourceUpdateReport {
    pub(in crate::ui) checked_count: usize,
    pub(in crate::ui) first_checked_name: Option<String>,
    pub(in crate::ui) used_all: bool,
    pub(in crate::ui) kind: ResourceKind,
    pub(in crate::ui) updates: Vec<PendingResourceUpdate>,
    pub(in crate::ui) failed_checks: Vec<(String, String, Option<String>)>,
    pub(in crate::ui) skipped_no_metadata: Vec<String>,
    pub(in crate::ui) warnings: Vec<String>,
}

pub(in crate::ui) enum ResourceUpdateCheckEvent {
    Completed(u64, ResourceUpdateReport),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) struct ResourceBrowserFilters {
    pub(in crate::ui) mc_versions: Vec<String>,
    pub(in crate::ui) mc_version_input: String,
    pub(in crate::ui) loaders: Vec<String>,
    pub(in crate::ui) release_types: Vec<String>,
    pub(in crate::ui) categories: Vec<String>,
    pub(in crate::ui) open_source: bool,
    pub(in crate::ui) hide_installed: bool,
    pub(in crate::ui) override_loaders: bool,
}

impl ResourceBrowserFilters {
    pub(in crate::ui) fn for_instance(
        kind: ResourceKind,
        mc_version: &str,
        instance_loaders: &[String],
        override_loaders: bool,
    ) -> Self {
        let mc_versions = if !mc_version.trim().is_empty() {
            vec![mc_version.trim().to_owned()]
        } else {
            Vec::new()
        };
        let loaders = if kind.is_mod_like() && !override_loaders {
            instance_loaders.to_vec()
        } else {
            Vec::new()
        };
        Self {
            mc_version_input: mc_versions.join(" "),
            mc_versions,
            loaders,
            release_types: Vec::new(),
            categories: Vec::new(),
            open_source: false,
            hide_installed: false,
            override_loaders,
        }
    }

    fn to_modrinth(&self) -> PackFilters {
        PackFilters {
            loaders: self.loaders.clone(),
            minecraft_versions: self.mc_versions.clone(),
            categories: self.categories.clone(),
            release_types: self.release_types.clone(),
            open_source: self.open_source,
            exclude_disclosures: Vec::new(),
        }
    }

    fn to_curseforge(&self) -> FlameFilters {
        FlameFilters {
            loaders: self.loaders.clone(),
            minecraft_version: self.mc_versions.first().cloned(),
            categories: self
                .categories
                .iter()
                .filter_map(|c| c.parse::<u32>().ok())
                .collect(),
            release_types: self.release_types.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct SelectedDownload {
    pub(in crate::ui) provider: ProviderTab,
    pub(in crate::ui) project: UnifiedProject,
    pub(in crate::ui) version: UnifiedVersion,
    pub(in crate::ui) target_folder: PathBuf,
    pub(in crate::ui) kind: ResourceKind,
    pub(in crate::ui) enabled: bool,
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct ChangingResource {
    pub(in crate::ui) old_path: PathBuf,
    pub(in crate::ui) name: String,
    pub(in crate::ui) provider: ProviderTab,
    pub(in crate::ui) project_id: String,
    pub(in crate::ui) installed_version_id: Option<String>,
    pub(in crate::ui) installed_sha512: Option<String>,
    pub(in crate::ui) enabled: bool,
}

struct ActiveSelection {
    project: UnifiedProject,
    details: Request<UnifiedDetails>,
    versions: Request<Vec<UnifiedVersion>>,
    version_index: usize,
}

pub(in crate::ui) struct ResourceBrowserModal {
    pub(in crate::ui) kind: ResourceKind,
    pub(in crate::ui) target_folder: PathBuf,
    pub(in crate::ui) instance_mc_version: String,
    pub(in crate::ui) instance_loaders: Vec<String>,
    pub(in crate::ui) installed_ids: HashSet<String>,
    pub(in crate::ui) active_provider: ProviderTab,
    pub(in crate::ui) flame_client: Option<Arc<CurseForgeClient>>,
    pub(in crate::ui) search_query: String,
    pub(in crate::ui) submitted_query: Option<String>,
    pub(in crate::ui) search_deadline: Option<Instant>,
    pub(in crate::ui) filters_open: bool,
    pub(in crate::ui) filters: ResourceBrowserFilters,
    pub(in crate::ui) mr_sort: PackSort,
    pub(in crate::ui) cf_sort: FlameSort,
    pub(in crate::ui) mr_categories: Request<Vec<(String, String)>>,
    pub(in crate::ui) cf_categories: Request<Vec<(String, String)>>,
    pub(in crate::ui) search_request: Request<()>,
    pub(in crate::ui) projects: Vec<UnifiedProject>,
    pub(in crate::ui) search_offset: usize,
    pub(in crate::ui) next_offset: Option<usize>,
    selection: Option<ActiveSelection>,
    pub(in crate::ui) icons: IconCache<String, Request<egui::TextureHandle>>,
    pub(in crate::ui) selected_downloads: Vec<SelectedDownload>,
    pub(in crate::ui) changing: Option<ChangingResource>,
    pub(in crate::ui) review_step: bool,
    pub(in crate::ui) confirm_close: bool,
    pub(in crate::ui) confirm_close_state: MessageBoxState,
    pub(in crate::ui) downloading: bool,
    pub(in crate::ui) download_request_id: u64,
}

impl ResourceBrowserModal {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::ui) fn new_download(
        kind: ResourceKind,
        target_folder: PathBuf,
        instance_mc_version: String,
        instance_loaders: Vec<String>,
        installed_ids: HashSet<String>,
        override_loaders: bool,
        flame_client: Option<CurseForgeClient>,
    ) -> Self {
        let filters = ResourceBrowserFilters::for_instance(
            kind,
            &instance_mc_version,
            &instance_loaders,
            override_loaders,
        );
        Self {
            kind,
            target_folder,
            instance_mc_version,
            instance_loaders,
            installed_ids,
            active_provider: ProviderTab::Modrinth,
            flame_client: flame_client.map(Arc::new),
            search_query: String::new(),
            submitted_query: None,
            search_deadline: None,
            filters_open: false,
            filters,
            mr_sort: PackSort::Relevance,
            cf_sort: FlameSort::Featured,
            mr_categories: Request::Idle,
            cf_categories: Request::Idle,
            search_request: Request::Idle,
            projects: Vec::new(),
            search_offset: 0,
            next_offset: None,
            selection: None,
            icons: IconCache::default(),
            selected_downloads: Vec::new(),
            changing: None,
            review_step: false,
            confirm_close: false,
            confirm_close_state: MessageBoxState::default(),
            downloading: false,
            download_request_id: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::ui) fn new_change_version(
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        kind: ResourceKind,
        target_folder: PathBuf,
        instance_mc_version: String,
        instance_loaders: Vec<String>,
        changing: ChangingResource,
        override_loaders: bool,
        flame_client: Option<CurseForgeClient>,
    ) -> Self {
        let mut modal = Self::new_download(
            kind,
            target_folder,
            instance_mc_version,
            instance_loaders,
            HashSet::new(),
            override_loaders,
            flame_client,
        );
        modal.active_provider = changing.provider;
        let project = UnifiedProject {
            provider: changing.provider,
            id: changing.project_id.clone(),
            slug: String::new(),
            title: changing.name.clone(),
            description: String::new(),
            author: String::new(),
            icon_url: None,
            website_url: None,
        };
        modal.changing = Some(changing);
        modal.select_project(ctx, tx, project);
        modal
    }

    pub(in crate::ui) fn title(&self) -> String {
        if let Some(ch) = &self.changing {
            return format!("Change {} version", ch.name);
        }
        format!("Download {}", self.kind.display_name().to_lowercase())
    }

    pub(in crate::ui) fn receive(
        &mut self,
        event: ResourceBrowserEvent,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
    ) -> Option<Result<DownloadReport>> {
        match event {
            ResourceBrowserEvent::Search(id, provider, result) => {
                if provider != self.active_provider {
                    return None;
                }
                let mapped = result.map(|page| {
                    for project in page.projects {
                        if !self.projects.iter().any(|p| p.id == project.id) {
                            self.projects.push(project);
                        }
                    }
                    self.next_offset = page.next_offset.filter(|_| self.projects.len() < page.total);
                    if page.direct_match && self.projects.len() == 1 {
                        let first = self.projects[0].clone();
                        self.select_project(ctx, tx, first);
                    }
                });
                self.search_request.receive(id, mapped);
                None
            }
            ResourceBrowserEvent::Versions(id, provider, project_id, result) => {
                if let Some(sel) = &mut self.selection
                    && sel.project.provider == provider
                    && sel.project.id == project_id
                {
                    sel.versions.receive(id, result);
                }
                None
            }
            ResourceBrowserEvent::Details(id, provider, project_id, result) => {
                if let Some(sel) = &mut self.selection
                    && sel.project.provider == provider
                    && sel.project.id == project_id
                {
                    sel.details.receive(id, result);
                }
                None
            }
            ResourceBrowserEvent::Categories(id, provider, result) => {
                match provider {
                    ProviderTab::Modrinth => self.mr_categories.receive(id, result),
                    ProviderTab::CurseForge => self.cf_categories.receive(id, result),
                }
                None
            }
            ResourceBrowserEvent::Icon(url, id, result) => {
                let matches = matches!(
                    self.icons.peek(&url),
                    Some(Request::Loading(expected)) if *expected == id
                );
                if matches && let Some(req) = self.icons.get_mut(&url) {
                    req.receive(
                        id,
                        result.map(|rgba| {
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            let pixels = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                            ctx.load_texture(url, pixels, egui::TextureOptions::LINEAR)
                        }),
                    );
                }
                None
            }
            ResourceBrowserEvent::DownloadFinished(id, result) => {
                if self.downloading && self.download_request_id == id {
                    self.downloading = false;
                    return Some(result);
                }
                None
            }
        }
    }

    fn select_project(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        project: UnifiedProject,
    ) {
        let project_id = project.id.clone();
        let provider = project.provider;
        let kind = self.kind;
        let filters = self.filters.clone();

        let details = match provider {
            ProviderTab::Modrinth => {
                let pid = project_id.clone();
                let pt = kind.modrinth_project_type().to_owned();
                spawn_request(ctx, tx, move |id| {
                    super::Event::ResourceBrowser(ResourceBrowserEvent::Details(
                        id,
                        provider,
                        pid.clone(),
                        modrinth::pack_details(&pid).map(|d| UnifiedDetails::from_modrinth(d, &pt)),
                    ))
                })
            }
            ProviderTab::CurseForge => {
                if let (Some(client), Ok(cf_id)) = (self.flame_client.clone(), project_id.parse::<u32>()) {
                    let pid = project_id.clone();
                    spawn_request(ctx, tx, move |id| {
                        super::Event::ResourceBrowser(ResourceBrowserEvent::Details(
                            id,
                            provider,
                            pid,
                            client.pack_details(cf_id).map(UnifiedDetails::from_curseforge),
                        ))
                    })
                } else {
                    Request::Failed("CurseForge API key is not configured.".into())
                }
            }
        };

        let versions = match provider {
            ProviderTab::Modrinth => {
                let pid = project_id.clone();
                let mr_filters = filters.to_modrinth();
                spawn_request(ctx, tx, move |id| {
                    super::Event::ResourceBrowser(ResourceBrowserEvent::Versions(
                        id,
                        provider,
                        pid.clone(),
                        modrinth::pack_versions(&pid, &mr_filters)
                            .map(|vs| vs.into_iter().map(UnifiedVersion::from_modrinth).collect()),
                    ))
                })
            }
            ProviderTab::CurseForge => {
                if let (Some(client), Ok(cf_id)) = (self.flame_client.clone(), project_id.parse::<u32>()) {
                    let pid = project_id.clone();
                    let cf_filters = filters.to_curseforge();
                    let class_id = kind.curseforge_class_id();
                    spawn_request(ctx, tx, move |id| {
                        super::Event::ResourceBrowser(ResourceBrowserEvent::Versions(
                            id,
                            provider,
                            pid,
                            client
                                .project_versions(Some(class_id), cf_id, &cf_filters)
                                .map(|vs| vs.into_iter().map(UnifiedVersion::from_curseforge).collect()),
                        ))
                    })
                } else {
                    Request::Failed("CurseForge API key is not configured.".into())
                }
            }
        };

        self.selection = Some(ActiveSelection {
            project,
            details,
            versions,
            version_index: 0,
        });
    }

    fn start_search(&mut self, ctx: &Context, tx: &mpsc::Sender<super::Event>, offset: usize) {
        if offset == 0 {
            self.projects.clear();
            self.icons.clear();
            self.selection = None;
            self.next_offset = None;
        }
        self.search_deadline = None;
        self.search_offset = offset;
        let query = self.submitted_query.clone().unwrap_or_default();
        let kind = self.kind;
        let filters = self.filters.clone();
        match self.active_provider {
            ProviderTab::Modrinth => {
                let sort = self.mr_sort;
                let pt = kind.modrinth_project_type().to_owned();
                let mr_filters = filters.to_modrinth();
                self.search_request = spawn_request(ctx, tx, move |id| {
                    let res = modrinth::search_resources(&pt, &query, sort, &mr_filters, offset).map(
                        |page| UnifiedSearchPage {
                            projects: page
                                .packs
                                .into_iter()
                                .map(|p| UnifiedProject::from_modrinth(p, &pt))
                                .collect(),
                            next_offset: page.next_offset,
                            total: page.total,
                            direct_match: page.direct_match,
                        },
                    );
                    super::Event::ResourceBrowser(ResourceBrowserEvent::Search(
                        id,
                        ProviderTab::Modrinth,
                        res,
                    ))
                });
            }
            ProviderTab::CurseForge => {
                let Some(client) = self.flame_client.clone() else {
                    self.search_request = Request::Failed(
                        "CurseForge API key is not configured. Add a CurseForge API key in Settings -> APIs to browse CurseForge."
                            .into(),
                    );
                    return;
                };
                let sort = self.cf_sort;
                let class_id = kind.curseforge_class_id();
                let cf_filters = filters.to_curseforge();
                self.search_request = spawn_request(ctx, tx, move |id| {
                    let res = client
                        .search_by_class(class_id, &query, sort, &cf_filters, offset)
                        .map(|page| UnifiedSearchPage {
                            projects: page
                                .packs
                                .into_iter()
                                .map(UnifiedProject::from_curseforge)
                                .collect(),
                            next_offset: page.next_offset,
                            total: page.total,
                            direct_match: page.direct_match,
                        });
                    super::Event::ResourceBrowser(ResourceBrowserEvent::Search(
                        id,
                        ProviderTab::CurseForge,
                        res,
                    ))
                });
            }
        }
    }

    pub(in crate::ui) fn show(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        artwork: &mut super::Artwork,
        root: &Path,
        override_loaders_pref: &mut bool,
        mod_dependencies_disabled: bool,
    ) -> BrowserAction {
        let mut action = BrowserAction::KeepOpen;
        let screen = ctx.screen_rect().size();
        let dlg_w = (screen.x * 0.85).clamp(620.0, 980.0);
        let dlg_h = (screen.y * 0.82).clamp(440.0, 700.0);

        let title = self.title();
        let modal_id = Id::new("resource_download_modal");
        let modal = egui::Modal::new(modal_id).show(ctx, |ui| {
            ui.set_width(dlg_w);
            ui.set_height(dlg_h);
            ui.heading(&title);
            ui.separator();

            if self.downloading {
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Downloading selected resources…");
                });
                return;
            }

            if self.review_step {
                action = self.show_review_step(ui, ctx, tx, mod_dependencies_disabled);
                return;
            }

            let body_h = (dlg_h - 68.0).max(260.0);
            if self.changing.is_some() {
                ui.allocate_ui_with_layout(
                    vec2(dlg_w, body_h),
                    Layout::top_down(Align::Min),
                    |ui| {
                        action = self.show_change_version_body(ui, ctx, tx, dlg_w, body_h);
                    },
                );
            } else {
                ui.allocate_ui_with_layout(
                    vec2(dlg_w, body_h),
                    Layout::left_to_right(Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let sidebar_w = 128.0_f32;
                        let (base_bg, _) = super::Launcher::prism_base_colors(ui.visuals());
                        let (hi_bg, hi_fg) = super::Launcher::prism_highlight_colors(ui.visuals());
                        let border = ui.visuals().widgets.noninteractive.bg_stroke;
                        egui::Frame::new()
                            .fill(base_bg)
                            .stroke(border)
                            .corner_radius(0.0)
                            .inner_margin(Margin::same(1))
                            .show(ui, |ui| {
                                ui.set_width(sidebar_w);
                                ui.set_height((body_h - 2.0).max(160.0));
                                for provider in ProviderTab::ALL {
                                    let selected = self.active_provider == provider;
                                    let (rect, resp) = ui.allocate_exact_size(
                                        vec2(sidebar_w, 32.0),
                                        egui::Sense::click(),
                                    );
                                    if selected {
                                        ui.painter().rect_filled(rect, 0.0, hi_bg);
                                    } else if resp.hovered() {
                                        ui.painter().rect_filled(
                                            rect,
                                            0.0,
                                            ui.visuals().widgets.hovered.bg_fill,
                                        );
                                    }
                                    if let Some(tex) = artwork.glyphs.get(provider.icon_key()) {
                                        egui::Image::new(tex).paint_at(
                                            ui,
                                            egui::Rect::from_min_size(
                                                egui::pos2(rect.left() + 8.0, rect.center().y - 9.0),
                                                Vec2::splat(18.0),
                                            ),
                                        );
                                    }
                                    let fg = if selected {
                                        hi_fg
                                    } else {
                                        ui.visuals().text_color()
                                    };
                                    ui.painter().text(
                                        egui::pos2(rect.left() + 32.0, rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        provider.label(),
                                        egui::FontId::proportional(12.5),
                                        fg,
                                    );
                                    if resp.clicked() && self.active_provider != provider {
                                        self.active_provider = provider;
                                        self.projects.clear();
                                        self.icons.clear();
                                        self.selection = None;
                                        self.next_offset = None;
                                        self.search_request = Request::Idle;
                                        self.submitted_query = None;
                                    }
                                }
                            });

                        let right_w = (dlg_w - sidebar_w - 14.0).max(320.0);
                        ui.allocate_ui_with_layout(
                            vec2(right_w, body_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(right_w);
                                self.show_browser_pane(
                                    ui,
                                    ctx,
                                    tx,
                                    right_w,
                                    body_h,
                                    override_loaders_pref,
                                );
                            },
                        );
                    },
                );
            }

            if self.changing.is_none() {
                ui.add_space(4.0);
                ui.allocate_ui_with_layout(vec2(dlg_w, 26.0), Layout::left_to_right(Align::Center), |ui| {
                    if ui.button("Help").clicked() {
                        let slug = match self.kind {
                            ResourceKind::Mods | ResourceKind::CoreMods | ResourceKind::NilMods => "Download-mods",
                            ResourceKind::ResourcePacks | ResourceKind::TexturePacks => "Download-resource-packs",
                            ResourceKind::DataPacks => "Download-data-packs",
                            ResourceKind::ShaderPacks => "Download-shader-packs",
                        };
                        ctx.open_url(egui::OpenUrl::new_tab(format!(
                            "https://prismlauncher.org/wiki/help-pages/{slug}/"
                        )));
                    }
                    let count = self.selected_downloads.len();
                    if count > 0 {
                        ui.label(RichText::new(format!("{count} selected")).weak());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            if self.selected_downloads.is_empty() {
                                action = BrowserAction::Close;
                            } else {
                                self.confirm_close = true;
                                self.confirm_close_state = MessageBoxState::default();
                            }
                        }
                        let review_resp = ui
                            .add_enabled(
                                count > 0,
                                egui::Button::new("Review and confirm"),
                            )
                            .on_hover_text(
                                "Opens a new popup to review your selected resources and confirm your selection. Shortcut: Ctrl+Return",
                            );
                        let ctrl_enter = count > 0
                            && !self.confirm_close
                            && ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
                            });
                        if review_resp.clicked() || ctrl_enter {
                            self.review_step = true;
                        }
                    });
                });
            }
        });

        if self.confirm_close {
            let spec = MessageBoxSpec::question(
                "resource_download_confirm_close",
                "Confirmation Needed",
                format!(
                    "You have {} selected resources.\nAre you sure you want to close this dialog?",
                    self.selected_downloads.len()
                ),
            )
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("no");
            match show_embedded_message_modal(
                ctx,
                artwork,
                root,
                &spec,
                &mut self.confirm_close_state,
            ) {
                MessageBoxResult::Pending => {}
                MessageBoxResult::Triggered("yes") => {
                    self.confirm_close = false;
                    return BrowserAction::Close;
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                    self.confirm_close = false;
                }
            }
        } else if widgets::dialog_escape(ctx, &modal) && !self.downloading {
            if self.review_step {
                self.review_step = false;
            } else if self.selected_downloads.is_empty() {
                return BrowserAction::Close;
            } else {
                self.confirm_close = true;
                self.confirm_close_state = MessageBoxState::default();
            }
        }

        action
    }

    fn show_browser_pane(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        pane_w: f32,
        pane_h: f32,
        override_loaders_pref: &mut bool,
    ) {
        if self.active_provider == ProviderTab::CurseForge {
            super::browser_ui::centered_italic_note(
                ui,
                "Note: CurseForge allows creators to block access to third-party tools like Prism Launcher. As such, you may need to manually download some mods.",
            );
            ui.add_space(2.0);
        }

        let old_filters = self.filters.clone();
        let old_mr_sort = self.mr_sort;
        let old_cf_sort = self.cf_sort;
        let mut submit_query = false;

        ui.horizontal(|ui| {
            let filter_btn_w = 92.0;
            if ui
                .add_sized([filter_btn_w, 22.0], egui::Button::new("Filter options"))
                .clicked()
            {
                self.filters_open = !self.filters_open;
            }
            let search_w = (pane_w - filter_btn_w - 8.0).max(80.0);
            let resp = super::browser_ui::search_input(
                ui,
                &mut self.search_query,
                search_w,
                &format!("Search for {}...", self.kind.display_name().to_lowercase()),
            );
            submit_query = pressed_enter(ui, &resp);
        });
        ui.add_space(4.0);

        let split_h = (pane_h - 92.0).max(150.0);
        let filter_w = if self.filters_open { 172.0 } else { 0.0 };
        let rem_w = (pane_w - if self.filters_open { filter_w + 6.0 } else { 0.0 }).max(180.0);
        let list_w = (rem_w * 0.44).max(130.0);
        let desc_w = (rem_w - list_w - 6.0).max(110.0);

        let mut picked_project: Option<UnifiedProject> = None;
        let mut fetch_next = false;
        let mut visible_icons: Vec<String> = Vec::new();
        let query_changed = self.submitted_query.as_deref() != Some(self.search_query.as_str());

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if self.filters_open {
                super::browser_ui::single_pane_frame(
                    ui,
                    "res_browser_filters",
                    filter_w,
                    split_h,
                    Margin::same(6),
                    |ui| {
                        self.render_filter_panel(ui, override_loaders_pref);
                    },
                );
            }

            super::browser_ui::single_pane_frame(
                ui,
                "res_browser_list",
                list_w,
                split_h,
                Margin::same(2),
                |ui| {
                    if !query_changed {
                        let projects_snapshot = self.projects.clone();
                        for proj in &projects_snapshot {
                            if self.filters.hide_installed
                                && (self.installed_ids.contains(&proj.id)
                                    || self.installed_ids.contains(&proj.slug))
                            {
                                continue;
                            }
                            let selected = self
                                .selection
                                .as_ref()
                                .is_some_and(|s| s.project.id == proj.id);
                            let queued = self
                                .selected_downloads
                                .iter()
                                .any(|d| d.project.id == proj.id && d.provider == proj.provider);
                            let icon = proj
                                .icon_url
                                .as_ref()
                                .and_then(|url| self.icons.get(url))
                                .and_then(Request::ready);
                            let title = if queued {
                                format!("[Selected] {}", proj.title)
                            } else {
                                proj.title.clone()
                            };
                            let desc = if !proj.author.is_empty() {
                                format!("by {} — {}", proj.author, proj.description)
                            } else {
                                proj.description.clone()
                            };
                            let row = ui
                                .push_id((proj.provider as u8, &proj.id), |ui| {
                                    super::ProjectItem::new(
                                        &title,
                                        &desc,
                                        icon,
                                        vec2(48.0, 48.0),
                                        selected,
                                    )
                                    .show(ui)
                                })
                                .inner;
                            if row.clicked() && !selected {
                                picked_project = Some(proj.clone());
                            }
                            if ui.is_rect_visible(row.rect)
                                && let Some(url) = &proj.icon_url
                                && !self.icons.contains_key(url)
                            {
                                visible_icons.push(url.clone());
                            }
                        }
                    }

                    match &self.search_request {
                        Request::Loading(_) => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(format!("Searching {}…", self.active_provider.label()));
                            });
                        }
                        Request::Failed(err) => {
                            ui.colored_label(ui.visuals().error_fg_color, err);
                            if ui.button("Retry").clicked() {
                                fetch_next = true;
                            }
                        }
                        Request::Ready(()) if self.projects.is_empty() => {
                            ui.label("No matching resources found.");
                        }
                        Request::Ready(()) if self.next_offset.is_some() => {
                            if ui.button("Load more").clicked() {
                                fetch_next = true;
                            }
                        }
                        _ => {}
                    }
                },
            );

            super::browser_ui::single_pane_frame(
                ui,
                "res_browser_details",
                desc_w,
                split_h,
                Margin::same(6),
                |ui| self.render_details_pane(ui),
            );
        });

        ui.add_space(4.0);
        ui.allocate_ui_with_layout(vec2(pane_w, 50.0), Layout::top_down(Align::Min), |ui| {
            ui.horizontal(|ui| {
                match self.active_provider {
                    ProviderTab::Modrinth => {
                        egui::ComboBox::from_id_salt("res_mr_sort")
                            .selected_text(self.mr_sort.label())
                            .width(175.0)
                            .truncate()
                            .icon(super::browser_ui::combo_chevron_icon)
                            .show_ui(ui, |ui| {
                                for sort in PackSort::ALL {
                                    ui.selectable_value(&mut self.mr_sort, sort, sort.label());
                                }
                            });
                    }
                    ProviderTab::CurseForge => {
                        egui::ComboBox::from_id_salt("res_cf_sort")
                            .selected_text(self.cf_sort.label())
                            .width(175.0)
                            .truncate()
                            .icon(super::browser_ui::combo_chevron_icon)
                            .show_ui(ui, |ui| {
                                for sort in FlameSort::ALL {
                                    ui.selectable_value(&mut self.cf_sort, sort, sort.label());
                                }
                            });
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let combo_w = (pane_w - 290.0).max(160.0);
                    self.render_version_combo(ui, combo_w);
                    ui.label("Version selected:");
                });
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let toggle_info = self.current_selected_version().map(|(proj, ver)| {
                    let already = self
                        .selected_downloads
                        .iter()
                        .position(|d| d.project.id == proj.id && d.provider == proj.provider);
                    (proj.clone(), ver.clone(), already)
                });
                let singular = self.kind.display_name().trim_end_matches('s').to_ascii_lowercase();
                match toggle_info {
                    Some((proj, ver, existing_idx)) => {
                        let label = if existing_idx.is_some() {
                            format!("Deselect {singular} for download")
                        } else {
                            format!("Select {singular} for download")
                        };
                        if ui.button(label).clicked() {
                            if let Some(idx) = existing_idx {
                                self.selected_downloads.remove(idx);
                            } else {
                                self.selected_downloads.push(SelectedDownload {
                                    provider: proj.provider,
                                    project: proj,
                                    version: ver,
                                    target_folder: self.target_folder.clone(),
                                    kind: self.kind,
                                    enabled: true,
                                });
                            }
                        }
                    }
                    None => {
                        ui.add_enabled(
                            false,
                            egui::Button::new(format!("Select {singular} for download")),
                        );
                    }
                }
            });
        });

        if ui.is_sizing_pass() {
            return;
        }

        let in_flight = self
            .icons
            .values()
            .filter(|r| matches!(r, Request::Loading(_)))
            .count();
        for url in visible_icons.into_iter().take(4usize.saturating_sub(in_flight)) {
            let key = url.clone();
            let provider = self.active_provider;
            insert_icon_request(&mut self.icons, key, || {
                spawn_request(ctx, tx, move |id| {
                    let img = match provider {
                        ProviderTab::Modrinth => modrinth::pack_icon(&url),
                        ProviderTab::CurseForge => curseforge::pack_icon(&url),
                    }
                    .map(|img| image::imageops::thumbnail(&img, 96, 96));
                    super::Event::ResourceBrowser(ResourceBrowserEvent::Icon(url, id, img))
                })
            });
        }

        if self.filters_open {
            match self.active_provider {
                ProviderTab::Modrinth if matches!(self.mr_categories, Request::Idle) => {
                    let pt = self.kind.modrinth_project_type().to_owned();
                    self.mr_categories = spawn_request(ctx, tx, move |id| {
                        let cats = modrinth::resource_categories(&pt)
                            .map(|cs| cs.into_iter().map(|c| (c.clone(), c)).collect());
                        super::Event::ResourceBrowser(ResourceBrowserEvent::Categories(
                            id,
                            ProviderTab::Modrinth,
                            cats,
                        ))
                    });
                }
                ProviderTab::CurseForge if matches!(self.cf_categories, Request::Idle) => {
                    if let Some(client) = self.flame_client.clone() {
                        let class_id = self.kind.curseforge_class_id();
                        self.cf_categories = spawn_request(ctx, tx, move |id| {
                            let cats = client
                                .class_categories(class_id)
                                .map(|cs| cs.into_iter().map(|c| (c.id.to_string(), c.name)).collect());
                            super::Event::ResourceBrowser(ResourceBrowserEvent::Categories(
                                id,
                                ProviderTab::CurseForge,
                                cats,
                            ))
                        });
                    }
                }
                _ => {}
            }
        }

        let initial = self.submitted_query.is_none();
        if query_changed
            || old_filters != self.filters
            || old_mr_sort != self.mr_sort
            || old_cf_sort != self.cf_sort
        {
            self.submitted_query = Some(self.search_query.clone());
            self.projects.clear();
            self.icons.clear();
            self.selection = None;
            self.next_offset = None;
            self.search_request = Request::Idle;
            self.search_deadline = Some(
                Instant::now()
                    + if initial
                        || old_filters != self.filters
                        || old_mr_sort != self.mr_sort
                        || old_cf_sort != self.cf_sort
                    {
                        Duration::ZERO
                    } else {
                        SEARCH_DELAY
                    },
            );
        }

        if submit_query || self.search_deadline.is_some_and(|d| d <= Instant::now()) {
            self.start_search(ctx, tx, 0);
        } else if let Some(deadline) = self.search_deadline {
            ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
        } else if fetch_next {
            let off = self.next_offset.unwrap_or(self.search_offset);
            self.start_search(ctx, tx, off);
        } else if let Some(proj) = picked_project {
            self.select_project(ctx, tx, proj);
        }
    }

    fn show_change_version_body(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        dlg_w: f32,
        body_h: f32,
    ) -> BrowserAction {
        let mut action = BrowserAction::KeepOpen;
        let ch = match &self.changing {
            Some(c) => c.clone(),
            None => return BrowserAction::Close,
        };
        let pane_h = (body_h - 40.0).max(160.0);
        super::browser_ui::single_pane_frame(
            ui,
            "res_change_version_details",
            dlg_w,
            pane_h,
            Margin::same(6),
            |ui| self.render_details_pane(ui),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Version selected:");
            let combo_w = (dlg_w - 310.0).max(150.0);
            self.render_version_combo(ui, combo_w);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Cancel").clicked() {
                    action = BrowserAction::Close;
                }
                if let Some((_, ver)) = self.current_selected_version() {
                    let ver = ver.clone();
                    if ui.button("Change Version").clicked() {
                        let req_id = self.download_request_id.wrapping_add(1);
                        self.download_request_id = req_id;
                        self.downloading = true;
                        let target_folder = self.target_folder.clone();
                        let kind = self.kind;
                        let flame_client = self.flame_client.clone();
                        spawn_replace_single_resource(
                            ctx,
                            tx,
                            req_id,
                            target_folder,
                            kind,
                            ch.old_path,
                            ch.enabled,
                            ch.provider,
                            ch.name,
                            ver,
                            flame_client,
                        );
                    }
                } else {
                    ui.add_enabled(false, egui::Button::new("Change Version"));
                }
            });
        });
        action
    }

    fn render_filter_panel(&mut self, ui: &mut Ui, override_loaders_pref: &mut bool) {
        ui.label("Minecraft version");
        let resp = ui.add(
            egui::TextEdit::singleline(&mut self.filters.mc_version_input)
                .hint_text("Any version")
                .desired_width(ui.available_width()),
        );
        if resp.lost_focus() {
            self.filters.mc_versions = self
                .filters
                .mc_version_input
                .split_whitespace()
                .map(str::to_owned)
                .collect();
        }
        if self.kind.is_mod_like() {
            ui.separator();
            if ui
                .checkbox(&mut self.filters.override_loaders, "Override Mod Loaders")
                .changed()
            {
                *override_loaders_pref = self.filters.override_loaders;
                if !self.filters.override_loaders {
                    self.filters.loaders = self.instance_loaders.clone();
                }
            }
            ui.add_enabled_ui(self.filters.override_loaders || self.instance_loaders.is_empty(), |ui| {
                for (label, key) in [
                    ("Fabric", "fabric"),
                    ("Forge", "forge"),
                    ("NeoForge", "neoforge"),
                    ("Quilt", "quilt"),
                ] {
                    super::modpack_browser::toggle_filter(
                        ui,
                        &mut self.filters.loaders,
                        label,
                        key,
                    );
                }
            });
        }
        ui.separator();
        ui.label("Release type");
        for (label, key) in [
            ("Release", "Release"),
            ("Beta", "Beta"),
            ("Alpha", "Alpha"),
        ] {
            super::modpack_browser::toggle_filter(ui, &mut self.filters.release_types, label, key);
        }
        ui.separator();
        ui.checkbox(&mut self.filters.hide_installed, "Hide already installed");
        if self.active_provider == ProviderTab::Modrinth {
            ui.checkbox(&mut self.filters.open_source, "Open source only");
        }
        ui.separator();
        ui.label("Categories");
        let cat_req = match self.active_provider {
            ProviderTab::Modrinth => &self.mr_categories,
            ProviderTab::CurseForge => &self.cf_categories,
        };
        match cat_req {
            Request::Idle => {
                ui.label("Opening categories…");
            }
            Request::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading…");
                });
            }
            Request::Failed(err) => {
                ui.label(err);
            }
            Request::Ready(cats) => {
                for (key, name) in cats {
                    super::modpack_browser::toggle_filter(
                        ui,
                        &mut self.filters.categories,
                        name,
                        key,
                    );
                }
            }
        }
    }

    fn render_details_pane(&self, ui: &mut Ui) {
        let Some(sel) = &self.selection else {
            return;
        };
        if let Request::Failed(err) = &sel.details {
            ui.colored_label(ui.visuals().error_fg_color, format!("Failed to load details: {err}"));
            ui.separator();
        }
        if let Some(details) = sel.details.ready() {
            if let Some(url) = &details.website_url {
                ui.hyperlink_to(&details.title, url);
            } else {
                ui.strong(&details.title);
            }
            if !details.author.is_empty() {
                ui.label(format!("by {}", details.author));
            }
            if details.archived {
                ui.label(RichText::new("This project has been archived.").strong());
            }
            let links: Vec<(&str, &String)> = [
                ("Issues", &details.issues_url),
                ("Wiki", &details.wiki_url),
                ("Source", &details.source_url),
                ("Discord", &details.discord_url),
            ]
            .into_iter()
            .filter_map(|(k, v)| v.as_ref().map(|u| (k, u)))
            .collect();
            if !links.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for (label, url) in links {
                        ui.hyperlink_to(label, url);
                    }
                });
            }
            ui.separator();
            super::rich_text::render(ui, &details.body);
        } else {
            if let Some(url) = &sel.project.website_url {
                ui.hyperlink_to(&sel.project.title, url);
            } else {
                ui.strong(&sel.project.title);
            }
            if !sel.project.author.is_empty() {
                ui.label(format!("by {}", sel.project.author));
            }
            ui.separator();
            ui.label(&sel.project.description);
        }
    }

    fn render_version_combo(&mut self, ui: &mut Ui, combo_w: f32) {
        let changing_id = self
            .changing
            .as_ref()
            .and_then(|c| c.installed_version_id.clone());
        let changing_sha512 = self
            .changing
            .as_ref()
            .and_then(|c| c.installed_sha512.clone());
        let queued_ver_id = self.selection.as_ref().and_then(|sel| {
            self.selected_downloads
                .iter()
                .find(|d| d.project.id == sel.project.id && d.provider == sel.project.provider)
                .map(|d| d.version.id.clone())
        });
        let Some(sel) = &mut self.selection else {
            super::browser_ui::disabled_version_combo(ui, "res_versions_empty", "", combo_w);
            return;
        };
        let label = match &sel.versions {
            Request::Idle => {
                super::browser_ui::disabled_version_combo(ui, "res_versions_idle", "", combo_w);
                return;
            }
            Request::Loading(_) => {
                super::browser_ui::disabled_version_combo(
                    ui,
                    "res_versions_loading",
                    "Loading versions…",
                    combo_w,
                );
                return;
            }
            Request::Failed(err) => {
                ui.label("Unable to load versions").on_hover_text(err);
                return;
            }
            Request::Ready(vs) => {
                if let Some(v) = vs.get(sel.version_index) {
                    let is_inst = changing_id.as_deref() == Some(v.id.as_str())
                        || (changing_sha512.is_some() && v.sha512 == changing_sha512);
                    let is_sel = queued_ver_id.as_deref() == Some(v.id.as_str());
                    v.display_label(is_inst, is_sel)
                } else {
                    "No matching versions".into()
                }
            }
        };
        if let Request::Ready(vs) = &sel.versions {
            egui::ComboBox::from_id_salt("res_versions_combo")
                .selected_text(label)
                .width(combo_w)
                .truncate()
                .icon(super::browser_ui::combo_chevron_icon)
                .show_ui(ui, |ui| {
                    for (idx, v) in vs.iter().enumerate() {
                        let is_inst = changing_id.as_deref() == Some(v.id.as_str())
                            || (changing_sha512.is_some() && v.sha512 == changing_sha512);
                        let is_sel = queued_ver_id.as_deref() == Some(v.id.as_str());
                        ui.selectable_value(
                            &mut sel.version_index,
                            idx,
                            v.display_label(is_inst, is_sel),
                        );
                    }
                });
        }
    }

    fn current_selected_version(&self) -> Option<(&UnifiedProject, &UnifiedVersion)> {
        let sel = self.selection.as_ref()?;
        let ver = sel.versions.ready()?.get(sel.version_index)?;
        Some((&sel.project, ver))
    }

    fn show_review_step(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        mod_dependencies_disabled: bool,
    ) -> BrowserAction {
        let kind_name = self.kind.display_name().to_lowercase();
        ui.label(format!("You're about to download the following {kind_name}:"));
        ui.add_space(4.0);

        let cols = [
            widgets::DataTableColumn {
                id: "sel",
                title: "",
                sizing: widgets::ColumnSizing::Fixed(26.0),
                sortable: false,
                tooltip: None,
            },
            widgets::DataTableColumn {
                id: "name",
                title: "Name",
                sizing: widgets::ColumnSizing::Stretch { min: 140.0 },
                sortable: false,
                tooltip: None,
            },
            widgets::DataTableColumn {
                id: "file",
                title: "Filename",
                sizing: widgets::ColumnSizing::Stretch { min: 120.0 },
                sortable: false,
                tooltip: None,
            },
            widgets::DataTableColumn {
                id: "prov",
                title: "Provider",
                sizing: widgets::ColumnSizing::Fixed(84.0),
                sortable: false,
                tooltip: None,
            },
            widgets::DataTableColumn {
                id: "type",
                title: "Type",
                sizing: widgets::ColumnSizing::Fixed(64.0),
                sortable: false,
                tooltip: None,
            },
            widgets::DataTableColumn {
                id: "ver",
                title: "Version",
                sizing: widgets::ColumnSizing::Fixed(90.0),
                sortable: false,
                tooltip: None,
            },
        ];
        let mut dummy_sort = None;
        let rows = &mut self.selected_downloads;
        widgets::data_table_frame(
            ui,
            "res_review_download_table",
            ui.available_width(),
            (ui.available_height() - 62.0).max(120.0),
            &cols,
            &mut dummy_sort,
            Some("No resources selected."),
            rows.len(),
            None,
            |ui, row_idx, widths, _row_w| {
                let Some(item) = rows.get_mut(row_idx) else {
                    return;
                };
                let row_h = 22.0;
                ui.allocate_ui_with_layout(vec2(ui.available_width(), row_h), Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.allocate_ui_with_layout(vec2(widths[0], row_h), Layout::centered_and_justified(egui::Direction::LeftToRight), |ui| {
                        ui.checkbox(&mut item.enabled, "");
                    });
                    ui.allocate_ui_with_layout(vec2(widths[1], row_h), Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(&item.project.title).truncate());
                    });
                    ui.allocate_ui_with_layout(vec2(widths[2], row_h), Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(&item.version.filename).truncate());
                    });
                    ui.allocate_ui_with_layout(vec2(widths[3], row_h), Layout::left_to_right(Align::Center), |ui| {
                        ui.label(item.provider.label());
                    });
                    ui.allocate_ui_with_layout(vec2(widths[4], row_h), Layout::left_to_right(Align::Center), |ui| {
                        ui.label(&item.version.version_type);
                    });
                    ui.allocate_ui_with_layout(vec2(widths[5], row_h), Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(&item.version.version_number).truncate());
                    });
                });
            },
        );

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Only resources with a check will be downloaded!").weak());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Cancel").clicked() {
                    self.review_step = false;
                }
                let checked_count = self.selected_downloads.iter().filter(|d| d.enabled).count();
                if ui
                    .add_enabled(checked_count > 0, egui::Button::new("OK"))
                    .clicked()
                {
                    let req_id = self.download_request_id.wrapping_add(1);
                    self.download_request_id = req_id;
                    self.downloading = true;
                    let selected: Vec<SelectedDownload> = self
                        .selected_downloads
                        .iter()
                        .filter(|d| d.enabled)
                        .cloned()
                        .collect();
                    let mc_ver = self.instance_mc_version.clone();
                    let loaders = self.instance_loaders.clone();
                    let resolve_deps = !mod_dependencies_disabled && self.kind.is_mod_like();
                    spawn_download_batch(
                        ctx,
                        tx,
                        req_id,
                        selected,
                        mc_ver,
                        loaders,
                        resolve_deps,
                        self.installed_ids.clone(),
                        self.flame_client.clone(),
                    );
                }
            });
        });
        BrowserAction::KeepOpen
    }
}

pub(in crate::ui) enum BrowserAction {
    KeepOpen,
    Close,
}

#[derive(Default)]
pub(in crate::ui) struct ResourceUpdateDialog {
    pub(in crate::ui) report: Option<ResourceUpdateReport>,
    pub(in crate::ui) expanded_changelog: Option<usize>,
    pub(in crate::ui) disable_unavailable: bool,
    pub(in crate::ui) show_deps: bool,
    pub(in crate::ui) applying: bool,
    pub(in crate::ui) failed_ack: bool,
    pub(in crate::ui) failed_msg_state: MessageBoxState,
}

impl ResourceUpdateDialog {
    pub(in crate::ui) fn from_report(report: ResourceUpdateReport) -> Self {
        Self {
            report: Some(report),
            expanded_changelog: None,
            disable_unavailable: false,
            show_deps: true,
            applying: false,
            failed_ack: false,
            failed_msg_state: MessageBoxState::default(),
        }
    }

    pub(in crate::ui) fn show(
        &mut self,
        ctx: &Context,
        artwork: &mut super::Artwork,
        root: &Path,
        tx: &mpsc::Sender<super::Event>,
        flame_client: Option<CurseForgeClient>,
    ) -> UpdateDialogAction {
        let Some(report) = &mut self.report else {
            return UpdateDialogAction::Closed;
        };
        if !report.failed_checks.is_empty() && !self.failed_ack {
            let mut segments = vec![MessageSegment::Text(
                "Could not check or get the following resources for updates:\nDo you wish to proceed without those resources?\n\n".to_owned(),
            )];
            for (name, reason, url) in &report.failed_checks {
                segments.push(MessageSegment::Text(format!("Mod name: {name}")));
                if !reason.is_empty() {
                    segments.push(MessageSegment::Text(format!("\nReason: {reason}")));
                }
                if let Some(u) = url {
                    segments.push(MessageSegment::Text(
                        "\nPossible solution: Getting the latest version manually:\n".to_owned(),
                    ));
                    segments.push(MessageSegment::Link {
                        label: u.clone(),
                        url: u.clone(),
                    });
                }
                segments.push(MessageSegment::Text("\n\n".to_owned()));
            }
            let spec = MessageBoxSpec::warning(
                "resource_update_failed_checks",
                "Failed to check for updates",
                "",
            )
            .with_segments(segments)
            .with_checkbox("Disable unavailable mods")
            .with_buttons([MessageButton::ok(), MessageButton::cancel()])
            .with_default("ok");
            match show_embedded_message_modal(
                ctx,
                artwork,
                root,
                &spec,
                &mut self.failed_msg_state,
            ) {
                MessageBoxResult::Pending => return UpdateDialogAction::KeepOpen,
                MessageBoxResult::Triggered("ok") => {
                    self.disable_unavailable = self.failed_msg_state.checked;
                    self.failed_ack = true;
                    if report.updates.is_empty() {
                        return if self.disable_unavailable {
                            UpdateDialogAction::DisableUnavailableOnly
                        } else {
                            UpdateDialogAction::Closed
                        };
                    }
                    return UpdateDialogAction::KeepOpen;
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                    return UpdateDialogAction::Closed;
                }
            }
        }
        let mut action = UpdateDialogAction::KeepOpen;
        let screen = ctx.screen_rect().size();
        let dlg_w = (screen.x * 0.78).clamp(520.0, 820.0);
        let dlg_h = (screen.y * 0.78).clamp(380.0, 620.0);

        let modal = egui::Modal::new(Id::new("resource_update_confirm_modal")).show(ctx, |ui| {
            ui.set_width(dlg_w);
            ui.set_height(dlg_h);
            ui.heading("Confirm resources to update");
            ui.separator();

            if self.applying {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Downloading and applying updates…");
                });
                return;
            }

            ui.label("You're about to update the following resources:");
            ui.add_space(4.0);

            let has_deps = report.updates.iter().any(|u| !u.required_by.is_empty());
            let scroll_h = (dlg_h - 140.0).max(160.0);
            egui::ScrollArea::vertical()
                .id_salt("res_upd_tree_scroll")
                .max_height(scroll_h)
                .show(ui, |ui| {
                    for (idx, upd) in report.updates.iter_mut().enumerate() {
                        let is_dep = !upd.required_by.is_empty();
                        if is_dep && !self.show_deps {
                            continue;
                        }
                        ui.push_id(idx, |ui| {
                            egui::Frame::new()
                                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                                .inner_margin(Margin::same(6))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let cb = ui.checkbox(&mut upd.checked, RichText::new(&upd.name).strong());
                                        if upd.maybe_installed {
                                            cb.on_hover_text("Mod was disabled as it may be already installed.");
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(RichText::new(upd.provider.label()).weak());
                                        });
                                    });
                                    ui.indent(("upd_details", idx), |ui| {
                                        ui.label(format!("Old version: {}", upd.old_version));
                                        ui.label(format!(
                                            "New version: {} [{}]",
                                            upd.new_version.version_number, upd.new_version.version_type
                                        ));
                                        if !upd.required_by.is_empty() {
                                            ui.label(format!("Required by: {}", upd.required_by.join(", ")));
                                        }
                                        if let Some(ch) = &upd.new_version.changelog
                                            && !ch.trim().is_empty()
                                        {
                                            let open = self.expanded_changelog == Some(idx);
                                            if ui
                                                .small_button(if open {
                                                    "Hide Changelog"
                                                } else {
                                                    "Changelog of the latest version"
                                                })
                                                .clicked()
                                            {
                                                self.expanded_changelog = if open { None } else { Some(idx) };
                                            }
                                            if open {
                                                ui.separator();
                                                super::rich_text::render(ui, ch);
                                            }
                                        }
                                    });
                                });
                            ui.add_space(4.0);
                        });
                    }
                });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if has_deps && ui.button("Toggle Dependencies").clicked() {
                    self.show_deps = !self.show_deps;
                }
                ui.label(RichText::new("Only resources with a check will be updated!").weak());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        action = UpdateDialogAction::Closed;
                    }
                    let count = report.updates.iter().filter(|u| u.checked).count();
                    if ui
                        .add_enabled(count > 0 || self.disable_unavailable, egui::Button::new("OK"))
                        .clicked()
                    {
                        self.applying = true;
                        let selected: Vec<PendingResourceUpdate> =
                            report.updates.iter().filter(|u| u.checked).cloned().collect();
                        spawn_apply_updates(
                            ctx,
                            tx,
                            selected,
                            flame_client.map(Arc::new),
                        );
                        if self.disable_unavailable {
                            action = UpdateDialogAction::DisableUnavailableAndApply;
                        }
                    }
                });
            });
        });

        if widgets::dialog_escape(ctx, &modal) && !self.applying {
            return UpdateDialogAction::Closed;
        }
        action
    }
}

pub(in crate::ui) enum UpdateDialogAction {
    KeepOpen,
    DisableUnavailableAndApply,
    DisableUnavailableOnly,
    Closed,
}

#[allow(clippy::too_many_arguments)]
fn spawn_replace_single_resource(
    ctx: &Context,
    tx: &mpsc::Sender<super::Event>,
    req_id: u64,
    target_folder: PathBuf,
    kind: ResourceKind,
    old_path: PathBuf,
    enabled: bool,
    provider: ProviderTab,
    project_name: String,
    version: UnifiedVersion,
    flame_client: Option<Arc<CurseForgeClient>>,
) {
    let (ctx, tx) = (ctx.clone(), tx.clone());
    thread::spawn(move || {
        let result = super::run_guarded(|| {
            if old_path.exists() {
                if old_path.is_dir() {
                    fs::remove_dir_all(&old_path)?;
                } else {
                    fs::remove_file(&old_path)?;
                }
            }
            install_single_version(
                &target_folder,
                kind,
                provider,
                &project_name,
                "",
                &version,
                enabled,
                flame_client.as_deref(),
            )?;
            Ok(DownloadReport {
                installed: 1,
                warnings: Vec::new(),
                blocked: Vec::new(),
            })
        });
        let _ = tx.send(super::Event::ResourceBrowser(
            ResourceBrowserEvent::DownloadFinished(req_id, result),
        ));
        ctx.request_repaint();
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_download_batch(
    ctx: &Context,
    tx: &mpsc::Sender<super::Event>,
    req_id: u64,
    mut items: Vec<SelectedDownload>,
    mc_version: String,
    loaders: Vec<String>,
    resolve_deps: bool,
    installed_ids: HashSet<String>,
    flame_client: Option<Arc<CurseForgeClient>>,
) {
    let (ctx, tx) = (ctx.clone(), tx.clone());
    thread::spawn(move || {
        let result = super::run_guarded(|| {
            let mut report = DownloadReport {
                installed: 0,
                warnings: Vec::new(),
                blocked: Vec::new(),
            };
            if resolve_deps {
                resolve_modrinth_required_dependencies(
                    &mut items,
                    &mc_version,
                    &loaders,
                    &installed_ids,
                    &mut report.warnings,
                );
            }
            for item in &items {
                if item.version.download_url.is_none() {
                    report.blocked.push((
                        item.project.title.clone(),
                        item.version.filename.clone(),
                        item.version.browser_download_url.clone(),
                    ));
                    continue;
                }
                match install_single_version(
                    &item.target_folder,
                    item.kind,
                    item.provider,
                    &item.project.title,
                    &item.project.slug,
                    &item.version,
                    true,
                    flame_client.as_deref(),
                ) {
                    Ok(()) => report.installed += 1,
                    Err(err) => report
                        .warnings
                        .push(format!("{}: {err:#}", item.project.title)),
                }
            }
            Ok(report)
        });
        let _ = tx.send(super::Event::ResourceBrowser(
            ResourceBrowserEvent::DownloadFinished(req_id, result),
        ));
        ctx.request_repaint();
    });
}

fn resolve_modrinth_required_dependencies(
    items: &mut Vec<SelectedDownload>,
    mc_version: &str,
    loaders: &[String],
    installed_ids: &HashSet<String>,
    warnings: &mut Vec<String>,
) {
    let mut seen: HashSet<String> = installed_ids.clone();
    for item in items.iter() {
        seen.insert(item.project.id.clone());
    }
    let filters = PackFilters {
        loaders: loaders.to_vec(),
        minecraft_versions: if mc_version.is_empty() {
            Vec::new()
        } else {
            vec![mc_version.to_owned()]
        },
        ..Default::default()
    };
    let mut extra = Vec::new();
    for item in items.iter() {
        if item.provider != ProviderTab::Modrinth {
            continue;
        }
        for dep in &item.version.dependencies {
            if dep.dep_type != "required" {
                continue;
            }
            let Some(dep_pid) = dep.project_id.as_deref() else {
                continue;
            };
            if !seen.insert(dep_pid.to_owned()) {
                continue;
            }
            let (Some(first_folder), first_kind) = (
                items.first().map(|i| i.target_folder.clone()),
                items.first().map(|i| i.kind).unwrap_or(ResourceKind::Mods),
            ) else {
                continue;
            };
            let proj = match modrinth::pack_details(dep_pid) {
                Ok(p) => UnifiedProject::from_modrinth(p, first_kind.modrinth_project_type()),
                Err(err) => {
                    warnings.push(format!("Dependency {dep_pid}: {err:#}"));
                    continue;
                }
            };
            match modrinth::pack_versions(dep_pid, &filters) {
                Ok(vs) if !vs.is_empty() => {
                    extra.push(SelectedDownload {
                        provider: ProviderTab::Modrinth,
                        project: proj,
                        version: UnifiedVersion::from_modrinth(vs.into_iter().next().unwrap()),
                        target_folder: first_folder,
                        kind: first_kind,
                        enabled: true,
                    });
                }
                _ => warnings.push(format!(
                    "Could not find compatible dependency {} for Minecraft {}",
                    proj.title, mc_version
                )),
            }
        }
    }
    items.extend(extra);
}

#[allow(clippy::too_many_arguments)]
fn install_single_version(
    target_folder: &Path,
    _kind: ResourceKind,
    provider: ProviderTab,
    project_name: &str,
    slug: &str,
    version: &UnifiedVersion,
    enabled: bool,
    _flame_client: Option<&CurseForgeClient>,
) -> Result<()> {
    ensure!(!version.filename.is_empty(), "Missing filename for {project_name}");
    let clean_name = version.filename.trim();
    ensure!(
        !clean_name.contains('/') && !clean_name.contains('\\') && !clean_name.contains(".."),
        "Unsafe filename {clean_name}"
    );
    fs::create_dir_all(target_folder)?;

    let cancel = AtomicBool::new(false);
    let mut tmp = match provider {
        ProviderTab::Modrinth => {
            let url = version
                .download_url
                .as_ref()
                .context("Missing Modrinth download URL")?;
            let arch = modrinth::PackArchive {
                url: url.clone(),
                filename: clean_name.to_owned(),
                size: version.size,
                sha1: version.sha1.clone(),
                sha512: version.sha512.clone(),
            };
            modrinth::download_pack_archive(&arch, &cancel, |_, _| {})?
        }
        ProviderTab::CurseForge => {
            let file_id = version
                .curseforge_file_id
                .context("Missing CurseForge file id")?;
            let project_id = version
                .project_id
                .parse::<u32>()
                .context("Invalid CurseForge project id")?;
            let resolved = FlameResolvedFile {
                project_id,
                project_class_id: None,
                file_id,
                file_name: clean_name.to_owned(),
                target_folder: "mods".into(),
                size: version.size,
                sha1: version.sha1.clone(),
                md5: version.md5.clone(),
                download_url: version.download_url.clone(),
                browser_download_url: version.browser_download_url.clone(),
            };
            curseforge::download_file(&resolved, &cancel, |_, _| {})?
        }
    };

    tmp.seek(SeekFrom::Start(0))?;
    let dest_name = if enabled {
        clean_name.to_owned()
    } else {
        format!("{clean_name}.disabled")
    };
    let dest = target_folder.join(&dest_name);
    let mut out = fs::File::create(&dest).with_context(|| format!("Creating {}", dest.display()))?;
    std::io::copy(&mut tmp, &mut out)?;
    out.sync_all()?;

    let computed_sha512 = if version.sha512.is_some() {
        version.sha512.clone()
    } else {
        hash_file_sha512(&dest).ok()
    };
    let (hash_format, hash) = if provider == ProviderTab::Modrinth {
        ("sha512".to_owned(), computed_sha512.unwrap_or_default())
    } else if let Some(sha1) = &version.sha1 {
        ("sha1".to_owned(), sha1.clone())
    } else {
        ("md5".to_owned(), version.md5.clone().unwrap_or_default())
    };
    let effective_slug = if slug.is_empty() {
        clean_name.trim_end_matches(".jar").trim_end_matches(".zip")
    } else {
        slug
    };
    let meta = PwTomlMetadata {
        slug: effective_slug.to_owned(),
        name: project_name.to_owned(),
        filename: clean_name.to_owned(),
        side: "both".into(),
        loaders: version.loaders.clone(),
        mc_versions: version.game_versions.clone(),
        release_type: version.version_type.clone(),
        version_number: version.version_number.clone(),
        dependencies: version
            .dependencies
            .iter()
            .filter_map(|d| {
                d.project_id.as_ref().map(|pid| PwTomlDependency {
                    addon_id: pid.clone(),
                    dep_type: d.dep_type.clone(),
                    version: d.version_id.clone().unwrap_or_default(),
                })
            })
            .collect(),
        lock_update: false,
        download_mode: "url".into(),
        download_url: version.download_url.clone().unwrap_or_default(),
        hash_format,
        hash,
        provider: provider.as_toml_str().to_owned(),
        project_id: version.project_id.clone(),
        version_id: version.id.clone(),
    };
    write_pw_toml(target_folder, &meta)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn spawn_update_check(
    ctx: &Context,
    tx: &mpsc::Sender<super::Event>,
    req_id: u64,
    kind: ResourceKind,
    target_folder: PathBuf,
    candidates: Vec<ResourceEntry>,
    all_entries: Vec<ResourceEntry>,
    used_all: bool,
    mc_version: String,
    inst_loaders: Vec<String>,
    channel: UpdateChannel,
    include_deps: bool,
    flame_client: Option<CurseForgeClient>,
) {
    let (ctx, tx) = (ctx.clone(), tx.clone());
    thread::spawn(move || {
        let report = check_updates_blocking(
            kind,
            &target_folder,
            &candidates,
            &all_entries,
            used_all,
            &mc_version,
            &inst_loaders,
            channel,
            include_deps,
            flame_client.as_ref(),
        );
        let _ = tx.send(super::Event::ResourceUpdatesChecked(
            ResourceUpdateCheckEvent::Completed(req_id, report),
        ));
        ctx.request_repaint();
    });
}

#[allow(clippy::too_many_arguments)]
fn check_updates_blocking(
    kind: ResourceKind,
    target_folder: &Path,
    candidates: &[ResourceEntry],
    all_entries: &[ResourceEntry],
    used_all: bool,
    mc_version: &str,
    inst_loaders: &[String],
    channel: UpdateChannel,
    include_deps: bool,
    flame_client: Option<&CurseForgeClient>,
) -> ResourceUpdateReport {
    let mut report = ResourceUpdateReport {
        checked_count: candidates.len(),
        first_checked_name: candidates.first().map(|c| c.name.clone()),
        used_all,
        kind,
        updates: Vec::new(),
        failed_checks: Vec::new(),
        skipped_no_metadata: Vec::new(),
        warnings: Vec::new(),
    };

    let mut mr_hashes: HashMap<String, (&ResourceEntry, String)> = HashMap::new();
    let mut cf_items: Vec<&ResourceEntry> = Vec::new();
    let mut all_loaders: BTreeSet<String> = inst_loaders.iter().cloned().collect();

    for entry in candidates {
        if entry.is_dir {
            continue;
        }
        let Some(meta) = &entry.meta else {
            report.skipped_no_metadata.push(entry.name.clone());
            continue;
        };
        if meta.lock_update {
            continue;
        }
        for l in &meta.loaders {
            all_loaders.insert(l.clone());
        }
        if ProviderTab::from_str(&meta.provider) == ProviderTab::Modrinth {
            let hash = if meta.hash_format.eq_ignore_ascii_case("sha512") && !meta.hash.is_empty() {
                meta.hash.clone()
            } else {
                match hash_file_sha512(&entry.path) {
                    Ok(h) => h,
                    Err(err) => {
                        report
                            .failed_checks
                            .push((entry.name.clone(), format!("Hash error: {err}"), None));
                        continue;
                    }
                }
            };
            mr_hashes.insert(hash, (entry, meta.version_number.clone()));
        } else {
            cf_items.push(entry);
        }
    }

    if !mr_hashes.is_empty() {
        let hashes: Vec<String> = mr_hashes.keys().cloned().collect();
        let loader_vec: Vec<String> = if kind.is_mod_like() {
            all_loaders.iter().cloned().collect()
        } else {
            Vec::new()
        };
        let game_versions = if mc_version.is_empty() {
            Vec::new()
        } else {
            vec![mc_version.to_owned()]
        };
        match modrinth::check_updates_by_hash(&hashes, "sha512", &loader_vec, &game_versions) {
            Ok(map) => {
                for (old_hash, (entry, old_ver)) in mr_hashes {
                    let Some(latest) = map.get(&old_hash) else {
                        continue;
                    };
                    if !channel.matches(&latest.version_type) {
                        continue;
                    }
                    let u_ver = UnifiedVersion::from_modrinth(latest.clone());
                    if u_ver.sha512.as_deref() == Some(old_hash.as_str()) {
                        continue;
                    }
                    if let Some(meta) = &entry.meta
                        && u_ver.id == meta.version_id
                    {
                        continue;
                    }
                    let slug = entry
                        .meta
                        .as_ref()
                        .map(|m| m.slug.clone())
                        .unwrap_or_default();
                    report.updates.push(PendingResourceUpdate {
                        name: entry.name.clone(),
                        old_path: entry.path.clone(),
                        enabled: entry.enabled,
                        provider: ProviderTab::Modrinth,
                        old_version: if old_ver.is_empty() {
                            entry.effective_version().to_owned()
                        } else {
                            old_ver
                        },
                        new_version: u_ver,
                        slug,
                        required_by: Vec::new(),
                        maybe_installed: false,
                        checked: true,
                        target_folder: target_folder.to_path_buf(),
                    });
                }
            }
            Err(err) => {
                report.failed_checks.push((
                    "Modrinth Batch".into(),
                    format!("Failed update check: {err:#}"),
                    None,
                ));
            }
        }
    }

    if !cf_items.is_empty() {
        if let Some(client) = flame_client {
            let cf_filters = FlameFilters {
                loaders: if kind.is_mod_like() {
                    all_loaders.iter().cloned().collect()
                } else {
                    Vec::new()
                },
                minecraft_version: (!mc_version.is_empty()).then(|| mc_version.to_owned()),
                categories: Vec::new(),
                release_types: match channel {
                    UpdateChannel::ReleasesOnly => vec!["Release".into()],
                    UpdateChannel::ReleasesAndBetas => vec!["Release".into(), "Beta".into()],
                    UpdateChannel::AllReleases => Vec::new(),
                },
            };
            for entry in cf_items {
                let Some(meta) = &entry.meta else { continue };
                let Ok(cf_id) = meta.project_id.parse::<u32>() else {
                    continue;
                };
                match client.project_versions(Some(kind.curseforge_class_id()), cf_id, &cf_filters) {
                    Ok(vs) => {
                        let Some(latest) = vs.into_iter().next() else {
                            continue;
                        };
                        let u_ver = UnifiedVersion::from_curseforge(latest);
                        if !channel.matches(&u_ver.version_type) {
                            continue;
                        }
                        if u_ver.id == meta.version_id
                            || (meta.hash_format == "sha1" && u_ver.sha1.as_deref() == Some(meta.hash.as_str()))
                        {
                            continue;
                        }
                        report.updates.push(PendingResourceUpdate {
                            name: entry.name.clone(),
                            old_path: entry.path.clone(),
                            enabled: entry.enabled,
                            provider: ProviderTab::CurseForge,
                            old_version: entry.effective_version().to_owned(),
                            new_version: u_ver,
                            slug: meta.slug.clone(),
                            required_by: Vec::new(),
                            maybe_installed: false,
                            checked: true,
                            target_folder: target_folder.to_path_buf(),
                        });
                    }
                    Err(err) => {
                        report.failed_checks.push((
                            entry.name.clone(),
                            format!("{err:#}"),
                            meta.homepage_url(),
                        ));
                    }
                }
            }
        } else {
            report.failed_checks.push((
                "CurseForge".into(),
                "CurseForge API key is not configured.".into(),
                None,
            ));
        }
    }

    if include_deps && kind.is_mod_like() {
        let mut installed_pids: HashSet<String> = all_entries
            .iter()
            .filter_map(|e| e.meta.as_ref().map(|m| m.project_id.clone()))
            .filter(|id| !id.is_empty())
            .collect();
        let filters = PackFilters {
            loaders: inst_loaders.to_vec(),
            minecraft_versions: (!mc_version.is_empty())
                .then(|| vec![mc_version.to_owned()])
                .unwrap_or_default(),
            ..Default::default()
        };
        let mut needed: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for entry in candidates {
            if let Some(meta) = &entry.meta {
                for dep in &meta.dependencies {
                    if dep.dep_type == "required" && !installed_pids.contains(&dep.addon_id) {
                        needed
                            .entry(dep.addon_id.clone())
                            .or_default()
                            .push(entry.name.clone());
                    }
                }
            }
        }
        for (dep_pid, req_by) in needed {
            if !installed_pids.insert(dep_pid.clone()) {
                continue;
            }
            let details = match modrinth::pack_details(&dep_pid) {
                Ok(details) => details,
                Err(err) => {
                    report.warnings.push(format!(
                        "Dependency {dep_pid} (required by {}): {err:#}",
                        req_by.join(", ")
                    ));
                    continue;
                }
            };
            match modrinth::pack_versions(&dep_pid, &filters) {
                Ok(vs) if !vs.is_empty() => {
                    let latest = vs.into_iter().next().unwrap();
                    let u_ver = UnifiedVersion::from_modrinth(latest);
                    report.updates.push(PendingResourceUpdate {
                        name: details.title.clone(),
                        old_path: PathBuf::new(),
                        enabled: true,
                        provider: ProviderTab::Modrinth,
                        old_version: "Not installed".into(),
                        new_version: u_ver,
                        slug: details.slug.unwrap_or(dep_pid),
                        required_by: req_by,
                        maybe_installed: false,
                        checked: true,
                        target_folder: target_folder.to_path_buf(),
                    });
                }
                _ => report.warnings.push(format!(
                    "Could not find compatible dependency {} for Minecraft {}",
                    details.title, mc_version
                )),
            }
        }
    }

    report.updates.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    report
}

fn spawn_apply_updates(
    ctx: &Context,
    tx: &mpsc::Sender<super::Event>,
    updates: Vec<PendingResourceUpdate>,
    flame_client: Option<Arc<CurseForgeClient>>,
) {
    let (ctx, tx) = (ctx.clone(), tx.clone());
    thread::spawn(move || {
        let result = super::run_guarded(|| {
            let mut applied = 0usize;
            let mut warnings = Vec::new();
            for upd in updates {
                if upd.new_version.download_url.is_none() {
                    warnings.push(format!(
                        "{} ({}): download disallowed for third-party launchers",
                        upd.name, upd.new_version.filename
                    ));
                    continue;
                }
                if !upd.old_path.as_os_str().is_empty() && upd.old_path.exists() {
                    let _ = fs::remove_file(&upd.old_path);
                }
                install_single_version(
                    &upd.target_folder,
                    ResourceKind::Mods,
                    upd.provider,
                    &upd.name,
                    &upd.slug,
                    &upd.new_version,
                    upd.enabled,
                    flame_client.as_deref(),
                )?;
                applied += 1;
            }
            Ok((format!("Updated {applied} resource(s)."), warnings))
        });
        let _ = tx.send(super::Event::ResourceUpdateApplied(result));
        ctx.request_repaint();
    });
}

#[cfg(test)]
mod resource_browser_tests {
    use super::*;

    #[test]
    fn update_channel_parses_preferences_and_filters_release_types() {
        assert_eq!(UpdateChannel::from_preference("Release only"), UpdateChannel::ReleasesOnly);
        assert_eq!(UpdateChannel::from_preference("Release and Beta"), UpdateChannel::ReleasesAndBetas);
        assert_eq!(
            UpdateChannel::from_preference("All (Release, Beta, Alpha)"),
            UpdateChannel::AllReleases
        );

        assert!(UpdateChannel::ReleasesOnly.matches("release"));
        assert!(!UpdateChannel::ReleasesOnly.matches("beta"));
        assert!(!UpdateChannel::ReleasesOnly.matches("alpha"));

        assert!(UpdateChannel::ReleasesAndBetas.matches("beta"));
        assert!(!UpdateChannel::ReleasesAndBetas.matches("alpha"));

        assert!(UpdateChannel::AllReleases.matches("alpha"));
    }

    #[test]
    fn filter_logic_respects_override_loaders_setting() {
        let loaders = vec!["fabric".to_owned()];
        let f_normal = ResourceBrowserFilters::for_instance(ResourceKind::Mods, "1.21.1", &loaders, false);
        assert_eq!(f_normal.loaders, vec!["fabric"]);
        assert_eq!(f_normal.mc_versions, vec!["1.21.1"]);

        let f_override = ResourceBrowserFilters::for_instance(ResourceKind::Mods, "1.21.1", &loaders, true);
        assert!(f_override.loaders.is_empty());

        let f_rp = ResourceBrowserFilters::for_instance(ResourceKind::ResourcePacks, "1.21.1", &loaders, false);
        assert!(f_rp.loaders.is_empty());
    }

    #[test]
    fn update_check_skips_locked_and_empty_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let locked_entry = ResourceEntry {
            hard_linked: false,
            path: temp.path().join("sodium.jar"),
            file_name: "sodium.jar".into(),
            internal_id: "sodium".into(),
            name: "Sodium".into(),
            version: "0.6.0".into(),
            pack_format: String::new(),
            modified: String::new(),
            modified_epoch: 0,
            size_bytes: 100,
            enabled: true,
            is_dir: false,
            authors: Vec::new(),
            description: String::new(),
            homepage: String::new(),
            issue_tracker: String::new(),
            licenses: Vec::new(),
            icon_png: None,
            requires_ids: Vec::new(),
            required_by_count: 0,
            meta: Some(PwTomlMetadata {
                slug: "sodium".into(),
                name: "Sodium".into(),
                filename: "sodium.jar".into(),
                side: "client".into(),
                loaders: vec!["fabric".into()],
                mc_versions: vec!["1.21.1".into()],
                release_type: "release".into(),
                version_number: "0.6.0".into(),
                dependencies: Vec::new(),
                lock_update: true,
                download_mode: "url".into(),
                download_url: String::new(),
                hash_format: "sha512".into(),
                hash: "abc".into(),
                provider: "modrinth".into(),
                project_id: "AANobbMI".into(),
                version_id: "v1".into(),
            }),
        };
        let manual_entry = ResourceEntry {
            hard_linked: false,
            path: temp.path().join("manual.jar"),
            file_name: "manual.jar".into(),
            internal_id: "manual".into(),
            name: "Manual Mod".into(),
            version: "1.0".into(),
            pack_format: String::new(),
            modified: String::new(),
            modified_epoch: 0,
            size_bytes: 50,
            enabled: true,
            is_dir: false,
            authors: Vec::new(),
            description: String::new(),
            homepage: String::new(),
            issue_tracker: String::new(),
            licenses: Vec::new(),
            icon_png: None,
            requires_ids: Vec::new(),
            required_by_count: 0,
            meta: None,
        };
        let report = check_updates_blocking(
            ResourceKind::Mods,
            temp.path(),
            &[locked_entry, manual_entry],
            &[],
            true,
            "1.21.1",
            &["fabric".into()],
            UpdateChannel::AllReleases,
            false,
            None,
        );
        assert!(report.updates.is_empty());
        assert_eq!(report.skipped_no_metadata, vec!["Manual Mod"]);
    }
}
